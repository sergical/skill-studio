//! `turn_off_for_agent`: turns a skill off for one agent. [`turn_off_way`]
//! decides how, for the CLI, MCP and the desktop alike. An agent with a switch
//! of its own (`ops_agent_switch`) gets one line in its settings file, and
//! `turn_on_for_agent` takes it out again. A copy in the agent's own folder is
//! parked.
//!
//! For the rest, the shared folder cannot hide a skill from one reader, so the op
//! splits it (a real copy for every agent that reads the folder) and then
//! parks the chosen agent's copy.
//!
//! Both steps run in the split's one session, under one lease. The split's
//! journal row is the row Activity shows, marked `agent_off` from the start;
//! the park step adds a `park` row of its own (the shared
//! `ops::park_found_copy`), so `unpark` brings the copy back like any other
//! parked copy. One undo (`restore_event`) of the split row puts the shared
//! folder back and removes the per-agent copies and the parked copy.

use std::path::{Path, PathBuf};

use crate::agent::agent_writes::{
    is_shared_folder_copy, refuse_shared_park, refuse_shared_unpark, Targets,
};
use crate::dto::{
    AgentOffCheck, AgentOffOutcome, AgentOffRefusal, AgentOffRequest, AgentOnOutcome,
    DeploymentDto, InstalledSkillDto, Inventory, OpenSessions, ParkCheckRequest, ParkRequest,
    ScanRequest, SplitRequest, TurnOffWay, UnparkRequest,
};
use crate::error::{CoreError, ErrorCode};
use crate::harness::{deployment_visible_to, RootRole, ScopeLevel};
use crate::identity::{
    AgentId, BackingRelationship, EventId, LifecycleOwnerKind, RootKind, RootScope, SkillName,
    PARKED_ROOT_RELATIVE,
};
use crate::ops::{self, Operation, Outcome, ParkedCopy};
use crate::ops_agent_switch::{plugin_refusal, Switch, SwitchPlan};
use crate::ops_split::{is_whole_folder_link, split_body, split_target_root, AgentOffHook};
use crate::ports::{MutationSession, OpContext, Runtime};

impl Outcome for AgentOffCheck {}

impl Outcome for AgentOffOutcome {
    fn event_id(&self) -> Option<crate::identity::EventId> {
        Some(self.event_id.clone())
    }
}

impl Outcome for AgentOnOutcome {
    fn event_id(&self) -> Option<EventId> {
        self.event_id.clone()
    }
}

