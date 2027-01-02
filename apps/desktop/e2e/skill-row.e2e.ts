import { expect, test, type Page } from "@playwright/test";
import type { InstalledSkill } from "@skill-studio/lib";
import { deployment, HARNESS_HOME } from "../src/dev/harness/skill-fixture";
import {
  openApp,
  openSkillsPage as openFilteredSkills,
  reinstallParkedSkill,
  skillPageTitle,
  skillRow,
} from "./app-harness";

/** A skill row, not a group header: only skill rows carry `aria-selected`. */
const SKILL_ROW = '[role="row"][aria-selected]';

test.beforeEach(async ({ page }) => {
  await openApp(page);
});

async function openSkillsPage(page: Page) {
  await page
    .getByRole("button", { name: /^Skills/ })
    .first()
    .click();
  await expect(page.getByRole("grid", { name: "Skills" })).toBeVisible();
}

test("X on a focused Skills row selects its skill and shows the selection bar with its name, and Escape clears it", async ({
  page,
}) => {
  await openSkillsPage(page);
  const row = page.getByRole("grid", { name: "Skills" }).locator(SKILL_ROW).first();
  const name = (await row.locator('[role="gridcell"]:nth-child(2) span.truncate').textContent())!;
  await row.focus();

  await page.keyboard.press("x");
  await expect(row).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("checkbox", { name: `Select ${name}` })).toBeChecked();
  await expect(page.getByRole("button", { name: "Open", exact: true })).toBeVisible();

  await page.keyboard.press("Escape");
  await expect(row).toHaveAttribute("aria-selected", "false");
  await expect(page.getByRole("button", { name: "Open", exact: true })).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
});

test("X after a click on a row's own button selects that row, not the first row", async ({
  page,
}) => {
  await openSkillsPage(page);
  const grid = page.getByRole("grid", { name: "Skills" });
  const first = grid.locator(SKILL_ROW).first();
  const row = grid
    .locator(SKILL_ROW)
    .filter({ has: page.getByRole("button", { name: "Update", exact: true }) })
    .last();
  const name = (await row.locator('[role="gridcell"]:nth-child(2) span.truncate').textContent())!;
  const button = page
    .getByRole("checkbox", { name: `Select ${name}` })
    .locator("xpath=ancestor::*[@role='row']")
    .getByRole("button", { name: "Update", exact: true });

  await button.click();
  await page.keyboard.press("x");

  await expect(page.getByRole("checkbox", { name: `Select ${name}` })).toBeChecked();
  await expect(first).toHaveAttribute("aria-selected", "false");
});

test("clicking the checkbox in a Skills row's slot selects the skill and stays on Skills", async ({
  page,
}) => {
  await openSkillsPage(page);
  const row = page.getByRole("grid", { name: "Skills" }).locator(SKILL_ROW).first();
  const name = (await row.locator('[role="gridcell"]:nth-child(2) span.truncate').textContent())!;
  await row.hover();

  await page.getByRole("checkbox", { name: `Select ${name}` }).click();

  await expect(row).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
  await expect(page.getByRole("button", { name: "Open", exact: true })).toBeVisible();
});

