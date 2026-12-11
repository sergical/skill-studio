// ============================================================================
// Skill Studio - Agent benchmark section
// Renders the results file from tools/agent-bench as three measures: time, tool
// calls and wrong answers, by hand against Skill Studio, one bar per side.
// Every run stays in the table below.
// ============================================================================
import { useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import * as stylex from "@stylexjs/stylex";
import { ChevronDown } from "lucide-react";

import rawData from "../data/agent-benchmark.json";
import { siteTokens, siteType } from "../SiteTheme.stylex";
import { GITHUB_REPOSITORY_URL, MCP_DOCS_URL } from "../site-links";
import { chartTokens } from "./BenchmarkChart.stylex";
import { closeDisclosureWithMotion } from "./disclosure-close";
import {
  HARNESS_NAMES,
  harnessName,
  benchSummary,
  cellsForTask,
  formatMetric,
  formatRatio,
  rowKey,
  type BenchCell,
  type BenchData,
  type BenchMethod,
  type BenchMetric,
  type BenchSummary,
  type BenchTask,
} from "./benchmark-summary";
import { homeSectionStyles, homeSpacing } from "./HomeSection.stylex";

// SAFETY: `bench.py report` writes this file in the BenchData shape.
const data = rawData as BenchData;

const TASKS: ReadonlyArray<{ id: BenchTask; label: string; question: string }> = [
  {
    id: "usage",
    label: "Skill usage",
    question: "How many skills do I have, which did I use in the last 30 days, and how often?",
  },
  {
    id: "share",
    label: "Share a setup",
    question: "Which repos did my skills come from, and which do I need to send as files?",
  },
  {
    id: "update",
    label: "Check an update",
    question: "How many skills came from the updated pack, and which agent copies are stale?",
  },
];

const METRICS: ReadonlyArray<{ id: BenchMetric; label: string }> = [
  { id: "duration_s", label: "Time" },
  { id: "cost_usd", label: "Cost" },
  { id: "correct_share", label: "Correct" },
  { id: "tool_calls", label: "Tool calls" },
];

const METHOD_LABELS = {
  raw: "By hand",
  cli: "Skill Studio CLI",
  mcp: "Skill Studio MCP",
} satisfies Record<BenchMethod, string>;

// Give the first comparison time to read. On a task change the bars finish with the selector.
const REVEAL_MS = 480;
const TASK_CHANGE_MS = 260;
// Share of a measure on screen before its bars grow, so the short ones do not finish unseen.
const MEASURE_IN_VIEW = 0.5;
const WIN_RATIO = 1.25;
const MIN_BAR_PX = 3;
const RAIL_STEPS = new Map([
  ["ArrowDown", 1],
  ["ArrowRight", 1],
  ["ArrowUp", -1],
  ["ArrowLeft", -1],
]);
const HARNESS_ORDER = [...HARNESS_NAMES.keys()];

interface BarValue {
  value: number;
  /** Share of the track a finished bar fills. */
  share: number;
  /** The label for a value on the way up, and for the final value. */
  text: (value: number) => string;
}

interface Measure {
  id: string;
  big: string;
  word: string;
  byHand: BarValue;
  studio: BarValue;
}

// The ratio of the two numbers the reader sees, so the page agrees with itself.
function lead(byHand: number, studio: number, win: string, lose: string, tie: string) {
  const times = byHand / studio;
  if (times >= WIN_RATIO) return { big: formatRatio(times), word: win };
  if (times <= 1 / WIN_RATIO) return { big: formatRatio(1 / times), word: lose };
  return { big: "Same", word: `${tie}, within 25%` };
}

const secondsText = (value: number) => `${Math.round(value)} s`;

// A median over an even count of pairs can end in .5, and shows as it is. Any other fraction is
// a value on the way up, and shows whole.
const callsText = (value: number) => {
  const shown = Number.isInteger(value * 2) ? value : Math.round(value);
  return `${shown} ${shown === 1 ? "call" : "calls"}`;
};

function measuresFor({ byHand, studio }: BenchSummary): Measure[] {
  const seconds = { byHand: Math.round(byHand.seconds), studio: Math.round(studio.seconds) };
  const slowest = Math.max(seconds.byHand, seconds.studio);
  const mostCalls = Math.max(byHand.toolCalls, studio.toolCalls);
  const measures: Measure[] = [
    {
      id: "time",
      ...lead(seconds.byHand, seconds.studio, "faster", "slower", "time"),
      byHand: { value: seconds.byHand, share: seconds.byHand / slowest, text: secondsText },
      studio: { value: seconds.studio, share: seconds.studio / slowest, text: secondsText },
    },
    {
      id: "calls",
      ...lead(
        byHand.toolCalls,
        studio.toolCalls,
        "fewer tool calls",
        "more tool calls",
        "tool calls",
      ),
      byHand: { value: byHand.toolCalls, share: byHand.toolCalls / mostCalls, text: callsText },
      studio: { value: studio.toolCalls, share: studio.toolCalls / mostCalls, text: callsText },
    },
    {
      id: "wrong",
      big: `${byHand.wrong} → ${studio.wrong}`,
      word: "wrong answers",
      // A share of all answers, so 1 wrong answer of 24 does not fill the bar.
      byHand: {
        value: byHand.wrong,
        share: byHand.wrong / byHand.answers,
        text: (v) => `${Math.round(v)} of ${byHand.answers}`,
      },
      studio: {
        value: studio.wrong,
        share: studio.wrong / studio.answers,
        text: (v) => `${Math.round(v)} of ${studio.answers}`,
      },
    },
  ];
  // A measure where both sides are 0 shows no difference; the full table keeps it.
  return measures.filter((measure) => measure.byHand.value > 0 || measure.studio.value > 0);
}

const SUMMARIES = TASKS.flatMap((task) => {
  const summary = benchSummary(data, task.id);
  return summary ? [{ ...task, ...summary, measures: measuresFor(summary) }] : [];
});

const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

// Milliseconds since the bars of one measure began to grow. Starts finished, so the server render
// and a reader with reduced motion see the result; rewinds on mount and plays once the measure
// scrolls into view. Each measure has its own clock: on a phone they are a screen apart. Reduced
// motion turned on at any point ends the animation at once.
function useGrowClock(target: RefObject<HTMLElement | null>, duration: number) {
  const [elapsed, setElapsed] = useState(Infinity);

  useLayoutEffect(() => {
    const node = target.current;
    const reduced = window.matchMedia(REDUCED_MOTION_QUERY);
    if (!duration || !node || reduced.matches || !("IntersectionObserver" in window)) return;
    setElapsed(0);
    let frame = 0;
    // `disconnect()` keeps entries already queued, so a queued callback could start the
    // bars again after reduced motion showed the final values.
    let done = false;
    const tick = (start: number) => (now: number) => {
      if (done) return;
      const ms = now - start;
      setElapsed(ms < duration ? ms : Infinity);
      if (ms < duration) frame = requestAnimationFrame(tick(start));
    };
    const observer = new IntersectionObserver(
      (entries) => {
        // The newest entry is the current state. `isIntersecting` is also true below the
        // threshold, when only an edge shows, so the ratio decides.
        if (done || entries[entries.length - 1].intersectionRatio < MEASURE_IN_VIEW) return;
        observer.disconnect();
        frame = requestAnimationFrame(tick(performance.now()));
      },
      { threshold: MEASURE_IN_VIEW },
    );
    const finish = () => {
      if (!reduced.matches) return;
      done = true;
      observer.disconnect();
      cancelAnimationFrame(frame);
      setElapsed(Infinity);
    };
    observer.observe(node);
    reduced.addEventListener("change", finish);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
      reduced.removeEventListener("change", finish);
    };
  }, [target, duration]);

  return elapsed;
}

