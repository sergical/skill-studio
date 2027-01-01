//! The schema 2 writes for one agent, `turn_off` and `turn_on`, and
//! `set_mode` (docs/spec-agent-surface.md, rules 4 to 6). They answer with
//! the same [`WriteAnswer`] and undo handle as `park`.
//!
//! A write for one agent never widens: when the copy that agent reads is
//! also read by another agent and Skill Studio cannot keep that agent as it
//! is, the call refuses before anything changes. `ops_agent_off` decides how a
//! copy goes off.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::AnswerDetail;
use crate::agent::where_label::ProjectNames;
use crate::agent::writes::{parked_label, Change, Failed, Left, Unchanged, WriteAnswer};
use crate::dto::{
    AgentOffRequest, DeploymentDto, InstalledSkillDto, Inventory, OpenSessions, ScanRequest,
    UnparkRequest,
};
use crate::error::{CoreError, ErrorCode, FixCall};
use crate::frontmatter::InvocationPolicy;
use crate::harness::HarnessFacts;
use crate::identity::{
    AgentId, BackingRelationship, DeploymentId, EventId, RootKind, RootScope, SkillName,
};
use crate::ops::{self, MAX_BATCH_ITEMS};
use crate::ops_agent_off::{
    app_only_refusal, copies_in_repo, is_in_repo, is_link, off_by_project, parks_own_copy,
};
use crate::ops_agent_switch::{exception_notes, plugin_refusal, Switch, SwitchPlan};
use crate::ops_invocation::InvocationRequest;
use crate::ops_skill_links::{agent_loads_copy, plugin_is_off};
use crate::ports::{OpContext, Runtime};

/// Input of `turn_off` and `turn_on`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentWriteRequest {
    /// Skill names, or copy refs from `skill`, up to 100. Every one is
    /// checked before anything changes.
    pub skills: Vec<String>,
    /// One agent, such as `codex` or `claude-code`.
    pub agent: String,
    /// Absolute repo path. Changes only that repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<std::path::PathBuf>,
    /// Confirm a tracked or possibly shared repo setting.
    #[serde(default)]
    pub confirm_shared: bool,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
}

/// How a skill starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillMode {
    /// Only when the person or another skill names it.
    Manual,
    /// The model may also start it on its own.
    Auto,
}

impl SkillMode {
    fn policy(self) -> InvocationPolicy {
        match self {
            Self::Manual => InvocationPolicy::UserOnly,
            Self::Auto => InvocationPolicy::Both,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}

/// Input of `set_mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetModeRequest {
    /// Skill names, or copy refs from `skill`, up to 100.
    pub skills: Vec<String>,
    /// `manual` or `auto`.
    pub mode: SkillMode,
    /// Only the copy this agent reads. Omit for every copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
}

/// One change a call will make, checked before any is made.
pub(crate) enum Step {
    /// Turn `copy` off for `agent`, the way `ops_agent_off` decides.
    TurnOff { copy: DeploymentId, agent: AgentId },
    /// Change only the agent's setting, without parking or splitting.
    Switch { switch: Switch, off: bool },
    /// Turn a copy parked from `agent`'s folder back on.
    Unpark { copy: DeploymentId },
    /// Leave a copy as it is, and say why.
    Leave { skill: SkillName, why: String },
    /// Set the mode of every copy, or of `only`.
    Mode {
        skill: SkillName,
        mode: SkillMode,
        only: Option<DeploymentId>,
    },
    /// Repair what `fix_skill` can repair in a skill.
    Fix {
        skill: SkillName,
        only: Option<DeploymentId>,
    },
    /// Give each agent in `agents` its own copy of the shared `copy`.
    Split {
        copy: DeploymentId,
        agents: Vec<AgentId>,
    },
    /// Set a skill's review date, or clear it with `None`.
    Review {
        skill: SkillName,
        date: Option<String>,
    },
}

/// What a call does to one target.
pub(crate) enum Plan {
    Steps(Vec<(Step, Change)>),
    Unchanged(String),
    /// Nothing to run; the skill goes in `left` with this reason.
    Left(String),
}

/// The scan and each target's skill, and the copy when the target was a
/// ref or full id.
pub(crate) struct Targets {
    pub(crate) inventory: Inventory,
    pub(crate) items: Vec<(SkillName, Option<DeploymentId>)>,
    /// The links in every skills folder, read once per call on first use.
    pub(crate) links: std::cell::OnceCell<Vec<FolderLink>>,
}

impl Targets {
    /// The targets of a call that names one copy.
    pub(crate) fn of(inventory: Inventory) -> Self {
        Self {
            inventory,
            items: Vec::new(),
            links: std::cell::OnceCell::new(),
        }
    }

