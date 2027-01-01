import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { continueToHome, openApp, openFirstRun } from "./app-harness";

/** Home's agent tiles; each opens that agent's What it sees. */
const homeAgents = (page: Page) =>
  page
    .getByRole("region", { name: "Your skills at a glance" })
    .getByRole("list", { name: "Agents" });

test("a larger budget marks the skills that gain a description and gives the setting to paste", async ({
  page,
}) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button", { name: "Agents" }).click();
  await page.getByText("Every skill", { exact: true }).click();
  const rows = page.getByRole("list", { name: "Skill list" }).getByRole("listitem");
  await expect(rows.first()).toBeVisible();
  const nameOnly = rows.filter({ hasText: "Name only" }).first();
  await expect(nameOnly).toBeVisible();
  const name = await nameOnly.getAttribute("aria-label");
  if (!name) throw new Error("Missing skill name");
  await page.getByText("Preview a different budget", { exact: true }).click();
  const budget = page.getByRole("textbox", {
    name: "Try a budget, in percent of the context window",
  });
  await budget.fill("2");
  await budget.press("Enter");
  await expect(page.getByText(/\d+ more fit in full/)).toBeVisible();

  await page.getByRole("button", { name: "Show only changes" }).click();
  await page.getByRole("textbox", { name: "Find an entry" }).fill(name);
  const changed = rows.and(page.getByLabel(name, { exact: true }));
  await expect(changed).toContainText("Name only");
  await expect(changed).toContainText("Full description");

  const setting = page.getByRole("region", { name: "Setting to paste" });
  await expect(setting).toContainText('"skillListingBudgetFraction": 0.02');
  await expect(setting).toContainText("chezmoi apply");
});

test("the Codex listing gives its tier and the budget that is left, with and without descriptions", async ({
  page,
}) => {
  const tier = page.getByRole("region", { name: "Skill list tier" });
  const openCodexTier = async (path: string) => {
    await openApp(page, path);
    await homeAgents(page)
      .getByRole("button", { name: /^Codex/ })
      .click();
    await expect(page.getByRole("combobox", { name: "Agent" })).toContainText("Codex");
    await page.getByText("How the estimate was calculated", { exact: true }).click();
  };
  await openCodexTier("/");
  await expect(tier).toContainText("Lists names and paths, not descriptions");
  await expect(tier.getByText(/Every skill fits, and [\d,]+ tokens are left/)).toBeVisible();

  // Codex before 0.176 lists descriptions.
  await openCodexTier("/?codex-describes");
  await expect(tier).toContainText("Descriptions are shortened");
  await expect(tier.getByText(/Names and paths only/)).toBeVisible();
  await expect(page.getByText(/tokens are left before Codex drops all descriptions/)).toBeVisible();
});

test("a Grok Build-only setup can follow a scanned skill from Home and back", async ({ page }) => {
  test.slow();
  await openFirstRun(page);
  const grok = page.getByRole("checkbox", { name: "Grok Build", exact: true });
  await grok.waitFor();
  await expect(grok).toBeChecked();
  const others = page.getByRole("checkbox", { name: /^(?!Grok Build$).+/, checked: true });
  for (let count = await others.count(); count > 0; count--) {
    await others.first().press("Space");
    await expect(others).toHaveCount(count - 1);
  }
  await continueToHome(page);
  const agents = homeAgents(page);
  // One choice keeps both Grok Build apps, which read different folders.
  await expect(agents.getByRole("button")).toHaveCount(2);
  await agents.getByRole("button", { name: /^Grok Build Desktop/ }).click();
  const agent = page.getByRole("combobox", { name: "Agent", exact: true });
  await expect(agent).toContainText("Grok Build Desktop");
  await page.getByText("How Grok Build Desktop lists skills", { exact: true }).click();
  await expect(
    page.getByRole("link", { name: "Grok Build Desktop documentation" }),
  ).toHaveAttribute("href", "https://cursor.com/docs/skills");
  await page.getByRole("textbox", { name: "Find an entry" }).fill("code-review");
  await page
    .getByRole("list", { name: "Skill list", exact: true })
    .getByRole("button", { name: "code-review", exact: true })
    .click();
  const preview = page.getByRole("list", { name: "Agents" });
  await expect(preview.getByRole("button", { name: /^Grok Build Desktop/ })).toHaveAttribute(
    "aria-expanded",
    "true",
  );
  await expect(preview).toContainText(".agents/skills/code-review");
  await expect(preview).not.toContainText("Full description");
  await page.getByRole("button", { name: "Agents", exact: true }).last().click();
  await expect(agent).toContainText("Grok Build Desktop");
  await page.getByRole("tab", { name: "What it used" }).click();
  await expect(agent).toContainText("Grok Build Desktop");
  await page.getByRole("button", { name: "See what Grok Build Desktop sees" }).click();
  await expect(page.getByRole("textbox", { name: "Find an entry" })).toBeVisible();
});

