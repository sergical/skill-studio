import { expect, test } from "@playwright/test";
import { openApp, openSkillPage } from "./app-harness";

test.beforeEach(async ({ page }) => {
  await openApp(page);
});

test("a long description opens and closes with Show more, and a short one shows whole", async ({
  page,
}) => {
  await openSkillPage(page, "incident-postmortem");
  const more = page.getByRole("button", { name: "Show more" });
  await expect(more).toHaveAttribute("aria-expanded", "false");

  await more.click();
  const less = page.getByRole("button", { name: "Show less" });
  await expect(less).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByText(/blameless incident postmortem/i)).toBeVisible();

  await less.click();
  await expect(more).toBeVisible();

  await openSkillPage(page, "commit");
  await expect(page.getByText(/^Create clear, conventional Git commits/)).toBeVisible();
  await expect(page.getByRole("button", { name: /^Show (more|less)$/ })).toHaveCount(0);
});

test("the Agents section lists only the agents that have a copy of a skill, and opens one to where it found it", async ({
  page,
}) => {
  // Its one copy is in ~/.agents/skills, which Codex and Grok Build Desktop read and Claude Code does not.
  await openSkillPage(page, "incident-postmortem");
  const agents = page.getByRole("list", { name: "Agents" });
  // Agents that used the skill without listing this copy follow, marked as such.
  const listing = agents.getByRole("listitem").filter({ hasNotText: "Not in its list" });
  await expect(listing).toHaveCount(2);
  await expect(listing.first()).toContainText("Codex");
  await expect(listing.last()).toContainText("Grok Build Desktop");
  const cursor = agents.getByRole("button", { name: /^Grok Build Desktop/ });
  await cursor.click();
  await expect(cursor).toHaveAttribute("aria-expanded", "true");
  await expect(agents).toContainText(".agents/skills/incident-postmortem");
});
