import { SkillCommandError } from "../../lib/skill-command-error";
import type { SkillEvent } from "@skill-studio/lib";

/** True when Activity can offer the backend restore action for this event. */
export function canRestoreSkillEvent(event: SkillEvent): boolean {
  return event.restorable;
}

/** True only when the backend says bypassing this event's drift check is safe. */
export function shouldOfferForceRestore(event: SkillEvent, cause: unknown): boolean {
  return (
    event.force_restorable &&
    cause instanceof SkillCommandError &&
    cause.code === "drift_conflict" &&
    cause.forceRestorable === true
  );
}

/**
 * The row's label. A split that names an agent is that agent's turn-off: the
 * plain split row has no agent, "Turn off for one agent" writes the agent on it.
 */
export function eventLabel(event: SkillEvent, agentLabel: string | null): string {
  if (event.kind === "install" && event.method === "unfork") return "Un-forked";
  if (event.kind === "restore" && event.pinned_commit)
    return `Restored and pinned to ${event.pinned_commit.slice(0, 8)}`;
  if (event.kind === "agent_switch_on" && agentLabel) return `Turned on for ${agentLabel}`;
  if ((event.kind === "split" || event.kind === "agent_switch_off") && agentLabel)
    return `Turned off for ${agentLabel}`;
  return kindLabel(event.kind);
}

const EVENT_LABELS = new Map([
  ["install", "Installed"],
  ["remove", "Removed"],
  ["update", "Updated"],
  ["park", "Parked"],
  ["unpark", "Unparked"],
  ["harness_disable", "Turned off"],
  ["agent_switch_off", "Turned off"],
  ["agent_switch_on", "Turned on"],
  ["harness_enable", "Turned on"],
  ["move_aside_disable", "Moved aside"],
  ["move_aside_restore", "Moved back"],
  ["listing_setting_change", "Agent setting changed"],
  ["mcp_server_change", "MCP server command changed"],
  ["invocation_change", "Invocation changed"],
  ["fork", "Forked"],
  ["unlink_harness", "Agent link removed"],
  ["relink_harness", "Agent link restored"],
  ["explode_shared_dir", "Whole-folder link converted"],
  ["materialize_then_disable", "Agent copy turned off"],
  ["reconcile_remove_stale_link", "Stale link removed"],
  ["reconcile_add_link", "Agent link added"],
  ["repair_remove_link", "Broken link removed"],
  ["repair_relink_link", "Link repaired"],
  ["make_independent_copy", "Independent copy created"],
  ["repair_skill_frontmatter", "Frontmatter repaired"],
  ["review_date_change", "Review date changed"],
  ["restore", "Restored"],
  ["quarantine_prune", "Quarantine pruned"],
  ["split", "Split into agent copies"],
  ["recovery_plan_dropped", "Recovery plan dropped"],
  ["distribute_from_shared", "Distributed from Universal"],
]);

export function kindLabel(kind: string): string {
  return EVENT_LABELS.get(kind) ?? kind.replace(/_/g, " ");
}

export function restoreUnavailableReason(event: SkillEvent): string {
  if (event.reverted_by) return "Already restored.";
  if (event.status === "interrupted")
    return "The app quit during this change, so it has nothing to restore.";
  if (event.status !== "done") return "This event has no saved change to restore.";
  switch (event.kind) {
    case "park":
      return "Unpark the skill to reverse this.";
    case "unpark":
      return "Park the skill to reverse this.";
    case "quarantine_prune":
      return "Pruned backups cannot be restored.";
    case "recovery_plan_dropped":
      return "A dropped recovery plan cannot be restored.";
    case "reconcile_add_link":
    case "reconcile_remove_stale_link":
      return "This link follows the Universal folder. Undo the change that added or removed the skill there.";
    default:
      return "This event has no saved change to restore.";
  }
}
