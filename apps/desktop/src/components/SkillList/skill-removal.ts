// ============================================================================
// Skill Studio - Removal behind the page
// One confirmed removal, from the selection bar, the skill page or Locations.
// A skill it takes out whole leaves every view at once (`REMOVING` in the
// store's `rowActs`), and one toast goes from "Removing…" to the outcome.
// Undo comes with the outcome, because it needs the backup the backend writes.
// ============================================================================

import type { InstalledSkill, Toast } from "@skill-studio/lib";
import { skillRemovalEmptiesSkill } from "../../lib/skill-lifecycle-target";
import type { SkillLocationRemoval } from "../../lib/skill-lifecycle-target";
import { invokeErrorMessage } from "../../lib/skill-command-error";
import { addProgressToast } from "../../lib/toast";
import { useAppStore } from "../../store/appStore";
import { REMOVED, REMOVING } from "../../store/row-acts";
import {
  bulkActionToast,
  bulkDisabledReason,
  bulkProgressLabel,
  withoutRunningRows,
} from "./skill-bulk-actions";
import type { BulkAction, BulkPlan, BulkRunResult } from "./skill-bulk-actions";
import { bulkBatchResult, failedRun, undoMoves } from "./skill-bulk-run";
import type { UndoableMove } from "./skill-bulk-run";

const REMOVE: BulkAction = { kind: "remove" };

/**
 * Removes the plan's skills with one backend call and returns before it is done. `locationsOf`
 * names what the user confirmed for a skill; a skill with a copy left keeps its row, which waits
 * in place. A skill that could not be removed comes back with the reason in the toast.
 */
export async function removeSkillsBehindPage(
  requested: BulkPlan,
  locationsOf: (skill: InstalledSkill) => SkillLocationRemoval[],
): Promise<void> {
  const store = useAppStore.getState();
  const emptied: string[] = [];
  const reduced: string[] = [];
  for (const skill of requested.applicable) {
    (skillRemovalEmptiesSkill(skill, locationsOf(skill)) ? emptied : reduced).push(skill.name);
  }
  const held = new Set([...store.holdSkills(emptied, REMOVING), ...store.holdSkills(reduced)]);
  const plan = withoutRunningRows(requested, held);
  const nothingToRun = bulkDisabledReason(REMOVE, plan);
  if (nothingToRun) {
    store.addToast({ type: "info", title: nothingToRun });
    return;
  }
  const [only] = plan.applicable.length + plan.skipped.length === 1 ? plan.applicable : [];
  const showOutcome = addProgressToast(
    only ? `Removing ${only.name}…` : bulkProgressLabel(REMOVE, plan.applicable.length),
  );

  const targets = plan.applicable.flatMap((skill) =>
    locationsOf(skill).map(({ preview }) => ({ skill, target: preview.target })),
  );
  const result = await store
    .removeSkills(targets.map(({ target }) => target))
    .then((results) =>
      bulkBatchResult(
        plan.applicable,
        targets.map(({ skill }) => skill),
        results,
      ),
    )
    .catch((error) => ({ ...failedRun(plan.applicable, invokeErrorMessage(error)), undoable: [] }));

  const gone = new Set(emptied);
  const removed = result.succeeded.filter(({ name }) => gone.has(name));
  const hidden = new Set(removed.map(({ name }) => name));
  store.settleSkills([...hidden], REMOVED);
  store.releaseSkills([...held].filter((name) => !hidden.has(name)));
  const toast = only ? oneSkillToast(only, "Removed", "remove", result) : bulkToast(plan, result);
  showOutcome(
    result.undoable.length > 0
      ? { ...toast, action: { label: "Undo", onClick: () => void undoRemoval(result.undoable) } }
      : toast,
  );
}

const bulkToast = (plan: BulkPlan, result: BulkRunResult) => bulkActionToast(REMOVE, plan, result);

function oneSkillToast(
  skill: InstalledSkill,
  done: string,
  verb: string,
  { failed }: BulkRunResult,
): Omit<Toast, "id"> {
  return failed.length === 0
    ? { type: "success", title: `${done} ${skill.name}` }
    : { type: "error", title: `Couldn't ${verb} ${skill.name}`, message: failed[0].error };
}

async function undoRemoval(moves: UndoableMove[]): Promise<void> {
  const skills = [...new Set(moves.map(({ skill }) => skill))];
  const only = skills.length === 1 ? skills[0] : null;
  const showOutcome = addProgressToast(
    `Restoring ${only ? only.name : `${skills.length} skills`}…`,
  );
  const result = await undoMoves(moves).catch((error) =>
    failedRun(skills, invokeErrorMessage(error)),
  );
  if (only) {
    showOutcome(oneSkillToast(only, "Restored", "restore", result));
    return;
  }
  showOutcome(
    result.failed.length === 0
      ? { type: "success", title: `Restored ${skills.length} skills` }
      : {
          type: "error",
          title: `Restored ${result.succeeded.length} of ${skills.length} skills`,
          message: result.failed.map(({ skill, error }) => `${skill.name}: ${error}`).join("; "),
        },
  );
}
