//! `ops::update`: refreshes one already-installed skill in place, by
//! [`InstallMethod::Copy`], `Dotagents`, or `SkillsSh` - the same three
//! methods `ops_install` writes, reusing its lease/journal/registry helpers
//! (`crate::ops_install::{journal_root, ensure_journal_root, scope_root,
//! registry_path, read_registry_document, write_registry_document,
//! method_wire_name, copy_deployment_id}`, all made `pub(crate)` for this
//! module - see that module's own doc for what each one does).
//!
//! Every method takes the per-scope exclusive lease
//! ([`crate::ports::MutationSession::begin`]), records an `update` journal
//! row - a backup of the *existing* destination (never "absent", unlike
//! install's: `update` only ever runs over a deployment already on disk) and
//! the `restore_backup` inverse that undoes it - before the first byte
//! moves. See `docs/flows.md` for operation guarantees.
//!
//! `Copy` re-stages fresh `req.files` beside the destination and swaps them
//! in through [`crate::fsops::swap`], which - since a folder already sits at
//! `final_name` this time - takes its own "exchange, then move the old one
//! into `quarantine_dir`" path, so the previous tree lands in
//! [`crate::doctor::QUARANTINE_DIR_NAME`] - the same folder the doctor
//! prune and check sweep, not an update-specific name - rather than being
//! deleted. [`crate::fsops::swap`]'s `quarantine_dir` is confined under the
//! same [`crate::fsops::Root`] as `stage`/`final_name` (see that function's
//! own doc), so it cannot resolve to the desktop's separate
//! `<home>/.agents/skills-trash` without changing that primitive's contract
//! - the brief for this unit named `skills-trash` as the model location, but
//!   this reuses `fsops::swap`'s own quarantine convention instead of
//!   widening the primitive; see the unit's PR body for that deviation.
//!
//! `SkillsSh` runs the installer against the backup in a temporary home.
//! Only the folders the user already had and the installer’s lock row can
//! reach the live installation, after a second comparison with the backup.
//! `Dotagents` uses the same stage with only the selected declarations.
//!
//! Both tools write the source's files whole, so the manual or automatic
//! setting a person chose is written into the new files right after
//! ([`crate::invocation_setting`]), before the row is finished: one undo takes
//! back both.
//!
//! `Dotagents` never uses `dotagents add`: in dotagents 3.1.0 `add` looks
//! for plugins before skills and fails on a repo whose marketplace lists
//! `"source": "./"` (upstream getsentry/dotagents#198), and it ignores the
//! entry's `path`. The skill is already declared as a `[[skills]]` entry in
//! the scope's `agents.toml`, so an update sets that entry's `ref` (only
//! when the caller resolved a newer commit) and runs `install`, which
//! fetches whatever the entry now names. Only the selected shared folder,
//! lock entry and any updated pin leave the stage.

pub(crate) mod dotagents;
use dotagents::DotagentsPlan;
pub(crate) mod staged;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::dto::{InstallMethod, UpdateAllItem, UpdateAllOutcome, UpdateOutcome, UpdateRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{fingerprint_path, EventDraft, EventKind, EventStatus};
use crate::files_before::{FilesBefore, Look};
use crate::fsops::{self, Root};
use crate::identity::{EventId, PlanId, RootScope, SkillName, UNIVERSAL_ROOT_RELATIVE};
use crate::invocation_setting::SettingsBeforeUpdate;
use crate::journal::FsJournal;
use crate::ops::Operation;
use crate::ops_install;
use crate::ports::{
    ExclusiveGuard, FileKind, MutationSession, OpContext, PlanStatus, Runtime, ScopeFs,
};

/// The `npx` argv the staged installer hands the spawner, and the process cwd to
/// run it in: skills.sh from `skill_lifecycle.rs`'s `skills_sh_update_args`
/// (`npx skills update <name> [--global]`), dotagents as `npx -y
/// @sentry/dotagents [--project] install` - never `add`, see the module doc.
/// Both run with the process cwd set to the project path for a
/// project-scope update (`commands.rs`'s `run_update_skill`:
/// `command.current_dir(project_path)`), the same fix `install`'s own
/// `cli_args_and_cwd` carries for a project-scope install (`skills@1.13.1`
/// has no `--cwd` flag). `skills update` without a scope flag means scope
/// "both", so a project update names `--project` to leave the global copy of
/// the same name alone.
fn update_cli_args_and_cwd(
    method: InstallMethod,
    skills: &[SkillName],
    scope: &RootScope,
) -> (Vec<String>, Option<PathBuf>) {
    let cwd = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.clone()),
    };
    match method {
        InstallMethod::SkillsSh => {
            let mut args = vec![
                crate::skills_cli_agents::SKILLS_CLI_PACKAGE.to_string(),
                "update".to_string(),
            ];
            args.extend(skills.iter().map(|skill| skill.0.clone()));
            args.push(
                match scope {
                    RootScope::Global => "--global",
                    RootScope::Project(_) => "--project",
                }
                .to_string(),
            );
            (args, cwd)
        }
        InstallMethod::Dotagents => {
            let mut args = vec!["-y".to_string(), "@sentry/dotagents".to_string()];
            if matches!(scope, RootScope::Project(_)) {
                args.push("--project".to_string());
            }
            args.push("install".to_string());
            (args, cwd)
        }
        InstallMethod::Copy => (Vec::new(), None),
    }
}

/// The inverse key for the shared folders that hold a skill dotagents moved
/// there from an agent's own folder.
const MOVED_IN: &str = "moved_in";

/// Refuses an undo, also with force, while a skill that the update moved in
/// (see [`MOVED_IN`]) is still where undo would put the old one back.
pub(crate) fn refuse_undo_over_a_moved_in_skill(
    fs: &dyn ScopeFs,
    inverse: &serde_json::Value,
) -> Result<(), CoreError> {
    let folders = inverse[MOVED_IN].as_array().into_iter().flatten();
    for folder in folders.filter_map(|folder| folder.as_str().map(Path::new)) {
        if fs.symlink_metadata(folder).is_ok() {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                format!(
                    "dotagents moved your own skill {name} into this folder, and undo would write an old skill over it. Move or rename the folder, then undo again"
                ),
            )
            .at(folder));
        }
    }
    Ok(())
}

/// The `<command> failed: <detail>` error for a non-zero CLI exit: the last
/// few stderr lines that say something, without the `npm notice`/`npm warn`
/// chatter `npx` prints around every run. The skills CLI gives its reason on
/// stdout instead ([`stdout_reason`]). When npm says it could not connect to
/// its registry, the error is [`ErrorCode::RegistryUnreachable`] instead; only
/// npm's stderr decides that.
pub(crate) fn cli_failure(command: &str, output: &crate::ports::ProcessOutput) -> CoreError {
    let mut lines: Vec<&str> = output
        .stderr
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with("npm notice") && !line.starts_with("npm warn")
        })
        .collect();
    if output.timed_out {
        return CoreError::new(
            ErrorCode::ExecutionFailed,
            format!("{command} failed: timed out"),
        );
    }
    if let Some(npm_lines) = registry_unreachable(&lines) {
        return CoreError::new(
            ErrorCode::RegistryUnreachable,
            crate::install_tools::registry_unreachable(command),
        )
        .with_detail(npm_lines);
    }
    // The host's `Ran:` line is the last one. The skills CLI puts its reason
    // on stdout after a code in brackets and only warnings on stderr, so that
    // reason takes their place. Stdout without a code is read only when stderr
    // says nothing else.
    let silent = lines.iter().all(|line| line.starts_with("Ran: "));
    let reason = stdout_reason(&output.stdout, silent);
    if !reason.is_empty() {
        lines.retain(|line| line.starts_with("Ran: "));
        lines.splice(0..0, reason.iter().map(String::as_str));
    }
    if lines.is_empty() {
        CoreError::new(
            ErrorCode::ExecutionFailed,
            format!("{command} failed: exit status {:?}", output.status),
        )
    } else {
        CoreError::new(ErrorCode::ExecutionFailed, format!("{command} failed"))
            .with_detail(lines[lines.len().saturating_sub(3)..].join(" "))
    }
}

/// The longest stdout line kept, in characters.
const STDOUT_LINE_CHARS: usize = 300;

