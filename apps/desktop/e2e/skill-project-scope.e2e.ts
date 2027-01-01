import { expect, test } from "@playwright/test";
import { deployment, HARNESS_HOME, HARNESS_PROJECT } from "../src/dev/harness/skill-fixture";
import { openApp, openSkillPage, openSkillsPage, skillRow } from "./app-harness";

test("Claude Code links open the project's Universal copy and fork the global copy in Global scope", async ({
  page,
}) => {
  await openApp(page);
  // The scanner visits the Claude Code root before the Universal folder in each scope.
  await page.evaluate(() =>
    window.__harness!.updateSkill("commit", (skill) => ({
      ...skill,
      deployments: [...skill.deployments].sort(
        (a, b) => Number(b.is_symlink) - Number(a.is_symlink),
      ),
    })),
  );
  await openSkillsPage(page, "Skills", "commit");
  await page.getByRole("button", { name: /^Project:/ }).click();
  await page.getByRole("menuitemradio", { name: /^agent-studio/ }).click();
  await page.getByRole("button", { name: /^Filter,/ }).click();
  await page.getByRole("menuitemradio", { name: "Claude Code" }).click();
  await skillRow(page, "commit").getByText("commit", { exact: true }).click();

  const selectedCopy = page.getByRole("combobox", { name: "Copy to show and edit" });
  await expect(selectedCopy).toContainText("agent-studio · Universal folder");
  await page.keyboard.press("Escape");
  await page.getByRole("group", { name: "Scope" }).getByText("Global", { exact: true }).click();
  await page.getByRole("button", { name: /^Filter,/ }).click();
  await page.getByRole("menuitemradio", { name: "Any agent" }).click();
  await skillRow(page, "commit").getByText("commit", { exact: true }).click();
  await expect(selectedCopy).toContainText("Global · Universal folder");
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "SKILL.md" });
  await editor.fill(`${await editor.inputValue()}\nReview the staged changes first.\n`);
  await page.getByRole("button", { name: "Fork and save" }).click();
  await expect(page.getByText("Review the staged changes first.", { exact: true })).toBeVisible();
});

test("an edit of a skills.sh skill that is only in a repo is saved", async ({ page }) => {
  await openApp(page);
  await page.evaluate(() =>
    window.__harness!.updateSkill("commit", (skill) => ({
      ...skill,
      source_kind: "skills-sh",
      deployments: skill.deployments
        .filter((copy) => copy.scope === "project")
        .map((copy) => ({ ...copy, owner_kind: "skills-sh" as const })),
    })),
  );
  await openSkillPage(page, "commit");
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "SKILL.md" });
  await editor.fill(`${await editor.inputValue()}\nReview the staged changes first.\n`);
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Review the staged changes first.", { exact: true })).toBeVisible();
});

test("a project's client filter, coverage and open file use that project's copies and its global copies", async ({
  page,
}) => {
  await openApp(page);
  const name = "internal-runbook";
  const otherProject = `${HARNESS_HOME}/src/acme-dashboard`;
  const copies = [
    deployment({
      agent: "Claude Code",
      scope: "project",
      project_path: otherProject,
      path: `${otherProject}/.claude/skills/${name}`,
    }),
    deployment({
      agent: "Codex",
      scope: "project",
      project_path: HARNESS_PROJECT,
      path: `${HARNESS_PROJECT}/.codex/skills/${name}`,
    }),
    deployment({ agent: "pi", scope: "global", path: `${HARNESS_HOME}/.pi/agent/skills/${name}` }),
  ];
  await page.evaluate(
    ([name, copies]) =>
      window.__harness!.updateSkill(name, (skill) => ({ ...skill, deployments: copies })),
    [name, copies] as const,
  );
  await openSkillsPage(page, "Skills", name);
  await page.getByRole("button", { name: /^Project:/ }).click();
  await page.getByRole("menuitemradio", { name: /^agent-studio/ }).click();
  await page.getByRole("button", { name: /^Filter,/ }).click();
  await page.getByRole("menuitemradio", { name: "Claude Code" }).click();
  await expect(skillRow(page, name)).toHaveCount(0);

  await page.getByRole("button", { name: /^Filter,/ }).click();
  await page.getByRole("menuitemradio", { name: "pi", exact: true }).click();
  await skillRow(page, name).getByText(name, { exact: true }).click();
  const selectedCopy = page.getByRole("combobox", { name: "Copy to show and edit" });
  await expect(selectedCopy).toContainText("Global · pi");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Coverage matrix view" }).click();
  const row = page
    .getByRole("row")
    .filter({ has: page.getByRole("button", { name, exact: true }) });
  const claudeColumn = await page
    .getByRole("columnheader", { name: "Claude Code" })
    .evaluate((header) => header.closest("th")!.cellIndex);
  await expect(
    row.getByRole("cell").nth(claudeColumn).getByRole("img", { name: "Not deployed" }),
  ).toBeVisible();
  await row.getByRole("button", { name, exact: true }).click();
  await expect(selectedCopy).toContainText("Global · pi");
});
