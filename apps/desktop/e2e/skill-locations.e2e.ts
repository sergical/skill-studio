import { expect, test } from "@playwright/test";
import { openApp, openSidebarPage, openSkillPage } from "./app-harness";

// Global Universal folder, a Claude Code link to it, and Codex and OpenCode copies of their own.
const SKILL = "test-flake-hunt";

test.beforeEach(async ({ page }) => {
  await openApp(page);
  await openSkillPage(page, SKILL);
});

test("Space on an agent's own copy parks it and keeps focus on its switch as the row moves, and Space again turns it back on", async ({
  page,
}) => {
  const codex = page.getByRole("switch", { name: "Global · Codex copy" });
  const openCode = page.getByRole("switch", { name: "Global · OpenCode copy" });
  await codex.focus();

  await page.keyboard.press("Space");

  await expect(codex).not.toBeChecked();
  await expect(codex).toBeFocused();
  await expect(openCode).toBeChecked();

  await page.keyboard.press("Space");

  await expect(codex).toBeChecked();
  await expect(codex).toBeFocused();
});

test("Cancel on Turn off for an agent that reads the Universal folder leaves its switch on and enabled", async ({
  page,
}) => {
  const claude = page.getByRole("switch", { name: "Global · Claude Code" });
  await claude.focus();

  await page.keyboard.press("Space");
  const dialog = page.getByRole("dialog", { name: `Turn off ${SKILL} for Claude Code?` });
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();

  await expect(dialog).toHaveCount(0);
  await expect(claude).toBeChecked();
  await expect(claude).toBeEnabled();
});

test("Turn off for Claude Code turns off only its switch, keeps the other agents on, and Restore in Activity turns it back on", async ({
  page,
}) => {
  await page.getByRole("switch", { name: "Global · Claude Code" }).click();
  const dialog = page.getByRole("dialog", { name: `Turn off ${SKILL} for Claude Code?` });
  await dialog.getByRole("button", { name: "Turn off for Claude Code" }).click();

  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("switch", { name: /^Global · Claude Code/ })).not.toBeChecked();
  // Codex and OpenCode had their own copies; the other readers now have one each.
  for (const agent of ["Codex", "OpenCode", "pi", "Cursor", "Grok Build"]) {
    await expect(page.getByRole("switch", { name: `Global · ${agent} copy` })).toBeChecked();
  }

  await openSidebarPage(page, "Activity");
  const history = page.getByRole("main");
  const turnedOff = history.getByText("Turned off for Claude Code", { exact: true });
  // A History row shows Restore while the pointer is on the row.
  await turnedOff.hover();
  await history.getByRole("button", { name: "Restore" }).click();
  await expect(history.getByRole("button", { name: "Restore" })).toHaveCount(0);

  await openSkillPage(page, SKILL);
  await expect(page.getByRole("switch", { name: "Global · Claude Code" })).toBeChecked();
  await expect(page.getByRole("switch", { name: /Universal folder/ })).toBeChecked();
});

test("Split from the Universal folder's menu gives each chosen agent its own copy and leaves no shared copy", async ({
  page,
}) => {
  await page.getByRole("button", { name: "More actions for Global" }).click();
  await page.getByRole("menuitem", { name: "Split into agent folders…" }).click();
  const dialog = page.getByRole("dialog", { name: `Split ${SKILL} into agent folders?` });
  const keep = ["Claude Code", "pi"];
  const drop = ["Cursor", "Grok Build"];
  for (const agent of ["Claude Code", "Codex", "OpenCode", "pi", "Cursor", "Grok Build"]) {
    await dialog
      .getByRole("checkbox", { name: agent, exact: true })
      .setChecked(keep.includes(agent));
  }
  await dialog.getByRole("button", { name: "Split" }).click();

  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("switch", { name: /Universal folder/ })).toHaveCount(0);
  for (const agent of keep) {
    await expect(page.getByRole("switch", { name: `Global · ${agent} copy` })).toBeChecked();
  }
  for (const agent of drop) {
    await expect(page.getByRole("switch", { name: new RegExp(`^Global · ${agent}`) })).toHaveCount(
      0,
    );
  }
});
