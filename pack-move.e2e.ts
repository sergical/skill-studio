import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { openApp } from "./app-harness";

test.beforeEach(async ({ page }) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button", { name: "Packs" }).click();
  await expect(page.getByRole("heading", { name: "Packs", level: 1 })).toBeVisible();
});

const packRow = (page: Page, source: string) =>
  page.getByRole("main").getByRole("listitem", { name: source, exact: true });

test("Measure moving a pack to a fork", async ({ page }) => {
  const source = packRow(page, "vitest-dev/vitest");
  const start=Date.now();
  await source.getByRole("button", { name: "Move to fork" }).click();
  const dialog = page.getByRole("alertdialog");
  await dialog.getByRole("textbox", { name: "Fork repository" }).fill("team/vitest");
  await dialog.getByRole("button", { name: "Preview move" }).click();
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText("test-flake-hunt");
  const preview = Date.now();
  await page.screenshot({path: process.env.PACK_PROOF_DIR + "/preview-685.png"});
  const confirm=Date.now();
  await dialog.getByRole("button", { name: "Move 1 skill" }).click();
  await expect(dialog.getByRole("status")).toHaveText("1 switched");
  const done=Date.now();
  await dialog.getByRole("button", { name: "Close" }).click();
  const fork = packRow(page, "team/vitest");
  await expect(fork).toContainText("Moved from vitest-dev/vitest");
  await expect(source).toHaveCount(0);
  const compare=Date.now();
  await page.getByRole("button", { name: "Check upstream" }).click();
  await fork.getByText("Differences from vitest-dev/vitest").click();
  await expect(fork.getByText("Changed in the fork or original: test-flake-hunt")).toBeVisible();
  await expect(fork.getByText("Only in the original: upstream-only")).toBeVisible();
  console.log(JSON.stringify({preview_ms:preview-start, move_ms:done-confirm, compare_ms:Date.now()-compare}));
  await page.screenshot({path: process.env.PACK_PROOF_DIR + "/original-685.png"});
});

