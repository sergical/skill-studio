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

test("Remove on the skill page asks first, Cancel keeps the skill, and Remove leaves the page before the backend is done", async ({
  page,
}) => {
  await openSkillPage(page, SKILL);
  const more = page.getByRole("button", { name: "More actions", exact: true });

  await cancelNextAsk(page);
  await more.click();
  await page.getByRole("menuitem", { name: "Remove" }).click();
  await expect.poll(() => askedTitles(page)).toHaveLength(1);
  await expect(skillPageTitle(page, SKILL)).toBeVisible();

  await page.evaluate(() => window.__harness!.holdUpdateCommands());
  await more.click();
  await page.getByRole("menuitem", { name: "Remove" }).click();

  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
  await expect(skillRow(page, SKILL)).toHaveCount(0);
  await page.evaluate(() => window.__harness!.releaseUpdateCommands());
  await expect(toasts(page).getByText("Removed")).toBeVisible();
  await expect(skillRow(page, SKILL)).toHaveCount(0);
});

test("Remove on the selection bar takes the rows away while the backend works, brings back the one that failed, and Undo restores the others", async ({
  page,
}) => {
  // The list draws only the rows in view, and this test reads three of them.
  await page.setViewportSize({ width: 1280, height: 1600 });
  await openSkillsPage(page);
  // The CLI takes the links of this one and then cannot delete its folder.
  const refused = "changelog-draft";
  // sentry-triage has a copy for every project and one for a single project; both go.
  const removed = ["code-review", "sentry-triage"];
  const names = [...removed, refused];
  const copies = () =>
    page.evaluate(
      (wanted) =>
        window
          .__harness!.snapshot()
          .skills.filter((skill) => wanted.includes(skill.name))
          .flatMap((skill) => skill.deployments.map((copy) => copy.path))
          .sort(),
      names,
    );
  const copiesBefore = await copies();
  for (const name of names) {
    await skillRow(page, name).focus();
    await page.keyboard.press("x");
  }
  await page.evaluate((name) => {
    window.__harness!.holdUpdateCommands();
    window.__harness!.refuseRemoval(name, "Permission denied", true);
  }, refused);

  await page.getByRole("button", { name: "Remove", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Remove 3" }).click();
  for (const name of names) await expect(skillRow(page, name)).toHaveCount(0);
  await expect(toasts(page).getByText("Removing 3 skills…")).toBeVisible();
  await expect(toasts(page).getByRole("button", { name: "Undo" })).toHaveCount(0);

  // A refresh that lands now still has the skills; the rows stay away.
  await page.evaluate(() => window.__harness!.publish(window.__harness!.snapshot()));
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  for (const name of names) await expect(skillRow(page, name)).toHaveCount(0);

  await page.evaluate(() => window.__harness!.releaseUpdateCommands());
  await expect(toasts(page).getByText(`${refused}: Permission denied`)).toBeVisible();
  await expect(skillRow(page, refused)).toHaveCount(1);
  for (const name of removed) await expect(skillRow(page, name)).toHaveCount(0);

  await toasts(page).getByRole("button", { name: "Undo" }).click();
  for (const name of names) await expect(skillRow(page, name)).toHaveCount(1);
  expect(await copies()).toEqual(copiesBefore);
});

test("Remove from one project on the skill page keeps the page, and the global copy on it", async ({
  page,
}) => {
  const skill = "sentry-triage";
  await openSkillPage(page, skill);
  await page.getByRole("button", { name: "More actions", exact: true }).click();
  await page.getByRole("menuitem", { name: /^Remove from / }).click();

  await expect(toasts(page).getByText(`Removed ${skill}`)).toBeVisible();
  await expect(skillPageTitle(page, skill)).toBeVisible();
  const scopes = await page.evaluate(
    (name) =>
      window
        .__harness!.snapshot()
        .skills.find((each) => each.name === name)
        ?.deployments.map((copy) => copy.scope),
    skill,
  );
  expect(scopes).toEqual(["global"]);
});

test("Removing the last copy while SKILL.md has unsaved edits asks first: Cancel keeps the skill and the edits, Discard leaves the page and removes it", async ({
  page,
}) => {
  await openSkillPage(page, SKILL);
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "SKILL.md" });
  await editor.fill("My draft line.");
  const discard = page.getByRole("alertdialog", { name: "Discard changes?" });

  await page.getByRole("button", { name: "More actions", exact: true }).click();
  await page.getByRole("menuitem", { name: "Remove" }).click();
  await discard.getByRole("button", { name: "Cancel" }).click();
  await expect(editor).toHaveValue("My draft line.");
  await expect(toasts(page).getByText("Removing")).toHaveCount(0);

  // The same check guards Remove on the Locations card.
  await page.getByRole("button", { name: "Global", exact: true }).click();
  await page.getByRole("button", { name: "More actions for Global", exact: true }).click();
  await page.getByRole("menuitem", { name: "Remove from Global…" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Remove from Global" }).click();
  await discard.getByRole("button", { name: "Discard" }).click();

  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
  await expect(toasts(page).getByText(`Removed ${SKILL}`)).toBeVisible();
  await expect(skillRow(page, SKILL)).toHaveCount(0);
});

test("Removing the copy with unsaved edits asks first when another copy stays, and removing the other copy does not ask", async ({
  page,
}) => {
  const skill = "prompt-caching";
  await openSkillPage(page, skill);
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "SKILL.md" });
  await editor.fill("My draft line.");
  const discard = page.getByRole("alertdialog", { name: "Discard changes?" });
  const removeHere = async (name: RegExp) => {
    await page.getByRole("button", { name: "More actions", exact: true }).click();
    await page.getByRole("menuitem", { name }).first().click();
  };

  await removeHere(/^Remove from /);
  await expect(toasts(page).getByText(`Removed ${skill}`)).toBeVisible();
  await expect(editor).toHaveValue("My draft line.");

  await removeHere(/^Remove global install$/);
  await discard.getByRole("button", { name: "Cancel" }).click();
  await expect(editor).toHaveValue("My draft line.");
  await removeHere(/^Remove global install$/);
  await discard.getByRole("button", { name: "Discard" }).click();

  await expect(editor).toHaveCount(0);
  await expect(skillPageTitle(page, skill)).toBeVisible();
  const scopes = () =>
    page.evaluate(
      (name) =>
        window
          .__harness!.snapshot()
          .skills.find((each) => each.name === name)
          ?.deployments.map((copy) => copy.scope),
      skill,
    );
  await expect.poll(scopes).toEqual(["project"]);
});

