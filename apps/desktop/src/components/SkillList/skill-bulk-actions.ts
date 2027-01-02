// ============================================================================
// Skill Studio - Bulk actions for the skill list's selection bar
// Which selected skills each bulk action can run on (and why the rest are
// skipped), and the one toast a finished action reports.
// Each action reuses the single-skill availability rules, so the bar never
// disagrees with the skill page.
// ============================================================================

import type {
  ForkRecord,
  InstalledSkill,
  InvocationPolicy,
  LifecycleTarget,
  PullResult,
  SkillListFilterScope,
  Toast,
  UpdateAllItem,
  UpdateAllOutcome,
} from "@skill-studio/lib";
import { isProjectScope } from "@skill-studio/lib";
import {
  conflictedSkillsNote,
  ForkPullError,
  besideForkTargets,
  excludeForkedOwner,
  pullsExistingFork,
  pullSkillFork,
  skillLifecycleScopes,
  isLiveCopy,
  skillParkVerb,
  skillRemovableScopes,
  skillRemovalBlockedReason,
  skillRemovalChoices,
  skillUpdateAvailability,
  isPluginOwnerId,
  pluginTargetKey,
  skillHasManagedUpdate,
  skillPluginUpdateTargets,
  skillUpdateOwnerTargets,
  uniquePluginTargets,
  updatePluginTargets,
} from "../../lib/skill-lifecycle-target";
import { forkConflictHandOver } from "../../lib/fork-conflict-prompt";
import { behindDotfiles } from "../../lib/pulled-dotfiles";
import type { BehindDotfiles } from "../../lib/pulled-dotfiles";
import { updateFailureText } from "../../lib/skill-command-error";
import type {
  PluginInstallUpdater,
  SkillLifecycleScopeSelection,
  SkillRemovalChoice,
} from "../../lib/skill-lifecycle-target";
import {
  INVOCATION_POLICY_OPTIONS,
  invocationFilesForSkill,
} from "../SkillDetail/skill-location-status";

export type BulkAction =
  | { kind: "park" }
  | { kind: "unpark" }
  | { kind: "invocation"; policy: InvocationPolicy }
  | { kind: "update" }
  /** `scope` is what the list shows, all when left out; copies outside it stay. */
  | { kind: "remove"; scope?: SkillListFilterScope };

interface BulkSkipped {
  skill: InstalledSkill;
  /** A phrase that reads after a count: "2 already parked". */
  reason: string;
}

export interface BulkPlan {
  reported?: { message: string; names: ReadonlySet<string> };
  applicable: InstalledSkill[];
  skipped: BulkSkipped[];
}

export interface BulkFailure {
  skill: InstalledSkill;
  error: string;
}

export interface BulkRunResult {
  succeeded: InstalledSkill[];
  failed: BulkFailure[];
  copies?: { attempted: number; succeeded: number };
  /** Names of forked skills whose pull waits in a draft; set only for an update. */
  conflicted?: string[];
  /** Pulled skills that chezmoi still has the old version of; set only for an update. */
  dotfiles?: BehindDotfiles[];
}

const isListed = (at: SkillLifecycleScopeSelection, scope: SkillListFilterScope = "all") =>
  scope === "global"
    ? at.scope === "global"
    : !isProjectScope(scope) || at.projectPath === scope.project;

/** What bulk Remove takes of `skill` in a list that shows `scope`. */
export function listedRemovals(
  skill: InstalledSkill,
  scope?: SkillListFilterScope,
): SkillRemovalChoice[] {
  return skillRemovalChoices(skill).filter(({ selection }) => isListed(selection, scope));
}

