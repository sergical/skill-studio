//! Undo of verified changes from the Mac app's previous history folder.
use super::{restore_event_body, Operation};
use crate::dto::{RestoreCapability, RestoreOutcome, RestoreRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{
    parse_restore_backup_inverse, EventFilter, EventKind, EventRecord, EventStatus,
};
use crate::identity::{
    AgentFolder, AgentId, EventId, Fingerprint, RootKind, RootRef, RootScope, SkillDestination,
    SkillName, UNIVERSAL_ROOT_RELATIVE,
};
use crate::ops_materialize::{ImportedLink, LinkUndo};
use crate::ports::{
    acquire_exclusive, ExclusiveGuard, FileKind, HistoryAccess, HistoryStore, MutationSession,
    OpContext, Runtime, WriteHold,
};
use chrono::{DateTime, Utc};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const NEWER: &str = "This skill has a newer change.";
const READ_ONLY: &str = "This older change is read-only.";

// A Redo uses the backup of the Restore it reverses. If that Restore was
// retried, its backup belongs to the first, interrupted attempt.
fn owns_backup(store: &dyn HistoryStore, row: &EventRecord) -> Result<bool, CoreError> {
    let Some(id) = row
        .backup_dir
        .as_deref()
        .and_then(|p| p.strip_prefix("backups/"))
    else {
        return Ok(false);
    };
    if id == row.id.0 {
        return Ok(true);
    }
    Ok(row.kind() == Some(EventKind::Restore)
        && store.get(&EventId(id.into()))?.is_some_and(|first| {
            first.kind() == Some(EventKind::Restore)
                && first.status != EventStatus::Done
                && first.payload["target_event"] == row.payload["target_event"]
                && first.backup_dir == row.backup_dir
        }))
}

// A released pack Add put link fingerprints in the same list as real
// copies. Only a link to the recorded skill can use the folder Undo path.
// Recover its literal target even after a previous attempt removed it.
fn install_inverse(rt: &Runtime, row: &EventRecord) -> Option<serde_json::Value> {
    let inverse = row.inverse.as_ref()?;
    let (folder, None, Some(_)) = parse_restore_backup_inverse(inverse)? else {
        return None;
    };
    let lock = &inverse["lock_row_undo"];
    let installed = lock.get("expected")?;
    let receipt = inverse.get("installer_origin")?;
    if row.payload["method"] != "skills_sh"
        || row.payload["source"].as_str()?.is_empty()
        || inverse["pre_fingerprint"] != "absent"
        || !lock.get("previous")?.is_null()
        || receipt.is_null() != installed.is_null()
        || receipt["source"] != installed["source"]
        || ["links", "remove_links", "secondary_post"]
            .iter()
            .any(|key| inverse.get(key).is_some())
    {
        return None;
    }
    let mut links = Vec::new();
    if let Some(copies) = inverse.get("remove_copies") {
        for copy in copies.as_array()? {
            let path = PathBuf::from(copy["path"].as_str()?);
            let relative = crate::ops_materialize::relative_link_target(
                rt.ports.fs.as_ref(),
                path.parent()?,
                &folder,
            );
            let target = [relative, folder.clone()].into_iter().find(|target| {
                copy["fingerprint"] == crate::events::link_fingerprint(target).bare_hex()
            })?;
            links.push((path, target));
        }
    }
    let mut inverse = inverse.clone();
    inverse.as_object_mut()?.remove("installer_origin");
    inverse.as_object_mut()?.remove("remove_copies");
    Some(crate::events::with_remove_links(inverse, &links))
}

// An Add also saved which agents to offer next time, with no expected value to
// check. Undo and Redo leave that choice as the person has it now.
fn without_preferences<'a>(mut inverse: serde_json::Value) -> Cow<'a, serde_json::Value> {
    if let Some(edits) = inverse["registry_undo"].as_array_mut() {
        edits.retain(|edit| {
            !(edit["id"].is_null()
                && matches!(
                    edit["key"].as_str(),
                    Some("preferred_method" | "preferred_harnesses")
                ))
        });
    }
    Cow::Owned(inverse)
}

// Translate older records for the same drift checks and Redo as today's
// folder changes. Leave the original history entry intact.
pub(super) fn guarded_inverse<'a>(
    rt: &Runtime,
    row: &'a EventRecord,
) -> Option<Cow<'a, serde_json::Value>> {
    let inverse = row.inverse.as_ref()?;
    if row.kind() == Some(EventKind::Install) {
        return install_inverse(rt, row).map(without_preferences);
    }
    if row.kind() == Some(EventKind::Restore) && inverse["registry_undo"].is_array() {
        return Some(without_preferences(inverse.clone()));
    }
    if inverse.get("lock_entry").is_none() {
        return Some(Cow::Borrowed(inverse));
    }
    // Earlier removals saved only the global entry and left its slot empty.
    let (skill, value) = crate::events::parse_restore_lock_entry(inverse)?;
    if row.kind() != Some(EventKind::Remove)
        || row.payload["owner_kind"] != "skills_sh"
        || inverse.get("lock_row_undo").is_some()
        || inverse["lock_entry"].as_object()?.len() != 2
        || skill != row.skill.0
        || value["source"].as_str()?.is_empty()
    {
        return None;
    }
    let lock = crate::lock_file::LockRowUndo {
        path: crate::lock_file::global_lock_file_path(&rt.scope),
        version: 3,
        skill,
        previous: Some(value),
        expected: None,
    };
    let mut guarded = inverse.clone();
    guarded.as_object_mut()?.remove("lock_entry");
    crate::lock_file::LockRowUndo::record(&mut guarded, &[lock]);
    Some(Cow::Owned(guarded))
}

// Where `path` really is, when every link on the way there is older than the
// change. Pointing a link elsewhere makes a new link, and its status change
// time cannot be set back, so an older one still leads where it did then.
fn place_since(
    fs: &dyn crate::ports::ScopeFs,
    path: &Path,
    since: DateTime<Utc>,
    links_left: u8,
) -> Option<PathBuf> {
    let mut here = PathBuf::new();
    for part in path.components() {
        here.push(part);
        let facts = fs.symlink_metadata(&here).ok()?;
        if facts.kind != FileKind::Symlink {
            continue;
        }
        if facts.changed.is_none_or(|changed| changed >= since) {
            return None;
        }
        let target = crate::fsops::join_lexical(here.parent()?, &fs.read_link(&here).ok()?);
        let rest = path.strip_prefix(&here).ok()?;
        return place_since(fs, &target.join(rest), since, links_left.checked_sub(1)?);
    }
    Some(here)
}

// A linked parent could now route the same name to a different installation.
// A global folder kept as a link into a dotfiles folder is fine while that
// link predates the change.
pub(super) fn original_parent(rt: &Runtime, path: &Path, since: DateTime<Utc>) -> bool {
    let fs = rt.ports.fs.as_ref();
    crate::ports::confine(&rt.scope, fs, path).is_ok_and(|bound| {
        let place = bound.root().join(bound.in_root());
        place == path
            || path
                .parent()
                .and_then(|parent| place_since(fs, parent, since, 8))
                .is_some_and(|parent| place.parent() == Some(&parent))
    })
}

// Whether this text in `link` leads to the skill at `place`. The text can name
// the real folder behind a linked `~/.agents`. The skill itself may be gone for now.
fn leads_to(fs: &dyn crate::ports::ScopeFs, link: &Path, text: &Path, place: &Path) -> bool {
    let named = super::link_destination(fs, link, text);
    let real_parent = |path: &Path| fs.canonicalize(path.parent()?).ok();
    named == place
        || (named.file_name() == place.file_name()
            && real_parent(&named).is_some_and(|real| real_parent(place) == Some(real)))
}

// Undo removes a parked folder's empty parents. Redo makes them again, below
// the nearest one that is still there.
fn original_way(rt: &Runtime, path: &Path, since: DateTime<Utc>) -> bool {
    let fs = rt.ports.fs.as_ref();
    path.ancestors()
        .find(|place| {
            place
                .parent()
                .is_none_or(|parent| fs.symlink_metadata(parent).is_ok())
        })
        .is_some_and(|place| original_parent(rt, place, since))
}

// Where a change was made: the global folders, or a project this app still
// knows. A project it does not know has no folders to check the record against.
pub(crate) fn recorded_scope(rt: &Runtime, row: &EventRecord) -> Option<RootScope> {
    match (row.scope.as_deref(), &row.project_path) {
        (Some("global"), None) => Some(RootScope::Global),
        (Some("project"), Some(path)) => rt
            .scope
            .projects
            .iter()
            .any(|project| project.lexical == *path)
            .then(|| RootScope::Project(crate::identity::ProjectRef(path.clone()))),
        _ => None,
    }
}

// Some records name the folder a skill is really in. It still belongs to
// `root` when that global folder was already a link to it.
pub(crate) fn in_original_root(
    rt: &Runtime,
    dir: &Path,
    root: &Path,
    since: DateTime<Utc>,
) -> bool {
    dir.parent().is_some_and(|parent| {
        parent == root
            || place_since(rt.ports.fs.as_ref(), root, since, 8).as_deref() == Some(parent)
    })
}

// The entry itself is a real folder or file, not a link to one.
fn original_entry(rt: &Runtime, path: &Path, since: DateTime<Utc>) -> bool {
    original_parent(rt, path, since)
        && rt
            .ports
            .fs
            .symlink_metadata(path)
            .is_ok_and(|facts| facts.kind != FileKind::Symlink)
}

fn same_place(rt: &Runtime, one: &Path, other: &Path) -> bool {
    let fs = rt.ports.fs.as_ref();
    fs.canonicalize(one)
        .is_ok_and(|place| fs.canonicalize(other).is_ok_and(|other| place == other))
}

/// The folder of an agent's own at `scope` that holds the copy at `path`.
fn own_folder_of(rt: &Runtime, scope: &RootScope, path: &Path) -> Option<AgentFolder> {
    let folders = super::skills_folders(rt).into_iter();
    folders
        .filter(|(at, _, dir)| at == scope && path.parent() == Some(dir.as_path()))
        .find_map(|(_, kind, _)| match kind {
            RootKind::Harness(folder) => Some(folder),
            _ => None,
        })
}