test("a skill that a plugin also ships stays on Plugins while its own copy is removed", async ({
  page,
}) => {
  await page.evaluate(async (name) => {
    const harness = window.__harness!;
    const plugin = harness
      .snapshot()
      .skills.flatMap((skill) => skill.deployments)
      .find((copy) => copy.plugin)!;
    await harness.updateSkill(name, (skill) => ({
      ...skill,
      deployments: [...skill.deployments, { ...plugin, id: `${plugin.id}/${name}` }],
    }));
    harness.holdUpdateCommands();
  }, SKILL);
  await openSkillsPage(page, "Skills", SKILL);
  await skillRow(page, SKILL).focus();
  await page.keyboard.press("x");
  await page.getByRole("button", { name: "Remove", exact: true }).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: /^Remove/ })
    .click();

  await expect(toasts(page).getByText(`Removing ${SKILL}…`)).toBeVisible();
  await expect(skillRow(page, SKILL)).toHaveCount(1);
  await page.evaluate(() => window.__harness!.releaseUpdateCommands());
  await expect(toasts(page).getByText(`Removed ${SKILL}`)).toBeVisible();
  await page
    .getByRole("navigation")
    .getByRole("button", { name: /^Plugins/ })
    .click();
  await expect(
    page.getByRole("main").getByRole("button", { name: new RegExp(SKILL) }),
  ).toBeVisible();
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

  await expect(toasts(page).getByText(/^Undone for/)).toBeVisible();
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

test("Fork, and Fork and save, use the shared folder of a skill that Claude Code links to", async ({
  page,
}) => {
  // The scanner lists Claude Code's link before the shared folder.
  await page.evaluate(() =>
    window.__harness!.updateSkill("code-review", (skill) => ({
      ...skill,
      deployments: [...skill.deployments].reverse(),
    })),
  );
  await openSkillPage(page, "code-review");
  await page.getByRole("button", { name: "Fork", exact: true }).click();
  await expect(toasts(page).getByText("Forked code-review", { exact: true })).toBeVisible();
  await toasts(page).getByRole("button", { name: "Undo" }).click();
  await expect(toasts(page).getByText("Undone for code-review", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Fork", exact: true })).toBeVisible();

  // Claude Code's own list opens the skill at the link.
  await openSidebarPage(page, "Agents");
  await page.getByText("Every skill", { exact: true }).click();
  await page.getByRole("list", { name: "Skill list" }).getByText("code-review").click();
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "SKILL.md" });
  await editor.fill(`${await editor.inputValue()}\nRead the tests first.\n`);
  await page.getByRole("button", { name: "Fork and save" }).click();
  await expect(page.getByText("Read the tests first.", { exact: true })).toBeVisible();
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
  await expect(toasts(page).getByText("Un-forked code-review", { exact: true })).toBeVisible();
  await openSidebarPage(page, "Activity");
  const history = page.getByRole("region", { name: "History" });
  await history.getByText("Un-forked", { exact: true }).hover();
  await history.getByRole("button", { name: "Restore", exact: true }).click();
  await openSkillPage(page, "code-review");
  await expect(page.getByRole("button", { name: "Un-fork", exact: true })).toBeVisible();
});
