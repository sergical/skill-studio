import { expect, test, type Locator, type Page } from "@playwright/test";
import { openApp, openSkillsPage, skillPageTitle, skillRow } from "./app-harness";

// The harness lists one skill, frontend-design, for any repository but getsentry/skills.
const REPO = "acme/agent-skills";
const SKILL = "frontend-design";
// The harness refuses to list this one, as the app does for a source on the reported list.
const REPORTED_REPO = "reported-example/skills";

/** Opens Add skill and fills in an add, by `method`, from a repository the user has not trusted. */
async function startUntrustedAdd(page: Page, method = "dotagents"): Promise<Locator> {
  await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
  const sheet = page.getByRole("dialog", { name: "Add skill" });
  await sheet.getByRole("textbox", { name: "Source" }).fill(REPO);
  await sheet
    .getByRole("group", { name: "Install method" })
    .getByRole("button", { name: method, exact: true })
    .click();
  await sheet.getByRole("button", { name: "Add skill", exact: true }).click();
  await expect(sheet.getByRole("button", { name: "Trust repository and retry" })).toBeVisible();
  await expect(sheet.getByText(REPO, { exact: true })).toBeVisible();
  return sheet;
}

test.beforeEach(async ({ page }) => {
  await openApp(page);
});

for (const method of ["dotagents", "skills.sh", "Copy"]) {
  test(`adding by ${method} from an untrusted repository asks for trust first, and Trust repository and retry installs the skill`, async ({
    page,
  }) => {
    const sheet = await startUntrustedAdd(page, method);

    await sheet.getByRole("button", { name: "Trust repository and retry" }).click();

    await expect(sheet).toHaveCount(0);
    await expect(skillPageTitle(page, SKILL)).toBeVisible();
    await openSkillsPage(page, "Skills", SKILL);
    await expect(skillRow(page, SKILL)).toHaveCount(1);
  });
}

// The harness keeps this skill in skills/sentry-setup, a folder neither source names.
for (const source of [
  "https://skills.sh/getsentry/skills/sentry-setup",
  "getsentry/skills@sentry-setup",
]) {
  test(`${source} lists its repository and ticks only the skill it names`, async ({ page }) => {
    await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
    const sheet = page.getByRole("dialog", { name: "Add skill" });
    await sheet.getByRole("textbox", { name: "Source" }).fill(source);

    await expect(sheet.getByRole("checkbox", { name: /sentry-setup/ })).toBeChecked();
    await expect(sheet.getByRole("checkbox", { name: /sentry-review/ })).not.toBeChecked();
    await expect(sheet.getByRole("button", { name: "Add skill", exact: true })).toBeEnabled();
  });
}

test("Close on the trust prompt installs nothing", async ({ page }) => {
  const sheet = await startUntrustedAdd(page);

  // The footer's Close comes before the sheet's own close button.
  await sheet.getByRole("button", { name: "Close", exact: true }).first().click();

  await expect(sheet).toHaveCount(0);
  await openSkillsPage(page, "Skills", SKILL);
  await expect(page.getByRole("textbox", { name: "Filter skills" })).toHaveValue(SKILL);
  await expect(skillRow(page, SKILL)).toHaveCount(0);
});

test("a source reported for malware shows a warning and cannot be added", async ({ page }) => {
  await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
  const sheet = page.getByRole("dialog", { name: "Add skill" });
  await sheet.getByRole("textbox", { name: "Source" }).fill(REPORTED_REPO);

  await expect(sheet.getByRole("alert")).toBeVisible();
  await expect(sheet.getByRole("button", { name: "Add skill", exact: true })).toBeDisabled();
  await expect(sheet.getByRole("button", { name: "Retry" })).toHaveCount(0);
});

test("pasting a SKILL.md adds a new skill and opens its page", async ({ page }) => {
  await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
  const sheet = page.getByRole("dialog", { name: "Add skill" });
  await sheet.getByRole("tab", { name: "Paste" }).click();

  await sheet
    .getByRole("textbox", { name: "SKILL.md" })
    .fill(
      "---\nname: pasted-review\ndescription: Reviews a diff before it ships.\n---\n\nRead the diff.\n",
    );
  await sheet.getByRole("button", { name: "Add skill", exact: true }).click();

  await expect(sheet).toHaveCount(0);
  await expect(skillPageTitle(page, "pasted-review")).toBeVisible();
  await openSkillsPage(page, "Skills", "pasted-review");
  await expect(skillRow(page, "pasted-review")).toHaveCount(1);
});

test("clicking the Universal row switches to a Copy for each agent's own folder", async ({
  page,
}) => {
  await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
  const sheet = page.getByRole("dialog", { name: "Add skill" });
  await sheet.getByRole("textbox", { name: "Source" }).fill(`${REPO}/${SKILL}`);
  await expect(sheet.getByRole("button", { name: "Add skill", exact: true })).toBeEnabled();
  const universal = sheet.getByRole("checkbox", { name: "Install for Universal" });
  // Agents that read the shared folder are not separate choices while Universal is ticked.
  await expect(sheet.getByRole("checkbox", { name: "Install for Codex" })).toHaveCount(0);

  await sheet.getByText("Universal", { exact: true }).click();

  await expect(universal).not.toBeChecked();
  await expect(
    sheet.getByRole("group", { name: "Install method" }).getByRole("button", { name: "Copy" }),
  ).toHaveAttribute("aria-pressed", "true");
  await expect(sheet.getByRole("checkbox", { name: "Install for Codex" })).not.toBeChecked();
});

test("Add skill on a Grok Build-only machine offers Grok Build and never Claude Code", async ({
  page,
}) => {
  await openApp(page, "/?persona=grok-only");
  await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
  const sheet = page.getByRole("dialog", { name: "Add skill" });
  await sheet.getByRole("textbox", { name: "Source" }).fill(`${REPO}/${SKILL}`);
  await expect(sheet.getByRole("checkbox", { name: "Install for Universal" })).toBeChecked();
  await expect(sheet.getByRole("checkbox", { name: "Install for Claude Code" })).toHaveCount(0);

  await sheet.getByText("Universal", { exact: true }).click();

  await expect(
    sheet.getByRole("checkbox", { name: "Install for Grok Build Terminal" }),
  ).toBeVisible();
  await expect(sheet.getByRole("checkbox", { name: "Install for Claude Code" })).toHaveCount(0);
});

test("a GitHub add where every skill fails shows the skill's reason", async ({ page }) => {
  await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
  const sheet = page.getByRole("dialog", { name: "Add skill" });
  // The harness fails every skill of this repository: the folder already holds a copy.
  await sheet.getByRole("textbox", { name: "Source" }).fill("taken-example/skills");

  await sheet.getByRole("button", { name: "Add skill", exact: true }).click();
  // The repository is new to the user, so the add asks for trust before it runs.
  await sheet.getByRole("button", { name: "Trust repository and retry" }).click();

  await expect(sheet.getByRole("alert")).toContainText(`~/.agents/skills/${SKILL}`);
});