    fn links(&self, rt: &Runtime) -> &[FolderLink] {
        self.links.get_or_init(|| folder_links(rt))
    }
}

/// A link in a skills folder an agent reads.
pub(crate) struct FolderLink {
    scope: RootScope,
    kind: RootKind,
    name: String,
    /// The files the link reaches, `None` when it dangles.
    reaches: Option<std::path::PathBuf>,
    /// Where the link points, with its folder resolved, so a dangling link
    /// can be matched to the path that would bring it back to life.
    points_at: Option<std::path::PathBuf>,
}

/// Every link in every skills folder an agent reads. A link under another
/// name than its target is a skill of its own, which a scan of one skill
/// does not list.
fn folder_links(rt: &Runtime) -> Vec<FolderLink> {
    let fs = rt.ports.fs.as_ref();
    let mut links = Vec::new();
    for (scope, kind, folder) in ops::skills_folders(rt) {
        let Ok(entries) = fs.read_dir(&folder) else {
            continue;
        };
        for entry in entries {
            if entry.kind != crate::ports::FileKind::Symlink {
                continue;
            }
            let path = folder.join(&entry.name);
            let points_at = fs.read_link(&path).ok().and_then(|text| {
                let literal = folder.join(text);
                let dir = fs.canonicalize(literal.parent()?).ok()?;
                Some(dir.join(literal.file_name()?))
            });
            links.push(FolderLink {
                scope: scope.clone(),
                kind: kind.clone(),
                name: entry.name,
                reaches: fs.canonicalize(&path).ok(),
                points_at,
            });
        }
    }
    links
}

pub(crate) fn resolve_targets(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &[String],
) -> Result<Targets, CoreError> {
    resolve_targets_or(rt, ctx, targets, |_, _| false)
}

/// [`resolve_targets`], also taking a name that is not installed when
/// `known` says the write can still act on it.
pub(crate) fn resolve_targets_or(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &[String],
    known: impl Fn(&Inventory, &str) -> bool,
) -> Result<Targets, CoreError> {
    // Link outside installs into split folders before any reader-dependent
    // plan (turn_off, set_mode, split, …) so Claude Code is not skipped.
    // Folder IO failures are warnings inside `reconcile`, not hard errors.
    crate::ops_materialize::reconcile(rt, ctx)?;
    if targets.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Pass at least one skill name.",
        ));
    }
    if targets.len() > MAX_BATCH_ITEMS {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!("Pass at most {MAX_BATCH_ITEMS} skills."),
        ));
    }
    let is_copy = |target: &str| {
        crate::agent::copy_ref::looks_like_copy_ref(target)
            || target.starts_with(DeploymentId::PREFIX)
    };
    let names = if targets.iter().any(|target| is_copy(target.trim())) {
        Vec::new()
    } else {
        targets
            .iter()
            .map(|t| SkillName(t.trim().to_owned()))
            .collect()
    };
    let inventory = ops::scan(
        rt,
        ctx,
        &ScanRequest {
            skills: names,
            timings: false,
            ..Default::default()
        },
    )?;
    let mut items = Vec::new();
    for target in targets {
        let target = target.trim();
        if inventory.skills.iter().any(|skill| skill.name.0 == target) {
            items.push((SkillName(target.to_owned()), None));
        } else if is_copy(target) {
            let (skill, copy) = crate::agent::copy_ref::resolve_copy(&inventory, target)?;
            items.push((skill.name.clone(), Some(copy.id.clone())));
        } else if known(&inventory, target) {
            items.push((SkillName(target.to_owned()), None));
        } else {
            return Err(crate::missing_skill::missing_skill(rt, ctx, target));
        }
    }
    Ok(Targets {
        inventory,
        items,
        links: std::cell::OnceCell::new(),
    })
}

fn agent_facts<'a>(rt: &'a Runtime, agent: &str) -> Result<(AgentId, &'a HarnessFacts), CoreError> {
    let id = AgentId::parse_harness(agent.trim())?;
    let facts = rt.ports.catalog.get(&id).ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!("Skill Studio does not know an agent named {agent}."),
        )
    })?;
    Ok((id, facts))
}

pub(crate) fn label(rt: &Runtime, agent: &AgentId) -> String {
    rt.ports
        .catalog
        .get(agent)
        .map_or_else(|| agent.to_string(), |facts| facts.display_name.clone())
}

pub(crate) fn skill_in<'a>(
    inventory: &'a Inventory,
    name: &SkillName,
) -> Result<&'a InstalledSkillDto, CoreError> {
    inventory
        .skills
        .iter()
        .find(|skill| skill.name == *name)
        .ok_or_else(|| inventory.missing_target(format_args!("skill named {}", name.0)))
}

/// The live copies `agent` loads, limited to `only` when the target was a
/// copy.
fn loaded<'a>(
    skill: &'a InstalledSkillDto,
    facts: &HarnessFacts,
    only: Option<&DeploymentId>,
) -> Vec<&'a DeploymentDto> {
    skill
        .deployments
        .iter()
        .filter(|copy| copy.root.kind != RootKind::Parked)
        .filter(|copy| only.is_none_or(|id| *id == copy.id))
        .filter(|copy| agent_loads_copy(copy, facts))
        .collect()
}

/// The folder whose files `copy` is: a link's target, or the copy itself.
pub(crate) fn physical(copy: &DeploymentDto) -> &std::path::Path {
    copy.resolved_path.as_deref().unwrap_or(&copy.path)
}

/// Whether the agent of `facts` loads the files of `copy`, directly or
/// through a link, with no setting of its own turning it off there.
pub(crate) fn loads_files_of(
    skill: &InstalledSkillDto,
    copy: &DeploymentDto,
    facts: &HarnessFacts,
) -> bool {
    skill.deployments.iter().any(|other| {
        other.root.kind != RootKind::Parked
            && physical(other) == physical(copy)
            && agent_loads_copy(other, facts)
    })
}

