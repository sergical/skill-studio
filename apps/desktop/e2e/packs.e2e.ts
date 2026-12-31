import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import type { PackReport } from "@skill-studio/lib";
import { catchClipboard, copiedText, openApp } from "./app-harness";

test.beforeEach(async ({ page }) => {
  await catchClipboard(page);
  await openApp(page);
  await page.getByRole("navigation").getByRole("button", { name: "Packs" }).click();
  await expect(page.getByRole("heading", { name: "Packs", level: 1 })).toBeVisible();
});

const packRow = (page: Page, source: string) =>
  page.getByRole("main").getByRole("listitem", { name: source, exact: true });

test("updating a pack shows the plan first, and Confirm runs it and shows what each step did", async ({
  page,
}) => {
  await packRow(page, "getsentry/skills").getByRole("button", { name: "Update" }).click();

  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("heading", { name: "Update getsentry/skills?" })).toBeVisible();
  await expect(dialog.getByRole("status")).toHaveText(/^\d+ to update$/);
  const steps = dialog.getByRole("list", { name: "Steps" }).getByRole("listitem");
  // The skill is installed globally and in a project, so each step names its scope.
  await expect(steps.filter({ hasText: "sentry-triage" })).toHaveCount(2);
  await expect(steps.filter({ hasText: "sentry-triage" }).first()).toContainText("Global");
  const planned = await steps.count();

  await dialog.getByRole("button", { name: `Update ${planned} skills` }).click();

  await expect(dialog.getByRole("heading", { name: "Done" })).toBeVisible();
  await expect(dialog.getByRole("status")).toHaveText(`${planned} updated`);
  await expect(steps).toHaveCount(planned);
  await dialog.getByRole("button", { name: "Close" }).click();
  await expect(dialog).toHaveCount(0);
});

test("a skill with local edits is skipped with its reason, and with nothing to run Confirm is off", async ({
  page,
}) => {
  await packRow(page, "openapi-generator/openapi-generator")
    .getByRole("button", { name: "Update" })
    .click();

  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("status")).toHaveText("2 skipped");
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText(/local edits/);
  await expect(dialog.getByRole("button", { name: "Update", exact: true })).toBeDisabled();
});

test("a plugin pack sits under Plugins with no Update or Remove, and Tab reaches and copies the agent's own update command", async ({
  page,
}) => {
  const plugins = page.getByRole("region", { name: /^Plugins/ });
  await expect(plugins).toContainText("The agent updates and removes these");
  const row = plugins.getByRole("listitem", {
    name: "changelog-formatter@community-plugins",
    exact: true,
  });
  await expect(row.getByRole("button", { name: "Update", exact: true })).toHaveCount(0);
  await expect(row.getByRole("button", { name: "Remove", exact: true })).toHaveCount(0);

  const command = "claude plugin update changelog-formatter@community-plugins";
  const copy = row.getByRole("button", { name: `Copy update command: ${command}` });

  // The copy button shows on keyboard focus, not only on hover.
  await page.getByRole("button", { name: "Add from a repo" }).focus();
  const buttons = await page.getByRole("main").getByRole("button").count();
  for (let presses = 0; presses < buttons; presses++) {
    if (await copy.evaluate((button) => button === document.activeElement)) break;
    await page.keyboard.press("Tab");
  }
  await expect(copy).toBeFocused();

  await page.keyboard.press("Enter");
  await expect.poll(() => copiedText(page)).toBe(command);
});

