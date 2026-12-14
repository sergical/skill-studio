import type { AgentId } from "../AgentIcon";
import rawData from "../data/agent-benchmark.json";
import { addTotals, benchSummary, type BenchCell, type BenchTask } from "./benchmark-summary";

export const BENCH_TITLE = "Trust me, bro bench";

type RecordedCell = (typeof rawData.cells)[number] & BenchCell & { harness: AgentId };
// SAFETY: bench.py publishes only the supported task, method and agent IDs.
const data = rawData as Omit<typeof rawData, "cells"> & { cells: RecordedCell[] };
export { data };
export const agentCount = new Set(data.cells.map((cell) => cell.harness)).size;

function measuredTask(id: BenchTask, label: string) {
  return { id, label, ...benchSummary(data.cells, id)! };
}

export const updates = measuredTask("update", "Find outdated copies");
export const SUMMARIES = [
  measuredTask("usage", "Check recent usage"),
  measuredTask("share", "Share a setup"),
  updates,
];

export const fileSearch = addTotals(SUMMARIES.map(({ byHand }) => byHand));
export const skillStudio = addTotals(SUMMARIES.map(({ studio }) => studio));

export const comparisons = [
  { key: "tokens", label: "Tokens", less: "fewer", more: "more" },
  { key: "cost", label: "Model cost", less: "lower", more: "higher" },
  { key: "seconds", label: "Time", less: "less", more: "more" },
] as const;
type Measure = (typeof comparisons)[number]["key"];

export function formatTotal(metric: Measure, value: number) {
  switch (metric) {
    case "tokens":
      if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(2)}M`;
      if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
      return String(value);
    case "cost":
      return `$${value.toFixed(2)}`;
    case "seconds": {
      // Runs are recorded in tenths. Summing them can put a half-second just below the boundary.
      const rounded = Math.round(Math.round(value * 10) / 10);
      return `${Math.floor(rounded / 60)}m ${rounded % 60}s`;
    }
  }
}

export function change(before: number, after: number) {
  return Math.round(100 * (after / before - 1));
}