/// The other agents that load the files of `copy`, directly or through a
/// link to them under any name, in any skills folder.
///
/// A link under another name is its own skill in the inventory, so this
/// walks every skill: looking only at `skill` would miss the target's
/// reader when the alias side is the one being changed. A reader that has
/// the skill off (a deny, a parked copy, a `disabled_readers` row) does not
/// count; `deployment_visible_to` alone would still refuse a write the
/// other agent does not load.
fn other_readers(
    rt: &Runtime,
    targets: &Targets,
    _skill: &InstalledSkillDto,
    copy: &DeploymentDto,
    agent: &AgentId,
) -> Vec<AgentId> {
    let fs = rt.ports.fs.as_ref();
    let files = fs.canonicalize(physical(copy)).ok();
    // Deployments already in this scan that share the files. A filtered
    // scan (one skill name) may omit the target's own skill when the
    // caller named the alias, so this alone is not enough.
    let same_files: Vec<&DeploymentDto> = targets
        .inventory
        .skills
        .iter()
        .flat_map(|s| s.deployments.iter())
        .filter(|other| {
            other.root.kind != RootKind::Parked
                && files
                    .as_ref()
                    .is_some_and(|f| fs.canonicalize(physical(other)).ok().as_ref() == Some(f))
        })
        .collect();
    let covered = |kind: &RootKind, scope: &RootScope| {
        same_files
            .iter()
            .any(|other| other.root.kind == *kind && other.root.scope == *scope)
    };
    // Real skill folders on disk that hold these files. Catches the
    // target agent when the scan only loaded the alias skill.
    let owners: Vec<DeploymentDto> = files
        .as_ref()
        .map(|files| {
            ops::skills_folders(rt)
                .into_iter()
                .filter_map(|(scope, kind, folder)| {
                    if covered(&kind, &scope) {
                        return None;
                    }
                    let parent = fs.canonicalize(&folder).ok()?;
                    if files.parent() != Some(parent.as_path()) {
                        return None;
                    }
                    let entry = folder.join(files.file_name()?);
                    let meta = fs.symlink_metadata(&entry).ok()?;
                    (meta.kind == crate::ports::FileKind::Dir).then(|| copy_in(copy, kind, &scope))
                })
                .collect()
        })
        .unwrap_or_default();
    // Links that reach these files but are not yet a deployment in the
    // inventory (for example a dangling alias that would come back to
    // life) still count when that agent would load them.
    let aliases: Vec<DeploymentDto> = targets
        .links(rt)
        .iter()
        .filter(|link| files.is_some() && link.reaches == files)
        .filter(|link| !covered(&link.kind, &link.scope))
        .map(|link| copy_in(copy, link.kind.clone(), &link.scope))
        .collect();
    rt.ports
        .catalog
        .facts
        .iter()
        .filter(|facts| {
            facts.id != *agent
                && (same_files
                    .iter()
                    .any(|other| agent_loads_copy(other, facts))
                    || owners.iter().any(|owner| agent_loads_copy(owner, facts))
                    || aliases.iter().any(|alias| agent_loads_copy(alias, facts)))
        })
        .map(|facts| facts.id.clone())
        .collect()
}

/// `copy` as if it stood in the skills folder of `kind` at `scope`.
fn copy_in(copy: &DeploymentDto, kind: RootKind, scope: &RootScope) -> DeploymentDto {
    let mut moved = copy.clone();
    moved.harness = kind.owner().cloned();
    moved.root.kind = kind;
    moved.root.scope = scope.clone();
    moved
}

/// The agents other than `agent` that load any live copy of `skill`.
fn keepers(rt: &Runtime, skill: &InstalledSkillDto, agent: &AgentId) -> Vec<String> {
    rt.ports
        .catalog
        .facts
        .iter()
        .filter(|facts| facts.id != *agent)
        .filter(|facts| {
            skill
                .deployments
                .iter()
                .any(|copy| copy.root.kind != RootKind::Parked && agent_loads_copy(copy, facts))
        })
        .map(|facts| facts.id.to_string())
        .collect()
}

/// Refuses to park `copy`, in the folder of `agent`, when other agents read
/// it too.
pub(crate) fn refuse_shared_park(
    rt: &Runtime,
    targets: &Targets,
    skill: &InstalledSkillDto,
    copy: &DeploymentDto,
    agent: &AgentId,
) -> Result<(), CoreError> {
    let others = other_readers(rt, targets, skill, copy, agent);
    if others.is_empty() {
        return Ok(());
    }
    let place = ProjectNames::for_inventory(&targets.inventory).copy_label(copy);
    Err(shared_with(rt, &others, &place, agent))
}

fn shared_with(rt: &Runtime, others: &[AgentId], copy: &str, agent: &AgentId) -> CoreError {
    let names: Vec<String> = others.iter().map(|other| label(rt, other)).collect();
    CoreError::new(
        ErrorCode::Unsupported,
        format!(
            "{} also read the copy at {copy}, so changing it for {} alone would change it for them too.",
            names.join(", "),
            label(rt, agent)
        ),
    )
}

/// Whether `copy` is the real copy in the shared folder, which `split` replaces.
pub fn is_shared_folder_copy(copy: &DeploymentDto) -> bool {
    copy.root.kind == RootKind::Universal
        && copy.backing == BackingRelationship::Canonical
        && !copy.is_symlink
}

