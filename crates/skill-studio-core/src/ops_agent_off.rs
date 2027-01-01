//! `turn_off_for_agent`: turns a skill off for one agent, for the CLI, MCP and
//! the desktop alike. The agent's own switch (`ops_agent_switch`) gets one
//! line in its settings file, and `turn_on_for_agent` takes it out again. The
//! Grok Build app does not read that file, so the only copy in Grok Build's
//! own folder is parked instead ([`parks_own_copy`]).

use std::path::Path;

use crate::agent::agent_writes::{
    is_shared_folder_copy, refuse_shared_park, refuse_shared_unpark, Targets,
};
use crate::dto::{
    AgentOffCheck, AgentOffOutcome, AgentOffRefusal, AgentOffRequest, AgentOnOutcome,
    DeploymentDto, InstalledSkillDto, Inventory, OpenSessions, ParkCheckRequest, ParkRequest,
    ScanRequest, TurnOffWay, UnparkRequest,
};
use crate::error::{CoreError, ErrorCode};
use crate::harness::{deployment_visible_to, RootRole, ScopeLevel};
use crate::identity::{AgentId, EventId, RootKind, RootScope};
use crate::ops::{self, Operation, Outcome};
use crate::ops_agent_switch::{plugin_refusal, Switch, SwitchPlan};
use crate::ports::{OpContext, Runtime};

impl Outcome for AgentOffCheck {}

impl Outcome for AgentOffOutcome {
    fn event_id(&self) -> Option<EventId> {
        self.event_id.clone()
    }
}

impl Outcome for AgentOnOutcome {
    fn event_id(&self) -> Option<EventId> {
        self.event_id.clone()
    }
}

/// Whether the Grok Build app reads `copies` and its terminal command does
/// not: the command does not read Codex's folders.
pub(crate) fn only_in_app(rt: &Runtime, copies: &[DeploymentDto]) -> bool {
    let Some(facts) = rt.ports.catalog.get(&AgentId::from(AgentId::GROK_BUILD)) else {
        return false;
    };
    let mut read = copies
        .iter()
        .filter(|copy| crate::ops_skill_links::readable(copy) && deployment_visible_to(copy, facts))
        .peekable();
    read.peek().is_some()
        && read.all(|copy| {
            copy.root
                .kind
                .owner()
                .is_some_and(|owner| owner.as_str() == AgentId::CODEX)
        })
}

/// Why `skill` cannot go off for `agent` alone: only an app loads it, and the
/// app has no setting for one skill. A line in the terminal's settings would
/// change nothing.
pub(crate) fn app_only_refusal(
    rt: &Runtime,
    skill: &InstalledSkillDto,
    agent: &AgentId,
) -> Option<String> {
    (agent.as_str() == AgentId::GROK_BUILD && only_in_app(rt, &skill.deployments)).then(|| {
        let agent = harness_label(rt, agent);
        format!(
            "{agent} loads {} in the app only, and the app has no setting for one skill.",
            skill.name
        )
    })
}

/// Whether turning `skill` off for `agent` parks its copy although the agent
/// has a setting: the Grok Build app does not read that setting, and the only
/// copy the agent reads is in a global folder of its own. With a second copy
/// anywhere, a parked one would leave the agent loading the other.
pub(crate) fn parks_own_copy(rt: &Runtime, skill: &InstalledSkillDto, agent: &AgentId) -> bool {
    let fs = rt.ports.fs.as_ref();
    if agent.as_str() != AgentId::GROK_BUILD
        || !crate::harness_switch::grok_app_is_here(fs, &rt.scope)
    {
        return false;
    }
    let Some(facts) = rt.ports.catalog.get(agent) else {
        return false;
    };
    let mut read = skill.deployments.iter().filter(|copy| {
        crate::ops_skill_links::readable(copy) && deployment_visible_to(copy, facts)
    });
    matches!(
        (read.next(), read.next()),
        (Some(copy), None) if copy.root.scope == RootScope::Global
            && !is_link(copy)
            && copy.plugin.is_none()
            && matches!(&copy.root.kind, RootKind::Harness(folder) if folder.agent() == agent)
    )
}

/// Whether the files of `copy` are elsewhere: it, or its skills folder, is a
/// link.
pub(crate) fn is_link(copy: &DeploymentDto) -> bool {
    copy.is_symlink || copy.shared_via_whole_dir_link
}

