import { expect, test } from "@playwright/test";
import { deployment, HARNESS_HOME, HARNESS_PROJECT } from "../src/dev/harness/skill-fixture";
import { openApp, openSkillsPage, skillRow } from "./app-harness";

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
  const start = Date.now();
  await page.getByRole("button", { name: "Fork and save" }).click();
  await expect(page.getByText("Review the staged changes first.", { exact: true })).toBeVisible();
  console.log("Fork and save milliseconds", Date.now() - start);
});
