// ============================================================================
// SkillCoverageMatrix - Rows = skills, columns = shared root + agents, cell =
// effective visibility (own folder, via the shared root or another agent's
// folder, or none)
// ============================================================================

import { Fragment, useRef } from "react";
import { defaultRangeExtractor } from "@tanstack/react-virtual";
import { Button } from "@skill-studio/ui";
import { AGENT_MATRIX_LABELS, deploymentDisplayName, agentMatrix } from "@skill-studio/lib";
import type { AgentMatrixCell } from "@skill-studio/lib";
import type { InstalledSkill } from "@skill-studio/lib";
import { useListVirtualizer } from "../../hooks/useListVirtualizer";
import { HarnessIcon, harnessIdFromLabel } from "../ui/HarnessIcon";
import { RichTooltipScope } from "../ui/RichTooltip";
import { TooltipControl } from "../ui/TooltipControl";

interface SkillCoverageMatrixProps {
  skills: InstalledSkill[];
  onSelectSkill: (name: string, deploymentPath?: string) => void;
  /** The copy a row opens on, so a scoped view never opens a copy from another scope. */
  deploymentPathForSkill?: (skill: InstalledSkill) => string | undefined;
}

const CELL_TITLE_BY_STATE = {
  own: "In the agent's folder",
  shared: "Via the Universal folder",
  cross: "Via another agent's folder",
  plugin: "From a plugin",
  none: "Not deployed",
} satisfies Record<AgentMatrixCell["state"], string>;

/** What a cell's marker means: its tooltip and its name for a screen reader. */
function cellTitle(cell: AgentMatrixCell): string {
  const base = CELL_TITLE_BY_STATE[cell.state];
  // A broken own-directory link doesn't hide effective visibility (e.g. a
  // healthy shared fallback), so the tooltip states both facts rather than
  // just "Broken link".
  return cell.isBroken ? `${base} (broken link)` : base;
}

/**
 * The marker swatch for one cell: filled square (own), hollow dotted square
 * (shared), or empty (none), with a red ring outline layered on top when
 * `isBroken` - the ring is the broken marker, the fill/outline underneath
 * still shows the effective visibility state.
 */
const MARKER_BY_STATE = {
  own: "bg-accent",
  shared:
    "border-[1.5px] border-accent/60 after:absolute after:top-1/2 after:left-1/2 after:size-[3px] after:-translate-x-1/2 after:-translate-y-1/2 after:rounded-full after:bg-accent/60 after:content-['']",
  cross: "border-[1.5px] border-accent/60",
  plugin: "bg-accent/60",
  none: "border border-border-subtle",
} satisfies Record<AgentMatrixCell["state"], string>;

function CoverageMarker({ cell }: { cell: AgentMatrixCell }) {
  const meaning = cellTitle(cell);
  return (
    <TooltipControl content={meaning}>
      {/* The 9px swatch sits in a 28px box, so the pointer does not have to land on the swatch. */}
      <span
        role="img"
        aria-label={meaning}
        className="inline-flex size-7 items-center justify-center align-middle"
      >
        <span
          className={`relative inline-block size-[9px] rounded-[2px] ${MARKER_BY_STATE[cell.state]} ${
            cell.isBroken ? "outline outline-[1.5px] outline-offset-[1.5px] outline-error" : ""
          }`}
        />
      </span>
    </TooltipControl>
  );
}

const HEADER_CELL_CLASS =
  "sticky top-0 z-10 h-9 border-b border-border-subtle bg-bg-secondary px-2.5 text-center text-caption font-medium text-text-tertiary";
const CELL_CLASS = "h-9 border-b border-border-subtle px-2.5 group-hover:bg-bg-hover";

/** `CELL_CLASS`'s `h-9`, its border included: every row is this tall, so none is measured. */
const ROW_HEIGHT = 36;
/** Rows drawn past each end of the visible range. */
const OVERSCAN = 8;

/** Holds the place of the rows that are not drawn, so the scrollbar and each row stay put. */
function UndrawnRows({ height }: { height: number }) {
  if (height <= 0) return null;
  return (
    <tr aria-hidden="true">
      <td colSpan={AGENT_MATRIX_LABELS.length + 2} className="p-0" style={{ height }} />
    </tr>
  );
}

