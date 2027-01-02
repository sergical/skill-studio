import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { HARNESS_HOME } from "../src/dev/harness/skill-fixture";
import {
  askedTitles,
  openApp,
  openSidebarPage,
  openSkillsPage,
  skillRow,
  toasts,
} from "./app-harness";

declare global {
  interface Window {
    __TAURI_INTERNALS__: { invoke: typeof import("@tauri-apps/api/core").invoke };
  }
}

// A manual copy whose description holds an unquoted ": ", the problem Fix repairs.
const SKILL = "release-notes-draft";
const DESCRIPTION = "Draft release notes: features, fixes and breaking changes.";
const SKILL_MD = `${HARNESS_HOME}/.claude/skills/${SKILL}/SKILL.md`;

/** The SKILL.md on the harness's disk, as the app reads it. */
function savedSkillMd(page: Page): Promise<string | undefined> {
  return page.evaluate((path) => window.__harness?.readSkillMd(path), SKILL_MD);
}

test("Fix on a Skills row repairs the frontmatter on disk, and the row no longer shows the problem or Fix", async ({
  page,
}) => {
  await openApp(page);
  await openSkillsPage(page, "Skills", SKILL);
  const row = skillRow(page, SKILL);
  await expect(row.getByText("Loads differently per agent")).toHaveCount(1);

  await row.getByRole("button", { name: "Fix" }).click();

  await expect(toasts(page).getByText(`Fixed ${SKILL}`)).toBeVisible();
  // The saved header no longer has a plain value with ": " in it, and keeps the description.
  const saved = await savedSkillMd(page);
  expect(saved).not.toContain(`description: ${DESCRIPTION}`);
  expect(saved).toContain(DESCRIPTION);
  // A rescan reads the skill again, so the row shows its state, not the act it just ran.
  await page.getByRole("navigation").getByRole("button", { name: "Sync installed skills" }).click();
  await openSkillsPage(page, "Skills", SKILL);
  await expect(row).toHaveCount(1);
  await expect(row.getByText("Loads differently per agent")).toHaveCount(0);
  await expect(row.getByRole("button", { name: "Fix" })).toHaveCount(0);
});

test("Activity keeps a later edit when Restore reports a read error containing 'drifted'", async ({
  page,
}) => {
  await openApp(page);
  await openSkillsPage(page, "Skills", SKILL);
  await skillRow(page, SKILL).getByRole("button", { name: "Fix" }).click();
  await expect(toasts(page).getByText(`Fixed ${SKILL}`)).toBeVisible();
  const edited = await page.evaluate((path) => {
    const harness = window.__harness!;
    const content = harness.readSkillMd(path) + "\nAn edit after the repair.\n";
    harness.writeSkillMd(path, content);
    const bridge = window.__TAURI_INTERNALS__;
    const invoke = bridge.invoke.bind(bridge);
    bridge.invoke = (command, ...args) => {
      if (command === "restore_skill_event")
        return Promise.reject("Cannot read the drifted-skills folder");
      return invoke(command, ...args);
    };
    return content;
  }, SKILL_MD);
  await openSidebarPage(page, "Activity");
  const history = page.getByRole("region", { name: "History" });
  await history.getByText("Frontmatter repaired", { exact: true }).hover();
  await history.getByRole("button", { name: "Restore", exact: true }).click();
  await expect(toasts(page).getByText("Cannot read the drifted-skills folder")).toBeVisible();
  expect(await askedTitles(page)).not.toContain("Content has changed");
  expect(await savedSkillMd(page)).toBe(edited);
});
