//! Pack actions: add, update, remove, or switch the source of the skills of
//! one pack in one call.
//! Each call plans first and returns only the plan on a dry run. A real run
//! gives the steps to the core ops (`install_batch`, `update_all`, `remove`),
//! so each skill gets its own journal event and undo, and the owner tool
//! (`npx skills`, dotagents) writes its own files. Skills of one source and
//! scope share one `npx` call (#687).
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::{
    InstallLinkMode, InstallMethod, InstallOutcome, InstallRequest, Inventory, RemoveRequest,
    UpdateRequest,
};
use crate::error::{CoreError, ErrorCode, ErrorEntry};
use crate::identity::{
    AgentId, BackingRelationship, DeploymentId, EventId, RootKind, RootScope, SkillDestination,
    SkillName,
};
use crate::install_targets::UNIVERSAL_TARGET;
use crate::ops::{OpStatus, Operation, Outcome};
use crate::pack::{self, git_url, Pack, PackKind, PackRemote, PackSkill, RemoteError};
use crate::ports::{OpContext, Runtime};

/// Input for `pack_add`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackAddRequest {
    /// Git source as `npx skills add` takes it: `owner/repo` or a git URL.
    pub source: String,
    /// Skills to install. Empty: every skill of the pack that is not
    /// installed yet, which needs git access to list them.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Branch, tag, or commit to pin the pack to.
    #[serde(default)]
    pub ref_pin: Option<String>,
    /// Agents to link, in the `skills` CLI's `--agent` spelling. Every skill
    /// also gets the shared `.agents/skills` copy that update and remove use.
    /// Empty: the shared copy only.
    #[serde(default)]
    pub harnesses: Vec<AgentId>,
    /// Install into this tracked project. Absent: the home.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Input for `pack_update`. Give `source` or `all`, not both.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackUpdateRequest {
    /// Pack source as `pack_list` reports it.
    #[serde(default)]
    pub source: Option<String>,
    /// Update every installed pack.
    #[serde(default)]
    pub all: bool,
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Input for `pack_remove`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackRemoveRequest {
    /// Pack source as `pack_list` reports it.
    pub source: String,
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Input for `pack_switch_source`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackSwitchSourceRequest {
    /// Pack source as `pack_list` reports it.
    pub source: String,
    /// Git source to install the skills from instead, usually your fork of
    /// the pack: `owner/repo` or a git URL, with `#ref` to pin a branch or tag.
    pub to: String,
    /// Only these skills of the pack. Empty: every skill of the pack.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// What one step does to one skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PackStepAction {
    /// Install the skill.
    Install,
    /// Update the skill from its source.
    Update,
    /// Remove the skill.
    Remove,
    /// Merge upstream changes into an editable local fork.
    PullUpstream,
    /// Install the skill from another source over its current copy.
    SwitchSource,
}

/// Where one step is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PackStepState {
    /// Dry run: the step would run.
    Planned,
    /// The step ran. `restore_event` with this event undoes it.
    Done {
        /// The per-skill journal event.
        event_id: EventId,
    },
    /// The step does not run.
    Skipped {
        /// Why, in one sentence.
        reason: String,
    },
    /// The step ran and failed.
    Failed {
        /// Stable code of the failure.
        code: ErrorCode,
        /// The per-skill op's message, with any child process output.
        #[schemars(extend("x-untrusted" = true))]
        reason: String,
    },
}

/// One skill in a pack action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackStep {
    /// Pack source.
    #[schemars(extend("x-untrusted" = true))]
    pub source: String,
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Global or one project.
    pub scope: RootScope,
    /// What the step does.
    pub action: PackStepAction,
    /// Where the step is.
    pub state: PackStepState,
    /// Relative paths the local fork owner must resolve after pulling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub conflicts: Vec<String>,
    /// The change that an update recorded and that left this skill as it was.
    /// One `dotagents install` can still have changed other skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchanged_by: Option<EventId>,
}

