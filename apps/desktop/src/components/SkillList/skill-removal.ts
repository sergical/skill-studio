// ============================================================================
// Skill Studio - Removal behind the page
// One confirmed removal, from the selection bar, the skill page or Locations.
// A skill it takes out whole leaves every view at once (`REMOVING` in the
// store's `rowActs`), and one toast goes from "Removing…" to the outcome.
// Undo comes with the outcome, because it needs the backup the backend writes.
// ============================================================================

import type { Deployment, InstalledSkill, Toast } from "@skill-studio/lib";
import { skillRemovalEmptiesSkill, skillRemovalTakes } from "../../lib/skill-lifecycle-target";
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
import { bulkBatchResult, failedRun } from "./skill-bulk-run";

const REMOVE: BulkAction = { kind: "remove" };

/**
 * Removes the plan's skills with one backend call and returns before it is done. `locationsOf`
 * names what the user confirmed for a skill; a skill with a copy left keeps its row, which waits
 * in place; `readerSkill` finds the copies a list row leaves out. A skill that could not be
 * removed comes back with the reason in the toast.
 */
export async function removeSkillsBehindPage(
  requested: BulkPlan,
  locationsOf: (skill: InstalledSkill) => SkillLocationRemoval[],
  readerSkill: (name: string) => InstalledSkill | undefined = () => undefined,
): Promise<void> {
  const store = useAppStore.getState();
  const emptied: string[] = [];
  const reduced: string[] = [];
  for (const skill of requested.applicable) {
    const whole = readerSkill(skill.name) ?? skill;
    (skillRemovalEmptiesSkill(whole, locationsOf(skill)) ? emptied : reduced).push(skill.name);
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
  const toast = only ? oneRemovalToast(only.name, result) : bulkToast(plan, result);
  // One event stands for the call: Undo brings back all it took, a half-removed skill included.
  const [undoable] = result.undoable;
  if (!undoable) {
    showOutcome(toast);
    return;
  }
  const undone = [...new Set(result.undoable.map(({ skill }) => skill.name))];
  showOutcome({
    ...toast,
    action: { label: "Undo", onClick: () => void undoRemoval(undone, undoable.eventId) },
  });
}

/** The skill page a removal is confirmed on. */
export interface RemovalPage {
  /** The copy whose SKILL.md the page shows, and may be editing. */
  openCopy: Deployment | null | undefined;
  leave: () => void;
}

/**
 * Removes one location from the skill's own page, which closes first when no copy is left. When
 * the open copy goes, unsaved edits to it go too, so the page's check for them runs before
 * anything else; keeping the edits removes nothing.
 */
export function removeFromSkillPage(
  skill: InstalledSkill,
  removal: SkillLocationRemoval,
  page: RemovalPage,
): void {
  const remove = () => {
    if (skillRemovalEmptiesSkill(skill, [removal])) page.leave();
    void removeSkillsBehindPage({ applicable: [skill], skipped: [] }, () => [removal]);
  };
  const takesOpenCopy = page.openCopy && skillRemovalTakes(removal, page.openCopy);
  if (takesOpenCopy && useAppStore.getState().leaveGuard?.(remove)) return;
  remove();
}

const bulkToast = (plan: BulkPlan, result: BulkRunResult) => bulkActionToast(REMOVE, plan, result);

function oneRemovalToast(name: string, { failed }: BulkRunResult): Omit<Toast, "id"> {
  return failed.length === 0
    ? { type: "success", title: `Removed ${name}` }
    : { type: "error", title: `Couldn't remove ${name}`, message: failed[0].error };
}

async function undoRemoval(names: string[], eventId: string): Promise<void> {
  const what = names.length === 1 ? names[0] : `${names.length} skills`;
  const showOutcome = addProgressToast(`Restoring ${what}…`);
  const error = await useAppStore
    .getState()
    .restoreSkillEvents([eventId])
    .then(([result]) => result.error, invokeErrorMessage);
  showOutcome(
    error === null
      ? { type: "success", title: `Restored ${what}` }
      : {
          type: "error",
          title: names.length === 1 ? `Couldn't restore ${what}` : "Couldn't restore every skill",
          message: error,
        },
  );
}
