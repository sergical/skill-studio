import {test,expect} from "@playwright/test";
import {openApp,openSidebarPage,openSkillPage,toasts} from "./app-harness";
test("Un-fork in the skill page and restore the editable fork from Activity", async ({ page }) => {
  await openApp(page);
  await page.evaluate(() =>
    window.__harness!.updateSkill("code-review", (skill) => ({ ...skill, source_kind: "fork" })),
  );
  await openSkillPage(page, "code-review");
  const started=Date.now();
  await page.getByRole("button", { name: "Un-fork", exact: true }).click();
  await expect(toasts(page).getByText("Un-forked", { exact: true })).toBeVisible();
  console.log("Un-fork current",Date.now()-started);
  await openSidebarPage(page, "Activity");
  const history = page.getByRole("region", { name: "History" });
  await history.getByText("Un-forked", { exact: true }).hover();
  await page.screenshot({path:"/var/folders/dy/7zjx205j41g_gt94sgrlshv40000gn/T/ss-packs-dotagents-683.4p4GUUsgh8/unfork-activity-after.png"});
  await history.getByRole("button", { name: "Restore", exact: true }).click();
  await openSkillPage(page, "code-review");
  await expect(page.getByRole("button", { name: "Un-fork", exact: true })).toBeVisible();
});
test("Existing installed event",async({page})=>{
  await openApp(page);
  await page.evaluate(()=>window.__harness!.setHistory([{id:"prior",kind:"install",skill:"code-review",harness:null,scope:"global",project_path:null,restorable:true, force_restorable:true,ts:new Date().toISOString(),status:"done",reverted_by:null}]));
  await openSidebarPage(page,"Activity");
  await page.getByRole("region",{name:"History"}).getByText("Installed",{exact:true}).hover();
  await page.screenshot({path:"/var/folders/dy/7zjx205j41g_gt94sgrlshv40000gn/T/ss-packs-dotagents-683.4p4GUUsgh8/unfork-activity-before.png"});
});
