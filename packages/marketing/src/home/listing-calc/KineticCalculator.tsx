import { memo } from "react";
import * as stylex from "@stylexjs/stylex";

import { AgentIcon } from "../../AgentIcon";
import { homeSectionStyles, homeSpacing } from "../HomeSection.stylex";
import { CopyButton } from "../CopyButton";
import { siteTokens, siteType } from "../../SiteTheme.stylex";
import {
  CONTEXT_WINDOWS,
  ESTIMATE_NOTE,
  MAX_PROJECT_SKILLS,
  MAX_SKILLS,
  claudeFollowUp,
  claudeSentence,
  codexSentence,
  format,
} from "./budget";
import {
  AGENT_OPTIONS,
  ClaudeFractionControl,
  CodexOverrideControl,
  ProjectSkillsControl,
  SkillsControl,
  useCalculator,
  type Calculator,
} from "./calc-shared";
import { Segmented, Slider } from "./controls";

const DIGITS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] as const;
const LISTING_COMMAND = "npx skill-studio@latest listing";
const MAX_DOTS = MAX_SKILLS + MAX_PROJECT_SKILLS;
const DOT_SLOTS = Array.from({ length: MAX_DOTS }, (_, index) => index);

type DotState = "described" | "nameOnly" | "leftOut" | "off";

/**
 * Vertical digit reel keyed by place value from the right, so 98 -> 145 rolls the ones and tens
 * slots cleanly without scale bounce or horizontal shift.
 */
function RollingNumber({ value }: { value: number }) {
  const formatted = format(value);
  const chars = formatted.split("");
  return (
    <span {...stylex.props(styles.bigNumber)}>
      <span {...stylex.props(homeSectionStyles.visuallyHidden)}>{formatted}</span>
      <span aria-hidden="true" {...stylex.props(styles.rollingRow)}>
        {chars.map((char, index) => {
          const place = chars.length - 1 - index;
          const digit = Number(char);
          if (Number.isNaN(digit)) {
            return (
              <span key={`sep-${place}`} {...stylex.props(styles.digitSep)}>
                {char}
              </span>
            );
          }
          return (
            <span key={`d-${place}`} {...stylex.props(styles.digitMask)}>
              <span {...stylex.props(styles.digitReel, styles.digitAt(digit))}>
                {DIGITS.map((d) => (
                  <span key={d} {...stylex.props(styles.digitCell)}>
                    {d}
                  </span>
                ))}
              </span>
            </span>
          );
        })}
      </span>
    </span>
  );
}

// Colours change in a wave from the first dot to the last, capped so a big list still settles fast.
const Dot = memo(function Dot({
  state,
  index,
  project,
}: {
  state: DotState;
  index: number;
  project: boolean;
}) {
  return (
    <span
      style={{ transitionDelay: `${Math.min(index * 1.2, 320)}ms` }}
      {...stylex.props(styles.dot, styles[state], project && styles.dotProject)}
    />
  );
});

// Claude Code counts its list in characters; show the fraction of the window in tokens so both
// agents read in the same unit.
function budgetTagFor(calc: Calculator) {
  if (calc.agent === "codex") return `${format(calc.codex.budget)} tokens`;
  return `${format(Math.round(calc.claude.budgetTokens))} tokens`;
}

