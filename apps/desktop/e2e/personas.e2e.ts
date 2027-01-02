import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";
import { PERSONAS } from "../src/dev/harness/personas";

// Empty Home only: no Ask an agent menu, because nothing needs the user. Prompt-line copy tables for other personas are covered by
// home-glance.e2e.ts outcomes, not by asserting expectTop strings.
for (const [id, persona] of Object.entries(PERSONAS)) {
  if (persona.expectTop !== null) continue;
  test(`Home offers no agent prompt for ${persona.label}`, async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await openApp(page, `/?persona=${id}`);
    const home = page.getByRole("region", { name: /Your skills at a glance|No skills yet/ });
    await expect(home).toBeVisible();
    await expect(home.getByRole("button", { name: "Ask an agent" })).toHaveCount(0);
    await expect(page.locator("body")).not.toContainText(/NaN|undefined|Infinity/);
    expect(errors).toEqual([]);
  });
}
