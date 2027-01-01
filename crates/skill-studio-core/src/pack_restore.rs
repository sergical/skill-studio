//! Restore a project's checked-in skills through the CLI which owns its lock.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::InstallLinkMode;
use crate::error::{CoreError, ErrorCode};
use crate::events::{self, EventDraft, EventKind, EventStatus};
use crate::identity::{AgentId, EventId, RootScope, SkillName};
use crate::install_targets;
use crate::ops::Operation;
use crate::pack_action::{PackActionReport, PackStep, PackStepAction, PackStepState};
use crate::ports::{FileKind, MutationSession, OpContext, Runtime};

/// Restore the project copy of a pack without changing global installations.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PackRestoreRequest {
    /// A project in the runtime scope.
    pub project_path: PathBuf,
    /// Agent folders to link (`claude-code`, `codex`, ...). Empty selects the shared folder used by Universal agents.
    #[serde(default)]
    pub agents: Vec<AgentId>,
    /// Preview without writing to the selected project or recording an event.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
/// One project lock entry returned by the owning CLI.
pub struct LockedSkill {
    source: String,
    computed_hash: Option<String>,
    install_mode: Option<String>,
    source_type: Option<String>,
    #[serde(rename = "ref")]
    pin: Option<String>,
    version: Option<String>,
    via: Option<String>,
    skill_path: Option<String>,
}

impl LockedSkill {
    /// Whether this is the installed file and package release named by the lock.
    pub fn is_bundled(&self, package: &str, version: Option<&str>, file: &str) -> bool {
        self.source_type.as_deref() == Some("node_modules")
            && self.source == package
            && self.version.as_deref() == version
            && self.skill_path.as_deref() == Some(file)
    }

    /// Whether an explicit package declaration already has this source and pin.
    pub fn is_declared_by(&self, package: &str, source: &str, pin: Option<&str>) -> bool {
        self.via.as_deref() == Some(package)
            && self.pin.as_deref() == pin
            && crate::pack::source_identity(crate::pack::PackKind::SkillsSh, &self.source)
                == crate::pack::source_identity(crate::pack::PackKind::SkillsSh, source)
    }
}

struct Restoration {
    step: PackStep,
    entry: LockedSkill,
    destinations: Vec<PathBuf>,
    missing: Vec<PathBuf>,
    dependency: bool,
}

fn plan(
    rt: &Runtime,
    req: &PackRestoreRequest,
    scope: &RootScope,
    mut entries: BTreeMap<String, LockedSkill>,
    dependencies: &BTreeMap<String, LockedSkill>,
) -> Result<Vec<Restoration>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let mut agents = install_targets::requested_harnesses(&req.agents);
    if !agents
        .iter()
        .any(|agent| agent.as_str() == install_targets::UNIVERSAL_TARGET)
    {
        agents.push(AgentId::from(install_targets::UNIVERSAL_TARGET));
    }
    install_targets::validate_harnesses(&agents)?;
    let mut rows = Vec::new();
    let mut new = std::collections::BTreeSet::new();
    for (name, entry) in dependencies {
        if let Some(locked) = entries.get(name) {
            if locked.source != entry.source
                || locked.source_type != entry.source_type
                || locked.pin != entry.pin
                || locked.computed_hash != entry.computed_hash
                || locked.version != entry.version
            {
                let reason = format!("The dependency supplies a different copy of {name} from the project lock. Check the project’s package versions before restoring.");
                return Err(CoreError::new(ErrorCode::DriftConflict, reason));
            }
        } else {
            entries.insert(name.clone(), entry.clone());
            new.insert(name.clone());
        }
    }
    for (skill, entry) in entries {
        if !crate::frontmatter::is_valid_skill_name(&skill) {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "The project lock contains an invalid skill name",
            ));
        }
        let shared = req.project_path.join(".agents/skills").join(&skill);
        let mode = if entry.install_mode.as_deref() == Some("copy") {
            InstallLinkMode::Copy
        } else {
            InstallLinkMode::Link
        };
        let destinations = install_targets::plan_restore(
            fs,
            &req.project_path,
            scope,
            &rt.scope,
            &SkillName(skill.clone()),
            &agents,
            mode,
        )?
        .written_paths();
        let mut missing = Vec::new();
        for path in &destinations {
            crate::ops_install::confine_planned(rt, fs, path)?;
            if !matches_lock(rt, &req.project_path, &skill, &shared, path, &entry)? {
                missing.push(path.clone());
            }
        }
        let dependency = new.contains(&skill);
        let state = if missing.is_empty() {
            PackStepState::Skipped {
                reason: "Already installed for these agents.".into(),
            }
        } else {
            PackStepState::Planned
        };
        let step = PackStep {
            invocation_change: None,
            unchanged_by: None,
            failed_after: None,
            conflicts: Vec::new(),
            source: entry.source.clone(),
            skill,
            scope: scope.clone(),
            agent: None,
            action: PackStepAction::Install,
            state,
        };
        rows.push(Restoration {
            step,
            entry,
            destinations,
            missing,
            dependency,
        });
    }
    Ok(rows)
}