/// The live copies of `skill` that `agent` reads and a turn-off acts on, or
/// only `only`. A link to a copy in the list is not in it.
pub(crate) fn copies_read<'a>(
    rt: &Runtime,
    skill: &'a InstalledSkillDto,
    agent: &AgentId,
    only: Option<&crate::identity::DeploymentId>,
) -> Vec<&'a DeploymentDto> {
    let Some(facts) = rt.ports.catalog.get(agent) else {
        return Vec::new();
    };
    let mut copies: Vec<&DeploymentDto> = skill
        .deployments
        .iter()
        .filter(|copy| only.is_none_or(|id| *id == copy.id))
        .filter(|copy| {
            copy.root.kind != RootKind::Parked
                && !copy.symlink_is_broken
                && if is_shared_folder_copy(copy) {
                    readers(rt, skill, copy).contains(agent)
                } else {
                    deployment_visible_to(copy, facts)
                }
        })
        .collect();
    // One rule by name covers every global copy, and for most agents the
    // project copies too, so the global copies go first.
    copies.sort_by_key(|copy| (copy.root.scope != RootScope::Global, is_link(copy)));
    let mut files = Vec::new();
    copies.retain(|copy| {
        let keep = !is_link(copy) || !files.contains(&files_of(copy));
        files.push(files_of(copy));
        keep
    });
    copies
}

/// The copies of `skill` in the repo at `project` when a request for that repo
/// means those. Empty when it means a global copy that `agent` reads, which a
/// repo setting can turn off too ([`Switch::for_home_skill`]).
pub fn copies_in_repo<'a>(
    rt: &Runtime,
    skill: &'a InstalledSkillDto,
    agent: &AgentId,
    only: Option<&crate::identity::DeploymentId>,
    project: &Path,
) -> Result<Vec<&'a DeploymentDto>, CoreError> {
    let mut copies = copies_read(rt, skill, agent, only);
    let is_global =
        |copy: &&DeploymentDto| copy.root.scope == RootScope::Global && copy.plugin.is_none();
    if copies.iter().any(is_global) {
        return Ok(Vec::new());
    }
    copies.retain(|copy| is_in_repo(rt, copy, project));
    let mut named = skill
        .deployments
        .iter()
        .filter(|copy| only.is_none_or(|id| *id == copy.id));
    if copies.is_empty() && named.any(|copy| is_in_repo(rt, copy, project)) {
        return Err(does_not_read(rt, agent));
    }
    // Codex turns a folder off by its path, for every repo that links to it.
    let linked = copies.iter().find(|copy| {
        agent.as_str() == AgentId::CODEX
            && !rt.scope.projects.iter().any(|root| {
                (root.lexical == project || root.canonical == project)
                    && (files_of(copy).starts_with(&root.lexical)
                        || files_of(copy).starts_with(&root.canonical))
            })
    });
    if let Some(copy) = linked {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "This copy is a link to {}. Codex cannot turn that off in just one repo.",
                files_of(copy).display()
            ),
        )
        .at(&copy.path));
    }
    Ok(copies)
}

/// Whether `copy` belongs to the repo at `project`, a path as typed or with
/// its links resolved.
pub(crate) fn is_in_repo(rt: &Runtime, copy: &DeploymentDto, project: &Path) -> bool {
    let RootScope::Project(at) = &copy.root.scope else {
        return false;
    };
    rt.scope.projects.iter().any(|root| {
        (root.lexical == project || root.canonical == project)
            && (root.lexical == at.0 || root.canonical == at.0)
    })
}

/// Turns the copy `req` names off for `req.agent`: in the agent's settings, or
/// by parking the copy in its own folder. Writes nothing when neither works.
pub fn turn_off_for_agent(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
) -> Result<AgentOffOutcome, CoreError> {
    turn_off_for_agent_with_request(rt, ctx, || Ok(req))
}

/// Includes target resolution in the same trace as the requested operation.
pub fn turn_off_for_agent_with_request<R: std::borrow::Borrow<AgentOffRequest>>(
    rt: &Runtime,
    ctx: &OpContext,
    request: impl FnOnce() -> Result<R, CoreError>,
) -> Result<AgentOffOutcome, CoreError> {
    rt.run(Operation::TurnOffForAgent, ctx, || {
        turn_off_for_agent_body(rt, ctx, request()?.borrow())
    })
}