test("an agent comparison shows the source of the skills behind a difference", async ({ page }) => {
  await openApp(page);
  await homeAgents(page)
    .getByRole("button", { name: /^Grok Build Desktop/ })
    .click();
  await page.getByText("Compare with another agent", { exact: true }).click();
  await page.getByRole("combobox", { name: "Compare with" }).click();
  await page.getByRole("option", { name: "Codex", exact: true }).click();
  await page.getByText(/\d+ skills? only in Codex/).click();
  const extra = page.getByRole("listitem").filter({ hasText: "skill-installer" });
  await expect(extra).toContainText("Session record");
  await expect(extra).toContainText(".codex/skills/.system/skill-installer");
});

test("save and remove a personal Codex budget from the agent's settings", async ({ page }) => {
  await openApp(page);
  await homeAgents(page)
    .getByRole("button", { name: /^Codex/ })
    .click();
  const settings = page.getByRole("region", { name: "Codex settings", exact: true });
  await settings.getByRole("button", { name: "Edit Skill list budget" }).click();
  await settings.getByRole("textbox", { name: "Tokens" }).fill("6300");
  await settings.getByRole("button", { name: "Save", exact: true }).click();
  await expect(settings).toContainText("6,300 tokens configured");
  await settings.getByRole("button", { name: "Edit Skill list budget" }).click();
  await settings.getByRole("button", { name: "Remove override" }).click();
  await expect(settings).toContainText("Default");
});

test("read the skill guidance saved for an OpenCode session", async ({ page }) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button", { name: "Agents" }).click();
  await page.getByRole("tab", { name: "What it used" }).click();
  await page.getByRole("combobox", { name: "Agent" }).click();
  await page.getByRole("option", { name: "OpenCode", exact: true }).click();
  await page.getByText("app · plan", { exact: true }).click();
  await page.getByText(/Skill list in this session · 1 skill/).click();
  const skill = page.getByRole("list", { name: "Recorded skills" }).getByRole("listitem");
  await expect(skill).toContainText("web-design-guidelines");
  await expect(skill).toContainText("Review UI code for Web Interface Guidelines compliance.");
});

test("switching agent tabs from the keyboard keeps focus on the tabs and keeps the agent", async ({
  page,
}) => {
  await openApp(page);
  await page.getByRole("navigation").getByRole("button", { name: "Agents" }).click();
  const agent = page.getByRole("combobox", { name: "Agent" });
  await agent.click();
  await page.getByRole("option", { name: "Grok Build Desktop", exact: true }).click();
  await page.getByRole("tab", { name: "What it sees" }).focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Enter");
  const used = page.getByRole("tab", { name: "What it used" });
  await expect(used).toHaveAttribute("aria-selected", "true");
  await expect(used).toBeFocused();
  await expect(agent).toContainText("Grok Build Desktop");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("Enter");
  const sees = page.getByRole("tab", { name: "What it sees" });
  await expect(sees).toHaveAttribute("aria-selected", "true");
  await expect(sees).toBeFocused();
  await expect(agent).toContainText("Grok Build Desktop");
});
