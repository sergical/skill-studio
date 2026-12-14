// @vitest-environment happy-dom
import { cleanup, render, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";

import rawData from "../data/agent-benchmark.json";
import { BenchmarkSection } from "./BenchmarkSection";

afterEach(cleanup);

it("shows totals across all runs and links to the report", () => {
  const { getByRole } = render(<BenchmarkSection />);
  const tokens = within(getByRole("listitem", { name: "Tokens" }));
  const costs = within(getByRole("listitem", { name: "Model cost" }));
  for (const method of ["raw", "mcp"]) {
    const cells = rawData.cells.filter((cell) => cell.method === method);
    const volume = cells.reduce((sum, cell) => sum + cell.totals.tokens, 0);
    const cost = cells.reduce((sum, cell) => sum + cell.totals.cost, 0);
    expect(tokens.getByText(`${(volume / 1e6).toFixed(2)}M`)).toBeTruthy();
    expect(costs.getByText(`$${cost.toFixed(2)}`)).toBeTruthy();
  }
  expect(getByRole("link", { name: /runs/i }).getAttribute("href")).toBe("/bench/");
});
