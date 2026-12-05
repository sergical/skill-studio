import { expect, test } from "@playwright/test";
import { openApp, openSidebarPage, openSkillPage, openSkillsPage, skillRow } from "./app-harness";

const SKILL = "pdf-processing";

test("choosing User only marks the skill You run it on the Skills list and sticks after a rescan", async ({
  page,
}) => {
  await openApp(page);
  await openSkillPage(page, SKILL);
  const invocation = page.getByRole("group", { name: "Invocation for Global folder" });
  await expect(invocation.getByRole("button", { name: "Both" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );

  await invocation.getByRole("button", { name: "User only" }).click();

  await expect(invocation.getByRole("button", { name: "User only" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await page.getByRole("navigation").getByRole("button", { name: "Sync installed skills" }).click();
  await openSkillsPage(page, "Skills", SKILL);
  await expect(skillRow(page, SKILL).getByRole("img", { name: "You run it" })).toBeVisible();
  await openSkillPage(page, SKILL);
  await expect(invocation.getByRole("button", { name: "User only" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await expect(invocation.getByRole("button", { name: "Both" })).toHaveAttribute(
    "aria-pressed",
    "false",
  );
});

test("Activity shows a changed invocation file when the user returns from the editor", async ({
  page,
}) => {
  await openApp(page);
  const row = {
    id: "policy-edit",
    ts: new Date().toISOString(),
    kind: "edit_skill",
    skill: SKILL,
    harness: null,
    scope: "global",
    project_path: null,
    status: "done",
    restorable: true,
    force_restorable: true,
    reverted_by: null,
    drift: "clean",
  } as const;
  await page.evaluate((event) => window.__harness!.setHistory([event]), row);
  await openSidebarPage(page, "Activity");
  const history = page.getByRole("region", { name: "History" });
  await expect(history.getByText(SKILL, { exact: true })).toBeVisible();
  const warning = history.getByText("Files changed since this action");
  await expect(warning).toHaveCount(0);
  await page.evaluate((event) => {
    window.__harness!.setHistory([{ ...event, drift: "drifted" }]);
    window.dispatchEvent(new Event("focus"));
  }, row);
  await expect(warning).toBeVisible();
});
