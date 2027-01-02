//! Make independent copy: one agent's link to a shared skill becomes a real
//! copy of that skill at the same path, so the agent keeps its own copy
//! while the shared one changes.
//!
//! The row records its intent before the first write. The copy is built
//! under a temporary name beside the link and checked against its source.
//! Then the link is renamed aside, the copy renamed into place, and copy
//! ownership written to `skill-studio.json`. When the agent folder is one
//! link to the whole shared folder, it is first converted to one link per
//! skill (`ops_materialize`), under the conversion id the row reserved.
//!
//! Undo puts the link back only while the copy is unchanged, so it never
//! deletes local edits, and it has no Redo: make the copy again. Every core
//! write first finishes or rolls back a copy or an Undo that a crash left
//! half done. Rows older desktops wrote keep their payload keys, so they
//! undo and recover here too.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::dto::RestoreOutcome;
use crate::events::{EventDraft, EventKind, EventRecord, EventStatus, ROLLED_BACK_PAYLOAD_KEY};
use crate::identity::{AgentId, CorrelationId, EventId, RootScope, SkillDestination, SkillName};
use crate::ops_install::{read_registry_document, write_registry_document};
use crate::ops_materialize::{
    ambiguous, bind, convert, fingerprint, invalid, is_absent, is_crash, payload_path,
    read_link_entry, undo_unchanged_conversion, Phase,
};
use crate::ports::{
    ExclusiveGuard, FileKind, HistoryStore, MutationSession, OpContext, Runtime, ScopeFs,
};
use crate::{CoreError, ErrorCode};

const STAGING_PREFIX: &str = ".skill-studio-independent-";
const SAVED_LINK_PREFIX: &str = ".skill-studio-linked-";
const RESTORE_LINK_PREFIX: &str = ".skill-studio-restore-";
const UNDONE_PREFIX: &str = ".skill-studio-undone-";
const COPY_FILE_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Payload keys an Undo row repeats from its copy row, so recovery can tell
/// that the two still describe the same copy.
const UNDO_KEYS: [&str; 6] = [
    "deployment_path",
    "expected_root",
    "expected_real_root",
    "root_device",
    "root_inode",
    "original_link_target",
];

/// Replace one agent's link to a shared skill with a copy of that skill.
#[derive(Debug, Clone)]
pub struct IndependentCopyRequest {
    /// The link: `<agent skills folder>/<skill>`.
    pub link: PathBuf,
    /// The shared skill folder the link must lead to.
    pub expected_source: PathBuf,
    /// The skill.
    pub skill: SkillName,
    /// The agent that reads the link.
    pub harness: AgentId,
    /// Home or one project.
    pub scope: RootScope,
    /// The copy's slot in its deployment id.
    pub slot: String,
    /// The agent folder is one link to the whole shared folder: convert it
    /// to one link per skill first.
    pub convert_whole_root: bool,
}

/// Makes the copy and records it. Returns the copy row's id.
pub fn make_independent_copy(
    rt: &Runtime,
    ctx: &OpContext,
    req: &IndependentCopyRequest,
) -> Result<EventId, CoreError> {
    make_independent_copy_with_phases(rt, ctx, req, &|_| Ok(()))
}

/// [`make_independent_copy`] that calls `phase` between its steps, for crash
/// tests. A hook error starting with `ops_materialize::INJECTED_CRASH` stops
/// there with no cleanup.
#[doc(hidden)]
pub fn make_independent_copy_with_phases(
    rt: &Runtime,
    ctx: &OpContext,
    req: &IndependentCopyRequest,
    phase: Phase<'_>,
) -> Result<EventId, CoreError> {
    let mut session = MutationSession::begin_without_scan(rt, ctx)?;
    let id = make(rt, ctx, &session.guard, session.store.as_mut(), req, phase)?;
    session.finish(rt, ctx);
    Ok(id)
}

/// Undo of copy row `event` that calls `phase` between its steps, for crash
/// tests. Normal Undo goes through `ops::restore_event`.
#[doc(hidden)]
pub fn undo_independent_copy_with_phases(
    rt: &Runtime,
    ctx: &OpContext,
    event: &EventId,
    phase: Phase<'_>,
) -> Result<RestoreOutcome, CoreError> {
    let mut session = MutationSession::begin_without_scan(rt, ctx)?;
    let target = session
        .store
        .get(event)?
        .ok_or_else(|| CoreError::missing_event(&event.0))?;
    let outcome = undo(
        rt,
        &session.guard,
        session.store.as_mut(),
        &target,
        false,
        phase,
    )?;
    session.finish(rt, ctx);
    Ok(outcome)
}

/// Undoes copy row `target` for `restore_event`.
pub(crate) fn restore_copy_event(
    rt: &Runtime,
    session: &mut MutationSession,
    target: &EventRecord,
    force: bool,
) -> Result<RestoreOutcome, CoreError> {
    undo(
        rt,
        &session.guard,
        session.store.as_mut(),
        target,
        force,
        &|_| Ok(()),
    )
}

/// Finishes or rolls back copies and copy Undos a crash left `interrupted`.
/// Runs after folder conversions are recovered, because a copy that
/// converted its folder first reads that conversion's outcome. Files the
/// rows cannot account for stay as they are, and their rows stay
/// interrupted. Returns whether anything changed, and each row it left.
pub(crate) fn recover_interrupted_copies(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
) -> (bool, Vec<(EventId, CoreError)>) {
    let rows =
        match store.interrupted_of_kinds(&[EventKind::MakeIndependentCopy, EventKind::Restore]) {
            Ok(rows) => rows,
            Err(error) => return (false, vec![(EventId(String::new()), error)]),
        };
    let mut changed = false;
    let mut left = Vec::new();
    for row in &rows {
        let result = if row.kind() == Some(EventKind::MakeIndependentCopy) {
            recover_copy(rt, guard, store, row)
        } else {
            recover_undo(rt, guard, store, row)
        };
        match result {
            Ok(true) => changed = true,
            Ok(false) => {}
            Err(error) => left.push((row.id.clone(), error)),
        }
    }
    (changed, left)
}

