//! Run the installer once against the backed-up installation. Until it
//! returns, its writes (including installs into extra agents) are disposable.

use std::path::{Path, PathBuf};

use super::{
    cli_failure, refuse_changed_folders, replace_folder, replaced_folders, update_cli_args_and_cwd,
    PreparedUpdate,
};
use crate::dto::{InstallLinkMode, UpdateRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::fingerprint_path;
use crate::fsops::{self, Root, StageFile};
use crate::identity::{PlanId, RootScope};
use crate::journal::FsJournal;
use crate::lock_file::{read_lock_entry_value, LockRowUndo};
use crate::ops_install;
use crate::ports::{MutationSession, OpContext, PlanStatus, Runtime};
use crate::scope::{NormalizedScope, RuntimeScope};
use crate::skills_cli_agents::{cli_environment, owner_tool_process};

// The normal quarantine is pruned by age and count. Here a displaced
// folder might hold a later save. Only a verified duplicate can go.
const DISPLACED: &str = ".skill-studio-update-backups";

type Item<'a> = (&'a UpdateRequest, &'a mut PreparedUpdate);

fn io(error: impl std::fmt::Display) -> CoreError {
    CoreError::new(ErrorCode::Io, error.to_string())
}

fn relative(rt: &Runtime, scope: &RootScope, path: &Path) -> Result<PathBuf, CoreError> {
    if *scope == RootScope::Global {
        for name in rt
            .scope
            .agent_home_roots
            .keys()
            .map(String::as_str)
            .chain([".codex", ".config/opencode"])
        {
            if let Ok(rest) = path.strip_prefix(rt.scope.global_root_path(Path::new(name))) {
                return Ok(Path::new(name).join(rest));
            }
        }
    }
    path.strip_prefix(ops_install::scope_root(rt, scope))
        .map(Path::to_owned)
        .map_err(|e| io(e).at(path))
}

fn lock_row(ready: &PreparedUpdate) -> Result<&LockRowUndo, CoreError> {
    ready
        .lock_undo
        .as_ref()
        .ok_or_else(|| io("missing skills lock snapshot"))
}

fn seed(
    rt: &Runtime,
    session: &MutationSession,
    items: &[Item<'_>],
    cwd: &Path,
    lock: &Path,
) -> Result<Vec<StageFile>, CoreError> {
    let mut files = installer_tools();
    if let Some(plan) = &items[0].1.dotagents {
        plan.seed(
            items
                .iter()
                .filter_map(|(_, ready)| ready.dotagents.as_ref()),
            cwd,
            &mut files,
        )?;
        return Ok(files);
    }
    let mut rows = serde_json::Map::new();
    for (req, ready) in items {
        let row = lock_row(ready)?;
        if let Some(before) = &row.previous {
            rows.insert(row.skill.clone(), before.clone());
        }
        for entry in &ready.manifest.entries {
            let folder = cwd.join(relative(rt, &req.scope, &entry.original)?);
            let mut saved = session
                .store
                .read_backup_files(&ready.manifest.backup_dir, &entry.relative)?;
            for file in &mut saved {
                check_link(file)?;
                file.relative = folder.join(&file.relative);
            }
            files.extend(saved);
        }
    }
    let version = lock_row(items[0].1)?.version;
    files.push(StageFile {
        relative: lock.to_owned(),
        bytes: serde_json::json!({"version":version,"skills":rows})
            .to_string()
            .into_bytes(),
        mode: Some(0o600),
    });
    Ok(files)
}

// A link moved with its folder must still point inside that folder.
fn check_link(file: &StageFile) -> Result<(), CoreError> {
    if file.mode != Some(fsops::LINK_MODE) {
        return Ok(());
    }
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;
    let mut parent = file.relative.clone();
    parent.pop();
    for part in Path::new(std::ffi::OsStr::from_bytes(&file.bytes)).components() {
        match part {
            Component::Normal(name) => parent.push(name),
            Component::CurDir => {}
            Component::ParentDir if parent.pop() => {}
            _ => return Err(io("a link points outside the skill").at(&file.relative)),
        }
    }
    Ok(())
}

pub(super) fn run(
    rt: &Runtime,
    ctx: &OpContext,
    session: &mut MutationSession,
    items: &mut [Item<'_>],
    source: Option<&str>,
) -> Result<Vec<Result<(), CoreError>>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let req = items[0].0;
    let (cwd, lock) = match req.scope {
        RootScope::Global => (Path::new(""), Path::new(".agents/.skill-lock.json")),
        RootScope::Project(_) => (Path::new("project"), Path::new("project/skills-lock.json")),
    };
    let files = seed(rt, session, items, cwd, lock)?;
    ops_install::ensure_journal_root(rt, &session.guard, fs)?;
    let parent = ops_install::journal_root(&rt.scope.home.lexical);
    let journal = FsJournal::new(parent.clone(), rt.ports.fs.clone());
    let root = Root::open(fs, parent).map_err(io)?;
    let (plan, stage) = fsops::RecordedStage::begin(
        &root,
        &journal,
        &session.guard,
        PlanId(rt.ports.ids.next_event_id().0),
        rt.ports.clock.now(),
        "stage skills update".into(),
    )
    .map_err(io)?;
    let home = &stage.installer_input(&files).map_err(io)?;
    drop(files);
    let cwd = home.join(cwd);
    let result: Result<Vec<Result<(), CoreError>>, CoreError> = (|| {
        let skills: Vec<_> = items.iter().map(|(req, _)| req.skill.clone()).collect();
        let (args, _) = match source {
            Some(source) => crate::ops_install_cli::cli_args_and_cwd(
                req.method,
                source,
                &skills,
                &req.scope,
                &[],
                InstallLinkMode::Link,
            ),
            None => update_cli_args_and_cwd(req.method, &skills, &req.scope),
        };
        run_installer(
            rt,
            ctx,
            home,
            &cwd,
            args,
            if req.method == crate::dto::InstallMethod::Dotagents {
                "dotagents install"
            } else if source.is_some() {
                "skills add"
            } else {
                "skills update"
            },
        )?;
        // Keep the user's invocation choice before comparing files. An
        // unchanged skill must not advance its lock row or pin.
        Ok(items
            .iter()
            .map(|(req, ready)| {
                let staged = |folder: &Path| staged_folder(rt, &req.scope, &cwd, folder);
                let kept = ready.settings.keep(rt, ctx, session, Some(&staged));
                // For skills.sh the same call on the live files below reports it.
                if ready.dotagents.is_some() {
                    kept
                } else {
                    Ok(())
                }
            })
            .collect())
    })();
    let staged_lock = home.join(lock);
    let result = result.map(|results| {
        items
            .iter_mut()
            .zip(results)
            .map(|((req, ready), result)| {
                result?;
                publish(
                    rt,
                    ctx,
                    &session.guard,
                    session.store.as_mut(),
                    req,
                    ready,
                    (&cwd, &staged_lock),
                )
            })
            .collect::<Vec<_>>()
    });
    crate::ops_remove::remove_tree_best_effort(root.writer(), home);
    if fs
        .symlink_metadata(home)
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        plan.finish(PlanStatus::Done)?;
    } else {
        drop(plan);
    }
    let mut results = result?;
    for ((_, ready), result) in items.iter().zip(&mut results) {
        if result.is_ok() && ready.dotagents.is_none() && !ready.exchanges.is_empty() {
            *result = ready.settings.keep(rt, ctx, session, None);
        }
    }
    Ok(results)
}

pub(crate) fn staged_folder(
    rt: &Runtime,
    scope: &RootScope,
    cwd: &Path,
    folder: &Path,
) -> Result<PathBuf, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let path = cwd.join(relative(rt, scope, folder)?);
    let real = fs
        .canonicalize(&path)
        .map_err(|e| CoreError::io(&path, e))?;
    if !real.starts_with(fs.canonicalize(cwd).map_err(|e| CoreError::io(cwd, e))?) {
        return Err(io("installer output is outside its temporary folder").at(path));
    }
    Ok(real)
}

