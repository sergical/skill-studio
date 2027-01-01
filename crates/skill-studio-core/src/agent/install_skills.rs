//! Install one skill or a git pack, with one Undo for the whole call.
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Deserialize;

use super::writes::{Change, Failed, FileChange, Unchanged, WriteAnswer};
use super::AnswerDetail;
use crate::dto::{
    InstallFile, InstallHarnessResult, InstallLinkMode, InstallMethod, InstallOutcome,
    InstallRequest,
};
use crate::error::{CoreError, ErrorCode};
use crate::harness::ScopeLevel;
use crate::identity::{AgentId, EventId, RootScope, SkillDestination, SkillName};
use crate::install_targets::{InstallPlan, StepAction};
use crate::ops::MAX_BATCH_ITEMS;
use crate::ops_install;
use crate::pack::{self, PackRemote};
use crate::pack_action::{pack_add_with_limit, PackAddRequest, PackStepState};
use crate::ports::{OpContext, Runtime};

/// Either a single skill or a pack, never both.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
// A doc comment is also sent with the MCP tool list; the names say these.
#[allow(missing_docs)]
pub struct InstallSkillsRequest {
    pub skill: Option<String>,
    pub source: Option<String>,
    /// Git owner/repo or URL instead of skill and source.
    pub pack: Option<String>,
    /// Pack subset. Omit for all missing skills.
    pub skills: Vec<String>,
    /// Pack branch, tag or commit.
    pub ref_pin: Option<String>,
    /// Agent IDs. Empty means shared only.
    pub agents: Vec<AgentId>,
    /// Omit for home. Repeat for Undo and Redo.
    pub project_path: Option<PathBuf>,
    pub method: Option<InstallMethod>,
    pub files: Vec<InstallFile>,
    pub link_mode: InstallLinkMode,
    /// `per_harness` needs copy.
    pub destination: SkillDestination,
    /// Optional trust check. Dotagents always checks its source.
    pub trust_identity: Option<String>,
    /// Only after the person confirms the source.
    pub trust_confirmed: bool,
    /// Only after the person accepts the malware warning.
    pub allow_reported_source: bool,
    /// Save method and agents. Defaults on for single skills.
    pub save_as_preference: Option<bool>,
    /// Preview only.
    pub dry_run: bool,
    /// Full shows more paths.
    pub detail: AnswerDetail,
}

fn invalid(message: &str) -> CoreError {
    CoreError::new(ErrorCode::InvalidRequest, message)
}

impl InstallSkillsRequest {
    /// The one skill to install, without `pack`.
    pub fn single(&self, rt: &Runtime) -> Result<InstallRequest, CoreError> {
        let skill = self
            .skill
            .as_ref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("Give skill and source, or pack."))?;
        if !self.skills.is_empty() || self.ref_pin.is_some() {
            return Err(invalid("Use skills and ref_pin only with pack."));
        }
        let method = self.method.unwrap_or(InstallMethod::SkillsSh);
        if method == InstallMethod::Copy {
            if self.files.is_empty() {
                return Err(invalid("Copy needs files."));
            }
        } else if !self.files.is_empty() || self.source.as_ref().is_none_or(|s| s.trim().is_empty())
        {
            return Err(invalid(
                "Give source for an installer or use method copy with files.",
            ));
        }
        let scope = match &self.project_path {
            Some(path) => pack::selected_scopes(rt, Some(path))?.remove(0).0,
            None => RootScope::Global,
        };
        Ok(InstallRequest {
            skill: SkillName(skill.clone()),
            method,
            scope,
            harnesses: self.agents.clone(),
            files: self.files.clone(),
            source: self.source.clone(),
            link_mode: self.link_mode,
            destination: self.destination,
            trust_identity: self.trust_identity.clone(),
            trust_confirmed: self.trust_confirmed,
            allow_reported_source: self.allow_reported_source,
            save_as_preference: self.save_as_preference.unwrap_or(true),
        })
    }

    fn pack_request(&self, source: &str) -> Result<PackAddRequest, CoreError> {
        if source.trim().is_empty()
            || self.source.is_some()
            || self.skill.is_some()
            || !self.files.is_empty()
            || self.method.is_some_and(|m| m != InstallMethod::SkillsSh)
            || self.destination != SkillDestination::Universal
            || self.link_mode != InstallLinkMode::Link
            || self.trust_identity.is_some()
            || self.trust_confirmed
            || self.allow_reported_source
            || self.save_as_preference == Some(true)
        {
            return Err(invalid("For a pack give pack, optional skills, ref_pin, agents and project_path. Packs always install a shared copy."));
        }
        crate::install_targets::validate_harnesses(&self.agents)?;
        Ok(PackAddRequest {
            source: source.to_owned(),
            skills: self.skills.clone(),
            ref_pin: self.ref_pin.clone(),
            harnesses: self.agents.clone(),
            project_path: self.project_path.clone(),
            dry_run: self.dry_run,
        })
    }
}