/// What a copy row recorded, with the defaults an older desktop's row needs.
struct CopyRow {
    id: EventId,
    path: PathBuf,
    copy_id: String,
    root: PathBuf,
    real_root: Option<PathBuf>,
    device: Option<u64>,
    inode: Option<u64>,
    staging: PathBuf,
    /// The staging folder's fingerprint once it was built, if recorded.
    staged_print: Option<String>,
    saved_link: PathBuf,
    link_target: Option<PathBuf>,
    copy_record: Option<Value>,
    conversion: Option<EventId>,
}

impl CopyRow {
    fn read(event: &EventRecord) -> Result<Self, CoreError> {
        let payload = &event.payload;
        let text = |key: &str| payload[key].as_str().map(str::to_owned);
        let path_at = |key: &str| text(key).map(PathBuf::from);
        let root = payload_path(event, "expected_root")?;
        Ok(Self {
            id: event.id.clone(),
            path: payload_path(event, "deployment_path")?,
            copy_id: text("copy_deployment_id").ok_or_else(|| ambiguous("has no copy id"))?,
            real_root: path_at("expected_real_root"),
            device: payload["root_device"].as_u64(),
            inode: payload["root_inode"].as_u64(),
            staging: path_at("staging")
                .unwrap_or_else(|| root.join(format!("{STAGING_PREFIX}{}", event.id.0))),
            staged_print: text("staged_fingerprint"),
            saved_link: path_at("saved_link")
                .unwrap_or_else(|| root.join(format!("{SAVED_LINK_PREFIX}{}", event.id.0))),
            link_target: path_at("original_link_target"),
            copy_record: payload
                .get("copy_record")
                .filter(|v| v.is_object())
                .cloned(),
            conversion: text("materialize_event_id").map(EventId),
            root,
        })
    }

    fn link_target(&self) -> Result<&Path, CoreError> {
        self.link_target
            .as_deref()
            .ok_or_else(|| ambiguous("does not say what the link was"))
    }
}

fn make(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    req: &IndependentCopyRequest,
    phase: Phase<'_>,
) -> Result<EventId, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let link = &req.link;
    let parent = link
        .parent()
        .ok_or_else(|| invalid("The link has no agent skills folder").at(link))?
        .to_path_buf();
    if req.convert_whole_root {
        if fs.symlink_metadata(&parent).map(|facts| facts.kind).ok() != Some(FileKind::Symlink) {
            return Err(invalid(format!(
                "{} is not a link to the shared skills folder",
                parent.display()
            ))
            .at(&parent));
        }
    } else {
        check_link(fs, link, &req.expected_source)?;
        real_folder(fs, &parent)?;
    }
    let copy_id = crate::ops_install::copy_deployment_id(
        &req.scope,
        &req.skill,
        link,
        SkillDestination::PerHarness,
        &req.slot,
    );
    let id = rt.ports.ids.next_event_id();
    let conversion = req.convert_whole_root.then(|| rt.ports.ids.next_event_id());
    let staging = parent.join(format!("{STAGING_PREFIX}{}", id.0));
    let saved_link = parent.join(format!("{SAVED_LINK_PREFIX}{}", id.0));
    store.record(
        guard,
        &id,
        &EventDraft {
            kind: EventKind::MakeIndependentCopy,
            skill: req.skill.clone(),
            harness: Some(req.harness.clone()),
            scope: Some(crate::ops::scope_label(&req.scope).to_owned()),
            project_path: project_of(&req.scope),
            payload: json!({
                "deployment_path": link,
                "copy_deployment_id": copy_id,
                "source": req.expected_source,
                "expected_root": parent,
                "staging": staging,
                "saved_link": saved_link,
                "convert_whole_root": req.convert_whole_root,
                "materialize_event_id": conversion.as_ref().map(|c| c.0.as_str()),
            }),
            // Filled in once the link's target and the copy are known.
            inverse: Some(json!({ "op": "recreate_symlink", "link": link })),
            backup_dir: None,
        },
    )?;
    let steps = Steps {
        rt,
        ctx,
        guard,
        req,
        id: &id,
        copy_id: &copy_id,
        parent: &parent,
        staging: &staging,
        saved_link: &saved_link,
        phase,
    };
    let result = steps.run(store, conversion.as_ref());
    let Err(error) = result else {
        return Ok(id);
    };
    let real_folder_at = |path: &Path| {
        fs.symlink_metadata(path)
            .is_ok_and(|facts| facts.kind == FileKind::Dir)
    };
    // The copy replaced the link and could not be moved back: leave the
    // row for recovery, which records the copy.
    let copy_in_place =
        is_absent(fs, &staging) && real_folder_at(&parent) && real_folder_at(&req.link);
    if is_crash(&error) || copy_in_place {
        return Err(error);
    }
    if !is_absent(fs, &staging) {
        if let Ok((root, entry)) = bind(fs, &rt.scope, &staging) {
            let _ = remove_tree(fs, root.writer(), &entry);
        }
    }
    store.patch_payload(guard, &id, json!({ ROLLED_BACK_PAYLOAD_KEY: true }))?;
    store.finish(guard, &id, EventStatus::Failed, None)?;
    // The folder conversion made for this copy goes too, unless the
    // folder changed since.
    if let Some(conversion) = &conversion {
        if fs
            .symlink_metadata(&parent)
            .is_ok_and(|facts| facts.kind == FileKind::Dir)
        {
            if let Err(rollback) = undo_unchanged_conversion(rt, guard, store, &parent, conversion)
            {
                return Err(CoreError::new(
                    error.code,
                    format!(
                        "{} The folder conversion was not undone: {}",
                        error.message, rollback.message
                    ),
                )
                .at(&parent));
            }
        }
    }
    Err(error)
}

