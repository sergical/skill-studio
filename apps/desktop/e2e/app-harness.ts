// ============================================================================
// app-harness - opens the full app on the dev harness and shapes its data.
// ============================================================================

import { expect } from "@playwright/test";
import type { Locator, Page } from "@playwright/test";
import type { InstalledSkill, SkillException } from "@skill-studio/lib";
import { deployment, HARNESS_HOME } from "../src/dev/harness/skill-fixture";

/** Opens the first-run screen at `path` with its art still. A CI runner has no GPU, so each frame
 * of the moving art takes the CPU that every test on the runner shares. */
export async function openFirstRun(page: Page, path = "/"): Promise<void> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto(path);
}

/** Leaves the first-run screen for Home, where the app moves as it does for users. */
export async function continueToHome(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "Home", level: 1 })).toBeVisible();
  await page.emulateMedia({ reducedMotion: null });
}

/** Loads the app at `path`, passes the first-run screen, and waits for Home. */
export async function openApp(page: Page, path = "/"): Promise<void> {
  await openFirstRun(page, path);
  await continueToHome(page);
}

type SkillList = "Skills" | "Parked";

/** Opens a skill list page (Skills or Parked) from the sidebar; its button also shows a count.
 * With `filter`, types it into Filter skills: the list draws only the rows in view, so a row
 * check without a filter can miss a row that is there. */
export async function openSkillsPage(
  page: Page,
  list: SkillList = "Skills",
  filter?: string,
): Promise<void> {
  await page
    .getByRole("navigation")
    .getByRole("button", { name: new RegExp(`^${list}`) })
    .click();
  await expect(page.getByRole("heading", { name: list, level: 1 })).toBeVisible();
  // The filter stays set between visits; a filter that matches nothing shows no grid at all.
  await page.getByRole("textbox", { name: "Filter skills" }).fill(filter ?? "");
}

/** The Skills page row for `name`: its name cell starts with the name, then any status icons. */
export function skillRow(page: Page, name: string): Locator {
  return page
    .getByRole("grid", { name: "Skills" })
    .getByRole("row")
    .filter({ has: nameCell(page, name) });
}

function nameCell(page: Page, name: string): Locator {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return page.getByRole("gridcell", { name: new RegExp(`^${escaped}( |$)`) });
}

/** Opens the skill page for `name` from a skill list page. */
export async function openSkillPage(
  page: Page,
  name: string,
  list: SkillList = "Skills",
): Promise<void> {
  await openSkillsPage(page, list, name);
  await page.getByRole("grid", { name: "Skills" }).locator(nameCell(page, name)).click();
  await expect(skillPageTitle(page, name)).toBeVisible();
}

/** The skill page's title. A SKILL.md that starts with `# <name>` shows a second such heading. */
export function skillPageTitle(page: Page, name: string): Locator {
  return page.getByRole("heading", { name, level: 1 }).first();
}

/** Opens a page from the sidebar by its exact name. */
export async function openSidebarPage(page: Page, name: string): Promise<void> {
  await page.getByRole("navigation").getByRole("button", { name, exact: true }).click();
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();
}

/** Holds every later harness answer `ms` long, so busy states stay on screen. */
export function setLatency(page: Page, ms: number): Promise<void> {
  return page.evaluate((delay) => window.__harness?.setLatency(delay), ms);
}

/** The titles of the native confirms the app showed, oldest first. */
export function askedTitles(page: Page): Promise<(string | null)[]> {
  return page.evaluate(() => window.__harness?.asked().map((dialog) => dialog.title) ?? []);
}

/** Answers the next native confirm with Cancel. */
export function cancelNextAsk(page: Page): Promise<void> {
  return page.evaluate(() => window.__harness?.answerNextAsk(false));
}

/** The toast list. */
export function toasts(page: Page): Locator {
  return page.getByRole("region", { name: /^Notifications/ });
}

/** Makes a plugin of Codex and one of Claude Code ship a skill named `name` too, and leaves Codex
 * no copy of its own beside the Universal folder. */
export async function shipInPlugins(page: Page, name: string): Promise<void> {
  const copies = [
    ["Codex", ".codex"],
    ["Claude Code", ".claude"],
  ].map(([agent, folder]) =>
    deployment({
      agent,
      scope: "global",
      path: `${HARNESS_HOME}/${folder}/plugins/cache/mk/plug/1.0.0/skills/${name}`,
      owner_kind: "plugin",
      mutability: "read-only",
      plugin: { harness: agent, id: "plug@mk", name: "plug", marketplace: "mk", version: "1.0.0" },
    }),
  );
  await page.evaluate(
    ([skillName, plugins]) =>
      window.__harness?.updateSkill(skillName, (skill: InstalledSkill) => ({
        ...skill,
        deployments: [...skill.deployments.filter((copy) => copy.agent !== "Codex"), ...plugins],
      })),
    [name, copies] as const,
  );
}

/** Adds places where the scan found that an agent has the global `name` otherwise. */
export async function addExceptions(
  page: Page,
  name: string,
  exceptions: SkillException[],
): Promise<void> {
  await page.evaluate(
    ([skillName, added]) =>
      window.__harness?.updateSkill(skillName, (skill: InstalledSkill) => ({
        ...skill,
        exceptions: [...(skill.exceptions ?? []), ...added],
      })),
    [name, exceptions] as const,
  );
}

/** Puts a live copy back where the parked `log-triage` came from, so Home lists it as left behind. */
export async function reinstallParkedSkill(page: Page): Promise<string> {
  const name = "log-triage";
  const live = deployment({
    agent: "shared",
    scope: "global",
    path: `${HARNESS_HOME}/.agents/skills/${name}`,
  });
  await page.evaluate(
    ([skillName, liveCopy]) =>
      window.__harness?.updateSkill(skillName, (skill: InstalledSkill) => ({
        ...skill,
        parked: false,
        deployments: [liveCopy, ...skill.deployments],
      })),
    [name, live] as const,
  );
  return name;
}

/** The clipboard keeps what was copied on the page, where the test can read it. */
export async function catchClipboard(page: Page) {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "clipboard", {
      value: {
        writeText: async (text: string) => {
          document.documentElement.dataset.copied = text;
        },
      },
    });
  });
}

export const copiedText = async (page: Page) =>
  (await page.locator("html").getAttribute("data-copied")) ?? "";
