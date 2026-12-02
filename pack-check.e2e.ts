import { test, expect } from "@playwright/test";
import { openApp } from "./app-harness";
test("pack check timing and screenshot", async ({ page }) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button", { name: "Packs" }).click();
  const check = page.getByRole("button", { name: "Check upstream" });
  const results = page.getByRole("main").getByRole("status");
  const elapsed = [];
  for (let i = 0; i < 6; i++) {
    await expect(check).toBeEnabled();
    const started = performance.now();
    await check.click();
    await expect(results).toContainText("checked");
    await page.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
    if (i > 0) elapsed.push(Math.round(performance.now() - started));
  }
  console.log("CHECK_MS", elapsed);
  const details = page.getByText("1 subagent outside the skills.sh install");
  if (await details.count()) await details.click();
  await page.screenshot({ path: process.env.PACK_PROOF_PATH });
});