/// Result of `pack_add`, `pack_update`, and `pack_remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackActionReport {
    /// The call changed nothing.
    pub dry_run: bool,
    /// One step per skill.
    pub steps: Vec<PackStep>,
    /// One line for a person or agent.
    pub summary: String,
}

impl Outcome for PackActionReport {
    fn status(&self) -> OpStatus {
        if self.errors().is_empty() {
            OpStatus::Ok
        } else {
            OpStatus::Partial
        }
    }

    fn errors(&self) -> Vec<ErrorEntry> {
        self.steps
            .iter()
            .filter_map(|step| match &step.state {
                PackStepState::Failed { code, reason } => Some(ErrorEntry {
                    busy: None,
                    code: *code,
                    message: "A pack step failed.".into(),
                    path: None,
                    detail: Some(format!("{}: {reason}", step.skill)),
                }),
                _ => None,
            })
            .collect()
    }
}

/// Installs the skills of one git pack with `npx skills add`.
pub fn pack_add(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackAddRequest,
    remote: Option<&dyn PackRemote>,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackAdd, ctx, || {
        crate::install_tools::require_node(rt)?;
        let scope = match &req.project_path {
            Some(path) => pack::selected_scopes(rt, Some(path))?.remove(0).0,
            None => RootScope::Global,
        };
        let (names, subagents) = if req.skills.is_empty() {
            upstream_skills(req, remote, ctx)?
        } else {
            (req.skills.iter().cloned().collect(), Vec::new())
        };
        let inventory = pack::scan(rt, ctx)?;
        let mut steps: Vec<PackStep> = names
            .into_iter()
            .map(|name| {
                let installed = inventory.skills.iter().any(|skill| {
                    skill.name.0 == name && skill.deployments.iter().any(|d| d.root.scope == scope)
                });
                PackStep {
                    unchanged_by: None,
                    conflicts: Vec::new(),
                    source: req.source.clone(),
                    state: planned_or_skipped(
                        installed.then(|| "already installed here".to_string()),
                    ),
                    skill: name,
                    scope: scope.clone(),
                    action: PackStepAction::Install,
                }
            })
            .collect();
        let harnesses: Vec<AgentId> = std::iter::once(AgentId::from(UNIVERSAL_TARGET))
            .chain(req.harnesses.iter().cloned())
            .collect();
        let source = match &req.ref_pin {
            Some(git_ref) => format!("{}#{git_ref}", req.source),
            None => req.source.clone(),
        };
        if !req.dry_run {
            install_planned(rt, ctx, &mut steps, &harnesses, &source);
        }
        let mut report = action_report(req.dry_run, PackStepAction::Install, steps);
        if let Some(note) = pack::subagents_note(&subagents) {
            report.summary = format!("{} The pack {note}.", report.summary);
        }
        Ok(report)
    })
}

/// Updates installed packs through their owner tools without a step limit.
/// Skips skills with local edits, which an update would overwrite.
pub fn pack_update(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackUpdateRequest,
) -> Result<PackActionReport, CoreError> {
    pack_update_with_limit(rt, ctx, req, false)
}

/// Updates packs from the CLI or MCP, refusing plans over the shared batch
/// limit across all scopes before any owner tool runs, including on dry runs.
pub fn pack_update_bounded(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackUpdateRequest,
) -> Result<PackActionReport, CoreError> {
    pack_update_with_limit(rt, ctx, req, true)
}