/// Before an unconfirmed CLI write, flag a tracked setting.
pub fn require_confirmation(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
    off: bool,
) -> Result<(), CoreError> {
    let inventory = scan_target(rt, ctx, req)?;
    if let Some(switch) = switch_in(rt, &inventory, req, off)? {
        return switch.require_confirmation(rt, ctx, off, "--confirm");
    }
    if off {
        refuse_plugin_copy(rt, &inventory, req, true)?;
    }
    Ok(())
}

/// What to know before the user confirms: the refusal `turn_off_for_agent`
/// would give, and whether git tracks what it changes. Reads only.
pub fn turn_off_check(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
) -> Result<AgentOffCheck, CoreError> {
    switch_check(rt, ctx, req, true)
}

/// Preview either direction of a repo switch for the skill page.
pub fn switch_check(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
    off: bool,
) -> Result<AgentOffCheck, CoreError> {
    let inventory = scan_target(rt, ctx, req)?;
    let skill = ops::resolve_skill(&inventory, &req.deployment_id)?;
    if let Some(why) = off
        .then(|| app_only_refusal(rt, skill, &req.agent))
        .flatten()
    {
        let parkable = skill
            .deployments
            .iter()
            .any(|copy| copy.id == req.deployment_id && ops::refuse_unparkable(copy).is_ok());
        return Ok(AgentOffCheck {
            refusal: Some(refusal(why, parkable)),
            way: TurnOffWay::Setting,
            settings_file: None,
            git_tracked: None,
            project: None,
            exceptions: Vec::new(),
        });
    }
    if let Some(switch) = switch_in(rt, &inventory, req, off)? {
        let already = off.then(|| already_off(rt, &switch)).flatten();
        let already_off = already.is_some();
        let checked = match already {
            Some(why) => Err(why),
            None => switch.check(rt, off).map_err(|error| error.message),
        };
        let (exceptions, why) = match checked {
            Ok(exceptions) => (exceptions, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        return Ok(AgentOffCheck {
            exceptions,
            refusal: why.map(|why| AgentOffRefusal {
                already_off,
                ..refusal(why, false)
            }),
            way: TurnOffWay::Setting,
            settings_file: Some(switch.file(rt)),
            git_tracked: switch.tracked(rt, ctx),
            project: switch.project,
        });
    }
    if off && already_parked(rt, skill, req).is_some() {
        let why = format!(
            "{} is already off for {}",
            skill.name,
            harness_label(rt, &req.agent)
        );
        return Ok(AgentOffCheck {
            refusal: Some(AgentOffRefusal {
                already_off: true,
                ..refusal(why, false)
            }),
            way: TurnOffWay::Park,
            settings_file: None,
            git_tracked: None,
            project: None,
            exceptions: Vec::new(),
        });
    }
    refuse_plugin_copy(rt, &inventory, req, off)?;
    let targets = Targets::of(inventory);
    let (skill, copy) = own_folder_copy(rt, &targets.inventory, req)?;
    let refusal = refuse_shared_park(rt, &targets, skill, copy, &req.agent)
        .err()
        // Parking this copy turns it off for each of them.
        .map(|error| refusal(error.message, true));
    let park = ops::park_check(
        rt,
        ctx,
        &ParkCheckRequest {
            deployment_id: req.deployment_id.clone(),
        },
    )?;
    Ok(AgentOffCheck {
        refusal,
        way: TurnOffWay::Park,
        settings_file: None,
        git_tracked: park.git_tracked,
        project: park.project,
        exceptions: Vec::new(),
    })
}

/// Turns a skill back on for `req.agent`: takes out the line in the agent's
/// own settings that turned it off, or puts back the copy that a turn-off
/// parked from that agent's folder.
pub fn turn_on_for_agent(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
) -> Result<AgentOnOutcome, CoreError> {
    turn_on_for_agent_with_request(rt, ctx, || Ok(req))
}

/// Includes target resolution in the same trace as the requested operation.
pub fn turn_on_for_agent_with_request<R: std::borrow::Borrow<AgentOffRequest>>(
    rt: &Runtime,
    ctx: &OpContext,
    request: impl FnOnce() -> Result<R, CoreError>,
) -> Result<AgentOnOutcome, CoreError> {
    rt.run(Operation::TurnOnForAgent, ctx, || {
        let req = request()?;
        let req = req.borrow();
        let targets = Targets::of(scan_target(rt, ctx, req)?);
        let skill = ops::resolve_skill(&targets.inventory, &req.deployment_id)?;
        let parked = skill
            .deployments
            .iter()
            .find(|copy| copy.id == req.deployment_id && parked_from(copy, &req.agent));
        if let Some(copy) = parked.filter(|_| req.project_path.is_none()) {
            refuse_shared_unpark(rt, &targets, skill, copy, &req.agent)?;
            let back = ops::unpark(
                rt,
                ctx,
                &UnparkRequest {
                    deployment_id: copy.id.clone(),
                },
            )?;
            return Ok(AgentOnOutcome {
                event_id: Some(back.event_id),
                skill: skill.name.clone(),
                agent: req.agent.clone(),
                settings_file: None,
                restored_path: Some(back.restored_path),
                open_sessions: back.open_sessions,
                exceptions: Vec::new(),
            });
        }
        refuse_plugin_copy(rt, &targets.inventory, req, false)?;
        let switch = switch_in(rt, &targets.inventory, req, false)?.ok_or_else(|| {
            if let Some(why) = off_by_project(rt, skill, Some(&req.deployment_id), &req.agent) {
                return why;
            }
            CoreError::new(
                ErrorCode::Unsupported,
                format!(
                    "{} has no setting for this copy. Turn a parked copy back on with unpark.",
                    harness_label(rt, &req.agent)
                ),
            )
        })?;
        let (event_id, open_sessions) = switch.set(rt, ctx, false)?.unzip();
        Ok(AgentOnOutcome {
            exceptions: switch.exceptions(rt, true),
            open_sessions,
            event_id,
            skill: switch.skill.clone(),
            agent: req.agent.clone(),
            settings_file: Some(switch.file(rt)),
            restored_path: None,
        })
    })
}

/// Whether `copy` is parked, and came from `agent`'s own skills folder.
pub(crate) fn parked_from(copy: &DeploymentDto, agent: &AgentId) -> bool {
    copy.root.kind == RootKind::Parked
        && copy
            .parked_origin
            .as_ref()
            .is_some_and(|origin| origin.kind.owner() == Some(agent))
}

/// The copies that a skill's name can mean when it is turned `off`, or on,
/// for `agent`: the ones its ID works for. One setting by name covers every
/// global copy, so those count as one. So does a project copy it covers too,
/// unless that copy can change alone: then the name could mean either.
/// Turning on means the copies parked from the agent's folder and the ones its
/// settings hide, if there are any. Turning off means the parked ones only when
/// the agent reads no other: the skill is off already.
/// A plugin's skill has a setting of its own, so the name means that one only
/// when the agent reads no other copy; its ID always works, if only to say
/// what turns the plugin off.
pub fn copies_to_switch<'a>(
    rt: &Runtime,
    skill: &'a InstalledSkillDto,
    agent: &AgentId,
    off: bool,
) -> Vec<&'a DeploymentDto> {
    let mut copies = copies_read(rt, skill, agent, None);
    if copies.iter().any(|copy| copy.plugin.is_none()) {
        copies.retain(|copy| copy.plugin.is_none());
    } else if copies.is_empty() {
        copies = skill.deployments.iter().collect();
        copies.retain(|copy| copy.plugin.is_some());
    }
    let is_global =
        |copy: &DeploymentDto| copy.root.scope == RootScope::Global && copy.plugin.is_none();
    if crate::harness_switch::has_setting_for(agent, true, false) {
        let named = copies.iter().copied().find(|copy| is_global(copy));
        let switch = named.and_then(|copy| Switch::find(rt, skill, copy, agent));
        if let (Some(named), Some(switch), Some(facts)) =
            (named, switch, rt.ports.catalog.get(agent))
        {
            let mut settings = SwitchPlan::new(off);
            // A refused setting leaves the plan as it was; the change says why.
            let _ = settings.add(rt, &switch);
            // A repo copy is a separate choice only if it has a switch of
            // its own or the global setting does not cover it.
            let repo_switch = crate::harness_switch::has_setting_for(agent, false, false);
            copies.retain(|copy| {
                copy.id == named.id
                    || !is_global(copy)
                        && (repo_switch || settings.hides(rt, skill, copy, facts) != off)
            });
        }
    }
    if off {
        if copies.is_empty() {
            copies = skill.deployments.iter().collect();
            copies.retain(|copy| parked_from(copy, agent));
        }
        return copies;
    }
    let mut hidden: Vec<_> = skill
        .deployments
        .iter()
        .filter(|copy| parked_from(copy, agent))
        .collect();
    hidden.extend(copies.iter().copied().filter(|copy| {
        Switch::find(rt, skill, copy, agent).is_some_and(|switch| switch.is_off(rt))
    }));
    if hidden.is_empty() {
        copies
    } else {
        hidden
    }
}