/** Why `skill` cannot take `action`, or `null` when it can. */
function skipReason(skill: InstalledSkill, action: BulkAction): string | null {
  switch (action.kind) {
    case "park":
    case "unpark": {
      const verb = skillParkVerb(skill);
      if (verb === null) return "no global folder to park";
      if (action.kind === "park") return verb === "Park" ? null : "already parked";
      return verb === "Unpark" ? null : "not parked";
    }
    case "invocation": {
      const files = invocationFilesForSkill(skill);
      if (files.some((file) => file.editable)) return null;
      return files.length === 0 ? "no SKILL.md to edit" : "no editable file";
    }
    case "update": {
      const hasPlugins = skillPluginUpdateTargets(skill).length > 0;
      if (!hasPlugins && skillLifecycleScopes(skill).length === 0) return "no managed copy";
      // An outdated copy that cannot be resolved is skipped, and its plugins wait with it.
      if (managedUpdateBlocked(skill)) return "needs a specific location";
      if (hasPlugins || skillUpdateOwnerTargets(skill).length > 0) return null;
      return "no update available";
    }
    case "remove": {
      const scopes = skillRemovableScopes(skill).filter((at) => isListed(at, action.scope));
      if (scopes.length === 0) {
        const reason = skillRemovalBlockedReason(skill) ?? "no removable copy";
        return reason[0].toLowerCase() + reason.slice(1);
      }
      // Every location must be removable, or "removed" would leave a copy behind.
      return listedRemovals(skill, action.scope).length === scopes.length
        ? null
        : "needs a specific copy";
    }
  }
}

/** Splits `skills` into the ones `action` can run on and the ones it skips, each with a reason. */
export function planBulkAction(skills: InstalledSkill[], action: BulkAction): BulkPlan {
  const plan: BulkPlan = { applicable: [], skipped: [] };
  for (const skill of skills) {
    const reason = skipReason(skill, action);
    if (reason === null) plan.applicable.push(skill);
    else plan.skipped.push({ skill, reason });
  }
  return plan;
}

/** True when `skill` has an outdated managed copy that `bulkUpdateTargets` cannot resolve to one target. */
function managedUpdateBlocked(skill: InstalledSkill): boolean {
  return skillUpdateOwnerTargets(skill).length > 0 && bulkUpdateTargets(skill).length === 0;
}

/**
 * The managed-copy update targets of a skill `planBulkAction` accepted for "update": one per
 * location with an update. Plugin installs are left out so they do not make a location look
 * ambiguous; the ambiguity check covers managed owners only.
 */
export function bulkUpdateTargets(skill: InstalledSkill): LifecycleTarget[] {
  const managedOnly = {
    ...skill,
    update_owner_ids: skill.update_owner_ids.filter((ownerId) => !isPluginOwnerId(ownerId)),
    update_owners: skill.update_owners?.filter((update) => !isPluginOwnerId(update.owner_id)),
  };
  return skillLifecycleScopes(skill).flatMap((selection) => {
    const availability = skillUpdateAvailability(managedOnly, selection);
    return availability.available && "target" in availability ? [availability.target] : [];
  });
}

/**
 * Turns a batched update outcome into a run result: an item without an
 * outcome failed, and a skill with several location items fails if any one did.
 */
export function bulkUpdateResult(
  skills: InstalledSkill[],
  outcome: {
    items: (Pick<UpdateAllItem, "skill" | "error" | "target_path"> & { outcome: unknown })[];
    errors: Record<string, string>;
  },
): BulkRunResult & { copies: NonNullable<BulkRunResult["copies"]> } {
  const copies = {
    attempted: outcome.items.length,
    succeeded: outcome.items.filter((item) => item.outcome !== null).length,
  };
  const result: BulkRunResult & { copies: typeof copies } = { succeeded: [], failed: [], copies };
  for (const skill of skills) {
    const items = outcome.items.filter((item) => item.skill === skill.name);
    const reasons = items
      .filter((item) => item.outcome === null)
      .map((item) => updateFailureText(item, outcome.errors));
    const error = reasons.length ? [...new Set(reasons)].join("\n") : outcome.errors[skill.name];
    if (error !== undefined) {
      result.failed.push({ skill, error });
    } else if (items.length > 0) {
      result.succeeded.push(skill);
    } else {
      result.failed.push({ skill, error: "The update returned no result for this skill." });
    }
  }
  return result;
}

/**
 * The list's bulk Update: each skill in `forkNames` is forked and pulled
 * (keeping the user's edits), an outdated fork is pulled, and the rest go
 * through one batched update call.
 * Plugin installs update last, once per plugin id, scope, and project, for each
 * skill whose own copies updated. One result covers all of it, with the skills
 * whose pull waits in a draft and so did not change them.
 */
