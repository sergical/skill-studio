// ============================================================================
// SkillRowCells - the cells of a skill row on Skills: the row slot (state
// icon or checkbox), the name, the reason and the number.
// ============================================================================

import type { ComponentProps } from "react";
import { CircleAlert, CircleArrowDown, CirclePause, TriangleAlert } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { formatTokens } from "@skill-studio/lib";
import type { InstalledSkill } from "@skill-studio/lib";
import { CheckboxControl } from "../ui/CheckboxControl";
import { RichTooltip } from "../ui/RichTooltip";
import type { RowState } from "./skill-row-state";

/** One icon and colour per state, so two rows of one group never look different. */
const GLYPHS = {
  broken: { Icon: CircleAlert, color: "text-error" },
  warning: { Icon: TriangleAlert, color: "text-warning" },
  update: { Icon: CircleArrowDown, color: "text-accent" },
  parked: { Icon: CirclePause, color: "text-text-tertiary" },
} satisfies Record<RowState["kind"], { Icon: LucideIcon; color: string }>;

/** The state icon in its colour, with an `sr-only` label so the state reads without
 * sight of the colour. */
export function RowGlyph({ state }: { state: RowState }) {
  const { Icon, color } = GLYPHS[state.kind];
  return (
    <span className={`inline-flex items-center ${color}`}>
      <Icon size={14} aria-hidden />
      <span className="sr-only">{state.label}</span>
    </span>
  );
}

/** The Tokens cell's tooltip: the two costs a skill's Tokens column tracks - the prompt line
 * an agent loads on every turn, and the full SKILL.md paid only when the skill runs. */
function TokensTooltip({ skill }: { skill: InstalledSkill }) {
  return (
    <div className="grid grid-cols-1 gap-1 text-small">
      <div className="flex flex-col gap-0.5">
        <span className="tabular-nums text-text-primary">
          {skill.description_tokens.toLocaleString()} tokens · prompt cost
        </span>
        <span className="text-caption text-text-tertiary">
          name + description, loaded every turn. Codex 0.176 and later loads only the name and path
          by default
        </span>
      </div>
      <div className="flex flex-col gap-0.5">
        <span className="tabular-nums text-text-primary">
          {skill.skill_md_tokens.toLocaleString()} tokens · full SKILL.md
        </span>
        <span className="text-caption text-text-tertiary">loaded when the skill is used</span>
      </div>
    </div>
  );
}

const INVOCATION_MARK = {
  "user-only": ["You only", "Only you can start it. Agents do not start it by themselves."],
  "model-only": ["Agents only", "Only agents can start it. It has no command for you to type."],
} satisfies Record<"user-only" | "model-only", [string, string]>;

/** Who can start the skill, when it is not both you and agents, so most rows stay quiet. */
function InvocationMark({ skill }: { skill: InstalledSkill }) {
  if (skill.invocation === "both") return null;
  const [label, meaning] = INVOCATION_MARK[skill.invocation];
  return (
    <RichTooltip content={<span className="text-small">{meaning}</span>}>
      <span className="shrink-0 text-small whitespace-nowrap text-text-tertiary">{label}</span>
    </RichTooltip>
  );
}

/** The skill's name: a truncated label plus its `InvocationMark`. */
export function SkillNameCell({ skill }: { skill: InstalledSkill }) {
  return (
    <span className="flex min-w-0 items-center gap-1.5">
      <span className="min-w-0 truncate text-body text-text-primary">{skill.name}</span>
      <InvocationMark skill={skill} />
    </span>
  );
}

type CheckboxChange = ComponentProps<typeof CheckboxControl>["onCheckedChange"];

interface SlotCellProps {
  skill: InstalledSkill;
  state: RowState | null;
  checked: boolean;
  /** Whether any row on the page is checked: a row with no state then shows its checkbox. */
  hasSelection: boolean;
  onCheckedChange: CheckboxChange;
}

/** The row's first cell: the state icon at rest, the selection checkbox in the same place on
 * hover, focus, or once checked. */
export function SlotCell({ skill, state, checked, hasSelection, onCheckedChange }: SlotCellProps) {
  const checkboxShown = checked || (hasSelection && state === null);
  return (
    <span className="relative inline-flex size-3.5 items-center justify-center">
      {state && !checkboxShown && (
        <span className="pointer-events-none absolute inset-0 inline-flex items-center justify-center group-hover/row:opacity-0 group-focus-within/row:opacity-0">
          <RowGlyph state={state} />
        </span>
      )}
      <span
        className={`inline-flex items-center justify-center ${
          checkboxShown
            ? ""
            : "opacity-0 group-hover/row:opacity-100 group-focus-within/row:opacity-100"
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        <CheckboxControl
          checked={checked}
          onCheckedChange={onCheckedChange}
          ariaLabel={`Select ${skill.name}`}
        />
      </span>
    </span>
  );
}

/** The row's number: uses in the last 30 days, or the SKILL.md size while the list is sorted by
 * Largest. The group's header names it. A skill with no recorded use shows nothing rather than
 * "0": the agents that reach it may keep no history Skill Studio can read. */
export function RowMetric({
  skill,
  uses,
  sizeSort,
}: {
  skill: InstalledSkill;
  uses: number;
  sizeSort: boolean;
}) {
  if (!sizeSort && uses === 0) return null;
  const words = `${uses.toLocaleString()} ${uses === 1 ? "use" : "uses"} in the last 30 days`;
  return (
    <RichTooltip content={sizeSort ? <TokensTooltip skill={skill} /> : words}>
      <span className="text-small whitespace-nowrap text-text-secondary tabular-nums">
        {sizeSort ? formatTokens(skill.skill_md_tokens) : uses.toLocaleString()}
        <span className="sr-only">{sizeSort ? " tokens" : uses === 1 ? " use" : " uses"}</span>
      </span>
    </RichTooltip>
  );
}

/** Why the row is in its group, with the rest of what is known in the tooltip. In a fold, whose line
 * says the problem, only what differs from row to row is in sight. */
export function ReasonCell({ state, isInFold }: { state: RowState | null; isInFold: boolean }) {
  if (!state?.note) return null;
  const seen = isInFold ? state.foldNote : state.note;
  if (!seen) return <span className="sr-only">{state.note}</span>;
  const note = (
    <span className="min-w-0 truncate text-small text-text-secondary select-text">{seen}</span>
  );
  if (state.more.length === 0) return note;
  return (
    <RichTooltip
      content={
        <div className="flex flex-col gap-1 text-small">
          {state.more.map((line) => (
            <span key={line}>{line}</span>
          ))}
        </div>
      }
    >
      {note}
    </RichTooltip>
  );
}