/// Pack previews only read. Single-skill previews run preflight on dry-run ports.
pub fn install(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallSkillsRequest,
    remote: Option<&dyn PackRemote>,
) -> Result<WriteAnswer, CoreError> {
    let mut answer = WriteAnswer {
        dry_run: req.dry_run,
        ..Default::default()
    };
    let mut ids = Vec::new();
    if let Some(source) = &req.pack {
        let pack = req.pack_request(source)?;
        let report = pack_add_with_limit(rt, ctx, &pack, remote, true)?;
        if req.dry_run {
            let revision = report.revision.as_ref().or(req.ref_pin.as_ref());
            source_note(&mut answer, source, revision.map(String::as_str));
        }
        if let Some(note) = report.subagents_note {
            answer.warnings.push(format!("The pack {note}."));
        }
        let missing = report
            .steps
            .iter()
            .filter(|step| step.state == PackStepState::Planned)
            .count();
        if missing > MAX_BATCH_ITEMS {
            answer.warnings.push(format!(
                "{missing} missing skills. Install up to {MAX_BATCH_ITEMS} at a time. Pass names from changed in skills, then preview again."
            ));
        }
        answer.ran_installer = true;
        for mut step in report.steps {
            if step.state == PackStepState::Planned {
                if answer.changed.len() == MAX_BATCH_ITEMS {
                    break;
                }
                let item = pack.install_request(&step);
                match ops_install::preview_pack_skill(rt, &item) {
                    Ok(plan) => preview_paths(rt, &item, &plan, &mut answer),
                    Err(error) => {
                        step.state = PackStepState::Failed {
                            code: error.code,
                            reason: error.text(),
                        };
                    }
                }
            }
            match step.state {
                PackStepState::Planned | PackStepState::Done { .. } => {
                    if let PackStepState::Done { event_id } = step.state {
                        ids.push(event_id);
                    }
                    answer.changed.push(Change {
                        skill: step.skill,
                        ..Default::default()
                    });
                }
                PackStepState::Skipped { reason } => answer.unchanged.push(Unchanged {
                    skill: step.skill,
                    why: reason,
                }),
                PackStepState::Failed { code, reason } if answer.failed.is_none() => {
                    answer.failed = Some(Failed {
                        skill: step.skill,
                        code,
                        message: reason,
                    });
                }
                PackStepState::Failed { reason, .. } => {
                    answer.warnings.push(format!("{}: {reason}", step.skill));
                }
            }
        }
    } else {
        let item = req.single(rt)?;
        if req.dry_run {
            if let Some(source) = &item.source {
                source_note(
                    &mut answer,
                    source,
                    source.split_once('#').map(|(_, rev)| rev),
                );
            } else {
                answer.warnings.push("Source: supplied files.".into());
            }
        }
        install_one(rt, ctx, &item, &mut answer, &mut ids)?;
    }
    answer.did_change = !ids.is_empty();
    let answer = answer.finish(rt, ctx, &ids, req.detail)?;
    Ok(if rt.ports.fs.is_dry_run() {
        answer.fit(req.detail)
    } else {
        answer
    })
}