fn split_copy_matches(
    rt: &Runtime,
    skill: &SkillName,
    scope: &RootScope,
    path: &Path,
    id: &str,
    copy: &serde_json::Value,
) -> bool {
    let project = match scope {
        RootScope::Global => serde_json::Value::Null,
        RootScope::Project(project) => serde_json::json!(project.0),
    };
    let Some(slot) = copy["slot"].as_str() else {
        return false;
    };
    path.ends_with(&skill.0)
        && own_folder_of(rt, scope, path).is_some_and(|folder| folder.key() == slot)
        && crate::ops_install::copy_deployment_id(
            scope,
            skill,
            path,
            SkillDestination::PerHarness,
            slot,
        ) == id
        && copy["deployment_id"] == id
        && copy["path"] == serde_json::json!(path)
        && copy["name"] == skill.0
        && copy["scope"] == super::scope_label(scope)
        && copy["project_path"] == project
        && matches!(
            copy["destination"].as_str(),
            Some("per_harness" | "per-harness")
        )
        && copy["disabled"] != true
}

// Split and its reversal leave the copy registrations in place. The
// saved deployment, each registered agent and the shared source must agree.
fn registered_split(
    rt: &Runtime,
    origin: &EventRecord,
    scope: &RootScope,
    paths: &[PathBuf],
    parked: Option<&ParkedSplit>,
    content: &str,
    since: DateTime<Utc>,
) -> bool {
    let Ok(copies) =
        serde_json::from_value::<Vec<crate::dto::SplitCopy>>(origin.payload["copies"].clone())
    else {
        return false;
    };
    let home = &rt.scope.home.lexical;
    let fs = rt.ports.fs.as_ref();
    let lock_path = crate::lock_file::global_lock_file_path(&rt.scope);
    if copies.len() != paths.len()
        || !original_file(rt, &crate::ops_install::registry_path(home), since)
        || (*scope == RootScope::Global && !original_file(rt, &lock_path, since))
    {
        return false;
    }
    let Ok(registry) = crate::ops_install::read_registry_document(fs, home) else {
        return false;
    };
    // Split ties only global copies to the source in the lock file.
    let lock = match scope {
        RootScope::Global => {
            crate::lock_file::read_lock_entry_value(fs, &lock_path, &origin.skill.0)
        }
        RootScope::Project(_) => Ok(None),
    };
    let Ok(lock) = lock else {
        return false;
    };
    let source = match &lock {
        Some(entry)
            if entry["source"]
                .as_str()
                .is_some_and(|source| !source.is_empty()) =>
        {
            &entry["source"]
        }
        Some(_) => return false,
        None => &serde_json::Value::Null,
    };
    copies.iter().zip(paths).all(|(copy, path)| {
        let folder = super::own_folder_holding(rt, scope, &copy.harness, path);
        // A turn-off parks the agent's copy instead of registering it.
        if parked.is_some_and(|parked| parked.slot == *path) {
            return copy.path == *path
                && original_parent(rt, path, since)
                && path.ends_with(&origin.skill.0)
                && own_folder_of(rt, scope, path)
                    .is_some_and(|folder| *folder.agent() == copy.harness);
        }
        let id = crate::ops_install::copy_deployment_id(
            scope,
            &origin.skill,
            path,
            SkillDestination::PerHarness,
            folder.key(),
        );
        let Some(entry) = registry.get("copies").and_then(|rows| rows.get(&id)) else {
            return false;
        };
        copy.path == *path
            && original_parent(rt, path, since)
            && split_copy_matches(rt, &origin.skill, scope, path, &id, entry)
            && entry["content_hash"] == content
            && entry["split_source"] == *source
    })
}

fn original_file(rt: &Runtime, file: &Path, since: DateTime<Utc>) -> bool {
    original_parent(rt, file, since)
        && crate::ports::resolve_config_link(rt.ports.fs.as_ref(), file)
            .is_ok_and(|path| path == file)
}

fn saved_entry(rt: &Runtime, backup: &Path, entry: &crate::events::BackupEntry) -> bool {
    entry.fingerprint.is_some()
        && crate::events::fingerprint_path(rt.ports.fs.as_ref(), &backup.join(&entry.relative))
            .is_ok_and(|hash| hash == entry.fingerprint)
}

fn saved_folder(rt: &Runtime, backup: &Path, entry: &crate::events::BackupEntry) -> bool {
    entry.is_dir && saved_entry(rt, backup, entry)
}

// Turning a shared skill off for one agent splits it, then parks that
// agent's copy with a note of where it came from. One Undo covers both.
struct ParkedSplit {
    slot: PathBuf,
    folder: PathBuf,
    note: PathBuf,
    // Names the project for every copy parked from it.
    marker: Option<PathBuf>,
}

fn parked_split(rt: &Runtime, origin: &EventRecord, scope: &RootScope) -> Option<ParkedSplit> {
    let off = &origin.payload["agent_off"];
    let agent = origin
        .harness
        .as_ref()
        .filter(|agent| off["agent"].as_str().map(AgentId::current) == Some(agent.as_str()))?;
    let slot = origin.payload["copies"]
        .as_array()?
        .iter()
        .find(|copy| copy["harness"] == off["agent"])
        .and_then(|copy| copy["path"].as_str())
        .map(PathBuf::from)?;
    let key = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(crate::park_layout::project_key(
            &rt.ports.fs.canonicalize(&project.0).ok()?,
        )),
    };
    let root = crate::identity::RootRef {
        scope: scope.clone(),
        kind: RootKind::Harness(super::own_folder_holding(rt, scope, agent, &slot)),
    };
    let parked = rt.scope.home.lexical.join(super::PARKED_ROOT_RELATIVE);
    let dir = crate::park_layout::parked_slot_dir(&parked, &root, key.as_deref())?;
    let folder = dir.join(&origin.skill.0);
    (off["parked_to"] == serde_json::json!(folder)).then(|| ParkedSplit {
        slot,
        folder,
        note: dir
            .join(crate::park_layout::COPY_ORIGIN_DIR)
            .join(&origin.skill.0),
        marker: key
            .and(dir.parent())
            .map(|project| project.join(crate::park_layout::PROJECT_ORIGIN_MARKER)),
    })
}

/// The backup holds this note, so it needs no second copy beside itself.
pub(super) fn remove_parked_note(
    rt: &Runtime,
    guard: &crate::ports::ExclusiveGuard,
    note: &Path,
    since: DateTime<Utc>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    if !original_file(rt, note, since) {
        return Err(move_changed());
    }
    fs.remove_file(guard, &crate::ports::confine(&rt.scope, fs, note)?)
        .map_err(|error| CoreError::io(note, error))
}

// A Split exchanges a shared folder and its links for real copies. A
// copy can occupy the very slot to which a link must return. Retry does
// only the unfinished work, but the next reversal needs the whole set.
pub(super) struct SplitRestore {
    pub work: serde_json::Value,
    pub reverse: serde_json::Value,
}

