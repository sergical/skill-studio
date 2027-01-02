// ============================================================================
// skill-list-model - Sorts a skill list and buckets it into SkillListTable's
// state groups (Broken, Warnings, Updates, all others, Parked), then lays the
// groups out as one flat list of headers, folds and rows for the virtualizer.
// ============================================================================

import { HEALTH_ISSUE_KIND_ORDER, ISSUE_KIND_TITLE } from "@skill-studio/lib";
import type { HealthIssueKind, InstalledSkill, SkillAttention } from "@skill-studio/lib";
import type { SortMode } from "./skill-list-sort";
import { sortRows } from "../components/SkillList/skill-row-format";
import { ROW_GROUP_ORDER, rowGroup } from "../components/SkillList/skill-row-state";
import type { RowGroup } from "../components/SkillList/skill-row-state";

/** The rows of each `RowGroup`. */
interface RowBuckets {
  broken: InstalledSkill[];
  warning: InstalledSkill[];
  update: InstalledSkill[];
  healthy: InstalledSkill[];
  parked: InstalledSkill[];
}

/** More rows than this that say the same are folded into one. */
const FOLD_OVER = 5;

/** A group's rows in parts: first the ones that stand alone, then one part for each kind of problem
 * that more than `FOLD_OVER` rows have, the most serious first. Each part keeps the rows' order. */
function foldedByKind(
  skills: readonly InstalledSkill[],
  attention: ReadonlyMap<string, SkillAttention>,
): { kind: HealthIssueKind | null; skills: InstalledSkill[] }[] {
  const byKind = new Map<HealthIssueKind, InstalledSkill[]>();
  for (const skill of skills) {
    const kind = attention.get(skill.name)?.issue?.kind;
    if (kind) byKind.set(kind, [...(byKind.get(kind) ?? []), skill]);
  }
  const folds = HEALTH_ISSUE_KIND_ORDER.flatMap((kind) => {
    const same = byKind.get(kind) ?? [];
    return same.length > FOLD_OVER ? [{ kind, skills: same }] : [];
  });
  const folded = new Set(folds.flatMap((fold) => fold.skills));
  return [{ kind: null, skills: skills.filter((skill) => !folded.has(skill)) }, ...folds];
}

/** Each group's rows, in the order the list draws them: `sort`, inside each part of the group. */
export function groupSkillRows(
  skills: InstalledSkill[],
  sort: SortMode,
  usesBySkill: ReadonlyMap<string, number>,
  attention: ReadonlyMap<string, SkillAttention>,
): RowBuckets {
  const buckets: RowBuckets = { broken: [], warning: [], update: [], healthy: [], parked: [] };
  for (const skill of sortRows(skills, sort, usesBySkill))
    buckets[rowGroup(skill, attention.get(skill.name))].push(skill);
  for (const category of ["broken", "warning"] as const)
    buckets[category] = foldedByKind(buckets[category], attention).flatMap((part) => part.skills);
  return buckets;
}

/** A group's id, or "<group>:<kind>" for the fold of one kind of problem inside it. */
export type SectionId = RowGroup | `${RowGroup}:${HealthIssueKind}`;

/** One row of the flat, virtualized list. `index` is the skill's position among all rows, closed
 * ones too: what `aria-rowindex` and shift-click use. */
export type ListItem =
  | { kind: "header"; group: RowGroup; isOpen: boolean }
  | { kind: "fold"; group: RowGroup; id: SectionId; title: string; count: number; isOpen: boolean }
  | { kind: "row"; group: RowGroup; section: SectionId; skill: InstalledSkill; index: number };

/** Lays the groups out as headers, folds and rows. `isOpen` is the person's choice, if any; without
 * one, a list they have not narrowed (`isNarrowed`) starts with its repeats folded, so the skills
 * that need nothing are in reach below them. */
export function listItems(
  buckets: Readonly<Record<RowGroup, readonly InstalledSkill[]>>,
  attention: ReadonlyMap<string, SkillAttention>,
  choices: ReadonlyMap<SectionId, boolean>,
  isNarrowed: boolean,
  hasUpdates: boolean,
): ListItem[] {
  const items: ListItem[] = [];
  let index = 0;
  for (const group of ROW_GROUP_ORDER) {
    const skills = buckets[group];
    // Updates keeps its header, with Update all, when every update is listed in a worse group.
    if (skills.length === 0 && !(group === "update" && hasUpdates)) continue;
    const startsOpen = isNarrowed || group !== "update" || skills.length <= FOLD_OVER;
    const isGroupOpen = choices.get(group) ?? startsOpen;
    items.push({ kind: "header", group, isOpen: isGroupOpen });
    for (const { kind, skills: part } of foldedByKind(skills, attention)) {
      const section: SectionId = kind ? `${group}:${kind}` : group;
      const isPartOpen = !kind || (choices.get(section) ?? isNarrowed);
      if (isGroupOpen && kind)
        items.push({
          kind: "fold",
          group,
          id: section,
          title: ISSUE_KIND_TITLE[kind],
          count: part.length,
          isOpen: isPartOpen,
        });
      for (const skill of part) {
        if (isGroupOpen && isPartOpen) items.push({ kind: "row", group, section, skill, index });
        index += 1;
      }
    }
  }
  return items;
}