/// Up to two lines of a failed tool's stdout that say why it failed, cleaned:
/// no terminal control sequences, no frame or bullet characters at the start,
/// and no more than [`STDOUT_LINE_CHARS`] characters each. The skills CLI
/// starts its reason with a code in brackets, such as
/// `[SKILLS_GIT_CLONE_FAILED]`; the reason starts at the first such line.
/// Without one it is the last two lines when `uncoded` allows, else nothing.
fn stdout_reason(stdout: &str, uncoded: bool) -> Vec<String> {
    let lines: Vec<String> = stdout
        .lines()
        .map(|line| {
            // A spinner redraws its line: what stays on screen is the text
            // after the last return to the first column.
            let shown = line.rsplit('\r').next().unwrap_or(line);
            let shown = shown.rsplit("\u{1b}[1G").next().unwrap_or(shown);
            let mut text = String::new();
            let mut chars = shown.chars();
            while let Some(c) = chars.next() {
                if c == '\u{1b}' {
                    // `ESC [ ... <letter>`: a colour or cursor sequence.
                    if chars.next() == Some('[') {
                        for c in chars.by_ref() {
                            if ('@'..='~').contains(&c) {
                                break;
                            }
                        }
                    }
                } else if !c.is_control() {
                    text.push(c);
                }
            }
            let text = text
                .trim_start_matches(|c: char| {
                    c.is_whitespace() || (!c.is_ascii() && !c.is_alphanumeric())
                })
                .trim_end();
            match text.char_indices().nth(STDOUT_LINE_CHARS) {
                Some((end, _)) => format!("{}…", &text[..end]),
                None => text.to_owned(),
            }
        })
        .filter(|line| !line.is_empty())
        .collect();
    let coded = lines
        .iter()
        .position(|line| line.starts_with("[SKILLS_") && line.contains(']'));
    let start = match coded {
        Some(coded) => coded,
        None if uncoded => lines.len().saturating_sub(2),
        None => return Vec::new(),
    };
    lines.into_iter().skip(start).take(2).collect()
}

/// The codes npm gives a request that never reached its registry.
pub(crate) const NPM_NO_CONNECTION: [&str; 5] = [
    "ENOTFOUND",
    "EAI_AGAIN",
    "ECONNREFUSED",
    "ETIMEDOUT",
    "ENETUNREACH",
];

/// npm's own lines when `npx` could not download a tool because it could not
/// connect to its registry: `npm error code <one of NPM_NO_CONNECTION>` and
/// the line with `request to <url> failed, reason: <reason>` (the reason is
/// empty when a host name with two addresses refused both), then the host's
/// `Ran:` line. `None` for any other output, text in another language
/// included. Older npm, 10.2 for one, starts these lines with `npm ERR!`.
fn registry_unreachable(lines: &[&str]) -> Option<String> {
    fn said(line: &str) -> Option<&str> {
        line.strip_prefix("npm error ")
            .or_else(|| line.strip_prefix("npm ERR! "))
    }
    let code = lines.iter().find(|line| {
        said(line)
            .and_then(|said| said.strip_prefix("code "))
            .is_some_and(|code| NPM_NO_CONNECTION.contains(&code))
    })?;
    let request = lines.iter().find(|line| {
        said(line)
            .is_some_and(|said| said.contains("request to ") && said.contains(" failed, reason:"))
    })?;
    let ran = lines.last().filter(|line| line.starts_with("Ran: "));
    let kept: Vec<&str> = [Some(code), Some(request), ran]
        .into_iter()
        .flatten()
        .copied()
        .collect();
    Some(kept.join(" "))
}

/// `Dotagents`/`SkillsSh` preconditions (U5): a missing source or a host
/// build with no process spawner - `update` calls this before `backup_paths`
/// records anything, so either failure leaves no journal row, matching
/// `ops_install`'s own validation order.
fn validate_cli_request(rt: &Runtime, req: &UpdateRequest) -> Result<(), CoreError> {
    if req.method == InstallMethod::Dotagents && req.source.is_none() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "a dotagents update needs a source",
        ));
    }
    if req.method == InstallMethod::Copy {
        return Ok(());
    }
    if rt.ports.spawner.is_none() {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "this host build has no process spawner; dotagents/skills.sh updates are not available",
        ));
    }
    crate::install_tools::require_installer(
        rt,
        req.method,
        crate::install_tools::change_cwd(rt, &req.scope),
    )
}

struct UpdatedCopy {
    content_hash: String,
    fingerprint: Option<crate::identity::Fingerprint>,
}

/// `Copy`: stages `files` beside the destination, then swaps the folder
/// into `<universal_root>/<skill>`, quarantining whatever already sat there
/// - see the module doc for why `QUARANTINE_DIR_NAME`, not the desktop's
///   `skills-trash`.
fn update_copy(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &ExclusiveGuard,
    universal_root: &Path,
    skill: &SkillName,
    files: &[crate::dto::InstallFile],
    before_swap: impl FnOnce(&UpdatedCopy) -> Result<(), CoreError>,
) -> Result<UpdatedCopy, CoreError> {
    let contents: Vec<fsops::StageFile> = files
        .iter()
        .map(|f| fsops::StageFile {
            relative: f.relative_path.clone(),
            bytes: f.contents.clone(),
            mode: f.mode,
        })
        .collect();
    replace_folder(
        rt,
        guard,
        universal_root,
        Path::new(&skill.0),
        &contents,
        Path::new(crate::doctor::QUARANTINE_DIR_NAME),
        |staged, _| {
            let fs = rt.ports.fs.as_ref();
            let updated = UpdatedCopy {
                content_hash: crate::ops::skill_content_hash(fs, ctx, staged)?,
                fingerprint: fingerprint_path(fs, staged)?,
            };
            before_swap(&updated)?;
            Ok(updated)
        },
    )
}

/// Exchange exactly the checked folder. The old directory remains in
/// quarantine and the journal can reverse an interrupted exchange.
pub(crate) fn replace_folder<T>(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    parent: &Path,
    name: &Path,
    contents: &[fsops::StageFile],
    quarantine_dir: &Path,
    before_swap: impl FnOnce(&Path, &PlanId) -> Result<T, CoreError>,
) -> Result<T, CoreError> {
    let fs = rt.ports.fs.clone();
    ops_install::ensure_journal_root(rt, guard, fs.as_ref())?;
    let journal_root = ops_install::journal_root(&rt.scope.home.lexical);
    let journal = FsJournal::new(journal_root, fs.clone());

    let root = Root::open(fs.as_ref(), parent.to_path_buf())
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(parent))?;
    let plan_id = PlanId(rt.ports.ids.next_event_id().0);
    let (plan, stage) = fsops::RecordedStage::begin(
        &root,
        &journal,
        guard,
        plan_id,
        rt.ports.clock.now(),
        format!("update {}", name.display()),
    )
    .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(parent))?;
    let staged = stage
        .files(contents)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(parent))?;
    let result = before_swap(staged.path(), plan.id())?;
    fsops::swap(&root, &plan, name, &staged, quarantine_dir)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(parent))?;
    plan.finish(PlanStatus::Done)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    Ok(result)
}

/// `Copy` only: both registry documents `write_copy_registry` will later
/// mutate, read up front - `update` calls this before `backup_paths` (U4),
/// so an unreadable registry fails before the first write, the same
/// ordering `ops_install::install`'s own registry read already uses,
/// instead of after `update_copy` has already swapped the new tree in.
struct CopyRegistryRead {
    root: PathBuf,
    document: serde_json::Map<String, serde_json::Value>,
    home_document: Option<serde_json::Map<String, serde_json::Value>>,
}

impl CopyRegistryRead {
    /// Until the swap succeeds, the update can only vouch for the old row.
    /// [`write_copy_registry`] records the new one before publishing it.
    fn undo_before_write(&self, rt: &Runtime, deployment_id: &str) -> Option<serde_json::Value> {
        let home_doc = self.home_document.as_ref().unwrap_or(&self.document);
        let previous = home_doc.get("copies")?.get(deployment_id)?;
        let mut entry = ops_install::guarded_registry_undo(
            &rt.scope.home.lexical,
            "copies",
            deployment_id,
            Some(previous),
            None,
        );
        entry.as_object_mut()?.remove("expected");
        Some(entry)
    }
}

fn copy_registry_id(req: &UpdateRequest, destination: &Path) -> String {
    ops_install::copy_deployment_id(
        &req.scope,
        &req.skill,
        destination,
        crate::identity::SkillDestination::Universal,
        "universal",
    )
}

fn read_copy_registry(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    scope: &RootScope,
) -> Result<CopyRegistryRead, CoreError> {
    let root = ops_install::scope_root(rt, scope);
    let home_root = rt.scope.home.lexical.clone();
    let document = ops_install::read_registry_document(fs, &root)?;
    let home_document = if root == home_root {
        None
    } else {
        Some(ops_install::read_registry_document(fs, &home_root)?)
    };
    Ok(CopyRegistryRead {
        root,
        document,
        home_document,
    })
}

