import { expect, test } from "@playwright/test";
import { openApp, openSidebarPage, openSkillPage, toasts } from "./app-harness";

test("picking an editor in Settings keeps the choice and Open in editor stays available", async ({
  page,
}) => {
  await openApp(page);
  await openSidebarPage(page, "Settings");
  const group = page.getByRole("radiogroup", { name: "Open in editor" });
  await expect(group).toBeVisible();
  // Radio inputs are sr-only; users click the label row.
  const vscodeRow = group.locator("label").filter({ hasText: "Visual Studio Code" });
  await vscodeRow.scrollIntoViewIfNeeded();
  await vscodeRow.click();
  await expect(group.getByRole("radio", { name: /Visual Studio Code/ })).toBeChecked();

  await openSidebarPage(page, "Home");
  await openSidebarPage(page, "Settings");
  await expect(group.getByRole("radio", { name: /Visual Studio Code/ })).toBeChecked();

  const selected = await page.evaluate(async () => {
    return window.__TAURI_INTERNALS__.invoke("get_editor_choices");
  });
  expect(selected).toMatchObject({ selected: "Visual Studio Code" });

  await openSkillPage(page, "commit");
  await page.getByRole("button", { name: "More actions", exact: true }).click();
  const open = page.getByRole("menuitem", { name: "Open in editor" });
  await expect(open).toBeEnabled();
  await open.click();
  await expect(toasts(page).getByText("Couldn't open in editor")).toHaveCount(0);
  await expect(page.locator("body")).not.toContainText(/NaN|undefined/);
});