fn publish(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &crate::ports::ExclusiveGuard,
    store: &mut dyn crate::ports::HistoryStore,
    req: &UpdateRequest,
    ready: &mut PreparedUpdate,
    (cwd, lock): (&Path, &Path),
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let mut next = None;
    if let Some(row) = &ready.lock_undo {
        next = read_lock_entry_value(fs, lock, &row.skill)?;
        if row.previous.is_some() && next.is_none()
            || next
                .as_ref()
                .is_some_and(|v| v.to_string().contains(".skill-studio-stage-"))
        {
            return Err(io("the installer did not leave a usable lock entry").at(lock));
        }
    }
    let mut same = !ready.backup_targets.is_empty();
    let mut replacements = Vec::new();
    for folder in &ready.backup_targets {
        let real = staged_folder(rt, &req.scope, cwd, folder)?;
        if same {
            let hash = crate::tree_hash::tree_hash_ignoring_junk(fs, &real)?;
            same = crate::tree_hash::tree_hash_ignoring_junk(fs, folder)? == hash;
        }
        let files = checked_files(fs, &real)?;
        replacements.push((folder, files));
    }
    let changed = |path: &Path| {
        CoreError::new(
            ErrorCode::StaleProposal,
            format!(
                "{} was left as it is because {} changed during the update",
                req.skill.0,
                rt.scope.display_path(path)
            ),
        )
        .at(path)
    };
    let check = |folder: &Path| {
        if Some(&fingerprint_path(fs, folder)?) != ready.backed_up.get(folder) {
            return Err(changed(folder));
        }
        Ok(())
    };
    let listed = replaced_folders(rt, req, &ready.destination);
    refuse_changed_folders(rt, req, &listed)?;
    if listed != ready.backup_targets || !ready.files_before.are_unchanged(fs) {
        return Err(changed(&ready.destination));
    }
    // The first folder is checked immediately before its exchange below.
    // Preflight the rest too, so an edit in any copy stops the entire update.
    for (folder, _) in replacements.iter().skip(1) {
        check(folder)?;
    }
    if let Some(row) = &mut ready.lock_undo {
        let current = LockRowUndo::before_write(fs, &rt.scope, &req.scope, &req.skill.0)?;
        if current.path != row.path || current.previous != row.previous {
            return Err(changed(&row.path));
        }
        row.expected = row.previous.clone();
    }
    let same_row = (ready.lock_undo.as_ref())
        .is_none_or(|row| without_dates(row.previous.as_ref()) == without_dates(next.as_ref()));
    // dotagents records more than this row, so its plan decides below.
    same &= same_row || ready.dotagents.is_some();
    let mut writes = Vec::new();
    if let Some(plan) = &mut ready.dotagents {
        writes = plan.prepare(
            rt,
            ctx,
            req,
            cwd,
            same.then_some(ready.destination.as_path()),
        )?;
    }
    if same {
        if writes.is_empty() {
            check(&ready.destination)?;
            // The dates in the lock row stay too: with new ones, Undo of the
            // change before this update would find a row it did not write.
            store.patch_payload(
                guard,
                &ready.id,
                serde_json::json!({crate::events::ROLLED_BACK_PAYLOAD_KEY:true}),
            )?;
            return Ok(());
        }
        // Only the recorded revision or source changed. Keep the exact
        // live folder, including ignored files and local permissions.
        replacements.clear();
    }
    let mut record = |path: &Path| -> Result<(), CoreError> {
        if let Some(dotagents) = &ready.dotagents {
            let post = fingerprint_path(fs, path)?;
            let inverse = serde_json::json!({
                "dotagents_saved_entries": dotagents.entries,
                "post_fingerprint": post.as_ref().map(crate::identity::Fingerprint::bare_hex)
            });
            store.patch_inverse(guard, &ready.id, inverse)?;
        }
        Ok(())
    };
    if same {
        record(&ready.destination)?;
        check(&ready.destination)?;
    }
    for (folder, files) in replacements {
        crate::ports::confine(&rt.scope, fs, folder)?;
        let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else {
            return Err(io("missing skill folder name").at(folder));
        };
        replace_folder(
            rt,
            guard,
            parent,
            Path::new(name),
            &files,
            Path::new(DISPLACED),
            |staged, plan| {
                record(staged)?;
                check(folder)?;
                // The installer's time predates our writes. Date the primary
                // copy after staging its files, before a user can edit them.
                if ready.exchanges.is_empty() {
                    if let Some(time) = next.as_mut().and_then(|v| v.get_mut("updatedAt")) {
                        *time = rt
                            .ports
                            .clock
                            .now()
                            .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
                            .into();
                    }
                }
                ready.exchanges.push(Exchange {
                    plan: plan.clone(),
                    binding: fs
                        .fsops_device_inode(folder)
                        .map_err(|e| CoreError::io(folder, e))?,
                });
                Ok(())
            },
        )?;
    }
    for write in writes {
        write.write(rt)?;
        if let Some(plan) = &mut ready.dotagents {
            plan.published = true;
        }
    }
    if let Some(mut row) = ready.lock_undo.clone() {
        // Use the same guarded, single-row merge as Undo, in the other direction.
        row.expected = row.previous;
        row.previous = next;
        LockRowUndo::apply(std::slice::from_ref(&row), guard, fs, &rt.scope).map_err(|e| {
            CoreError::new(
                ErrorCode::Incomplete,
                format!(
                    "{} was updated, but its lock entry could not be saved. Undo is available. {e}",
                    req.skill.0
                ),
            )
            .at(&row.path)
        })?;
        if let Some(lock) = &mut ready.lock_undo {
            lock.expected = row.previous;
        }
    }
    Ok(())
}

