// ============================================================================
// GroupHead - the sticky header of a Skills list state group: chevron, label,
// count, the names of the columns its rows show, and an optional trailing
// action (Update all on Updates).
// ============================================================================

import type { ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { Button, CollapsibleTrigger, cn } from "@skill-studio/ui";
import type { SectionId } from "../../lib/skill-list-model";
import { SKILL_ROW_GRID } from "./skill-row-format";
import type { RowGroup } from "./skill-row-state";

const CHEVRON_CLASS =
  "size-3.5 shrink-0 -rotate-90 text-text-tertiary transition-transform motion-reduce:transition-none";

const skillCount = (label: string, count: number) =>
  `${label}, ${count} skill${count === 1 ? "" : "s"}`;

/** The name of the column with each row's few words. Updates have none: their note stands there. */
const REASON_NAME = {
  broken: "Why",
  warning: "Why",
  update: null,
  healthy: null,
  parked: "Since",
} satisfies Record<RowGroup, string | null>;

/** The names of the columns, over the cells `NARROW_HIDES` leaves in each group's rows. */
function ColumnNames({
  group,
  metric,
  note,
  isNoteLong,
  hasRows,
}: Pick<GroupHeadProps, "group" | "metric" | "note" | "isNoteLong" | "hasRows">) {
  const reason = REASON_NAME[group];
  const narrowOnly = (isShown: boolean) => !isShown && "max-[1180px]:hidden";
  return (
    <>
      <span className={cn(narrowOnly(!isNoteLong))}>{hasRows && "Project"}</span>
      <span className={cn(narrowOnly(reason === null && !isNoteLong))}>
        {hasRows && group !== "parked" && "Agents"}
      </span>
      <span className={cn("whitespace-nowrap", narrowOnly(reason !== null))}>
        {reason ? hasRows && reason : note}
      </span>
      <span className={cn("text-right whitespace-nowrap", narrowOnly(group === "healthy"))}>
        {hasRows && metric}
      </span>
    </>
  );
}

interface GroupHeadProps {
  group: RowGroup;
  label: string;
  count: number;
  /** A few words after the count: what the count leaves out, or how far Update all is. */
  note?: string;
  /** In a narrow window the note needs the room of the next two columns. */
  isNoteLong?: boolean;
  /** What the rows' number is: "30-day uses". */
  metric: string;
  /** Whether a row of the group is in view: with every row folded away, no column needs a name. */
  hasRows: boolean;
  extra?: ReactNode;
}

/** A group's sticky header. Sits inside a `Collapsible`, whose `data-panel-open` drives the
 * chevron. The trigger's accessible name spells out label and count, since the visible count is a
 * bare number; `data-group-header` lets `useRowCursor` find it for ArrowLeft and ArrowRight. */
export function GroupHead({
  group,
  label,
  count,
  note,
  isNoteLong,
  metric,
  hasRows,
  extra,
}: GroupHeadProps) {
  return (
    <div
      className={`sticky top-0 z-1 grid h-7 w-full items-center rounded-sm bg-bg-secondary text-caption text-text-tertiary ${SKILL_ROW_GRID}`}
    >
      <CollapsibleTrigger
        data-group-header={group}
        className={cn(
          "group/head col-[1/3] flex h-full min-w-0 items-center gap-3 text-left text-small font-medium text-text-secondary",
          isNoteLong && "max-[1180px]:col-[1/5]",
        )}
        aria-label={skillCount(label, count)}
      >
        <ChevronDown
          className={`${CHEVRON_CLASS} group-data-panel-open/head:rotate-0`}
          aria-hidden
        />
        <span className="flex min-w-0 items-center gap-2 whitespace-nowrap">
          {label}
          <span className="font-normal text-text-tertiary tabular-nums">{count}</span>
          {note && (
            <span className="font-normal text-text-tertiary tabular-nums min-[1180px]:hidden">
              {note}
            </span>
          )}
        </span>
      </CollapsibleTrigger>
      <ColumnNames
        group={group}
        metric={metric}
        note={note}
        isNoteLong={isNoteLong}
        hasRows={hasRows}
      />
      <span className="justify-self-end">{extra}</span>
    </div>
  );
}

interface FoldHeadProps {
  id: SectionId;
  title: string;
  count: number;
  isOpen: boolean;
  onToggle: () => void;
}

/** One line for the rows of a group that have the same problem. */
export function FoldHead({ id, title, count, isOpen, onToggle }: FoldHeadProps) {
  return (
    <Button
      variant="ghost"
      data-group-header={id}
      aria-expanded={isOpen}
      aria-label={skillCount(title, count)}
      className="h-8 w-full justify-start gap-3 rounded-none border-0 border-b border-border-subtle px-3 text-body font-normal text-text-primary"
      onClick={onToggle}
    >
      <ChevronDown className={cn(CHEVRON_CLASS, isOpen && "rotate-0")} aria-hidden />
      {title}
      <span className="-ml-1 text-small text-text-tertiary tabular-nums">{count} skills</span>
    </Button>
  );
}
