// ============================================================================
// Skill Studio - skill-agent-off-model
// Pure helpers for "Turn off for <Agent>": which Locations rows offer it, the
// confirm text, and what the dialog shows once the backend check answers.
// ============================================================================

import {
  HARNESS_CATALOG,
  agentDisplayName,
  basename,
  deploymentDisplayName,
  homeRelativePath,
} from "@skill-studio/lib";
import type {
  AgentOffCheck,
  AgentOffOutcome,
  AgentOnOutcome,
  AgentSwitched,
  Deployment,
  OpenSessions,
  SkillException,
  Toast,
} from "@skill-studio/lib";
import { SPLIT_HARNESSES } from "./skill-split-model";
import type { LocationAction, LocationRow, ScopeGroup } from "./skill-location-status";

export type TurnOffAction = Extract<LocationAction, { kind: "turn-off-agent" }>;
export type TurnOnAction = Extract<LocationAction, { kind: "turn-on-agent" }>;

/** The folder that holds the files a row shows: a link's target, or its own. */
function filesOf(row: LocationRow | null): string | undefined {
  return row?.deployment?.resolved_path ?? row?.deployment?.path;
}

/** Another agent's own copy goes off for a reader only in the reader's settings, for this scope. */
function turnOffReaderOf(
  copy: Deployment,
  group: ScopeGroup,
  row: LocationRow,
): TurnOffAction | null {
  const hasSetting = HARNESS_CATALOG.some(
    (each) => each.id === row.harness && each.hasSkillSetting,
  );
  if ((group.isGlobal && !hasSetting) || !row.switchOn || row.harness === "shared") return null;
  return {
    kind: "turn-off-agent",
    target: row.lifecycleTarget,
    agent: row.harness,
    agentLabel: row.harnessLabel,
    shared: copy,
    scopeLabel: group.label,
    projectPath: group.projectPath ?? null,
  };
}

/**
 * The "Turn off for <Agent>" action for one live agent row, or `null`. It names
 * the copy only; core's `turn_off_check` says how that goes off, or why not. A
 * reader shows the copy in the folder it reads, a link into the shared folder that folder's; any
 * other row shows its own. Of the plugins' skills only Codex can hide one alone, and an agent
 * hidden by its own setting is off.
 */
export function turnOffActionFor(group: ScopeGroup, row: LocationRow): TurnOffAction | null {
  if (row.kind === "shared" || row.kind === "parked") return null;
  if (row.kind === "plugin" && row.harness !== "codex") return null;
  if (!SPLIT_HARNESSES.includes(row.harness)) return null;
  if (row.readsFrom) return turnOffReaderOf(row.readsFrom, group, row);
  const own = row.deployment !== null && filesOf(row) !== filesOf(group.shared);
  const from = own ? row : group.shared;
  const folder = from?.deployment;
  if (!from || !folder || folder.disabled || folder.symlink_is_broken) return null;
  if (from.leftBehindLive) return null;
  if (!own && folder.backing.kind !== "canonical") return null;
  if (row.conditions.some((condition) => condition.level === "off")) return null;
  return {
    kind: "turn-off-agent",
    target: from.lifecycleTarget,
    agent: row.harness,
    agentLabel: row.harnessLabel,
    shared: folder,
    scopeLabel: group.label,
    projectPath: group.projectPath ?? null,
  };
}

/**
 * The confirm text: what the backend does, in the words the user sees. A
 * global skill goes off by name, so every project is affected, except in pi,
 * whose own list leaves project copies alone. A plugin's skill has a name of its own.
 */
export function turnOffConfirmText(
  skillName: string,
  {
    agent,
    agentLabel,
    shared,
    projectPath,
  }: Pick<TurnOffAction, "agent" | "agentLabel" | "shared" | "projectPath">,
  way: AgentOffCheck["way"],
): string {
  if (way === "park") {
    return `Skill Studio parks ${agentLabel}'s own copy of ${skillName}. ${agentLabel} stops seeing it until you turn it back on. Other agents do not read this copy.`;
  }
  if (way === "setting" && shared.plugin) {
    return `Skill Studio turns ${skillName} off in ${agentLabel}'s settings, and it stays off when the ${shared.plugin.name} plugin updates. The rest of the plugin stays on.`;
  }
  if (way === "setting") {
    const where =
      projectPath !== null || agent === "pi"
        ? ""
        : `, along with any project copy that has the same name`;
    return `Skill Studio turns ${skillName} off in ${agentLabel}'s settings${where}. Other agents keep it.`;
  }
  return `${skillName} is shared by every agent. To turn it off for ${agentLabel} only, Skill Studio gives each agent its own copy, then parks the ${agentLabel} copy. You will see one copy per agent from now on. After you turn the ${agentLabel} copy back on, it is a manual copy and Skill Studio will not update it.`;
}