fn plan_turn_off(
    rt: &Runtime,
    targets: &Targets,
    names: &ProjectNames,
    (name, only): &(SkillName, Option<DeploymentId>),
    agent: &AgentId,
    facts: &HarnessFacts,
) -> Result<Plan, CoreError> {
    let skill = skill_in(&targets.inventory, name)?;
    let kept_by = keepers(rt, skill, agent);
    let change = |copy: &DeploymentDto, to: String| Change {
        skill: name.0.clone(),
        from: Some(names.copy_label(copy)),
        to: Some(to),
        kept_by: kept_by.clone(),
        ..Change::default()
    };
    let named = |why: &str| CoreError::new(ErrorCode::Unsupported, format!("{}: {why}", name.0));
    let copies = crate::ops_agent_off::copies_read(rt, skill, agent, only.as_ref())
        .into_iter()
        .filter(|copy| loads_files_of(skill, copy, facts));
    let mut settings = SwitchPlan::new(true);
    let mut steps = Vec::new();
    for copy in copies {
        // An agent with a setting for this copy uses it or says why not. Only
        // the one copy in Grok Build's own folder is parked instead: its app
        // does not read the setting.
        let switch = Switch::find(rt, skill, copy, agent);
        if let Some(switch) = switch.filter(|_| !parks_own_copy(rt, skill, agent)) {
            if settings
                .add(rt, &switch)
                .map_err(|refused| named(&refused.message))?
            {
                steps.push((
                    Step::TurnOff {
                        copy: copy.id.clone(),
                        agent: agent.clone(),
                    },
                    change(copy, format!("off/{agent}")),
                ));
            }
            continue;
        }
        if let Some(reason) = plugin_refusal(rt, name, copy, agent, true) {
            return Err(CoreError::new(ErrorCode::Unsupported, reason));
        }
        // A link has no files to park. One into the shared folder went with it.
        if is_link(copy) || settings.hides(rt, skill, copy, facts) {
            continue;
        }
        crate::ops_agent_off::check_project_agent(rt, copy, agent)
            .map_err(|refused| named(&refused.message))?;
        if !parks_own_copy(rt, skill, agent) {
            continue;
        }
        refuse_shared_park(rt, targets, skill, copy, agent)
            .map_err(|refused| named(&refused.message))?;
        steps.push((
            Step::TurnOff {
                copy: copy.id.clone(),
                agent: agent.clone(),
            },
            change(copy, parked_label(copy)),
        ));
    }
    if !steps.is_empty() {
        return Ok(Plan::Steps(steps));
    }
    let is_off = loaded(skill, facts, only.as_ref()).is_empty();
    let already = crate::ops_agent_off::copies_read(rt, skill, agent, only.as_ref())
        .into_iter()
        .find_map(|copy| Switch::find(rt, skill, copy, agent))
        .filter(|switch| switch.is_off(rt))
        .map(|switch| switch.already(rt, false, &label(rt, agent)));
    if let Some((why, _)) = already.filter(|(_, holds)| is_off || !holds) {
        return Ok(Plan::Unchanged(why));
    }
    if is_off {
        return Ok(Plan::Unchanged(format!(
            "already off for {}",
            label(rt, agent)
        )));
    }
    Err(CoreError::new(
        ErrorCode::Unsupported,
        format!(
            "{} reaches {} through a link Skill Studio cannot turn off for it alone.",
            label(rt, agent),
            name.0
        ),
    ))
}

fn plan_turn_on(
    rt: &Runtime,
    targets: &Targets,
    names: &ProjectNames,
    (name, only): &(SkillName, Option<DeploymentId>),
    agent: &AgentId,
    facts: &HarnessFacts,
) -> Result<Plan, CoreError> {
    let skill = skill_in(&targets.inventory, name)?;
    let parked: Vec<_> = skill
        .deployments
        .iter()
        .filter(|copy| copy.root.kind == RootKind::Parked)
        .filter(|copy| only.as_ref().is_none_or(|id| *id == copy.id))
        .collect();
    let mut steps = Vec::new();
    // Why a copy cannot come back. The others still do.
    let mut refused = Vec::new();
    // Copies the agent's own settings hide. A rule by name can decide the
    // project copies too, so the global copies go first.
    let mut copies: Vec<_> = skill
        .deployments
        .iter()
        .filter(|copy| only.as_ref().is_none_or(|id| *id == copy.id))
        .collect();
    copies.sort_by_key(|copy| (copy.root.scope != RootScope::Global, copy.is_symlink));
    let mut settings = SwitchPlan::new(false);
    let mut already = None;
    for copy in copies {
        let Some(switch) = Switch::find(rt, skill, copy, agent) else {
            continue;
        };
        match settings.add(rt, &switch) {
            Ok(false) => already = Some(switch),
            Ok(true) => steps.push((
                Step::Switch { switch, off: false },
                Change {
                    skill: name.0.clone(),
                    from: Some(format!("off/{agent}")),
                    to: Some(names.copy_label(copy)),
                    ..Change::default()
                },
            )),
            Err(error) => refused.push(error),
        }
    }
    for copy in &parked {
        if !crate::ops_agent_off::parked_from(copy, agent) {
            continue;
        }
        if let Err(error) = refuse_shared_unpark(rt, targets, skill, copy, agent) {
            refused.push(error);
            continue;
        }
        steps.push((
            Step::Unpark {
                copy: copy.id.clone(),
            },
            Change {
                skill: name.0.clone(),
                from: Some(names.copy_label(copy)),
                to: copy
                    .parked_origin
                    .as_ref()
                    .map(|origin| names.root_label(origin)),
                ..Change::default()
            },
        ));
    }
    if !steps.is_empty() {
        steps.extend(refused.into_iter().map(|error| {
            let leave = Step::Leave {
                skill: name.clone(),
                why: error.message,
            };
            (leave, Change::default())
        }));
        return Ok(Plan::Steps(steps));
    }
    if let Some(error) = refused.into_iter().next() {
        return Err(error);
    }
    if loaded(skill, facts, only.as_ref()).is_empty() {
        let refused = skill
            .deployments
            .iter()
            .filter(|copy| only.as_ref().is_none_or(|id| *id == copy.id))
            .find(|copy| plugin_is_off(copy, agent))
            .and_then(|copy| plugin_refusal(rt, name, copy, agent, false));
        if let Some(reason) = refused {
            return Err(CoreError::new(ErrorCode::Unsupported, reason));
        }
        if let Some(why) = off_by_project(rt, skill, only.as_ref(), agent) {
            return Err(why);
        }
    }
    if let Some(switch) = already {
        let (why, _) = switch.already(rt, true, &label(rt, agent));
        return Ok(Plan::Unchanged(why));
    }
    if !loaded(skill, facts, None).is_empty() {
        return Ok(Plan::Unchanged(format!(
            "already on for {}",
            label(rt, agent)
        )));
    }
    let shared_parked = parked.iter().find(|copy| {
        copy.parked_origin
            .as_ref()
            .is_some_and(|origin| origin.kind == RootKind::Universal)
    });
    let Some(shared_parked) = shared_parked else {
        return Err(CoreError::new(
            ErrorCode::NotFound,
            format!(
                "{} has no copy of {} to turn back on.",
                label(rt, agent),
                name.0
            ),
        ));
    };
    Err(CoreError::new(
        ErrorCode::Unsupported,
        format!(
            "{} is parked for every agent; unpark turns it back on for all of them.",
            name.0
        ),
    )
    .with_fix(FixCall::new(
        "unpark",
        serde_json::json!({ "skills": [shared_parked.id.as_str()] }),
    )))
}

