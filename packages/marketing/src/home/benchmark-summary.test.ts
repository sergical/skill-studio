import { describe, expect, it } from "vitest";

import { benchSummary, type BenchCell } from "./benchmark-summary";

function cell(model: string, method: BenchCell["method"], seconds: number, toolCalls: number) {
  return {
    task: "usage",
    harness: "codex",
    model,
    method,
    scored: 3,
    totals: { seconds: seconds * 3, calls: toolCalls * 3, tokens: 300, cache_reads: 0, cost: 0.3 },
  } satisfies BenchCell;
}

describe("agent benchmark summary", () => {
  it("leaves out a pair when one side has fewer than three scored runs", () => {
    const summary = benchSummary(
      [
        { ...cell("a", "raw", 900, 99), scored: 2 },
        cell("a", "mcp", 10, 2),
        cell("b", "raw", 60, 10),
        cell("b", "mcp", 20, 3),
      ],
      "usage",
    );
    expect(summary).toMatchObject({
      byHand: { seconds: 180, tokens: 300 },
      studio: { seconds: 60 },
    });
  });

  it("compares by hand with the MCP server, not the CLI", () => {
    const summary = benchSummary(
      [cell("a", "raw", 60, 10), cell("a", "cli", 5, 1), cell("a", "mcp", 20, 3)],
      "usage",
    );
    expect(summary?.studio).toMatchObject({ seconds: 60, calls: 9 });
  });

  it("has no summary when no pair has both sides", () => {
    expect(benchSummary([cell("a", "raw", 60, 10), cell("a", "cli", 5, 1)], "usage")).toBeNull();
  });
});

it("publishes the command examples and paid results from the same release", async () => {
  const { default: examples } = await import("../data/homepage-examples.json");
  const { default: benchmark } = await import("../data/agent-benchmark.json");
  expect(examples.binary_sha256).toBe(benchmark.binary_sha256);
});