fn pack_update_with_limit(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackUpdateRequest,
    bounded: bool,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackUpdate, ctx, || {
        let source = match (&req.source, req.all) {
            (Some(source), false) => Some(source.as_str()),
            (None, true) => None,
            _ => {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "give one pack source or all, not both or neither",
                ))
            }
        };
        let (report, _) = pack::build(rt, ctx, req.project_path.as_deref(), source, None, false)?;
        if let (Some(source), true) = (source, report.packs.is_empty()) {
            return Err(pack::no_pack(source));
        }
        let mut steps = Vec::new();
        let mut methods = Vec::new();
        let mut forks = Vec::new();
        for pack in &report.packs {
            for skill in &pack.skills {
                if skill.forked {
                    forks.push(step(pack, skill, PackStepAction::PullUpstream, None));
                    continue;
                }
                let skip = match pack.kind {
                    PackKind::Plugin => Some(format!(
                        "a plugin; the agent updates it with {}",
                        pack.update_commands.join(" or ")
                    )),
                    PackKind::Npm => Some(format!(
                        "comes from the npm package {}; update the package, then run npx skills sync",
                        pack.source
                    )),
                    PackKind::SkillsSh => edited_reason(skill)
                        .or_else(|| parked_reason(rt, skill))
                        .or_else(|| no_shared_copy_reason(rt, skill)),
                    PackKind::Dotagents => {
                        edited_reason(skill).or_else(|| parked_reason(rt, skill))
                    }
                };
                steps.push(step(pack, skill, PackStepAction::Update, skip));
                methods.push(match pack.kind {
                    PackKind::Dotagents => InstallMethod::Dotagents,
                    _ => InstallMethod::SkillsSh,
                });
            }
        }
        if bounded {
            crate::ops::check_batch_size(
                steps.iter().filter(|step| step.state == PackStepState::Planned).count() + forks.len(),
            )?;
        }
        require_node_for(rt, &steps)?;
        if !req.dry_run {
            update_by_scope(rt, ctx, &mut steps, &methods);
            for step in &mut forks {
                pull_fork_step(rt, ctx, step);
            }
        }
        steps.extend(forks);
        let conflicts: usize = steps.iter().map(|step| step.conflicts.len()).sum();
        let mut report = action_report(req.dry_run, PackStepAction::Update, steps);
        if conflicts > 0 {
            use std::fmt::Write as _;
            let count = pack::plural(conflicts, "conflict");
            let _ = write!(report.summary, " Resolve {count} in the local forks.");
        }
        Ok(report)
    })
}

fn pull_fork_step(rt: &Runtime, ctx: &OpContext, step: &mut PackStep) {
    let request = crate::ops_fork::ForkRequest {
        skill: SkillName(step.skill.clone()),
        deployment_id: None,
    };
    let pull = ctx
        .checkpoint()
        .and_then(|()| crate::ops_fork::pull_upstream(rt, ctx, &request));
    step.state = match pull {
        Ok(pull) => {
            step.conflicts = pull.conflicts;
            match pull.event_id {
                Some(event_id) => PackStepState::Done { event_id },
                None => PackStepState::Skipped {
                    reason: "the fork already has the latest upstream".into(),
                },
            }
        }
        Err(error) => cancelled_or_failed(&error),
    };
}

/// Removes every skill of one pack through its owner tool. Skips skills with
/// local edits: the owner tool deletes the folder, so they would be lost.
pub fn pack_remove(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackRemoveRequest,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackRemove, ctx, || {
        let (report, inventory) = pack::build(
            rt,
            ctx,
            req.project_path.as_deref(),
            Some(&req.source),
            None,
            false,
        )?;
        if report.packs.is_empty() {
            return Err(pack::no_pack(&req.source));
        }
        let mut steps = Vec::new();
        let mut targets = Vec::new();
        for pack in &report.packs {
            for skill in &pack.skills {
                let target = removable(&inventory, skill);
                let skip = match (pack.kind, &target) {
                    _ if skill.forked => Some("a local fork; un-fork it before removing it with the pack".into()),
                    (PackKind::Plugin, _) => Some("a plugin; remove it in the agent".to_string()),
                    (PackKind::Npm, _) => Some(format!(
                        "comes from the npm package {}; remove the package, then run npx skills sync",
                        pack.source
                    )),
                    (_, None) => Some("no copy in .agents/skills to remove".to_string()),
                    (_, Some(_)) => edited_reason(skill),
                };
                steps.push(step(pack, skill, PackStepAction::Remove, skip));
                targets.push(target);
            }
        }
        require_node_for(rt, &steps)?;
        if !req.dry_run {
            run_each(ctx, &mut steps, |index, _| {
                let deployment_id = targets[index].clone().ok_or_else(|| {
                    CoreError::new(ErrorCode::Incomplete, "planned remove has no target")
                })?;
                crate::ops::remove(rt, ctx, &RemoveRequest { deployment_id })
                    .map(|outcome| outcome.event_id)
            });
        }
        Ok(action_report(req.dry_run, PackStepAction::Remove, steps))
    })
}