/// A lock row without the dates that every install writes anew.
fn without_dates(row: Option<&serde_json::Value>) -> Option<serde_json::Value> {
    let mut row = row?.clone();
    if let Some(fields) = row.as_object_mut() {
        fields.retain(|key, _| key != "installedAt" && key != "updatedAt");
    }
    Some(row)
}

pub(super) struct Exchange {
    plan: PlanId,
    binding: (u64, u64),
}

impl Exchange {
    /// Once Undo is durable, reclaim only this swap's redundant copy. An
    /// editor may still have saved through the displaced directory.
    pub(super) fn clean_up(
        &self,
        rt: &Runtime,
        folder: &Path,
        saved: &crate::identity::Fingerprint,
        before: &crate::files_before::FilesBefore,
    ) {
        let fs = rt.ports.fs.as_ref();
        let journal = FsJournal::new(
            ops_install::journal_root(&rt.scope.home.lexical),
            rt.ports.fs.clone(),
        );
        let Ok(plan) = journal.plan(&self.plan) else {
            return;
        };
        let Some(crate::ports::PlanStep::Swap {
            path,
            quarantined: Some(old),
            ..
        }) = plan.steps.last()
        else {
            return;
        };
        let Some(parent) = folder.parent() else {
            return;
        };
        if plan.status != PlanStatus::Done
            || path != folder
            || old.parent() != Some(&parent.join(DISPLACED))
            || crate::ports::confine(&rt.scope, fs, old).is_err()
        {
            return;
        }
        let Ok(root) = Root::open(fs, parent.to_owned()) else {
            return;
        };
        let fs = root.writer();
        if fs.fsops_device_inode(old).ok() == Some(self.binding)
            && before.matches_moved_tree(fs, folder, old)
            && fingerprint_path(fs, old).ok().flatten().as_ref() == Some(saved)
        {
            crate::ops_remove::remove_tree_best_effort(fs, old);
            // A batch shares this directory. Only the last cleanup can remove it.
            let _ = fs.fsops_remove_dir(&parent.join(DISPLACED));
        }
    }
}

