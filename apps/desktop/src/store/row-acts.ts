// ============================================================================
// Skill Studio - Row acts
// What each skill the user acted on is doing now; `rowActs` in the store
// ============================================================================

import type { SkillSnapshot } from "@skill-studio/lib";

/** The skill is being removed. No view shows it, although the scanned list still has it. */
export const REMOVING = "Removing";
/** The skill was removed. No view shows it until the next scanned list, which leaves it out. */
export const REMOVED = "Removed";

/** `null` while an action runs, else the past-tense verb it finished with, or a removal. */
export type RowActs = ReadonlyMap<string, string | null>;

const isRemoval = (act: string | null | undefined) => act === REMOVING || act === REMOVED;

export function isRunningAct(act: string | null | undefined): boolean {
  return act === null || act === REMOVING;
}

/** `acts` with the entries `drop` picks taken out; the same map when it picks none. */
function withoutActs(acts: RowActs, drop: (act: string | null) => boolean): RowActs {
  if (![...acts.values()].some(drop)) return acts;
  return new Map([...acts].filter(([, act]) => !drop(act)));
}

/** `acts` without the finished ones; a removed skill stays hidden until the next scanned list. */
export function unfinishedActs(acts: RowActs): RowActs {
  return withoutActs(acts, (act) => act !== null && !isRemoval(act));
}

/** `acts` once a new scanned list is in: it no longer has the skills that were removed. */
export function actsAfterScan(acts: RowActs): RowActs {
  return withoutActs(acts, (act) => act === REMOVED);
}

/** The skills whose rows stay where they are while the list under them changes. */
export function heldInPlace(acts: RowActs): ReadonlySet<string> {
  return new Set(withoutActs(acts, isRemoval).keys());
}

/** `snapshot` without the skills being removed; the same object when there are none. */
export function withoutRemovedSkills(
  snapshot: SkillSnapshot | undefined,
  acts: RowActs,
): SkillSnapshot | undefined {
  if (!snapshot || !snapshot.skills.some((skill) => isRemoval(acts.get(skill.name)))) {
    return snapshot;
  }
  return {
    ...snapshot,
    skills: snapshot.skills.filter((skill) => !isRemoval(acts.get(skill.name))),
  };
}