/// Moves the skills of one skills.sh pack to another git source, such as
/// the user's fork. Each skill runs `npx skills add <to> --skill <name>`
/// over its copy, which moves its lock row to `to`; undo one with its
/// event. The old source is recorded as the pack's original, so a remote
/// `pack_show` of `to` compares the two. Skips skills with local edits,
/// which the new copy would overwrite.
pub fn pack_switch_source(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackSwitchSourceRequest,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackSwitchSource, ctx, || {
        let base = req.to.split_once('#').map_or(req.to.as_str(), |(base, _)| base);
        if git_url(base).is_none() {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("give the new source {} as owner/repo or a git URL", req.to),
            ));
        }
        if crate::pack_original::same_source(&req.to, &req.source) {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("the pack already comes from {}", req.to),
            ));
        }
        let (report, inventory) = pack::build(
            rt,
            ctx,
            req.project_path.as_deref(),
            Some(&req.source),
            None,
            false,
        )?;
        if report.packs.is_empty() {
            return Err(pack::no_pack(&req.source));
        }
        let unknown: Vec<&str> = req
            .skills
            .iter()
            .filter(|name| {
                !report
                    .packs
                    .iter()
                    .any(|pack| pack.skills.iter().any(|skill| &&skill.name == name))
            })
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            return Err(CoreError::new(
                ErrorCode::NotFound,
                format!(
                    "{} has no installed skill named {}",
                    req.source,
                    unknown.join(", ")
                ),
            ));
        }
        let mut steps = Vec::new();
        // Each step's original, with its own pack's pin: one source can be
        // pinned differently in the home and in each project.
        let mut origins = Vec::new();
        for pack in &report.packs {
            let origin = match &pack.ref_pin {
                Some(git_ref) => format!("{}#{git_ref}", pack.source),
                None => pack.source.clone(),
            };
            for skill in &pack.skills {
                if !req.skills.is_empty() && !req.skills.contains(&skill.name) {
                    continue;
                }
                let skip = match pack.kind {
                    _ if skill.forked => Some("a local fork; un-fork it before moving it with the pack".into()),
                    PackKind::SkillsSh if removable(&inventory, skill).is_none() => {
                        Some("no copy in .agents/skills to switch".to_string())
                    }
                    PackKind::SkillsSh => edited_reason(skill),
                    PackKind::Dotagents => Some(
                        "installed by dotagents, which keeps the source in agents.toml; change it there"
                            .to_string(),
                    ),
                    PackKind::Plugin => Some("a plugin; the agent picks its source".to_string()),
                    PackKind::Npm => Some(format!(
                        "comes from the npm package {}; change the package instead",
                        pack.source
                    )),
                };
                steps.push(step(pack, skill, PackStepAction::SwitchSource, skip));
                origins.push(origin.clone());
            }
        }
        require_node_for(rt, &steps)?;
        let moves: Vec<crate::pack_original::Move<'_>> = steps
            .iter()
            .zip(&origins)
            .filter(|(s, _)| s.state == PackStepState::Planned)
            .map(|(s, from)| crate::pack_original::Move {
                scope: &s.scope,
                skill: &s.skill,
                from,
            })
            .collect();
        let mut all_back = false;
        if !req.dry_run && !moves.is_empty() {
            // Recorded first, so a skill never sits on `to` without its
            // original. A record whose skill did not move stays stale: it
            // counts only while the lock row names `to`.
            all_back = crate::pack_original::record_moves(rt, &req.to, &moves)?;
        }
        drop(moves);
        if !req.dry_run {
            run_each(ctx, &mut steps, |_, step| {
                let request = UpdateRequest {
                    skill: SkillName(step.skill.clone()),
                    method: InstallMethod::SkillsSh,
                    scope: step.scope.clone(),
                    files: Vec::new(),
                    source: Some(step.source.clone()),
                    ref_pin: None,
                    expected_folders: None,
                };
                crate::ops_update::update_from_source(rt, ctx, &request, &req.to)
                    .map(|outcome| outcome.event_id)
            });
        }
        let mut moved_from: Vec<&str> = steps
            .iter()
            .zip(&origins)
            .filter(|(s, _)| matches!(s.state, PackStepState::Done { .. }))
            .map(|(_, from)| from.as_str())
            .collect();
        moved_from.dedup();
        let moved = !moved_from.is_empty();
        let from = moved_from.join(" and ");
        let mut report = action_report(req.dry_run, PackStepAction::SwitchSource, steps);
        if moved && all_back {
            report.summary = format!(
                "{} {} was their original, so they show no original now.",
                report.summary, req.to
            );
        } else if moved {
            report.summary = format!(
                "{} {from} stays recorded as their original; pack show {} --remote compares the two.",
                report.summary, req.to
            );
        }
        Ok(report)
    })
}

