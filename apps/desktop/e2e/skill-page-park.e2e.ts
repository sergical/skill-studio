import { expect, test } from "@playwright/test";
import {
  openApp,
  openSidebarPage,
  openSkillPage,
  openSkillsPage,
  skillRow,
  toasts,
} from "./app-harness";

const SKILL = "code-review";

test("Park for every agent turns every copy off and Restore in Activity turns them back on; Turn on for every agent does too", async ({
  page,
}) => {
  await openApp(page);
  await openSkillPage(page, SKILL);
  const more = page.getByRole("button", { name: "More actions", exact: true });
  const copies = page.getByRole("main").getByRole("switch");
  await expect(copies).toHaveCount(2);

  await more.click();
  await page.getByRole("menuitem", { name: "Park for every agent" }).click();

  await expect(toasts(page).getByText(`Parked ${SKILL}`)).toBeVisible();
  // The Universal folder moves to the parked folder and the Claude Code link goes with it, so one
  // copy is left, and it is off. Count first: `all()` on an empty list checks nothing.
  await expect(copies).toHaveCount(1);
  await expect(copies).not.toBeChecked();

  await openSidebarPage(page, "Activity");
  const history = page.getByRole("main");
  const parked = history.getByText("Parked", { exact: true });
  await expect(parked).toBeVisible();
  // A History row shows Restore while the pointer is on the row.
  await parked.hover();
  await history.getByRole("button", { name: "Restore" }).click();

  await expect(toasts(page).getByText(/^Undone for/)).toBeVisible();
  await openSkillsPage(page, "Skills", SKILL);
  await expect(skillRow(page, SKILL)).toHaveCount(1);
  await openSkillPage(page, SKILL);
  await expect(copies).toHaveCount(2);
  for (const copy of await copies.all()) await expect(copy).toBeChecked();

  await more.click();
  await page.getByRole("menuitem", { name: "Park for every agent" }).click();
  await expect(copies).toHaveCount(1);
  await openSkillsPage(page, "Skills", SKILL);
  await expect(skillRow(page, SKILL)).toHaveCount(0);
  await openSkillPage(page, SKILL, "Parked");
  await more.click();
  await page.getByRole("menuitem", { name: "Turn on for every agent" }).click();

  await expect(toasts(page).getByText(`Turned on ${SKILL}`)).toBeVisible();
  await expect(copies).toHaveCount(2);
  for (const copy of await copies.all()) await expect(copy).toBeChecked();
  await openSkillsPage(page, "Skills", SKILL);
  await expect(skillRow(page, SKILL)).toHaveCount(1);
});

test("a skill opened from Activity and parked there shows as Parked when you go back", async ({
  page,
}) => {
  await openApp(page);
  await openSidebarPage(page, "Activity");
  const main = page.getByRole("main");
  await main
    .getByRole("button", { name: new RegExp(SKILL) })
    .first()
    .click();
  await page.getByRole("button", { name: "More actions", exact: true }).click();
  await page.getByRole("menuitem", { name: "Park for every agent" }).click();
  await expect(toasts(page).getByText(`Parked ${SKILL}`)).toBeVisible();

  await main.getByRole("button", { name: "Activity", exact: true }).click();

  await expect(main.getByText("Parked", { exact: true })).toBeVisible();
});
