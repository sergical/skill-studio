// ============================================================================
// SkillCoverageMatrix - Rows = skills, columns = shared root + agents, cell =
// effective visibility (own folder, via the shared root or another agent's
// folder, or none)
// ============================================================================

import { Button } from "@skill-studio/ui";
import { AGENT_MATRIX_LABELS, deploymentDisplayName, agentMatrix } from "@skill-studio/lib";
import type { AgentMatrixCell } from "@skill-studio/lib";
import type { InstalledSkill } from "@skill-studio/lib";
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

/**
 * Skill x column visibility grid: a Universal column for the `.agents`
 * root, then one column per first-class agent. Clicking a row selects the
 * skill in the detail panel. The header row stays pinned while scrolling.
 */
const HEADER_CELL_CLASS =
  "sticky top-0 z-10 h-9 border-b border-border-subtle bg-bg-secondary px-2.5 text-center text-caption font-medium text-text-tertiary";
const CELL_CLASS = "h-9 border-b border-border-subtle px-2.5 group-hover:bg-bg-hover";

export function SkillCoverageMatrix({
  skills,
  onSelectSkill,
  deploymentPathForSkill,
}: SkillCoverageMatrixProps) {
  const sorted = [...skills].sort((a, b) => a.name.localeCompare(b.name));
  const rows = agentMatrix(sorted);

  return (
    <div className="max-h-[calc(100vh-160px)] overflow-auto rounded-md border border-border">
      {/* One tooltip instance for the grid: a marker in every cell would mount thousands. */}
      <RichTooltipScope>
        <table className="w-full border-collapse text-small">
          <thead>
            <tr>
              <th className={HEADER_CELL_CLASS}>Skill</th>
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
            {rows.map(({ skill, shared, cells }) => (
              <tr key={skill.name} className="group">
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
            ))}
          </tbody>
        </table>
      </RichTooltipScope>
    </div>
  );
}
