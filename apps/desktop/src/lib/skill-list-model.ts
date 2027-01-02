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

/** Each group's rows. Inside Broken and Warnings, skills with the same problem stand together, the
 * most serious problem first; `sort` orders them. */
export function groupSkillRows(
  skills: InstalledSkill[],
  sort: SortMode,
  usesBySkill: ReadonlyMap<string, number>,
  attention: ReadonlyMap<string, SkillAttention>,
): RowBuckets {
  const buckets: RowBuckets = { broken: [], warning: [], update: [], healthy: [], parked: [] };
  for (const skill of sortRows(skills, sort, usesBySkill))
    buckets[rowGroup(skill, attention.get(skill.name))].push(skill);
  const rank = (skill: InstalledSkill) => {
    const kind = attention.get(skill.name)?.issue?.kind;
    return kind ? HEALTH_ISSUE_KIND_ORDER.indexOf(kind) : HEALTH_ISSUE_KIND_ORDER.length;
  };
  for (const category of ["broken", "warning"] as const)
    buckets[category].sort((a, b) => rank(a) - rank(b));
  return buckets;
}

/** More rows than this that say the same are folded into one. */
const FOLD_OVER = 5;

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
    const kindOf = (skill: InstalledSkill) => attention.get(skill.name)?.issue?.kind;
    const byKind = new Map<HealthIssueKind | undefined, InstalledSkill[]>();
    for (const skill of skills)
      byKind.set(kindOf(skill), [...(byKind.get(kindOf(skill)) ?? []), skill]);
    for (const [kind, same] of byKind) {
      const isFold = kind !== undefined && same.length > FOLD_OVER;
      const section: SectionId = isFold ? `${group}:${kind}` : group;
      const isSectionOpen = !isFold || (choices.get(section) ?? isNarrowed);
      if (isGroupOpen && isFold)
        items.push({
          kind: "fold",
          group,
          id: section,
          title: ISSUE_KIND_TITLE[kind],
          count: same.length,
          isOpen: isSectionOpen,
        });
      for (const skill of same) {
        if (isGroupOpen && isSectionOpen) items.push({ kind: "row", group, section, skill, index });
        index += 1;
      }
    }
  }
  return items;
}