/// Every planned update or remove step runs `npx`: plugin and npm packs are
/// already skipped. Fails once, before the plan is shown, when Node is missing.
fn require_node_for(rt: &Runtime, steps: &[PackStep]) -> Result<(), CoreError> {
    if steps
        .iter()
        .any(|step| step.state == PackStepState::Planned)
    {
        crate::install_tools::require_node(rt)?;
    }
    Ok(())
}

fn upstream_skills(
    req: &PackAddRequest,
    remote: Option<&dyn PackRemote>,
    ctx: &OpContext,
) -> Result<(BTreeSet<String>, Vec<String>), CoreError> {
    let remote = remote.ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "name the skills to add: this surface has no git access to list them",
        )
    })?;
    let url = git_url(&req.source).ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "cannot list the skills of {}; name them, or give owner/repo or a git URL",
                req.source
            ),
        )
    })?;
    let upstream = remote
        .fetch(&url, req.ref_pin.as_deref(), ctx.cancel.as_ref())
        .map_err(|err| match err {
            RemoteError::GitMissing => CoreError::new(ErrorCode::Unsupported, err.text(&url)),
            RemoteError::NoAccess => CoreError::new(ErrorCode::Io, err.text(&req.source)),
            RemoteError::Failed(_) => CoreError::new(ErrorCode::Io, err.text(&url)),
        })?;
    if upstream.skills.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!("{} has no SKILL.md at {}", req.source, upstream.commit),
        ));
    }
    let names = upstream
        .skills
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    Ok((names, upstream.subagents))
}

fn removable(inventory: &Inventory, skill: &PackSkill) -> Option<DeploymentId> {
    inventory
        .skills
        .iter()
        .filter(|found| found.name.0 == skill.name)
        .flat_map(|found| &found.deployments)
        .find(|d| {
            d.root.scope == skill.scope
                && d.root.kind == RootKind::Universal
                && d.backing == BackingRelationship::Canonical
                && d.owner_kind.is_mutable()
        })
        .map(|d| d.id.clone())
}

fn edited_reason(skill: &PackSkill) -> Option<String> {
    (skill.edited == Some(true))
        .then(|| "has local edits, which the owner tool would overwrite or delete".to_string())
}

/// Update leaves a parked skill alone, so the step is skipped, not failed.
fn parked_reason(rt: &Runtime, skill: &PackSkill) -> Option<String> {
    crate::ops_update::is_parked(rt, &SkillName(skill.name.clone()), &skill.scope)
        .then(|| "parked, so Update leaves it alone; turn it on first".to_string())
}