/// The copy `req` names, which a turn-off parks ([`parks_own_copy`]). Fails
/// when it is another one: the agent does not read it.
fn own_folder_copy<'a>(
    rt: &Runtime,
    inventory: &'a Inventory,
    req: &AgentOffRequest,
) -> Result<(&'a InstalledSkillDto, &'a DeploymentDto), CoreError> {
    let skill = ops::resolve_skill(inventory, &req.deployment_id)?;
    let copy = copies_read(rt, skill, &req.agent, Some(&req.deployment_id))
        .into_iter()
        .find(|_| parks_own_copy(rt, skill, &req.agent))
        .ok_or_else(|| does_not_read(rt, &req.agent))?;
    Ok((skill, copy))
}

fn does_not_read(rt: &Runtime, agent: &AgentId) -> CoreError {
    CoreError::new(
        ErrorCode::Unsupported,
        format!("{} does not read this copy.", harness_label(rt, agent)),
    )
}

fn scan_target(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
) -> Result<Inventory, CoreError> {
    ops::scan(
        rt,
        ctx,
        &ScanRequest {
            skills: req.deployment_id.skill_name().into_iter().collect(),
            timings: false,
            ..Default::default()
        },
    )
}

/// The agent's own switch that turns the copy `req` names `off`, or on, if it
/// has one. Fails for a skill that only the agent's app loads, off only.
fn switch_in(
    rt: &Runtime,
    inventory: &Inventory,
    req: &AgentOffRequest,
    off: bool,
) -> Result<Option<Switch>, CoreError> {
    let skill = ops::resolve_skill(inventory, &req.deployment_id)?;
    if let Some(why) = off
        .then(|| app_only_refusal(rt, skill, &req.agent))
        .flatten()
    {
        return Err(CoreError::new(ErrorCode::Unsupported, why));
    }
    let only = Some(&req.deployment_id);
    if let Some(project) = &req.project_path {
        if copies_in_repo(rt, skill, &req.agent, only, project)?.is_empty() {
            return Switch::for_home_skill(rt, skill, only, &req.agent, project).map(Some);
        }
    }
    let copy = skill.deployments.iter().find(|d| d.id == req.deployment_id);
    if let Some(copy) = copy {
        check_project_agent(rt, copy, &req.agent)?;
        if off && parks_own_copy(rt, skill, &req.agent) {
            return Ok(None);
        }
        let switch = Switch::find(rt, skill, copy, &req.agent);
        if switch.is_none()
            && copy.root.scope != RootScope::Global
            && copy.root.kind != RootKind::Parked
        {
            return Err(does_not_read(rt, &req.agent));
        }
        return Ok(switch);
    }
    Ok(None)
}