/** What the dialog shows for a backend check: the normal confirm, or the refusal reason. */
export type TurnOffView =
  | { kind: "confirm" }
  | { kind: "refused"; reason: string; offEverywhere: boolean };

export function turnOffView(check: AgentOffCheck): TurnOffView {
  if (!check.refusal) return { kind: "confirm" };
  return {
    kind: "refused",
    reason: check.refusal.reason,
    offEverywhere: check.refusal.off_everywhere,
  };
}

/** Long enough to read what to do in the agent. */
const TO_DO_TOAST_MS = 8000;

/** Whether the agent's open sessions use the change, or the one thing the person does first. */
function openSessionsText(state: OpenSessions, agentLabel: string, now: "Off" | "On"): string {
  switch (state.state) {
    case "updated":
      return `${now} from the next message in open sessions.`;
    case "terminal_updated":
      return `${now} from the next message in open ${agentLabel} terminal sessions. Restart ${agentLabel} in other apps.`;
    case "command":
      return `Type ${state.command} in open ${agentLabel} sessions to apply this.`;
    case "restart":
      return `Restart open ${agentLabel} sessions to apply this.`;
  }
}

/** Where the change does not hold: the projects and the agent's own agents that have the skill
 * otherwise, and why, then the files that could not be read. */
export function exceptionsText(
  agentLabel: string,
  exceptions: SkillException[] | undefined,
): string | undefined {
  if (!exceptions?.length) return undefined;
  return exceptions.map((by) => exceptionText(agentLabel, by)).join(" ");
}

/** One place where an agent has the skill otherwise, and the settings file that says so. */
export function exceptionText(
  agentLabel: string,
  { project, in_home, own_agents: own = [], on, own_copy, file, unread, app }: SkillException,
): string {
  if (app)
    return file
      ? `Off in the terminal. The ${agentLabel} app has no setting for this and still loads it.`
      : `${agentLabel} loads it in the app only.`;
  const place = in_home
    ? " in your home folder and the projects in it"
    : project
      ? ` in ${basename(project)}`
      : "";
  if (file && unread) {
    const unknown = place
      ? `whether ${agentLabel} loads it${place}`
      : `what ${agentLabel} does by the rules there`;
    return `Skill Studio could not read ${homeRelativePath(file)}, so it does not know ${unknown}.`;
  }
  if (own_copy && project)
    return `${basename(project)} has its own copy, which this does not turn off for ${agentLabel}.`;
  const names = [own.slice(0, -1).join(", "), own.slice(-1).join("")].filter(Boolean).join(" and ");
  const many = own.length > 1;
  const who = names ? `${agentLabel}'s ${names} agent${many ? "s" : ""}` : agentLabel;
  const load = on && !many ? "loads" : "load";
  const does = on ? `still ${load}` : `${many ? "do" : "does"} not ${load}`;
  const by = file
    ? `: ${homeRelativePath(file)} turns it ${on ? "on" : "off"}${place ? " there" : ""}`
    : "";
  return `${who} ${does} it${place}${by}.`;
}

function switchedToast(
  title: string,
  message: string | undefined,
  state: OpenSessions | null,
): Omit<Toast, "id"> {
  const toDo = state !== null && state.state !== "updated";
  return { type: "success", title, message, ...(toDo && { duration: TO_DO_TOAST_MS }) };
}

/** The change is saved, and does not hold everywhere, or it is not known whether it does. */
function exceptToast(
  title: string,
  message: string,
  exceptions: SkillException[] | undefined,
): Omit<Toast, "id"> {
  const isKnown = exceptions?.some((by) => !by.unread);
  return {
    type: "warning",
    title: isKnown ? `${title}, but not everywhere` : title,
    message,
    duration: TO_DO_TOAST_MS,
  };
}

/** The skill, and the plugin when its copy came with one: a copy of your own can have the same name. */
function switchedSkillName(skillName: string, pluginName: string | null | undefined): string {
  return pluginName ? `${skillName} from the ${pluginName} plugin` : skillName;
}

