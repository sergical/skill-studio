// ============================================================================
// Skill Studio - skill-agent-off-model
// Pure helpers for "Turn off for <Agent>": which Locations rows offer it, the
// confirm text, and what the dialog shows once the backend check answers.
// ============================================================================

import type { AgentOffCheck, AgentOffOutcome } from "@skill-studio/lib";
import { SPLIT_HARNESSES } from "./skill-split-model";
import type { LocationAction, LocationRow, ScopeGroup } from "./skill-location-status";

export type TurnOffAction = Extract<LocationAction, { kind: "turn-off-agent" }>;

/** The folder that holds the files a row shows: a link's target, or its own. */
function filesOf(row: LocationRow | null): string | undefined {
  return row?.deployment?.resolved_path ?? row?.deployment?.path;
}

/**
 * The "Turn off for <Agent>" action for one live agent row, or `null`. It names
 * the copy only; core's `turn_off_check` says how that goes off, or why not. A
 * reader, or a link into the shared folder, shows that folder's copy; any other
 * row shows its own. Of the plugins' skills only Codex can hide one alone, and an
 * agent hidden by its own setting is off.
 */
export function turnOffActionFor(group: ScopeGroup, row: LocationRow): TurnOffAction | null {
  if (row.kind === "shared" || row.kind === "parked") return null;
  if (row.kind === "plugin" && row.harness !== "codex") return null;
  if (!SPLIT_HARNESSES.includes(row.harness)) return null;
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

/** The toast after a successful turn-off. Activity holds the one undo. */
export function turnOffSuccessMessage(agentLabel: string, done: AgentOffOutcome): string {
  if (done.settings_file)
    return `Takes effect in new ${agentLabel} sessions. Other agents keep it.`;
  if (done.copies.length === 0) return `Parked the ${agentLabel} copy. Undo it from Activity.`;
  return `Parked the ${agentLabel} copy. Every other agent keeps its own copy. Undo it from Activity.`;
}