/// Refuses to turn the parked `copy` back on for `agent` when other agents
/// would start to load it too.
pub(crate) fn refuse_shared_unpark(
    rt: &Runtime,
    targets: &Targets,
    skill: &InstalledSkillDto,
    copy: &DeploymentDto,
    agent: &AgentId,
) -> Result<(), CoreError> {
    let links = ops::parked_copy_links(rt, &skill.name, &copy.path)?;
    let gain = gainers(rt, targets, skill, copy, agent, &links);
    if gain.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = gain.iter().map(|other| label(rt, other)).collect();
    Err(CoreError::new(
        ErrorCode::Unsupported,
        format!(
            "{} also read {}'s folder, so turning {} back on for {} alone would turn it on for them too; unpark turns it on for all of them.",
            names.join(", "),
            label(rt, agent),
            skill.name.0,
            label(rt, agent)
        ),
    )
    .with_fix(FixCall::new(
        "unpark",
        serde_json::json!({ "skills": [copy.id.as_str()] }),
    )))
}

/// Marks a restored place with the agents whose own settings hide it, as a
/// scan would once the folder or link is back, so such an agent does not
/// count as a gainer for `turn_on`. `load_name` is the name that agent would load
/// there: the parked skill's name in its own folder, or a link's name
/// when the restore brings an alias back.
fn with_restored_disables(rt: &Runtime, load_name: &str, place: &DeploymentDto) -> DeploymentDto {
    let mut place = place.clone();
    if place.disabled_by.is_some() {
        return place;
    }
    let fs = rt.ports.fs.as_ref();
    let dir = place.path.with_file_name(load_name);
    let settings = crate::harness_switch::AgentSettings::read(fs, &rt.scope, &mut |_| {});
    let hidden: Vec<AgentId> = {
        let copy = crate::harness_switch::SkillCopy {
            dir: &dir,
            header: place.frontmatter.as_ref().and_then(|fm| fm.name.as_deref()),
            project: place.root.scope.project(),
            one_of_several: false,
            plugin: None,
        };
        crate::harness_switch::AGENT_SETTINGS_FILES
            .iter()
            .filter(|(agent, ..)| {
                settings
                    .turned_off(fs, &AgentId::from(*agent), &copy)
                    .is_some()
            })
            .map(|(agent, ..)| AgentId::from(*agent))
            .collect()
    };
    place.disabled_readers.extend(hidden);
    place
}