/// Whether a repo setting can apply to a skill installed at home.
pub fn check_home_agent(rt: &Runtime, agent: &AgentId) -> Result<(), CoreError> {
    if matches!(agent.as_str(), AgentId::CLAUDE_CODE | AgentId::OPEN_CODE) {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::Unsupported,
        format!(
            "{} has no setting for a global skill in just one repo.",
            harness_label(rt, agent)
        ),
    ))
}

pub(crate) fn check_project_agent(
    rt: &Runtime,
    copy: &DeploymentDto,
    agent: &AgentId,
) -> Result<(), CoreError> {
    if copy.root.scope != RootScope::Global
        && copy.root.kind != RootKind::Parked
        && !crate::harness_switch::has_setting_for(agent, false, false)
    {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "{} has no setting to turn one skill off or on in just this repo.",
                harness_label(rt, agent)
            ),
        ));
    }
    Ok(())
}

/// Fails with what to do instead when the copy `req` names came with a plugin
/// and the agent has no switch for it: it can be neither parked nor unparked.
fn refuse_plugin_copy(
    rt: &Runtime,
    inventory: &Inventory,
    req: &AgentOffRequest,
    off: bool,
) -> Result<(), CoreError> {
    let skill = ops::resolve_skill(inventory, &req.deployment_id)?;
    let refused = skill
        .deployments
        .iter()
        .find(|copy| copy.id == req.deployment_id)
        .filter(|copy| Switch::find(rt, skill, copy, &req.agent).is_none())
        .and_then(|copy| plugin_refusal(rt, &skill.name, copy, &req.agent, off));
    refused.map_or(Ok(()), |reason| {
        Err(CoreError::new(ErrorCode::Unsupported, reason))
    })
}

