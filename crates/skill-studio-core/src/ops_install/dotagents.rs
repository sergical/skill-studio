//! A dotagents add also runs install for every declaration it sees.
//! Only let it see the requested skill, and publish only that skill.
use std::path::{Path, PathBuf};

use super::{a_copy_exists, ensure_journal_root, install_files, journal_root, PreparedInstall};
use crate::dotagents_ledger::{self, read_dotagents_ledger};
use crate::dotagents_saved_entries::{AddPlan, Replacement, SavedEntries};
use crate::dto::{InstallLinkMode, InstallMethod, InstallRequest};
use crate::error::{CoreError, ErrorCode};
use crate::fsops::{RecordedStage, Root};
use crate::identity::{PlanId, RootScope, SkillName};
use crate::journal::FsJournal;
use crate::ops_update::{dotagents, staged};
use crate::ports::{ExclusiveGuard, MutationSession, OpContext, PlanStatus, Runtime};

fn dir(rt: &Runtime, scope: &RootScope) -> PathBuf {
    match scope {
        RootScope::Global => rt.scope.home.lexical.join(".agents"),
        RootScope::Project(project) => project.0.clone(),
    }
}

pub(super) fn plan(rt: &Runtime, req: &InstallRequest) -> Result<AddPlan, CoreError> {
    if req
        .source
        .as_deref()
        .is_none_or(|s| s.is_empty() || dotagents_ledger::is_local_path_source(s))
    {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Use Copy for a local folder or give dotagents a repository.",
        ));
    }
    AddPlan::read(
        rt,
        &dir(rt, &req.scope),
        req.scope != RootScope::Global,
        &req.skill.0,
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Selection<'a> {
    pub scope: &'a RootScope,
    pub skill: &'a SkillName,
    pub source: &'a str,
    pub destination: &'a Path,
    pub reference: Option<&'a str>,
    pub repository: Option<&'a str>,
}

pub(crate) struct StagedAdd {
    pub files: Vec<crate::fsops::StageFile>,
    entries: SavedEntries,
    writes: Vec<Replacement>,
    written: usize,
}

impl StagedAdd {
    pub fn publish_entries(&mut self, rt: &Runtime) -> Result<(), CoreError> {
        for write in &self.writes {
            write.write(rt)?;
            self.written += 1;
        }
        Ok(())
    }

    pub fn rollback_entries(&self, rt: &Runtime) -> Result<(), CoreError> {
        self.entries.undo_published(rt, self.written)
    }
}

pub(crate) fn stage(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &ExclusiveGuard,
    selection: Selection<'_>,
    initial: &AddPlan,
) -> Result<StagedAdd, CoreError> {
    let Selection {
        scope,
        skill,
        source,
        destination,
        reference,
        repository,
    } = selection;
    let fs = rt.ports.fs.as_ref();
    let name = &skill.0;
    let project = *scope != RootScope::Global;
    let relative = Path::new(if project { "project" } else { "" });
    let mut input = staged::installer_tools();
    dotagents::seed_manifest(
        &dir(rt, scope).join("agents.toml"),
        &initial.config,
        relative,
        &mut input,
    )?;
    let (mut args, _) = crate::ops_install_cli::cli_args_and_cwd(
        InstallMethod::Dotagents,
        source,
        std::slice::from_ref(skill),
        scope,
        &[],
        InstallLinkMode::Link,
    );
    if let Some(reference) = reference {
        args.extend(["--ref".into(), reference.to_owned()]);
    }
    ensure_journal_root(rt, guard, fs)?;
    let parent = journal_root(&rt.scope.home.lexical);
    let journal = FsJournal::new(parent.clone(), rt.ports.fs.clone());
    let io = |e: crate::fsops::FsOpsError| CoreError::new(ErrorCode::Io, e.to_string());
    let root = Root::open(fs, parent).map_err(io)?;
    let (record, stage) = RecordedStage::begin(
        &root,
        &journal,
        guard,
        PlanId(rt.ports.ids.next_event_id().0),
        rt.ports.clock.now(),
        "stage dotagents add".into(),
    )
    .map_err(io)?;
    let home = stage.installer_input(&input).map_err(io)?;
    let cwd = home.join(relative);
    let result = (|| {
        staged::run_installer(rt, ctx, &home, &cwd, args, "dotagents add")?;
        let output = if project {
            cwd.clone()
        } else {
            cwd.join(".agents")
        };
        let rows = read_dotagents_ledger(fs, &output)?;
        if !rows.iter().any(|r| {
            r.name == *name
                && repository.is_none_or(|expected| r.repository.as_deref() == Some(expected))
                && reference.is_none_or(|pin| {
                    r.declared_ref.as_deref() == Some(pin)
                        && (!crate::ops_fork::is_full_commit(pin)
                            || r.installed_commit.as_deref() == Some(pin))
                })
                && r.declared_source.as_ref() == Some(&r.source)
                && (dotagents_ledger::sources_match(&r.source, source)
                    || source
                        .strip_prefix(&r.source)
                        .is_some_and(|tail| tail.starts_with('@')))
                && (r.installed_commit.is_some() || r.resolved_url.is_some())
        }) {
            return Err(CoreError::new(
                ErrorCode::ExecutionFailed,
                format!("dotagents did not record a source for {name}"),
            ));
        }
        let folder = staged::staged_folder(rt, scope, &cwd, destination)?;
        let files = staged::checked_files(fs, &folder)?;
        if &AddPlan::read(rt, &dir(rt, scope), project, name)? != initial {
            return Err(CoreError::new(
                ErrorCode::StaleProposal,
                "The dotagents settings changed while adding the skill. Try again.",
            ));
        }
        let (entries, writes) = initial.publish(rt, &output, name)?;
        Ok(StagedAdd {
            files,
            entries,
            writes,
            written: 0,
        })
    })();
    crate::ops_remove::remove_tree_best_effort(root.writer(), &home);
    if fs
        .symlink_metadata(&home)
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        record.finish(PlanStatus::Done)?;
    } else {
        drop(record);
    }
    ctx.checkpoint()?;
    result
}

pub(super) fn install(
    rt: &Runtime,
    ctx: &OpContext,
    session: &mut MutationSession,
    req: &InstallRequest,
    ready: &PreparedInstall,
    initial: &AddPlan,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let mut staged = stage(
        rt,
        ctx,
        &session.guard,
        Selection {
            scope: &req.scope,
            skill: &req.skill,
            source: req.source.as_deref().unwrap_or_default(),
            destination: &ready.destination,
            reference: None,
            repository: None,
        },
        initial,
    )?;
    for path in &ready.written_paths {
        if !fs
            .symlink_metadata(path)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(a_copy_exists(path));
        }
    }
    session.store.patch_inverse(
        &session.guard,
        &ready.id,
        serde_json::json!({"dotagents_saved_entries":staged.entries}),
    )?;
    install_files(
        rt,
        &session.guard,
        &ready.plan.universal_root,
        &req.skill,
        &staged.files,
        None,
    )?;
    staged.publish_entries(rt)
}