/// How `agent` loses `copy`, which it reads: in its own settings when they can
/// hide it, else by parking the copy in its own folder, else by a split.
pub(crate) fn turn_off_way(
    rt: &Runtime,
    skill: &InstalledSkillDto,
    agent: &AgentId,
    copy: &DeploymentDto,
) -> TurnOffWay {
    let global = copy.root.scope == RootScope::Global;
    if global && parks_own_copy(rt, skill, agent) {
        TurnOffWay::Park
    } else if crate::harness_switch::has_setting_for(agent, global, copy.plugin.is_some()) {
        TurnOffWay::Setting
    } else if is_link(copy) || is_shared_folder_copy(copy) {
        TurnOffWay::Split
    } else {
        TurnOffWay::Park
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

/// Turns the copy `req` names off for `req.agent`, the [`turn_off_way`].
///
/// Preconditions of the split, all checked before the first write ([`plan`]): the
/// deployment is the live Universal folder; it is not a plugin copy and not
/// managed by dotagents (whose `install` would put the shared folder back);
/// `agent` reads the shared folder in that scope; no reader's skills folder
/// is a whole-folder link into it; `agent` reads no other folder the split
/// would put a copy in (`OpenCode` and Grok Build also read the Claude Code
/// folder, Grok Build the Codex folder); no other reader has the
/// skill off in its own settings; and nothing is parked yet for `agent`'s
/// copy of this skill.
///
/// Sequence, in one session: `split` for every agent that reads the folder,
/// then park `agent`'s new copy. If the park step fails, the split is rolled
/// back inside the session, so a failure leaves the shared folder as it was
/// and writes no undoable row.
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

/// Before an unconfirmed CLI write, flag a tracked setting or a split.
pub fn require_confirmation(
    rt: &Runtime,
    ctx: &OpContext,
    req: &AgentOffRequest,
    off: bool,
) -> Result<(), CoreError> {
    let inventory = scan_target(rt, ctx, req)?;
    if let Some(switch) = switch_in(rt, &inventory, req, off)? {
        return switch.require_confirmation(rt, ctx, "--confirm");
    }
    if off {
        refuse_plugin_copy(rt, &inventory, req, true)?;
        if way_in(rt, &inventory, req)? == TurnOffWay::Split {
            return Err(CoreError::new(ErrorCode::InvalidRequest,
                "Review turn-off --dry-run, then pass --confirm. This splits the shared skill and stops source updates for the copies."));
        }
    }
    Ok(())
}

fn way_in(
    rt: &Runtime,
    inventory: &Inventory,
    req: &AgentOffRequest,
) -> Result<TurnOffWay, CoreError> {
    Ok(if switch_in(rt, inventory, req, true)?.is_some() {
        TurnOffWay::Setting
    } else if own_folder_copy(rt, inventory, req)?.is_some() {
        TurnOffWay::Park
    } else {
        TurnOffWay::Split
    })
}

/// What to know before the user confirms: the refusal `turn_off_for_agent`
/// would give, and whether git tracks the shared folder. Reads only.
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
    if let Some(switch) = switch_in(rt, &inventory, req, off)? {
        let checked = match off.then(|| already_off(rt, &switch)).flatten() {
            Some(why) => Err(why),
            None => switch.check(rt, off).map_err(|error| error.message),
        };
        let (exceptions, why) = match checked {
            Ok(exceptions) => (exceptions, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        return Ok(AgentOffCheck {
            exceptions,
            refusal: why.map(|why| refusal(why, false)),
            way: TurnOffWay::Setting,
            settings_file: Some(switch.file(rt)),
            git_tracked: switch.tracked(rt, ctx),
            project: switch.project,
        });
    }
    // Preview only: fold pending reconcile Adds/Removes into the reader
    // list so `--dry-run` matches confirm without writing those links.
    let targets = Targets::of(inventory);
    let way = way_in(rt, &targets.inventory, req)?;
    let refusal = refusal_in(rt, &targets, req, PendingLinks::Include)?;
    let park = ops::park_check(
        rt,
        ctx,
        &ParkCheckRequest {
            deployment_id: req.deployment_id.clone(),
        },
    )?;
    Ok(AgentOffCheck {
        refusal,
        way,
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
/// settings hide, if there are any.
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

/// The copy `req` names, when it lies in the agent's own folder and a
/// turn-off parks it.
fn own_folder_copy<'a>(
    rt: &Runtime,
    inventory: &'a Inventory,
    req: &AgentOffRequest,
) -> Result<Option<(&'a InstalledSkillDto, &'a DeploymentDto)>, CoreError> {
    let skill = ops::resolve_skill(inventory, &req.deployment_id)?;
    Ok(copies_read(rt, skill, &req.agent, Some(&req.deployment_id))
        .into_iter()
        .find(|copy| {
            copy.plugin.is_none() && turn_off_way(rt, skill, &req.agent, copy) == TurnOffWay::Park
        })
        .map(|copy| (skill, copy)))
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
/// has one.
fn switch_in(
    rt: &Runtime,
    inventory: &Inventory,
    req: &AgentOffRequest,
    off: bool,
) -> Result<Option<Switch>, CoreError> {
    let skill = ops::resolve_skill(inventory, &req.deployment_id)?;
    if let Some(project) = &req.project_path {
        return Switch::for_home_skill(rt, skill, Some(&req.deployment_id), &req.agent, project)
            .map(Some);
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
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                format!("{} does not read this copy.", harness_label(rt, &req.agent)),
            ));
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
/// and the agent has no switch for it: it can be neither split nor unparked.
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

pub(crate) struct Plan {
    skill: SkillName,
    pub(crate) harnesses: Vec<AgentId>,
    agent_copy: PathBuf,
}

fn refusal(reason: impl Into<String>, off_everywhere: bool) -> AgentOffRefusal {
    AgentOffRefusal {
        reason: reason.into(),
        off_everywhere,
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
        if let Some(why) = already_off(rt, &switch) {
            return Err(CoreError::new(ErrorCode::Unsupported, why));
        }
        let (event_id, open_sessions) = switch.set(rt, ctx, true)?.ok_or_else(|| {
            CoreError::new(
                ErrorCode::DriftConflict,
                "another change turned it off first",
            )
        })?;
        return Ok(AgentOffOutcome {
            event_id,
            deployment_id: req.deployment_id.clone(),
            settings_file: Some(switch.file(rt)),
            exceptions: switch.exceptions(rt, false),
            open_sessions,
            skill: switch.skill,
            agent: req.agent.clone(),
            copies: Vec::new(),
            parked_path: None,
            update_note: None,
        });
    }
    refuse_plugin_copy(rt, &inventory, req, true)?;
    let targets = Targets::of(inventory);
    if let Some((skill, copy)) = own_folder_copy(rt, &targets.inventory, req)? {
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
        return Ok(AgentOffOutcome {
            event_id,
            deployment_id: req.deployment_id.clone(),
            skill: skill.name.clone(),
            agent: req.agent.clone(),
            settings_file: None,
            copies: Vec::new(),
            parked_path: Some(parked.parked_path),
            update_note: None,
            open_sessions: after_folder_move(rt, &req.agent),
            exceptions: Vec::new(),
        });
    }
    // Plan after `MutationSession::begin` reconciles split folders. A plan
    // built from a pre-begin scan can miss an agent that only reaches the
    // skill through a link the session-start reconcile is about to add
    // (Claude Code has no Universal root in the catalog), and the under-lease
    // check then returns DriftConflict on the first try.
    let park =
        |rt: &Runtime,
         ctx: &OpContext,
         session: &mut MutationSession,
         split_event: &EventId,
         plan: &Plan| { park_agent_copy(rt, ctx, session, split_event, plan, &req.agent) };
    let hook = AgentOffHook {
        agent: &req.agent,
        park: &park,
    };
    let (split, parked_path) = split_body(
        rt,
        ctx,
        &SplitRequest {
            deployment_id: req.deployment_id.clone(),
            // Filled from the post-reconcile inventory inside `split_body`.
            harnesses: Vec::new(),
        },
        Some(&hook),
    )?;
    let parked_path = parked_path.ok_or_else(|| {
        CoreError::new(ErrorCode::Io, "the split finished without parking a copy")
    })?;
    Ok(AgentOffOutcome {
        event_id: split.event_id,
        deployment_id: split.deployment_id,
        skill: split.skill,
        agent: req.agent.clone(),
        settings_file: None,
        copies: split.copies,
        parked_path: Some(parked_path),
        update_note: Some(split.update_note),
        open_sessions: after_folder_move(rt, &req.agent),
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

/// "Codex", "Codex and Claude Code", "A, B and C".
fn join_labels(labels: &[String]) -> String {
    match labels {
        [] => String::new(),
        [only] => only.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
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

/// The harnesses whose skills folder `agent` also reads, and where the
/// split would leave a copy of the skill: it writes one for every reader,
/// and a real copy already there stays. `agent` would still load that copy
/// after its own is parked.
fn cross_readers(
    rt: &Runtime,
    skill: &InstalledSkillDto,
    deployment: &DeploymentDto,
    agent: &AgentId,
    harnesses: &[AgentId],
) -> Vec<AgentId> {
    let scope = &deployment.root.scope;
    let level = scope_level(scope);
    let Some(facts) = rt.ports.catalog.get(agent) else {
        return Vec::new();
    };
    let cross_roots: Vec<PathBuf> = facts
        .roots
        .iter()
        .filter(|root| root.role == RootRole::CrossHarness && root.level == level)
        .map(|root| match scope {
            RootScope::Global => rt.scope.global_root_path(Path::new(&root.relative_path)),
            RootScope::Project(project) => project.0.join(&root.relative_path),
        })
        .collect();
    crate::harness::BUILTIN_HARNESSES
        .iter()
        .filter(|row| row.supports_install())
        .map(|row| AgentId::from(row.agent.cli_name()))
        .filter(|other| other != agent)
        .filter(|other| {
            let Some(root) = split_target_root(rt, scope, other) else {
                return false;
            };
            cross_roots.contains(&root)
                && (harnesses.contains(other)
                    || skill.deployments.iter().any(|d| {
                        d.root.scope == *scope
                            && d.plugin.is_none()
                            && !d.is_symlink
                            && d.path.parent() == Some(root.as_path())
                    }))
        })
        .collect()
}

/// The readers other than `agent` that have the skill off in their own
/// settings: Codex by the path of its `SKILL.md`, `OpenCode` by name. The split
/// gives Codex a copy at a new path, which its path-based rule no longer
/// covers.
fn config_off_readers(
    rt: &Runtime,
    deployment: &DeploymentDto,
    agent: &AgentId,
    harnesses: &[AgentId],
) -> Vec<AgentId> {
    let fs = rt.ports.fs.as_ref();
    harnesses
        .iter()
        .filter(|harness| *harness != agent)
        .filter(|harness| match harness.as_str() {
            AgentId::CODEX => {
                let skill_md = deployment.path.join("SKILL.md");
                ops::codex_disabled_skill_md_paths(fs, &rt.scope.codex_home)
                    .contains(&ops::codex_path_form(fs, &skill_md))
            }
            AgentId::OPEN_CODE => {
                let copy = crate::harness_switch::SkillCopy {
                    dir: &deployment.path,
                    header: None,
                    project: deployment.root.scope.project(),
                    one_of_several: false,
                    plugin: None,
                };
                crate::harness_switch::AgentSettings::read(fs, &rt.scope, &mut |_| {})
                    .turned_off(fs, harness, &copy)
                    .is_some()
            }
            _ => false,
        })
        .cloned()
        .collect()
}

fn resolved_destination(
    fs: &dyn crate::ports::ScopeFs,
    path: &Path,
    links: u8,
) -> Result<PathBuf, CoreError> {
    match fs.canonicalize(path) {
        Ok(path) => return Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(CoreError::io(path, e)),
    }
    match fs.symlink_metadata(path) {
        Ok(facts) if facts.kind == crate::ports::FileKind::Symlink => {
            if links == 0 {
                return Err(
                    CoreError::new(ErrorCode::Io, "too many links in agent folder").at(path),
                );
            }
            let target = fs.read_link(path).map_err(|e| CoreError::io(path, e))?;
            let target = if target.is_absolute() {
                target
            } else {
                path.parent().unwrap_or(path).join(target)
            };
            resolved_destination(fs, &target, links - 1)
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CoreError::io(path, e)),
        _ => {
            let parent = path.parent().ok_or_else(|| {
                CoreError::new(ErrorCode::Io, "agent folder has no existing parent").at(path)
            })?;
            Ok(
                resolved_destination(fs, parent, links)?.join(path.file_name().ok_or_else(
                    || CoreError::new(ErrorCode::Io, "agent folder has no name").at(path),
                )?),
            )
        }
    }
}

pub(crate) fn refuse_shared_agent_roots(
    rt: &Runtime,
    scope: &RootScope,
    agent: &AgentId,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let Some(root) = split_target_root(rt, scope, agent) else {
        return Ok(());
    };
    let destination = resolved_destination(fs, &root, 40)?;
    for other in crate::harness::BUILTIN_HARNESSES
        .iter()
        .filter(|row| row.supports_install())
        .map(|row| AgentId::from(row.agent.cli_name()))
        .filter(|id| id != agent)
    {
        let Some(other_root) = split_target_root(rt, scope, &other) else {
            continue;
        };
        if resolved_destination(fs, &other_root, 40)? == destination {
            return Err(CoreError::new(ErrorCode::Unsupported, format!("{} and {} use the same skills folder ({}). Give each agent a separate folder before turning this skill off for one agent.", harness_label(rt, agent), harness_label(rt, &other), destination.display())).at(&root));
        }
    }
    Ok(())
}

/// Plans the turn-off from the inventory taken after session-start reconcile.
pub(crate) fn plan_under_lease(
    rt: &Runtime,
    inventory: &Inventory,
    deployment_id: &crate::identity::DeploymentId,
    agent: &AgentId,
) -> Result<Plan, CoreError> {
    // After reconcile, only agents that still reach the shared copy count.
    // Pending-link hypothetics must not reintroduce a folder that could not
    // be linked (read-only / unreadable), or confirm tries to write there.
    plan_from_inventory(
        rt,
        inventory,
        &AgentOffRequest {
            project_path: None,
            deployment_id: deployment_id.clone(),
            agent: agent.clone(),
        },
        PendingLinks::Ignore,
    )?
    .map_err(|refused| CoreError::new(ErrorCode::Unsupported, refused.reason))
}

/// The refusal `turn_off_for_agent` would give for a copy the agent's own
/// settings cannot hide, read from `targets`.
pub(crate) fn refusal_in(
    rt: &Runtime,
    targets: &Targets,
    req: &AgentOffRequest,
    pending: PendingLinks,
) -> Result<Option<AgentOffRefusal>, CoreError> {
    if let Some((skill, copy)) = own_folder_copy(rt, &targets.inventory, req)? {
        return Ok(refuse_shared_park(rt, targets, skill, copy, &req.agent)
            .err()
            // Parking this copy turns it off for each of them.
            .map(|error| refusal(error.message, true)));
    }
    Ok(plan_from_inventory(rt, &targets.inventory, req, pending)?.err())
}

#[derive(Clone, Copy)]
pub(crate) enum PendingLinks {
    Include,
    Ignore,
}

/// Checks every precondition without writing. The inner `Err` is a refusal
/// with a plain reason; the outer `Err` is a failure to look.
fn plan_from_inventory(
    rt: &Runtime,
    inventory: &Inventory,
    req: &AgentOffRequest,
    pending: PendingLinks,
) -> Result<Result<Plan, AgentOffRefusal>, CoreError> {
    let skill = ops::resolve_skill(inventory, &req.deployment_id)?;
    let deployment = skill
        .deployments
        .iter()
        .find(|d| d.id == req.deployment_id)
        .ok_or_else(|| {
            inventory.missing_target(format_args!("copy with ID {}", req.deployment_id.as_str()))
        })?;
    let fs = rt.ports.fs.as_ref();
    let agent_label = harness_label(rt, &req.agent);

    if let Some(reason) = plugin_refusal(rt, &skill.name, deployment, &req.agent, true) {
        return Ok(Err(refusal(reason, false)));
    }
    if deployment.root.kind != RootKind::Universal
        || deployment.backing != BackingRelationship::Canonical
        || deployment.is_symlink
    {
        return Ok(Err(refusal(
            "this is not a live copy in the shared folder, so there is nothing to turn off for one agent",
            false,
        )));
    }
    if matches!(
        deployment.owner_kind,
        LifecycleOwnerKind::Dotagents
            | LifecycleOwnerKind::WildcardDotagents
            | LifecycleOwnerKind::Ambiguous
    ) {
        return Ok(Err(refusal(
            format!(
                "dotagents manages this skill, and `dotagents install` would undo a change for {agent_label} only. Turn it off for every agent instead."
            ),
            true,
        )));
    }

    let universal_root = deployment.path.parent().ok_or_else(|| {
        CoreError::new(ErrorCode::Io, "a Universal folder copy path has no parent")
            .at(&deployment.path)
    })?;
    let canonical_universal_root = fs
        .canonicalize(universal_root)
        .map_err(|e| CoreError::io(universal_root, e))?;
    let mut harnesses = readers(rt, skill, deployment);
    if matches!(pending, PendingLinks::Include) {
        // Preview: add agents reconcile would still link, and drop agents
        // whose only reach is a link reconcile would remove (Claude Code
        // has no Universal root; do not drop a Universal reader).
        let adjustments = crate::ops_materialize::pending_link_adjustments(
            rt,
            &canonical_universal_root,
            &skill.name,
        );
        for agent in adjustments.add {
            if !harnesses.contains(&agent) {
                harnesses.push(agent);
            }
        }
        let level = scope_level(&deployment.root.scope);
        harnesses.retain(|agent| {
            if !adjustments.remove.contains(agent) {
                return true;
            }
            rt.ports.catalog.get(agent).is_some_and(|facts| {
                facts
                    .roots
                    .iter()
                    .any(|root| root.role == RootRole::Universal && root.level == level)
            })
        });
    }
    if !harnesses.contains(&req.agent) {
        return Ok(Err(refusal(
            format!(
                "{agent_label} does not read the shared folder here, so there is nothing to turn off for it"
            ),
            false,
        )));
    }
    for harness in &harnesses {
        let Some(root) = split_target_root(rt, &deployment.root.scope, harness) else {
            continue;
        };
        if is_whole_folder_link(fs, &root, &canonical_universal_root) {
            return Ok(Err(refusal(
                format!(
                    "{} is a link to the shared folder, so {} has no folder of its own to hold a copy. Turn it off for every agent instead.",
                    root.display(),
                    harness_label(rt, harness)
                ),
                true,
            )));
        }
    }

    if let Err(error) = refuse_shared_agent_roots(rt, &deployment.root.scope, &req.agent) {
        return if error.code == ErrorCode::Unsupported {
            Ok(Err(refusal(error.message, true)))
        } else {
            Err(error)
        };
    }

    let also_read = cross_readers(rt, skill, deployment, &req.agent, &harnesses);
    if !also_read.is_empty() {
        let folders: Vec<String> = also_read.iter().map(|id| harness_label(rt, id)).collect();
        return Ok(Err(refusal(
            format!(
                "{agent_label} also reads the {} {}, so it would still load {}. Turn it off for every agent instead.",
                join_labels(&folders),
                if folders.len() == 1 { "folder" } else { "folders" },
                skill.name.0
            ),
            true,
        )));
    }

    let config_off = config_off_readers(rt, deployment, &req.agent, &harnesses);
    if !config_off.is_empty() {
        let labels: Vec<String> = config_off.iter().map(|id| harness_label(rt, id)).collect();
        return Ok(Err(refusal(
            format!(
                "{} already has {} off in its own settings, and a copy made for {agent_label} could turn it back on there. Turn it off for every agent instead.",
                join_labels(&labels),
                skill.name.0
            ),
            true,
        )));
    }

    let agent_root =
        split_target_root(rt, &deployment.root.scope, &req.agent).ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidRequest,
                format!("`{}` has no skills folder to copy into", req.agent.as_str()),
            )
        })?;
    if fs
        .symlink_metadata(&parked_dir(
            rt,
            &deployment.root.scope,
            &req.agent,
            &agent_root.join(&skill.name.0),
            &skill.name,
        )?)
        .is_ok()
    {
        return Ok(Err(refusal(
            format!(
                "a parked copy of this skill from {agent_label} already exists; turn it on or delete it first"
            ),
            false,
        )));
    }
    Ok(Ok(Plan {
        skill: skill.name.clone(),
        harnesses,
        agent_copy: agent_root.join(&skill.name.0),
    }))
}

/// Where a plain park of `agent`'s copy at `path` would put it.
fn parked_dir(
    rt: &Runtime,
    scope: &RootScope,
    agent: &AgentId,
    path: &Path,
    skill: &SkillName,
) -> Result<PathBuf, CoreError> {
    let origin = crate::identity::RootRef {
        scope: scope.clone(),
        kind: RootKind::Harness(ops::own_folder_holding(rt, scope, agent, path)),
    };
    let project_key = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(crate::park_layout::project_key(
            &rt.ports
                .fs
                .canonicalize(&project.0)
                .unwrap_or_else(|_| project.0.clone()),
        )),
    };
    let parked_root = rt.scope.home.lexical.join(PARKED_ROOT_RELATIVE);
    crate::park_layout::parked_slot_dir(&parked_root, &origin, project_key.as_deref())
        .map(|slot| slot.join(&skill.0))
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::Unsupported,
                format!("{}'s copy cannot be parked", agent.as_str()),
            )
        })
}

/// Parks `agent`'s fresh copy with the same steps `ops::park` runs, then
/// teaches the split row's inverse about the parked copy and its `.origin`
/// note, so the one undo removes them too.
///
/// The session's inventory predates the split, so it is scanned again to
/// see the new copy.
fn park_agent_copy(
    rt: &Runtime,
    ctx: &OpContext,
    session: &mut MutationSession,
    split_event: &EventId,
    plan: &Plan,
    agent: &AgentId,
) -> Result<ParkedCopy, CoreError> {
    session.fresh = ops::scan_inner(
        rt,
        ctx,
        &ScanRequest {
            skills: vec![plan.skill.clone()],
            timings: false,
            ..Default::default()
        },
    )?;
    let copy = find_copy(rt, session, &plan.agent_copy).ok_or_else(|| {
        CoreError::new(
            ErrorCode::Io,
            format!(
                "the {} copy is not in the scan after the split",
                agent.as_str()
            ),
        )
        .at(&plan.agent_copy)
    })?;
    ops::refuse_unparkable(&copy)?;
    let skill = ops::resolve_skill(&session.fresh, &copy.id)?.clone();
    let parked = match ops::park_found_copy(rt, ctx, session, &copy, &skill) {
        Ok(parked) => parked,
        Err(e) => {
            // The move may have happened before the failure (the journal
            // write after it); put the copy back so the split rollback sees it.
            if let Ok(dir) = parked_dir(rt, &copy.root.scope, agent, &copy.path, &skill.name) {
                bring_back(rt, session, &dir, &copy.path);
            }
            return Err(e);
        }
    };
    if let Err(e) = record_parked_copy(rt, session, split_event, agent, &parked) {
        if bring_back(rt, session, &parked.parked_dir, &copy.path) {
            let _ = session.store.patch_payload(
                &session.guard,
                &parked.event_id,
                serde_json::json!({ crate::events::ROLLED_BACK_PAYLOAD_KEY: true }),
            );
        }
        return Err(e);
    }
    Ok(parked)
}

/// Moves a parked copy back to `slot` when it is parked and the slot is
/// empty. Returns true when the copy is back; false leaves things as they are.
fn bring_back(rt: &Runtime, session: &MutationSession, parked: &Path, slot: &Path) -> bool {
    let fs = rt.ports.fs.as_ref();
    fs.symlink_metadata(slot).is_err()
        && fs.symlink_metadata(parked).is_ok()
        && crate::park_move::move_dir(rt, session, parked, slot).is_ok()
}

fn find_copy(rt: &Runtime, session: &MutationSession, path: &Path) -> Option<DeploymentDto> {
    let fs = rt.ports.fs.as_ref();
    let canonical = fs.canonicalize(path).ok();
    session
        .fresh
        .skills
        .iter()
        .flat_map(|skill| skill.deployments.iter())
        .find(|d| {
            d.path == path
                || canonical.as_ref().is_some_and(|canonical| {
                    fs.canonicalize(&d.path).ok().as_ref() == Some(canonical)
                })
        })
        .cloned()
}

/// Adds the parked copy and its `.origin` note to the split row's
/// `remove_copies`, so `restore_event` takes them down with the per-agent
/// copies, and records where it went in the row's `agent_off` marker.
fn record_parked_copy(
    rt: &Runtime,
    session: &mut MutationSession,
    split_event: &EventId,
    agent: &AgentId,
    parked: &ParkedCopy,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let record = session
        .store
        .get(split_event)?
        .ok_or_else(|| CoreError::new(ErrorCode::Io, "the split event is missing"))?;
    let mut copies: Vec<(PathBuf, crate::identity::Fingerprint)> = record
        .inverse
        .as_ref()
        .map(crate::events::parse_restore_remove_copies)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(path, hex)| {
            crate::identity::Fingerprint::parse(&hex)
                .ok()
                .map(|fingerprint| (path, fingerprint))
        })
        .collect();
    if let Some(fingerprint) = crate::events::fingerprint_path(fs, &parked.parked_dir)? {
        copies.push((parked.parked_dir.clone(), fingerprint));
    }
    if let Some(note) = &parked.origin_note {
        if let Some(fingerprint) = crate::events::fingerprint_path(fs, note)? {
            copies.push((note.clone(), fingerprint));
        }
    }
    let patch = crate::events::with_remove_copies(serde_json::json!({}), &copies);
    session
        .store
        .patch_inverse(&session.guard, split_event, patch)?;
    session.store.patch_payload(
        &session.guard,
        &parked.event_id,
        serde_json::json!({ crate::ops_undo_move::PART_OF_TURN_OFF: split_event.0 }),
    )?;
    session.store.patch_payload(
        &session.guard,
        split_event,
        serde_json::json!({
            "agent_off": { "agent": agent.as_str(), "parked_to": parked.parked_dir },
        }),
    )
}
