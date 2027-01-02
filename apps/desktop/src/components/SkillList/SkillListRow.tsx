// ============================================================================
// SkillListRow - One row of SkillListTable: the slot, name, disk location,
// harness stack, note, and fix for one skill, absolutely positioned within
// its group by the caller's virtualizer.
// ============================================================================

import type { CSSProperties } from "react";
import { skillForCoverageScope } from "@skill-studio/lib";
import type { InstalledSkill, SkillListFilterScope } from "@skill-studio/lib";
import { useAppStore } from "../../store/appStore";
import { HarnessStack } from "./HarnessStack";
import { RowFixButton } from "./RowFixButton";
import { ReasonCell, RowMetric, SkillNameCell, SlotCell } from "./SkillRowCells";
import { NARROW_HIDES, ROW_CLASS, SKILL_ROW_GRID, selectedRowClass } from "./skill-row-format";
import { SkillLocationCell } from "./SkillLocationCell";
import { rowClickOpensSkill } from "./skill-row-click";
import { DEFAULT_HARNESS_LIST, whereFacts } from "./skill-row-state";
import type { RowGroup, RowState } from "./skill-row-state";
import type { SectionId } from "../../lib/skill-list-model";

interface SkillListRowProps {
  skill: InstalledSkill;
  /** `skill` with its plugin copies too, for the agent icons; `skill` when absent. */
  readerSkill?: InstalledSkill;
  scope: SkillListFilterScope;
  /** This row's position in the grouped `rows` array - `aria-rowindex` and shift-click. */
  index: number;
  /** The virtualizer's absolute positioning within the row's group container. */
  style: CSSProperties;
  group: RowGroup;
  /** The group or fold the row closes with, on ArrowLeft. */
  section: SectionId;
  state: RowState | null;
  /** Uses in the last 30 days, 0 when none were recorded. */
  uses: number;
  /** The list is sorted by Largest: the row's number is its size, not its uses. */
  sizeSort: boolean;
  checked: boolean;
  /** Whether any row in the table is checked. */
  hasSelection: boolean;
  /** Whether this row is the skill currently open in the detail panel. */
  isOpenSkill: boolean;
  tabIndex: number;
  rowRef: (el: HTMLDivElement | null) => void;
  onOpen: () => void;
  onAct: (label: string, skill: InstalledSkill) => void;
  onCheckedChange: (shiftKey: boolean) => void;
  /** Whether Update all is on this row now; see `RowFixButton`'s `busy`. */
  busy?: boolean;
}

export function SkillListRow({
  skill,
  readerSkill,
  scope,
  index,
  style,
  group,
  section,
  state,
  uses,
  sizeSort,
  checked,
  hasSelection,
  isOpenSkill,
  tabIndex,
  rowRef,
  onOpen,
  onAct,
  onCheckedChange,
  busy: batchBusy,
}: SkillListRowProps) {
  const scopedSkill = skillForCoverageScope(skill, scope);
  const busy = useAppStore((s) => s.rowActs.get(skill.name) === null);
  return (
    <div
      ref={rowRef}
      role="row"
      data-group={section}
      aria-rowindex={index + 1}
      aria-selected={checked}
      aria-busy={busy}
      tabIndex={tabIndex}
      style={style}
      // `scroll-mt-7` (28px, `HEADER_HEIGHT`) keeps a row scrolled to by `scrollIntoView` from
      // surfacing under its group's sticky header.
      className={`${ROW_CLASS} ${SKILL_ROW_GRID} ${NARROW_HIDES[group]} scroll-mt-7 hover:bg-bg-secondary focus-visible:outline-2 focus-visible:outline-accent -outline-offset-2 ${selectedRowClass(
        isOpenSkill,
      )} ${skill.parked ? "text-text-tertiary" : ""}`}
      onClick={(e) => {
        // SAFETY: a click's target is always an Element; browsers retarget clicks on text
        // to the parent element.
        if (rowClickOpensSkill(e.currentTarget, e.target as Element)) onOpen();
      }}
    >
      <div role="gridcell" className="flex items-center justify-center">
        <SlotCell
          skill={skill}
          state={state}
          checked={checked}
          hasSelection={hasSelection}
          onCheckedChange={(_checked, eventDetails) => {
            // SAFETY: the underlying event is a pointer or keyboard event, both of which carry `shiftKey`.
            const shiftKey = (eventDetails.event as MouseEvent | KeyboardEvent).shiftKey;
            onCheckedChange(shiftKey);
          }}
        />
      </div>
      <div role="gridcell" className="flex min-w-0">
        <SkillNameCell skill={skill} />
      </div>
      <div role="gridcell" className="flex min-w-0">
        <SkillLocationCell locations={whereFacts(scopedSkill, DEFAULT_HARNESS_LIST).locations} />
      </div>
      <div role="gridcell" className="flex min-w-0">
        {/* No agent reads a parked skill, which its group says already. */}
        {group !== "parked" && (
          <HarnessStack
            skill={skillForCoverageScope(readerSkill ?? skill, scope)}
            harnessList={DEFAULT_HARNESS_LIST}
          />
        )}
      </div>
      <div role="gridcell" className="flex min-w-0">
        <ReasonCell state={state} isInFold={section !== group} />
      </div>
      <div role="gridcell" className="text-right">
        <RowMetric skill={skill} uses={uses} sizeSort={sizeSort} />
      </div>
      <div role="gridcell" className="flex min-w-0 justify-end">
        <RowFixButton skill={skill} label={state?.action ?? null} onAct={onAct} busy={batchBusy} />
      </div>
    </div>
  );
}
