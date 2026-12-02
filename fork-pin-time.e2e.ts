import {expect,test} from "@playwright/test";
import {openApp,openSidebarPage} from "./app-harness";
test("Activity shows an unpinned restore", async ({
  page,
}) => {
  await openApp(page);
  await page.evaluate(() =>
    window.__harness?.setHistory([
      {
        id: "fixture/restore/pinned",
        ts: new Date().toISOString(),
        kind: "restore",
        skill: "code-review",
        harness: null,
        scope: "global",
        project_path: null,
        status: "done",
        restorable: false,
        force_restorable: false,
        reverted_by: null,
        
      },
    ]),
  );
  const started = Date.now();
  await openSidebarPage(page, "Activity");
  await expect(
    page.getByRole("group", { name: "code-review Restored" }),
  ).toBeVisible();
  console.log("Activity milliseconds", Date.now()-started);
  await page.screenshot({path:"/var/folders/dy/7zjx205j41g_gt94sgrlshv40000gn/T/ss-packs-dotagents-683.4p4GUUsgh8/fork-pin-before.png"});
});
test("Activity shows the revision held by an Undo after the forked skill changed upstream", async ({
  page,
}) => {
  await openApp(page);
  await page.evaluate(() =>
    window.__harness?.setHistory([
      {
        id: "fixture/restore/pinned",
        ts: new Date().toISOString(),
        kind: "restore",
        skill: "code-review",
        harness: null,
        scope: "global",
        project_path: null,
        status: "done",
        restorable: false,
        force_restorable: false,
        reverted_by: null,
        pinned_commit: "f123456789abcdef0123456789abcdef01234567",
      },
    ]),
  );
  const started = Date.now();
  await openSidebarPage(page, "Activity");
  await expect(
    page.getByRole("group", { name: "code-review Restored and pinned to f1234567" }),
  ).toBeVisible();
  console.log("Activity milliseconds", Date.now()-started);
  await page.screenshot({path:"/var/folders/dy/7zjx205j41g_gt94sgrlshv40000gn/T/ss-packs-dotagents-683.4p4GUUsgh8/fork-pin-after.png"});
});