/// `npx skills update` updates only the shared folder, so a skill without
/// one is skipped, not failed.
fn no_shared_copy_reason(rt: &Runtime, skill: &PackSkill) -> Option<String> {
    crate::ops_update::has_no_shared_copy(rt, &SkillName(skill.name.clone()), &skill.scope).then(
        || {
            "no shared copy in .agents/skills (turned off for an agent, split, or deleted), and npx skills updates only that copy".to_string()
        },
    )
}

fn planned_or_skipped(skip: Option<String>) -> PackStepState {
    skip.map_or(PackStepState::Planned, |reason| PackStepState::Skipped {
        reason,
    })
}

fn step(pack: &Pack, skill: &PackSkill, action: PackStepAction, skip: Option<String>) -> PackStep {
    PackStep {
        conflicts: Vec::new(),
        unchanged_by: None,
        source: pack.source.clone(),
        skill: skill.name.clone(),
        scope: skill.scope.clone(),
        action,
        state: planned_or_skipped(skip),
    }
}

/// Runs each planned step in order, with its index in `steps`. After a
/// cancel, the rest are skipped.
fn run_each(
    ctx: &OpContext,
    steps: &mut [PackStep],
    mut run: impl FnMut(usize, &PackStep) -> Result<EventId, CoreError>,
) {
    for (index, step) in steps.iter_mut().enumerate() {
        if step.state != PackStepState::Planned {
            continue;
        }
        step.state = match ctx.checkpoint().and_then(|()| run(index, step)) {
            Ok(event_id) => PackStepState::Done { event_id },
            Err(err) => cancelled_or_failed(&err),
        };
    }
}

/// Installs every planned step through [`crate::ops::install_batch`], so the
/// pack's source is fetched once per scope (#687). Each skill still gets its
/// own journal event.
fn install_planned(
    rt: &Runtime,
    ctx: &OpContext,
    steps: &mut [PackStep],
    harnesses: &[AgentId],
    source: &str,
) {
    if let Err(err) = ctx.checkpoint() {
        for step in steps.iter_mut() {
            if step.state == PackStepState::Planned {
                step.state = cancelled_or_failed(&err);
            }
        }
        return;
    }
    let planned: Vec<usize> = (0..steps.len())
        .filter(|&i| steps[i].state == PackStepState::Planned)
        .collect();
    let requests: Vec<InstallRequest> = planned
        .iter()
        .map(|&i| InstallRequest {
            skill: SkillName(steps[i].skill.clone()),
            method: InstallMethod::SkillsSh,
            scope: steps[i].scope.clone(),
            harnesses: harnesses.to_vec(),
            link_mode: InstallLinkMode::Link,
            destination: SkillDestination::Universal,
            files: Vec::new(),
            source: Some(source.to_string()),
            trust_identity: None,
            trust_confirmed: false,
            save_as_preference: false,
        })
        .collect();
    let outcomes = crate::ops::install_batch(rt, ctx, &requests);
    for (&i, outcome) in planned.iter().zip(outcomes) {
        steps[i].state = match outcome {
            Ok(InstallOutcome::Installed { event_id, .. }) => PackStepState::Done { event_id },
            Ok(InstallOutcome::AlreadyInstalled { .. }) => PackStepState::Skipped {
                reason: "already installed".to_string(),
            },
            Ok(InstallOutcome::NeedsTrust { identity }) => PackStepState::Failed {
                code: ErrorCode::InvalidRequest,
                reason: format!("{identity} is not trusted yet"),
            },
            Err(err) => cancelled_or_failed(&err),
        };
    }
}

/// A step's state after `err`: skipped when the run was cancelled, failed
/// otherwise.
fn cancelled_or_failed(err: &CoreError) -> PackStepState {
    if err.code == ErrorCode::Cancelled {
        PackStepState::Skipped {
            reason: "cancelled".to_string(),
        }
    } else {
        PackStepState::Failed {
            code: err.code,
            reason: err.text(),
        }
    }
}

