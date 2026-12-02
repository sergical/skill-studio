import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";
test("Pack update lists conflicts for a forked member", async ({ page }) => {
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
  await expect(row).toBeVisible();
  const start=Date.now();
  await row.getByRole("button", { name: "Update", exact: true }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("list",{name:"Steps"})).toContainText("Pull upstream");
  const preview=Date.now()-start;
  await page.screenshot({path:process.env.PACK_PROOF_DIR+"/pack-fork-preview.png"});
  const confirm=Date.now();
  await dialog.getByRole("button", { name: "Update 1 skill", exact: true }).click();
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText("Resolve SKILL.md");
  console.log("Pack fork (preview, confirm ms)",preview,Date.now()-confirm);
  await page.screenshot({path:process.env.PACK_PROOF_DIR+"/pack-fork-conflict.png"});
});
