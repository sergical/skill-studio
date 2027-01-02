// ============================================================================
// skill-row-format - non-component helpers shared by the row cells: the
// row frame, column grid and fix-button classes, the selected-row treatment,
// and the table's sort order. Split out of
// SkillRowCells.tsx so that file exports components only (react-refresh).
// ============================================================================

import type { InstalledSkill } from "@skill-studio/lib";
import { buttonVariants, cn } from "@skill-studio/ui";
import type { SortMode } from "../../lib/skill-list-sort";
import type { RowGroup } from "./skill-row-state";

/** One row's frame: 32px, hairline below, no radius of its own. The named group keeps an outer
 * `.group` from lighting up the row's hover-only parts. */
export const ROW_CLASS =
  "group/row grid h-8 w-full min-w-0 items-center rounded-none border-0 border-b border-border-subtle text-left last:border-b-0";

/** The one column grid every skill row and group header uses: slot, name, where, agents, reason,
 * uses, button. The reason column holds the longest `IssueBrief.what`. Below 1180px, where the
 * name would get less than 190px, agents share the reason's column, and uses share the button's: each group shows
 * the one it needs (`NARROW_HIDES`), and the other drops out. */
export const SKILL_ROW_GRID =
  "[grid-template-columns:14px_minmax(0,1fr)_136px_100px_168px_72px_104px] max-[1180px]:[grid-template-columns:14px_minmax(0,1fr)_88px_164px_76px] gap-x-3 px-3";

/** The cells a group's rows leave out below 1180px, by column: a skill with a problem keeps its
 * reason and button, one that needs nothing keeps its agents and uses. */
export const NARROW_HIDES = {
  broken: "max-[1180px]:[&>:nth-child(4)]:hidden max-[1180px]:[&>:nth-child(6)]:hidden",
  warning: "max-[1180px]:[&>:nth-child(4)]:hidden max-[1180px]:[&>:nth-child(6)]:hidden",
  update: "max-[1180px]:[&>:nth-child(5)]:hidden max-[1180px]:[&>:nth-child(6)]:hidden",
  healthy: "max-[1180px]:[&>:nth-child(5)]:hidden max-[1180px]:[&>:nth-child(7)]:hidden",
  parked: "max-[1180px]:[&>:nth-child(4)]:hidden max-[1180px]:[&>:nth-child(6)]:hidden",
} satisfies Record<RowGroup, string>;

/** The row's fix button: quiet text at rest, a full button while the row is hovered or focused. */
export const FIX_CLASS = cn(
  buttonVariants({ variant: "ghost", size: "sm" }),
  "max-w-full justify-self-end text-small text-text-secondary hover:bg-bg-hover hover:text-text-primary group-hover/row:bg-bg-tertiary group-hover/row:text-text-primary group-focus-within/row:bg-bg-tertiary group-focus-within/row:text-text-primary",
);

/** Selected-row treatment shared by the row: an accent border, softer fill, and a left accent bar. */
export function selectedRowClass(selected: boolean): string {
  return selected
    ? "border-accent bg-accent-softer shadow-[inset_2px_0_0_var(--color-accent)]"
    : "";
}

/** Rows in the table's sort order: `name` and `used` order as the Sort select says; `size`
 * (the "largest" option) orders by the full SKILL.md token count, ties broken by name. */
export function sortRows(
  skills: InstalledSkill[],
  sort: SortMode,
  usesBySkill: ReadonlyMap<string, number>,
): InstalledSkill[] {
  const rows = [...skills];
  if (sort === "name") {
    rows.sort((a, b) => a.name.localeCompare(b.name));
  } else if (sort === "used") {
    rows.sort((a, b) => (usesBySkill.get(b.name) ?? 0) - (usesBySkill.get(a.name) ?? 0));
  } else {
    rows.sort((a, b) => b.skill_md_tokens - a.skill_md_tokens || a.name.localeCompare(b.name));
  }
  return rows;
}
