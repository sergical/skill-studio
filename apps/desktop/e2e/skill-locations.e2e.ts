import { expect, test } from "@playwright/test";
import { HARNESS_PROJECT } from "../src/dev/harness/skill-fixture";
import type { InstalledSkill, SkillException } from "@skill-studio/lib";
import { openApp, openSidebarPage, openSkillPage, shipInPlugins, toasts } from "./app-harness";

// Global Universal folder, a Claude Code link to it, and Codex and OpenCode copies of their own.
const SKILL = "test-flake-hunt";

test.beforeEach(async ({ page }) => {
  await openApp(page);
  await openSkillPage(page, SKILL);
});

test("Space on Codex's own copy turns it off in Codex's settings and keeps focus on its switch, and Space again turns it back on", async ({
  page,
}) => {
  const codex = page.getByRole("switch", { name: "Global · Codex copy" });
  const openCode = page.getByRole("switch", { name: "Global · OpenCode copy" });
  await codex.focus();

  await page.keyboard.press("Space");
  const dialog = page.getByRole("dialog", { name: `Turn off ${SKILL} for Codex?` });
  await expect(dialog).toContainText("Codex's settings");
  await dialog.getByRole("button", { name: "Turn off for Codex" }).click();
  await expect(dialog).toHaveCount(0);

  await expect(codex).not.toBeChecked();
  await expect(codex).toBeFocused();
  await expect(openCode).toBeChecked();
  await expect(page.getByRole("switch", { name: /Universal folder/ })).toBeChecked();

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

test("Turn off for Claude Code changes only Claude Code, its switch turns it back on, and Restore in Activity undoes a turn-off", async ({
  page,
}) => {
  const claude = page.getByRole("switch", { name: "Global · Claude Code" });
  const turnOff = async () => {
    await claude.click();
    const dialog = page.getByRole("dialog", { name: `Turn off ${SKILL} for Claude Code?` });
    await dialog.getByRole("button", { name: "Turn off for Claude Code" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(claude).not.toBeChecked();
  };

  await turnOff();
  await page.getByRole("button", { name: "Global", exact: true }).click();
  await expect(page.getByRole("switch", { name: /Universal folder/ })).toBeChecked();
  for (const agent of [
    "Codex copy",
    "OpenCode copy",
    "pi",
    "Grok Build Desktop",
    "Grok Build Terminal",
  ]) {
    await expect(page.getByRole("switch", { name: `Global · ${agent}` })).toBeChecked();
  }
  await claude.click();
  await expect(claude).toBeChecked();

  await turnOff();
  await openSidebarPage(page, "Activity");
  const history = page.getByRole("main");
  // The three switch notifications can cover Restore as the row scrolls into view.
  await toasts(page).getByRole("listitem").first().waitFor({ state: "detached" });
  await history.getByText("Turned off for Claude Code", { exact: true }).first().hover();
  await history.getByRole("button", { name: "Restore" }).first().click();
  const undone = toasts(page).getByRole("listitem").filter({ hasText: "on for Claude Code" });
  await expect(undone).toContainText("open sessions");
  await expect(history.getByText("Restored", { exact: true })).toBeVisible();

  await openSkillPage(page, SKILL);
  await expect(claude).toBeChecked();
});

test("Turn off for pi is one entry in pi's own settings, so the Universal folder stays and its switch turns it back on", async ({
  page,
}) => {
  await page.getByRole("button", { name: "Global", exact: true }).click();
  const pi = page.getByRole("switch", { name: "Global · pi" });
  await pi.click();
  const dialog = page.getByRole("dialog", { name: `Turn off ${SKILL} for pi?` });
  await dialog.getByRole("button", { name: "Turn off for pi" }).click();

  await expect(dialog).toHaveCount(0);
  await expect(pi).not.toBeChecked();
  await expect(toasts(page)).toContainText("/reload");
  await expect(page.getByRole("switch", { name: /Universal folder/ })).toBeChecked();
  await expect(page.getByRole("switch", { name: "Global · Claude Code" })).toBeChecked();

  await pi.click();
  await expect(pi).toBeChecked();
});

// Codex can hide one skill of a plugin; Claude Code can turn off only the whole plugin.
test("Codex has one switch for its plugin's skill and one for the Universal folder's of the same name, and Claude Code's plugin row has no switch", async ({
  page,
}) => {
  await shipInPlugins(page, SKILL);
  await page.getByRole("button", { name: "Global", exact: true }).click();
  const plugin = page.getByRole("switch", { name: "Global · Codex plugin" });
  const universal = page.getByRole("switch", { name: "Global · Codex", exact: true });
  const turnOff = async (row: typeof plugin) => {
    await row.click();
    const dialog = page.getByRole("dialog", { name: `Turn off ${SKILL} for Codex?` });
    await dialog.getByRole("button", { name: "Turn off for Codex" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(row).not.toBeChecked();
  };

  await turnOff(plugin);
  await expect(toasts(page)).toContainText(/\bplug\b/);
  await expect(universal).toBeChecked();
  await expect(page.getByRole("switch", { name: /Universal folder/ })).toBeChecked();
  await expect(page.getByRole("switch", { name: "Global · Claude Code plugin" })).toHaveCount(0);

  await plugin.click();
  await expect(plugin).toBeChecked();

  await turnOff(universal);
  await expect(plugin).toBeChecked();
});

test("Split from the Universal folder's menu gives each chosen agent its own copy and names the agents that still read one", async ({
  page,
}) => {
  await page.getByRole("button", { name: "More actions for Global" }).click();
  await page.getByRole("menuitem", { name: "Split into agent folders…" }).click();
  const dialog = page.getByRole("dialog", { name: `Split ${SKILL} into agent folders?` });
  const keep = ["Claude Code", "pi"];
  // Not chosen, but they read Claude Code's folder too.
  const readers = ["Grok Build Desktop", "Grok Build Terminal"];
  for (const agent of [
    "Claude Code",
    "Codex",
    "OpenCode",
    "pi",
    "Grok Build Desktop",
    "Grok Build Terminal",
  ]) {
    await dialog
      .getByRole("checkbox", { name: agent, exact: true })
      .setChecked(keep.includes(agent));
  }
  await expect(dialog).toContainText(
    "Agents you don't pick lose this skill, except Codex, OpenCode, Grok Build Desktop and Grok Build Terminal, which still read it in another folder.",
  );
  await dialog.getByRole("button", { name: "Split" }).click();

  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("switch", { name: /Universal folder/ })).toHaveCount(0);
  for (const agent of keep) {
    await expect(page.getByRole("switch", { name: `Global · ${agent} copy` })).toBeChecked();
  }
  for (const agent of readers) {
    await expect(
      page.getByRole("switch", { name: `Global · ${agent}`, exact: true }),
    ).toBeChecked();
  }
});

test("Turn off for a project copy asks first: Claude Code's stays, because other agents read it too, and pi's parks", async ({
  page,
}) => {
  await openSkillPage(page, "commit");
  await page.getByRole("button", { name: "More actions for Project · agent-studio" }).click();
  await page.getByRole("menuitem", { name: "Split into agent folders…" }).click();
  const split = page.getByRole("dialog", { name: "Split commit into agent folders?" });
  for (const box of await split.getByRole("checkbox").all()) await box.setChecked(false);
  for (const agent of ["Claude Code", "pi"]) {
    await split.getByRole("checkbox", { name: agent, exact: true }).setChecked(true);
  }
  await split.getByRole("button", { name: "Split" }).click();
  await expect(split).toHaveCount(0);

  const claude = page.getByRole("switch", { name: "Project · agent-studio · Claude Code copy" });
  await claude.click();
  const refused = page.getByRole("dialog", { name: "Turn off commit for Claude Code?" });
  await expect(refused).toContainText("also read the copy");
  await expect(refused.getByRole("button", { name: "Off everywhere" })).toBeVisible();
  await refused.getByRole("button", { name: "Cancel" }).click();
  await expect(claude).toBeChecked();

  const pi = page.getByRole("switch", { name: "Project · agent-studio · pi copy" });
  await pi.click();
  const confirm = page.getByRole("dialog", { name: "Turn off commit for pi?" });
  await confirm.getByRole("button", { name: "Turn off for pi" }).click();
  await expect(confirm).toHaveCount(0);
  await expect(pi).not.toBeChecked();
  await expect(claude).toBeChecked();
  await expect(toasts(page)).toContainText(/park.*pi copy/i);
  await expect(toasts(page)).toContainText("/reload");

  await pi.click();
  await expect(pi).toBeChecked();
  await expect(toasts(page)).toContainText(/pi copy.* on/i);

  await openSidebarPage(page, "Activity");
  const history = page.getByRole("main");
  // The notifications above name the pi copy too, and can cover Restore.
  await toasts(page).getByRole("listitem").first().waitFor({ state: "detached" });
  await history.getByText("Unparked", { exact: true }).first().hover();
  await history.getByRole("button", { name: "Restore" }).first().click();
  const undone = toasts(page)
    .getByRole("listitem")
    .filter({ hasText: /park.*pi copy/i });
  await expect(undone).toContainText("/reload");
});

test("a skill only in Claude Code's folder goes off and on for Grok Build Terminal, one of its readers", async ({
  page,
}) => {
  await openSkillPage(page, "internal-runbook");
  const grok = page.getByRole("switch", { name: "Global · Grok Build Terminal" });
  const claude = page.getByRole("switch", { name: "Global · Claude Code copy" });
  // Grok Build Desktop reads the folder too, but has no setting for one skill.
  await expect(page.getByRole("switch", { name: "Global · Grok Build Desktop" })).toBeDisabled();

  await grok.click();
  const dialog = page.getByRole("dialog", {
    name: "Turn off internal-runbook for Grok Build Terminal?",
  });
  await dialog.getByRole("button", { name: "Turn off for Grok Build Terminal" }).click();
  await expect(grok).not.toBeChecked();
  await expect(claude).toBeChecked();

  await grok.click();
  await expect(grok).toBeChecked();
});

test("A skill for every project names the repo where an agent has it off or on again and the settings file, and a repo whose settings cannot be read as not known", async ({
  page,
}) => {
  const lines = page.getByRole("list", { name: "Different in a project" }).getByRole("listitem");
  await expect(lines).toHaveCount(0);

  await page.getByRole("switch", { name: "Global · OpenCode copy" }).click();
  await page.getByRole("button", { name: "Turn off for OpenCode" }).click();
  await expect(page.getByRole("switch", { name: "Global · OpenCode copy" })).not.toBeChecked();
  const broken = HARNESS_PROJECT.replace("agent-studio", "acme-dashboard");
  const exceptions: SkillException[] = [
    {
      agent: "claude-code",
      project: HARNESS_PROJECT,
      on: false,
      file: `${HARNESS_PROJECT}/.claude/settings.local.json`,
    },
    {
      agent: "opencode",
      project: HARNESS_PROJECT,
      on: true,
      file: `${HARNESS_PROJECT}/opencode.json`,
    },
    {
      agent: "claude-code",
      project: broken,
      file: `${broken}/.claude/settings.json`,
      unread: true,
    },
  ];
  await page.evaluate(
    ([name, added]) =>
      window.__harness?.updateSkill(name, (skill: InstalledSkill) => ({
        ...skill,
        exceptions: added,
      })),
    [SKILL, exceptions] as const,
  );

  await expect(lines).toHaveCount(3);
  await expect(lines.nth(0)).toContainText("Claude Code does not load it in agent-studio");
  await expect(lines.nth(0)).toContainText("agent-studio/.claude/settings.local.json");
  await expect(lines.nth(1)).toContainText("OpenCode still loads it in agent-studio");
  await expect(lines.nth(2)).toContainText("does not know whether Claude Code loads it");
  await expect(page.getByRole("switch", { name: "Global · Claude Code" })).toBeChecked();
});
