//! `ops::remove`: takes one mutable deployment off disk, for all four owner
//! kinds `LifecycleOwnerKind::is_mutable` allows (`Copy`, `Fork`,
//! `Dotagents`, `SkillsSh`) - `docs/flows.md`'s
//! Remove row.
//!
//! `Copy`/`Fork` hold their own bytes, so this op renames the deployment's
//! directory straight into `<universal_root>/.skill-studio-quarantine/`
//! (never deletes it) - the same direct-`rename` shape `ops::park` already
//! uses to move a deployment out of the universal root, not
//! `fsops::stage`/`swap`: `swap` always *replaces* the final name with a
//! staged folder, and remove has no replacement to put there (see
//! `fsops::swap`'s own doc comment). `Dotagents`/`SkillsSh` call
//! `npx ... remove <name>` through the process-spawner port and let the CLI
//! delete its own files, matching `ops_install`'s `Dotagents`/`SkillsSh`
//! path and the desktop's current behavior (see `docs/flows.md` for operation guarantees).
//!
//! Every branch records its journal row - with an archival `backup_paths`
//! copy of the deployment's tree - before the first write, matching
//! `ops::park`. Unlike `park`, this op's `inverse` is a real
//! `restore_backup_inverse` for every branch: `BackupEntry::is_dir` lets the
//! generic `restore_event`/`RestorePlan::WriteDir` machinery replay a whole
//! directory tree back to its pre-remove bytes (see that field's own doc),
//! so a dedicated `unremove` op is not needed here the way `ops::unpark`
//! needed one.
//!
//! Quarantine retention: after a `Copy`/`Fork` removal, this op prunes the
//! oldest and the age-expired entries in the same universal root's
//! quarantine directory (see `prune_quarantine`'s own doc for both caps),
//! while still holding the exclusive lease this call already acquired -
//! `doctor::check_quarantine_within_cap` only detects the violation (see
//! that function's own doc: "pruning without a lease ... is not safe to do
//! from here"); this is that repair. Each prune that deletes at least one
//! entry gets its own `quarantine_prune` journal row.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::dto::{DeploymentDto, RemoveOutcome, RemoveRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventRecord, EventStatus};
use crate::identity::{
    BackingRelationship, DeploymentId, EventId, LifecycleOwnerKind, RootKind, RootScope, SkillName,
};
use crate::ops::{BatchChanged, Operation, Outcome};
use crate::ports::{
    ExclusiveGuard, FileKind, HistoryStore, MutationSession, OpContext, Runtime, ScopeFs,
};

/// Builds the argv `remove` hands the spawner, and the process cwd to run
/// it in - ported from the desktop's `commands.rs` builders:
/// `skills_sh_remove_args_for_scope` (`npx skills remove <name>... --yes
/// [--global]`) and `dotagents_remove_args` (`npx -y @sentry/dotagents
/// [--project] remove <name>`). Matching `ops_install_cli::cli_args_and_cwd`
/// (`skills@1.12.2 remove` has neither a `--cwd` nor a `--project` flag), both
/// kinds here get the project path as their process cwd for a project
/// scope - `commands.rs`'s `remove_skill` sets `command.current_dir(path)`
/// whenever `project_path` is `Some`, for both CLI kinds alike; `remove`
/// itself has no `--project`/`--cwd` flag of its own either. A global
/// scope runs in `home`, not the caller's folder: for agents with no global
/// skills folder the CLI deletes `<cwd>/agent/skills/<name>` and similar paths.
pub(crate) fn remove_cli_args_and_cwd(
    owner_kind: LifecycleOwnerKind,
    names: &[&str],
    scope: &RootScope,
    home: &Path,
) -> (Vec<String>, Option<PathBuf>) {
    let cwd = match scope {
        RootScope::Global => Some(home.to_path_buf()),
        RootScope::Project(project) => Some(project.0.clone()),
    };
    let names = names.iter().map(ToString::to_string);
    match owner_kind {
        LifecycleOwnerKind::SkillsSh => {
            let mut args = vec![
                crate::skills_cli_agents::SKILLS_CLI_PACKAGE.to_string(),
                "remove".to_string(),
            ];
            args.extend(names);
            args.push("--yes".to_string());
            if matches!(scope, RootScope::Global) {
                args.push("--global".to_string());
            }
            (args, cwd)
        }
        LifecycleOwnerKind::Dotagents => {
            let mut args = vec!["-y".to_string(), "@sentry/dotagents".to_string()];
            if matches!(scope, RootScope::Project(_)) {
                args.push("--project".to_string());
            }
            args.push("remove".to_string());
            args.extend(names);
            (args, cwd)
        }
        _ => (Vec::new(), None),
    }
}

/// Folders, relative to a project, that can hold the user's own source and that `npx skills
/// remove` of skills CLI 1.12.2 can delete in project scope: the eve and astrbot agents',
/// whether or not they are installed. The backup of a CLI removal does not cover them. The
/// agent folders in [`crate::skills_cli_agents`] are backed up instead.
const CLI_PROJECT_EXTRA_SKILL_DIRS: [&str; 2] = ["agent/skills", "data/skills"];

#[allow(clippy::expect_used)]
static NOT_IN_A_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{M}\p{N}]+").expect("a fixed pattern"));
#[allow(clippy::expect_used)]
static NO_LETTER_BEFORE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|-)[\p{M}-]+").expect("a fixed pattern"));

/// The CLI's `sanitizeName` (1.12.2, `dist/_chunks/diagnostics.mjs`): the folder name it
/// deletes for a skill. A name without an ASCII letter or digit keeps its own letters. Not
/// copied: the CLI also composes accents (NFC). A folder it made has them composed already, and
/// macOS finds the folder under either spelling.
pub(crate) fn cli_sanitize_name(name: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in name.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '_' {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    let trimmed: String = out
        .trim_matches(|c| c == '.' || c == '-')
        .chars()
        .take(255)
        .collect();
    if trimmed.contains(|c: char| c.is_ascii_alphanumeric()) {
        return trimmed;
    }
    // One hyphen for each run of anything else; a combining mark cannot start a word.
    let lower = name.to_lowercase();
    let words = NOT_IN_A_WORD.replace_all(&lower, "-");
    let own_letters = NO_LETTER_BEFORE.replace_all(&words, "$1");
    let mut end = own_letters.len().min(255);
    while !own_letters.is_char_boundary(end) {
        end -= 1;
    }
    match own_letters[..end].trim_end_matches('-') {
        "" if trimmed.is_empty() => "unnamed-skill".to_string(),
        "" => trimmed,
        own_letters => own_letters.to_string(),
    }
}

/// The `skills` folder of every Eve subagent under `<base>/agent/subagents`: the CLI deletes
/// `<sanitizeName(subagent)>/skills/<name>` for each real directory there.
fn eve_subagent_skill_paths(fs: &dyn ScopeFs, base: &Path, name: &str) -> Vec<PathBuf> {
    let subagents = base.join("agent/subagents");
    let Ok(entries) = fs.read_dir(&subagents) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|entry| entry.kind == FileKind::Dir)
        .map(|entry| {
            subagents
                .join(cli_sanitize_name(&entry.name))
                .join("skills")
                .join(name)
        })
        .collect()
}