fn matches_lock(
    rt: &Runtime,
    project: &Path,
    skill: &str,
    shared: &Path,
    path: &Path,
    entry: &LockedSkill,
) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let facts = match fs.symlink_metadata(path) {
        Ok(facts) => facts,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    let conflict = || {
        CoreError::new(
            ErrorCode::DriftConflict,
            format!("{skill} differs from the project lock. Move your edited copy aside before restoring {skill}."),
        )
        .at(path)
    };
    let source_dir = match facts.kind {
        FileKind::Symlink => {
            let link = fs.read_link(path).map_err(|e| CoreError::io(path, e))?;
            let target = crate::fsops::join_lexical(path.parent().unwrap_or(path), &link);
            if path != shared && target == shared {
                return Ok(true);
            }
            if entry.source_type.as_deref() != Some("node_modules")
                || !project
                    .ancestors()
                    .take_while(|dir| rt.scope.contains(dir))
                    .any(|dir| target.starts_with(dir.join("node_modules")))
            {
                return Err(conflict());
            }
            let resolved = fs
                .canonicalize(&target)
                .map_err(|e| CoreError::io(&target, e))?;
            if !rt.scope.contains(&resolved) {
                return Err(conflict());
            }
            resolved
        }
        FileKind::Dir => path.to_owned(),
        _ => return Err(conflict()),
    };
    if entry.computed_hash.as_deref()
        != Some(&crate::pack::skills_cli_folder_hash(fs, &source_dir)?)
    {
        return Err(conflict());
    }
    Ok(true)
}

fn project_scope(rt: &Runtime, req: &PackRestoreRequest) -> Result<RootScope, CoreError> {
    let scope = crate::pack::selected_scopes(rt, Some(&req.project_path))?
        .into_iter()
        .next()
        .ok_or_else(|| CoreError::new(ErrorCode::InvalidScope, "Select a project folder"))?
        .0;
    Ok(scope)
}

/// Preview or restore the skills and pins recorded in a project, keeping existing edits safe.
pub fn pack_restore(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackRestoreRequest,
    discover: impl Fn(
        &Path,
        &BTreeMap<String, LockedSkill>,
    ) -> Result<BTreeMap<String, LockedSkill>, CoreError>,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackRestore, ctx, || {
        let scope = project_scope(rt, req)?;
        let lock = crate::lock_file::project_lock_file_path(&req.project_path);
        let entries = crate::lock_file::read_project_lock_entries(rt.ports.fs.as_ref(), &lock)?;
        let dependencies = discover(&req.project_path, &entries)?;
        if entries.is_empty() && dependencies.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "The project has no locked skills or installed pack dependencies",
            )
            .at(&lock));
        }
        let mut rows = plan(rt, req, &scope, entries.clone(), &dependencies)?;
        if !req.dry_run && rows.iter().any(|r| !r.missing.is_empty()) {
            let names: Vec<_> = rows
                .iter()
                .map(|r| SkillName(r.step.skill.clone()))
                .collect();
            let mut session = MutationSession::begin_for(rt, ctx, &names)?;
            if entries != crate::lock_file::read_project_lock_entries(rt.ports.fs.as_ref(), &lock)?
            {
                return Err(CoreError::new(
                    ErrorCode::DriftConflict,
                    "The project lock changed while planning the restore. Preview it again.",
                )
                .at(&lock));
            }
            rows = plan(rt, req, &scope, entries, &dependencies)?;
            run_restore(rt, ctx, req, &mut session, &mut rows)?;
            session.finish(rt, ctx);
        }
        Ok(crate::pack_action::action_report(
            req.dry_run,
            PackStepAction::Install,
            rows.into_iter().map(|r| r.step).collect(),
        ))
    })
}