/**
 * The toast after a successful turn-off. Activity holds the one undo. A parked copy is named, not
 * the skill: the agent can still read the skill from another folder.
 */
export function turnedOffToast(
  skillName: string,
  { agentLabel, shared }: Pick<TurnOffAction, "agentLabel" | "shared">,
  { copies, open_sessions, settings_file, exceptions }: AgentOffOutcome,
): Omit<Toast, "id"> {
  const sessions = openSessionsText(open_sessions, agentLabel, "Off");
  if (settings_file) {
    const title = `${switchedSkillName(skillName, shared.plugin?.name)} is off for ${agentLabel}`;
    const except = exceptionsText(agentLabel, exceptions);
    if (except) return exceptToast(title, `${except} ${sessions}`, exceptions);
    return switchedToast(title, `${sessions} Other agents keep it.`, open_sessions);
  }
  const kept = copies.length > 0 ? "Every other agent keeps its own copy. " : "";
  return switchedToast(
    `Parked the ${agentLabel} copy of ${skillName}`,
    `${kept}${sessions} Undo it from Activity.`,
    open_sessions,
  );
}

/** The toast after the agent's own switch turned the skill back on. */
export function turnedOnToast(
  skillName: string,
  { agentLabel, plugin }: Pick<TurnOnAction, "agentLabel" | "plugin">,
  { open_sessions, exceptions }: AgentOnOutcome,
): Omit<Toast, "id"> {
  const message = open_sessions ? openSessionsText(open_sessions, agentLabel, "On") : undefined;
  const title = `${switchedSkillName(skillName, plugin?.name)} is on for ${agentLabel}`;
  const except = exceptionsText(agentLabel, exceptions);
  if (except) {
    return exceptToast(title, [except, message].filter(Boolean).join(" "), exceptions);
  }
  return switchedToast(title, message, open_sessions);
}

/**
 * The toast after an undo turned the skill off or on for one agent. `movedCopy`: the undo parked
 * or put back the agent's own copy, so the title names that copy.
 */
export function undoneSwitchToast(
  skillName: string,
  { agent, plugin, on, open_sessions, exceptions }: AgentSwitched,
  movedCopy: boolean,
): Omit<Toast, "id"> {
  const agentLabel = agentDisplayName(agent);
  const message = openSessionsText(open_sessions, agentLabel, on ? "On" : "Off");
  if (!movedCopy) {
    // By a rule for everywhere the undo changed nothing for the agent.
    const isStill = exceptions?.some(
      (by) => !by.project && !by.in_home && !by.own_agents?.length && !by.unread && !by.app,
    );
    const state = `${isStill ? "still " : ""}${on ? "on" : "off"}`;
    const title = `${switchedSkillName(skillName, plugin)} is ${state} for ${agentLabel}`;
    const except = exceptionsText(agentLabel, exceptions);
    if (isStill) return { type: "warning", title, message: except, duration: TO_DO_TOAST_MS };
    if (except) return exceptToast(title, `${except} ${message}`, exceptions);
    return switchedToast(title, message, open_sessions);
  }
  const copy = `${agentLabel} copy of ${skillName}`;
  return switchedToast(on ? `The ${copy} is on` : `Parked the ${copy}`, message, open_sessions);
}

/**
 * The toast after a copy in one agent's own folder was parked, or `null` for the Universal folder.
 * It names the copy: the agent can still read the skill from another folder.
 */
export function parkedCopyToast(
  skillName: string,
  copy: Deployment,
  open_sessions: OpenSessions | null | undefined,
): Omit<Toast, "id"> | null {
  if (!open_sessions) return null;
  const agentLabel = deploymentDisplayName(copy.agent);
  const sessions = openSessionsText(open_sessions, agentLabel, "Off");
  return switchedToast(
    `Parked the ${agentLabel} copy of ${skillName}`,
    `${sessions} Undo it from Activity.`,
    open_sessions,
  );
}

/** The toast after a parked copy went back to one agent's own folder, or `null` for the Universal folder. */
export function unparkedCopyToast(
  skillName: string,
  parked: Deployment,
  open_sessions: OpenSessions | null | undefined,
): Omit<Toast, "id"> | null {
  if (!open_sessions || !parked.parked_origin) return null;
  const agentLabel = agentDisplayName(parked.parked_origin.kind);
  return switchedToast(
    `The ${agentLabel} copy of ${skillName} is on`,
    openSessionsText(open_sessions, agentLabel, "On"),
    open_sessions,
  );
}