fn write_copy_registry(
    session: &mut MutationSession,
    id: &EventId,
    rt: &Runtime,
    req: &UpdateRequest,
    destination: &Path,
    mut read: CopyRegistryRead,
    updated: UpdatedCopy,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let deployment_id = copy_registry_id(req, destination);
    let home_doc = read.home_document.as_mut().unwrap_or(&mut read.document);
    if let Some(serde_json::Value::Object(copies)) = home_doc.get_mut("copies") {
        if let Some(entry) = copies.get_mut(&deployment_id) {
            let previous = entry.clone();
            entry["content_hash"] = serde_json::Value::String(updated.content_hash);
            let undo = ops_install::guarded_registry_undo(
                &rt.scope.home.lexical,
                "copies",
                &deployment_id,
                Some(&previous),
                Some(&*entry),
            );
            // A crash on either side of the registry write can leave the old
            // row or this one alongside the swapped folder.
            session.store.patch_inverse(
                &session.guard,
                id,
                serde_json::json!({
                    "registry_undo": [undo],
                    "post_fingerprint": updated.fingerprint.as_ref().map_or("absent", |f| f.bare_hex()),
                }),
            )?;
        }
    }
    if let Some(home_document) = read.home_document {
        ops_install::write_registry_document(
            &session.guard,
            fs,
            &rt.scope.home.lexical,
            home_document,
        )?;
    } else {
        ops_install::write_registry_document(&session.guard, fs, &read.root, read.document)?;
    }
    Ok(())
}

/// The write step every `update` call shares, once its journal row is
/// already recorded: writes `req.method`'s fresh bytes over the existing
/// destination. Any failure here bubbles up so `update` can mark the row
/// `Failed`, matching `ops_install`'s F9. `copy_registry` is `Some` only for
/// `Copy` - `update` reads it before the first write (U4) and hands it here
/// to be written back once the swap has landed.
fn update_write(
    rt: &Runtime,
    ctx: &OpContext,
    session: &mut MutationSession,
    req: &UpdateRequest,
    from_source: Option<&str>,
    prepared: &mut PreparedUpdate,
) -> Result<(), CoreError> {
    let id = &prepared.id;
    let destination = prepared.destination.as_path();
    let universal_root = prepared.universal_root.as_path();
    let copy_registry = prepared.copy_registry.take();
    let refuse_changed =
        || refuse_changed_folders(rt, req, &replaced_folders(rt, req, destination));
    match req.method {
        InstallMethod::Copy => {
            let updated = update_copy(
                rt,
                ctx,
                &session.guard,
                universal_root,
                &req.skill,
                &req.files,
                |_| refuse_changed(),
            )?;
            let read = copy_registry.ok_or_else(|| {
                CoreError::new(
                    ErrorCode::Io,
                    "a copy update reached its write step with no pre-read registry documents",
                )
            })?;
            write_copy_registry(session, id, rt, req, destination, read, updated)
        }
        InstallMethod::SkillsSh | InstallMethod::Dotagents => {
            refuse_changed()?;
            staged::run(rt, ctx, session, &mut [(req, prepared)], from_source)?.remove(0)
        }
    }
}

/// Refreshes one already-installed skill by `req.method`, under the
/// exclusive lease over `req.scope`'s root - see the module doc for the
/// write shape each method takes.
pub fn update(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
) -> Result<UpdateOutcome, CoreError> {
    update_then_release(rt, ctx, req, None, &mut || {})
}

/// [`update`] for a `SkillsSh` skill, installing it from `from_source`
/// instead of its recorded source: `npx skills add <from_source> --skill
/// <name>` over the existing copy, which moves its lock row to that source.
/// The journal row backs up the folder and the lock row, so `restore_event`
/// puts the old source back. `pack_switch_source` calls this.
pub(crate) fn update_from_source(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
    from_source: &str,
) -> Result<UpdateOutcome, CoreError> {
    update_then_release(rt, ctx, req, Some(from_source), &mut || {})
}

fn update_then_release(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
    from_source: Option<&str>,
    on_written: &mut dyn FnMut(),
) -> Result<UpdateOutcome, CoreError> {
    rt.run(Operation::Update, ctx, || {
        refuse_parked(rt, req)?;
        update_body(rt, ctx, req, from_source, on_written)
    })
}

/// Only skills.sh also updates independent copies.
fn replaced_folders(rt: &Runtime, req: &UpdateRequest, destination: &Path) -> Vec<PathBuf> {
    let mut folders = vec![destination.to_path_buf()];
    if req.method == InstallMethod::SkillsSh {
        let fs = rt.ports.fs.as_ref();
        let entries = crate::skills_cli_agents::cli_update_targets(
            fs,
            &rt.scope,
            &req.scope,
            &crate::ops_remove::cli_sanitize_name(&req.skill.0),
        );
        let shared = fs.canonicalize(destination).ok();
        for entry in entries {
            // Through a linked agent folder this is `destination` itself.
            let is_copy = crate::skills_cli_agents::cli_rewrites_copy(fs, &entry)
                && fs.canonicalize(&entry).ok() != shared;
            if is_copy && !folders.contains(&entry) {
                folders.push(entry);
            }
        }
    }
    folders
}

/// The folders the caller shows before confirming the update.
pub fn update_replaced_folders(rt: &Runtime, req: &UpdateRequest) -> Vec<PathBuf> {
    replaced_folders(rt, req, &installed_folder(rt, req))
}

/// Refuses when a folder this update replaces is not what the caller saw:
/// the user agreed to replace that content, not what is there now. Each of
/// `replaced` must be in `req.expected_folders` with the hash it has now. A
/// folder that was not listed, or cannot be hashed, is refused too; one that
/// is absent now and was not listed has nothing to lose and passes. Without
/// `expected_folders` nothing is compared.
fn refuse_changed_folders(
    rt: &Runtime,
    req: &UpdateRequest,
    replaced: &[PathBuf],
) -> Result<(), CoreError> {
    let Some(expected) = &req.expected_folders else {
        return Ok(());
    };
    let fs = rt.ports.fs.as_ref();
    for folder in replaced {
        let seen = expected.iter().find(|seen| seen.path == *folder);
        let now = crate::tree_hash::tree_hash_ignoring_junk(fs, folder).ok();
        let absent = fs
            .symlink_metadata(folder)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let why = match (seen, now) {
            (Some(seen), Some(now)) if now == seen.tree_hash => continue,
            (None, _) if absent => continue,
            (None, _) => "was not checked before the update was confirmed",
            (Some(_), _) => "changed after the update was confirmed",
        };
        // Shown under the home as `~/...`: short, and still says which copy.
        let shown = folder.strip_prefix(&rt.scope.home.lexical).map_or_else(
            |_| folder.display().to_string(),
            |under_home| format!("~/{}", under_home.display()),
        );
        return Err(CoreError::new(
            ErrorCode::StaleProposal,
            format!("{} was left as it is: {shown} {why}", req.skill.0),
        )
        .at(folder));
    }
    Ok(())
}

/// Records what an update of `req` just left in the folders it replaced.
fn record_batch_writes(
    rt: &Runtime,
    req: &UpdateRequest,
    batch_wrote: &mut BTreeMap<PathBuf, String>,
) {
    if req.expected_folders.is_none() {
        return;
    }
    let folders = update_replaced_folders(rt, req);
    for folder in folders {
        if let Ok(hash) = crate::tree_hash::tree_hash_ignoring_junk(rt.ports.fs.as_ref(), &folder) {
            batch_wrote.insert(folder, hash);
        }
    }
}

/// `req` as a later request of a batch must see it: a folder an earlier
/// update of this batch wrote is expected as that update left it, not as
/// the user saw it before the batch.
fn with_batch_writes<'a>(
    req: &'a UpdateRequest,
    batch_wrote: &BTreeMap<PathBuf, String>,
) -> std::borrow::Cow<'a, UpdateRequest> {
    let Some(expected) = &req.expected_folders else {
        return std::borrow::Cow::Borrowed(req);
    };
    if batch_wrote.is_empty() {
        return std::borrow::Cow::Borrowed(req);
    }
    let mut folders: Vec<_> = expected
        .iter()
        .filter(|seen| !batch_wrote.contains_key(&seen.path))
        .cloned()
        .collect();
    folders.extend(
        batch_wrote
            .iter()
            .map(|(path, tree_hash)| crate::dto::ExpectedFolder {
                path: path.clone(),
                tree_hash: tree_hash.clone(),
            }),
    );
    std::borrow::Cow::Owned(UpdateRequest {
        expected_folders: Some(folders),
        ..req.clone()
    })
}

