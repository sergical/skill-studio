import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";

test("Time restoring a teammate's checked-in pack", async ({page}) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button",{name:"Packs"}).click();
  const start=Date.now();
  await page.getByRole("button",{name:"Restore project packs"}).click();
  const dialog=page.getByRole("alertdialog");
  await expect(dialog.getByRole("list",{name:"Steps"})).toContainText("team-onboarding");
  const preview=Date.now()-start;
  await page.screenshot({path:process.env.PACK_PROOF_DIR+"/restore-preview.png"});
  const confirm=Date.now();
  await dialog.getByRole("button",{name:"Restore 1 skill"}).click();
  await expect(dialog.getByRole("status")).toHaveText("1 installed");
  console.log("Restore timings (preview, confirm)",preview,Date.now()-confirm);
  await page.screenshot({path:process.env.PACK_PROOF_DIR+"/restored-project.png"});
});
