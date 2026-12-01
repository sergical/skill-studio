import { expect, test } from "@playwright/test";
import { openApp, openSkillsPage, skillRow, toasts } from "./app-harness";

// A manual copy whose description holds an unquoted ": ", the problem Fix repairs.
const SKILL = "release-notes-draft";

test("Fix on a Skills row repairs the frontmatter, and the row no longer shows the problem or Fix", async ({
  page,
}) => {
  await openApp(page);
  await openSkillsPage(page, "Skills", SKILL);
  const row = skillRow(page, SKILL);
  await expect(row.getByText("Spec warning")).toHaveCount(1);

  await row.getByRole("button", { name: "Fix" }).click();

  await expect(toasts(page).getByText(`Fixed ${SKILL}`)).toBeVisible();
  // A rescan reads the skill again, so the row shows its state, not the act it just ran.
  await page.getByRole("navigation").getByRole("button", { name: "Sync installed skills" }).click();
  await openSkillsPage(page, "Skills", SKILL);
  await expect(row).toHaveCount(1);
  await expect(row.getByText("Spec warning")).toHaveCount(0);
  await expect(row.getByRole("button", { name: "Fix" })).toHaveCount(0);
});
