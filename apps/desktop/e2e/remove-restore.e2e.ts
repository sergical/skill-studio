import { expect, test } from "@playwright/test";
import {
  askedTitles,
  cancelNextAsk,
  openApp,
  openSidebarPage,
  openSkillPage,
  openSkillsPage,
  skillPageTitle,
  skillRow,
  toasts,
} from "./app-harness";
import { scannerOwnerId } from "../src/dev/harness/scanned-deployment";

const SKILL = "code-review";

test.beforeEach(async ({ page }) => {
  await openApp(page);
});

test("Remove on the skill page asks first, Cancel keeps the skill, and Remove takes it off the Skills list", async ({
  page,
}) => {
  await openSkillPage(page, SKILL);
  const more = page.getByRole("button", { name: "More actions", exact: true });

  await cancelNextAsk(page);
  await more.click();
  await page.getByRole("menuitem", { name: "Remove" }).click();
  await expect.poll(() => askedTitles(page)).toHaveLength(1);
  await expect(skillPageTitle(page, SKILL)).toBeVisible();

  await more.click();
  await page.getByRole("menuitem", { name: "Remove" }).click();

  await expect(toasts(page).getByText("Removed")).toBeVisible();
  await openSkillsPage(page, "Skills", SKILL);
  await expect(skillRow(page, SKILL)).toHaveCount(0);
});

test("a removed skill shows in Activity, and Restore there puts it back on the Skills list", async ({
  page,
}) => {
  await openSkillPage(page, SKILL);
  await page.getByRole("button", { name: "More actions", exact: true }).click();
  await page.getByRole("menuitem", { name: "Remove" }).click();
  await expect(toasts(page).getByText("Removed")).toBeVisible();

  await openSidebarPage(page, "Activity");
  const history = page.getByRole("main");
  const removed = history.getByText("Removed", { exact: true });
  await expect(removed).toBeVisible();
  // A History row shows Restore while the pointer is on the row.
  await removed.hover();
  await history.getByRole("button", { name: "Restore" }).click();

  await expect(toasts(page).getByText("Restored")).toBeVisible();
  await expect(history.getByRole("button", { name: "Restore" })).toHaveCount(0);
  await openSkillsPage(page, "Skills", SKILL);
  await expect(skillRow(page, SKILL)).toHaveCount(1);
});

test("Activity shows the revision held by an Undo after the forked skill changed upstream", async ({
  page,
}) => {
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
  await openSidebarPage(page, "Activity");
  await expect(
    page.getByRole("group", { name: "code-review Restored and pinned to f1234567" }),
  ).toBeVisible();
});

test("Un-fork in the skill page and restore the editable fork from Activity", async ({ page }) => {
  // The scanner gives a fork's folder an owner id (crates/skill-studio-core/src/ops.rs, `classify_owner`).
  const owner = scannerOwnerId("global", null, "code-review");
  await page.evaluate(
    (ownerId) =>
      window.__harness!.updateSkill("code-review", (skill) => ({
        ...skill,
        source_kind: "fork",
        deployments: skill.deployments.map((copy) =>
          copy.scope === "global" && copy.destination === "universal"
            ? { ...copy, owner_id: ownerId, owner_kind: "fork" as const }
            : copy,
        ),
      })),
    owner,
  );
  await openSkillPage(page, "code-review");
  await page.getByRole("button", { name: "Un-fork", exact: true }).click();
  await expect(toasts(page).getByText("Un-forked", { exact: true })).toBeVisible();
  await openSidebarPage(page, "Activity");
  const history = page.getByRole("region", { name: "History" });
  await history.getByText("Un-forked", { exact: true }).hover();
  await history.getByRole("button", { name: "Restore", exact: true }).click();
  await openSkillPage(page, "code-review");
  await expect(page.getByRole("button", { name: "Un-fork", exact: true })).toBeVisible();
});