/// Runs one update batch per scope, keeping results tied to their requested
/// step when two owner tools claim the same skill name.
fn update_by_scope(
    rt: &Runtime,
    ctx: &OpContext,
    steps: &mut [PackStep],
    methods: &[InstallMethod],
) {
    let mut by_scope: BTreeMap<RootScope, Vec<usize>> = BTreeMap::new();
    for (index, step) in steps.iter().enumerate() {
        if step.state == PackStepState::Planned {
            by_scope.entry(step.scope.clone()).or_default().push(index);
        }
    }
    for indexes in by_scope.into_values() {
        let requests: Vec<UpdateRequest> = indexes
            .iter()
            .map(|&i| UpdateRequest {
                skill: SkillName(steps[i].skill.clone()),
                method: methods[i],
                scope: steps[i].scope.clone(),
                files: Vec::new(),
                source: Some(steps[i].source.clone()),
                ref_pin: None,
                expected_folders: None,
            })
            .collect();
        let batch = crate::ops_update::update_all_with_request_index(
            rt,
            ctx,
            &requests,
            |index, result| {
                let step = &mut steps[indexes[index]];
                step.state = match result {
                    Ok(done) if done.tree_hash_before == done.tree_hash_after => {
                        step.unchanged_by = Some(done.event_id.clone());
                        PackStepState::Skipped {
                            reason: "already up to date".to_string(),
                        }
                    }
                    Ok(done) => PackStepState::Done {
                        event_id: done.event_id.clone(),
                    },
                    Err(err) => PackStepState::Failed {
                        code: err.code,
                        reason: err.text(),
                    },
                };
            },
        );
        for i in indexes {
            if let Err(err) = &batch {
                steps[i].state = PackStepState::Failed {
                    code: err.code,
                    reason: err.text(),
                };
            } else if steps[i].state == PackStepState::Planned {
                steps[i].state = PackStepState::Skipped {
                    reason: "cancelled".to_string(),
                };
            }
        }
    }
}

pub(crate) fn action_report(
    dry_run: bool,
    action: PackStepAction,
    steps: Vec<PackStep>,
) -> PackActionReport {
    let count = |want: fn(&PackStepState) -> bool| steps.iter().filter(|s| want(&s.state)).count();
    let planned = count(|s| matches!(s, PackStepState::Planned));
    let done = count(|s| matches!(s, PackStepState::Done { .. }));
    let skipped = count(|s| matches!(s, PackStepState::Skipped { .. }));
    let failed = count(|s| matches!(s, PackStepState::Failed { .. }));
    let (verb, past) = match action {
        PackStepAction::Install => ("install", "Installed"),
        PackStepAction::Update => ("update", "Updated"),
        PackStepAction::PullUpstream => ("pull", "Pulled"),
        PackStepAction::Remove => ("remove", "Removed"),
        PackStepAction::SwitchSource => ("switch", "Switched"),
    };
    let summary = if dry_run {
        format!(
            "Would {verb} {}; {skipped} skipped.",
            pack::plural(planned, "skill")
        )
    } else {
        format!(
            "{past} {}; {skipped} skipped; {failed} failed.",
            pack::plural(done, "skill")
        )
    };
    PackActionReport {
        dry_run,
        steps,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use crate::pack::git_url;

    #[test]
    fn git_url_expands_github_shorthand_and_keeps_urls_or_refuses_local_paths() {
        assert_eq!(
            git_url("owner/repo").as_deref(),
            Some("https://github.com/owner/repo.git")
        );
        assert_eq!(
            git_url("https://gitlab.example.com/a/b.git").as_deref(),
            Some("https://gitlab.example.com/a/b.git")
        );
        assert_eq!(
            git_url("git@github.com:o/r.git").as_deref(),
            Some("git@github.com:o/r.git")
        );
        assert_eq!(git_url("./local/pack"), None);
        assert_eq!(git_url("/abs/pack"), None);
        assert_eq!(git_url("a/b/c"), None);
    }
}
