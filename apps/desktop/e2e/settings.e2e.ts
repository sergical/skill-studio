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

test("feedback locks the draft while sending, keeps it after a failure, and retries the same report", async ({
  page,
}) => {
  await page.getByRole("switch", { name: "Telemetry" }).click();
  await page.evaluate(() => window.__harness?.setLatency(1500));

  await page.getByRole("button", { name: "Send feedback" }).click();
  await page.getByLabel("What you were doing").fill("Scanning my skills");
  await page.getByRole("combobox", { name: "Kind" }).click();
  await page.getByRole("option", { name: "Broken" }).click();
  await page.getByRole("combobox", { name: "Impact" }).click();
  await page.getByRole("option", { name: "Blocked" }).click();
  await page.getByLabel("What happened").fill("Scan returned nothing and I expected the list.");

  const form = page.locator("form");
  await form.getByRole("button", { name: "Send feedback" }).click();
  await expect(page.getByLabel("What you were doing")).toBeDisabled();
  await expect(page.getByLabel("What happened")).toBeDisabled();
  await expect(form.getByRole("button", { name: "Cancel" })).toBeDisabled();
  await expect(page.getByLabel("What you were doing")).toHaveValue("Scanning my skills");
  await page.keyboard.press("Escape");
  await expect(page.getByLabel("What you were doing")).toBeVisible();
  await expect(page.getByLabel("What you were doing")).toBeDisabled();
  await expect(page.getByText("Feedback sent")).toBeVisible();
  await expect(page.getByLabel("What you were doing")).toHaveCount(0);

  await page.evaluate(() => window.__harness?.setLatency(0));
  await page.getByRole("button", { name: "Send feedback" }).click();
  await page.getByLabel("What you were doing").fill("Scanning my skills");
  await page.getByRole("combobox", { name: "Kind" }).click();
  await page.getByRole("option", { name: "Broken" }).click();
  await page.getByRole("combobox", { name: "Impact" }).click();
  await page.getByRole("option", { name: "Blocked" }).click();
  await page.getByLabel("What happened").fill("fail once: scan returned nothing");

  await form.getByRole("button", { name: "Send feedback" }).click();
  await expect(page.getByText("Couldn't send feedback")).toBeVisible();
  await expect(page.getByText("Feedback could not be delivered. Try again.")).toBeVisible();
  await expect(page.getByLabel("What you were doing")).toHaveValue("Scanning my skills");
  await expect(page.getByLabel("What happened")).toHaveValue("fail once: scan returned nothing");

  await form.getByRole("button", { name: "Send feedback" }).click();
  await expect(page.getByText("Feedback sent")).toBeVisible();
  await expect(page.getByLabel("What you were doing")).toHaveCount(0);

  const sends = await page.evaluate(() => window.__harness?.feedbackSends() ?? []);
  expect(sends).toEqual([
    {
      task: "Scanning my skills",
      kind: "broken",
      impact: "blocked",
      description: "Scan returned nothing and I expected the list.",
      tool: null,
    },
    {
      task: "Scanning my skills",
      kind: "broken",
      impact: "blocked",
      description: "fail once: scan returned nothing",
      tool: null,
    },
    {
      task: "Scanning my skills",
      kind: "broken",
      impact: "blocked",
      description: "fail once: scan returned nothing",
      tool: null,
    },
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