export function KineticCalculator() {
  const calc = useCalculator();
  const isClaude = calc.agent === "claude";
  const kept = isClaude ? calc.claude.described : calc.total - calc.codex.leftOut;

  const stateAt = (index: number): DotState => {
    if (index >= calc.total) return "off";
    if (isClaude) return index < calc.claude.described ? "described" : "nameOnly";
    if (index < calc.codex.full) return "described";
    if (calc.codex.shortened > 0) return "nameOnly";
    return index < calc.total - calc.codex.leftOut ? "nameOnly" : "leftOut";
  };

  const windowLabel = CONTEXT_WINDOWS[calc.windowIndex].label;

  return (
    <div {...stylex.props(homeSectionStyles.columns, styles.calculator)}>
      <div {...stylex.props(styles.column)}>
        <div>
          <h2 {...stylex.props(homeSectionStyles.title)}>How many skills fit?</h2>
          <p {...stylex.props(homeSectionStyles.intro)}>
            Descriptions help your agent pick the right skill.
          </p>
        </div>
        <div {...stylex.props(styles.panel)}>
          <Segmented
            label="Agent"
            options={AGENT_OPTIONS}
            value={calc.agent}
            onChange={calc.setAgent}
            sliding
            equalWidth
          />
          <SkillsControl calc={calc} />
          <Slider
            label="Context window"
            value={calc.windowIndex}
            valueText={windowLabel}
            min={0}
            max={CONTEXT_WINDOWS.length - 1}
            onChange={calc.setWindowIndex}
            springy
            marks={CONTEXT_WINDOWS.map((option) => option.label)}
          />
          {isClaude ? <ClaudeFractionControl calc={calc} /> : <CodexOverrideControl calc={calc} />}
          <ProjectSkillsControl calc={calc} />
        </div>
      </div>
      <div {...stylex.props(styles.column)}>
        <div {...stylex.props(styles.headline)}>
          <RollingNumber value={kept} />
          <span {...stylex.props(styles.bigLabel)}>
            of {format(calc.total)} skills
            <br />
            {isClaude
              ? "keep their description"
              : calc.codex.full === calc.total
                ? "fit in full"
                : "stay in the list"}
          </span>
          <span {...stylex.props(styles.budgetTag)}>
            <AgentIcon agent={calc.agent} size={14} />
            {budgetTagFor(calc)}
          </span>
        </div>
        <div aria-hidden="true">
          <div {...stylex.props(styles.field)}>
            {DOT_SLOTS.map((index) => (
              <Dot
                key={index}
                index={index}
                state={stateAt(index)}
                project={index >= calc.skills && index < calc.total}
              />
            ))}
          </div>
          <ul {...stylex.props(styles.legend)}>
            <li {...stylex.props(styles.legendItem)}>
              <span {...stylex.props(styles.key, styles.described)} />
              {isClaude ? "Described" : "Full"}
            </li>
            <li {...stylex.props(styles.legendItem)}>
              <span {...stylex.props(styles.key, styles.nameOnly)} />
              {isClaude || (calc.codex.leftOut > 0 && !calc.codex.shortened)
                ? "Name only"
                : "Shortened"}
            </li>
            {!isClaude && (
              <li {...stylex.props(styles.legendItem)}>
                <span {...stylex.props(styles.key, styles.leftOut)} />
                Left out
              </li>
            )}
            {calc.withProject && (
              <li {...stylex.props(styles.legendItem)}>
                <span {...stylex.props(styles.key, styles.described, styles.dotProject)} />
                Project skill
              </li>
            )}
          </ul>
        </div>
        <div>
          <p role="status" {...stylex.props(styles.result)}>
            {isClaude ? claudeSentence(calc.claude) : codexSentence(calc.codex)}{" "}
            {isClaude &&
              calc.claude.nameOnly > 0 &&
              claudeFollowUp(calc.claude, calc.contextWindow.tokens)}
          </p>
          <p {...stylex.props(styles.note)}>{ESTIMATE_NOTE}</p>
        </div>
        <div {...stylex.props(styles.ctaBar)}>
          <span>Measure your real list</span>
          <CopyButton command={LISTING_COMMAND} countAs="listing" />
        </div>
      </div>
    </div>
  );
}

