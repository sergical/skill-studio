import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { HARNESS_HOME } from "../src/dev/harness/skill-fixture";
import { openApp, openSkillsPage, skillRow, toasts } from "./app-harness";

// A manual copy whose description holds an unquoted ": ", the problem Fix repairs.
const SKILL = "release-notes-draft";
const DESCRIPTION = "Draft release notes: features, fixes and breaking changes.";
const SKILL_MD = `${HARNESS_HOME}/.claude/skills/${SKILL}/SKILL.md`;

/** The SKILL.md on the harness's disk, as the app reads it. */
function savedSkillMd(page: Page): Promise<string | undefined> {
  return page.evaluate((path) => window.__harness?.readSkillMd(path), SKILL_MD);
}

test("Fix on a Skills row repairs the frontmatter on disk, and the row no longer shows the problem or Fix", async ({
  page,
}) => {
  await openApp(page);
  await openSkillsPage(page, "Skills", SKILL);
  const row = skillRow(page, SKILL);
  await expect(row.getByText("Spec warning")).toHaveCount(1);

  await row.getByRole("button", { name: "Fix" }).click();

  await expect(toasts(page).getByText(`Fixed ${SKILL}`)).toBeVisible();
  // The saved header no longer has a plain value with ": " in it, and keeps the description.
  const saved = await savedSkillMd(page);
  expect(saved).not.toContain(`description: ${DESCRIPTION}`);
  expect(saved).toContain(DESCRIPTION);
  // A rescan reads the skill again, so the row shows its state, not the act it just ran.
  await page.getByRole("navigation").getByRole("button", { name: "Sync installed skills" }).click();
  await openSkillsPage(page, "Skills", SKILL);
  await expect(row).toHaveCount(1);
  await expect(row.getByText("Spec warning")).toHaveCount(0);
  await expect(row.getByRole("button", { name: "Fix" })).toHaveCount(0);
});