test("share an installed pack", async ({ page }) => {
  const row = packRow(page, "vitest-dev/vitest");
  await row.hover();
  await row.getByRole("button", { name: "Copy install command" }).click();
  await expect
    .poll(() => copiedText(page))
    .toBe("npx skills add vitest-dev/vitest --skill test-flake-hunt");

  const source = "git.example.invalid/group/" + "long".repeat(35) + "-kit";
  const address = `https://fixture:sample@${source}.git?key=sample#fragment`;
  const ref = "stable";
  await page.evaluate(
    async ({ source, address, ref }) => {
      await window.__harness!.updateSkill("sentry-triage", (skill) => ({
        ...skill,
        source,
        source_url: address,
      }));
      const invoke = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      const bridge: { invoke(...args: Parameters<typeof invoke>): ReturnType<typeof invoke> } =
        window.__TAURI_INTERNALS__;
      bridge.invoke = async (command, ...args) => {
        if (command !== "pack_list") return invoke(command, ...args);
        const report = await invoke<PackReport>(command, ...args);
        const pack = report.packs.find((p) => p.source === source)!;
        // Two installed plugins supply the same skill alongside a standalone skill.
        pack.skills.push(
          ...["toolbox", "companion"].map((plugin_name) => ({
            ...pack.skills[0],
            name: "review",
            plugin_name,
            path: `/private/home/.agents/plugins/${plugin_name}/skills/review`,
          })),
        );
        report.packs.push({ ...pack, source: address });
        pack.source = `${source}@${ref}`;
        pack.ref_pin = ref;
        return report;
      };
    },
    { source, address, ref },
  );
  await page.getByRole("button", { name: "Check upstream" }).click();
  const raw = packRow(page, address);
  await expect(raw).toBeVisible();
  await expect(raw.getByRole("button", { name: /Copy/ })).toHaveCount(0);
  const dotagents = packRow(page, `${source}@${ref}`);
  await expect(dotagents.getByRole("button", { name: "Copy install command" })).toHaveCount(0);
  await dotagents.getByRole("button", { name: /Preview pack details/ }).press("Enter");
  for (const value of [source, ref, "review, sentry-triage", "companion, toolbox"]) {
    await expect(dotagents.getByText(value, { exact: true })).toBeVisible();
  }
  expect(await copiedText(page)).toBe("npx skills add vitest-dev/vitest --skill test-flake-hunt");
  await page.keyboard.press("Tab");
  await expect(dotagents.getByRole("button", { name: "Copy pack details" })).toBeFocused();
  await page.keyboard.press("Enter");
  const details = await copiedText(page);
  expect(details).not.toMatch(/fixture|sample|fragment|private|https:/);
  expect(details).not.toMatch(/dotagents\b.*\b(add|install)\b/i);
  expect(JSON.parse(details)).toEqual({
    source,
    ref,
    skills: ["review", "sentry-triage"],
    plugins: ["companion", "toolbox"],
  });
});

test("Check upstream offers the pack's new skills, and adding them installs them", async ({
  page,
}) => {
  const row = packRow(page, "getsentry/skills");
  await expect(row.getByRole("button", { name: /^Add \d+ new$/ })).toHaveCount(0);

  await page.getByRole("button", { name: "Check upstream" }).click();
  await expect(page.getByRole("main").getByRole("status")).toContainText("1 new upstream");
  await row.getByRole("button", { name: "Add 1 new" }).click();

  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("status")).toHaveText("1 to install");
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText("sentry-setup-logging");
  await dialog.getByRole("button", { name: "Add 1 skill" }).click();

  await expect(dialog.getByRole("status")).toHaveText("1 installed");
  await dialog.getByRole("button", { name: "Close" }).click();
  await expect(row.getByRole("button", { name: "Add 1 new" })).toHaveCount(0);
});

test("Check upstream shows which subagents need a separate install", async ({ page }) => {
  const row = packRow(page, "vitest-dev/vitest");
  await page.getByRole("button", { name: "Check upstream" }).click();
  await row.getByText(/1 subagent/).click();
  await expect(row.getByRole("list", { name: "Subagents" })).toHaveText("triage-reviewer");
  await expect(row).toContainText("[[subagents]]");
  await expect(row).not.toContainText(/dotagents\b.*\b(add|install)\b/i);
});

test("a pack's added skill reaches Claude Code, not only the shared folder", async ({ page }) => {
  const row = packRow(page, "getsentry/skills");
  await page.getByRole("button", { name: "Check upstream" }).click();
  await row.getByRole("button", { name: "Add 1 new" }).click();
  const dialog = page.getByRole("alertdialog");
  await dialog.getByRole("button", { name: "Add 1 skill" }).click();
  await expect(dialog.getByRole("status")).toHaveText("1 installed");
  await dialog.getByRole("button", { name: "Close" }).click();

  await page
    .getByRole("button", { name: /^Skills/ })
    .first()
    .click();
  await page.getByRole("textbox", { name: "Filter skills" }).fill("sentry-setup-logging");
  const skillRow = page
    .getByRole("grid", { name: "Skills" })
    .getByRole("row")
    .filter({ hasText: "sentry-setup-logging" });
  await expect(
    skillRow.getByRole("img", { name: "Claude Code · link to the Universal folder" }),
  ).toBeVisible();
});

test("move a pack to a fork and compare it with the original", async ({ page }) => {
  const source = packRow(page, "vitest-dev/vitest");
  await source.getByRole("button", { name: "Move to fork" }).click();
  const dialog = page.getByRole("alertdialog");
  await dialog.getByRole("textbox", { name: "Fork repository" }).fill("team/vitest");
  await dialog.getByRole("button", { name: "Preview move" }).click();
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText("test-flake-hunt");
  await dialog.getByRole("button", { name: "Move 1 skill" }).click();
  await expect(dialog.getByRole("status")).toHaveText("1 switched");
  await dialog.getByRole("button", { name: "Close" }).click();
  const fork = packRow(page, "team/vitest");
  await expect(fork).toContainText("Moved from vitest-dev/vitest");
  await expect(source).toHaveCount(0);
  await page.getByRole("button", { name: "Check upstream" }).click();
  await fork.getByText("Differences from vitest-dev/vitest").click();
  await expect(fork.getByText("Changed in the fork or original: test-flake-hunt")).toBeVisible();
  await expect(fork.getByText("Only in the original: upstream-only")).toBeVisible();
});