struct Steps<'a> {
    rt: &'a Runtime,
    ctx: &'a OpContext,
    guard: &'a ExclusiveGuard,
    req: &'a IndependentCopyRequest,
    id: &'a EventId,
    copy_id: &'a str,
    parent: &'a Path,
    staging: &'a Path,
    saved_link: &'a Path,
    phase: Phase<'a>,
}

impl Steps<'_> {
    fn run(
        &self,
        store: &mut dyn HistoryStore,
        conversion: Option<&EventId>,
    ) -> Result<(), CoreError> {
        let (rt, guard, phase) = (self.rt, self.guard, self.phase);
        let fs = rt.ports.fs.as_ref();
        let link = &self.req.link;
        phase("intent")?;
        if let Some(conversion) = conversion {
            convert(
                rt,
                guard,
                store,
                self.parent,
                &self.req.harness,
                conversion,
                phase,
            )?;
            phase("converted")?;
        }
        check_link(fs, link, &self.req.expected_source)?;
        let (device, inode) = real_folder(fs, self.parent)?;
        let real_parent = fs
            .canonicalize(self.parent)
            .map_err(|e| CoreError::io(self.parent, e))?;
        let source = fs.canonicalize(link).map_err(|e| CoreError::io(link, e))?;
        if real_parent.starts_with(&source) {
            return Err(
                invalid("The agent skills folder is inside the skill it would copy").at(link),
            );
        }
        let literal = read_link_entry(fs, link)?;
        let source_print = fingerprint(fs, &source)?;
        let (root, staging) = bind(fs, &rt.scope, self.staging)?;
        let writer = root.writer();
        copy_tree(fs, writer, &source, &staging)?;
        let staged = fingerprint(fs, &staging)?;
        if staged != source_print {
            return Err(changed("The copy does not match the shared skill").at(link));
        }
        let content_hash = crate::ops::skill_content_hash(fs, self.ctx, &staging)?;
        let record = json!({
            "deployment_id": self.copy_id,
            "name": self.req.skill.0,
            "path": link,
            "scope": crate::ops::scope_label(&self.req.scope),
            "destination": SkillDestination::PerHarness,
            "slot": self.req.slot,
            "project_path": project_of(&self.req.scope),
            "content_hash": content_hash,
            "disabled": false,
        });
        let pre = fingerprint(fs, link)?;
        // One write records everything recovery needs before the swap. A
        // crash before it leaves only a staging folder, which recovery
        // removes.
        store.patch_payload(
            guard,
            self.id,
            json!({
                "source": source,
                "expected_real_root": real_parent,
                "root_device": device,
                "root_inode": inode,
                "original_link_target": literal,
                "staged_fingerprint": staged,
                "copy_record": record,
            }),
        )?;
        store.patch_inverse(
            guard,
            self.id,
            json!({ "target": literal, "pre_fingerprint": pre, "post_fingerprint": staged }),
        )?;
        phase("staged")?;

        if read_link_entry(fs, link)? != literal
            || fs.canonicalize(link).ok().as_ref() != Some(&source)
            || fingerprint(fs, &source)? != source_print
        {
            return Err(
                changed("The link or the shared skill changed while it was copied").at(link),
            );
        }
        let home = &rt.scope.home.lexical;
        let mut registry = read_registry_document(fs, home)?;
        let previous = copies(&registry).and_then(|c| c.get(self.copy_id)).cloned();
        copies_mut(&mut registry)?.insert(self.copy_id.to_owned(), record);
        let (_, link_entry) = bind(fs, &rt.scope, link)?;
        let (_, saved_entry) = bind(fs, &rt.scope, self.saved_link)?;
        writer
            .fsops_rename_new(&link_entry, &saved_entry)
            .map_err(|e| CoreError::io(link, e))?;
        if let Err(error) = writer.fsops_rename_new(&staging, &link_entry) {
            let _ = writer.fsops_rename_new(&saved_entry, &link_entry);
            return Err(CoreError::io(link, error));
        }
        let _ = writer.fsops_fsync_dir(self.parent);
        let mut registry_written = false;
        let mut link_dropped = false;
        let swapped = (|| {
            phase("replaced")?;
            write_registry_document(guard, fs, home, registry)?;
            registry_written = true;
            phase("registry")?;
            // Recovery finds a copy in place without its saved link by its
            // ownership entry, so the link goes before the row is done.
            writer
                .fsops_remove_file(&saved_entry)
                .map_err(|e| CoreError::io(self.saved_link, e))?;
            link_dropped = true;
            phase("link_dropped")?;
            store.finish(guard, self.id, EventStatus::Done, None)
        })();
        if let Err(error) = swapped {
            // Once the saved link is gone the copy stays: recovery finishes
            // the row.
            if !is_crash(&error) && !link_dropped {
                let _ = writer.fsops_rename_new(&link_entry, &staging);
                let _ = writer.fsops_rename_new(&saved_entry, &link_entry);
                if registry_written {
                    let _ = put_ownership(guard, fs, home, self.copy_id, previous);
                }
            }
            return Err(error);
        }
        let _ = writer.fsops_fsync_dir(self.parent);
        Ok(())
    }
}

// Import copies the link choices, but the original conversion belongs to
// the previous history. A new conversion or a later turn-off takes priority.
fn previous_folder_matches(
    previous: &dyn HistoryStore,
    current: &dyn HistoryStore,
    target: &EventRecord,
    row: &CopyRow,
    agent: &AgentId,
    shared: &Path,
) -> Result<bool, CoreError> {
    if target.payload["convert_whole_root"] != row.conversion.is_some() {
        return Ok(false);
    }
    let old = previous.converted_root(&row.root)?;
    let active = current.converted_root(&row.root)?;
    match (old, active) {
        (None, None) => Ok(row.conversion.is_none()),
        (Some(old), Some(active)) => Ok(old.harness == agent.as_str()
            && active.harness == old.harness
            && old.shared_root == shared
            && active.shared_root == shared
            && active.created_by.is_none()
            && row
                .conversion
                .as_ref()
                .is_none_or(|id| old.created_by.as_ref() == Some(&id.0))
            && !previous
                .converted_skills_off(&row.root)?
                .contains(&target.skill.0)
            && !current
                .converted_skills_off(&row.root)?
                .contains(&target.skill.0)),
        _ => Ok(false),
    }
}