test("Tab from a focused Skills row with a fix reaches its checkbox and then its named fix button", async ({
  page,
}) => {
  const name = await reinstallParkedSkill(page);
  await openSkillsPage(page);
  const row = page.getByRole("grid", { name: "Skills" }).getByRole("row").filter({ hasText: name });
  const fix = row.locator('[role="gridcell"]:last-child button');
  await expect(fix).toHaveCount(1);
  const fixLabel = (await fix.textContent())!.trim();
  expect(fixLabel).not.toBe("");

  await row.focus();
  await page.keyboard.press("Tab");
  await expect(row.getByRole("checkbox", { name: `Select ${name}` })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(row.getByRole("button", { name: fixLabel, exact: true })).toBeFocused();
});

test("a skill only in the Universal folder shows the agents that read it, not Claude Code", async ({
  page,
}) => {
  await openFilteredSkills(page, "Skills", "pdf-processing");
  const row = skillRow(page, "pdf-processing");

  for (const agent of ["Codex", "OpenCode", "pi", "Grok Build"]) {
    await expect(row.getByRole("img", { name: new RegExp(`^${agent} · `) })).toBeVisible();
  }
  await expect(row.getByRole("img", { name: /^Claude Code/ })).toHaveCount(0);
});

test("a plugin skill with an update shows Claude Code, which loads the plugin, as reading it", async ({
  page,
}) => {
  await openApp(page, "/?persona=everything-wrong");
  await openFilteredSkills(page, "Skills", "changelog-formatter");

  await expect(
    skillRow(page, "changelog-formatter").getByRole("img", { name: /^Claude Code · / }),
  ).toBeVisible();
});

/** Gives `name` a personal Codex copy and a Claude Code plugin copy, and nothing else. */
async function withCodexAndPluginCopies(page: Page, name: string) {
  const copies = [
    deployment({ agent: "Codex", scope: "global", path: `${HARNESS_HOME}/.codex/skills/${name}` }),
    deployment({
      agent: "Claude Code",
      scope: "global",
      path: `${HARNESS_HOME}/.claude/plugins/cache/docs-plugins/docs/skills/${name}`,
      owner_kind: "plugin",
      mutability: "read-only",
      plugin: {
        harness: "Claude Code",
        id: "docs@docs-plugins",
        name: "docs",
        marketplace: "docs-plugins",
        version: "1.0.0",
      },
    }),
  ];
  await page.evaluate(
    ([skillName, deployments]) =>
      window.__harness?.updateSkill(skillName, (skill: InstalledSkill) => ({
        ...skill,
        deployments,
      })),
    [name, copies] as const,
  );
}

async function filterToAgent(page: Page, agent: string) {
  await page.getByRole("button", { name: /^Filter,/ }).click();
  await page.getByRole("menuitemradio", { name: agent }).click();
}

// Code review round 4: a skill with a personal Codex copy and a Claude Code plugin copy showed
// only Codex, because the list drops plugin copies from the user's own skills. Round 5: the row
// showed both, but the Claude Code filter hid it and the coverage grid said Not deployed.
test("a skill with a personal Codex copy and a Claude Code plugin copy shows Claude Code reading it in the row, the agent filter and the coverage grid", async ({
  page,
}) => {
  const name = "pdf-processing";
  await withCodexAndPluginCopies(page, name);
  await openFilteredSkills(page, "Skills", name);
  const row = skillRow(page, name);

  await expect(row.getByRole("img", { name: /^Codex · / })).toBeVisible();
  await expect(row.getByRole("img", { name: /^Claude Code · / })).toBeVisible();

  await filterToAgent(page, "Claude Code");
  await expect(row).toHaveCount(1);

  await page.getByRole("button", { name: "Coverage matrix view" }).click();
  const matrixRow = page
    .getByRole("row")
    .filter({ has: page.getByRole("button", { name, exact: true }) });
  const claudeColumn = await page
    .getByRole("columnheader", { name: "Claude Code" })
    .evaluate((header) => header.closest("th")!.cellIndex);
  await expect(
    matrixRow.getByRole("cell").nth(claudeColumn).getByRole("img", { name: "From a plugin" }),
  ).toBeVisible();
});

test("a skill whose Claude Code link is broken shows under the Claude Code filter, and its row opens that link for repair", async ({
  page,
}) => {
  const name = "api-contract-diff";
  await openFilteredSkills(page, "Skills", name);
  await filterToAgent(page, "Claude Code");

  await skillRow(page, name)
    .getByRole("gridcell", { name: /^api-contract-diff/ })
    .click();
  await expect(page.getByText("Repair this location")).toBeVisible();
});

// The grid drew every row, so on 1,000 skills the click to open it froze the app for over a second.
test("the coverage grid on 1,000 skills draws only the rows in view, keeps Tab on its row, and opens a middle and the last skill", async ({
  page,
}) => {
  await openApp(page, "/?n=1000");
  await openFilteredSkills(page);
  await page.getByRole("button", { name: "Coverage matrix view" }).click();
  const grid = page.getByRole("table");
  const skills = grid.getByRole("row").getByRole("button");
  await expect(skills.first()).toBeVisible();
  expect(await skills.count()).toBeLessThan(100);
  expect(Number(await grid.getAttribute("aria-rowcount"))).toBeGreaterThan(900);

  const secondName = (await skills.nth(1).textContent())!;

  // The first and last rows are always drawn, so only a middle row shows that scrolling draws rows.
  const middle = grid.locator('[aria-rowindex="500"]').getByRole("button");
  await grid.hover();
  await page.mouse.wheel(0, 17_700);
  await expect(middle).toBeInViewport();
  const middleName = (await middle.textContent())!;
  await middle.click();
  await expect(skillPageTitle(page, middleName)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(middle).toBeInViewport();

  const last = skills.last();
  await skills.first().focus();
  await grid.hover();
  await page.mouse.wheel(0, 100_000);
  await expect(last).toBeInViewport();
  await page.keyboard.press("Tab");
  await expect(skills.filter({ hasText: secondName }).first()).toBeFocused();

  const name = (await last.textContent())!;
  await last.focus();
  // WebKit scrolls to the focused row a frame later, and not at all once the page covers the list.
  await expect(last).toBeInViewport();
  // The pointer comes to rest on a cell, whose tooltip is due half a second later. The skill page
  // covers the grid first; a tooltip that opened anyway would take the Escape.
  const cell = grid.getByRole("row").last().getByRole("img").first();
  await page.clock.install();
  await cell.hover();
  await page.keyboard.press("Enter");
  await expect(skillPageTitle(page, name)).toBeVisible();
  await page.clock.fastForward(500);

  await page.keyboard.press("Escape");
  await expect(last).toBeInViewport();

  // The same with the cell's tooltip already open when the skill page covers the grid.
  await last.focus();
  await page.mouse.move(0, 0);
  await cell.hover();
  await page.clock.fastForward(500);
  await expect(
    page.getByText((await cell.getAttribute("aria-label"))!, { exact: true }),
  ).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(skillPageTitle(page, name)).toBeVisible();

  await page.keyboard.press("Escape");
  await expect(last).toBeInViewport();
  await last.click();
  await expect(skillPageTitle(page, name)).toBeVisible();
});

// A row's notes share one tooltip. Moving on to a note that has nothing more to show left the first
// note's tooltip open; it stayed over the skill page that the click opened, and took the Escape.
test("a tooltip left open on a Skills row closes when the row's skill opens, so Escape goes back to Skills", async ({
  page,
}) => {
  await openSkillsPage(page);
  const row = skillRow(page, "release-notes");
  await page.clock.install();
  await row.getByText(/\d+ uses/).hover();
  await page.clock.fastForward(500);
  const note = row.getByText(/broken link ·/);
  await note.hover();
  await note.click();
  await expect(skillPageTitle(page, "release-notes")).toBeVisible();

  await page.keyboard.press("Escape");
  await expect(page.getByRole("grid", { name: "Skills" })).toBeVisible();
});

// Code review round 6: the Claude Code filter listed the row, but opening it showed the editable
// Codex copy, because the copy was picked from the list's skill, which has no plugin copies.
test("opening a skill from Skills filtered to Claude Code shows the plugin copy Claude Code reads, not the personal Codex copy", async ({
  page,
}) => {
  const name = "pdf-processing";
  await withCodexAndPluginCopies(page, name);
  await openFilteredSkills(page, "Skills", name);
  await filterToAgent(page, "Claude Code");

  await skillRow(page, name)
    .getByRole("gridcell", { name: new RegExp(`^${name}( |$)`) })
    .click();

  await expect(page.getByRole("heading", { name, level: 1 }).first()).toBeVisible();
  await expect(page.getByText("Claude Code plugin · docs · v1.0.0")).toBeVisible();
});

test("a skill installed only globally shows the globe alone in Where, and a project install shows its project", async ({
  page,
}) => {
  await openFilteredSkills(page, "Skills", "pdf-processing");
  await expect(
    skillRow(page, "pdf-processing").getByRole("img", { name: "Global", exact: true }),
  ).toBeVisible();
  await expect(skillRow(page, "pdf-processing").getByText("acme-dashboard")).toHaveCount(0);

  await openFilteredSkills(page, "Skills", "sdk-migration");
  await expect(skillRow(page, "sdk-migration").getByText("acme-dashboard")).toBeVisible();
  await expect(
    skillRow(page, "sdk-migration").getByRole("img", { name: "Global", exact: true }),
  ).toHaveCount(0);
});