/// The folders skills CLI 1.12.2 can delete for a skills.sh removal beyond the first-class
/// agents' own skills folders (the desktop's `skillsCliRemovesFolderAt` covers those). It is
/// the folders known to hold data worth keeping, not every folder the CLI touches: in a
/// project the two folders above plus each Eve subagent's `skills` folder; none in the global
/// scope, which Eve does not have.
fn cli_extra_deletion_paths(fs: &dyn ScopeFs, scope: &RootScope, name: &str) -> Vec<PathBuf> {
    let name = cli_sanitize_name(name);
    match scope {
        RootScope::Global => Vec::new(),
        RootScope::Project(project) => {
            let mut paths: Vec<PathBuf> = CLI_PROJECT_EXTRA_SKILL_DIRS
                .iter()
                .map(|relative| project.0.join(relative).join(&name))
                .collect();
            paths.extend(eve_subagent_skill_paths(fs, &project.0, &name));
            paths
        }
    }
}

/// Refuses a skills.sh removal that the CLI would turn into the loss of a real folder it does
/// not back up. A symlink is fine: the CLI deletes only the link. A folder that is the removed
/// folder itself, reached through a directory link, is fine too.
pub(crate) fn refuse_unbacked_cli_deletions(
    fs: &dyn ScopeFs,
    owner_kind: LifecycleOwnerKind,
    name: &str,
    scope: &RootScope,
    removed: &Path,
) -> Result<(), CoreError> {
    if owner_kind != LifecycleOwnerKind::SkillsSh {
        return Ok(());
    }
    let removed_real = fs.canonicalize(removed).ok();
    for path in cli_extra_deletion_paths(fs, scope, name) {
        let is_real_folder = fs
            .symlink_metadata(&path)
            .is_ok_and(|facts| facts.kind == FileKind::Dir);
        if !is_real_folder {
            continue;
        }
        if removed_real.is_some() && fs.canonicalize(&path).ok() == removed_real {
            continue;
        }
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "Removing would also delete the folder at {}, and Undo could not bring it back. Move that folder first.",
                path.display()
            ),
        )
        .at(&path));
    }
    Ok(())
}

/// What skills CLI 1.12.2 deletes in the agent skills folders it knows
/// ([`crate::skills_cli_agents`]) for a skills.sh removal, read before the CLI runs: real
/// folders to back up as copies, and symlinks as `(link, target)` pairs for the inverse's
/// `links`. Both skip the removed folder itself (even when reached through a directory link)
/// and the links `links` already holds, and neither repeats a folder two agent folders share.
#[derive(Default)]
pub(crate) struct CliAgentBackups {
    pub(crate) folders: Vec<PathBuf>,
    pub(crate) links: Vec<(PathBuf, PathBuf)>,
}

pub(crate) fn cli_agent_folder_backups(
    normalized: &crate::scope::NormalizedScope,
    fs: &dyn ScopeFs,
    scope: &RootScope,
    name: &str,
    removed: &Path,
    links: &[PathBuf],
) -> Result<CliAgentBackups, CoreError> {
    let home = &normalized.home.lexical;
    let removed_real = fs.canonicalize(removed).ok();
    let mut backups = CliAgentBackups::default();
    let mut folder_reals: Vec<PathBuf> = Vec::new();
    let name = cli_sanitize_name(name);
    // The CLI also clears Eve's subagent folders. A real folder there was
    // refused before; a link is saved like any other.
    let eve_subagents = match scope {
        RootScope::Global => Vec::new(),
        RootScope::Project(project) => eve_subagent_skill_paths(fs, &project.0, &name),
    };
    let deleted = crate::skills_cli_agents::cli_removal_targets(home, scope, &name)
        .into_iter()
        .chain(eve_subagents);
    for path in deleted {
        let path = cli_folder(normalized, scope, path);
        // Before any fs call: the caller's link loop reads these paths next.
        if links.contains(&path)
            || (matches!(scope, RootScope::Global)
                && crate::skills_cli_agents::in_unpicked_openclaw_home(fs, home, &path))
        {
            continue;
        }
        let facts = match fs.symlink_metadata(&path) {
            Ok(facts) => facts,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(CoreError::io(&path, error)),
        };
        if facts.kind == FileKind::Symlink {
            let target = fs
                .read_link(&path)
                .map_err(|error| CoreError::io(&path, error))?;
            backups.links.push((path, target));
            continue;
        }
        let real = fs.canonicalize(&path).unwrap_or_else(|_| path.clone());
        if removed_real.as_ref() == Some(&real) || folder_reals.contains(&real) {
            continue;
        }
        folder_reals.push(real);
        backups.folders.push(path);
    }
    let mut known = links.to_vec();
    known.extend(backups.links.iter().map(|(link, _)| link.clone()));
    let shared_links = cli_shared_links(normalized, fs, scope, &name, removed, &known)?;
    backups.links.extend(shared_links);
    Ok(backups)
}

/// Where the CLI looks for `path`, a folder of its table: it reads `CLAUDE_CONFIG_DIR` and
/// `GROK_HOME`, but no env var that moves pi's or `OpenCode`'s folder.
fn cli_folder(
    normalized: &crate::scope::NormalizedScope,
    scope: &RootScope,
    path: PathBuf,
) -> PathBuf {
    match path.strip_prefix(&normalized.home.lexical) {
        Ok(relative)
            if matches!(scope, RootScope::Global)
                && !relative.starts_with(".pi")
                && !relative.starts_with(".config/opencode") =>
        {
            normalized.global_root_path(relative)
        }
        _ => path,
    }
}

/// The links to the `shared` copy, as `(link, target)`, that a removal or an update by the CLI
/// deletes in the folders of agents that read the shared folder. Skips those in `known`.
/// `name` must be the CLI's sanitized folder name.
pub(crate) fn cli_shared_links(
    normalized: &crate::scope::NormalizedScope,
    fs: &dyn ScopeFs,
    scope: &RootScope,
    name: &str,
    shared: &Path,
    known: &[PathBuf],
) -> Result<Vec<(PathBuf, PathBuf)>, CoreError> {
    let Ok(shared) = fs.canonicalize(shared) else {
        return Ok(Vec::new());
    };
    let mut links = Vec::new();
    for path in crate::skills_cli_agents::cli_unlink_targets(&normalized.home.lexical, scope, name)
    {
        let path = cli_folder(normalized, scope, path);
        if known.contains(&path) {
            continue;
        }
        let is_link = match fs.symlink_metadata(&path) {
            Ok(facts) => facts.kind == FileKind::Symlink,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(CoreError::io(&path, error)),
        };
        if is_link && fs.canonicalize(&path).is_ok_and(|real| real == shared) {
            let target = fs
                .read_link(&path)
                .map_err(|error| CoreError::io(&path, error))?;
            links.push((path, target));
        }
    }
    Ok(links)
}