/// A previous history is not authoritative about the live installation.
/// Bind its link, copy and ownership entry to the same global skill before
/// allowing ordinary copy Undo to replace anything.
pub(crate) fn previous_copy_matches(
    rt: &Runtime,
    previous: &dyn HistoryStore,
    current: &dyn HistoryStore,
    target: &EventRecord,
    retry: Option<&EventRecord>,
) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let home = &rt.scope.home.lexical;
    let row = CopyRow::read(target)?;
    let (Some(agent), Some(record), Some(print)) =
        (&target.harness, &row.copy_record, &row.staged_print)
    else {
        return Ok(false);
    };
    check_root(fs, &row)?;
    let shared = home.join(crate::identity::UNIVERSAL_ROOT_RELATIVE);
    let source = shared.join(&target.skill.0);
    let literal = row.link_target()?;
    let folder = crate::ops::own_folder_holding(rt, &RootScope::Global, agent, &row.path);
    let slot = folder.key();
    let registry = crate::ops_install::registry_path(home);
    if target.scope.as_deref() != Some("global")
        || target.project_path.is_some()
        || target.backup_dir.is_some()
        || row.real_root.as_ref() != Some(&row.root)
        || row.path == source
        || target.payload["source"] != json!(source)
        || fs.canonicalize(&source).as_ref().ok() != Some(&source)
        || !fs
            .symlink_metadata(&source.join("SKILL.md"))
            .is_ok_and(|m| m.kind == FileKind::File)
        || (literal != source
            && literal != crate::ops_materialize::relative_link_target(fs, &row.root, &source))
        || target.inverse.as_ref()
            != Some(&json!({
                "op": "recreate_symlink", "link": row.path, "target": literal,
                "pre_fingerprint": crate::events::link_fingerprint(literal).bare_hex(),
                "post_fingerprint": print,
            }))
        || row.copy_id
            != crate::ops_install::copy_deployment_id(
                &RootScope::Global,
                &target.skill,
                &row.path,
                SkillDestination::PerHarness,
                slot,
            )
        || record["deployment_id"] != row.copy_id
        || record["path"] != json!(row.path)
        || record["name"] != target.skill.0
        || record["slot"] != slot
        || record["scope"] != "global"
        || record["destination"] != "per_harness"
        || !record["project_path"].is_null()
        || record["disabled"] != false
        || record["content_hash"]
            .as_str()
            .is_none_or(|hash| crate::identity::Fingerprint::parse(hash).is_err())
        || !previous_folder_matches(previous, current, target, &row, agent, &shared)?
        || fs.canonicalize(&registry).as_ref().ok() != Some(&registry)
        || fingerprint(fs, &source)? != *print
    {
        return Ok(false);
    }
    let registry = read_registry_document(fs, home)?;
    let Some(entries) = copies(&registry) else {
        return Ok(false);
    };
    if entries
        .iter()
        .any(|(id, other)| id != &row.copy_id && other["path"] == record["path"])
    {
        return Ok(false);
    }
    let owner = entries.get(&row.copy_id);
    let intact = |path: &Path| {
        fs.symlink_metadata(path)
            .is_ok_and(|m| m.kind == FileKind::Dir)
            && fingerprint(fs, path).is_ok_and(|hash| hash == *print)
    };
    let Some(attempt) = retry else {
        return Ok(target.reverted_by.is_none() && owner == Some(record) && intact(&row.path));
    };
    // The writer drops ownership, stages the link, moves the copy aside,
    // then publishes the link. Only resume a state those steps can leave.
    let (staged, aside) = undo_paths(&row, &attempt.id);
    if attempt.id.0.contains('/')
        || attempt.skill != target.skill
        || attempt.harness != target.harness
        || attempt.scope != target.scope
        || attempt.project_path.is_some()
        || attempt.backup_dir.is_some()
        || attempt.inverse.is_some()
        || attempt.payload != undo_payload(target, &row, &staged)
        || target
            .reverted_by
            .as_ref()
            .is_some_and(|by| by != &attempt.id)
    {
        return Ok(false);
    }
    let staged_link = link_matches(fs, &staged, literal);
    let unstaged = is_absent(fs, &staged);
    if intact(&row.path) {
        return Ok(is_absent(fs, &aside)
            && match owner {
                Some(live) => live == record && unstaged,
                None => staged_link || unstaged,
            });
    }
    if owner.is_some() {
        return Ok(false);
    }
    if is_absent(fs, &row.path) {
        return Ok(staged_link && intact(&aside));
    }
    Ok(unstaged
        && link_matches(fs, &row.path, literal)
        && (is_absent(fs, &aside) || intact(&aside)))
}

fn undo_paths(row: &CopyRow, id: &EventId) -> (PathBuf, PathBuf) {
    (
        row.root.join(format!("{RESTORE_LINK_PREFIX}{}", id.0)),
        row.root.join(format!("{UNDONE_PREFIX}{}", id.0)),
    )
}

fn undo_payload(target: &EventRecord, row: &CopyRow, staged: &Path) -> Value {
    let mut payload = json!({
        "target_event": target.id.0,
        "copy_deployment_id": row.copy_id,
        "copy_record": row.copy_record,
        "staged_restore_link": staged,
    });
    for key in UNDO_KEYS {
        payload[key] = target.payload[key].clone();
    }
    payload
}