pub(super) fn split_restore(
    rt: &Runtime,
    previous_root: &Path,
    store: &dyn HistoryStore,
    origin: &EventRecord,
    row: &EventRecord,
    retry: bool,
) -> Option<SplitRestore> {
    use crate::events::{
        fingerprint_path, link_fingerprint, parse_restore_links, parse_restore_remove_copies,
        restore_backup_inverse, restore_backup_inverse_with_links, with_remove_copies,
        with_remove_links, with_write_back,
    };
    use serde_json::json;

    let saved = origin.inverse.as_ref()?;
    let inverse = row.inverse.as_ref()?;
    let (shared, Some(hash), None) = parse_restore_backup_inverse(saved)? else {
        return None;
    };
    let before = Fingerprint::parse(&hash).ok()?;
    let scope = recorded_scope(rt, origin)?;
    let base = match &scope {
        RootScope::Global => &rt.scope.home.lexical,
        RootScope::Project(project) => &project.0,
    };
    if [origin, row].iter().any(|event| {
        event.scope != origin.scope
            || event.project_path != origin.project_path
            || event.harness != origin.harness
            || event.payload["agent_off"] != origin.payload["agent_off"]
            || event.harness.is_some() != event.payload["agent_off"].is_object()
    }) || shared != base.join(UNIVERSAL_ROOT_RELATIVE).join(&row.skill.0)
        || origin.payload["from"] != saved["path"]
        || !original_copy(rt, origin, &shared)
        || !original_parent(rt, &shared, row.ts)
    {
        return None;
    }
    let mut copies = parse_restore_remove_copies(saved)
        .into_iter()
        .map(|(path, hash)| Some((path, Fingerprint::parse(&hash).ok()?)))
        .collect::<Option<Vec<_>>>()?;
    let parked = if origin.harness.is_some() {
        Some(parked_split(rt, origin, &scope)?)
    } else {
        None
    };
    let recorded = copies.clone();
    let mut slots: Vec<_> = copies.iter().map(|(path, _)| path.clone()).collect();
    if let Some(parked) = &parked {
        if slots.pop()? != parked.note
            || slots.pop()? != parked.folder
            || !original_way(rt, &parked.folder, row.ts)
            || !original_way(rt, &parked.note, row.ts)
        {
            return None;
        }
        copies.retain(|(path, _)| *path != parked.slot);
    }
    let paths: Vec<_> = copies.iter().map(|(path, _)| path.clone()).collect();
    let links = parse_restore_links(saved);
    let link_paths: Vec<_> = links.iter().map(|(path, _)| path).collect();
    let undo = |copies: &[(PathBuf, Fingerprint)]| {
        with_remove_copies(
            restore_backup_inverse_with_links(&shared, Some(&before), None, &links),
            copies,
        )
    };
    let redo = |paths: &[PathBuf]| {
        with_remove_links(
            with_write_back(restore_backup_inverse(&shared, None, Some(&before)), paths),
            &links,
        )
    };
    // The turn-off names the slot it parked from. Its reversals do not.
    let restoring_shared = *inverse == undo(&recorded) || *inverse == undo(&copies);
    // An ordinary Undo also takes down the marker of a project's last copy.
    let marker = parked
        .as_ref()
        .and_then(|parked| parked.marker.clone())
        .filter(|marker| {
            *inverse == redo(&[paths.as_slice(), std::slice::from_ref(marker)].concat())
        });
    if *saved != undo(&recorded)
        || (!restoring_shared && marker.is_none() && *inverse != redo(&paths))
        || paths.is_empty()
        || paths.iter().collect::<HashSet<_>>().len() != paths.len()
        || link_paths.iter().collect::<HashSet<_>>().len() != links.len()
        || origin.payload["links"] != json!(link_paths)
    {
        return None;
    }

    let dir = row.backup_dir.as_deref()?;
    let manifest = store.read_manifest(dir).ok()?;
    let fs = rt.ports.fs.as_ref();
    let entry = |path: &Path| manifest.entries.iter().find(|e| e.original == path);
    let backup = previous_root.join(dir);
    let original = entry(&shared)?;
    // Earlier Redos also backed up the slots a copy would occupy. Their
    // links come from the literal targets, never from file backups.
    if manifest.entries.iter().any(|e| {
        e.original != shared
            && !paths.contains(&e.original)
            && parked.as_ref().is_none_or(|parked| {
                e.original != parked.slot && Some(&e.original) != parked.marker.as_ref()
            })
    }) {
        return None;
    }
    let sample = if restoring_shared {
        if original.fingerprint.as_ref() != Some(&before) || !saved_folder(rt, &backup, original) {
            return None;
        }
        original
    } else {
        if original.fingerprint.is_some() {
            return None;
        }
        for (path, expected) in &copies {
            let copy = entry(path)?;
            let note = parked.as_ref().is_some_and(|parked| parked.note == *path);
            if copy.fingerprint.as_ref() != Some(expected)
                || copy.is_dir == note
                || !saved_entry(rt, &backup, copy)
            {
                return None;
            }
        }
        entry(paths.first()?)?
    };
    let ctx = OpContext::uncancellable(crate::identity::CorrelationId(row.id.0.clone()));
    let content = super::skill_content_hash(fs, &ctx, &backup.join(&sample.relative)).ok()?;
    if !registered_split(
        rt,
        origin,
        &scope,
        &slots,
        parked.as_ref(),
        &content,
        row.ts,
    ) {
        return None;
    }

    let roots = super::skills_folders(rt);
    let mut remaining_links = Vec::new();
    let mut remaining_copies = Vec::new();
    let mut write_back = Vec::new();
    let mut work = inverse.clone();
    let live = fingerprint_path(fs, &shared).ok()?;
    if live.as_ref() != (!restoring_shared).then_some(&before) {
        if !retry || live.as_ref() != restoring_shared.then_some(&before) {
            return None;
        }
        work["post_fingerprint"] = inverse["pre_fingerprint"].clone();
    }
    for (link, target) in &links {
        let parent = link.parent()?;
        if !original_parent(rt, link, row.ts)
            || link.file_name() != shared.file_name()
            || !roots.iter().any(|(owner, kind, root)| {
                *owner == scope
                    && root == parent
                    && matches!(kind, RootKind::Harness(_) | RootKind::Legacy(_))
            })
            || !leads_to(fs, link, target, &shared)
        {
            return None;
        }
    }
    if let Some(marker) = &marker {
        let named = entry(marker)?;
        let live = fingerprint_path(fs, marker).ok()?;
        if named.is_dir
            || !original_way(rt, marker, row.ts)
            || !saved_entry(rt, &backup, named)
            || (live.is_some() && live != named.fingerprint)
        {
            return None;
        }
        if live.is_none() {
            write_back.push(marker.clone());
        }
    } else if !restoring_shared {
        // Another parked copy kept the marker then, so this record has no
        // backup of it. Without the marker no scan finds the copy Redo parks.
        if let (RootScope::Project(project), Some(marker)) = (
            &scope,
            parked.as_ref().and_then(|parked| parked.marker.as_ref()),
        ) {
            if !original_way(rt, marker, row.ts)
                || fs.read_capped(marker, 4096).ok()? != project.0.to_string_lossy().as_bytes()
            {
                return None;
            }
        }
    }
    let slot = parked.as_ref().map(|parked| &parked.slot);
    for path in paths.iter().chain(
        link_paths
            .into_iter()
            .chain(slot.filter(|slot| links.iter().all(|(link, _)| link != *slot)))
            .filter(|p| !paths.contains(p)),
    ) {
        let live = fingerprint_path(fs, path).ok()?;
        let link = links.iter().find(|(p, _)| p == path);
        let copy = copies.iter().find(|(p, _)| p == path);
        let linked = link.map(|(_, target)| link_fingerprint(target));
        let copied = copy.map(|(_, fingerprint)| fingerprint);
        let (start, end) = if restoring_shared {
            (copied, linked.as_ref())
        } else {
            (linked.as_ref(), copied)
        };
        if live.as_ref() != start && !(retry && (live.is_none() || live.as_ref() == end)) {
            return None;
        }
        if restoring_shared {
            if let Some(copy) = copy.filter(|_| live.as_ref() == copied) {
                remaining_copies.push(copy.clone());
            }
        } else {
            if let Some(link) = link.filter(|_| live == linked) {
                remaining_links.push(link.clone());
            }
            if copy.is_some() && live.as_ref() != copied {
                write_back.push(path.clone());
            }
        }
    }
    if retry || parked.is_some() {
        let obj = work.as_object_mut()?;
        obj.remove("remove_copies");
        obj.remove("remove_links");
        obj.remove("write_back");
        work = with_remove_copies(
            with_remove_links(with_write_back(work, &write_back), &remaining_links),
            &remaining_copies,
        );
    }
    Some(SplitRestore {
        work,
        reverse: if restoring_shared {
            redo(&paths)
        } else {
            undo(&copies)
        },
    })
}