/// The copy `req` names, when it is parked from the agent's folder and the
/// agent reads no other: the skill is already off.
fn already_parked<'a>(
    rt: &Runtime,
    skill: &'a InstalledSkillDto,
    req: &AgentOffRequest,
) -> Option<&'a DeploymentDto> {
    skill
        .deployments
        .iter()
        .find(|copy| copy.id == req.deployment_id && parked_from(copy, &req.agent))
        .filter(|_| copies_read(rt, skill, &req.agent, None).is_empty())
}

fn already_off(rt: &Runtime, switch: &Switch) -> Option<String> {
    switch.is_off(rt).then(|| {
        let (why, _) = switch.already(rt, false, &harness_label(rt, &switch.agent));
        format!("{} is {why}", switch.skill)
    })
}

/// Why a turn-on cannot reach a project's copy of `skill`, or only `only`:
/// that project's own settings turn it off.
pub(crate) fn off_by_project(
    rt: &Runtime,
    skill: &InstalledSkillDto,
    only: Option<&crate::identity::DeploymentId>,
    agent: &AgentId,
) -> Option<CoreError> {
    let by = skill
        .deployments
        .iter()
        .filter(|copy| only.is_none_or(|id| *id == copy.id))
        .flat_map(|copy| &copy.agent_settings)
        .find(|by| by.agent == *agent && by.project.is_some())?;
    Some(CoreError::new(
        ErrorCode::Unsupported,
        format!(
            "{} turns this copy off for {}. Change it there by hand.",
            by.file.display(),
            harness_label(rt, agent)
        ),
    ))
}

fn refusal(reason: impl Into<String>, off_everywhere: bool) -> AgentOffRefusal {
    AgentOffRefusal {
        reason: reason.into(),
        off_everywhere,
        already_off: false,
    }
}

fn turn_off_for_agent_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
) -> Result<AgentOffOutcome, CoreError> {
    ctx.checkpoint()?;
    let inventory = scan_target(rt, ctx, req)?;
    if let Some(switch) = switch_in(rt, &inventory, req, true)? {
        let (event_id, open_sessions) = switch.set(rt, ctx, true)?.unzip();
        return Ok(AgentOffOutcome {
            event_id,
            deployment_id: req.deployment_id.clone(),
            settings_file: Some(switch.file(rt)),
            exceptions: switch.exceptions(rt, false),
            open_sessions,
            skill: switch.skill,
            agent: req.agent.clone(),
            parked_path: None,
        });
    }
    let skill = ops::resolve_skill(&inventory, &req.deployment_id)?;
    if let Some(copy) = already_parked(rt, skill, req) {
        return Ok(AgentOffOutcome {
            event_id: None,
            deployment_id: req.deployment_id.clone(),
            skill: skill.name.clone(),
            agent: req.agent.clone(),
            settings_file: None,
            parked_path: Some(copy.path.clone()),
            open_sessions: None,
            exceptions: Vec::new(),
        });
    }
    refuse_plugin_copy(rt, &inventory, req, true)?;
    let targets = Targets::of(inventory);
    let (skill, copy) = own_folder_copy(rt, &targets.inventory, req)?;
    refuse_shared_park(rt, &targets, skill, copy, &req.agent)?;
    let parked = ops::park(
        rt,
        ctx,
        &ParkRequest {
            deployment_id: copy.id.clone(),
        },
    )?;
    let event_id = parked.event_id.ok_or_else(|| {
        CoreError::new(ErrorCode::DriftConflict, "another change parked it first")
    })?;
    Ok(AgentOffOutcome {
        event_id: Some(event_id),
        deployment_id: req.deployment_id.clone(),
        skill: skill.name.clone(),
        agent: req.agent.clone(),
        settings_file: None,
        parked_path: Some(parked.parked_path),
        open_sessions: Some(after_folder_move(rt, &req.agent)),
        exceptions: Vec::new(),
    })
}

