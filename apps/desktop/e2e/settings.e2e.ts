import { expect, test, type Page } from "@playwright/test";
import { openApp, openSidebarPage } from "./app-harness";

test.beforeEach(async ({ page }) => {
  await openApp(page);
  await openSidebarPage(page, "Settings");
});

/** The agents Activity's "Filter by agent" menu offers, after All agents. */
async function activityAgentChoices(page: Page): Promise<string[]> {
  await openSidebarPage(page, "Activity");
  await page.getByRole("button", { name: "Filter by agent" }).click();
  const menu = page.getByRole("menu");
  await expect(menu.getByRole("menuitemradio", { name: /^All agents/ })).toBeVisible();
  const choices = await menu.getByRole("menuitemradio").allInnerTexts();
  await page.keyboard.press("Escape");
  return choices.slice(1).map((choice) => choice.replace(/[\d,]+$/, "").trim());
}

test("turning off Find projects for an agent takes it out of Activity's agent filter, and turning it on puts it back", async ({
  page,
}) => {
  const codex = page.getByRole("switch", { name: "Find projects in Codex history" });
  await expect(codex).toBeChecked();

  await codex.click();

  await expect(codex).not.toBeChecked();
  const without = await activityAgentChoices(page);
  expect(without).not.toContain("Codex");
  expect(without).toContain("Claude Code");

  await openSidebarPage(page, "Settings");
  await expect(codex).not.toBeChecked();
  await codex.click();
  await expect(codex).toBeChecked();
  expect(await activityAgentChoices(page)).toContain("Codex");
});

test("an agent picked in Activity's filter and then turned off under Find projects stays unpicked when it is turned on again", async ({
  page,
}) => {
  await openSidebarPage(page, "Activity");
  await page.getByRole("button", { name: "Filter by agent" }).click();
  await page.getByRole("menuitemradio", { name: /^Codex/ }).click();
  await page.keyboard.press("Escape");

  await openSidebarPage(page, "Settings");
  const codex = page.getByRole("switch", { name: "Find projects in Codex history" });
  await codex.click();
  await expect(codex).not.toBeChecked();
  await codex.click();
  await expect(codex).toBeChecked();

  await openSidebarPage(page, "Activity");
  await page.getByRole("button", { name: "Filter by agent" }).click();
  await expect(page.getByRole("menuitemradio", { name: /^All agents/ })).toBeChecked();
  await expect(page.getByRole("menuitemradio", { name: /^Codex/ })).not.toBeChecked();
});

test("send feedback with telemetry off and retry a failed send without losing the draft", async ({
  page,
}) => {
  const telemetry = page.getByRole("switch", { name: "Telemetry" });
  await telemetry.click();
  await expect(telemetry).not.toBeChecked();
  const write = page.getByRole("button", { name: "Write feedback" });
  await expect(write).toBeVisible();
  await write.click();
  const message = page.getByRole("textbox", { name: "Your feedback" });
  const send = page.getByRole("button", { name: "Send", exact: true });
  await expect(message).toBeFocused();
  await expect(send).toBeDisabled();
  const note = "I couldn't tell which skills were safe to park.";
  await message.fill(note);
  await message.press("Escape");
  await expect(write).toBeFocused();
  await write.click();
  await expect(message).toHaveValue(note);
  await page.evaluate(() => window.__harness!.holdFeedbackSends());
  await send.click();
  await expect(message).toBeDisabled();
  await expect(page.getByRole("button", { name: "Cancel" })).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(message).toBeDisabled();
  await page.evaluate(() => window.__harness!.releaseFeedbackSends());
  await expect(page.getByText("Feedback sent")).toBeVisible();
  await expect(write).toBeFocused();
  await expect(telemetry).not.toBeChecked();

  await write.click();
  await expect(message).toHaveValue("");
  const retry = "fail once: scan returned nothing";
  await message.fill(retry);
  await send.click();
  await expect(page.getByText("Couldn't send feedback")).toBeVisible();
  await expect(page.getByText("Feedback could not be delivered. Try again.")).toBeVisible();
  await expect(message).toHaveValue(retry);
  await send.click();
  await expect(write).toBeVisible();
  expect(await page.evaluate(() => window.__harness?.feedbackSends())).toEqual([
    note,
    retry,
    retry,
  ]);
});

test("the Telemetry switch keeps its new state after leaving Settings", async ({ page }) => {
  const telemetry = page.getByRole("switch", { name: "Telemetry" });
  // No saved choice: desktop shows the same default-on as the CLI and MCP.
  await expect(telemetry).toBeChecked();

  await telemetry.click();
  await expect(telemetry).not.toBeChecked();

  await openSidebarPage(page, "Activity");
  await openSidebarPage(page, "Settings");
  await expect(telemetry).not.toBeChecked();
});

test("pausing automatic app updates persists across Settings visits and keeps manual checks available", async ({
  page,
}) => {
  const automatic = page.getByRole("switch", { name: "Check for app updates automatically" });
  await expect(automatic).toBeChecked();
  await automatic.click();
  await expect(automatic).not.toBeChecked();
  await openSidebarPage(page, "Activity");
  await openSidebarPage(page, "Settings");
  await expect(automatic).not.toBeChecked();
  await expect(page.getByRole("status").filter({ hasText: "Not checked yet" })).toBeVisible();
  await page.getByRole("button", { name: "Check for updates", exact: true }).click();
  await expect(page.getByRole("status").filter({ hasText: "Up to date" })).toBeVisible();
});
