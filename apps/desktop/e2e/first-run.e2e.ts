// ============================================================================
// first-run - the first-run screen with slow disk answers. Specs that need a
// slow harness set the delay after the app starts (setLatency), so this spec
// keeps the start itself covered with every answer held.
// ============================================================================

import { expect, test } from "@playwright/test";

test("Continue on the first-run screen reaches Home while every harness answer takes 400 ms", async ({
  page,
}) => {
  test.slow();
  await page.goto("/?latency=400");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "Home" })).toBeVisible();
});

test("the first-run screen says how to fix what this Mac lacks, and Continue still reaches Home", async ({
  page,
}) => {
  await page.setViewportSize({ width: 900, height: 600 });
  await page.goto("/?missing=gh,node");
  const needs = page.getByRole("list", { name: "What Skill Studio needs" });
  const gh = needs.getByRole("listitem").filter({ hasText: "GitHub CLI" });
  await expect(gh).toHaveAccessibleDescription(/brew install gh, then run gh auth login/);
  const node = needs.getByRole("listitem").filter({ hasText: "Node.js" });
  await expect(node).toHaveAccessibleDescription(/Install it from nodejs\.org/);
  // Continue accepts the switch, so nobody may have to scroll to find it.
  await expect(page.getByRole("switch", { name: /usage counts/ })).toBeInViewport({ ratio: 1 });

  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "Home" })).toBeVisible();
});
