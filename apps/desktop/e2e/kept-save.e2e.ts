// ============================================================================
// kept-save - a crash kept an editor save in a file beside the skill folder.
// The next start says so once, opens both files, and lists their paths.
// ============================================================================

import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";

test("a save kept aside by a crash is announced once, and its notice stays after the files open", async ({
  page,
}) => {
  await openApp(page, "/?kept-save");
  const openBoth = page.getByRole("button", { name: "Open both" });
  await expect(openBoth).toHaveCount(1);
  await openBoth.click();
  await page.getByRole("button", { name: "Details" }).click();
  const kept = page.getByText("~/.agents/skills/.skill-studio-recovery-find-bugs-01JFX3", {
    exact: false,
  });
  await expect(kept).toHaveCount(1);
  await expect(kept).toBeVisible();
  await expect(kept).toContainText("~/.agents/skills/find-bugs/SKILL.md");
  await page.getByRole("button", { name: "Close toast" }).click();
  await expect(kept).toHaveCount(0);
});