// A split update changes only the content hash of each registered copy
// and, if all copies updated, may advance the source's folder hash.
fn split_update_matches(
    rt: &Runtime,
    origin: &EventRecord,
    inverse: &serde_json::Value,
    paths: &[&PathBuf],
) -> bool {
    let Some(saved) = &origin.inverse else {
        return false;
    };
    let (Some(edits), Some(original)) = (
        inverse["registry_undo"].as_array(),
        saved["registry_undo"].as_array(),
    ) else {
        return false;
    };
    if origin.payload["destinations"] != serde_json::json!(paths)
        || saved["restore_paths"] != origin.payload["destinations"]
        || edits.len() != paths.len()
        || original.len() != paths.len()
    {
        return false;
    }
    let home = &rt.scope.home.lexical;
    let name = &origin.skill.0;
    let lock_path = crate::lock_file::global_lock_file_path(&rt.scope);
    let Ok(Some(live)) =
        crate::lock_file::read_lock_entry_value(rt.ports.fs.as_ref(), &lock_path, name)
    else {
        return false;
    };
    let Some(source) = live["source"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    let only_hash_changed = |edit: &serde_json::Value, field: &str| {
        let mut before = edit["previous"].clone();
        let after = &edit["expected"];
        if !before[field].is_string() || !after[field].is_string() {
            return false;
        }
        before[field] = after[field].clone();
        before == *after
    };
    let lock = &inverse["lock_row_undo"];
    if !lock.is_null()
        && (lock["path"] != serde_json::json!(lock_path)
            || lock["skill"] != *name
            || lock["version"] != 3
            || lock["previous"]["source"] != source
            || !only_hash_changed(lock, "skillFolderHash"))
    {
        return false;
    }
    for (edit, &path) in edits.iter().zip(paths) {
        let copy = &edit["previous"];
        let Some(id) = edit["id"].as_str() else {
            return false;
        };
        if !split_copy_matches(rt, &origin.skill, &RootScope::Global, path, id, copy)
            || edit["root"] != serde_json::json!(home)
            || edit["key"] != "copies"
            || copy["split_source"] != source
            || !only_hash_changed(edit, "content_hash")
        {
            return false;
        }
    }
    // A Redo must reverse the same set of changes in the same direction.
    [("previous", "expected"), ("expected", "previous")]
        .into_iter()
        .any(|(before, after)| {
            let matches = |edit: &serde_json::Value, old: &serde_json::Value| {
                edit["previous"] == old[before] && edit["expected"] == old[after]
            };
            matches(lock, &saved["lock_row_undo"])
                && edits
                    .iter()
                    .zip(original)
                    .all(|(edit, old)| matches(edit, old))
        })
}

// Add and Remove exchange a folder and an empty slot. Update exchanges
// two versions. Each needs the corresponding saved owner information.
// The same checks apply in either direction, including a released Redo.
fn folder_inverse(
    rt: &Runtime,
    store: &dyn HistoryStore,
    origin: &EventRecord,
    row: &EventRecord,
    inverse: &serde_json::Value,
) -> bool {
    let Some((path, pre, post)) = parse_restore_backup_inverse(inverse) else {
        return false;
    };
    let name = &row.skill.0;
    let Some(scope) = recorded_scope(rt, origin) else {
        return false;
    };
    let (base, lock_path, lock_version) = match &scope {
        RootScope::Global => (
            &rt.scope.home.lexical,
            crate::lock_file::global_lock_file_path(&rt.scope),
            3,
        ),
        RootScope::Project(project) => (
            &project.0,
            crate::lock_file::project_lock_file_path(&project.0),
            1,
        ),
    };
    let update = origin.kind() == Some(EventKind::Update);
    let split = update && origin.payload["split_copies"] == true;
    let install = origin.kind() == Some(EventKind::Install);
    let (recorded, owner) = match origin.kind() {
        Some(EventKind::Remove) if pre.is_some() != post.is_some() => ("from", "owner_kind"),
        Some(EventKind::Install) if pre.is_some() != post.is_some() => ("destination", "method"),
        Some(EventKind::Update) if pre.is_some() && post.is_some() => ("destination", "method"),
        _ => return false,
    };
    if row.scope != origin.scope
        || row.project_path != origin.project_path
        || (split && scope != RootScope::Global)
        || (!split && origin.payload[recorded] != inverse["path"])
        || ((update || install) && !split && path != base.join(UNIVERSAL_ROOT_RELATIVE).join(name))
        || inverse["op"] != "restore_backup"
        || path.file_name().and_then(|s| s.to_str()) != Some(name)
        || !inverse["pre_fingerprint"].is_string()
        || !inverse["post_fingerprint"].is_string()
        || pre
            .iter()
            .chain(&post)
            .any(|f| Fingerprint::parse(f).is_err())
        || !inverse.as_object().is_some_and(|obj| {
            obj.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "op" | "path"
                        | "pre_fingerprint"
                        | "post_fingerprint"
                        | "links"
                        | "remove_links"
                        | "secondary_post"
                        | "lock_row_undo"
                        | "registry_undo"
                ) || (split && row.id == origin.id && k == "restore_paths")
            })
        })
    {
        return false;
    }
    let targets = crate::skills_cli_agents::cli_removal_targets(base, &scope, name)
        .into_iter()
        .chain(crate::skills_cli_agents::cli_unlink_targets(
            base, &scope, name,
        ))
        .chain(
            super::skills_folders(rt)
                .into_iter()
                .filter(|(owner, _, _)| *owner == scope)
                .map(|(_, _, root)| root.join(name)),
        )
        .collect::<HashSet<_>>();
    let links = crate::events::parse_restore_links(inverse);
    let remove = crate::events::parse_restore_remove_links(inverse);
    let copies = crate::events::parse_restore_secondary_post(inverse);
    let count = |key: &str| {
        inverse
            .get(key)
            .map_or(Some(0), |v| v.as_array().map(Vec::len))
    };
    let distinct: HashSet<_> = std::iter::once(&path)
        .chain(copies.iter().map(|(p, _)| p))
        .chain(links.iter().chain(&remove).map(|(p, _)| p))
        .collect();
    let fs = rt.ports.fs.as_ref();
    if distinct.len() != 1 + copies.len() + links.len() + remove.len()
        || distinct
            .iter()
            .any(|p| !targets.contains(*p) || !original_parent(rt, p, row.ts))
        || (pre.is_some() && !remove.is_empty())
        || (post.is_some() && !links.is_empty())
        || count("links") != Some(links.len())
        || count("remove_links") != Some(remove.len())
        || count("secondary_post") != Some(copies.len())
        || links
            .iter()
            .chain(&remove)
            .any(|(link, to)| !leads_to(fs, link, to, &path))
        || copies.iter().any(|(_, fingerprint)| {
            if post.is_some() {
                Fingerprint::parse(fingerprint).is_err()
            } else {
                fingerprint != "absent"
            }
        })
    {
        return false;
    }
    if update {
        // An update can turn an agent folder into a link. After Undo the
        // live folder is back, but the backup for Redo contains that link.
        if distinct.iter().any(|p| {
            !fs.symlink_metadata(p)
                .is_ok_and(|m| m.kind == FileKind::Dir)
        }) {
            return false;
        }
        if split {
            let paths = std::iter::once(&path)
                .chain(copies.iter().map(|(p, _)| p))
                .collect::<Vec<_>>();
            return original_file(rt, &crate::ops_install::registry_path(base), row.ts)
                && original_file(rt, &lock_path, row.ts)
                && split_update_matches(rt, origin, inverse, &paths);
        }
        if !copies.is_empty() {
            let Some(manifest) = row
                .backup_dir
                .as_deref()
                .and_then(|dir| store.read_manifest(dir).ok())
            else {
                return false;
            };
            if manifest.entries.len() != distinct.len()
                || manifest
                    .entries
                    .iter()
                    .any(|entry| !entry.is_dir || !distinct.contains(&entry.original))
            {
                return false;
            }
        }
    }
    match origin.payload[owner].as_str() {
        Some("skills_sh") => {
            let Ok(locks) = crate::lock_file::LockRowUndo::from_inverse(inverse) else {
                return false;
            };
            // Releases up to 0.5.6 did not save the lock file entry of a project skill
            // they removed. Undo could not put it back.
            let [lock] = locks.as_slice() else {
                return false;
            };
            let slots_match = if install {
                // A local Git pack records an empty lock slot on both sides.
                // Missing evidence and explicit absence are different.
                let added = if row.id == origin.id {
                    Cow::Borrowed(inverse)
                } else {
                    let Some(edit) = install_inverse(rt, origin) else {
                        return false;
                    };
                    without_preferences(edit)
                };
                let (occupied, present, empty, link_key) = if post.is_some() {
                    ("post_fingerprint", "expected", "previous", "remove_links")
                } else {
                    ("pre_fingerprint", "previous", "expected", "links")
                };
                let saved = &added["lock_row_undo"];
                let slot = &inverse["lock_row_undo"];
                // An ordinary Undo can leave a Redo with no preference
                // writes even when the original Add saved preferences.
                inverse["registry_undo"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
                    && copies.is_empty()
                    && added["path"] == inverse["path"]
                    && added["post_fingerprint"] == inverse[occupied]
                    && added["remove_links"] == inverse[link_key]
                    && slot.get(empty).is_some_and(serde_json::Value::is_null)
                    && slot.get(present) == saved.get("expected")
                    && slot["path"] == saved["path"]
                    && slot["skill"] == saved["skill"]
                    && slot["version"] == saved["version"]
            } else {
                // Released update reversals can include a null registry field.
                inverse["registry_undo"].is_null()
                    && lock.previous.is_some() == pre.is_some()
                    && lock.expected.is_some() == post.is_some()
            };
            slots_match
                && lock.path == lock_path
                && original_file(rt, &lock.path, row.ts)
                && lock.version == lock_version
                && lock.skill == *name
                && lock
                    .previous
                    .iter()
                    .chain(&lock.expected)
                    .all(|entry| entry["source"].as_str().is_some_and(|s| !s.is_empty()))
        }
        Some("copy") => {
            let edit = &inverse["registry_undo"][0];
            let id = if update {
                crate::ops_install::copy_deployment_id(
                    &scope,
                    &row.skill,
                    &path,
                    SkillDestination::Universal,
                    "universal",
                )
            } else {
                origin.payload["deployment_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            };
            let matches = |key: &str, present: bool| {
                edit.get(key).is_some_and(|entry| {
                    if present {
                        entry["path"] == inverse["path"]
                            && (!update || entry["deployment_id"] == id)
                    } else {
                        entry.is_null()
                    }
                })
            };
            inverse["lock_row_undo"].is_null()
                && original_file(rt, &crate::ops_install::registry_path(base), row.ts)
                && (!update || copies.is_empty())
                && count("registry_undo") == Some(1)
                && edit["root"] == serde_json::json!(base)
                && edit["key"] == "copies"
                && !id.is_empty()
                && edit["id"] == id
                && matches("previous", pre.is_some())
                && matches("expected", post.is_some())
        }
        _ => false,
    }
}

fn original_copy(rt: &Runtime, origin: &EventRecord, dir: &Path) -> bool {
    // Earlier releases stored the scope only in the deployment ID.
    let unnamed = origin.scope.is_none() && origin.project_path.is_none();
    let Some(owner) = unnamed
        .then_some(RootScope::Global)
        .or_else(|| recorded_scope(rt, origin))
        .filter(|_| !super::plugin_owns_path(rt, dir))
    else {
        return false;
    };
    super::skills_folders(rt)
        .into_iter()
        .any(|(scope, kind, root)| {
            let Some(name) = dir.file_name() else {
                return false;
            };
            if scope != owner || !in_original_root(rt, dir, &root, origin.ts) {
                return false;
            }
            let destination = match kind {
                RootKind::Universal => SkillDestination::Universal,
                RootKind::Harness(_) | RootKind::Legacy(_) => SkillDestination::PerHarness,
                _ => return false,
            };
            let slot = super::harness_slot_for_kind(&kind);
            origin.payload["deployment_id"]
                == crate::ops_install::copy_deployment_id(
                    &scope,
                    &origin.skill,
                    &root.join(name),
                    destination,
                    &slot,
                )
        })
}

// Either invocation file can be the primary one. Redo must address the
// exact same set of files on the original copy.
fn invocation_files(
    rt: &Runtime,
    origin: &EventRecord,
    saved: &serde_json::Value,
    inverse: &serde_json::Value,
    path: &Path,
    header_present: bool,
    secondary_count: usize,
) -> bool {
    if saved["invocation_files"] != true || inverse["invocation_files"] != true {
        return false;
    }
    let policy = Path::new("agents/openai.yaml");
    let dir = if path.ends_with(policy) {
        path.parent().and_then(Path::parent)
    } else if path.ends_with("SKILL.md") && header_present {
        path.parent()
    } else {
        None
    };
    let Some(dir) = dir.filter(|dir| original_copy(rt, origin, dir)) else {
        return false;
    };
    if !rt
        .ports
        .fs
        .symlink_metadata(&dir.join("SKILL.md"))
        .is_ok_and(|f| f.kind == FileKind::File)
    {
        return false;
    }
    let yaml = dir.join(policy);
    for edit in [saved, inverse] {
        match edit.get("secondary_post") {
            None if secondary_count == 0 => {}
            Some(entries) if path.ends_with("SKILL.md") && secondary_count == 1 => {
                let Some([entry]) = entries.as_array().map(Vec::as_slice) else {
                    return false;
                };
                if entry["path"].as_str().map(Path::new) != Some(&yaml) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn file_inverse(
    rt: &Runtime,
    store: &dyn HistoryStore,
    origin: &EventRecord,
    row: &EventRecord,
) -> Result<bool, CoreError> {
    let (Some(saved), Some(inverse), Some(backup)) =
        (&origin.inverse, &row.inverse, row.backup_dir.as_deref())
    else {
        return Ok(false);
    };
    let Some((path, pre, post)) = parse_restore_backup_inverse(inverse) else {
        return Ok(false);
    };
    if row.scope != origin.scope
        || row.project_path != origin.project_path
        || saved["path"] != inverse["path"]
        || inverse["op"] != "restore_backup"
        || !inverse["pre_fingerprint"].is_string()
        || !inverse["post_fingerprint"].is_string()
        || !inverse.as_object().is_some_and(|obj| {
            obj.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "op" | "path"
                        | "pre_fingerprint"
                        | "post_fingerprint"
                        | "invocation_files"
                        | "secondary_post"
                )
            })
        })
    {
        return Ok(false);
    }
    let secondary = crate::events::parse_restore_secondary_post(inverse);
    if origin.kind() == Some(EventKind::ListingSettingChange) {
        let key = &origin.skill.0;
        let before = &saved["pre_fingerprint"];
        let after = &saved["post_fingerprint"];
        let pair = (&inverse["pre_fingerprint"], &inverse["post_fingerprint"]);
        if origin.payload["setting"] != *key
            || origin.scope.is_some()
            || origin.project_path.is_some()
            || origin.harness != Some(crate::listing_setting_edit::client(key)?)
            || row.harness != origin.harness
            || saved["op"] != "restore_backup"
            || after == "absent"
            || inverse.get("invocation_files").is_some()
            || inverse.get("secondary_post").is_some()
            || before == after
            || (pair != (before, after) && pair != (after, before))
            || crate::listing_setting_edit::editable_path(rt, &path).is_none()
            || crate::listing_visibility::chezmoi_source(rt, &path).is_some()
            || crate::listing_visibility::listing_setting_file(rt, None, key)? != path
        {
            return Ok(false);
        }
    } else if !invocation_files(
        rt,
        origin,
        saved,
        inverse,
        &path,
        pre.is_some() && post.is_some(),
        secondary.len(),
    ) {
        return Ok(false);
    }
    let manifest = store.read_manifest(backup)?;
    if manifest.entries.len() != secondary.len() + 1 {
        return Ok(false);
    }
    for (file, expected) in std::iter::once((&path, post.as_deref().unwrap_or("absent")))
        .chain(secondary.iter().map(|(file, hash)| (file, hash.as_str())))
    {
        let Some(entry) = manifest
            .entries
            .iter()
            .find(|entry| &entry.original == file)
        else {
            return Ok(false);
        };
        if (expected != "absent" && Fingerprint::parse(expected).is_err())
            || crate::ports::confine_recorded_file(&rt.scope, rt.ports.fs.as_ref(), file).is_err()
            || entry.fingerprint.is_none() != entry.relative.is_empty()
            || (file == &path
                && entry.fingerprint.as_ref().map(Fingerprint::bare_hex) != pre.as_deref())
        {
            return Ok(false);
        }
        if let Some(hash) = &entry.fingerprint {
            if entry.is_dir
                || crate::events::regular_file_fingerprint(
                    &store.read_backup_bytes(backup, &entry.relative)?,
                ) != *hash
            {
                return Ok(false);
            }
        }
    }
    unchanged_since(rt, store, row, inverse, published_retry(store, row, false)?)
}

fn unchanged_since(
    rt: &Runtime,
    store: &dyn HistoryStore,
    row: &EventRecord,
    inverse: &serde_json::Value,
    retry: bool,
) -> Result<bool, CoreError> {
    let mut live = super::LivePaths::new(rt);
    let recovered;
    let edit = if retry {
        recovered = super::recover_saved_entries(&mut live, store, row, inverse, false)?;
        &recovered
    } else {
        inverse
    };
    Ok(super::changed_since(&mut live, edit)?.is_none())
}

fn original_agent_folder(
    roots: &[(RootScope, RootKind, PathBuf)],
    row: &EventRecord,
    folder: &Path,
) -> bool {
    roots.iter().any(|(scope, kind, dir)| {
        *scope == RootScope::Global
            && dir == folder
            && kind.owner().is_some()
            && kind.owner() == row.harness.as_ref()
    })
}

fn original_agent_link(
    rt: &Runtime,
    roots: &[(RootScope, RootKind, PathBuf)],
    row: &EventRecord,
    link: &Path,
) -> bool {
    link.file_name().and_then(|s| s.to_str()) == Some(row.skill.0.as_str())
        && link
            .parent()
            .is_some_and(|dir| original_agent_folder(roots, row, dir))
        && original_parent(rt, link, row.ts)
        && !super::plugin_owns_path(rt, link)
}

// A converted folder has two records after startup import. The active
// one maintains the links, the old one owns the event and its Redo.
fn converted_link(
    rt: &Runtime,
    previous: &dyn HistoryStore,
    current: &dyn HistoryStore,
    origin: &EventRecord,
    row: &EventRecord,
    retry: Option<&EventRecord>,
) -> Result<Option<LinkUndo>, CoreError> {
    use crate::ops_materialize::{
        fingerprint, parked_skills_from_root, relative_link_target, repair_inverse,
    };
    let (Some(agent), Some(root), Some(saved), Some(inverse)) = (
        &origin.harness,
        origin.payload["root"].as_str().map(Path::new),
        &origin.inverse,
        &row.inverse,
    ) else {
        return Ok(None);
    };
    let fs = rt.ports.fs.as_ref();
    let shared = rt.scope.home.lexical.join(UNIVERSAL_ROOT_RELATIVE);
    let belongs = |event: &EventRecord| {
        event.harness == origin.harness
            && event.skill == origin.skill
            && event.backup_dir.is_none()
            && event.scope.is_none()
            && event.project_path.is_none()
    };
    if !belongs(origin) || !belongs(row) {
        return Ok(None);
    }
    let Some(old) = previous.converted_root(root)? else {
        return Ok(None);
    };
    // Converting the same folder again starts a new set of choices.
    let Some(id) = old.created_by else {
        return Ok(None);
    };
    let Some(conversion) = previous.get(&EventId(id))? else {
        return Ok(None);
    };
    if conversion.kind() != Some(EventKind::ExplodeSharedDir)
        || conversion.status != EventStatus::Done
        || (conversion.reverted_by.is_some() && conversion.id != row.id)
        || conversion.harness != origin.harness
        || conversion.ts > origin.ts
        || conversion.payload["root"] != origin.payload["root"]
        || conversion.payload["shared_root"] != serde_json::json!(shared)
        || old.harness != agent.as_str()
        || old.shared_root != shared
    {
        return Ok(None);
    }
    let active = current.converted_root(root)?;
    if active.as_ref().is_some_and(|record| {
        record.harness != old.harness || record.shared_root != shared || record.created_by.is_some()
    }) {
        return Ok(None);
    }
    if retry.is_some_and(|attempt| {
        !belongs(attempt) || row.reverted_by.as_ref().is_some_and(|id| id != &attempt.id)
    }) {
        return Ok(None);
    }
    let roots = super::skills_folders(rt);
    if origin.kind() == Some(EventKind::ExplodeSharedDir) {
        if row.id != conversion.id
            || (row.reverted_by.is_some() && retry.is_none())
            || !row.skill.0.is_empty()
            || !original_agent_folder(&roots, row, root)
            || !original_parent(rt, root, row.ts)
            || super::plugin_owns_path(rt, root)
            || !original_entry(rt, &shared, row.ts)
        {
            return Ok(None);
        }
        return crate::ops_materialize::previous_conversion(
            rt,
            previous,
            current,
            row,
            retry,
            active.as_ref(),
        );
    }
    let name = &row.skill.0;
    let link = root.join(name);
    let source = shared.join(name);
    if active.is_none()
        || !original_agent_link(rt, &roots, row, &link)
        || !original_entry(rt, root, row.ts)
        || !original_entry(rt, &source, row.ts)
        || !fs
            .symlink_metadata(&source.join("SKILL.md"))
            .is_ok_and(|m| m.kind == FileKind::File)
        || parked_skills_from_root(fs, &rt.scope, root).contains(name)
    {
        return Ok(None);
    }
    let literal = relative_link_target(fs, root, &source);
    let unlink = repair_inverse(&link, Some(&literal), None);
    let relink = repair_inverse(&link, None, Some(&literal));
    match origin.kind() {
        Some(EventKind::UnlinkHarness)
            if saved == &unlink && origin.payload.get("target").is_none() => {}
        Some(EventKind::RelinkHarness)
            if saved == &relink && origin.payload["target"] == serde_json::json!(source) => {}
        _ => return Ok(None),
    }
    let off = inverse == &unlink;
    if (!off && inverse != &relink) || previous.converted_skills_off(root)?.contains(name) != off {
        return Ok(None);
    }
    let live = fingerprint(fs, &link)?;
    if inverse["post_fingerprint"] == live
        && current.converted_skills_off(root)?.contains(name) == off
    {
        return Ok(Some(LinkUndo::Change));
    }
    // A crash can leave the link written and either active choice. Only
    // the pending mirror of this exact change can finish without writing it.
    let Some(attempt) = retry else {
        return Ok(None);
    };
    let mut mirror = if off { relink } else { unlink };
    if attempt
        .inverse
        .as_ref()
        .is_some_and(|edit| edit["post_fingerprint"].is_null())
    {
        mirror["post_fingerprint"] = serde_json::Value::Null;
    }
    Ok(
        (attempt.inverse.as_ref() == Some(&mirror) && inverse["pre_fingerprint"] == live)
            .then(|| LinkUndo::Finish(attempt.id.clone())),
    )
}

// Link repairs save the link itself, not a copy of the skill. Never revive a
// dangling link that would now give an agent access to a different copy.
fn link_repair_matches(
    rt: &Runtime,
    previous: &dyn HistoryStore,
    current: &dyn HistoryStore,
    origin: &EventRecord,
    row: &EventRecord,
) -> bool {
    use crate::ops_materialize::{is_absent, read_link_entry, repair_inverse};

    let (Some(saved), Some(inverse), Some(link)) = (
        &origin.inverse,
        &row.inverse,
        origin.payload["link"].as_str().map(Path::new),
    ) else {
        return false;
    };
    let (Some(root), Some(old)) = (link.parent(), saved["target"].as_str().map(Path::new)) else {
        return false;
    };
    let name = row.skill.0.as_str();
    let roots = super::skills_folders(rt);
    if [origin, row].iter().any(|event| {
        event.backup_dir.is_some() || event.project_path.is_some() || event.scope.is_some()
    }) || row.harness != origin.harness
        || !original_agent_link(rt, &roots, row, link)
        // Converted folders have a second source of truth for link choices.
        || !matches!(previous.converted_root(root), Ok(None))
        || !matches!(current.converted_root(root), Ok(None))
    {
        return false;
    }

    let fs = rt.ports.fs.as_ref();
    let known_copy = |path: &Path| {
        path != link
            && path.file_name().and_then(|s| s.to_str()) == Some(name)
            && roots
                .iter()
                .any(|(scope, _, dir)| *scope == RootScope::Global && path.parent() == Some(dir))
            && !super::plugin_owns_path(rt, path)
    };
    let missing = crate::fsops::join_lexical(root, old);
    if !known_copy(&missing)
        || !is_absent(fs, &missing)
        || crate::ports::confine_recorded_file(&rt.scope, fs, &missing).is_err()
        || (old != missing
            && old != crate::ops_materialize::relative_link_target(fs, root, &missing))
    {
        return false;
    }
    let replacement = match origin.kind() {
        Some(EventKind::RepairRemoveLink) if origin.payload.get("target").is_none() => None,
        Some(EventKind::RepairRelinkLink) => {
            let Some(path) = origin.payload["target"].as_str().map(Path::new) else {
                return false;
            };
            if !known_copy(path)
                || !original_entry(rt, path, row.ts)
                || !fs
                    .symlink_metadata(&path.join("SKILL.md"))
                    .is_ok_and(|f| f.kind == FileKind::File)
            {
                return false;
            }
            Some(path)
        }
        _ => return false,
    };
    if *saved != repair_inverse(link, Some(old), replacement) {
        return false;
    }
    let expected = if inverse == saved {
        replacement
    } else if *inverse == repair_inverse(link, replacement, Some(old)) {
        Some(old)
    } else {
        return false;
    };
    match expected {
        None => is_absent(fs, link),
        Some(target) => {
            read_link_entry(fs, link).is_ok_and(|p| p.as_os_str() == target.as_os_str())
        }
    }
}

// A move has no backup. Bind both ends to the same copy and slot.
// The opposite move keeps any edits inside that folder.
fn move_matches(rt: &Runtime, row: &EventRecord) -> bool {
    let parked = row.kind() == Some(EventKind::Park);
    let name = &row.skill.0;
    let (Some(from), Some(to), Some(links)) = (
        row.payload["from"].as_str().map(Path::new),
        row.payload["to"].as_str().map(Path::new),
        row.payload["links"].as_array(),
    ) else {
        return false;
    };
    let (active, slot) = if parked { (from, to) } else { (to, from) };
    let fs = rt.ports.fs.as_ref();
    let vacant = |path: &Path| {
        fs.symlink_metadata(path)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    let Some(owner) = recorded_scope(rt, row) else {
        return false;
    };
    if row.backup_dir.is_some()
        || row.payload.get("dotagents").is_some()
        || row.inverse.is_some()
        || active.file_name().and_then(|n| n.to_str()) != Some(name)
        || !original_parent(rt, from, row.ts)
        || !vacant(from)
        || !original_entry(rt, to, row.ts)
        || !fs
            .symlink_metadata(&to.join("SKILL.md"))
            .is_ok_and(|f| f.kind == FileKind::File)
        || super::plugin_owns_path(rt, active)
    {
        return false;
    }

    let roots = super::skills_folders(rt);
    let Some((scope, kind, _)) = roots.iter().find(|(scope, kind, root)| {
        *scope == owner
            && active.parent() == Some(root)
            && crate::park_layout::slot_for(kind).is_some()
    }) else {
        return false;
    };
    let origin = crate::identity::RootRef {
        scope: scope.clone(),
        kind: kind.clone(),
    };
    let root = rt.scope.home.lexical.join(super::PARKED_ROOT_RELATIVE);
    let key = match &owner {
        RootScope::Global => None,
        RootScope::Project(project) => fs
            .canonicalize(&project.0)
            .ok()
            .map(|path| crate::park_layout::project_key(&path)),
    };
    let Some(dir) = crate::park_layout::parked_slot_dir(&root, &origin, key.as_deref()) else {
        return false;
    };
    let marker = dir.join(crate::park_layout::COPY_ORIGIN_DIR).join(name);
    // A legacy flat copy can occupy the slot itself. Undo must leave that
    // second skill in place even when Park would normally migrate it.
    if slot != dir.join(name)
        || !vacant(&dir.join("SKILL.md"))
        || !original_parent(rt, &marker, row.ts)
    {
        return false;
    }
    if parked {
        if serde_json::from_value::<RootRef>(row.payload["origin"].clone())
            .ok()
            .as_ref()
            != Some(&origin)
            || row.payload["link_targets"]
                .as_object()
                .is_none_or(|targets| targets.len() != links.len())
            || !original_copy(rt, row, active)
            || !fs
                .symlink_metadata(&marker)
                .is_ok_and(|f| f.kind == FileKind::File)
            || !fs.read_capped(&marker, 16 * 1024).is_ok_and(|bytes| {
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    return false;
                };
                let mut lines = text.lines();
                let Some(relative) = lines.next() else {
                    return false;
                };
                super::origin_root_relative(rt, &origin, active).as_deref() == Some(relative)
                    && lines.next().is_some_and(|owner| {
                        serde_json::from_str::<super::LifecycleOwnerKind>(owner).is_ok()
                    })
                    && lines.next().is_none()
            })
        {
            return false;
        }
    } else if !vacant(&marker)
        || row.payload["deployment_id"]
            // Every parked copy lives under the home folder, a project's too.
            != crate::ops_install::copy_deployment_id(
                &RootScope::Global,
                &row.skill,
                slot,
                SkillDestination::Universal,
                &super::harness_slot_for_kind(&RootKind::Parked),
            )
    {
        return false;
    }

    let mut recorded = HashSet::new();
    for link in links {
        let Some(path) = link.as_str().map(Path::new) else {
            return false;
        };
        if path == active
            || !recorded.insert(path)
            || !original_parent(rt, path, row.ts)
            || !roots
                .iter()
                .any(|(scope, _, root)| *scope == owner && root.join(name) == path)
        {
            return false;
        }
        let target = if parked {
            if !vacant(path) {
                return false;
            }
            row.payload["link_targets"]
                .get(path.to_string_lossy().as_ref())
                .and_then(|t| t.as_str())
                .map(std::path::PathBuf::from)
        } else {
            if !same_place(rt, path, active) {
                return false;
            }
            fs.read_link(path).ok()
        };
        if target.is_none_or(|t| !leads_to(fs, path, &t, active)) {
            return false;
        }
    }
    // Parking again must not take down an agent link that appeared later.
    parked
        || !roots.iter().any(|(scope, _, root)| {
            let path = root.join(name);
            *scope == owner
                && !recorded.contains(path.as_path())
                && fs
                    .symlink_metadata(&path)
                    .is_ok_and(|f| f.kind == FileKind::Symlink)
                && same_place(rt, &path, active)
        })
}

// Reuse the ordinary writer with the previous lease. Opening a new session
// here would try to lock the home twice and run maintenance on inactive data.
pub(super) fn move_back(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RestoreRequest,
    row: &EventRecord,
    mut session: crate::ports::MutationSession,
) -> Result<RestoreOutcome, CoreError> {
    if !crate::ops_agent_switch::is_switch(row) {
        check_folder_move(rt, ctx, row, &mut session)?;
    }
    let outcome = crate::ops_undo_move::restore_move(rt, ctx, req, Some(&mut session))?
        .ok_or_else(move_changed)?;
    session.finish(rt, ctx);
    Ok(outcome)
}

fn check_folder_move(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
    session: &mut crate::ports::MutationSession,
) -> Result<(), CoreError> {
    session.fresh = super::scan_inner(
        rt,
        ctx,
        &crate::dto::ScanRequest {
            skills: vec![row.skill.clone()],
            ..Default::default()
        },
    )?;
    let parked = row.kind() == Some(EventKind::Park);
    let path = Path::new(row.payload["to"].as_str().ok_or_else(move_changed)?);
    let copy = crate::ops_undo_move::find_by_path(&session.fresh, &row.skill, path, parked)
        .ok_or_else(move_changed)?;
    let fs = rt.ports.fs.as_ref();
    if !move_matches(rt, row) || copy.is_symlink || copy.plugin.is_some() {
        return Err(move_changed());
    }
    if parked {
        let source = super::find_active_park_row(session.store.as_ref(), &row.skill, path, fs)?;
        if source.is_none_or(|source| source.id != row.id) {
            return Err(move_changed());
        }
    } else {
        let skill = super::resolve_skill(&session.fresh, &copy.id)?;
        let links = super::park_links(fs, skill, copy);
        let recorded = super::park_row_links(&row.payload);
        if links.len() != recorded.len()
            || links.iter().any(|path| !recorded.contains(path))
            || crate::ops_park_dotagents::plan_park(rt, copy, &row.skill)?.is_some()
            || super::park_destination(rt, copy, &row.skill)?.1
                != Path::new(row.payload["from"].as_str().ok_or_else(move_changed)?)
        {
            return Err(move_changed());
        }
    }
    Ok(())
}

fn move_changed() -> CoreError {
    CoreError::new(
        ErrorCode::DriftConflict,
        "The skill changed. Refresh Activity before restoring it.",
    )
}

/// Newest-first pages shared by the rows of one Activity request.
#[derive(Default)]
pub struct PreviousHistory {
    active: Vec<(EventRecord, Vec<SkillName>)>,
    previous: Vec<(EventRecord, Vec<SkillName>)>,
    review_dates: Option<crate::review::ReviewStore>,
    link: Option<LinkUndo>,
}

impl PreviousHistory {
    // newer_change already read through this row. A crash can release
    // the claim before the interrupted Undo has finished.
    fn restore_retry(&self, row: &EventRecord) -> Option<&EventRecord> {
        self.previous
            .iter()
            .map(|(event, _)| event)
            .take_while(|event| event.id != row.id)
            .find(|event| {
                event.kind() == Some(EventKind::Restore)
                    && matches!(
                        event.status,
                        EventStatus::Pending | EventStatus::Interrupted
                    )
                    && event.payload["target_event"] == row.id.0
            })
    }
}

/// Activity and the writer ask the same question, independent of the page
/// size or skill filter. An unfinished attempt to undo this very change is
/// recoverable by the next request, even while its claim is still held.
pub fn previous_history_refusal(
    rt: &Runtime,
    previous_root: &Path,
    history: &mut PreviousHistory,
    previous: &dyn HistoryStore,
    current: Option<&dyn HistoryStore>,
    row: &EventRecord,
) -> Result<Option<&'static str>, CoreError> {
    history.link = None;
    if crate::ops_undo_move::is_move(row) {
        if row.status != EventStatus::Done {
            return Ok(Some(READ_ONLY));
        }
        if row.reverted_by.is_some() {
            return Ok(Some("Already undone."));
        }
        if let Some(reason) = newer_change(history, previous, current, row, Watch::Skill)? {
            return Ok(Some(reason));
        }
        if crate::ops_agent_switch::is_switch(row) {
            return Ok(
                (!crate::ops_agent_switch::previous_switch_matches(rt, row)).then_some(
                    "The original skill or its personal agent setting could not be verified.",
                ),
            );
        }
        if crate::ops_undo_move::turn_off_split_id(previous, row)?.is_some() {
            return Ok(Some(crate::ops_undo_move::TURN_OFF_PARK_UNDO_REASON));
        }
        return Ok((!move_matches(rt, row)).then_some(
            "The original global copy, its parked folder or its agent links could not be verified.",
        ));
    }
    if row.status != EventStatus::Done {
        return Ok(Some(READ_ONLY));
    }
    let Some(inverse) = &row.inverse else {
        return Ok(Some(READ_ONLY));
    };
    let unfinished = |attempt: &EventRecord| {
        attempt.kind() == Some(EventKind::Restore)
            && attempt.status != EventStatus::Done
            && attempt.payload["target_event"] == row.id.0
    };
    match row.restore_capability() {
        RestoreCapability::Yes => {}
        RestoreCapability::Reverted { by }
            if row.restorable
                && !row.changed_nothing()
                && previous.get(&by)?.as_ref().is_none_or(unfinished) => {}
        RestoreCapability::Reverted { .. } => return Ok(Some("Already undone.")),
        RestoreCapability::BackupExpired { .. } => {
            return Ok(Some(crate::backup_retention::BACKUP_EXPIRED_REASON))
        }
        _ => return Ok(Some(READ_ONLY)),
    }
    let Some(origin) = super::restore_chain_origin(previous, row)? else {
        return Ok(Some(READ_ONLY));
    };
    if origin.status != EventStatus::Done || origin.skill != row.skill {
        return Ok(Some(READ_ONLY));
    }
    if row.kind() == Some(EventKind::MakeIndependentCopy) {
        if let Some(reason) = newer_change(history, previous, current, row, Watch::Skill)? {
            return Ok(Some(reason));
        }
        let verified = row.payload["deployment_path"].as_str().is_some_and(|path| {
            original_agent_link(rt, &super::skills_folders(rt), row, Path::new(path))
        }) && current.is_some_and(|active| {
            matches!(
                crate::ops_independent_copy::previous_copy_matches(
                    rt,
                    previous,
                    active,
                    row,
                    history.restore_retry(row)
                ),
                Ok(true)
            )
        });
        return Ok((!verified).then_some(
            "The independent copy, shared skill or agent link settings could not be verified.",
        ));
    }
    if matches!(
        origin.kind(),
        Some(EventKind::UnlinkHarness | EventKind::RelinkHarness | EventKind::ExplodeSharedDir)
    ) {
        let Some(active) = current else {
            return Ok(Some(READ_ONLY));
        };
        if let Some(reason) = newer_change(
            history,
            previous,
            current,
            row,
            Watch::Link(&inverse["link"]),
        )? {
            return Ok(Some(reason));
        }
        history.link = converted_link(
            rt,
            previous,
            active,
            &origin,
            row,
            history.restore_retry(row),
        )
        .unwrap_or_default();
        return Ok(history.link.is_none().then_some(
            if origin.kind() == Some(EventKind::ExplodeSharedDir) {
                "The converted folder must still mirror the shared folder, with no skills turned off, parked or copied."
            } else {
                "The shared skill, agent link or imported folder settings no longer match this change."
            },
        ));
    }
    if matches!(
        origin.kind(),
        Some(EventKind::RepairRemoveLink | EventKind::RepairRelinkLink)
    ) {
        if !current.is_some_and(|active| link_repair_matches(rt, previous, active, &origin, row)) {
            return Ok(Some(
                "The original agent link, its targets or the folder’s link settings could not be verified.",
            ));
        }
    } else if !owns_backup(previous, row)? {
        return Ok(Some(READ_ONLY));
    } else if origin.kind() == Some(EventKind::Split) {
        if let Some(reason) = newer_change(history, previous, current, row, Watch::Skill)? {
            return Ok(Some(reason));
        }
        let retry = history.restore_retry(row).is_some() || published_retry(previous, row, false)?;
        return Ok(
            split_restore(rt, previous_root, previous, &origin, row, retry)
                .is_none()
                .then_some("The shared skill, its copies, links or backups could not be verified."),
        );
    } else if matches!(
        origin.kind(),
        Some(EventKind::InvocationChange | EventKind::ListingSettingChange)
    ) {
        if !matches!(file_inverse(rt, previous, &origin, row), Ok(true)) {
            return Ok(Some(
                if origin.kind() == Some(EventKind::ListingSettingChange) {
                    "The settings file changed or its original location or backup could not be verified."
                } else {
                    "The original invocation files or their backups could not be verified."
                },
            ));
        }
    } else if origin.kind() == Some(EventKind::ReviewDateChange) {
        // A clear saved an explicit null. Never infer a clear from missing data.
        let (Some(before), Some(after)) =
            (origin.payload.get("before"), origin.payload.get("after"))
        else {
            return Ok(Some(READ_ONLY));
        };
        let edit = &inverse["review_date"];
        let pair = (edit.get("restore"), edit.get("expected"));
        let reverse = row.kind() == Some(EventKind::Restore) && pair == (Some(after), Some(before));
        let path = crate::review::review_path(rt);
        if before == after
            || (!reverse && pair != (Some(before), Some(after)))
            || inverse["path"].as_str().map(Path::new) != Some(&path)
            || !original_parent(rt, &path, row.ts)
            || !rt
                .ports
                .fs
                .symlink_metadata(&path)
                .is_ok_and(|f| f.kind == FileKind::File)
            || !inverse.as_object().is_some_and(|obj| {
                obj.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "op" | "path" | "pre_fingerprint" | "post_fingerprint" | "review_date"
                    )
                })
            })
        {
            return Ok(Some(READ_ONLY));
        }
        match crate::review::date_matches(
            rt,
            row,
            inverse,
            &path,
            &mut history.review_dates,
            row.payload["restore_retry"].as_str(),
        ) {
            Ok(Some(true)) => {}
            Ok(Some(false)) => return Ok(Some("This skill’s review date has changed.")),
            _ => return Ok(Some(READ_ONLY)),
        }
    } else if origin.kind() == Some(EventKind::RepairSkillFrontmatter) {
        if origin
            .inverse
            .as_ref()
            .is_none_or(|saved| saved["path"] != inverse["path"])
            || !matches!(
                parse_restore_backup_inverse(inverse),
                Some((_, Some(_), Some(_)))
            )
            || inverse["op"] != "restore_backup"
            || !inverse.as_object().is_some_and(|obj| {
                obj.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "op" | "path"
                            | "pre_fingerprint"
                            | "post_fingerprint"
                            | "physical_repair_file"
                            | "repair_file_parent"
                            | "undo_linked_parents"
                    )
                })
            })
        {
            return Ok(Some(READ_ONLY));
        }
    } else {
        let Some(edit) = guarded_inverse(rt, row)
            .filter(|edit| folder_inverse(rt, previous, &origin, row, edit))
        else {
            return Ok(Some(match origin.kind() {
                Some(EventKind::Install) =>
                    "The original skill, installation record or agent links could not be verified.",
                Some(EventKind::Update) if origin.payload["split_copies"] == true =>
                    "The original agent copies or their source could not be verified.",
                Some(EventKind::Update) =>
                    "Restoring an older update requires its original folders and a verified backup of each.",
                Some(EventKind::Remove)
                    if row.project_path.is_some()
                        && origin.payload["owner_kind"] == "skills_sh"
                        && inverse["lock_row_undo"].is_null() =>
                    "This older removal did not save the skill’s skills-lock.json entry. Add the skill again instead.",
                _ => READ_ONLY,
            }));
        };
        let split =
            origin.kind() == Some(EventKind::Update) && origin.payload["split_copies"] == true;
        if let Some(reason) = newer_change(history, previous, current, row, Watch::Skill)? {
            return Ok(Some(reason));
        }
        let retry = history.restore_retry(row).is_some() || published_retry(previous, row, false)?;
        let matches = verify_folders(rt, previous_root, previous, row, &edit, retry).is_ok()
            && matches!(unchanged_since(rt, previous, row, &edit, retry), Ok(true));
        return Ok((!matches).then_some(match origin.kind() {
            Some(EventKind::Install) => {
                "The added skill, its agent links or its installation record changed."
            }
            _ if split => "A copy, its backup or its registration changed since this update.",
            _ => "The skill, its links or its installation record changed since.",
        }));
    }
    let watch = if origin.kind() == Some(EventKind::ListingSettingChange) {
        Watch::Settings(&inverse["path"])
    } else {
        Watch::Skill
    };
    newer_change(history, previous, current, row, watch)
}