/// The first symlink inside the real folder at `dir`, if any. A backup copy cannot hold a
/// symlink, so Undo could not bring such a folder back.
pub(crate) fn find_nested_symlink(fs: &dyn ScopeFs, dir: &Path) -> Option<PathBuf> {
    let entries = fs.read_dir(dir).ok()?;
    for entry in entries {
        let path = dir.join(&entry.name);
        match entry.kind {
            FileKind::Symlink => return Some(path),
            FileKind::Dir => {
                if let Some(found) = find_nested_symlink(fs, &path) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

/// Runs `owner_kind`'s `remove` argv for `names` through the spawner port.
/// What it left on disk is [`removal_progress`]'s to say.
fn remove_via_cli(
    rt: &Runtime,
    ctx: &OpContext,
    owner_kind: LifecycleOwnerKind,
    names: &[&str],
    scope: &RootScope,
) -> Result<(), CoreError> {
    let spawner = rt.ports.spawner.as_ref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "this host build has no process spawner; dotagents/skills.sh removal is not available",
        )
    })?;
    if owner_kind == LifecycleOwnerKind::SkillsSh {
        crate::install_tools::require_skills_cli(rt, crate::install_tools::change_cwd(rt, scope))?;
    } else {
        crate::install_tools::require_node(rt)?;
    }
    let (args, cwd) = remove_cli_args_and_cwd(owner_kind, names, scope, &rt.scope.home.lexical);
    let spec = crate::skills_cli_agents::owner_tool_process(rt, args, cwd);
    let output = spawner.run(&spec, ctx.cancel.as_ref())?;
    if output.timed_out || output.status != Some(0) {
        return Err(crate::ops_update::cli_failure(
            if owner_kind == LifecycleOwnerKind::SkillsSh {
                "skills remove"
            } else {
                "dotagents remove"
            },
            &output,
        ));
    }
    Ok(())
}

/// How far a remove got, over every path it may delete.
pub(crate) struct RemovalProgress {
    /// A folder, link or lock row that is still there.
    left: Option<PathBuf>,
    /// A backed-up path is gone or differs from its backup.
    pub(crate) changed: bool,
}

/// Compares every path that the remove `row` may delete with what the row
/// saved before: the shared folder, the agent copies, the links and the lock
/// row. A finished, failed or cut-off remove is judged by this one check.
pub(crate) fn removal_progress(
    rt: &Runtime,
    store: &dyn HistoryStore,
    row: &EventRecord,
) -> Result<RemovalProgress, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let (Some(inverse), Some(backup_dir)) = (&row.inverse, &row.backup_dir) else {
        return Err(CoreError::new(
            ErrorCode::Incomplete,
            "the remove has no backup to compare with",
        ));
    };
    let mut progress = RemovalProgress {
        left: None,
        changed: false,
    };
    for entry in store.read_manifest(backup_dir)?.entries {
        let live = crate::events::fingerprint_path(fs, &entry.original)?;
        progress.changed |= live != entry.fingerprint;
        // The backed-up files are the dotagents ones, which stay.
        if entry.is_dir && live.is_some() {
            progress.left.get_or_insert(entry.original);
        }
    }
    for (link, target) in crate::events::parse_restore_links(inverse) {
        progress.changed |= fs.read_link(&link).ok() != Some(target);
        if !is_gone(fs, &link) {
            progress.left.get_or_insert(link);
        }
    }
    if row.payload["owner_kind"] == serde_json::json!(LifecycleOwnerKind::SkillsSh) {
        let lock_path = match &row.project_path {
            None => crate::lock_file::lock_file_path(&rt.scope.home.lexical),
            Some(project) => crate::lock_file::project_lock_file_path(project),
        };
        // The CLI drops the row last, so the row alone is never `changed`.
        if crate::lock_file::read_lock_entry_value(fs, &lock_path, &row.skill.0)?.is_some() {
            progress.left.get_or_insert(lock_path);
        }
    }
    Ok(progress)
}