/// Refuses to update a skill whose Universal copy is parked: the skills CLI
/// would fetch it again and undo the park. Checked before anything runs, so
/// the CLI is never spawned and no journal row is written.
fn refuse_parked(rt: &Runtime, req: &UpdateRequest) -> Result<(), CoreError> {
    if is_parked(rt, &req.skill, &req.scope) {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "{} is parked, so Update leaves it alone; turn it on first",
                req.skill.0
            ),
        ));
    }
    Ok(())
}

/// The folder an update of `req` starts from: the shared copy, or the one
/// that skills.sh installed for a single agent ([`skills_sh_agent_copy`]).
fn installed_folder(rt: &Runtime, req: &UpdateRequest) -> PathBuf {
    (req.method == InstallMethod::SkillsSh)
        .then(|| skills_sh_agent_copy(rt, &req.skill, &req.scope))
        .flatten()
        .unwrap_or_else(|| shared_root(rt, &req.scope).join(&req.skill.0))
}

/// The copy that `npx skills add --agent claude-code` made: for an agent that
/// does not read the shared folder, the CLI writes only that agent's folder
/// and the lock row, and its `remove` and `update` act on that folder. It must
/// be the skill's only copy in the scope. The row of a shared copy, live or
/// parked, belongs to that one, and the row of a split skill speaks for a copy
/// in each agent's folder.
pub(crate) fn skills_sh_agent_copy(
    rt: &Runtime,
    skill: &SkillName,
    scope: &RootScope,
) -> Option<PathBuf> {
    if !has_no_shared_copy(rt, skill, scope)
        || is_parked(rt, skill, scope)
        || is_parked_from_an_agent(rt, skill, scope)
    {
        return None;
    }
    let fs = rt.ports.fs.as_ref();
    let is_folder = |path: &Path| {
        fs.symlink_metadata(path)
            .is_ok_and(|facts| facts.kind == FileKind::Dir)
    };
    let home = &rt.scope.home.lexical;
    let cli_folders: Vec<PathBuf> =
        crate::skills_cli_agents::cli_removal_targets(home, scope, &skill.0)
            .into_iter()
            .map(|path| crate::ops_remove::cli_folder(&rt.scope, scope, path))
            .collect();
    let scanned: Vec<PathBuf> = crate::ops::harness_own_skill_roots(rt, scope)
        .into_iter()
        .map(|root| root.join(&skill.0))
        .collect();
    // The CLI also acts on agents that Skill Studio does not scan. A folder of
    // any of them counts as another copy, but is never the one returned: an
    // edit in it would go unseen.
    let mut copies: Vec<PathBuf> = scanned
        .iter()
        .chain(&cli_folders)
        .filter(|path| is_folder(path))
        .cloned()
        .collect();
    copies.sort_unstable();
    copies.dedup();
    let [copy] = copies.as_slice() else {
        return None;
    };
    let lock = match scope {
        RootScope::Global => crate::lock_file::global_lock_file_path(&rt.scope),
        RootScope::Project(project) => crate::lock_file::project_lock_file_path(&project.0),
    };
    let installed = scanned.contains(copy)
        && cli_folders.contains(copy)
        && copy.parent().is_some_and(is_folder)
        && crate::lock_file::read_lock_rows(fs, &lock)
            .is_ok_and(|rows| rows.get(&skill.0).is_some());
    installed.then(|| copy.clone())
}

/// The shared skills folder at `scope`. dotagents updates only the copy in it.
fn shared_root(rt: &Runtime, scope: &RootScope) -> PathBuf {
    ops_install::scope_root(rt, scope).join(UNIVERSAL_ROOT_RELATIVE)
}

/// True when `skill` has no shared folder at `scope` for an update to
/// rewrite: it was turned off for an agent, split, or deleted. Any other read
/// error is left for the update to report. A name that is not one plain
/// folder name is never probed and returns false.
pub(crate) fn has_no_shared_copy(rt: &Runtime, skill: &SkillName, scope: &RootScope) -> bool {
    let mut parts = Path::new(&skill.0).components();
    if !matches!(parts.next(), Some(std::path::Component::Normal(_))) || parts.next().is_some() {
        return false;
    }
    rt.ports
        .fs
        .symlink_metadata(&shared_root(rt, scope).join(&skill.0))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// True when `skill`'s Universal copy at `scope` is parked, so Update must
/// leave it alone. A name that is not one folder name, such as one read from
/// a lock file, is never parked, so the check never looks outside the parked
/// root.
pub(crate) fn is_parked(rt: &Runtime, skill: &SkillName, scope: &RootScope) -> bool {
    is_parked_from(rt, skill, scope, crate::identity::RootKind::Universal)
}

/// [`is_parked`] for a copy from any agent's own folder.
pub(crate) fn is_parked_from_an_agent(rt: &Runtime, skill: &SkillName, scope: &RootScope) -> bool {
    let agents = rt.ports.catalog.facts.iter();
    agents
        .flat_map(crate::harness::HarnessFacts::own_folders)
        .any(|folder| is_parked_from(rt, skill, scope, crate::identity::RootKind::Harness(folder)))
}

fn is_parked_from(
    rt: &Runtime,
    skill: &SkillName,
    scope: &RootScope,
    kind: crate::identity::RootKind,
) -> bool {
    let mut parts = std::path::Path::new(&skill.0).components();
    if !matches!(parts.next(), Some(std::path::Component::Normal(_))) || parts.next().is_some() {
        return false;
    }
    let fs = rt.ports.fs.as_ref();
    let parked_root = rt
        .scope
        .home
        .lexical
        .join(crate::identity::PARKED_ROOT_RELATIVE);
    let (project_key, legacy_flat) = match scope {
        RootScope::Global if kind == crate::identity::RootKind::Universal => {
            (None, parked_root.join(&skill.0).join("SKILL.md"))
        }
        RootScope::Global => (None, PathBuf::new()),
        RootScope::Project(project) => (
            Some(crate::park_layout::project_key(
                &fs.canonicalize(&project.0)
                    .unwrap_or_else(|_| project.0.clone()),
            )),
            PathBuf::new(),
        ),
    };
    let origin = crate::identity::RootRef {
        scope: scope.clone(),
        kind,
    };
    let slot = crate::park_layout::parked_slot_dir(&parked_root, &origin, project_key.as_deref());
    slot.is_some_and(|slot| fs.symlink_metadata(&slot.join(&skill.0)).is_ok())
        || (!legacy_flat.as_os_str().is_empty() && fs.symlink_metadata(&legacy_flat).is_ok())
}

fn update_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
    from_source: Option<&str>,
    on_written: &mut dyn FnMut(),
) -> Result<UpdateOutcome, CoreError> {
    ctx.checkpoint()?;
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let step_start = clock.monotonic();
    let session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&req.skill));
    ctx.take_timing();
    let mut session = session?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let step_start = clock.monotonic();
    let mut prepared = prepare_update(rt, &mut session, req, from_source)?;
    let written = update_write(rt, ctx, &mut session, req, from_source, &mut prepared);
    if written.is_ok() {
        on_written();
    }
    let outcome = finish_update(rt, &mut session, req, prepared, written)?;
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "write", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "update",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok(outcome)
}

/// What [`prepare_update`] read and recorded for one skill before its
/// first write.
struct PreparedUpdate {
    manifest: crate::events::BackupManifest,
    /// Installer exchanges handed to the journal, in backup order.
    exchanges: Vec<staged::Exchange>,
    id: EventId,
    universal_root: PathBuf,
    destination: PathBuf,
    tree_hash_before: String,
    lock_undo: Option<crate::lock_file::LockRowUndo>,
    backup_targets: Vec<PathBuf>,
    copy_registry: Option<CopyRegistryRead>,
    dotagents: Option<DotagentsPlan>,
    /// The manual or automatic setting of each folder it replaces.
    settings: SettingsBeforeUpdate,
    /// The fingerprint of each of `backup_targets` before the write.
    backed_up: BTreeMap<PathBuf, Option<crate::identity::Fingerprint>>,
    /// What else the tool may write.
    files_before: FilesBefore,
}