#[derive(Clone, Copy)]
enum Watch<'a> {
    Skill,
    Settings(&'a serde_json::Value),
    Link(&'a serde_json::Value),
}

fn newer_change(
    history: &mut PreviousHistory,
    previous: &dyn HistoryStore,
    current: Option<&dyn HistoryStore>,
    row: &EventRecord,
    watch: Watch<'_>,
) -> Result<Option<&'static str>, CoreError> {
    let Some(current) = current else {
        return Ok(Some("Could not check the current history."));
    };
    // The skill filter misses a sibling rewritten by a multi-skill update.
    // Read each page once, even when Activity asks about many older rows.
    let mut cancelled = HashMap::new();
    for (store, window, active) in [
        (current, &mut history.active, true),
        (previous, &mut history.previous, false),
    ] {
        let mut index = 0;
        loop {
            if index == window.len() {
                let rows = store.list(&EventFilter {
                    skill: None,
                    limit: 64,
                    after: window.last().map(|(r, _)| r.id.clone()),
                    changes_only: false,
                })?;
                if rows.is_empty() {
                    break;
                }
                for change in rows {
                    let also = super::rewritten(store, &change)?;
                    window.push((change, also));
                }
            }
            let (newer, also) = &window[index];
            index += 1;
            if active && newer.ts < row.ts {
                break;
            }
            if !active && newer.id == row.id {
                return Ok((!cancelled.is_empty()).then_some(NEWER));
            }
            // Both Claude settings share one file. A later change to either
            // owns it, even when a later save happens to put back the same bytes.
            let same_settings = matches!(watch, Watch::Settings(path)
                if newer.inverse.as_ref().is_some_and(|edit| &edit["path"] == path));
            // Refresh can put the link back after a crash, without
            // changing the user's choice. Both choices are checked above.
            if matches!(watch, Watch::Link(link) if newer.payload["link"] == *link)
                && newer.status == EventStatus::Done
                && newer.harness == row.harness
                && newer.skill == row.skill
                && newer.inverse.is_none()
                && matches!(
                    newer.kind(),
                    Some(EventKind::ReconcileAddLink | EventKind::ReconcileRemoveStaleLink)
                )
            {
                continue;
            }
            if !same_settings && newer.skill != row.skill && !also.contains(&row.skill) {
                continue;
            }
            // A failed Add can have put everything back. A pending or
            // partially applied change still owns the skill.
            if newer.status == EventStatus::Failed
                && newer.payload[crate::events::ROLLED_BACK_PAYLOAD_KEY] == true
            {
                continue;
            }
            if active {
                return Ok(Some(NEWER));
            }
            if newer.status != EventStatus::Done
                && crate::ops_agent_switch::attempted_reversal(row, newer)
            {
                continue;
            }
            // The writer records the opposite move before touching the folder.
            // A retry still has to pass move_matches, including every link.
            if newer.status != EventStatus::Done
                && crate::ops_undo_move::opposite_move(row, newer)
                && newer.payload["to"] == row.payload["from"]
                && newer.payload["links"] == row.payload["links"]
                && newer.scope == row.scope
                && newer.project_path == row.project_path
                && newer.backup_dir.is_none()
                && newer.payload.get("dotagents").is_none()
                && newer
                    .payload
                    .get(crate::ops_undo_move::PART_OF_TURN_OFF)
                    .is_none()
            {
                continue;
            }
            // The turn-off that parked this copy answers for both changes.
            if crate::ops_undo_move::turn_off_split_id(previous, newer)?
                .is_some_and(|split| split == row.id || cancelled.contains_key(&split))
            {
                continue;
            }
            // A completed change and its exact reversal cancel out. A
            // reversal of the reversal leaves the first change in effect.
            if let Some(by) = cancelled.remove(&newer.id) {
                if newer.reverted_by.as_ref() == Some(&by) {
                    continue;
                }
            }
            if newer.kind() == Some(EventKind::Restore) {
                if let Some(id) = newer.payload["target_event"].as_str() {
                    let id = EventId(id.to_owned());
                    if newer.status == EventStatus::Done {
                        cancelled.insert(id, newer.id.clone());
                        continue;
                    }
                    if id == row.id || cancelled.contains_key(&id) {
                        continue;
                    }
                }
            }
            return Ok(Some(NEWER));
        }
    }
    Ok(Some(READ_ONLY))
}