fn is_gone(fs: &dyn ScopeFs, path: &Path) -> bool {
    fs.symlink_metadata(path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// Why `path` is still there: the failure of the CLI call, or that the CLI
/// left it, which `npx skills` does with exit 0.
fn left_by_cli(cli_run: &Result<(), CoreError>, path: &Path) -> CoreError {
    match cli_run {
        Err(error) => error.for_each_item(),
        Ok(()) => CoreError::new(
            ErrorCode::Io,
            format!("the skill is still in {}", path.display()),
        )
        .at(path),
    }
}

/// Removes one entry from the scope home's registry `copies` map, keyed by
/// deployment id - the write-back half of `ops_install::install_and_link`'s
/// own `Copy` branch, which inserts under the same key.
fn drop_copy_registry_entry(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    deployment_id: &str,
) -> Result<(), CoreError> {
    drop_registry_entry(rt, guard, fs, "copies", deployment_id)
}

/// Removes one entry from the scope home's registry `forks` map, keyed by
/// skill name (`ownership::HomeRegistry::forks`'s own key) - the write-back
/// half of whatever recorded the fork, mirroring [`drop_copy_registry_entry`]
/// for the other lifecycle owner kind that keeps its own registry row.
fn drop_fork_registry_entry(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    name: &str,
) -> Result<(), CoreError> {
    drop_registry_entry(rt, guard, fs, "forks", name)
}

/// The `registry_undo` entry for the `copies` (or `forks`) row this removal
/// drops, or `None` for owner kinds with no row of their own. `expected` is
/// absent: undo refuses when something re-created the row since.
fn registry_row_undo(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    deployment: &crate::dto::DeploymentDto,
    name: &str,
) -> Result<Option<serde_json::Value>, CoreError> {
    let (map_key, entry_key) = match deployment.owner_kind {
        LifecycleOwnerKind::Copy => ("copies", deployment.id.as_str()),
        LifecycleOwnerKind::Fork => ("forks", name),
        _ => return Ok(None),
    };
    let home = &rt.scope.home.lexical;
    let document = crate::ops_install::read_registry_document(fs, home)?;
    let Some(previous) = document.get(map_key).and_then(|map| map.get(entry_key)) else {
        return Ok(None);
    };
    Ok(Some(crate::ops_install::guarded_registry_undo(
        home,
        map_key,
        entry_key,
        Some(previous),
        None,
    )))
}

fn drop_registry_entry(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    map_key: &str,
    entry_key: &str,
) -> Result<(), CoreError> {
    let home = rt.scope.home.lexical.clone();
    let mut document = crate::ops_install::read_registry_document(fs, &home)?;
    let changed = document
        .get_mut(map_key)
        .and_then(serde_json::Value::as_object_mut)
        .is_some_and(|map| map.shift_remove(entry_key).is_some());
    if changed {
        crate::ops_install::write_registry_document(guard, fs, &home, document)?;
    }
    Ok(())
}

/// The chronological sort key for a quarantine entry named
/// `<skill>-<event-id>`: the `event-id` suffix, whose `ulid` text form sorts
/// chronologically (see `crate::identity::EventId`). Sorting by the suffix
/// rather than the full name matters because the skill name prefix varies
/// entry to entry and would otherwise dominate the comparison - a skill
/// named `alpha` would always look "oldest" next to one named `zeta`,
/// regardless of when each was actually quarantined.
fn quarantine_sort_key(name: &str) -> &str {
    name.rsplit_once('-').map_or(name, |(_, suffix)| suffix)
}

/// Age cap for a quarantine entry, alongside the count cap
/// (`doctor::QUARANTINE_RETENTION_CAP`): an entry older than this is pruned
/// even while the directory is under the count cap, so an idle install does
/// not carry a removed tree forever. Unmeasured against production
/// quarantine growth, like the count cap itself (its own doc).
const QUARANTINE_AGE_CAP: chrono::Duration = chrono::Duration::days(30);

/// Whether the quarantine entry whose [`quarantine_sort_key`] is `event_id`
/// is still referenced by a `remove` row that has not reached
/// [`EventStatus::Done`] - pruning it out from under a `Pending` or `Failed`
/// remove would delete the very backup that row's own undo (or a retry)
/// still needs. A row this cannot find (already gone, or never written) is
/// not "open", so it does not block the prune.
///
/// This exemption holds regardless of either cap in [`prune_quarantine`]:
/// an entry whose own `remove` row stays `Failed` is exempt from both the
/// count cap and [`QUARANTINE_AGE_CAP`] until that row is restored (through
/// `ops::restore_event`) or its remove is retried and reaches `Done` -
/// `quarantine_prune_keeps_the_entry_of_a_failed_remove_or_names_the_lost_entry`
/// covers the count cap; the age cap shares this same check
/// (`issue-3.9a-followup-a.md` tracks adding the age-cap counterpart).
fn is_referenced_by_open_remove(session: &MutationSession, event_id: &str) -> bool {
    let Ok(Some(record)) = session
        .store
        .get(&crate::identity::EventId(event_id.to_string()))
    else {
        return false;
    };
    (record.kind == EventKind::Remove.as_str() || record.kind == EventKind::Split.as_str())
        && record.status != EventStatus::Done
}

/// Prunes `quarantine_dir` down to `doctor::QUARANTINE_RETENTION_CAP`
/// entries and drops anything older than [`QUARANTINE_AGE_CAP`], oldest-
/// first by [`quarantine_sort_key`] - except an entry still referenced by an
/// open `remove` row (see [`is_referenced_by_open_remove`]), which is kept
/// regardless of age or cap. Records one `quarantine_prune` journal row
/// naming every entry it actually deleted, when it deletes at least one -
/// still under `remove`'s own exclusive lease. Best-effort on the deletes
/// themselves: a single entry this cannot remove (for example, a concurrent
/// reader) is left for the next remove's prune rather than failing this
/// one's own result.
pub(crate) fn prune_quarantine(
    rt: &Runtime,
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    quarantine_dir: &Path,
    triggering_skill: &crate::identity::SkillName,
) {
    let mut entries = fs.read_dir(quarantine_dir).unwrap_or_default();
    entries.retain(|e| !is_referenced_by_open_remove(session, quarantine_sort_key(&e.name)));
    entries.sort_by(|a, b| quarantine_sort_key(&a.name).cmp(quarantine_sort_key(&b.name)));

    let now = rt.ports.clock.now();
    let mut to_prune: Vec<String> = Vec::new();
    let mut kept = Vec::new();
    for entry in entries {
        let expired = ulid::Ulid::from_string(quarantine_sort_key(&entry.name))
            .ok()
            .is_some_and(|ulid| {
                let ts = chrono::DateTime::<chrono::Utc>::from(
                    std::time::UNIX_EPOCH + std::time::Duration::from_millis(ulid.timestamp_ms()),
                );
                now.signed_duration_since(ts) > QUARANTINE_AGE_CAP
            });
        if expired {
            to_prune.push(entry.name);
        } else {
            kept.push(entry);
        }
    }
    if kept.len() > crate::doctor::QUARANTINE_RETENTION_CAP {
        let excess = kept.len() - crate::doctor::QUARANTINE_RETENTION_CAP;
        to_prune.extend(kept.into_iter().take(excess).map(|e| e.name));
    }
    if to_prune.is_empty() {
        return;
    }
    for name in &to_prune {
        remove_tree_best_effort(fs, &quarantine_dir.join(name));
    }
    let id = rt.ports.ids.next_event_id();
    let draft = EventDraft {
        kind: EventKind::QuarantinePrune,
        skill: triggering_skill.clone(),
        harness: None,
        scope: None,
        project_path: None,
        payload: serde_json::json!({ "pruned": to_prune }),
        inverse: None,
        backup_dir: None,
    };
    if session.store.record(&session.guard, &id, &draft).is_ok() {
        let _ = session
            .store
            .finish(&session.guard, &id, EventStatus::Done, None);
    }
}

/// Deletes `path` and everything under it. `fsops_remove_dir` (like
/// `std::fs::remove_dir`) refuses a non-empty directory, so a quarantined
/// skill's folder needs its own contents removed bottom-up first -
/// best-effort throughout, matching `prune_quarantine`'s own doc: a stray
/// entry this cannot fully clear is left for the next prune.
pub(crate) fn remove_tree_best_effort(fs: &dyn ScopeFs, path: &Path) {
    let Ok(entries) = fs.read_dir(path) else {
        return;
    };
    for entry in entries {
        let child = path.join(&entry.name);
        match entry.kind {
            crate::ports::FileKind::Dir => remove_tree_best_effort(fs, &child),
            crate::ports::FileKind::File
            | crate::ports::FileKind::Symlink
            | crate::ports::FileKind::Other => {
                let _ = fs.fsops_remove_file(&child);
            }
        }
    }
    let _ = fs.fsops_remove_dir(path);
}

/// One skill whose checks passed, whose files are backed up, and whose
/// journal row is `pending`.
struct PreparedRemoval {
    id: EventId,
    deployment: DeploymentDto,
    skill: SkillName,
    tree_hash_before: String,
    links: Vec<PathBuf>,
    cli_folders: Vec<PathBuf>,
    saved_dotagents: Option<crate::dotagents_saved_entries::SavedEntries>,
    lock_undo: Option<crate::lock_file::LockRowUndo>,
    quarantine_target: Option<PathBuf>,
}

/// Removes one deployment, by `deployment.owner_kind` - see the module doc
/// for the write shape each branch takes. See [`remove_and_link`] for why
/// this needs an ordered write, not just a call.
///
/// Preconditions: exclusive lease; the deployment must resolve exactly once,
/// live at the universal root ([`RootKind::Universal`]), hold its own bytes
/// ([`BackingRelationship::Canonical`]), and have a mutable owner kind
/// ([`LifecycleOwnerKind::is_mutable`]).
pub fn remove(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RemoveRequest,
) -> Result<RemoveOutcome, CoreError> {
    remove_with_request(rt, ctx, || Ok(req))
}

/// Includes target resolution in the same trace as the requested operation.
pub fn remove_with_request<R: std::borrow::Borrow<RemoveRequest>>(
    rt: &Runtime,
    ctx: &OpContext,
    request: impl FnOnce() -> Result<R, CoreError>,
) -> Result<RemoveOutcome, CoreError> {
    rt.run(Operation::Remove, ctx, || {
        let request = request()?;
        remove_targets(
            rt,
            ctx,
            std::slice::from_ref(&request.borrow().deployment_id),
        )?
        .pop()
        .unwrap_or_else(|| Err(CoreError::new(ErrorCode::Internal, "remove had no target")))
    })
}

/// Removes several skills under one lease and one scan, with one `npx skills
/// remove` per scope. Each id may appear once. The answer has one result per
/// target, in order: a skill that is refused or that the CLI leaves does not
/// stop the others. The rows share a batch, so
/// [`restore_event_and_batch`](crate::ops::restore_event_and_batch) of any
/// one brings all of them back. The outer error means that nothing changed.
pub fn remove_batch(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &[DeploymentId],
) -> Result<Vec<Result<RemoveOutcome, CoreError>>, CoreError> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let mut results = Vec::new();
    let run = rt.run(Operation::Remove, ctx, || {
        results = remove_targets(rt, ctx, targets)?;
        // The trace reports a failed skill; the caller reads each result.
        let changed = results.changed();
        match results.iter().find_map(|result| result.as_ref().err()) {
            Some(error) => Err(error.for_each_item().after_batch_changes(changed)),
            None => Ok(BatchChanged(changed)),
        }
    });
    match run {
        Err(error) if results.is_empty() => Err(error),
        _ => Ok(results),
    }
}

fn remove_targets(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &[DeploymentId],
) -> Result<Vec<Result<RemoveOutcome, CoreError>>, CoreError> {
    ctx.checkpoint()?;
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let step_start = clock.monotonic();
    // An id that names no skill needs the full scan.
    let skills: Option<Vec<_>> = targets.iter().map(DeploymentId::skill_name).collect();
    let session = MutationSession::begin_for(rt, ctx, &skills.unwrap_or_default());
    ctx.take_timing();
    let mut session = session?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let step_start = clock.monotonic();
    // Taken before the rows' own ids, so it sorts before them.
    let batch = (targets.len() > 1).then(|| rt.ports.ids.next_event_id());
    // The skills that skills.sh installed in one scope share one `npx` call.
    // Every other removal runs alone: a saved dotagents entry names its
    // neighbors, so it must be read after the removal before it.
    let mut groups: Vec<(Option<RootScope>, Vec<usize>)> = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let shared = session
            .resolve_exact(target)
            .ok()
            .filter(|found| found.owner_kind == LifecycleOwnerKind::SkillsSh)
            .map(|found| found.root.scope.clone());
        match groups
            .iter_mut()
            .find(|(scope, _)| scope.is_some() && *scope == shared)
        {
            Some((_, group)) => group.push(index),
            None => groups.push((shared, vec![index])),
        }
    }
    let mut results = BTreeMap::new();
    for (_, group) in groups {
        let mut prepared = Vec::new();
        for index in group {
            let removal = ctx
                .checkpoint()
                .and_then(|()| prepare_removal(rt, &mut session, &targets[index], batch.as_ref()));
            match removal {
                Ok(removal) => prepared.push((index, removal)),
                Err(error) => {
                    results.insert(index, Err(error));
                }
            }
        }
        let names: Vec<&str> = prepared.iter().map(|(_, r)| r.skill.0.as_str()).collect();
        let cli_run = match prepared.first() {
            Some((_, first)) if first.quarantine_target.is_none() => {
                let DeploymentDto {
                    owner_kind, root, ..
                } = &first.deployment;
                remove_via_cli(rt, ctx, *owner_kind, &names, &root.scope)
            }
            _ => Ok(()),
        };
        for (index, removal) in prepared {
            results.insert(index, finish_removal(rt, &mut session, removal, &cli_run));
        }
    }
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "remove", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "remove",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok(results.into_values().collect())
}