/// Checks `req` under the held lease and records its journal row - the
/// backup of the existing destination (and, for `Dotagents`, the files
/// `install` rewrites) and the inverse - before the first write.
fn prepare_update(
    rt: &Runtime,
    session: &mut MutationSession,
    req: &UpdateRequest,
    from_source: Option<&str>,
) -> Result<PreparedUpdate, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let universal_root = shared_root(rt, &req.scope);
    // A new source installs into the shared folder.
    let destination = if from_source.is_some() {
        universal_root.join(&req.skill.0)
    } else {
        installed_folder(rt, req)
    };
    if fs.symlink_metadata(&destination).is_err() {
        return Err(CoreError::new(
            // A confirmed folder that is gone has changed since it was confirmed.
            if req.expected_folders.is_some() {
                ErrorCode::StaleProposal
            } else {
                ErrorCode::InvalidRequest
            },
            if req.method == InstallMethod::Copy {
                "update needs an existing shared copy; to update agent copies after a split, open this skill in Skill Studio and use Update"
            } else {
                "update needs an existing copy; none exists at this destination"
            },
        )
        .at(&destination));
    }
    let tree_hash_before = crate::tree_hash::tree_hash(fs, &destination)?;
    // `pack_switch_source` checks the new source it gives.
    if from_source.is_none() && !req.allow_reported_source {
        let (skill, scope) = (&req.skill.0, &req.scope);
        let listed =
            crate::reported_sources::update_skipped(rt, &session.fresh, req.method, skill, scope);
        if listed.is_some() {
            return Err(crate::reported_sources::update_refused().at(&destination));
        }
    }

    // U5: both checks run before `backup_paths`, so a missing source or a
    // spawner-less host build leaves no journal row.
    validate_cli_request(rt, req)?;
    // U4: `Copy`'s registry documents are read here too, before the first
    // write, so an unreadable registry fails the same way - see
    // `read_copy_registry`'s own doc.
    let copy_registry = match req.method {
        InstallMethod::Copy => Some(read_copy_registry(rt, fs, &req.scope)?),
        InstallMethod::Dotagents | InstallMethod::SkillsSh => None,
    };
    let dotagents = (req.method == InstallMethod::Dotagents)
        .then(|| DotagentsPlan::read(rt, req))
        .transpose()?;
    let id = rt.ports.ids.next_event_id();
    let lock_undo = if req.method == InstallMethod::SkillsSh {
        Some(crate::lock_file::LockRowUndo::before_write(
            fs,
            &rt.scope,
            &req.scope,
            &req.skill.0,
        )?)
    } else {
        None
    };
    let backup_targets = replaced_folders(rt, req, &destination);
    refuse_changed_folders(rt, req, &backup_targets)?;
    let lock_row = lock_undo.as_ref().and_then(|lock| lock.previous.as_ref());
    let settings = SettingsBeforeUpdate::read(rt, req, lock_row, &backup_targets);
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &backup_targets)?;
    // `pre` is the backup's own fingerprint of the tree `update` is about to
    // overwrite - never `None` here, since `update` already refused above
    // when the destination did not exist. `None` would tell `restore_event`
    // the path was absent before this event, which would make undo *remove*
    // the restored tree instead of writing it back.
    let pre_fingerprint = manifest
        .entries
        .first()
        .and_then(|e| e.fingerprint.as_ref());
    let mut inverse = crate::events::restore_backup_inverse(&destination, pre_fingerprint, None);
    if let Some(lock) = &lock_undo {
        inverse["lock_row_undo"] = serde_json::json!(lock);
    }
    if let Some(entry) = copy_registry
        .as_ref()
        .and_then(|read| read.undo_before_write(rt, &copy_registry_id(req, &destination)))
    {
        inverse["registry_undo"] = serde_json::json!([entry]);
    }
    let draft = EventDraft {
        kind: EventKind::Update,
        skill: req.skill.clone(),
        harness: None,
        scope: Some(crate::ops::scope_label(&req.scope).to_string()),
        project_path: match &req.scope {
            RootScope::Global => None,
            RootScope::Project(p) => Some(p.0.clone()),
        },
        payload: serde_json::json!({
            "method": ops_install::method_wire_name(req.method),
            "destination": destination,
            "source": from_source.or(req.source.as_deref()),
            "tree_hash_before": tree_hash_before,
        }),
        inverse: Some(inverse),
        backup_dir: Some(manifest.backup_dir.clone()),
    };
    session.store.record(&session.guard, &id, &draft)?;
    let watched = files_the_tool_may_write(rt, req, &backup_targets);
    let files_before = FilesBefore::read(fs, watched);

    Ok(PreparedUpdate {
        id,
        files_before,
        universal_root,
        destination,
        tree_hash_before,
        lock_undo,
        backup_targets,
        copy_registry,
        dotagents,
        settings,
        backed_up: manifest
            .entries
            .iter()
            .map(|entry| (entry.original.clone(), entry.fingerprint.clone()))
            .collect(),
        manifest,
        exchanges: Vec::new(),
    })
}

/// What tells whether a failed update of `req` left everything as it was.
/// `backup_targets` are the files it backed up.
fn files_the_tool_may_write(
    rt: &Runtime,
    req: &UpdateRequest,
    backup_targets: &[PathBuf],
) -> Vec<(PathBuf, Look)> {
    let agent_folders = crate::ops::harness_own_skill_roots(rt, &req.scope).into_iter();
    let look = if req.method == InstallMethod::Copy {
        Look::AnyWrite
    } else {
        Look::Tree
    };
    let mut watched: Vec<_> = backup_targets
        .iter()
        .map(|path| (path.clone(), look))
        .collect();
    match req.method {
        InstallMethod::Copy | InstallMethod::Dotagents => {}
        InstallMethod::SkillsSh => {
            let name = crate::ops_remove::cli_sanitize_name(&req.skill.0);
            let fs = rt.ports.fs.as_ref();
            let written =
                crate::skills_cli_agents::cli_update_targets(fs, &rt.scope, &req.scope, &name);
            let known = agent_folders.map(|folder| folder.join(&req.skill.0));
            watched.extend(written.into_iter().chain(known).map(|p| (p, Look::Names)));
        }
    }
    watched
}

/// Records what only a finished update knows (lock row, fingerprints, tree
/// hash) and marks `prepared`'s row `Done`. When `written` failed the row is
/// `Failed`; if the tool had replaced files by then, undo gets the same facts
/// and the error names the row.
fn finish_update(
    rt: &Runtime,
    session: &mut MutationSession,
    req: &UpdateRequest,
    prepared: PreparedUpdate,
    written: Result<(), CoreError>,
) -> Result<UpdateOutcome, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let PreparedUpdate {
        exchanges,
        dotagents,
        id,
        destination,
        tree_hash_before,
        lock_undo,
        backup_targets,
        backed_up,
        files_before,
        ..
    } = prepared;
    let published = exchanges.len();
    let ledger_changed = dotagents.is_some_and(|plan| plan.published);
    let failed = match written {
        Ok(()) => None,
        Err(e) => {
            // A failed download or refusal cannot have written a live file.
            // Any edits since the backup are the user's, never ours to undo.
            let staged_only =
                req.method != InstallMethod::Copy && published == 0 && !ledger_changed;
            let replaced = ledger_changed
                || published > 0
                || !staged_only
                    && e.code != ErrorCode::StaleProposal
                    && backed_up.iter().any(|(path, before)| {
                        fingerprint_path(fs, path).is_ok_and(|now| now != *before)
                    });
            if !replaced {
                let same_contents = backed_up.iter().all(|(path, before)| {
                    fingerprint_path(fs, path).is_ok_and(|now| now == *before)
                });
                let same_lock_row = lock_undo.as_ref().is_none_or(|lock| {
                    crate::lock_file::read_lock_entry_value(fs, &lock.path, &lock.skill)
                        .is_ok_and(|row| row == lock.previous)
                });
                if staged_only || same_contents && same_lock_row && files_before.are_unchanged(fs) {
                    let _ = session.store.patch_payload(
                        &session.guard,
                        &id,
                        serde_json::json!({ crate::events::ROLLED_BACK_PAYLOAD_KEY: true }),
                    );
                }
                let _ = session
                    .store
                    .finish(&session.guard, &id, EventStatus::Failed, None);
                return Err(e);
            }
            Some(e)
        }
    };
    if let agent_copies @ [_, ..] = &backup_targets[1..] {
        // If a later copy changed between exchanges, Undo must never
        // replace it with its older backup.
        if published > 0 && published < backup_targets.len() {
            session.store.patch_inverse(
                &session.guard,
                &id,
                serde_json::json!({"restore_paths":&backup_targets[..published]}),
            )?;
        }
        let after: Vec<_> = agent_copies
            .iter()
            .map(|path| (path.clone(), fingerprint_path(fs, path)))
            .collect();
        let _ = session.store.patch_inverse(
            &session.guard,
            &id,
            crate::events::with_secondary_post(serde_json::json!({}), &after),
        );
    }
    let tree_hash_after = crate::tree_hash::tree_hash(fs, &destination);
    let post_fingerprint = fingerprint_path(fs, &destination);
    // Record the row we published. Reading it afresh here would attribute
    // a concurrent edit to the update and let Undo erase it.
    let lock_result = lock_undo
        .as_ref()
        .map(|lock| {
            session.store.patch_inverse(
                &session.guard,
                &id,
                serde_json::json!({"lock_row_undo":lock}),
            )
        })
        .transpose();
    let post_fingerprint = match post_fingerprint {
        Ok(post) => post,
        Err(error) => {
            session.store.patch_inverse(
                &session.guard,
                &id,
                serde_json::json!({
                    "post_fingerprint": crate::events::UNREADABLE_FINGERPRINT,
                }),
            )?;
            session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, None)?;
            return Err(update_verification_error(&error, &destination, id));
        }
    };
    if let Err(error) = lock_result {
        session
            .store
            .finish(&session.guard, &id, EventStatus::Failed, post_fingerprint)?;
        return Err(update_verification_error(&error, &destination, id));
    }
    if let Some(error) = failed {
        session
            .store
            .finish(&session.guard, &id, EventStatus::Failed, post_fingerprint)?;
        return Err(error.with_completed_events(vec![id]));
    }
    let tree_hash_after = match tree_hash_after {
        Ok(hash) => hash,
        Err(error) => {
            session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, post_fingerprint)?;
            return Err(update_verification_error(&error, &destination, id));
        }
    };
    if !ledger_changed && tree_hash_after == tree_hash_before {
        let same_files = (backed_up.iter())
            .all(|(path, before)| fingerprint_path(fs, path).is_ok_and(|now| now == *before));
        let same_source = lock_undo.as_ref().is_none_or(|lock| {
            crate::lock_file::read_lock_entry_value(fs, &lock.path, &lock.skill)
                .is_ok_and(|row| lock_source(row) == lock_source(lock.previous.clone()))
        });
        // A copy rewrites its files, so there only the contents can tell.
        let same_links = req.method == InstallMethod::Copy || files_before.are_unchanged(fs);
        let others_changed = (session.store.get(&id)?.and_then(|row| row.inverse))
            .is_some_and(|inverse| inverse.get(crate::events::ALSO_CHANGED).is_some());
        if same_files && same_source && same_links && !others_changed {
            let _ = session.store.patch_payload(
                &session.guard,
                &id,
                serde_json::json!({ crate::events::UNCHANGED_PAYLOAD_KEY: true }),
            );
        }
    }
    session
        .store
        .finish(&session.guard, &id, EventStatus::Done, post_fingerprint)?;
    for (exchange, folder) in exchanges.iter().zip(&backup_targets) {
        if let Some(Some(saved)) = backed_up.get(folder) {
            exchange.clean_up(rt, folder, saved, &files_before);
        }
    }
    Ok(UpdateOutcome {
        event_id: id,
        skill: req.skill.clone(),
        deployment_path: destination,
        tree_hash_before,
        tree_hash_after,
        ledger_changed,
    })
}