fn source_note(answer: &mut WriteAnswer, source: &str, revision: Option<&str>) {
    answer.warnings.push(format!(
        "Source: {source}. Revision: {}.",
        revision.unwrap_or("not pinned")
    ));
}

fn install_one(
    rt: &Runtime,
    ctx: &OpContext,
    item: &InstallRequest,
    answer: &mut WriteAnswer,
    ids: &mut Vec<EventId>,
) -> Result<(), CoreError> {
    let skill = item.skill.0.clone();
    let outcome = if answer.dry_run {
        match ops_install::preview_install(rt, ctx, item)? {
            ControlFlow::Break(outcome) => outcome,
            ControlFlow::Continue((plan, records)) => {
                preview_paths(rt, item, &plan, answer);
                answer.files.extend(records.into_iter().map(|path| {
                    FileChange {
                        change: if rt.ports.fs.symlink_metadata(&path).is_ok() {
                            "changed"
                        } else {
                            "added"
                        }
                        .into(),
                        path: rt.scope.display_path(&path),
                        to: None,
                    }
                }));
                answer.changed.push(Change {
                    skill,
                    ..Default::default()
                });
                return Ok(());
            }
        }
    } else {
        crate::ops::install(rt, ctx, item)?
    };
    match outcome {
        InstallOutcome::AlreadyInstalled {
            deployment_path, ..
        } => {
            answer.unchanged.push(Unchanged {
                skill,
                why: format!(
                    "already installed at {}",
                    rt.scope.display_path(&deployment_path)
                ),
            });
        }
        InstallOutcome::NeedsTrust { identity } => {
            return Err(invalid(&format!(
                "Ask the person to trust {identity}. After that set trust_confirmed, or pass --trust in the CLI."
            )))
        }
        InstallOutcome::Installed {
            event_id,
            deployment_path,
            harness_results,
            ..
        } => {
            ids.push(event_id);
            answer.changed.push(Change {
                skill,
                r#where: Some(rt.scope.display_path(&deployment_path)),
                ..Default::default()
            });
            for result in harness_results {
                if let InstallHarnessResult::Skipped { reason, .. } = result {
                    answer.warnings.push(reason);
                }
            }
        }
    }
    Ok(())
}

fn preview_paths(
    rt: &Runtime,
    item: &InstallRequest,
    plan: &InstallPlan,
    answer: &mut WriteAnswer,
) {
    let paths = plan.written_paths();
    // A pack uses the same destinations and agents for every new skill.
    if answer.files.is_empty() {
        let level = match item.scope {
            RootScope::Global => ScopeLevel::Global,
            RootScope::Project(_) => ScopeLevel::Project,
        };
        let agents: Vec<_> = rt
            .ports
            .catalog
            .facts
            .iter()
            .filter(|agent| {
                agent
                    .roots
                    .iter()
                    .filter(|root| root.level == level)
                    .any(|root| {
                        let dir = match &item.scope {
                            RootScope::Global => {
                                rt.scope.global_root_path(Path::new(&root.relative_path))
                            }
                            RootScope::Project(project) => project.0.join(&root.relative_path),
                        };
                        paths.iter().any(|p| p.parent() == Some(&dir))
                            || (plan.shared.is_some()
                                && crate::install_targets::folder_reaches_shared(
                                    rt.ports.fs.as_ref(),
                                    &agent.id,
                                    &dir,
                                    &plan.universal_root,
                                )
                                .unwrap_or(false))
                    })
            })
            .map(|agent| agent.id.as_str())
            .collect();
        if !agents.is_empty() {
            answer.warnings.push(format!(
                "Agents that read these folders: {}.",
                agents.join(", ")
            ));
        }
        for step in &plan.steps {
            if let StepAction::Skip { reason } = &step.action {
                answer.warnings.push(reason.clone());
            }
        }
    }
    answer
        .files
        .extend(paths.into_iter().map(|path| FileChange {
            change: "added".into(),
            path: rt.scope.display_path(&path),
            to: None,
        }));
}