export async function runBulkUpdate(
  skills: InstalledSkill[],
  forkNames: ReadonlySet<string>,
  deps: {
    fork: (target: LifecycleTarget) => Promise<ForkRecord>;
    pullFork: (target: LifecycleTarget) => Promise<PullResult>;
    updateAll: (
      targets: LifecycleTarget[],
      onProgress: (done: number, total: number) => void,
    ) => Promise<UpdateAllOutcome>;
    updatePluginInstall: PluginInstallUpdater;
  },
  onProgress: (done: number, total: number) => void,
): Promise<BulkRunResult> {
  // An edited skill is forked only when a copy of it is outdated; one whose only update is a
  // plugin install takes the normal path.
  const isForked = (skill: InstalledSkill) =>
    pullsExistingFork(skill) || (forkNames.has(skill.name) && skillHasManagedUpdate(skill));
  const forked = skills.filter(isForked);
  const allRest = skills.filter((skill) => !isForked(skill));
  const result: BulkRunResult = { succeeded: [], failed: [] };
  const conflicted = new Set<string>();
  // A skill whose outdated managed copy is ambiguous is not updated at all, plugins included.
  const rest = allRest.filter((skill) => !managedUpdateBlocked(skill));
  for (const skill of allRest.filter((skill) => managedUpdateBlocked(skill))) {
    result.failed.push({
      skill,
      error: `${skill.name} is installed from more than one source here. Update each copy in Locations.`,
    });
  }
  // A forked skill's other owners still get the normal update.
  const forkedOthers = new Map(
    forked.map((skill) => [
      skill,
      skill.source_kind === "fork"
        ? besideForkTargets(skill)
        : excludeForkedOwner(skill, bulkUpdateTargets(skill)),
    ]),
  );
  const forkFailed = new Set<InstalledSkill>();
  const forkPullFailed = new Set<InstalledSkill>();
  // Plugins of a skill whose copy or fork failed are not run, nor are plugins it shares with
  // another skill, so they are not counted. A pull that failed after a good fork does not
  // hold its plugins back: the edits are already safe in the fork.
  const copyFailed = (skill: InstalledSkill) =>
    !forkPullFailed.has(skill) && result.failed.some((failure) => failure.skill === skill);
  const pluginSkillsNow = () =>
    [...rest, ...forked].filter(
      (skill) => skillPluginUpdateTargets(skill).length > 0 && !copyFailed(skill),
    );
  const blockedPluginKeys = () =>
    new Set(
      [...rest, ...forked].flatMap((skill) =>
        copyFailed(skill) ? skillPluginUpdateTargets(skill).map(pluginTargetKey) : [],
      ),
    );
  const pluginTargetsNow = () => {
    const blocked = blockedPluginKeys();
    return uniquePluginTargets(pluginSkillsNow().flatMap(skillPluginUpdateTargets)).filter(
      (target) => !blocked.has(pluginTargetKey(target)),
    );
  };
  let total =
    forked.length +
    rest.flatMap(bulkUpdateTargets).length +
    [...forkedOthers.values()].reduce((sum, targets) => sum + targets.length, 0) +
    pluginTargetsNow().length;
  for (const [index, skill] of forked.entries()) {
    try {
      // react-doctor-disable-next-line react-doctor/async-await-in-loop -- each fork and pull takes an exclusive lease, so the calls must not overlap
      const pull = await pullSkillFork(skill, deps.pullFork, deps.fork);
      const behind = behindDotfiles(skill.name, pull);
      if (behind) (result.dotfiles ??= []).push(behind);
      if (pull.draft) conflicted.add(skill.name);
      else result.succeeded.push(skill);
    } catch (error) {
      forkFailed.add(skill);
      if (skill.source_kind === "fork" || error instanceof ForkPullError) forkPullFailed.add(skill);
      result.failed.push({
        skill,
        error: error instanceof Error ? error.message : "Unknown error",
      });
    }
    onProgress(index + 1, total);
  }
  // A skill whose fork failed keeps all its owners untouched, so its other copies are not updated either.
  const forkedToBatch = forked.filter(
    (skill) => !forkFailed.has(skill) && (forkedOthers.get(skill) ?? []).length > 0,
  );
  const batched = [
    ...rest.filter((skill) => bulkUpdateTargets(skill).length > 0),
    ...forkedToBatch,
  ];
  const batchTargets = [
    ...rest.flatMap(bulkUpdateTargets),
    ...forkedToBatch.flatMap((skill) => forkedOthers.get(skill) ?? []),
  ];
  // A failed fork's other copies leave the total, so progress still reaches it.
  const retotal = (done: number) => {
    const plannedTotal = total;
    total = forked.length + batchTargets.length + pluginTargetsNow().length;
    if (total !== plannedTotal) onProgress(done, total);
  };
  retotal(forked.length);
  let batchSucceeded = 0;
  let pluginSucceeded = 0;
  let pluginsAttempted = 0;
  if (batched.length > 0) {
    const outcome = await deps.updateAll(batchTargets, (done) =>
      onProgress(forked.length + done, total),
    );
    const batchResult = bulkUpdateResult(batched, outcome);
    batchSucceeded = batchResult.copies.succeeded;
    for (const skill of batchResult.succeeded) {
      if (!forkedOthers.has(skill)) result.succeeded.push(skill);
    }
    for (const failure of batchResult.failed) {
      if (!forkedOthers.has(failure.skill)) {
        result.failed.push(failure);
      } else {
        // The pull went through; only another copy failed. Count it as failed, once, with that reason.
        result.succeeded = result.succeeded.filter((skill) => skill !== failure.skill);
        result.failed.push({
          skill: failure.skill,
          error: `${failure.skill.source_kind === "fork" ? "Updated the fork" : "Forked and updated"}, but another copy failed: ${failure.error}`,
        });
      }
    }
  }
  retotal(forked.length + batchTargets.length);
  const pluginSkills = pluginSkillsNow();
  if (pluginSkills.length > 0) {
    let pluginsDone = 0;
    const blocked = blockedPluginKeys();
    const outcome = await updatePluginTargets(pluginTargetsNow(), (target) =>
      deps.updatePluginInstall(target).finally(() => {
        pluginsDone += 1;
        onProgress(forked.length + batchTargets.length + pluginsDone, total);
      }),
    );
    pluginSucceeded = outcome.succeeded;
    pluginsAttempted = pluginsDone;
    const failureByKey = new Map(
      outcome.failures.map((failure) => [pluginTargetKey(failure.target), failure.message]),
    );
    const succeeded = new Set(result.succeeded);
    for (const skill of pluginSkills) {
      const targets = skillPluginUpdateTargets(skill);
      const sharedTarget = targets.find((target) => blocked.has(pluginTargetKey(target)));
      const error =
        targets
          .map((target) => failureByKey.get(pluginTargetKey(target)))
          .find((message) => message !== undefined) ??
        (sharedTarget
          ? `Shares plugin ${sharedTarget.plugin_id} with a skill that failed.`
          : undefined);
      if (error === undefined) {
        // A skill whose fork pull failed is already in `failed`, and a held one in `conflicted`.
        if (!forkFailed.has(skill) && !conflicted.has(skill.name)) succeeded.add(skill);
      } else if (!forkFailed.has(skill)) {
        succeeded.delete(skill);
        result.failed.push({ skill, error });
      }
    }
    result.succeeded = [...succeeded];
  }
  result.copies = {
    attempted: forked.length + batchTargets.length + pluginsAttempted,
    succeeded: forked.length - forkFailed.size - conflicted.size + batchSucceeded + pluginSucceeded,
  };
  if (conflicted.size > 0) result.conflicted = [...conflicted];
  return result;
}

