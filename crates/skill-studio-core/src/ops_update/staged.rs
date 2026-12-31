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
    let mut files = Vec::new();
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
    session: &MutationSession,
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
    let result = (|| {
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
        let mut spec = owner_tool_process(rt, ctx, args, Some(cwd.clone()));
        let scope = NormalizedScope::normalize(&RuntimeScope::fixture(home), fs)?;
        spec.env.retain(|(name, _)| name.starts_with("npm_config_"));
        spec.env.extend(cli_environment(&scope));
        let spawner =
            rt.ports.spawner.as_ref().ok_or_else(|| {
                CoreError::new(ErrorCode::Unsupported, "this host cannot run skills")
            })?;
        let output = spawner.run(&spec, ctx.cancel.as_ref())?;
        if output.timed_out || output.status != Some(0) {
            return Err(cli_failure(
                if source.is_some() {
                    "skills add"
                } else {
                    "skills update"
                },
                &output,
            ));
        }
        ctx.checkpoint()?;
        let staged_lock = home.join(lock);
        Ok(items
            .iter_mut()
            .map(|(req, ready)| publish(rt, ctx, session, req, ready, &cwd, &staged_lock))
            .collect())
    })();
    crate::ops_remove::remove_tree_best_effort(root.writer(), home);
    if fs
        .symlink_metadata(home)
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        plan.finish(PlanStatus::Done)?;
    }
    result
}

fn publish(
    rt: &Runtime,
    ctx: &OpContext,
    session: &MutationSession,
    req: &UpdateRequest,
    ready: &mut PreparedUpdate,
    cwd: &Path,
    lock: &Path,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let mut row = lock_row(ready)?.clone();
    let next = read_lock_entry_value(fs, lock, &row.skill)?;
    if row.previous.is_some() && next.is_none()
        || next
            .as_ref()
            .is_some_and(|v| v.to_string().contains(".skill-studio-stage-"))
    {
        return Err(io("the installer did not leave a usable lock entry").at(lock));
    }
    let mut replacements = Vec::new();
    for folder in &ready.backup_targets {
        let path = cwd.join(relative(rt, &req.scope, folder)?);
        let real = fs
            .canonicalize(&path)
            .map_err(|e| CoreError::io(&path, e))?;
        if !real.starts_with(fs.canonicalize(cwd).map_err(|e| CoreError::io(cwd, e))?) {
            return Err(io("installer output is outside its temporary folder").at(path));
        }
        let files = crate::ops_fork::read_installer_files(fs, &real)?;
        if !files
            .iter()
            .any(|f| f.relative == Path::new("SKILL.md") && f.mode != Some(fsops::LINK_MODE))
        {
            return Err(io("the installer left no SKILL.md").at(path));
        }
        for file in &files {
            check_link(file)?;
        }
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
    let listed = replaced_folders(rt, req, &ready.destination, &ready.others);
    refuse_changed_folders(rt, req, &listed, &ready.others)?;
    if listed != ready.backup_targets || !ready.files_before.are_unchanged(fs) {
        return Err(changed(&ready.destination));
    }
    // The first folder is checked immediately before its exchange below.
    // Preflight the rest too, so an edit in any copy stops the entire update.
    for (folder, _) in replacements.iter().skip(1) {
        check(folder)?;
    }
    let current = LockRowUndo::before_write(fs, &rt.scope, &req.scope, &req.skill.0)?;
    if current.path != row.path || current.previous != row.previous {
        return Err(changed(&row.path));
    }
    if let Some(lock) = &mut ready.lock_undo {
        lock.expected = lock.previous.clone();
    }
    for (folder, files) in replacements {
        crate::ports::confine(&rt.scope, fs, folder)?;
        let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else {
            return Err(io("missing skill folder name").at(folder));
        };
        replace_folder(rt, &session.guard, parent, Path::new(name), &files, |_| {
            check(folder)?;
            ready.published += 1;
            Ok(())
        })?;
    }
    // Use the same guarded, single-row merge as Undo, in the other direction.
    row.expected = row.previous;
    row.previous = next;
    LockRowUndo::apply(std::slice::from_ref(&row), &session.guard, fs, &rt.scope).map_err(|e| {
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
    ready.settings.keep(rt, ctx, session)
}
