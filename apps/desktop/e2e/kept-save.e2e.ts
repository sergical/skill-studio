// ============================================================================
// kept-save - a crash kept an editor save in a file beside the skill folder.
// The next start names that file and the file the save belongs in, once.
// ============================================================================

import { expect, test } from "@playwright/test";

test("a save kept aside by a crash is named once when the app starts", async ({ page }) => {
  await page.goto("/?kept-save");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "Home" })).toBeVisible();
  const kept = page.getByText("~/.agents/skills/.skill-studio-recovery-find-bugs-01JFX3", {
    exact: false,
  });
  await expect(kept).toHaveCount(1);
  await expect(kept).toBeVisible();
  await expect(kept).toContainText("~/.agents/skills/find-bugs/SKILL.md");
});