/// The agents other than `agent` that would start loading `skill` if the
/// parked `copy` went back: the readers of its folder, of each of the
/// `recorded` links its park removed, which unpark puts back, and of each
/// link left pointing at the folder, which comes back to life.
///
/// A reader that has the skill off (a deny, a parked copy, a
/// `disabled_readers` row) does not count, matching [`other_readers`].
fn gainers(
    rt: &Runtime,
    targets: &Targets,
    skill: &InstalledSkillDto,
    copy: &DeploymentDto,
    agent: &AgentId,
    recorded: &[std::path::PathBuf],
) -> Vec<AgentId> {
    let Some(origin) = &copy.parked_origin else {
        return Vec::new();
    };
    let fs = rt.ports.fs.as_ref();
    let folders = ops::skills_folders(rt);
    let back_at = folders
        .iter()
        .find(|(scope, kind, _)| *scope == origin.scope && *kind == origin.kind)
        .and_then(|(_, _, folder)| {
            Some(fs.canonicalize(folder).ok()?.join(copy.path.file_name()?))
        });
    let is_own_root = |kind: &RootKind, id: &AgentId| kind.owner() == Some(id);
    let recorded_in = recorded.iter().filter_map(|link| {
        let load_name = link.file_name()?.to_str()?.to_owned();
        let same_name = load_name == skill.name.0;
        folders
            .iter()
            .find(|(_, _, folder)| Some(folder.as_path()) == link.parent())
            .map(|(scope, kind, _)| (scope.clone(), kind.clone(), same_name, load_name))
    });
    let revived_in = targets
        .links(rt)
        .iter()
        .filter(|link| back_at.is_some() && link.points_at == back_at)
        .map(|link| {
            (
                link.scope.clone(),
                link.kind.clone(),
                link.name == skill.name.0,
                link.name.clone(),
            )
        });
    let places: Vec<(DeploymentDto, bool)> = std::iter::once((
        origin.scope.clone(),
        origin.kind.clone(),
        true,
        skill.name.0.clone(),
    ))
    .chain(recorded_in)
    .chain(revived_in)
    .map(|(scope, kind, same_name, load_name)| {
        (
            with_restored_disables(rt, &load_name, &copy_in(copy, kind, &scope)),
            same_name,
        )
    })
    .collect();
    rt.ports
        .catalog
        .facts
        .iter()
        .filter(|facts| {
            facts.id != *agent
                && places.iter().any(|(place, same_name)| {
                    agent_loads_copy(place, facts)
                        && (!same_name
                            || !skill.deployments.iter().any(|live| {
                                live.root.kind != RootKind::Parked
                                    && live.root.scope == place.root.scope
                                    && (!is_own_root(&place.root.kind, &facts.id)
                                        || is_own_root(&live.root.kind, &facts.id))
                                    && agent_loads_copy(live, facts)
                            }))
                })
        })
        .map(|facts| facts.id.clone())
        .collect()
}

fn plan_set_mode(
    rt: &Runtime,
    targets: &Targets,
    names: &ProjectNames,
    (name, only): &(SkillName, Option<DeploymentId>),
    mode: SkillMode,
    agent: Option<&(AgentId, &HarnessFacts)>,
) -> Result<Plan, CoreError> {
    let skill = skill_in(&targets.inventory, name)?;
    let change = |r#where: Option<String>| Change {
        skill: name.0.clone(),
        r#where,
        mode: Some(mode.word().to_owned()),
        ..Change::default()
    };
    let Some((agent, facts)) = agent else {
        return Ok(Plan::Steps(vec![(
            Step::Mode {
                skill: name.clone(),
                mode,
                only: only.clone(),
            },
            change(None),
        )]));
    };
    let copies = loaded(skill, facts, only.as_ref());
    if copies.is_empty() {
        return Err(CoreError::new(
            ErrorCode::NotFound,
            format!("{} does not read {}.", label(rt, agent), name.0),
        ));
    }
    let mut steps = Vec::new();
    for copy in copies {
        let others = other_readers(rt, targets, skill, copy, agent);
        if !others.is_empty() {
            return Err(shared_with(rt, &others, &names.copy_label(copy), agent));
        }
        steps.push((
            Step::Mode {
                skill: name.clone(),
                mode,
                only: Some(copy.id.clone()),
            },
            change(Some(names.copy_label(copy))),
        ));
    }
    Ok(Plan::Steps(steps))
}

/// What one step did.
#[derive(Default)]
struct Ran {
    /// The history ids it wrote; none when it found nothing to change.
    ids: Vec<EventId>,
    /// What to tell the person.
    warning: Option<String>,
    /// The rows to answer in place of the planned one.
    changes: Option<Vec<Change>>,
    /// What it could not change, and why.
    left: Vec<Left>,
    /// Why nothing was written, when nothing was.
    already: String,
    /// What the open sessions of the agent it changed do now.
    open_sessions: Option<OpenSessions>,
    /// Where the change does not hold.
    notes: Vec<String>,
}

impl Ran {
    fn wrote(ids: Vec<EventId>) -> Self {
        Self {
            ids,
            already: "already as asked".to_owned(),
            ..Self::default()
        }
    }
}

/// Runs one step.
fn run(rt: &Runtime, ctx: &OpContext, targets: &Targets, step: &Step) -> Result<Ran, CoreError> {
    Ok(match step {
        Step::TurnOff { copy, agent } => {
            let outcome = crate::ops_agent_off::turn_off_for_agent(
                rt,
                ctx,
                &AgentOffRequest {
                    project_path: None,
                    deployment_id: copy.clone(),
                    agent: agent.clone(),
                },
            )?;
            Ran {
                open_sessions: outcome.open_sessions,
                notes: exception_notes(rt, &outcome.skill, &outcome.exceptions),
                ..Ran::wrote(outcome.event_id.into_iter().collect())
            }
        }
        Step::Switch { switch, off } => {
            let (id, open_sessions) = switch.set(rt, ctx, *off)?.unzip();
            Ran {
                open_sessions,
                notes: exception_notes(rt, &switch.skill, &switch.exceptions(rt, !off)),
                ..Ran::wrote(id.into_iter().collect())
            }
        }
        Step::Leave { skill, why } => Ran {
            left: vec![Left {
                skill: skill.0.clone(),
                why: why.clone(),
            }],
            ..Ran::default()
        },
        Step::Unpark { copy } => {
            let outcome = ops::unpark(
                rt,
                ctx,
                &UnparkRequest {
                    deployment_id: copy.clone(),
                },
            )?;
            Ran {
                open_sessions: outcome.open_sessions,
                ..Ran::wrote(vec![outcome.event_id])
            }
        }
        Step::Mode { skill, mode, only } => Ran {
            already: format!("already {}", mode.word()),
            ..Ran::wrote(
                crate::ops_invocation::invocation(
                    rt,
                    ctx,
                    &InvocationRequest {
                        skill: Some(skill.clone()),
                        policy: Some(mode.policy()),
                        deployment_id: only.clone(),
                    },
                )?
                .event_ids,
            )
        },
        Step::Fix { skill, only } => {
            crate::agent::skill_writes::run_fix(rt, ctx, targets, skill, only.as_ref())?.into()
        }
        Step::Split { copy, agents } => {
            crate::agent::skill_writes::run_split(rt, ctx, targets, copy, agents)?.into()
        }
        Step::Review { skill, date } => {
            let outcome = crate::review::review(
                rt,
                ctx,
                &crate::review::ReviewRequest {
                    skill: skill.0.clone(),
                    date: date.clone(),
                },
            )?;
            Ran {
                already: date.as_ref().map_or_else(
                    || "no review date".to_owned(),
                    |date| format!("already due {date}"),
                ),
                ..Ran::wrote(outcome.event_id.into_iter().collect())
            }
        }
    })
}

