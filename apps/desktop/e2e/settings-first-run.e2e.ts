import { expect, test } from "@playwright/test";
import { continueToHome, openFirstRun, openSidebarPage } from "./app-harness";

test("an agent left out at first run is off in Settings and gets no Find projects switch", async ({
  page,
}) => {
  await openFirstRun(page);
  const grok = page.getByRole("checkbox", { name: "Grok Build", exact: true });
  await expect(grok).toBeChecked();
  await grok.press("Space");
  await expect(grok).not.toBeChecked();
  await continueToHome(page);

  await openSidebarPage(page, "Settings");
  await expect(
    page.getByRole("switch", { name: "Show Grok Build Desktop skills" }),
  ).not.toBeChecked();
  await expect(
    page.getByRole("switch", { name: "Show Grok Build Terminal skills" }),
  ).not.toBeChecked();
  await expect(
    page.getByRole("switch", { name: "Find projects in Claude Code history" }),
  ).toBeVisible();
  await expect(
    page.getByRole("switch", { name: "Find projects in Grok Build Desktop history" }),
  ).toHaveCount(0);
});