const STACKED = "@media (max-width: 1000px)";
const PHONE = "@media (max-width: 600px)";
const styles = stylex.create({
  calculator: {
    fontSize: siteType.label,
    lineHeight: 1.5,
    fontVariantNumeric: "tabular-nums",
    rowGap: { default: homeSpacing.panelStackGap, [PHONE]: 16 },
  },
  column: {
    display: { default: "grid", [STACKED]: "contents" },
    gap: homeSpacing.panelStackGap,
    gridTemplateColumns: "minmax(0, 1fr)",
    minWidth: 0,
  },
  panel: {
    order: { default: 0, [STACKED]: 2 },
    alignSelf: "start",
    backgroundColor: siteTokens.surface,
    borderRadius: 16,
    border: `1px solid ${siteTokens.border}`,
    display: "flex",
    flexDirection: "column",
    gap: { default: homeSpacing.panelStackGap, [STACKED]: 16 },
    padding: homeSpacing.panelInset,
  },
  headline: { alignItems: "flex-end", display: "flex", flexWrap: "wrap", gap: "6px 14px" },
  bigNumber: {
    color: siteTokens.text,
    display: "inline-block",
    fontSize: "clamp(48px, 6vw, 84px)",
    fontWeight: 680,
    letterSpacing: "-.045em",
    lineHeight: 1,
  },
  rollingRow: {
    display: "inline-flex",
    alignItems: "flex-end",
  },
  digitMask: {
    display: "inline-block",
    height: "1em",
    lineHeight: 1,
    overflow: "hidden",
  },
  digitReel: {
    display: "flex",
    flexDirection: "column",
    transition: {
      default: "transform 240ms cubic-bezier(0.23, 1, 0.32, 1)",
      "@media (prefers-reduced-motion: reduce)": "none",
    },
  },
  digitAt: (digit: number) => ({ transform: `translateY(${-digit * 10}%)` }),
  digitCell: {
    display: "block",
    height: "1em",
    lineHeight: 1,
    textAlign: "center",
  },
  digitSep: {
    display: "inline-block",
    lineHeight: 1,
  },
  bigLabel: {
    color: siteTokens.muted,
    paddingBottom: { default: 6, [PHONE]: 0 },
  },
  budgetTag: {
    alignItems: "center",
    alignSelf: "center",
    color: siteTokens.muted,
    display: "inline-flex",
    gap: 6,
    marginLeft: "auto",
    "@media (max-width: 490px)": {
      order: -1,
      flexBasis: "100%",
    },
  },
  field: {
    display: "grid",
    gap: { default: 4, [PHONE]: 2 },
    gridTemplateColumns: {
      default: "repeat(auto-fill, minmax(14px, 1fr))",
      [PHONE]: "repeat(40, minmax(0, 1fr))",
    },
  },
  dot: {
    aspectRatio: "1",
    borderRadius: { default: 3, [PHONE]: 1.5 },
    transitionDuration: "200ms",
    transitionProperty: {
      default: "background-color, opacity, transform, box-shadow",
      "@media (prefers-reduced-motion: reduce)": "none",
    },
    transitionTimingFunction: "ease-out",
  },
  described: { backgroundColor: siteTokens.success },
  nameOnly: { backgroundColor: siteTokens.warning },
  leftOut: { backgroundColor: "transparent", boxShadow: `inset 0 0 0 1px ${siteTokens.muted}` },
  // Quiet capacity pegs keep the stage height fixed without visually competing with active skills.
  off: {
    backgroundColor: siteTokens.muted,
    borderRadius: 999,
    opacity: 0.2,
    transform: "scale(0.32)",
  },
  // Shrink the mark without covering the outline of a skill Codex left out.
  dotProject: { transform: "scale(0.65)" },
  result: {
    fontSize: siteType.body,
    lineHeight: 1.6,
    margin: 0,
    maxWidth: "60ch",
    textWrap: "balance",
    // On phones the sliders sit below the answer. Keep them still during a drag.
    [PHONE]: { minHeight: "2lh", alignContent: "center" },
  },
  legend: {
    color: siteTokens.muted,
    display: "flex",
    flexWrap: "wrap",
    gap: "6px 16px",
    listStyle: "none",
    margin: "16px 0 0",
    padding: 0,
  },
  legendItem: { alignItems: "center", display: "inline-flex", gap: 6 },
  key: { borderRadius: 3, display: "inline-block", height: 10, width: 10 },
  note: { margin: "4px 0 0", color: siteTokens.muted, textWrap: "balance" },
  ctaBar: {
    order: { default: 0, [STACKED]: 3 },
    alignItems: "center",
    borderTopColor: siteTokens.border,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    display: "flex",
    flexWrap: "wrap",
    gap: "8px 16px",
    paddingTop: 16,
  },
});
