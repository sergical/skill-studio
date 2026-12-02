import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";
test("A detached pack is absent before pack updates include forks", async ({ page }) => {
  await openApp(page);
  await page.evaluate(() =>
    window.__harness!.updateSkill("test-flake-hunt", (skill) => ({
      ...skill,
      source_kind: "fork",
      fork: {
        origin_source: skill.source,
        origin_tool: "skills-sh",
        repo: skill.source,
        base_commit: "fixture",
        forked_at: "2026-11-14T12:00:00Z",
      },
    })),
  );
  await page
    .getByRole("navigation")
    .getByRole("button", { name: /^Skills/ })
    .click();
  await page.getByRole("navigation").getByRole("button", { name: "Packs" }).click();
  const row = page.getByRole("main").getByRole("listitem",{name:"vitest-dev/vitest",exact:true});
  await expect(page.getByRole("main").getByRole("listitem", { name: "getsentry/skills", exact: true })).toBeVisible();
  await expect(row).toHaveCount(0);
  await page.screenshot({ path: process.env.PACK_PROOF_DIR + "/pack-fork-before.png" });
});