function policyLabel(policy: InvocationPolicy): string {
  return (
    INVOCATION_POLICY_OPTIONS.find((option) => option.value === policy)?.label ?? policy
  ).toLowerCase();
}

function skillCount(count: number): string {
  return `${count} skill${count === 1 ? "" : "s"}`;
}

/** "Parking 5 skills…" while a batched action runs. */
export function bulkProgressLabel(action: BulkAction, total: number): string {
  const verb = {
    park: "Parking",
    unpark: "Unparking",
    invocation: "Setting invocation on",
    update: "Updating",
    remove: "Removing",
  }[action.kind];
  return `${verb} ${skillCount(total)}…`;
}

/** "Updating 12 of 80…" as `update_all_skills` reports each finished location. */
export function bulkUpdateProgressLabel(done: number, total: number): string {
  return `Updating ${done} of ${total}…`;
}

/** "2 already parked, 1 no editable file" - the skipped skills grouped by reason. */
export function describeSkipped(skipped: BulkSkipped[]): string {
  const counts = new Map<string, number>();
  for (const { reason } of skipped) counts.set(reason, (counts.get(reason) ?? 0) + 1);
  return [...counts].map(([reason, count]) => `${count} ${reason}`).join(", ");
}

/** `plan` with the skills another action is still running on moved to `skipped`; `held` names
 * the skills this action holds. */