fn undo(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    target: &EventRecord,
    force: bool,
    phase: Phase<'_>,
) -> Result<RestoreOutcome, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let row = CopyRow::read(target)?;
    if force {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "An independent copy cannot be force-restored because that could delete local edits",
        )
        .at(&row.path));
    }
    check_root(fs, &row)?;
    let live = fingerprint(fs, &row.path)?;
    let expected = target
        .inverse
        .as_ref()
        .and_then(|inverse| inverse["post_fingerprint"].as_str());
    if expected.is_some_and(|expected| expected != live) {
        return Err(changed(format!(
            "{} changed since the copy was made. Undo would delete those edits, so it did not run.",
            row.path.display()
        ))
        .at(&row.path));
    }
    check_shared(fs, &row)?;
    let restore_id = rt.ports.ids.next_event_id();
    let (staged_link, aside) = undo_paths(&row, &restore_id);
    store.record(
        guard,
        &restore_id,
        &EventDraft {
            kind: EventKind::Restore,
            skill: target.skill.clone(),
            harness: target.harness.clone(),
            scope: target.scope.clone(),
            project_path: target.project_path.clone(),
            payload: undo_payload(target, &row, &staged_link),
            inverse: None,
            backup_dir: None,
        },
    )?;
    if !store.claim_revert(guard, &target.id, &restore_id)? {
        store.finish(guard, &restore_id, EventStatus::Failed, None)?;
        return Err(CoreError::new(
            ErrorCode::AlreadyReverted,
            "this event was already reverted",
        ));
    }
    let home = &rt.scope.home.lexical;
    let mut previous = None;
    let result = (|| {
        phase("recorded")?;
        previous = remove_ownership(guard, fs, home, &row)?;
        phase("ownership_removed")?;
        put_link_back(rt, &row, &staged_link, &aside, phase)
    })();
    if let Err(error) = result {
        if is_crash(&error) {
            return Err(error);
        }
        // While the copy is still in place, give its ownership back and
        // leave the change undoable. Otherwise the next write finishes
        // this Undo.
        let in_place = fs
            .symlink_metadata(&row.path)
            .is_ok_and(|facts| facts.kind == FileKind::Dir);
        if in_place && fingerprint(fs, &row.path)? == live {
            if previous.is_some() {
                put_ownership(guard, fs, home, &row.copy_id, previous)?;
            }
            store.release_revert(guard, &target.id, &restore_id)?;
            store.finish(guard, &restore_id, EventStatus::Failed, None)?;
        }
        return Err(error);
    }
    store.finish(guard, &restore_id, EventStatus::Done, None)?;
    Ok(RestoreOutcome {
        pinned_commit: None,
        already_restored: false,
        restore_event_id: restore_id,
        reverted_event_id: target.id.clone(),
        restored_paths: vec![row.path],
        also_reverted: Vec::new(),
        agent_switch: None,
    })
}

/// Moves the copy aside to `aside`, publishes the link staged at
/// `staged_link` in its place, then deletes the copy. A crash part way
/// through deleting leaves the link in place and the rest of the copy
/// aside, where the next write finds it. The publish refuses to replace
/// anything at the copy's path.
fn put_link_back(
    rt: &Runtime,
    row: &CopyRow,
    staged_link: &Path,
    aside: &Path,
    phase: Phase<'_>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let target = row.link_target()?;
    let (root, staged) = bind(fs, &rt.scope, staged_link)?;
    let (_, path) = bind(fs, &rt.scope, &row.path)?;
    let writer = root.writer();
    if is_absent(fs, &staged) {
        writer
            .fsops_symlink(target, &staged)
            .map_err(|e| CoreError::io(staged_link, e))?;
    } else if !link_matches(fs, &staged, target) {
        return Err(ambiguous("found unknown content where it stages the link"));
    }
    let (_, aside_entry) = bind(fs, &rt.scope, aside)?;
    writer
        .fsops_rename_new(&path, &aside_entry)
        .map_err(|e| CoreError::io(&row.path, e))?;
    phase("copy_moved")?;
    writer
        .fsops_rename_new(&staged, &path)
        .map_err(|e| CoreError::io(&row.path, e))?;
    let _ = writer.fsops_fsync_dir(&row.root);
    phase("link_back")?;
    remove_aside(rt, row, aside)
}

/// Deletes what an Undo moved aside, if anything.
fn remove_aside(rt: &Runtime, row: &CopyRow, aside: &Path) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    match fs.symlink_metadata(aside) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(facts) if facts.kind == FileKind::Dir && aside.parent() == Some(row.root.as_path()) => {
            let (root, entry) = bind(fs, &rt.scope, aside)?;
            remove_tree(fs, root.writer(), &entry)
        }
        Ok(_) => Err(ambiguous(
            "found unknown content where it moved the copy aside",
        )),
        Err(error) => Err(CoreError::io(aside, error)),
    }
}

/// Whether the copies registry already owns this row's copy.
fn recorded(fs: &dyn ScopeFs, home: &Path, row: &CopyRow) -> Result<bool, CoreError> {
    let registry = read_registry_document(fs, home)?;
    Ok(row.copy_record.is_some()
        && copies(&registry)
            .and_then(|c| c.get(&row.copy_id))
            .is_some_and(|existing| owns(existing, row)))
}

fn recover_copy(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    event: &EventRecord,
) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let row = CopyRow::read(event)?;
    if row.copy_record.is_none() || row.link_target.is_none() {
        // The swap never started.
        remove_staging(rt, &row)?;
        return fail_copy(rt, guard, store, &row);
    }
    check_root(fs, &row)?;
    let target = row.link_target()?;
    if link_matches(fs, &row.path, target) {
        remove_staging(rt, &row)?;
        return fail_copy(rt, guard, store, &row);
    }
    let saved = link_matches(fs, &row.saved_link, target);
    match fs.symlink_metadata(&row.path).map(|facts| facts.kind) {
        Ok(FileKind::Dir)
            if is_absent(fs, &row.staging)
                && (saved || recorded(fs, &rt.scope.home.lexical, &row)?) =>
        {
            claim_copy(rt, guard, store, &row)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && saved => {
            remove_staging(rt, &row)?;
            let (root, saved_entry) = bind(fs, &rt.scope, &row.saved_link)?;
            let (_, path) = bind(fs, &rt.scope, &row.path)?;
            root.writer()
                .fsops_rename_new(&saved_entry, &path)
                .map_err(|e| CoreError::io(&row.path, e))?;
            fail_copy(rt, guard, store, &row)
        }
        _ => Err(ambiguous("found unknown content where the copy goes")),
    }
}

