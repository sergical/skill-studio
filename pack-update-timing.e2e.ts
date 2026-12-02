import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";

test("Time previewing and updating an installed pack", async ({page}) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button",{name:"Packs"}).click();
  const row=page.getByRole("main").getByRole("listitem",{name:"getsentry/skills",exact:true});
  await expect(row).toBeVisible();
  const start=Date.now();
  await row.getByRole("button",{name:"Update"}).click();
  const dialog=page.getByRole("alertdialog");
  await expect(dialog.getByRole("status")).toHaveText(/^\d+ to update$/);
  const preview=Date.now()-start;
  const confirm=Date.now();
  await dialog.getByRole("button",{name:/^Update \d+ skills?$/}).click();
  await expect(dialog.getByRole("status")).toHaveText(/^\d+ updated$/);
  console.log("Pack update (preview, confirm ms)",preview,Date.now()-confirm);
});
