import { expect, test } from "@playwright/test";
import { openApp, openSidebarPage, openSkillsPage, setLatency, skillRow } from "./app-harness";

test("list one server on request and retry after it comes back online", async ({ page }) => {
  await openApp(page);
  await openSidebarPage(page, "Settings");
  await page.getByRole("textbox", { name: "Server name" }).fill("My server");
  await page.getByRole("textbox", { name: "Loopback HTTP URL" }).fill("http://127.0.0.1:8000/mcp");
  expect(await page.evaluate(() => window.__harness?.catalogRequests())).toBe(0);

  const rows = page.getByRole("list", { name: "Skills from My server" });
  const list = page.getByRole("button", { name: "List skills" });
  await list.click();
  await expect(rows.getByText("served-check", { exact: true })).toBeVisible();
  await expect(rows.getByText("served-notes", { exact: true })).toBeVisible();

  await page.evaluate(() => window.__harness?.setCatalogOnline(false));
  await setLatency(page, 350);
  const address = page.getByRole("textbox", { name: "Loopback HTTP URL" });
  await address.press("Enter");
  await expect(page.getByText("Reading skills from My server…")).toBeVisible();
  await expect(rows).toHaveCount(0);
  await expect(page.getByRole("alert")).toContainText("Connection refused");
  await expect(address).toBeFocused();

  await page.evaluate(() => window.__harness?.setCatalogOnline(true));
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(rows.getByText("Description of served-check")).toBeVisible();

  await openSkillsPage(page, "Skills", "served-check");
  await expect(skillRow(page, "served-check")).toHaveCount(0);
  await page.getByRole("textbox", { name: "Filter skills" }).fill("commit");
  await expect(skillRow(page, "commit")).toBeVisible();
});
