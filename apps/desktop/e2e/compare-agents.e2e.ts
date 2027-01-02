import { expect, test } from "@playwright/test";
import { openApp, openSkillsPage } from "./app-harness";

// Flow: a person looks for skills Claude Code uses and Codex does not, then opens one for advice.
test("finds a skill one agent uses and another ignores, and says what to do", async ({ page }) => {
  await openApp(page);
  await openSkillsPage(page);
  const shown = async () => parseInt(await page.getByText(/^\d+ skills?$/).innerText(), 10);
  const all = await shown();
  for (const [group, agent] of [
    ["Used by", "Claude Code"],
    ["Not used by", "Codex"],
  ] as const) {
    await page.getByRole("button", { name: /^Filter, / }).click();
    await page.getByRole("menuitem", { name: group, exact: true }).click();
    await page
      .getByRole("group", { name: group, exact: true })
      .getByRole("menuitemradio", { name: agent })
      .click();
    await expect(page.getByRole("button", { name: `${group} ${agent}` })).toBeVisible();
  }
  expect(await shown()).toBeLessThan(all);
  await page
    .getByRole("grid", { name: "Skills" })
    .locator('[role="row"][aria-selected]')
    .getByRole("gridcell", { name: /uses?$/ })
    .first()
    .click();

  const agents = page.getByRole("list", { name: "Agents" });
  const uses = (agent: string) => agents.getByRole("listitem").filter({ hasText: agent });
  await expect(uses("Claude Code")).toContainText(/[1-9]\d* uses?/);
  await expect(uses("Codex").filter({ hasText: /[1-9]\d* uses?/ })).toHaveCount(0);
  await expect(page.getByRole("group", { name: "Advice" })).toContainText("Codex");
});