/// The copy never landed: mark it failed and undo the folder conversion
/// made for it, unless the folder changed since.
fn fail_copy(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    row: &CopyRow,
) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    remove_ownership(guard, fs, &rt.scope.home.lexical, row)?;
    store.patch_payload(guard, &row.id, json!({ ROLLED_BACK_PAYLOAD_KEY: true }))?;
    store.finish(guard, &row.id, EventStatus::Failed, None)?;
    if let Some(conversion) = &row.conversion {
        if fs
            .symlink_metadata(&row.root)
            .is_ok_and(|facts| facts.kind == FileKind::Dir)
        {
            undo_unchanged_conversion(rt, guard, store, &row.root, conversion)?;
        }
    }
    Ok(true)
}

/// The copy is in place: record its ownership and finish the row.
fn claim_copy(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    row: &CopyRow,
) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let home = &rt.scope.home.lexical;
    let mut record = row
        .copy_record
        .clone()
        .ok_or_else(|| ambiguous("has no copy record"))?;
    let ctx = OpContext::uncancellable(CorrelationId(row.id.0.clone()));
    record["content_hash"] = json!(crate::ops::skill_content_hash(fs, &ctx, &row.path)?);
    let mut registry = read_registry_document(fs, home)?;
    if copies(&registry)
        .and_then(|c| c.get(&row.copy_id))
        .is_some_and(|existing| !owns(existing, row))
    {
        return Err(ambiguous("found another copy recorded at its path"));
    }
    copies_mut(&mut registry)?.insert(row.copy_id.clone(), record);
    write_registry_document(guard, fs, home, registry)?;
    if link_matches(fs, &row.saved_link, row.link_target()?) {
        let (root, saved) = bind(fs, &rt.scope, &row.saved_link)?;
        let _ = root.writer().fsops_remove_file(&saved);
    }
    store.finish(guard, &row.id, EventStatus::Done, None)?;
    Ok(true)
}

/// Resumes an Undo of a copy. The Undo holds its claim while it runs and
/// gives it back when the files cannot be accounted for, so the copy is
/// never shown as undone when no Undo finished.
pub(crate) fn recover_undo(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    restore: &EventRecord,
) -> Result<bool, CoreError> {
    let Some(target_id) = restore.payload["target_event"].as_str() else {
        return Ok(false);
    };
    let Some(target) = store.get(&EventId(target_id.to_owned()))? else {
        return Ok(false);
    };
    if target.kind() != Some(EventKind::MakeIndependentCopy) {
        return Ok(false);
    }
    match &target.reverted_by {
        Some(by) if *by == restore.id => {}
        // Another Undo finished it since.
        Some(_) => return Ok(false),
        None => {
            if !store.claim_revert(guard, &target.id, &restore.id)? {
                return Ok(false);
            }
        }
    }
    let resumed = resume_undo(rt, guard, store, restore, &target);
    if resumed.is_err() {
        store.release_revert(guard, &target.id, &restore.id)?;
    }
    resumed.map(|()| true)
}

fn resume_undo(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    restore: &EventRecord,
    target: &EventRecord,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let home = &rt.scope.home.lexical;
    let row = CopyRow::read(target)?;
    check_root(fs, &row)?;
    let (staged_link, aside) = undo_paths(&row, &restore.id);
    if staged_link != payload_path(restore, "staged_restore_link")?
        || UNDO_KEYS
            .iter()
            .any(|key| restore.payload[key] != target.payload[key])
    {
        return Err(ambiguous("does not match the copy it undoes"));
    }
    let link_target = row.link_target()?;
    let expected = target
        .inverse
        .as_ref()
        .and_then(|inverse| inverse["post_fingerprint"].as_str());
    if check_shared(fs, &row).is_err() {
        keep_copy(rt, &row, &staged_link, &aside, expected)?;
        if let Some(record) = row.copy_record.clone() {
            put_ownership(guard, fs, home, &row.copy_id, Some(record))?;
        }
        store.release_revert(guard, &target.id, &restore.id)?;
        return store.finish(guard, &restore.id, EventStatus::Failed, None);
    }
    if link_matches(fs, &row.path, link_target) {
        remove_ownership(guard, fs, home, &row)?;
        if link_matches(fs, &staged_link, link_target) {
            let (root, staged) = bind(fs, &rt.scope, &staged_link)?;
            let _ = root.writer().fsops_remove_file(&staged);
        }
        remove_aside(rt, &row, &aside)?;
        return store.finish(guard, &restore.id, EventStatus::Done, None);
    }
    match fs.symlink_metadata(&row.path).map(|facts| facts.kind) {
        Ok(FileKind::Dir) => {
            let live = fingerprint(fs, &row.path)?;
            if expected.is_some_and(|expected| expected != live) {
                return Err(ambiguous("found the copy changed"));
            }
            remove_ownership(guard, fs, home, &row)?;
            put_link_back(rt, &row, &staged_link, &aside, &|_| Ok(()))?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            remove_ownership(guard, fs, home, &row)?;
            let (root, path) = bind(fs, &rt.scope, &row.path)?;
            let (_, staged) = bind(fs, &rt.scope, &staged_link)?;
            if link_matches(fs, &staged, link_target) {
                root.writer().fsops_rename_new(&staged, &path)
            } else if is_absent(fs, &staged) {
                root.writer().fsops_symlink(link_target, &path)
            } else {
                return Err(ambiguous("found unknown content where it stages the link"));
            }
            .map_err(|e| CoreError::io(&row.path, e))?;
            remove_aside(rt, &row, &aside)?;
        }
        _ => return Err(ambiguous("found unknown content where the copy was")),
    }
    store.finish(guard, &restore.id, EventStatus::Done, None)
}