/// A lock row without what every install writes anew: its dates and the hash.
fn lock_source(row: Option<serde_json::Value>) -> Option<serde_json::Value> {
    let mut row = row?;
    if let Some(fields) = row.as_object_mut() {
        fields.retain(|key, _| {
            !matches!(
                key.as_str(),
                "installedAt" | "updatedAt" | "skillFolderHash" | "computedHash"
            )
        });
    }
    Some(row)
}

fn update_verification_error(error: &CoreError, destination: &Path, event: EventId) -> CoreError {
    CoreError::new(ErrorCode::Incomplete,
        format!("Skill updated, but verification failed: {error}. The failed event keeps its Undo backup.")
    ).at(destination).with_completed_events(vec![event])
}

/// What [`update_split_copies`] needs: the skill and scope its copies were
/// split in, and the one fetched version to write to every live copy.
#[derive(Debug, Clone)]
pub struct SplitCopiesUpdate {
    /// The split skill's folder name.
    pub skill: SkillName,
    /// The scope the skill was split in.
    pub scope: RootScope,
    /// The fetched files, written whole to each copy.
    pub files: Vec<crate::dto::InstallFile>,
    /// The fetched folder's git tree SHA. Written to the skill's
    /// `.skill-lock.json` row when every live copy updated, so the update
    /// check stops offering this version.
    pub lock_folder_hash: Option<String>,
}

/// Result of [`update_split_copies`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SplitCopiesOutcome {
    /// Copies now at the new version.
    pub updated: Vec<PathBuf>,
    /// Live copies left as they were, each with a plain reason.
    pub refused: Vec<(PathBuf, String)>,
    /// First error from reading or writing a copy, if a refusal was technical.
    pub copy_error_code: Option<ErrorCode>,
}

impl crate::ops::Outcome for SplitCopiesOutcome {
    fn changed(&self) -> bool {
        !self.updated.is_empty()
    }
}

/// Writes one fetched version of a split skill to every live split copy,
/// without recreating the shared Universal folder.
///
/// A copy is live when its home-registry `copies` row (written by `split`)
/// names this skill and scope, is not marked disabled, and its folder still
/// sits at the recorded path - a parked copy has moved away, so it is left
/// alone. A copy whose bytes differ from its recorded `content_hash` has
/// local edits: it is refused with a reason and the others still update.
///
/// Each copy is staged beside itself and swapped in, so one copy is never
/// half-written. A copy that fails to write goes into `refused` with the
/// error, and the loop goes on; hashes of the copies that did update are
/// always recorded. Only a registry or lock write failure is an `Err`.
pub fn update_split_copies(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SplitCopiesUpdate,
) -> Result<SplitCopiesOutcome, CoreError> {
    rt.run(Operation::Update, ctx, || {
        update_split_copies_body(rt, ctx, req)
    })
}