/// Checks one target, backs up everything its removal deletes, and records
/// its `pending` row. A target it refuses is left as it was.
fn prepare_removal(
    rt: &Runtime,
    session: &mut MutationSession,
    target: &DeploymentId,
    batch: Option<&EventId>,
) -> Result<PreparedRemoval, CoreError> {
    let deployment = session.resolve_exact(target)?.clone();
    if deployment.root.kind != RootKind::Universal {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "only a universal folder copy can be removed",
        )
        .at(&deployment.path));
    }
    if deployment.backing != BackingRelationship::Canonical {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "only the copy holding the bytes can be removed, not a link",
        )
        .at(&deployment.path));
    }
    if !deployment.owner_kind.is_mutable() {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "this copy's owner kind does not allow Skill Studio to remove it",
        )
        .at(&deployment.path));
    }
    let skill = crate::ops::resolve_skill(&session.fresh, &deployment.id)?.clone();
    let fs = rt.ports.fs.as_ref();
    refuse_unbacked_cli_deletions(
        fs,
        deployment.owner_kind,
        &skill.name.0,
        &deployment.root.scope,
        &deployment.path,
    )?;
    let tree_hash_before = crate::tree_hash::tree_hash(fs, &deployment.path)?;
    // Every harness's link, not just Claude Code's - `RemoveRequest` has no
    // `harnesses` field to restrict this to (see `dto::RemoveRequest`), so
    // every link found under the deployment's own tree is dropped.
    let links: Vec<PathBuf> = crate::ops::find_all_links(&skill, &deployment.path, fs)
        .into_iter()
        .map(|d| d.path.clone())
        .collect();
    // Each link's own target, read before anything moves, so the inverse
    // below can recreate it verbatim - the CLI kinds' own links target
    // `deployment.path` itself, about to be renamed away or deleted, so
    // reading the target after the write would find nothing to read.
    let mut link_targets: Vec<(PathBuf, PathBuf)> = links
        .iter()
        .filter_map(|link| fs.read_link(link).ok().map(|target| (link.clone(), target)))
        .collect();
    // The skills CLI also deletes `<agent skills folder>/<name>` for every agent it knows,
    // scanned or not; back those up like the tree itself so Undo can bring them back.
    let CliAgentBackups {
        folders: cli_folders,
        links: cli_links,
    } = if deployment.owner_kind == LifecycleOwnerKind::SkillsSh {
        cli_agent_folder_backups(
            &rt.scope,
            fs,
            &deployment.root.scope,
            &skill.name.0,
            &deployment.path,
            &links,
        )?
    } else {
        CliAgentBackups::default()
    };
    if let Some(nested) = cli_folders
        .iter()
        .find_map(|folder| find_nested_symlink(fs, folder))
    {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "Removing would also delete a folder holding the link {}, and Undo could not bring it back. Move that link first.",
                nested.display()
            ),
        )
        .at(&nested));
    }
    // Undo writes these back through the scope's confinement; a folder it would refuse
    // (reached through a link out of the scope, say) must not be deleted first.
    if let Some(folder) = cli_folders
        .iter()
        .find(|folder| crate::ports::confine_write_through(&rt.scope, fs, folder).is_err())
    {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "Removing would also delete the folder at {}, which is outside the folders Skill Studio manages, and Undo could not bring it back. Move that folder first.",
                folder.display()
            ),
        )
        .at(folder));
    }
    let mut links_to_remove = links.clone();
    links_to_remove.extend(cli_links.iter().map(|(link, _)| link.clone()));
    link_targets.extend(cli_links);
    // Undo recreates each saved link through `recreate_link`'s confinement; a link whose
    // target it would refuse must not be deleted first.
    if let Some((link, _)) = link_targets.iter().find(|(link, target)| {
        let resolved = crate::fsops::join_lexical(link.parent().unwrap_or(link), target);
        crate::ports::confine(&rt.scope, fs, &resolved).is_err()
    }) {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "Removing would also delete the link {}, which points outside the folders Skill Studio manages, and Undo could not bring it back. Move that link first.",
                link.display()
            ),
        )
        .at(link));
    }
    let scope_label = crate::ops::scope_label(&deployment.root.scope).to_string();
    let project_path = match &deployment.root.scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.clone()),
    };

    let universal_root = deployment
        .path
        .parent()
        .ok_or_else(|| {
            CoreError::new(ErrorCode::Io, "a universal folder copy path has no parent")
                .at(&deployment.path)
        })?
        .to_path_buf();
    let quarantine_dir = universal_root.join(crate::doctor::QUARANTINE_DIR_NAME);

    let id = rt.ports.ids.next_event_id();
    let is_quarantined = matches!(
        deployment.owner_kind,
        LifecycleOwnerKind::Copy | LifecycleOwnerKind::Fork
    );
    let quarantine_target =
        is_quarantined.then(|| quarantine_dir.join(format!("{}-{}", skill.name.0, id.0)));

    // Every owner kind gets a real archival copy of the tree before the
    // first write - see the module doc on why this also wires up a real
    // `restore_backup_inverse`, unlike `park`. `deployment.path` is listed
    // first so its manifest entry (and thus `pre_fingerprint` below) is
    // `manifest.entries[0]` regardless of what else this backs up.
    // `Copy`/`Fork` also drop a registry row
    // (`drop_copy_registry_entry`/`drop_fork_registry_entry` below) that a
    // restore should bring back, not just the tree's bytes; see
    // `registry_row_undo` for how that row is saved. Each harness
    // link this removes goes in `inverse.links` instead (see
    // `restore_backup_inverse_with_links`'s own doc): a symlink copied into
    // a backup manifest would restore as a plain file, not a link.
    let saved_dotagents = if deployment.owner_kind == LifecycleOwnerKind::Dotagents {
        Some(crate::dotagents_saved_entries::SavedEntries::capture(
            rt,
            &deployment.root.scope,
            &skill.name.0,
        )?)
    } else {
        None
    };
    let mut backup_targets = vec![deployment.path.clone()];
    if let Some(saved) = &saved_dotagents {
        backup_targets.extend(saved.backup_paths());
    }
    backup_targets.extend(cli_folders.iter().cloned());
    // The registry row goes in the inverse's `registry_undo` instead of a
    // whole-file backup: undo puts back only this row, so registry edits made
    // after the remove survive it.
    let registry_undo = registry_row_undo(rt, fs, &deployment, &skill.name.0)?;
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &backup_targets)?;
    let pre_fingerprint = manifest
        .entries
        .first()
        .and_then(|e| e.fingerprint.as_ref());
    let lock_undo = if deployment.owner_kind == LifecycleOwnerKind::SkillsSh {
        let lock = crate::lock_file::LockRowUndo::before_write(
            fs,
            &rt.scope.home.lexical,
            &deployment.root.scope,
            &skill.name.0,
        )?;
        lock.previous.is_some().then_some(lock)
    } else {
        None
    };
    let mut inverse = crate::events::restore_backup_inverse_with_links(
        &deployment.path,
        pre_fingerprint,
        None,
        &link_targets,
    );
    if let Some(lock) = &lock_undo {
        inverse["lock_row_undo"] = serde_json::json!(lock);
    }
    if let Some(saved) = &saved_dotagents {
        inverse["dotagents_saved_entries"] = serde_json::json!(saved);
    }
    if let Some(entry) = registry_undo {
        inverse["registry_undo"] = serde_json::json!([entry]);
    }
    let backup_dir = Some(manifest.backup_dir);

    let mut payload = serde_json::json!({
        "deployment_id": deployment.id.as_str(),
        "owner_kind": deployment.owner_kind,
        "from": deployment.path,
        "to": quarantine_target,
        "links": links,
    });
    if let Some(batch) = batch {
        payload["batch"] = serde_json::json!(batch.0);
    }
    let draft = EventDraft {
        kind: EventKind::Remove,
        skill: skill.name.clone(),
        harness: None,
        scope: Some(scope_label),
        project_path,
        payload,
        inverse: Some(inverse),
        backup_dir,
    };
    session.store.record(&session.guard, &id, &draft)?;

    // Before the CLI runs, each extra folder is marked "post-state unknown": if the CLI
    // dies partway, or the reconciling patch below fails, Undo needs force rather than
    // overwrite a folder recreated since.
    let unknown_post: Vec<_> = cli_folders
        .iter()
        .map(|folder| {
            (
                folder.clone(),
                Err(CoreError::new(ErrorCode::Io, "post-removal state unknown").at(folder)),
            )
        })
        .collect();
    if let Err(error) = session.store.patch_inverse(
        &session.guard,
        &id,
        crate::events::with_secondary_post(serde_json::json!({}), &unknown_post),
    ) {
        let _ = session
            .store
            .finish(&session.guard, &id, EventStatus::Failed, None);
        return Err(error);
    }
    Ok(PreparedRemoval {
        id,
        deployment,
        skill: skill.name,
        tree_hash_before,
        links: links_to_remove,
        cli_folders,
        saved_dotagents,
        lock_undo,
        quarantine_target,
    })
}

