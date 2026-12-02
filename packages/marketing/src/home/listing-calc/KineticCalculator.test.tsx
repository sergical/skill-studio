// @vitest-environment happy-dom

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it } from "vitest";

import examples from "../../data/homepage-examples.json";
import { estimateClaude, estimateCodex } from "./budget";
import { KineticCalculator } from "./KineticCalculator";

afterEach(cleanup);

it("counts the Codex skills still listed by name when a low token cap leaves the rest out", async () => {
  const user = userEvent.setup();
  render(<KineticCalculator />);

  await user.click(screen.getByRole("radio", { name: /Codex/ }));
  await user.click(screen.getByRole("switch", { name: /Custom token cap/ }));
  screen.getByRole("slider", { name: "Max context tokens" }).focus();
  await user.keyboard("{Home}");

  const sentence = screen.getByText(/skills are left out of the list/).textContent ?? "";
  const [, leftOut, total] = sentence.match(/([\d,]+) of ([\d,]+) skills/) ?? [];
  const headline = screen.getByText("stay in the list", { exact: false }).parentElement;
  const readable = screen
    .getAllByText(/^\d[\d,]*$/)
    .find((el) => headline?.contains(el) && !el.closest('[aria-hidden="true"]'));
  const shown = Number(readable?.textContent?.replaceAll(",", ""));

  expect(Number(leftOut)).toBeGreaterThan(0);
  expect(shown).toBeGreaterThan(0);
  expect(shown + Number(leftOut.replaceAll(",", ""))).toBe(Number(total.replaceAll(",", "")));
});

it("matches the release listing for the calculator’s example skills", () => {
  const { context_tokens: window, skills, samples, codex } = examples.budget;
  for (const [percent, sample] of Object.entries(samples)) {
    expect(estimateClaude(window, skills, Number(percent) / 100).described).toBe(
      sample.states.described,
    );
  }
  expect(estimateCodex(window, skills)).toMatchObject({
    budget: codex.budget,
    needed: codex.full_size,
  });
  for (const [cap, sample] of Object.entries(codex.caps)) {
    const result = estimateCodex(window, skills, Number(cap));
    const states: Record<string, number> = sample.states;
    expect(result.shortened).toBe(states.truncated ?? 0);
    expect(result.leftOut).toBe(states.omitted ?? 0);
    const chars = Object.entries(sample.shown_chars).reduce(
      (sum, [n, count]) => sum + Number(n) * count,
      0,
    );
    expect(result.kept).toBe(Math.round(chars / skills));
  }
});