/// A finished step's rows, as `run_fix` and `run_split` build them.
pub(crate) struct StepRows {
    pub(crate) ids: Vec<EventId>,
    pub(crate) changes: Vec<Change>,
    pub(crate) left: Vec<Left>,
    pub(crate) warning: Option<String>,
    pub(crate) already: &'static str,
}

impl From<StepRows> for Ran {
    fn from(rows: StepRows) -> Self {
        Self {
            ids: rows.ids,
            warning: rows.warning,
            changes: Some(rows.changes),
            left: rows.left,
            already: rows.already.to_owned(),
            open_sessions: None,
            notes: Vec::new(),
        }
    }
}

/// The most history rows `step` can write: one per folder, parked ones
/// included, for a mode change or a fix across a skill, otherwise one.
fn most_changes(inventory: &Inventory, step: &Step) -> usize {
    match step {
        Step::Mode {
            skill, only: None, ..
        }
        | Step::Fix { skill, only: None } => skill_in(inventory, skill).map_or(1, |skill| {
            skill
                .deployments
                .iter()
                .map(physical)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        }),
        _ => 1,
    }
}

/// Plans every target, refusing before any change, then makes the changes
/// in order. A failure stops the call; the answer names it and the targets
/// not tried, and `undo` reverses what changed.
pub(crate) fn apply(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &Targets,
    plans: Vec<Plan>,
    detail: AnswerDetail,
) -> Result<WriteAnswer, CoreError> {
    let most = plans
        .iter()
        .flat_map(|plan| match plan {
            Plan::Steps(steps) => steps.as_slice(),
            Plan::Unchanged(_) | Plan::Left(_) => &[],
        })
        .map(|(step, _)| most_changes(&targets.inventory, step))
        .sum::<usize>();
    // One handle names every change, and it must fit in the default answer.
    if most > MAX_BATCH_ITEMS {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "These skills have up to {most} copies to change, more than one undo handle covers ({MAX_BATCH_ITEMS}). Send them in smaller calls."
            ),
        ));
    }
    let mut answer = WriteAnswer::default();
    let mut ids = Vec::new();
    let mut items = targets.items.iter().zip(plans);
    while let Some(((name, _), plan)) = items.next() {
        let steps = match plan {
            Plan::Unchanged(why) => {
                answer.unchanged.push(Unchanged {
                    skill: name.0.clone(),
                    why,
                });
                continue;
            }
            Plan::Left(why) => {
                answer.left.push(Left {
                    skill: name.0.clone(),
                    why,
                });
                continue;
            }
            Plan::Steps(steps) => steps,
        };
        for (step, change) in steps {
            match run(rt, ctx, targets, &step) {
                Ok(ran) => {
                    for left in ran.left {
                        if !answer.left.contains(&left) {
                            answer.left.push(left);
                        }
                    }
                    if ran.ids.is_empty() {
                        if !answer.left.iter().any(|left| left.skill == name.0) {
                            answer.unchanged.push(Unchanged {
                                skill: name.0.clone(),
                                why: ran.already,
                            });
                        }
                        continue;
                    }
                    answer.did_change = true;
                    ids.extend(ran.ids);
                    answer.open_sessions = answer.open_sessions.max(ran.open_sessions);
                    answer
                        .changed
                        .extend(ran.changes.unwrap_or_else(|| vec![change]));
                    for warning in ran.warning.into_iter().chain(ran.notes) {
                        if answer.warnings.contains(&warning) {
                            continue;
                        }
                        answer.warnings.push(warning);
                    }
                }
                Err(error) => {
                    answer.did_change |= error.some_items_changed();
                    let entry = error.sanitized(&rt.scope);
                    let (_, completed) = error.into_entries(&rt.scope);
                    if !completed.is_empty() {
                        ids.extend(completed);
                        answer.changed.push(change);
                    }
                    answer.failed = Some(Failed {
                        skill: name.0.clone(),
                        code: entry.code,
                        message: entry.message,
                    });
                    answer.not_tried = items.map(|((name, _), _)| name.0.clone()).collect();
                    return answer.finish(rt, ctx, &ids, detail);
                }
            }
        }
    }
    answer.finish(rt, ctx, &ids, detail)
}

