import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";

test("Time copying an installed pack's install command", async ({page}) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button",{name:"Packs"}).click();
  await page.evaluate(() => Object.defineProperty(navigator,"clipboard",{value:{
    writeText: async (text:string) => {document.documentElement.dataset.copied = text;}
  }}));
  const row=page.getByRole("listitem",{name:"vitest-dev/vitest",exact:true});
  await row.hover();
  const button=row.getByRole("button",{name:"Copy install command"});
  await expect(button).toBeVisible();
  const start=Date.now();
  await button.click();
  await expect(page.locator("html")).toHaveAttribute("data-copied","npx skills add vitest-dev/vitest --skill test-flake-hunt");
  console.log("Install line copied in",Date.now()-start,"ms");
  await page.screenshot({path:process.env.PACK_PROOF_DIR+"/share-615.png"});
});