/// Fails when the shared skill the copy's link led to is gone: putting the
/// link back would replace the only copy of the skill with a broken link.
fn check_shared(fs: &dyn ScopeFs, row: &CopyRow) -> Result<(), CoreError> {
    let shared = row.root.join(row.link_target()?);
    if fs
        .canonicalize(&shared)
        .and_then(|real| fs.symlink_metadata(&real))
        .map(|facts| facts.kind)
        .ok()
        != Some(FileKind::Dir)
    {
        return Err(changed(format!(
            "{} is gone, so Undo would replace the only copy of the skill with a broken link. Undo did not run.",
            shared.display()
        ))
        .at(&row.path));
    }
    Ok(())
}

/// Puts the copy an interrupted Undo moved aside back at its path, in place
/// of the link the Undo put back. Refuses when the copy aside is not whole:
/// a crash part way through deleting it.
fn keep_copy(
    rt: &Runtime,
    row: &CopyRow,
    staged_link: &Path,
    aside: &Path,
    expected: Option<&str>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let link_target = row.link_target()?;
    let (root, path) = bind(fs, &rt.scope, &row.path)?;
    let writer = root.writer();
    let in_place =
        fs.symlink_metadata(&row.path).map(|facts| facts.kind).ok() == Some(FileKind::Dir);
    if in_place && !is_absent(fs, aside) {
        return Err(ambiguous(
            "found a folder where the copy was while the copy is still moved aside",
        ));
    }
    if !in_place {
        if fs.symlink_metadata(aside).map(|facts| facts.kind).ok() != Some(FileKind::Dir)
            || match expected {
                Some(expected) => fingerprint(fs, aside)? != expected,
                None => false,
            }
        {
            return Err(ambiguous(
                "found the shared skill gone and the copy no longer whole",
            ));
        }
        if link_matches(fs, &row.path, link_target) {
            writer
                .fsops_remove_file(&path)
                .map_err(|e| CoreError::io(&row.path, e))?;
        } else if !is_absent(fs, &path) {
            return Err(ambiguous("found unknown content where the copy was"));
        }
        let (_, aside_entry) = bind(fs, &rt.scope, aside)?;
        writer
            .fsops_rename_new(&aside_entry, &path)
            .map_err(|e| CoreError::io(&row.path, e))?;
        let _ = writer.fsops_fsync_dir(&row.root);
    }
    if link_matches(fs, staged_link, link_target) {
        let (_, staged) = bind(fs, &rt.scope, staged_link)?;
        let _ = writer.fsops_remove_file(&staged);
    }
    Ok(())
}

/// Fails unless `link` is a link that leads to the folder `expected` names.
fn check_link(fs: &dyn ScopeFs, link: &Path, expected: &Path) -> Result<(), CoreError> {
    read_link_entry(fs, link)?;
    let source = fs
        .canonicalize(link)
        .map_err(|_| invalid(format!("{} is a broken link", link.display())).at(link))?;
    let expected = fs
        .canonicalize(expected)
        .map_err(|e| CoreError::io(expected, e))?;
    if source != expected {
        return Err(changed(format!("{} now leads somewhere else", link.display())).at(link));
    }
    if fs.symlink_metadata(&source).map(|facts| facts.kind).ok() != Some(FileKind::Dir) {
        return Err(invalid(format!("{} does not lead to a folder", link.display())).at(link));
    }
    Ok(())
}

/// The device and inode of `folder`, which must be a real folder.
fn real_folder(fs: &dyn ScopeFs, folder: &Path) -> Result<(u64, u64), CoreError> {
    let facts = fs
        .symlink_metadata(folder)
        .map_err(|e| CoreError::io(folder, e))?;
    if facts.kind != FileKind::Dir {
        return Err(invalid(format!("{} is not a real folder", folder.display())).at(folder));
    }
    fs.fsops_device_inode(folder)
        .map_err(|e| CoreError::io(folder, e))
}

/// Fails unless the copy's agent folder is still the real folder it was
/// made in.
fn check_root(fs: &dyn ScopeFs, row: &CopyRow) -> Result<(), CoreError> {
    let (Some(real_root), Some(device), Some(inode)) = (&row.real_root, row.device, row.inode)
    else {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "The copy's agent folder was never recorded",
        )
        .at(&row.path));
    };
    if row.path.parent() != Some(row.root.as_path()) {
        return Err(ambiguous("names a copy outside its agent folder"));
    }
    if fs.symlink_metadata(&row.root).map(|facts| facts.kind).ok() != Some(FileKind::Dir) {
        return Err(CoreError::new(
            ErrorCode::DriftConflict,
            format!(
                "{} is no longer a real folder. Undo the independent copies in it before going back to the whole-folder link.",
                row.root.display()
            ),
        )
        .at(&row.root));
    }
    if fs.canonicalize(&row.root).ok().as_ref() != Some(real_root)
        || fs.fsops_device_inode(&row.root).ok() != Some((device, inode))
    {
        return Err(changed(format!(
            "{} is not the folder the copy was made in",
            row.root.display()
        ))
        .at(&row.root));
    }
    Ok(())
}

/// Removes this row's staging folder: the copy built before the swap. It
/// holds nothing but a copy of a skill that is still at its source. Once the
/// row recorded the folder's fingerprint, it is removed only while it still
/// matches, so an edit saved there after a crash is kept.
fn remove_staging(rt: &Runtime, row: &CopyRow) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let kind = match fs.symlink_metadata(&row.staging) {
        Ok(facts) => facts.kind,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(CoreError::io(&row.staging, error)),
    };
    if row.staging != row.root.join(format!("{STAGING_PREFIX}{}", row.id.0))
        || kind != FileKind::Dir
    {
        return Err(ambiguous("found unknown content where it staged the copy"));
    }
    if let Some(staged) = &row.staged_print {
        if fingerprint(fs, &row.staging)? != *staged {
            return Err(ambiguous(
                "found the staged copy changed since it was built",
            ));
        }
    }
    let (root, staging) = bind(fs, &rt.scope, &row.staging)?;
    remove_tree(fs, root.writer(), &staging)
}