fn update_split_copies_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SplitCopiesUpdate,
) -> Result<SplitCopiesOutcome, CoreError> {
    ctx.checkpoint()?;
    let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&req.skill))?;
    let fs = rt.ports.fs.as_ref();
    let home = &rt.scope.home.lexical;
    let mut document = ops_install::read_registry_document(fs, home)?;
    let scope_label = crate::ops::scope_label(&req.scope);
    let project_path = match &req.scope {
        RootScope::Global => None,
        RootScope::Project(p) => Some(p.0.to_string_lossy().into_owned()),
    };
    // Only copies split from the lock row's own source take this update; a
    // same-name copy installed from another repo must never be overwritten.
    let lock_source = match &req.scope {
        RootScope::Global => Some(
            crate::lock_file::read_lock_file(
                fs,
                &crate::lock_file::global_lock_file_path(&rt.scope),
            )
            .ok()
            .and_then(|lock| lock.skills.get(&req.skill.0).map(|e| e.source.clone())),
        ),
        RootScope::Project(_) => None,
    };
    let rows: Vec<(String, PathBuf, String, Option<String>)> = document
        .get("copies")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, row)| {
            let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str);
            text("name") == Some(req.skill.0.as_str())
                && text("scope") == Some(scope_label)
                && matches!(text("destination"), Some("per_harness" | "per-harness"))
                && text("project_path") == project_path.as_deref()
                && row.get("disabled").and_then(serde_json::Value::as_bool) != Some(true)
        })
        .filter_map(|(id, row)| {
            let path = PathBuf::from(row.get("path")?.as_str()?);
            let hash = row.get("content_hash")?.as_str()?.to_string();
            let source = row
                .get("split_source")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            Some((id.clone(), path, hash, source))
        })
        .filter(|(_, path, _, _)| {
            fs.symlink_metadata(path)
                .is_ok_and(|facts| facts.kind == FileKind::Dir)
        })
        .collect();

    let own_roots = crate::ops::harness_own_skill_roots(rt, &req.scope);
    let mut outcome = SplitCopiesOutcome::default();
    let mut candidates = Vec::new();
    for (id, path, recorded_hash, split_source) in rows {
        if let Some(lock_source) = &lock_source {
            if split_source.is_none() || split_source != *lock_source {
                outcome.refused.push((
                    path,
                    "this copy was not split from this skill's source, so the update left it as it is"
                        .to_string(),
                ));
                continue;
            }
        }
        // The swap happens in `path`'s parent, so a row whose path is not a
        // `<harness skills root>/<skill>` folder must not be swapped at all.
        let in_own_root = path.file_name().is_some_and(|n| n == req.skill.0.as_str())
            && path
                .parent()
                .is_some_and(|parent| own_roots.iter().any(|root| root == parent));
        if !in_own_root {
            outcome.refused.push((
                path,
                "this copy is not in one of the agent's own skill folders, so the update left it as it is"
                    .to_string(),
            ));
            continue;
        }
        match crate::ops::skill_content_hash(fs, ctx, &path) {
            Ok(hash) if hash == recorded_hash => candidates.push((id, path, recorded_hash)),
            Ok(_) => outcome.refused.push((
                path,
                "this copy has changes of its own, so the update left it as it is".to_string(),
            )),
            Err(error) => {
                outcome.copy_error_code.get_or_insert(error.code);
                outcome
                    .refused
                    .push((path, format!("could not write: {}", error.message)));
            }
        }
    }
    let Some((_, primary, _)) = candidates.first() else {
        session.finish(rt, ctx);
        return Ok(outcome);
    };
    let id = rt.ports.ids.next_event_id();
    let backup_targets: Vec<PathBuf> = candidates.iter().map(|(_, path, _)| path.clone()).collect();
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &backup_targets)?;
    let mut inverse = crate::events::restore_backup_inverse(
        primary,
        manifest
            .entries
            .first()
            .and_then(|entry| entry.fingerprint.as_ref()),
        None,
    );
    let rows_before: BTreeMap<_, _> = candidates
        .iter()
        .filter_map(|(copy_id, _, _)| {
            document
                .get("copies")?
                .get(copy_id)
                .map(|row| (copy_id.clone(), row.clone()))
        })
        .collect();
    inverse["registry_undo"] = serde_json::json!([]);
    inverse["restore_paths"] = serde_json::json!([]);
    session.store.record(
        &session.guard,
        &id,
        &EventDraft {
            kind: EventKind::Update,
            skill: req.skill.clone(),
            harness: None,
            scope: Some(scope_label.to_string()),
            project_path: match &req.scope {
                RootScope::Global => None,
                RootScope::Project(project) => Some(project.0.clone()),
            },
            payload: serde_json::json!({ "split_copies": true, "destinations": backup_targets }),
            inverse: Some(inverse.clone()),
            backup_dir: Some(manifest.backup_dir),
        },
    )?;
    let mut expected_posts = BTreeMap::new();

    let mut recovery_paths = Vec::new();
    let mut recovery_rows = Vec::new();
    for (copy_id, path, recorded_hash) in &candidates {
        match update_one_split_copy(
            rt,
            ctx,
            &session.guard,
            req,
            path,
            recorded_hash,
            |updated| {
                recovery_paths.push(path.clone());
                let mut row = rows_before[copy_id].clone();
                row["content_hash"] = serde_json::json!(updated.content_hash);
                recovery_rows.push(ops_install::guarded_registry_undo(
                    home,
                    "copies",
                    copy_id,
                    rows_before.get(copy_id),
                    Some(&row),
                ));
                expected_posts.insert(path.clone(), updated.fingerprint.clone());
                let primary = &recovery_paths[0];
                let pre = manifest
                    .entries
                    .iter()
                    .find(|entry| &entry.original == primary)
                    .and_then(|entry| entry.fingerprint.as_ref());
                inverse = crate::events::restore_backup_inverse(
                    primary,
                    pre,
                    expected_posts[primary].as_ref(),
                );
                inverse["restore_paths"] = serde_json::json!(recovery_paths);
                inverse["registry_undo"] = serde_json::json!(recovery_rows);
                let secondary = recovery_paths
                    .iter()
                    .skip(1)
                    .map(|p| (p.clone(), Ok(expected_posts[p].clone())))
                    .collect::<Vec<_>>();
                session.store.patch_inverse(
                    &session.guard,
                    &id,
                    crate::events::with_secondary_post(inverse.clone(), &secondary),
                )
            },
        ) {
            Ok(Ok(updated)) => {
                if let Some(row) = document
                    .get_mut("copies")
                    .and_then(|copies| copies.get_mut(copy_id))
                {
                    row["content_hash"] = serde_json::Value::String(updated.content_hash);
                }
                outcome.updated.push(path.clone());
            }
            Ok(Err(reason)) => outcome.refused.push((path.clone(), reason)),
            Err(error) => {
                outcome.copy_error_code.get_or_insert(error.code);
                outcome
                    .refused
                    .push((path.clone(), format!("could not write: {}", error.message)));
            }
        }
    }
    // Hashes of the copies that did swap are always recorded, even when a
    // later copy failed, or the next update would refuse them as edited.
    let mut result = Ok(());
    if !outcome.updated.is_empty() {
        result = ops_install::write_registry_document(&session.guard, fs, home, document);
    }
    // The lock row marks the skill current only when no copy was left behind,
    // so a partial update keeps offering Update.
    if result.is_ok() && outcome.refused.is_empty() && !outcome.updated.is_empty() {
        if let (Some(hash), RootScope::Global) = (&req.lock_folder_hash, &req.scope) {
            let path = crate::lock_file::global_lock_file_path(&rt.scope);
            if let Some(previous) =
                crate::lock_file::read_lock_entry_value(fs, &path, &req.skill.0)?
            {
                let mut expected = previous.clone();
                expected["skillFolderHash"] = serde_json::json!(hash);
                let lock_undo = crate::lock_file::LockRowUndo {
                    path: path.clone(),
                    skill: req.skill.0.clone(),
                    version: 3,
                    previous: Some(previous),
                    expected: Some(expected),
                };
                session.store.patch_inverse(
                    &session.guard,
                    &id,
                    serde_json::json!({ "lock_row_undo": lock_undo }),
                )?;
            }
            result = crate::lock_file::set_skill_folder_hash_with_undo(
                &session.guard,
                fs,
                &rt.scope,
                &path,
                &req.skill.0,
                hash,
            )
            .map(|_| ());
        }
    }
    session.store.finish(
        &session.guard,
        &id,
        if result.is_ok() {
            EventStatus::Done
        } else {
            EventStatus::Failed
        },
        recovery_paths
            .first()
            .and_then(|p| expected_posts[p].clone()),
    )?;
    session.finish(rt, ctx);
    result.map(|()| outcome)
}

/// Swaps the new files into one copy. The inner `Err` is a refusal with a
/// plain reason; the outer `Err` is a failed write.
fn update_one_split_copy(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &ExclusiveGuard,
    req: &SplitCopiesUpdate,
    path: &Path,
    recorded_hash: &str,
    before_swap: impl FnOnce(&UpdatedCopy) -> Result<(), CoreError>,
) -> Result<Result<UpdatedCopy, String>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    if crate::ops::skill_content_hash(fs, ctx, path)? != recorded_hash {
        return Ok(Err(
            "this copy has changes of its own, so the update left it as it is".to_string(),
        ));
    }
    let Some(root) = path.parent() else {
        return Ok(Err("this copy has no parent folder".to_string()));
    };
    Ok(Ok(update_copy(
        rt,
        ctx,
        guard,
        root,
        &req.skill,
        &req.files,
        before_swap,
    )?))
}

/// Refuses more than [`crate::ops::MAX_BATCH_ITEMS`] requests before any runs.
/// Otherwise runs [`update`] once per entry in `requests`, each its own journal row
/// (`update`'s own lease/journal shape, taken and released per call - no
/// batch-wide lease), calling `on_outcome` as each one finishes so a caller
/// (the desktop's "update all") can update its list in place without
/// waiting for the whole batch - no UI-thread work is this crate's concern;
/// which thread a caller runs this loop on is tested where that caller
/// lives, per this unit's split.
pub fn update_all(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    on_outcome: impl FnMut(&SkillName, &Result<UpdateOutcome, CoreError>),
) -> Result<UpdateAllOutcome, CoreError> {
    crate::ops::check_batch_size(requests.len())?;
    update_all_unbounded(rt, ctx, requests, on_outcome)
}

/// [`update_all`] without the [`crate::ops::MAX_BATCH_ITEMS`] limit, for a
/// batch whose size was checked by the caller, or whose caller permits an
/// unlimited batch (the desktop's "Update all").
pub fn update_all_unbounded(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    mut on_outcome: impl FnMut(&SkillName, &Result<UpdateOutcome, CoreError>),
) -> Result<UpdateAllOutcome, CoreError> {
    update_all_with_request_index(rt, ctx, requests, |index, result| {
        on_outcome(&requests[index].skill, result);
    })
}

/// Reports each typed result with its position in the update request slice.
/// Requests that never ran do not call `on_outcome`.
pub(crate) fn update_all_with_request_index(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    mut on_outcome: impl FnMut(usize, &Result<UpdateOutcome, CoreError>),
) -> Result<UpdateAllOutcome, CoreError> {
    // Each `update` call files its own `Operation::Update` record as a nested
    // op under this one, so a failed item never fails the batch.
    rt.run(Operation::UpdateAll, ctx, || {
        Ok(update_all_body(rt, ctx, requests, &mut on_outcome))
    })
}