/// Moves a copy or fork into quarantine, or checks what `cli_run` left of a
/// skill, then settles the skill's row from what is on disk.
fn finish_removal(
    rt: &Runtime,
    session: &mut MutationSession,
    mut removal: PreparedRemoval,
    cli_run: &Result<(), CoreError>,
) -> Result<RemoveOutcome, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let write_result = remove_and_link(rt, session, fs, &removal, cli_run);
    let mut saved_dotagents = removal.saved_dotagents.take();
    let lock_undo = removal.lock_undo.take();
    let PreparedRemoval {
        id, cli_folders, ..
    } = &removal;
    // Success or not, record what each extra folder holds now (normally nothing), so Undo
    // refuses to overwrite a folder put there after the remove unless forced.
    if !cli_folders.is_empty() {
        let secondary_post: Vec<_> = cli_folders
            .iter()
            .map(|folder| (folder.clone(), crate::events::fingerprint_path(fs, folder)))
            .collect();
        let _ = session.store.patch_inverse(
            &session.guard,
            id,
            crate::events::with_secondary_post(serde_json::json!({}), &secondary_post),
        );
    }
    let metadata_result = saved_dotagents
        .as_mut()
        .map(|saved| {
            saved.capture_after(fs)?;
            session.store.patch_inverse(
                &session.guard,
                id,
                serde_json::json!({"dotagents_saved_entries": saved}),
            )
        })
        .transpose();
    let progress = session
        .store
        .get(id)
        .and_then(|row| row.ok_or_else(|| CoreError::missing_event(&id.0)))
        .and_then(|row| removal_progress(rt, session.store.as_ref(), &row));
    let unchanged = progress.as_ref().is_ok_and(|progress| !progress.changed);
    let write_result = write_result
        .and(metadata_result.map(|_| ()))
        .and_then(|()| match progress?.left {
            Some(path) => Err(left_by_cli(cli_run, &path)),
            None => Ok(()),
        });
    if let Err(e) = write_result {
        // The CLI drops the lock row last, so a failed call can leave it. Undo
        // then expects the saved row; any other row is someone else's write.
        if let Some(mut lock) = lock_undo {
            let live = crate::lock_file::read_lock_entry_value(fs, &lock.path, &lock.skill);
            if live.is_ok_and(|row| row == lock.previous) {
                lock.expected.clone_from(&lock.previous);
                let _ = session.store.patch_inverse(
                    &session.guard,
                    id,
                    serde_json::json!({ "lock_row_undo": lock }),
                );
            }
        }
        if unchanged {
            // Nothing was deleted, so Undo has nothing to put back.
            let _ = session.store.patch_payload(
                &session.guard,
                id,
                serde_json::json!({ crate::events::ROLLED_BACK_PAYLOAD_KEY: true }),
            );
        } else if let Ok(Some(left)) = crate::events::fingerprint_path(fs, &removal.deployment.path)
        {
            // The CLI can delete part of a folder and then leave it. Undo
            // puts back a folder that is still as the CLI left it.
            let _ = session.store.patch_inverse(
                &session.guard,
                id,
                serde_json::json!({"post_fingerprint": left.bare_hex()}),
            );
        }
        let _ = session
            .store
            .finish(&session.guard, id, EventStatus::Failed, None);
        // Names the row that Undo can put back what is gone from.
        return Err(if unchanged {
            e
        } else {
            e.with_completed_events(vec![id.clone()])
        });
    }
    session
        .store
        .finish(&session.guard, id, EventStatus::Done, None)?;
    if let Some(quarantine_dir) = removal.quarantine_target.as_deref().and_then(Path::parent) {
        // Still under this call's exclusive lease - see `prune_quarantine`'s
        // own doc.
        prune_quarantine(rt, session, fs, quarantine_dir, &removal.skill);
    }
    Ok(RemoveOutcome {
        event_id: removal.id,
        deployment_id: removal.deployment.id,
        skill: removal.skill,
        tree_hash_before: removal.tree_hash_before,
        quarantine_path: removal.quarantine_target,
    })
}