fn run_restore(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackRestoreRequest,
    session: &mut MutationSession,
    rows: &mut [Restoration],
) -> Result<(), CoreError> {
    crate::install_tools::require_skills_cli(rt, &req.project_path)?;
    let mut pending = Vec::new();
    for (index, row) in rows
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.missing.is_empty())
    {
        match prepare_row(rt, session, req, row) {
            Ok(id) => pending.push((index, id)),
            Err(error) => {
                for (_, id) in pending {
                    session
                        .store
                        .finish(&session.guard, &id, EventStatus::Failed, None)?;
                }
                return Err(error);
            }
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    let new_names: Vec<_> = rows
        .iter()
        .filter(|row| row.dependency && !row.missing.is_empty())
        .map(|row| row.step.skill.as_str())
        .collect();
    let fs = rt.ports.fs.as_ref();
    let ignore_before =
        crate::dotagents_saved_entries::IgnoreBeforeSync::read(fs, &req.project_path);
    let mut result = Ok(());
    if !new_names.is_empty() {
        result = run_owner(rt, ctx, &req.project_path, &req.agents, true, &new_names);
    }
    if result.is_ok()
        && rows
            .iter()
            .any(|row| !row.dependency && !row.missing.is_empty())
    {
        result = run_owner(rt, ctx, &req.project_path, &req.agents, false, &[]);
    }
    let failure = result.err();
    let lock = crate::lock_file::project_lock_file_path(&req.project_path);
    let after = crate::lock_file::read_project_lock_entries::<LockedSkill>(fs, &lock);
    for (index, id) in pending {
        let row = &mut rows[index];
        let result = after
            .as_ref()
            .map_err(|error| CoreError::new(error.code, error.text()))
            .and_then(|entries| {
                if entries.get(&row.step.skill) != Some(&row.entry) {
                    return Err(CoreError::new(
                        ErrorCode::DriftConflict,
                        "The project lock changed during restore",
                    )
                    .at(&lock));
                }
                let shared = req
                    .project_path
                    .join(".agents/skills")
                    .join(&row.step.skill);
                for path in &row.destinations {
                    if !matches_lock(
                        rt,
                        &req.project_path,
                        &row.step.skill,
                        &shared,
                        path,
                        &row.entry,
                    )? {
                        // The tool's own failure keeps its code. A run that
                        // ended well but left a folder out has none.
                        return Err(match &failure {
                            Some(error) => CoreError::new(error.code, error.text()),
                            None => CoreError::new(
                                ErrorCode::ExecutionFailed,
                                "The skills CLI did not restore every planned folder",
                            ),
                        }
                        .at(path));
                    }
                }
                Ok(())
            });
        row.step.state = match result {
            Ok(()) => {
                let mut patch =
                    crate::ops_install::written_inverse_patch(fs, &row.missing[0], &row.missing);
                if row.dependency {
                    // The skill had no lock row. `sync` added it, with the ignore lines.
                    let skill = &row.step.skill;
                    let scope = &row.step.scope;
                    let mut lock =
                        crate::lock_file::LockRowUndo::before_write(fs, &rt.scope, scope, skill)?;
                    lock.expected = lock.previous.take();
                    patch["lock_row_undo"] = serde_json::json!(lock);
                    if let Some(lines) = ignore_before.added_for(fs, skill) {
                        patch["dotagents_saved_entries"] = serde_json::json!(lines);
                    }
                }
                session.store.patch_inverse(&session.guard, &id, patch)?;
                let post = events::fingerprint_path(fs, &row.missing[0])?;
                session
                    .store
                    .finish(&session.guard, &id, EventStatus::Done, post)?;
                PackStepState::Done { event_id: id }
            }
            Err(error) => {
                crate::ops_install::remove_written(rt, session, fs, &row.missing);
                session
                    .store
                    .finish(&session.guard, &id, EventStatus::Failed, None)?;
                PackStepState::Failed {
                    code: error.code,
                    reason: error.text(),
                }
            }
        };
    }
    Ok(())
}

fn run_owner(
    rt: &Runtime,
    ctx: &OpContext,
    project: &Path,
    agents: &[AgentId],
    sync: bool,
    names: &[&str],
) -> Result<(), CoreError> {
    let spawner = rt.ports.spawner.as_ref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "This host cannot run the skills CLI",
        )
    })?;
    // The tool refuses an option its command does not have. `install` never
    // prompts and takes neither `-y` nor `--no-cleanup`.
    let (command, options): (_, &[&str]) = if sync {
        ("sync", &["--no-frozen-lockfile", "--no-cleanup", "-y"])
    } else {
        ("install", &["--frozen-lockfile"])
    };
    let mut args = vec![
        crate::skills_cli_agents::SKILLS_CLI_PACKAGE.into(),
        command.into(),
    ];
    args.extend(options.iter().map(|option| (*option).to_string()));
    for name in names {
        args.extend([
            "--include".into(),
            format!("**#{name}"),
            "--include".into(),
            format!(".#{name}"),
        ]);
    }
    for agent in install_targets::requested_harnesses(agents) {
        args.extend([
            "--agent".into(),
            install_targets::cli_agent_id(&agent).into(),
        ]);
    }
    let output = spawner.run(
        &crate::skills_cli_agents::owner_tool_process(rt, ctx, args, Some(project.to_owned())),
        ctx.cancel.as_ref(),
    )?;
    if output.status != Some(0) || output.timed_out {
        return Err(crate::ops_update::cli_failure(
            &format!("skills {command}"),
            &output,
        ));
    }
    Ok(())
}