/// Group consecutive requests to the same installer without reordering writes.
fn installer_run(requests: &[UpdateRequest], start: usize) -> usize {
    let first = &requests[start];
    let batchable = |req: &UpdateRequest| {
        req.method == first.method
            && (req.method == InstallMethod::Dotagents
                || req.method == InstallMethod::SkillsSh && req.ref_pin.is_none())
    };
    if !batchable(first) {
        return 0;
    }
    let mut names = std::collections::HashSet::from([&first.skill]);
    let mut len = 1;
    while let Some(next) = requests.get(start + len) {
        if !batchable(next) || next.scope != first.scope || !names.insert(&next.skill) {
            break;
        }
        len += 1;
    }
    len
}

/// [`update_installer_group`] for one run from [`installer_run`], one result
/// per request. A failure before any row, such as a busy lease, is each
/// request's result.
fn update_installer_run(
    rt: &Runtime,
    ctx: &OpContext,
    run: &[UpdateRequest],
    on_tool_returned: &mut dyn FnMut(&UpdateRequest),
) -> Vec<Result<UpdateOutcome, CoreError>> {
    let batch: Vec<&UpdateRequest> = run.iter().collect();
    // Each skill files its own `Operation::Update` record in a single
    // update; the run files one for the call it shares.
    match rt.run(Operation::Update, ctx, || {
        update_installer_group(rt, ctx, &batch, on_tool_returned)
    }) {
        Ok(outcomes) => outcomes,
        Err(e) => run.iter().map(|_| Err(e.for_each_item())).collect(),
    }
}

/// One scope's updates under one lease: each skill is checked
/// and recorded (backup and lock row) first, then one CLI call updates them
/// all, then each skill is checked and finished on its own, so each keeps
/// its own undo. A failed call fails every row, as a failed single update
/// does.
fn update_installer_group(
    rt: &Runtime,
    ctx: &OpContext,
    batch: &[&UpdateRequest],
    on_tool_returned: &mut dyn FnMut(&UpdateRequest),
) -> Result<Vec<Result<UpdateOutcome, CoreError>>, CoreError> {
    ctx.checkpoint()?;
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let step_start = clock.monotonic();
    let names: Vec<SkillName> = batch.iter().map(|req| req.skill.clone()).collect();
    let session = MutationSession::begin_for(rt, ctx, &names);
    ctx.take_timing();
    let mut session = session?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let step_start = clock.monotonic();
    let mut results: Vec<Option<Result<UpdateOutcome, CoreError>>> =
        batch.iter().map(|_| None).collect();
    let mut prepared: Vec<(usize, PreparedUpdate)> = Vec::new();
    for (index, req) in batch.iter().enumerate() {
        let ready =
            refuse_parked(rt, req).and_then(|()| prepare_update(rt, &mut session, req, None));
        match ready {
            Ok(ready) => prepared.push((index, ready)),
            Err(e) => results[index] = Some(Err(e)),
        }
    }
    // Again right before the one CLI call: preparing the later skills took
    // time, and a skill's backup does not hold an edit saved since.
    let mut ready = Vec::with_capacity(prepared.len());
    for (index, prepared_skill) in prepared {
        let listed_now = replaced_folders(rt, batch[index], &prepared_skill.destination);
        match refuse_changed_folders(rt, batch[index], &listed_now) {
            Ok(()) => ready.push((index, prepared_skill)),
            Err(changed) => {
                results[index] = Some(finish_update(
                    rt,
                    &mut session,
                    batch[index],
                    prepared_skill,
                    Err(changed),
                ));
            }
        }
    }
    if !ready.is_empty() {
        let mut items: Vec<_> = ready
            .iter_mut()
            .map(|(index, p)| (batch[*index], p))
            .collect();
        let writes = staged::run(rt, ctx, &mut session, &mut items, None)
            .unwrap_or_else(|e| items.iter().map(|_| Err(e.for_each_item())).collect());
        for ((index, prepared), result) in ready.into_iter().zip(writes) {
            let req = batch[index];
            if result.is_ok() {
                on_tool_returned(req);
            }
            results[index] = Some(finish_update(rt, &mut session, req, prepared, result));
        }
    }
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "write", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "update",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok(results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                Err(CoreError::new(
                    ErrorCode::Incomplete,
                    "the batched update left a skill without a result",
                ))
            })
        })
        .collect())
}

fn update_all_body(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    on_outcome: &mut impl FnMut(usize, &Result<UpdateOutcome, CoreError>),
) -> UpdateAllOutcome {
    let clock = rt.ports.clock.as_ref();
    let start = clock.monotonic();
    let mut items = Vec::with_capacity(requests.len());
    let mut errors = BTreeMap::new();
    let mut not_run = Vec::new();
    let mut batched: Vec<Option<Result<UpdateOutcome, CoreError>>> =
        requests.iter().map(|_| None).collect();
    // Two tools may own the same folder in one batch.
    let mut batch_wrote: BTreeMap<PathBuf, String> = BTreeMap::new();
    for (index, original) in requests.iter().enumerate() {
        let req = &*with_batch_writes(original, &batch_wrote);
        let run = if batched[index].is_none() && !ctx.cancel.is_cancelled() {
            installer_run(requests, index)
        } else {
            0
        };
        if run > 1 {
            let members: Vec<UpdateRequest> = requests[index..index + run]
                .iter()
                .map(|member| with_batch_writes(member, &batch_wrote).into_owned())
                .collect();
            let outcomes = update_installer_run(rt, ctx, &members, &mut |written| {
                record_batch_writes(rt, written, &mut batch_wrote);
            });
            for (slot, outcome) in batched[index..index + run].iter_mut().zip(outcomes) {
                *slot = Some(outcome);
            }
        }
        let result = if let Some(done) = batched[index].take() {
            done
        } else {
            if ctx.cancel.is_cancelled() {
                not_run.push(req.skill.clone());
                continue;
            }
            update_then_release(rt, ctx, req, None, &mut || {
                if req.method != InstallMethod::Copy {
                    record_batch_writes(rt, req, &mut batch_wrote);
                }
            })
        };
        on_outcome(index, &result);
        match result {
            Ok(outcome) => items.push(UpdateAllItem {
                skill: req.skill.clone(),
                error: None,
                target_path: None,
                outcome: Some(outcome),
            }),
            Err(e) => {
                errors.insert(req.skill.0.clone(), e.text());
                items.push(UpdateAllItem {
                    skill: req.skill.clone(),
                    target_path: Some(rt.scope.display_path(&installed_folder(rt, req))),
                    error: Some(e.sanitized(&rt.scope)),
                    outcome: None,
                });
            }
        }
    }
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "update_all",
        start,
        Vec::new(),
    ));
    UpdateAllOutcome {
        items,
        errors,
        not_run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ProjectRef;

    /// `update_cli_args_and_cwd_builds_skills_update_or_dotagents_install_and_never_dotagents_add`:
    /// table test over {global, project} x {`SkillsSh`, `Dotagents`}. Fails
    /// if dotagents ever goes back to `add`, which breaks on repos whose
    /// marketplace lists `"source": "./"`, or if the project scope loses its
    /// `--project` flag or its cwd.
    #[test]
    fn update_cli_args_and_cwd_builds_skills_update_or_dotagents_install_and_never_dotagents_add() {
        let skill = SkillName("alpha".to_string());
        let project = RootScope::Project(ProjectRef(PathBuf::from("/proj")));

        type Case<'a> = (
            &'a str,
            InstallMethod,
            &'a RootScope,
            Vec<&'a str>,
            Option<PathBuf>,
        );
        let cases: Vec<Case> = vec![
            (
                "skills.sh global",
                InstallMethod::SkillsSh,
                &RootScope::Global,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "update",
                    "alpha",
                    "--global",
                ],
                None,
            ),
            (
                "skills.sh project",
                InstallMethod::SkillsSh,
                &project,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "update",
                    "alpha",
                    "--project",
                ],
                Some(PathBuf::from("/proj")),
            ),
            (
                "dotagents global",
                InstallMethod::Dotagents,
                &RootScope::Global,
                vec!["-y", "@sentry/dotagents", "install"],
                None,
            ),
            (
                "dotagents project",
                InstallMethod::Dotagents,
                &project,
                vec!["-y", "@sentry/dotagents", "--project", "install"],
                Some(PathBuf::from("/proj")),
            ),
        ];

        for (label, method, scope, expected_args, expected_cwd) in cases {
            let (args, cwd) = update_cli_args_and_cwd(method, std::slice::from_ref(&skill), scope);
            let expected_args: Vec<String> = expected_args.into_iter().map(String::from).collect();
            assert_eq!(args, expected_args, "{label}: argv");
            assert_eq!(cwd, expected_cwd, "{label}: cwd");
        }
    }
}
