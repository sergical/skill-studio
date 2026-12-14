import { change, comparisons, formatTotal, SUMMARIES } from "../home/benchmark-data";
import { addTotals, type BenchTask } from "../home/benchmark-summary";

export const tasks = [
  { value: "all", label: "All" },
  { value: "usage", label: "Usage" },
  { value: "share", label: "Sharing" },
  { value: "update", label: "Updates" },
] as const;
export type Task = "all" | BenchTask;
export const metrics = [
  ...comparisons,
  { key: "calls", label: "Tool calls" },
  { key: "correct", label: "Correct answers" },
] as const;
export type Metric = (typeof metrics)[number]["key"];
export const methods = ["raw", "mcp"] as const;
export const methodLabel = { raw: "File search", mcp: "Skill Studio" };

const runs = SUMMARIES.flatMap(({ matched, id }) =>
  matched.flatMap(({ raw, mcp }) =>
    raw.trials.map((trial) => ({
      task: id,
      agent: raw.harness,
      model: raw.model,
      label: raw.label,
      questions: raw.questions,
      rep: trial.rep,
      raw: trial,
      mcp: mcp.trials.find((other) => other.rep === trial.rep)!,
    })),
  ),
);
type Pair = (typeof runs)[number];

function summarize(pairs: Pair[], includeCache: boolean) {
  function values(method: (typeof methods)[number]) {
    const trials = pairs.map((pair) => pair[method]);
    const totals = addTotals(trials);
    return {
      ...totals,
      tokens: totals.tokens - (includeCache ? 0 : totals.cache_reads),
      correct: trials.reduce((sum, t) => sum + t.correct, 0),
    };
  }
  return {
    pairs,
    raw: values("raw"),
    mcp: values("mcp"),
    questions: pairs.reduce((sum, p) => sum + p.questions, 0),
  };
}

export function results(task: Task, includeCache: boolean) {
  const pairs = runs.filter((pair) => task === "all" || pair.task === task);
  const groups = new Map<string, Pair[]>();
  for (const pair of pairs) {
    const key = `${pair.agent}/${pair.model}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key)!.push(pair);
  }
  const agents = Array.from(groups, ([key, group]) => ({
    key,
    agent: group[0].agent,
    label: group[0].label,
    ...summarize(group, includeCache),
  }));
  return { agents, ...summarize(pairs, includeCache) };
}
export type AgentResult = ReturnType<typeof results>["agents"][number];

export function reading(trial: Pair["raw"], metric: Metric, includeCache: boolean) {
  return metric === "tokens" && !includeCache ? trial.tokens - trial.cache_reads : trial[metric];
}
export function formatted(metric: Metric, value: number, questions: number, exact = false) {
  if (metric === "correct") return `${value}/${questions}`;
  if (metric === "calls") return String(value);
  if (!exact) return formatTotal(metric, value);
  if (metric === "cost") return `$${value.toFixed(4)}`;
  if (metric === "seconds") return `${value.toFixed(1)} s`;
  return value.toLocaleString("en-US");
}

export function difference(metric: Metric, before: number, after: number) {
  const score = metric === "correct";
  // Show sub-percent changes too, e.g. update checks without cache reads.
  const delta = score
    ? after - before
    : change(before, after) || Math.round(1000 * (after / before - 1)) / 10;
  const direction = score ? -delta : delta;
  const sign = delta > 0 ? "+" : delta < 0 ? "−" : "";
  const text = `${sign}${Math.abs(delta)}${score ? "" : "%"}`;
  return { text, tone: direction < 0 ? "better" : direction > 0 ? "worse" : "same" };
}

// Export all measurements, irrespective of the current chart selection.
export function downloadRuns() {
  const csv = [
    "agent,model,task,repeat,method,tokens,cache_reads,cost_usd,seconds,tool_calls,correct,questions",
    ...runs.flatMap((pair) =>
      methods.map((method) => {
        const t = pair[method];
        return [
          pair.agent,
          pair.model,
          pair.task,
          t.rep,
          methodLabel[method],
          t.tokens,
          t.cache_reads,
          t.cost,
          t.seconds,
          t.calls,
          t.correct,
          pair.questions,
        ].join(",");
      }),
    ),
  ].join("\r\n");
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([csv], { type: "text/csv;charset=utf-8" }));
  link.download = "skill-studio-bench.csv";
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}