/// Drops this copy's ownership entry. Returns the entry it dropped. Refuses
/// when the entry describes another copy.
fn remove_ownership(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    home: &Path,
    row: &CopyRow,
) -> Result<Option<Value>, CoreError> {
    let mut registry = read_registry_document(fs, home)?;
    let Some(existing) = copies(&registry).and_then(|c| c.get(&row.copy_id)).cloned() else {
        return Ok(None);
    };
    if !owns(&existing, row) {
        return Err(ambiguous("found another copy recorded at its path"));
    }
    copies_mut(&mut registry)?.shift_remove(&row.copy_id);
    write_registry_document(guard, fs, home, registry)?;
    Ok(Some(existing))
}

/// Sets (or, for `None`, drops) one ownership entry.
fn put_ownership(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    home: &Path,
    copy_id: &str,
    entry: Option<Value>,
) -> Result<(), CoreError> {
    let mut registry = read_registry_document(fs, home)?;
    match entry {
        Some(entry) => copies_mut(&mut registry)?.insert(copy_id.to_owned(), entry),
        None => copies_mut(&mut registry)?.shift_remove(copy_id),
    };
    write_registry_document(guard, fs, home, registry)
}

/// Whether ownership entry `existing` is the one this row wrote.
fn owns(existing: &Value, row: &CopyRow) -> bool {
    let same = |key: &str, expected: &Value| existing[key] == *expected;
    match &row.copy_record {
        Some(record) => {
            same("deployment_id", &record["deployment_id"])
                && same("path", &record["path"])
                && (record["content_hash"].is_null()
                    || same("content_hash", &record["content_hash"]))
        }
        None => same("deployment_id", &json!(row.copy_id)) && same("path", &json!(row.path)),
    }
}

fn copies(registry: &Map<String, Value>) -> Option<&Map<String, Value>> {
    registry.get("copies").and_then(Value::as_object)
}

/// The `copies` map, created when missing. Anything else there is left
/// alone and refused, so a write never drops it.
fn copies_mut(registry: &mut Map<String, Value>) -> Result<&mut Map<String, Value>, CoreError> {
    registry
        .entry("copies".to_owned())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| invalid("skill-studio.json has a `copies` entry that is not a map"))
}

/// Copies the folder `from` to the new folder `to`, keeping links as links.
/// Files are not synced to disk one by one, as in the desktop code this
/// replaces: that cost about 12 ms for a small skill, and a power cut can
/// only damage the new copy, never the shared skill it came from.
fn copy_tree(
    fs: &dyn ScopeFs,
    writer: &dyn ScopeFs,
    from: &Path,
    to: &Path,
) -> Result<(), CoreError> {
    writer
        .fsops_create_dir(to)
        .map_err(|e| CoreError::io(to, e))?;
    // Before the files, so a private folder is never open to others.
    if let Some(mode) = crate::fsops::dir_mode(fs, from) {
        (writer.fsops_set_dir_mode(to, mode)).map_err(|e| CoreError::io(to, e))?;
    }
    let mut entries = fs.read_dir(from).map_err(|e| CoreError::io(from, e))?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in entries {
        let source = from.join(&entry.name);
        let dest = to.join(&entry.name);
        let facts = fs
            .symlink_metadata(&source)
            .map_err(|e| CoreError::io(&source, e))?;
        match facts.kind {
            FileKind::Dir => copy_tree(fs, writer, &source, &dest)?,
            FileKind::Symlink => {
                let target = fs
                    .read_link(&source)
                    .map_err(|e| CoreError::io(&source, e))?;
                writer
                    .fsops_symlink(&target, &dest)
                    .map_err(|e| CoreError::io(&dest, e))?;
            }
            FileKind::File => {
                let bytes = fs
                    .read_capped(&source, COPY_FILE_MAX_BYTES)
                    .map_err(|e| CoreError::io(&source, e))?;
                match facts.mode {
                    Some(mode) => {
                        writer.fsops_write_new_file_with_mode(&dest, &bytes, mode & 0o7777)
                    }
                    None => writer.fsops_write_new_file(&dest, &bytes),
                }
                .map_err(|e| CoreError::io(&dest, e))?;
            }
            FileKind::Other => {
                return Err(invalid(format!(
                    "{} is not a file, folder or link",
                    source.display()
                ))
                .at(&source))
            }
        }
    }
    Ok(())
}

/// Removes the folder `path` and everything in it, without following links.
fn remove_tree(fs: &dyn ScopeFs, writer: &dyn ScopeFs, path: &Path) -> Result<(), CoreError> {
    for entry in fs.read_dir(path).map_err(|e| CoreError::io(path, e))? {
        let child = path.join(&entry.name);
        let kind = fs
            .symlink_metadata(&child)
            .map_err(|e| CoreError::io(&child, e))?
            .kind;
        if kind == FileKind::Dir {
            remove_tree(fs, writer, &child)?;
        } else {
            writer
                .fsops_remove_file(&child)
                .map_err(|e| CoreError::io(&child, e))?;
        }
    }
    writer
        .fsops_remove_dir(path)
        .map_err(|e| CoreError::io(path, e))
}

fn link_matches(fs: &dyn ScopeFs, path: &Path, target: &Path) -> bool {
    fs.symlink_metadata(path)
        .is_ok_and(|facts| facts.kind == FileKind::Symlink)
        && fs.read_link(path).ok().as_deref() == Some(target)
}

fn project_of(scope: &RootScope) -> Option<PathBuf> {
    match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.clone()),
    }
}

fn changed(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::DriftConflict, message)
}
