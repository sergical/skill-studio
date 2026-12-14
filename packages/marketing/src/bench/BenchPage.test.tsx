// @vitest-environment happy-dom
import { cleanup, render, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it } from "vitest";

import rawData from "../data/agent-benchmark.json";
import { BenchPage } from "./BenchPage";

afterEach(() => {
  cleanup();
  history.replaceState(null, "", "/bench/");
});

it("shows the update result and isolates cache reads in the selected runs", async () => {
  const user = userEvent.setup();
  const { getByRole } = render(<BenchPage />);
  const tasks = within(getByRole("table", { name: /change with skill studio/i }));
  const updates = tasks.getByRole("row", { name: /outdated/i });
  const updateTokens = (method: string, cache: boolean) =>
    rawData.cells
      .filter((cell) => cell.task === "update" && cell.method === method)
      .reduce((sum, { totals }) => sum + totals.tokens - (cache ? 0 : totals.cache_reads), 0);
  const delta = (updateTokens("mcp", true) / updateTokens("raw", true) - 1)
    .toLocaleString("en-US", { style: "percent", signDisplay: "exceptZero" })
    .replace("-", "−");
  expect(within(updates).getAllByRole("cell")[0].textContent).toBe(delta);
  await user.click(getByRole("radio", { name: "Updates" }));
  const tokens = getByRole("button", { name: /^Tokens/ });
  expect(tokens.textContent).toContain(delta);
  await user.click(getByRole("switch", { name: /cache reads/i }));
  for (const method of ["raw", "mcp"]) {
    const value = updateTokens(method, false);
    expect(tokens.textContent).toContain(`${(value / 1000).toFixed(1)}k`);
  }
});

it("counts each answer across tasks with different numbers of questions", async () => {
  const user = userEvent.setup();
  const { getByRole } = render(<BenchPage />);
  const score = getByRole("button", { name: /Correct answers/i });
  await user.click(score);
  for (const method of ["raw", "mcp"]) {
    const cells = rawData.cells.filter((cell) => cell.method === method);
    const answers = cells.reduce((sum, cell) => sum + cell.scored * cell.questions, 0);
    const right = cells.reduce(
      (sum, cell) =>
        sum +
        Object.values(cell.per_question).reduce(
          (count, share) => count + Math.round((share ?? 0) * cell.scored),
          0,
        ),
      0,
    );
    expect(score.textContent).toContain(`${right}/${answers}`);
  }
});

it("reopens a shared comparison with its task, metric and cache setting", async () => {
  const user = userEvent.setup();
  const page = render(<BenchPage />);
  await user.click(page.getByRole("radio", { name: "Updates" }));
  await user.click(page.getByRole("switch", { name: /cache reads/i }));
  await user.click(page.getByRole("button", { name: /Model cost/ }));
  page.unmount();
  const reopened = render(<BenchPage />);
  expect(reopened.getByRole("radio", { name: "Updates", checked: true })).toBeTruthy();
  expect(reopened.getByRole("button", { name: /Model cost/, pressed: true })).toBeTruthy();
  expect(reopened.getByRole("switch", { checked: false })).toBeTruthy();
});