export function withoutRunningRows(plan: BulkPlan, held: ReadonlySet<string>): BulkPlan {
  const running = plan.applicable.filter((skill) => !held.has(skill.name));
  if (running.length === 0) return plan;
  return {
    ...plan,
    applicable: plan.applicable.filter((skill) => held.has(skill.name)),
    skipped: [...plan.skipped, ...running.map((skill) => ({ skill, reason: "still running" }))],
  };
}

/** The tooltip for a bar button whose action applies to none of the selection, or `null` when it can run. */
export function bulkDisabledReason(action: BulkAction, plan: BulkPlan): string | null {
  if (plan.applicable.length > 0) return null;
  const verb = {
    park: "park",
    unpark: "unpark",
    invocation: "change invocation on",
    update: "update",
    remove: "remove",
  }[action.kind];
  return plan.skipped.length === 0
    ? `Select skills to ${verb}`
    : `Nothing to ${verb}: ${describeSkipped(plan.skipped)}`;
}

/** The word a skill's row shows once a bulk action has changed it ("Parked"). */
export function bulkRowPastTense(action: Exclude<BulkAction, { kind: "remove" }>): string {
  return action.kind === "invocation" ? "Set" : pastTitle(action);
}

function pastTitle(action: BulkAction): string {
  switch (action.kind) {
    case "park":
      return "Parked";
    case "unpark":
      return "Unparked";
    case "invocation":
      return `Set ${policyLabel(action.policy)} on`;
    case "update":
      return "Updated";
    case "remove":
      return "Removed";
  }
}

/**
 * The one toast for a finished bulk action: how many skills changed, how many
 * were skipped and why, and which ones failed with their errors.
 */
export function bulkActionToast(
  action: BulkAction,
  plan: BulkPlan,
  result: BulkRunResult,
): Omit<Toast, "id"> {
  const total = plan.applicable.length + plan.skipped.length;
  const changed = result.succeeded.length;
  const parts: string[] = [];
  if (plan.skipped.length > 0) parts.push(describeSkipped(plan.skipped));
  const onInProject =
    action.kind === "park"
      ? result.succeeded.filter(({ deployments }) =>
          deployments.some((at) => at.scope === "project" && isLiveCopy(at)),
        ).length
      : 0;
  const copies = result.copies;
  const showCopies =
    action.kind === "update" &&
    copies &&
    copies.succeeded > 0 &&
    copies.succeeded < copies.attempted &&
    result.failed.length > 0;
  if (result.failed.length > 0) {
    parts.push(
      showCopies
        ? `${skillCount(result.failed.length)} with errors`
        : `${result.failed.length} failed`,
    );
  }
  const subject = showCopies
    ? `${copies.succeeded} of ${copies.attempted} copies`
    : changed === total
      ? skillCount(total)
      : `${changed} of ${skillCount(total)}`;
  const title = [`${pastTitle(action)} ${subject}`, ...parts].join(" · ");
  const projectNote =
    onInProject === 0
      ? null
      : onInProject === 1
        ? "One of them also has a copy in a project, and that copy is still on."
        : `${onInProject} of them also have a copy in a project, and those copies are still on.`;
  const conflictNote = [conflictedSkillsNote(result.conflicted ?? []), plan.reported?.message]
    .filter(Boolean)
    .join(" ");
  const handOver = forkConflictHandOver(result.conflicted);
  if (result.failed.length === 0) {
    return conflictNote
      ? { type: "warning", title, message: conflictNote, ...handOver }
      : { type: "success", title, message: projectNote ?? undefined };
  }
  const failureMessage = result.failed
    .map(({ skill, error }) => `${skill.name}: ${error}`)
    .join("; ");
  return {
    type: changed > 0 || showCopies ? "warning" : "error",
    title,
    message: [failureMessage, conflictNote, projectNote].filter(Boolean).join(". "),
    ...handOver,
  };
}