interface BarLineProps {
  name: string;
  tone: "byHand" | "studio";
  bar: BarValue;
  /** Share of the track a full-width bar has reached. */
  grown: number;
}

function BarLine({ name, tone, bar, grown }: BarLineProps) {
  const shown = Math.min(grown, bar.share);
  const done = grown >= bar.share;
  const end = shown > 0 ? `max(${shown * 100}%, ${MIN_BAR_PX}px)` : "0px";
  return (
    <div {...stylex.props(styles.barLine)}>
      <div {...stylex.props(styles.reading)}>
        <span>{name}</span>
        <span {...stylex.props(styles.value)}>
          {bar.text(done ? bar.value : (bar.value * shown) / bar.share)}
        </span>
      </div>
      <span {...stylex.props(styles.track)}>
        <span
          {...stylex.props(
            styles.fill,
            barTone[tone],
            dynamic.transform(`translateX(calc(${end} - 100%))`),
          )}
        />
      </span>
    </div>
  );
}

interface MeasureRowProps {
  measure: Measure;
  duration: number;
  /** The reader picked this task, so the big number changes in front of them. */
  swapped: boolean;
}

function MeasureRow({ measure, duration, swapped }: MeasureRowProps) {
  const rowRef = useRef<HTMLLIElement>(null);
  const elapsed = useGrowClock(rowRef, duration);
  // Both bars travel at one speed, so their finish times reflect the values being compared.
  const grown = duration === 0 ? 1 : Math.min(Math.max(elapsed / duration, 0), 1);
  const { byHand, studio } = measure;
  return (
    <li ref={rowRef} {...stylex.props(styles.measure)}>
      <p {...stylex.props(styles.lead)}>
        <span {...stylex.props(styles.big, swapped && styles.bigSwap)}>{measure.big}</span>
        <span {...stylex.props(styles.word)}>{measure.word}</span>
      </p>
      <div
        role="img"
        aria-label={`By hand: ${byHand.text(byHand.value)}. Skill Studio MCP: ${studio.text(studio.value)}.`}
        {...stylex.props(styles.bars)}
      >
        <BarLine name="By hand" tone="byHand" bar={byHand} grown={grown} />
        <BarLine name="Skill Studio MCP" tone="studio" bar={studio} grown={grown} />
      </div>
    </li>
  );
}

