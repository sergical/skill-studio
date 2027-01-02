import { expect, test, type Locator } from "@playwright/test";
import type { InstalledSkill } from "@skill-studio/lib";
import { deployment, HARNESS_HOME } from "../src/dev/harness/skill-fixture";
import { openApp, openSkillPage, openSkillsPage, setLatency } from "./app-harness";

/** A skill row, not a group header: only skill rows carry `aria-selected`. */
const SKILL_ROW = '[role="row"][aria-selected]';

test.beforeEach(async ({ page }) => {
  test.slow();
  await openApp(page);
  await setLatency(page, 400);
});

function rowNamed(grid: Locator, name: string): Locator {
  return grid.locator(SKILL_ROW).filter({
    has: grid.page().locator('[role="gridcell"]', { hasText: name }).first(),
  });
}

async function nameOf(row: Locator): Promise<string> {
  return (await row.getByRole("gridcell").nth(1).locator("span.truncate").textContent())!;
}

test("Park from the selection bar parks each skill, and Undo turns each one back on", async ({
  page,
}) => {
  await openSkillsPage(page);
  const grid = page.getByRole("grid", { name: "Skills" });
  const live = grid
    .locator(SKILL_ROW)
    .filter({ hasNot: page.getByText("Parked", { exact: true }) });
  const names = [await nameOf(live.nth(0)), await nameOf(live.nth(1))];

  for (const name of names) {
    await rowNamed(grid, name).focus();
    await page.keyboard.press("x");
  }
  await page.getByRole("button", { name: "Park 2" }).click();
  for (const name of names) {
    // The state icon says it too, for a screen reader.
    const note = rowNamed(grid, name).getByText("Parked", { exact: true }).last();
    await expect(note).toBeVisible();
  }

  await page.getByRole("button", { name: "Undo" }).click();
  for (const name of names) {
    await expect(rowNamed(grid, name).getByText("Parked", { exact: true })).toHaveCount(0);
  }
  // A row keeps its place after an action, whatever it did; the skill page shows what is on.
  for (const name of names) {
    await openSkillPage(page, name);
    await expect(page.getByRole("main").getByRole("switch").first()).toBeChecked();
  }
});

test("Undo after a row's Unpark parks the skill again", async ({ page }) => {
  await openSkillsPage(page, "Parked");
  const row = page
    .getByRole("grid", { name: "Skills" })
    .locator(SKILL_ROW)
    .filter({ has: page.getByRole("button", { name: "Unpark", exact: true }) })
    .first();
  const name = await nameOf(row);
  await row.getByRole("button", { name: "Unpark", exact: true }).click();
  await page.getByRole("button", { name: "Undo" }).click();

  await expect(page.getByText("Unparked", { exact: true })).toHaveCount(0);
  await openSkillPage(page, name, "Parked");
  const copies = page.getByRole("main").getByRole("switch");
  await expect(copies).toHaveCount(1);
  await expect(copies).not.toBeChecked();
});

test("Unpark brings back every parked copy of a skill, and Undo parks each one again", async ({
  page,
}) => {
  const name = "log-triage";
  const own = deployment({
    agent: "parked",
    scope: "parked",
    path: `${HARNESS_HOME}/.agents/skills-parked/claude-code/${name}`,
    parked_origin: { kind: "claude-code", scope: "global", project_path: null },
  });
  await page.evaluate(
    ([skillName, copy]) =>
      window.__harness?.updateSkill(skillName, (skill: InstalledSkill) => ({
        ...skill,
        deployments: [...skill.deployments, copy],
      })),
    [name, own] as const,
  );
  const copies = page.getByRole("main").getByRole("switch");
  const row = rowNamed(page.getByRole("grid", { name: "Skills" }), name);

  await openSkillsPage(page, "Parked");
  await row.getByRole("button", { name: "Unpark", exact: true }).click();
  await expect(page.getByText(`Unparked ${name}`)).toBeVisible();
  await openSkillPage(page, name);
  await expect(copies).toHaveCount(2);
  for (const copy of await copies.all()) await expect(copy).toBeChecked();

  await page.getByRole("button", { name: "Undo" }).click();
  await expect(page.getByText("Unparked", { exact: true })).toHaveCount(0);
  await openSkillPage(page, name, "Parked");
  await expect(copies).toHaveCount(2);
  for (const copy of await copies.all()) await expect(copy).not.toBeChecked();
});

test("a selection-bar Park leaves a row that is still updating to its Update, and parks the rest", async ({
  page,
}) => {
  // The Update must still run when Park is clicked; a slow answer keeps that true on a loaded machine.
  await setLatency(page, 2000);
  await openSkillsPage(page);
  const grid = page.getByRole("grid", { name: "Skills" });
  const updating = rowNamed(
    grid,
    await nameOf(
      grid
        .locator(SKILL_ROW)
        .filter({ has: page.getByRole("button", { name: "Update", exact: true }) })
        .first(),
    ),
  );
  const updatingName = await nameOf(updating);
  const other = rowNamed(
    grid,
    await nameOf(
      grid
        .locator(SKILL_ROW)
        .filter({ hasNot: page.getByText("Parked", { exact: true }) })
        .filter({ hasNotText: updatingName })
        .first(),
    ),
  );

  await updating.focus();
  await page.keyboard.press("x");
  await other.focus();
  await page.keyboard.press("x");
  await updating.getByRole("button", { name: "Update", exact: true }).click();
  await page.getByRole("button", { name: "Park 2" }).click();

  await expect(other.getByText("Parked", { exact: true })).toBeVisible();
  await expect(page.getByText(/1 still running/)).toBeVisible();
  await expect(updating.getByText("Updated", { exact: true })).toBeVisible();
});

test("a row an action held leaves the list when a new search leaves it out", async ({ page }) => {
  await openSkillsPage(page);
  const grid = page.getByRole("grid", { name: "Skills" });
  const target = rowNamed(
    grid,
    await nameOf(
      grid
        .locator(SKILL_ROW)
        .filter({ has: page.getByRole("button", { name: "Update", exact: true }) })
        .first(),
    ),
  );
  const targetName = await nameOf(target);
  const otherName = await nameOf(
    grid.locator(SKILL_ROW).filter({ hasNotText: targetName }).first(),
  );

  await target.getByRole("button", { name: "Update", exact: true }).click();
  await expect(target.getByText("Updated", { exact: true })).toBeVisible();

  await page.getByRole("textbox", { name: "Filter skills" }).fill(otherName);
  await expect(rowNamed(grid, otherName)).toBeVisible();
  await expect(target).toHaveCount(0);
});
