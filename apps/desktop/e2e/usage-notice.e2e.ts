// ============================================================================
// usage-notice - someone who turned telemetry on before it included usage
// counts is told once, and can turn it off from the notice.
// ============================================================================

import { expect, test } from "@playwright/test";
import { openSidebarPage } from "./app-harness";

test("turning telemetry off from the usage counts notice shows it off in Settings", async ({
  page,
}) => {
  await page.goto("/?usage-notice&returning=1");
  const turnOff = page.getByRole("button", { name: "Turn off", exact: true });
  await openSidebarPage(page, "Settings");
  const telemetry = page.getByRole("switch", { name: "Telemetry" });
  await expect(telemetry).toBeChecked();
  await turnOff.click();
  await expect(turnOff).toHaveCount(0);
  await expect(telemetry).not.toBeChecked();
});

test("a Telemetry choice in Settings closes the usage counts notice", async ({ page }) => {
  await page.goto("/?usage-notice&returning=1");
  const keepOn = page.getByRole("button", { name: "Keep on" });
  await expect(keepOn).toBeVisible();
  await openSidebarPage(page, "Settings");
  await page.getByRole("switch", { name: "Telemetry" }).click();
  await expect(keepOn).toHaveCount(0);
  await expect(page.getByRole("switch", { name: "Telemetry" })).not.toBeChecked();
});