/// The desktop holds both data folder guards in host order. Take the
/// active lease first, then the previous lease in the normal Undo body.
/// A move uses that same session for the opposite action. Force is unavailable.
pub fn restore_previous_history(
    previous: &Runtime,
    current: &Runtime,
    ctx: &OpContext,
    req: &RestoreRequest,
) -> Result<RestoreOutcome, CoreError> {
    previous.run(Operation::RestoreEvent, ctx, || {
        if req.force {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "An older change cannot replace a later edit.",
            ));
        }
        let active = acquire_exclusive(current.ports.leases.as_ref(), &current.scope)?;
        restore_event_body(previous, ctx, req, Some((current, &active)))
    })
}

pub(super) fn begin_recovery<'a>(
    rt: &Runtime,
    ctx: &OpContext,
    (current, guard): (&Runtime, &'a ExclusiveGuard),
    hold: WriteHold,
    id: &EventId,
) -> Result<(MutationSession, Option<ImportedLink<'a>>), CoreError> {
    let previous = hold.store.as_ref();
    let active = current
        .ports
        .history
        .open(&current.scope, HistoryAccess::ReadIfExists)?
        .ok_or_else(|| CoreError::new(ErrorCode::Io, "Could not check the current history."))?;
    if active.get(id)?.is_some() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Activity changed. Refresh and try again.",
        ));
    }
    if crate::journal::scope_journal_has_pending(
        &current.scope.home.lexical,
        current.ports.fs.clone(),
    )? {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Restart Skill Studio to finish recovery before restoring this change.",
        ));
    }
    let row = previous
        .get(id)?
        .ok_or_else(|| CoreError::missing_event(&id.0))?;
    let mut history = PreviousHistory::default();
    if let Some(reason) = previous_history_refusal(
        current,
        &rt.scope.history_root,
        &mut history,
        previous,
        Some(active.as_ref()),
        &row,
    )? {
        return Err(CoreError::new(ErrorCode::Unsupported, reason));
    }
    let mut session = MutationSession::begin_previous_history(rt, ctx, hold)?;
    // Normal startup recovers every copy in its store. An inactive
    // history may only finish the specific Undo verified above.
    if let Some(retry) = history
        .restore_retry(&row)
        .filter(|_| row.kind() == Some(EventKind::MakeIndependentCopy))
    {
        ctx.checkpoint()?;
        if !crate::ops_independent_copy::recover_undo(
            rt,
            &session.guard,
            session.store.as_mut(),
            retry,
        )? {
            return Err(CoreError::new(ErrorCode::DriftConflict, READ_ONLY));
        }
    }
    let link = if let Some(undo) = history.link {
        let store = current
            .ports
            .history
            .open(&current.scope, HistoryAccess::ReadWrite)?
            .ok_or_else(|| {
                CoreError::new(ErrorCode::Io, "Could not update the current history.")
            })?;
        Some(ImportedLink { guard, store, undo })
    } else {
        None
    };
    Ok((session, link))
}