function cellText(cell: BenchCell | undefined, metric: BenchMetric): string {
  const stat = cell?.[metric];
  if (!stat) return "–";
  const median = formatMetric(metric, stat.median);
  const estimate = metric === "cost_usd" && cell.cost_source === "estimate" ? " est." : "";
  return stat.min === stat.max
    ? `${median}${estimate}`
    : `${median}${estimate} (${formatMetric(metric, stat.min)}–${formatMetric(metric, stat.max)})`;
}

function ResultsTable({ task }: { task: BenchTask }) {
  const cells = cellsForTask(data, task).sort(
    (a, b) =>
      HARNESS_ORDER.indexOf(a.harness) - HARNESS_ORDER.indexOf(b.harness) ||
      a.label.localeCompare(b.label) ||
      a.method.localeCompare(b.method),
  );
  return (
    <div {...stylex.props(styles.tableWrap)}>
      <table {...stylex.props(styles.table)}>
        <caption {...stylex.props(styles.visuallyHidden)}>
          Median and range of each harness, model and method
        </caption>
        <thead>
          <tr>
            {["Agent", "Model", "Method", ...METRICS.map((m) => m.label), "Runs"].map((h) => (
              <th key={h} scope="col" {...stylex.props(styles.th)}>
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {cells.map((cell) => (
            <tr key={`${rowKey(cell)}:${cell.method}`}>
              <td {...stylex.props(styles.td)}>{harnessName(cell.harness)}</td>
              <td {...stylex.props(styles.td)}>{cell.label}</td>
              <td {...stylex.props(styles.td)}>{METHOD_LABELS[cell.method]}</td>
              {METRICS.map((metric) => (
                <td key={metric.id} {...stylex.props(styles.td, styles.num)}>
                  {cellText(cell, metric.id)}
                </td>
              ))}
              <td {...stylex.props(styles.td, styles.num)}>{cell.runs}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

interface TaskRailProps {
  value: BenchTask;
  onChange: (next: BenchTask, viaKeyboard: boolean) => void;
}

/** The questions the agents answered, as the same kind of rail as the jobs section. */
function TaskRail({ value, onChange }: TaskRailProps) {
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const selected = SUMMARIES.findIndex((item) => item.id === value);

  const onKeyDown = (event: KeyboardEvent) => {
    const step = RAIL_STEPS.get(event.key);
    if (!step) return;
    event.preventDefault();
    const next = (selected + step + SUMMARIES.length) % SUMMARIES.length;
    onChange(SUMMARIES[next].id, true);
    itemRefs.current[next]?.focus();
  };

  return (
    <div
      role="radiogroup"
      aria-label="Task"
      onKeyDown={onKeyDown}
      {...stylex.props(homeSectionStyles.rail)}
    >
      {SUMMARIES.map((item, index) => {
        const on = index === selected;
        return (
          <button
            key={item.id}
            ref={(el) => {
              itemRefs.current[index] = el;
            }}
            type="button"
            role="radio"
            aria-checked={on}
            aria-labelledby={`benchmark-task-${item.id}`}
            aria-describedby={`benchmark-question-${item.id}`}
            tabIndex={on ? 0 : -1}
            onClick={() => onChange(item.id, false)}
            {...stylex.props(
              homeSectionStyles.railItem,
              on && homeSectionStyles.railItemOn,
              on && styles.taskOn,
            )}
          >
            <span aria-hidden="true" {...stylex.props(homeSectionStyles.railMark)}>
              <span {...stylex.props(styles.radio, on && styles.radioOn)} />
            </span>
            <span {...stylex.props(homeSectionStyles.railCopy)}>
              <span id={`benchmark-task-${item.id}`} {...stylex.props(homeSectionStyles.railTitle)}>
                {item.label}
              </span>
              <span id={`benchmark-question-${item.id}`} {...stylex.props(styles.question)}>
                “{item.question}”
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
}

export function BenchmarkSection() {
  const [selection, setSelection] = useState({
    task: SUMMARIES[0]?.id ?? "usage",
    picks: 0,
    duration: REVEAL_MS,
  });
  const { task, picks, duration } = selection;
  const summary = SUMMARIES.find((s) => s.id === task) ?? SUMMARIES[0];
  const harnesses = new Set(data.cells.map((c) => c.harness)).size;
  // One model can have a different id in each agent, so count the names people read.
  const models = new Set(data.cells.map((c) => c.label)).size;
  const shownRuns = SUMMARIES.reduce((runs, item) => runs + (data.tasks[item.id]?.runs ?? 0), 0);
  const revision = rawData.build_id.split(":")[0];
  const runDate = new Date(data.generated).toLocaleDateString("en-GB", {
    day: "numeric",
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  });

  const pick = (next: BenchTask, viaKeyboard: boolean) => {
    setSelection(({ picks }) => ({
      task: next,
      picks: picks + 1,
      duration: viaKeyboard ? 0 : TASK_CHANGE_MS,
    }));
  };

  if (!summary) return null;

  return (
    <div {...stylex.props(homeSectionStyles.cardColumns, styles.layout)}>
      <div>
        <h2 {...stylex.props(homeSectionStyles.title)}>The trust me bro benchmark.</h2>
        <p {...stylex.props(homeSectionStyles.intro)}>
          {secondsText(summary.byHand.seconds)} by hand, {secondsText(summary.studio.seconds)} with
          MCP. {summary.byHand.wrong} wrong answers by hand and {summary.studio.wrong} with MCP, out
          of {summary.byHand.answers} each.
        </p>
        <div {...stylex.props(styles.taskPicker)}>
          <TaskRail value={task} onChange={pick} />
        </div>
      </div>

      <div {...stylex.props(styles.results)}>
        <div {...stylex.props(styles.panel)}>
          <ul
            key={`${task}:${picks}`}
            aria-labelledby={`benchmark-question-${task}`}
            {...stylex.props(styles.measures)}
          >
            {summary.measures.map((measure) => (
              <MeasureRow
                key={measure.id}
                measure={measure}
                duration={duration}
                swapped={picks > 0 && duration > 0}
              />
            ))}
          </ul>

          <p {...stylex.props(styles.note)}>
            On the {data.size}-skill fixture, {summary.pairs} agent and model pairs ran each method
            three times. Times and tool calls are medians.
            {summary.measures.some((measure) => measure.id === "wrong") &&
              " Wrong answers are totals."}
          </p>
          <details
            {...stylex.props(stylex.defaultMarker(), homeSectionStyles.disclosure, styles.details)}
          >
            <summary onClick={closeDisclosureWithMotion} {...stylex.props(styles.summary)}>
              Every run &amp; methodology
              <ChevronDown
                aria-hidden="true"
                size={14}
                {...stylex.props(homeSectionStyles.disclosureChevron, styles.summaryChevron)}
              />
            </summary>
            <div {...stylex.props(homeSectionStyles.disclosureClip)}>
              <p {...stylex.props(styles.methodText)}>
                Across these tasks, we ran {harnesses} agents and {models} models for a total of{" "}
                {shownRuns} scored runs, {data.tasks[task]?.runs} of them on this task, at{" "}
                <a
                  href={`${GITHUB_REPOSITORY_URL}/commit/${revision}`}
                  {...stylex.props(styles.methodLink)}
                >
                  commit {revision.slice(0, 8)}
                </a>
                . The last run started on {runDate}. Each run started with a fresh copy of the same
                synthetic home with {data.size} library skills and short session logs, inside a
                macOS sandbox. By hand, agents searched skill files and session logs. With Skill
                Studio, they queried the same data through its MCP server. We scored the answers
                against their known contents. The table gives each group’s median and full range.
                Codex and OpenCode costs use list prices.
              </p>
              {rawData.load_1m && (
                <p {...stylex.props(styles.methodText)}>
                  The Mac was under heavy load. Its one-minute load average ranged from{" "}
                  {rawData.load_1m.min.toFixed(1)} to {rawData.load_1m.max.toFixed(1)} at trial
                  boundaries. Machine load and model response times can affect these speed ratios.
                </p>
              )}
              <ResultsTable task={task} />
              <div {...stylex.props(styles.links)}>
                <a
                  href={`${GITHUB_REPOSITORY_URL}/tree/main/tools/agent-bench`}
                  {...stylex.props(homeSectionStyles.textLink)}
                >
                  Read the methodology and raw runs
                </a>
                <a
                  href={`${GITHUB_REPOSITORY_URL}/blob/main/docs/perf/launch-2026-12-02/README.md`}
                  {...stylex.props(homeSectionStyles.textLink)}
                >
                  See machine load and timing limits
                </a>
              </div>
            </div>
          </details>
        </div>

        <div {...stylex.props(styles.links)}>
          <a href={MCP_DOCS_URL} {...stylex.props(homeSectionStyles.textLink)}>
            Set up MCP <span aria-hidden="true">→</span>
          </a>
        </div>
      </div>
    </div>
  );
}

const PHONE_ROW = "@media (max-width: 530px)";
const REDUCED_MOTION = "@media (prefers-reduced-motion: reduce)";

const swapIn = stylex.keyframes({
  from: { filter: "blur(4px)", opacity: 0, transform: "translateY(8px)" },
  to: { filter: "blur(0)", opacity: 1, transform: "none" },
});

const dynamic = stylex.create({
  transform: (transform: string) => ({ transform }),
});

const barTone = stylex.create({
  byHand: { backgroundColor: chartTokens.byHand },
  studio: { backgroundColor: chartTokens.mcp },
});

const styles = stylex.create({
  layout: { alignItems: "start", rowGap: homeSpacing.contentGap },
  taskPicker: { marginTop: homeSpacing.contentGap },
  taskOn: { backgroundColor: siteTokens.surface, borderColor: siteTokens.border },
  radio: {
    borderColor: siteTokens.muted,
    borderRadius: 999,
    borderStyle: "solid",
    borderWidth: 2,
    height: 20,
    transition: "border-color 150ms ease, border-width 150ms ease",
    width: 20,
  },
  radioOn: { borderColor: siteTokens.text, borderWidth: 6 },
  question: {
    color: siteTokens.muted,
    fontSize: siteType.note,
    lineHeight: 1.45,
    textWrap: "pretty",
  },
  results: { minWidth: 0 },
  panel: {
    backgroundColor: siteTokens.surface,
    borderColor: siteTokens.border,
    borderRadius: 16,
    borderStyle: "solid",
    borderWidth: 1,
    paddingInline: homeSpacing.panelInset,
  },
  measures: { listStyle: "none", margin: 0, padding: 0 },
  measure: {
    alignItems: "center",
    borderBottomColor: siteTokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "grid",
    gap: homeSpacing.panelInset,
    gridTemplateColumns: "minmax(9.5rem, .68fr) minmax(0, 1.32fr)",
    paddingBlock: homeSpacing.panelInset,
    [PHONE_ROW]: { gap: 16, gridTemplateColumns: "minmax(0, 1fr)" },
  },
  lead: {
    display: "grid",
    gap: 4,
    margin: 0,
    [PHONE_ROW]: { alignItems: "baseline", display: "flex", flexWrap: "wrap", gap: "4px 10px" },
  },
  big: {
    color: siteTokens.text,
    fontSize: "clamp(2.5rem, 3.6vw, 3.375rem)",
    fontVariantNumeric: "tabular-nums",
    fontWeight: 700,
    letterSpacing: "-.05em",
    lineHeight: 1,
    whiteSpace: "nowrap",
  },
  bigSwap: {
    animationDuration: `${TASK_CHANGE_MS}ms`,
    animationFillMode: "backwards",
    animationName: { default: swapIn, [REDUCED_MOTION]: "none" },
    animationTimingFunction: "cubic-bezier(0.32, 0.72, 0, 1)",
  },
  word: {
    color: siteTokens.muted,
    fontSize: siteType.body,
    fontWeight: 550,
    lineHeight: 1.35,
  },
  bars: { display: "grid", gap: 12, minWidth: 0 },
  barLine: { display: "grid", gap: 6 },
  reading: {
    alignItems: "baseline",
    color: siteTokens.muted,
    display: "flex",
    fontSize: siteType.label,
    gap: 8,
    justifyContent: "space-between",
    lineHeight: 1.25,
  },
  value: {
    color: siteTokens.text,
    fontVariantNumeric: "tabular-nums",
    fontWeight: 630,
    whiteSpace: "nowrap",
  },
  track: {
    backgroundColor: chartTokens.grid,
    borderRadius: 3,
    height: 9,
    overflow: "hidden",
    position: "relative",
  },
  fill: { borderRadius: "inherit", inset: 0, position: "absolute" },
  note: {
    color: siteTokens.muted,
    fontSize: siteType.note,
    lineHeight: 1.6,
    margin: 0,
    maxWidth: "64ch",
    paddingTop: homeSpacing.panelStackGap,
    textWrap: "pretty",
  },
  details: { paddingBottom: 8 },
  summary: {
    alignItems: "center",
    color: siteTokens.text,
    cursor: "pointer",
    display: "flex",
    fontSize: siteType.label,
    fontWeight: 600,
    gap: 6,
    listStyle: "none",
    minHeight: 44,
    width: "fit-content",
    ":focus-visible": { outline: `2px solid ${siteTokens.text}`, outlineOffset: 2 },
  },
  summaryChevron: { color: siteTokens.muted },
  tableWrap: { marginBottom: 12, overflowX: "auto" },
  table: { borderCollapse: "collapse", fontSize: siteType.note, minWidth: 760, width: "100%" },
  th: {
    borderBottomColor: siteTokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    color: siteTokens.muted,
    fontWeight: 560,
    padding: "8px 10px 8px 0",
    textAlign: "left",
    whiteSpace: "nowrap",
  },
  td: {
    borderBottomColor: siteTokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    color: siteTokens.text,
    padding: "8px 10px 8px 0",
    whiteSpace: "nowrap",
  },
  num: { fontVariantNumeric: "tabular-nums" },
  methodText: {
    color: siteTokens.muted,
    fontSize: siteType.note,
    lineHeight: 1.6,
    margin: "0 0 12px",
    maxWidth: "64ch",
    textWrap: "pretty",
  },
  methodLink: { color: siteTokens.text, textUnderlineOffset: 3 },
  links: { display: "flex", flexWrap: "wrap", gap: "0 20px", marginTop: 8 },
  visuallyHidden: {
    clip: "rect(0 0 0 0)",
    clipPath: "inset(50%)",
    height: 1,
    overflow: "hidden",
    position: "absolute",
    whiteSpace: "nowrap",
    width: 1,
  },
});