/// Check the whole request before the first step. A name must not silently
/// change a second project or the user's global settings too.
fn check_projects(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &Targets,
    (name, only): &(SkillName, Option<DeploymentId>),
    agent: &AgentId,
    req: &AgentWriteRequest,
    off: bool,
) -> Result<(), CoreError> {
    let skill = skill_in(&targets.inventory, name)?;
    if let Some(why) = off.then(|| app_only_refusal(rt, skill, agent)).flatten() {
        return Err(CoreError::new(ErrorCode::Unsupported, why));
    }
    let copies = crate::ops_agent_off::copies_read(rt, skill, agent, only.as_ref());
    // Grok Build has one setting by name. It covers the repo copies too,
    // but a request for only a repo copy must still be refused.
    if agent.as_str() == AgentId::GROK_BUILD
        && copies
            .iter()
            .any(|copy| copy.root.scope == RootScope::Global && copy.plugin.is_none())
    {
        return Ok(());
    }
    for copy in copies
        .iter()
        .filter(|copy| copy.root.scope != RootScope::Global)
    {
        crate::ops_agent_off::check_project_agent(rt, copy, agent)?;
        if copies
            .iter()
            .any(|other| other.root.scope != copy.root.scope)
        {
            return Err(CoreError::new(ErrorCode::InvalidRequest, format!("{name} is in more than one place. Pass the copy ref from skill for the global or repo copy you want.")));
        }
        if !req.confirm_shared {
            if let Some(switch) = Switch::find(rt, skill, copy, agent) {
                switch.require_confirmation(rt, ctx, off, "confirm_shared: true")?;
            }
        }
    }
    Ok(())
}

/// Turns each skill off for one agent. Other agents keep reading it.
pub fn turn_off(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentWriteRequest,
) -> Result<WriteAnswer, CoreError> {
    turn(rt, ctx, req, true)
}

/// Turns each skill back on for one agent, from the copy parked from that
/// agent's folder.
pub fn turn_on(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentWriteRequest,
) -> Result<WriteAnswer, CoreError> {
    turn(rt, ctx, req, false)
}

fn turn(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentWriteRequest,
    off: bool,
) -> Result<WriteAnswer, CoreError> {
    let (agent, facts) = agent_facts(rt, &req.agent)?;
    let mut targets = resolve_targets(rt, ctx, &req.skills)?;
    let names = ProjectNames::for_inventory(&targets.inventory);
    // With `project_path`, a skill the agent reads only in that repo changes as
    // by its own copy ref. For any other, the repo gets a rule of its own.
    let rules = targets
        .items
        .iter()
        .map(|(name, only)| {
            let Some(project) = req.project_path.as_deref() else {
                return Ok(None);
            };
            let skill = skill_in(&targets.inventory, name)?;
            let in_repo = copies_in_repo(rt, skill, &agent, only.as_ref(), project)?;
            Ok(in_repo.is_empty().then_some(project))
        })
        .collect::<Result<Vec<_>, CoreError>>()?;
    if let Some(project) = &req.project_path {
        for ((name, _), rule) in targets.items.iter().zip(&rules) {
            let skills = targets.inventory.skills.iter_mut();
            for skill in skills.filter(|skill| rule.is_none() && skill.name == *name) {
                skill
                    .deployments
                    .retain(|copy| is_in_repo(rt, copy, project));
            }
        }
    }
    for (item, rule) in targets.items.iter().zip(&rules) {
        if rule.is_none() {
            check_projects(rt, ctx, &targets, item, &agent, req, off)?;
        }
    }
    let plan = if off { plan_turn_off } else { plan_turn_on };
    let mut settings = SwitchPlan::new(off);
    let plans = targets
        .items
        .iter()
        .zip(rules)
        .map(|(item, rule)| {
            let Some(project) = rule else {
                return plan(rt, &targets, &names, item, &agent, facts);
            };
            let (name, only) = item;
            let skill = skill_in(&targets.inventory, name)?;
            let switch = Switch::for_home_skill(rt, skill, only.as_ref(), &agent, project)?;
            if !settings.add(rt, &switch)? {
                return Ok(Plan::Unchanged(
                    switch.already(rt, !off, &label(rt, &agent)).0,
                ));
            }
            if !req.confirm_shared {
                switch.require_confirmation(rt, ctx, off, "confirm_shared: true")?;
            }
            let place = names.project_label(project);
            let change = Change {
                skill: name.0.clone(),
                from: Some(format!(
                    "project:{place}/{}",
                    if off { "on" } else { "off" }
                )),
                to: Some(format!(
                    "project:{place}/{}",
                    if off { "off" } else { "on" }
                )),
                ..Change::default()
            };
            Ok(Plan::Steps(vec![(Step::Switch { switch, off }, change)]))
        })
        .collect::<Result<Vec<_>, CoreError>>()?;
    apply(rt, ctx, &targets, plans, req.detail)
}

/// Sets each skill to `manual` or `auto`, for every copy or for the copy
/// one agent reads.
pub fn set_mode(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SetModeRequest,
) -> Result<WriteAnswer, CoreError> {
    let agent = req
        .agent
        .as_deref()
        .map(|agent| agent_facts(rt, agent))
        .transpose()?;
    let targets = resolve_targets(rt, ctx, &req.skills)?;
    let names = ProjectNames::for_inventory(&targets.inventory);
    let plans = targets
        .items
        .iter()
        .map(|item| plan_set_mode(rt, &targets, &names, item, req.mode, agent.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    apply(rt, ctx, &targets, plans, req.detail)
}