/// A quarantine sweep with no accompanying `remove` call: `remove`'s own
/// prune (above) only fires as a side effect of removing a skill, so
/// quarantine never shrinks for a user who simply stops calling `remove`
/// (`issue-3.9a-followup-a.md` item 3). The desktop host runs this once at
/// startup, after its first scan, off the UI thread (unit 3.9b); other
/// hosts may schedule it too. Same exclusive lease and [`prune_quarantine`]
/// call `remove` uses; the triggering-skill field on the resulting journal
/// row is empty since no one skill triggered this sweep - `SkillName` has
/// no `Option` of its own, so an empty name is the sentinel, and Activity
/// renders the row without a skill subject when it sees one (see
/// `SkillHistorySection.tsx`).
pub fn sweep_quarantine(
    rt: &Runtime,
    ctx: &OpContext,
    scope: &RootScope,
) -> Result<QuarantineSwept, CoreError> {
    rt.run(Operation::SweepQuarantine, ctx, || {
        sweep_quarantine_body(rt, ctx, scope)
    })
}

/// A sweep ended. It does not say whether it pruned anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct QuarantineSwept;

impl Outcome for QuarantineSwept {}

fn sweep_quarantine_body(
    rt: &Runtime,
    ctx: &OpContext,
    scope: &RootScope,
) -> Result<QuarantineSwept, CoreError> {
    ctx.checkpoint()?;
    let mut session = MutationSession::begin(rt, ctx)?;
    let fs = rt.ports.fs.as_ref();
    let universal_root =
        crate::ops_install::scope_root(rt, scope).join(crate::identity::UNIVERSAL_ROOT_RELATIVE);
    let quarantine_dir = universal_root.join(crate::doctor::QUARANTINE_DIR_NAME);
    let no_triggering_skill = crate::identity::SkillName(String::new());
    prune_quarantine(rt, &mut session, fs, &quarantine_dir, &no_triggering_skill);
    session.finish(rt, ctx);
    Ok(QuarantineSwept)
}