/// A retry must belong to this change. Repairs also require proof that
/// the exchange landed. Recovery can stop after releasing the claim but
/// before marking the attempt interrupted. The saved retry ID survives.
pub(super) fn published_retry(
    store: &dyn HistoryStore,
    target: &EventRecord,
    repair: bool,
) -> Result<bool, CoreError> {
    let Some(id) = target.payload["restore_retry"].as_str() else {
        return Ok(false);
    };
    Ok(store.get(&EventId(id.to_owned()))?.is_some_and(|attempt| {
        attempt.kind() == Some(EventKind::Restore)
            && matches!(
                attempt.status,
                EventStatus::Pending | EventStatus::Interrupted | EventStatus::Failed
            )
            && attempt.payload["target_event"] == target.id.0
            && attempt.backup_dir.as_deref() == Some(format!("backups/{id}").as_str())
            && (!repair
                || (attempt.status == EventStatus::Interrupted
                    && attempt.payload["repair_published"] == true))
    }))
}

// A manifest can contain more than the primary folder. Every write needs
// its own saved expectation, including when Redo removes an agent copy.
pub(super) fn verify_folders(
    rt: &Runtime,
    previous_root: &Path,
    store: &dyn HistoryStore,
    row: &EventRecord,
    inverse: &serde_json::Value,
    retry: bool,
) -> Result<(), CoreError> {
    let refused = || {
        CoreError::new(
            ErrorCode::DriftConflict,
            "The saved folders or links no longer match this change. Restore left them alone.",
        )
    };
    let dir = row.backup_dir.as_deref().ok_or_else(refused)?;
    let manifest = store.read_manifest(dir)?;
    let (path, pre, _) = parse_restore_backup_inverse(inverse).ok_or_else(refused)?;
    let copies = crate::events::parse_restore_secondary_post(inverse);
    let fs = rt.ports.fs.as_ref();
    let bind = |p: &Path| {
        original_parent(rt, p, row.ts)
            .then_some(())
            .ok_or_else(refused)
    };
    // Add recorded an empty slot for every link. A Restore saves only
    // the folder contents and records the literal links in its inverse.
    let removed = crate::events::parse_restore_remove_links(inverse);
    let added_links = if row.kind() == Some(EventKind::Install) {
        removed.as_slice()
    } else {
        &[]
    };
    if manifest.entries.len() != copies.len() + added_links.len() + 1 {
        return Err(refused());
    }
    for p in std::iter::once(&path)
        .chain(copies.iter().map(|(p, _)| p))
        .chain(added_links.iter().map(|(p, _)| p))
    {
        bind(p)?;
        let entry = manifest
            .entries
            .iter()
            .find(|e| &e.original == p)
            .ok_or_else(refused)?;
        let saved = entry.fingerprint.as_ref().map(Fingerprint::bare_hex);
        if saved.is_some() != pre.is_some()
            || (&path == p && saved != pre.as_deref())
            || (saved.is_some() && !saved_folder(rt, &previous_root.join(dir), entry))
        {
            return Err(refused());
        }
    }
    for (removing, links) in [
        (false, crate::events::parse_restore_links(inverse)),
        (true, removed),
    ] {
        for (link, target) in links {
            bind(&link)?;
            let live = crate::events::fingerprint_path(fs, &link)?;
            if (live.is_some() != removing && !retry)
                || live.is_some_and(|f| f != crate::events::link_fingerprint(&target))
            {
                return Err(refused());
            }
        }
    }
    Ok(())
}