/// [`after_folder_move`] for the agent that owns the folder `kind`; `None`
/// for a folder that belongs to no single agent.
pub(crate) fn after_owner_folder_move(rt: &Runtime, kind: &RootKind) -> Option<OpenSessions> {
    kind.owner().map(|owner| after_folder_move(rt, owner))
}

/// What `agent`'s open sessions do after a skill folder it reads moved.
pub(crate) fn after_folder_move(rt: &Runtime, agent: &AgentId) -> OpenSessions {
    rt.ports
        .catalog
        .get(agent)
        .map_or(OpenSessions::Restart, |facts| {
            facts.open_sessions.after_folder.clone()
        })
}

fn harness_label(rt: &Runtime, id: &AgentId) -> String {
    rt.ports
        .catalog
        .get(id)
        .map_or_else(|| id.as_str().to_string(), |f| f.display_name.clone())
}

fn scope_level(scope: &RootScope) -> ScopeLevel {
    match scope {
        RootScope::Global => ScopeLevel::Global,
        RootScope::Project(_) => ScopeLevel::Project,
    }
}

/// The agents that read the shared folder at `deployment`'s scope, in split
/// order: harnesses whose catalog reads the Universal root, plus harnesses
/// that reach it through a link. A harness with a real copy of its own is
/// not a reader.
pub(crate) fn readers(
    rt: &Runtime,
    skill: &InstalledSkillDto,
    deployment: &DeploymentDto,
) -> Vec<AgentId> {
    let level = scope_level(&deployment.root.scope);
    let own_deployments = |harness: &AgentId| {
        skill
            .deployments
            .iter()
            .filter(|d| {
                d.root.scope == deployment.root.scope
                    && d.plugin.is_none()
                    && matches!(&d.root.kind, RootKind::Harness(folder) if folder.agent() == harness)
            })
            .collect::<Vec<_>>()
    };
    crate::harness::BUILTIN_HARNESSES
        .iter()
        .filter(|row| row.supports_install())
        .map(|row| AgentId::from(row.agent.cli_name()))
        .filter(|harness| {
            let reads_root = rt.ports.catalog.get(harness).is_some_and(|facts| {
                facts
                    .roots
                    .iter()
                    .any(|root| root.role == RootRole::Universal && root.level == level)
            });
            let own = own_deployments(harness);
            let reaches_by_link = |d: &&DeploymentDto| d.is_symlink || d.shared_via_whole_dir_link;
            let has_own_copy = own.iter().any(|d| !reaches_by_link(d));
            !has_own_copy && (reads_root || own.iter().any(reaches_by_link))
        })
        .collect()
}

fn files_of(copy: &DeploymentDto) -> &Path {
    copy.resolved_path.as_deref().unwrap_or(&copy.path)
}

/// [`readers`] that still load the skill: a deny, a parked copy, or a
/// `disabled_readers` row drops the agent so auto-split does not create a
/// copy it would never use.
pub(crate) fn enabled_readers(
    rt: &Runtime,
    skill: &InstalledSkillDto,
    deployment: &DeploymentDto,
) -> Vec<AgentId> {
    let target = files_of(deployment);
    readers(rt, skill, deployment)
        .into_iter()
        .filter(|agent| {
            rt.ports.catalog.get(agent).is_some_and(|facts| {
                skill.deployments.iter().any(|other| {
                    other.root.kind != RootKind::Parked
                        && files_of(other) == target
                        && crate::ops_skill_links::agent_loads_copy(other, facts)
                })
            })
        })
        .collect()
}