test("removing a pack asks first, and Confirm removes its skills and drops the row", async ({
  page,
}) => {
  await packRow(page, "anthropics/skills").getByRole("button", { name: "Remove" }).click();

  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("heading", { name: "Remove anthropics/skills?" })).toBeVisible();
  await expect(dialog.getByRole("status")).toHaveText("1 to remove");
  // Its one skill is in one scope, so the dialog names that scope once instead of on the row.
  await expect(dialog.getByText("Global", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("list", { name: "Steps" })).toHaveText("pdf-processing");
  await dialog.getByRole("button", { name: "Remove 1 skill" }).click();

  await expect(dialog.getByRole("status")).toHaveText("1 removed");
  await dialog.getByRole("button", { name: "Close" }).click();
  await expect(packRow(page, "anthropics/skills")).toHaveCount(0);
});

test("an app shortcut does not leave Packs while a pack dialog is open", async ({ page }) => {
  await packRow(page, "anthropics/skills").getByRole("button", { name: "Remove" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("status")).toHaveText("1 to remove");

  await page.keyboard.press("ControlOrMeta+Comma");

  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("heading", { name: "Packs", level: 1 })).toBeVisible();
});

test("Add from a repo opens the Add Skill sheet, where a skill installed here shows as Installed and is not added again", async ({
  page,
}) => {
  const skillsNav = page.getByRole("navigation").getByRole("button", { name: /^Skills \d+$/ });
  const countBefore = Number((await skillsNav.textContent())?.match(/\d+/)?.[0]);
  await page.getByRole("button", { name: "Add from a repo" }).click();

  const sheet = page.getByRole("dialog");
  await sheet.getByRole("textbox", { name: "Source" }).fill("getsentry/skills");
  await expect(sheet.getByText("3 skills · 1 installed")).toBeVisible();
  const installed = sheet.getByRole("listitem").filter({ hasText: "sentry-triage" });
  await expect(installed).toContainText("Installed");
  await expect(installed.getByRole("checkbox")).toBeDisabled();
  await expect(installed.getByRole("checkbox")).not.toBeChecked();

  await sheet.getByRole("button", { name: "Install 2 skills" }).click();

  await expect(sheet).toHaveCount(0);
  // Only the two new skills were added; `sentry-triage` was not sent again.
  await expect(skillsNav).toHaveText(new RegExp(`${countBefore + 2}$`));
});

test("restore a teammate's packs to the selected project", async ({ page }) => {
  await page.getByRole("button", { name: "Restore project packs" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("heading", { name: "Restore packs in teammate?" })).toBeVisible();
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText("team-onboarding");
  await dialog.getByRole("button", { name: "Restore 1 skill" }).click();
  await expect(dialog.getByRole("status")).toHaveText("1 installed");
  await dialog.getByRole("button", { name: "Close" }).click();
  await page.getByRole("button", { name: "Restore project packs" }).click();
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText("Already installed");
});

test("Pack update hands a forked member with conflicts to an agent", async ({ page }) => {
  await page.evaluate(() =>
    window.__harness!.updateSkill("test-flake-hunt", (skill) => ({
      ...skill,
      source_kind: "fork",
      fork: {
        origin_source: skill.source,
        origin_tool: "skills-sh",
        repo: skill.source,
        base_commit: "fixture",
        forked_at: "2026-11-14T12:00:00Z",
      },
    })),
  );
  await page
    .getByRole("navigation")
    .getByRole("button", { name: /^Skills/ })
    .click();
  await page.getByRole("navigation").getByRole("button", { name: "Packs" }).click();
  const row = packRow(page, "vitest-dev/vitest");
  await row.getByRole("button", { name: "Update", exact: true }).click();
  const dialog = page.getByRole("alertdialog");
  await dialog.getByRole("button", { name: "Update 1 skill", exact: true }).click();
  await expect(dialog.getByRole("list", { name: "Steps" })).toContainText("SKILL.md");
  await dialog.getByRole("button", { name: "Copy prompt" }).click();
  await expect.poll(() => copiedText(page)).toContain("fork pull test-flake-hunt");
});
