import {expect, test} from "@playwright/test";
import {openApp,openSkillPage,toasts} from "./app-harness";

for (const [action,result] of [["Pull latest","Already up to date"],["Un-fork","Un-forked"]] as const) {
  test(action, async ({page})=>{
    await openApp(page);
    await page.evaluate(()=>window.__harness!.updateSkill("code-review", skill=>({
      ...skill, source_kind:"fork", update_owner_ids:["fork:code-review"],
    })));
    await openSkillPage(page,"code-review");
    const button=page.getByRole("button",{name:action,exact:true});
    await expect(button).toBeVisible();
    const start=Date.now();
    await button.click();
    await expect(toasts(page).getByText(result,{exact:true})).toBeVisible();
    console.log(action,Date.now()-start);
  });
}