/**
 * Skill x column visibility grid: a Universal column for the `.agents`
 * root, then one column per first-class agent. Clicking a row selects the
 * skill in the detail panel. The header row stays pinned while scrolling.
 * Only the rows in view are drawn; `aria-rowcount` gives the full count.
 */
export function SkillCoverageMatrix({
  skills,
  onSelectSkill,
  deploymentPathForSkill,
}: SkillCoverageMatrixProps) {
  const sorted = [...skills].sort((a, b) => a.name.localeCompare(b.name));
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const focusedNameRef = useRef<string | null>(null);

  const { virtualItems } = useListVirtualizer({
    count: sorted.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: OVERSCAN,
    // The grid is never taller than the window, so the first render already has its rows.
    initialRect: { width: window.innerWidth, height: window.innerHeight },
    // Always drawn, so Tab moves as it does with every row there: the first and last row, where Tab
    // enters, and the focused row with its neighbours, wherever the list has scrolled to.
    rangeExtractor: (range) => {
      const focused = sorted.findIndex((skill) => skill.name === focusedNameRef.current);
      const kept = [0, sorted.length - 1];
      if (focused !== -1) kept.push(focused - 1, focused, focused + 1);
      return [...new Set([...defaultRangeExtractor(range), ...kept])]
        .filter((index) => index >= 0 && index < sorted.length)
        .sort((a, b) => a - b);
    },
  });
  const rows = agentMatrix(virtualItems.map((item) => sorted[item.index]));

  return (
    <div
      ref={scrollRef}
      className="max-h-[calc(100vh-160px)] overflow-auto rounded-md border border-border"
    >
      {/* One tooltip instance for the grid: a marker in every cell would mount thousands. */}
      <RichTooltipScope>
        <table className="w-full border-collapse text-small" aria-rowcount={sorted.length + 1}>
          <thead>
            <tr aria-rowindex={1}>
              <th className={HEADER_CELL_CLASS}>
                Skill
                {/* Every name, unseen, one per line in the row button's type and padding: the
                    widest one sets the column's width, so it stays the same as rows come and go. */}
                <span
                  aria-hidden="true"
                  className="invisible block h-0 overflow-hidden px-[11px] text-sm font-medium whitespace-pre"
                >
                  {sorted.map((skill) => skill.name).join("\n")}
                </span>
              </th>
              <th className={HEADER_CELL_CLASS}>
                <TooltipControl content="Universal folder (.agents/skills)">
                  <span
                    role="img"
                    aria-label="Universal folder"
                    className="inline-flex items-center justify-center"
                  >
                    <HarnessIcon harness="shared" size={15} />
                  </span>
                </TooltipControl>
              </th>
              {AGENT_MATRIX_LABELS.map((label) => {
                const harnessId = harnessIdFromLabel(label);
                const name = deploymentDisplayName(label);
                return (
                  <th key={label} className={HEADER_CELL_CLASS}>
                    <TooltipControl content={name}>
                      <span
                        role="img"
                        aria-label={name}
                        className="inline-flex items-center justify-center"
                      >
                        {harnessId ? <HarnessIcon harness={harnessId} size={15} /> : label}
                      </span>
                    </TooltipControl>
                  </th>
                );
              })}
            </tr>
          </thead>
          <tbody>
            {rows.map(({ skill, shared, cells }, position) => {
              const { index, start } = virtualItems[position];
              return (
                <Fragment key={skill.name}>
                  <UndrawnRows height={start - (virtualItems[position - 1]?.end ?? 0)} />
                  <tr
                    className="group"
                    aria-rowindex={index + 2}
                    onFocus={() => {
                      focusedNameRef.current = skill.name;
                    }}
                  >
                    <td className={`${CELL_CLASS} text-left text-text-primary`}>
                      <Button
                        variant="ghost"
                        className="w-full justify-start"
                        onClick={() => onSelectSkill(skill.name, deploymentPathForSkill?.(skill))}
                      >
                        {skill.name}
                      </Button>
                    </td>
                    <td className={`${CELL_CLASS} text-center`}>
                      <CoverageMarker cell={shared} />
                    </td>
                    {AGENT_MATRIX_LABELS.map((label) => (
                      <td key={label} className={`${CELL_CLASS} text-center`}>
                        <CoverageMarker cell={cells[label]} />
                      </td>
                    ))}
                  </tr>
                </Fragment>
              );
            })}
          </tbody>
        </table>
      </RichTooltipScope>
    </div>
  );
}