// Redo must leave either the whole folder or an empty slot if the app
// quits. Deleting files one at a time would strand an unrecognizable tree.
pub(super) fn quarantine_folder(
    rt: &Runtime,
    guard: &crate::ports::ExclusiveGuard,
    path: &Path,
    backup: &crate::events::BackupManifest,
    since: DateTime<Utc>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let changed = || {
        CoreError::new(
            ErrorCode::DriftConflict,
            "The skill folder changed during Redo.",
        )
        .at(path)
    };
    let entry = backup
        .entries
        .iter()
        .find(|e| e.original == path)
        .ok_or_else(changed)?;
    if crate::events::fingerprint_path(fs, path)? != entry.fingerprint {
        return Err(changed());
    }
    if entry.fingerprint.is_none() {
        return Ok(());
    }
    let parent = path.parent().ok_or_else(changed)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(changed)?;
    let dir = parent.join(crate::doctor::QUARANTINE_DIR_NAME);
    let target = dir.join(format!("{name}-{}", backup.event_id.0));
    super::ensure_dir_all_locked(rt, guard, fs, &dir)?;
    let from = crate::ports::confine(&rt.scope, fs, path)?;
    let to = crate::ports::confine(&rt.scope, fs, &target)?;
    // The quarantine folder is made here, so only its parent is older.
    if !original_parent(rt, path, since) || !original_entry(rt, &dir, since) || !entry.is_dir {
        return Err(changed());
    }
    fs.rename(guard, &from, &to)
        .map_err(|error| CoreError::io(path, error))
}