pub(crate) fn installer_tools() -> Vec<StageFile> {
    // Only the installer needs a disposable home. Git and its helpers need
    // their usual configuration (including home-relative includes).
    ["git", "gh"].map(|name| StageFile {
        relative: Path::new(".skill-studio-tools").join(name),
        bytes: br#"#!/bin/sh
export HOME="$SKILL_STUDIO_TOOL_HOME" XDG_CONFIG_HOME="$SKILL_STUDIO_TOOL_CONFIG" PATH="$SKILL_STUDIO_TOOL_PATH"
exec "${0##*/}" "$@"
"#.to_vec(),
        mode: Some(0o700),
    }).into()
}

pub(crate) fn run_installer(
    rt: &Runtime,
    ctx: &OpContext,
    home: &Path,
    cwd: &Path,
    args: Vec<String>,
    command: &str,
) -> Result<(), CoreError> {
    let mut spec = owner_tool_process(rt, ctx, args, Some(cwd.to_owned()));
    let scope = NormalizedScope::normalize(&RuntimeScope::fixture(home), rt.ports.fs.as_ref())?;
    spec.env.retain(|(name, _)| name.starts_with("npm_config_"));
    spec.env.extend(cli_environment(&scope));
    let spawner = rt
        .ports
        .spawner
        .as_ref()
        .ok_or_else(|| CoreError::new(ErrorCode::Unsupported, "this host cannot run skills"))?;
    let output = spawner.run(&spec, ctx.cancel.as_ref())?;
    if output.timed_out || output.status != Some(0) {
        return Err(cli_failure(command, &output));
    }
    ctx.checkpoint()
}

pub(crate) fn checked_files(
    fs: &dyn crate::ports::ScopeFs,
    real: &Path,
) -> Result<Vec<StageFile>, CoreError> {
    let files = crate::ops_fork::read_installer_files(fs, real)?;
    if !files
        .iter()
        .any(|f| f.relative == Path::new("SKILL.md") && f.mode != Some(fsops::LINK_MODE))
    {
        return Err(io("the installer left no SKILL.md").at(real));
    }
    for file in &files {
        check_link(file)?;
    }
    Ok(files)
}