/// The write-and-link step every `remove` call shares, once its journal row
/// is already recorded: renames the tree into quarantine (`Copy`/`Fork`) or
/// checks that the CLI's own `remove` took it (`Dotagents`/`SkillsSh`) FIRST, then removes
/// every harness's link. The tree op runs first, not last as an earlier
/// revision had it, so a failed link removal never leaves the tree gone but
/// the journal row (and its `restore_backup` inverse) pointing at a path
/// whose links were already dropped out from under it - and any `Err` this
/// returns, including one from partway through link cleanup after the tree
/// op already succeeded, makes the caller ([`finish_removal`]) mark the row
/// `Failed` rather than `Done`: an unremoved link is not a state the row
/// should report as complete.
fn remove_and_link(
    rt: &Runtime,
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    removal: &PreparedRemoval,
    cli_run: &Result<(), CoreError>,
) -> Result<(), CoreError> {
    let deployment = &removal.deployment;
    match deployment.owner_kind {
        LifecycleOwnerKind::Copy | LifecycleOwnerKind::Fork => {
            let quarantine_target = removal.quarantine_target.as_deref().ok_or_else(|| {
                CoreError::new(ErrorCode::Io, "a quarantined removal always has a target")
            })?;
            crate::ops::ensure_dir_all(
                rt,
                session,
                fs,
                quarantine_target.parent().unwrap_or(quarantine_target),
            )?;
            let scoped_from = crate::ports::confine(&rt.scope, fs, &deployment.path)?;
            let scoped_to = crate::ports::confine(&rt.scope, fs, quarantine_target)?;
            fs.rename(&session.guard, &scoped_from, &scoped_to)
                .map_err(|e| CoreError::io(&deployment.path, e))?;
            match deployment.owner_kind {
                LifecycleOwnerKind::Copy => {
                    drop_copy_registry_entry(rt, &session.guard, fs, deployment.id.as_str())?;
                }
                LifecycleOwnerKind::Fork => {
                    drop_fork_registry_entry(rt, &session.guard, fs, &removal.skill.0)?;
                }
                _ => unreachable!("matched above"),
            }
        }
        LifecycleOwnerKind::Dotagents | LifecycleOwnerKind::SkillsSh => {
            // A dotagents call names one skill, so its failure is that skill's.
            if let (LifecycleOwnerKind::Dotagents, Err(error)) = (deployment.owner_kind, cli_run) {
                return Err(error.for_each_item());
            }
            if !is_gone(fs, &deployment.path) {
                return Err(left_by_cli(cli_run, &deployment.path));
            }
        }
        _ => {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                "this owner kind is not editable and was already refused before this step",
            ))
        }
    }
    for link_path in &removal.links {
        // The real `npx skills remove`/`npx -y @sentry/dotagents remove`
        // (no `--agent` given) already deletes the per-agent links itself
        // before this op ever reaches its own link loop - so for
        // `Dotagents`/`SkillsSh` a link this finds already gone is the
        // expected, successful case, not a crash partway through. The skills
        // CLI leaves some, now dangling: it skips an agent folder that is
        // itself a link, and every link when `.agents/skills` is one.
        // `Copy`/`Fork` links are never touched by any CLI, so for them a missing link would instead mean this same
        // op already ran once for this deployment; treating it as removed
        // either way keeps `remove` idempotent rather than failing a row
        // whose deployment, links, and lock entry are already gone. Only
        // `NotFound` gets this tolerance: any other `symlink_metadata` error
        // (a `PermissionDenied` on an unreadable parent, for example) means
        // this cannot tell whether the link is actually gone, so it fails
        // the row rather than reporting `Done` with a link still on disk.
        match fs.symlink_metadata(link_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(CoreError::io(link_path, e)),
            Ok(_) => {}
        }
        let scoped_link = crate::ports::confine(&rt.scope, fs, link_path)?;
        fs.remove_file(&session.guard, &scoped_link)
            .map_err(|e| CoreError::io(link_path, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ProjectRef;

    /// `cli_sanitize_name` against the values skills CLI 1.12.2's own `sanitizeName`
    /// (`dist/_chunks/diagnostics.mjs`) returned for the same inputs, run with node. A wrong value here means
    /// the guard checks a folder the CLI never deletes, or misses one it does.
    #[test]
    fn cli_sanitize_name_matches_the_skills_cli_sanitize_name_or_names_the_diverging_input() {
        let long_with_dash = format!("{}-y", "x".repeat(254));
        let cases: Vec<(String, String)> = vec![
            ("My Skill".into(), "my-skill".into()),
            ("--a..b--".into(), "a..b".into()),
            ("a--b".into(), "a-b".into()),
            (".a.".into(), "a".into()),
            ("_a_b_".into(), "_a_b_".into()),
            ("!!!".into(), "unnamed-skill".into()),
            ("\u{c4}B".into(), "b".into()),
            ("a".repeat(300), "a".repeat(255)),
            (long_with_dash, format!("{}-", "x".repeat(254))),
            ("...".into(), "unnamed-skill".into()),
            ("_".into(), "_".into()),
            ("日本語 スキル".into(), "日本語-スキル".into()),
            ("Привет--мир-".into(), "привет-мир".into()),
            ("_日".into(), "日".into()),
            ("हिन्दी".into(), "हिन्दी".into()),
            ("ภาษา ไทย!".into(), "ภาษา-ไทย".into()),
        ];
        for (input, expected) in cases {
            assert_eq!(cli_sanitize_name(&input), expected, "input {input:?}");
        }
    }

    /// `remove_cli_args_and_cwd_matches_the_desktop_builders_verbatim_or_names_the_drifted_argv`:
    /// table test over {global, project} x {`SkillsSh`, `Dotagents`} -
    /// mirrors `ops_install_cli`'s own drift check, this time against
    /// `commands.rs`'s `skills_sh_remove_args_for_scope` and
    /// `dotagents_remove_args`.
    #[test]
    fn remove_cli_args_and_cwd_matches_the_desktop_builders_verbatim_or_names_the_drifted_argv() {
        let project = RootScope::Project(ProjectRef(PathBuf::from("/proj")));

        // This drift check's own row shape, not a domain type anything else
        // needs - named here purely to satisfy clippy's `type_complexity`,
        // matching `ops_install_cli`'s own `Case` alias.
        type Case<'a> = (
            &'a str,
            LifecycleOwnerKind,
            &'a RootScope,
            Vec<&'a str>,
            Option<PathBuf>,
        );
        let cases: Vec<Case> = vec![
            (
                "skills.sh global",
                LifecycleOwnerKind::SkillsSh,
                &RootScope::Global,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "remove",
                    "alpha",
                    "--yes",
                    "--global",
                ],
                Some(PathBuf::from("/home")),
            ),
            (
                "skills.sh project",
                LifecycleOwnerKind::SkillsSh,
                &project,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "remove",
                    "alpha",
                    "--yes",
                ],
                Some(PathBuf::from("/proj")),
            ),
            (
                "dotagents global",
                LifecycleOwnerKind::Dotagents,
                &RootScope::Global,
                vec!["-y", "@sentry/dotagents", "remove", "alpha"],
                Some(PathBuf::from("/home")),
            ),
            (
                "dotagents project",
                LifecycleOwnerKind::Dotagents,
                &project,
                vec!["-y", "@sentry/dotagents", "--project", "remove", "alpha"],
                Some(PathBuf::from("/proj")),
            ),
        ];
        for (label, owner_kind, scope, expected_args, expected_cwd) in cases {
            let (args, cwd) =
                remove_cli_args_and_cwd(owner_kind, &["alpha"], scope, Path::new("/home"));
            let expected_args: Vec<String> = expected_args.into_iter().map(String::from).collect();
            assert_eq!(args, expected_args, "{label}: argv");
            assert_eq!(cwd, expected_cwd, "{label}: cwd");
        }
    }
}
