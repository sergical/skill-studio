// ============================================================================
// Skill Studio - Agent benchmark summary
// Reads the results file that tools/agent-bench writes and compares each
// harness and model with itself, so a fast harness cannot flatter a method.
// ============================================================================

export type BenchTask = "usage" | "update" | "share";
type BenchMethod = "raw" | "cli" | "mcp";
interface Totals {
  tokens: number;
  cache_reads: number;
  cost: number;
  seconds: number;
  calls: number;
}

export function addTotals(rows: Totals[]): Totals {
  const all = { tokens: 0, cache_reads: 0, cost: 0, seconds: 0, calls: 0 };
  for (const row of rows) {
    all.tokens += row.tokens;
    all.cache_reads += row.cache_reads;
    all.cost += row.cost;
    all.seconds += row.seconds;
    all.calls += row.calls;
  }
  return all;
}

export interface BenchCell {
  task: BenchTask;
  harness: string;
  model: string;
  method: BenchMethod;
  /** Runs with no error that left the fixture as it was. Only these are scored. */
  scored: number;
  totals: Totals;
}

const MIN_SCORED_RUNS = 3;

// Each harness and model by hand against itself with the Skill Studio MCP server. A pair counts
// only when both sides have three scored runs, so both sides cover the same agents and models.
export function benchSummary<T extends BenchCell>(cells: T[], task: BenchTask) {
  const rows = new Map<string, Partial<Record<BenchMethod, T>>>();
  for (const cell of cells) {
    if (cell.task !== task || cell.scored < MIN_SCORED_RUNS) continue;
    const key = `${cell.harness}/${cell.model}`;
    const row = rows.get(key) ?? {};
    row[cell.method] = cell;
    rows.set(key, row);
  }
  const matched = [];
  for (const { raw, mcp } of rows.values()) {
    if (raw && mcp) matched.push({ raw, mcp });
  }
  if (!matched.length) return null;
  return {
    matched,
    byHand: addTotals(matched.map((pair) => pair.raw.totals)),
    studio: addTotals(matched.map((pair) => pair.mcp.totals)),
  };
}