/// Resolve npm pack skills in the host's disposable project using the same owner and environment as restore.
pub fn preview_dependency_lock(
    rt: &Runtime,
    ctx: &OpContext,
    staged: &Path,
) -> Result<BTreeMap<String, LockedSkill>, CoreError> {
    crate::install_tools::require_skills_cli(rt, staged)?;
    run_owner(rt, ctx, staged, &[], true, &[])?;
    crate::lock_file::read_project_lock_entries(
        rt.ports.fs.as_ref(),
        &crate::lock_file::project_lock_file_path(staged),
    )
}

fn prepare_row(
    rt: &Runtime,
    session: &mut MutationSession,
    req: &PackRestoreRequest,
    row: &Restoration,
) -> Result<EventId, CoreError> {
    let id = rt.ports.ids.next_event_id();
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &row.missing)?;
    if manifest.entries.iter().any(|e| e.fingerprint.is_some()) {
        return Err(CoreError::new(
            ErrorCode::DriftConflict,
            "A skill appeared while planning the project restore",
        ));
    }
    session.store.record(
        &session.guard,
        &id,
        &EventDraft {
            kind: EventKind::Install,
            skill: SkillName(row.step.skill.clone()),
            harness: None,
            scope: Some("project".into()),
            project_path: Some(req.project_path.clone()),
            payload: serde_json::json!({"source":row.step.source,"project_restore":true}),
            inverse: Some(events::restore_backup_inverse(&row.missing[0], None, None)),
            backup_dir: Some(manifest.backup_dir),
        },
    )?;
    Ok(id)
}
