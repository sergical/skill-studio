import { expect, test } from "@playwright/test";
import { openSidebarPage } from "./app-harness";

test("an agent left out at first run is off in Settings and gets no Find projects switch", async ({
  page,
}) => {
  // Keep the welcome shader still while we change the agent selection on a busy CI runner.
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const cursor = page.getByRole("checkbox", { name: "Grok Build Desktop", exact: true });
  await expect(cursor).toBeChecked();
  const terminal = page.getByRole("checkbox", { name: "Grok Build Terminal", exact: true });
  await expect(terminal).toBeChecked();
  await cursor.press("Space");
  await expect(cursor).not.toBeChecked();
  await expect(terminal).toBeChecked();
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "Home" })).toBeVisible();

  await openSidebarPage(page, "Settings");
  await expect(
    page.getByRole("switch", { name: "Show Grok Build Desktop skills" }),
  ).not.toBeChecked();
  await expect(page.getByRole("switch", { name: "Show Grok Build Terminal skills" })).toBeChecked();
  await expect(
    page.getByRole("switch", { name: "Find projects in Claude Code history" }),
  ).toBeVisible();
  await expect(
    page.getByRole("switch", { name: "Find projects in Grok Build Desktop history" }),
  ).toHaveCount(0);
});
