// ============================================================================
// Skill Studio - skill-add-operation-policy
// Which Add Skill operation events to keep, and which UI controls they allow
// ============================================================================

import type { AddSkillOperationEvent, AddSkillOperationPhase } from "./skill-add-operation-types";
import type { AddSkillOutcome } from "./skill-types";

const TERMINAL_PHASES = new Set<AddSkillOperationPhase>([
  "completed",
  "failed",
  "cancelled",
  "timed-out",
]);

// The worker's cancel flag is read once, before any phase past `queued` is
// even published (`run_operation_body`'s own doc comment) - `validating`,
// `fetching`, `installing`, and `finalizing` used to sit here too, but a
// Cancel click during any of them reached the flag only after it had already
// stopped being read, so the button did nothing but sit
// disabled-looking-enabled. `cancel_add_skill_operation`'s `request_cancel`
// refuses a record past `queued` (except `needs-trust`, handled separately
// below) instead of silently no-op'ing.
const CANCELLABLE_PHASES = new Set<AddSkillOperationPhase>(["queued"]);

/** True when the operation will not emit another phase. */
export function isAddSkillOperationTerminal(phase: AddSkillOperationPhase): boolean {
  return TERMINAL_PHASES.has(phase);
}

/** True while Cancel should stay enabled. Needs-trust uses Close, not Cancel. */
export function isAddSkillOperationCancellable(phase: AddSkillOperationPhase): boolean {
  return CANCELLABLE_PHASES.has(phase);
}

/**
 * Keep `incoming` only when it belongs to `operationId` and its sequence is
 * strictly greater than the current event for that same id. A leftover event
 * from a parent trust operation is replaced, not mixed.
 */
export function selectNewerAddSkillOperationEvent(
  current: AddSkillOperationEvent | undefined,
  incoming: AddSkillOperationEvent,
  operationId: string,
): AddSkillOperationEvent | undefined {
  if (incoming.operation_id !== operationId) return current;
  if (!current || current.operation_id !== operationId) return incoming;
  if (incoming.sequence > current.sequence) return incoming;
  return current;
}

/** True once for each terminal operation id. Needs-trust is never consumed. */
export function shouldConsumeAddSkillOperation(
  status: AddSkillOperationEvent,
  consumedOperationId: string | undefined,
): boolean {
  if (consumedOperationId === status.operation_id) return false;
  if (status.phase === "needs-trust") return false;
  return isAddSkillOperationTerminal(status.phase);
}

/** Progress line: the backend's message (such as "Installing 5 skills"), else the phase title. */
export function addSkillOperationProgressCopy(status: AddSkillOperationEvent): string {
  return status.message || addSkillOperationStatusTitle(status.phase);
}

/**
 * The reasons of the skills that failed in a group add: the reason alone when
 * every skill of the group failed for the same one, else `name: reason` for each.
 */
function failedSkillReasons(outcomes: AddSkillOutcome[]): string | undefined {
  const failed = outcomes.filter((outcome) => outcome.error);
  if (failed.length === 0) return undefined;
  const sameReason = failed.every((outcome) => outcome.error === failed[0].error);
  if (failed.length === outcomes.length && sameReason) return failed[0].error ?? undefined;
  return failed.map((outcome) => `${outcome.name}: ${outcome.error}`).join("; ");
}

/**
 * Distinct failed / cancelled / timed-out copy. A group add that installed
 * nothing carries its reasons per skill, not in `error`.
 */
export function addSkillOperationTerminalCopy(status: AddSkillOperationEvent): string {
  switch (status.phase) {
    case "cancelled":
      return "Cancelled";
    case "timed-out":
      return "Timed out";
    default:
      return status.error ?? failedSkillReasons(status.outcomes ?? []) ?? status.message;
  }
}

export function addSkillResultTitle(result: { name: string; already_installed?: boolean }): string {
  return result.already_installed ? `${result.name} is already installed` : `Added ${result.name}`;
}

export type AddSkillFinishAction =
  | { kind: "error"; error: string }
  | {
      kind: "success";
      title: string;
      message?: string;
      openName?: string;
      failedTitle?: string;
      failedMessage?: string;
    };

/**
 * Preserve the pre-operation Add Skill result toasts: open the one installed
 * skill, warn on partial batch failure, and surface a lone failure as error.
 */
export function addSkillFinishAction(status: AddSkillOperationEvent): AddSkillFinishAction {
  if (status.phase === "cancelled" || status.phase === "timed-out" || status.phase === "failed") {
    return { kind: "error", error: addSkillOperationTerminalCopy(status) };
  }
  if (status.outcomes) {
    const installed = status.outcomes.filter((outcome) => outcome.result);
    const failed = status.outcomes.filter((outcome) => outcome.error);
    const repeated = installed.filter((outcome) => outcome.result?.already_installed).length;
    const added = installed.length - repeated;
    const plural = (count: number) => `${count} skill${count === 1 ? "" : "s"}`;
    const title = added === 0 ? `${plural(repeated)} already installed` : `Added ${plural(added)}`;
    return {
      kind: "success",
      title: added > 0 && repeated > 0 ? `${title}, ${repeated} already installed` : title,
      message:
        installed.flatMap((outcome) => outcome.result?.warning ?? []).join("; ") || undefined,
      openName: installed.length === 1 ? installed[0].name : undefined,
      failedTitle:
        failed.length > 0
          ? `${failed.length} skill${failed.length !== 1 ? "s" : ""} failed`
          : undefined,
      failedMessage: failedSkillReasons(status.outcomes),
    };
  }
  if (status.result) {
    return {
      kind: "success",
      title: addSkillResultTitle(status.result),
      message: status.result.warning ?? undefined,
      openName: status.result.name,
    };
  }
  return { kind: "error", error: status.error ?? status.message };
}

/** User-facing title for a terminal or needs-trust phase. */
export function addSkillOperationStatusTitle(phase: AddSkillOperationPhase): string {
  switch (phase) {
    case "queued":
      return "Queued";
    case "validating":
      return "Checking source";
    case "fetching":
      return "Fetching";
    case "installing":
      return "Installing";
    case "finalizing":
      return "Finishing";
    case "reconciling":
      return "Updating list";
    case "needs-trust":
      return "Trust this repository?";
    case "completed":
      return "Added";
    case "failed":
      return "Add failed";
    case "cancelled":
      return "Cancelled";
    case "timed-out":
      return "Timed out";
  }
}
