import { expect, test } from "@playwright/test";
import { keepEvents, recordEvents } from "./probe";
import { catchClipboard, copiedText, openApp, openSkillPage } from "./app-harness";
import type { Locator, Page } from "@playwright/test";
import { scannerOwnerId, withScannerIdentity } from "../src/dev/harness/scanned-deployment";
import { HARNESS_PROJECT } from "../src/dev/harness/skill-fixture";

test.beforeEach(({ page }) => recordEvents(page));
test.afterEach(({ page }, testInfo) => keepEvents(page, testInfo));

const UPDATES_COUNT = /^\d+ updates?$/;
/** A skill row, not a group header: only skill rows carry `aria-selected`. */
const SKILL_ROW = '[role="row"][aria-selected]';

function home(page: Page): Locator {
  return page.getByRole("region", { name: "Your skills at a glance" });
}

async function updatesOnHome(page: Page): Promise<number> {
  const count = home(page).getByRole("button", { name: UPDATES_COUNT });
  if ((await count.count()) === 0) return 0;
  return Number((await count.textContent())?.match(/\d+/)?.[0]);
}

/** Opens Skills from Home's updates count and returns that count. */
async function openUpdatesFromHome(page: Page): Promise<number> {
  await openApp(page, "/?persona=everything-wrong");
  const shown = await updatesOnHome(page);
  expect(shown).toBeGreaterThan(2);
  await home(page).getByRole("button", { name: UPDATES_COUNT }).click();
  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
  return shown;
}

async function backHome(page: Page) {
  await page.getByRole("navigation").getByRole("button", { name: "Home", exact: true }).click();
  await expect(home(page)).toBeVisible();
}

const grid = (page: Page) => page.getByRole("grid", { name: "Skills" });
const skillRow = (page: Page, name: string) =>
  grid(page)
    .getByRole("row")
    .filter({ has: page.getByRole("checkbox", { name: `Select ${name}`, exact: true }) });
const rowUpdateButtons = (page: Page) =>
  grid(page).getByRole("row").getByRole("button", { name: "Update", exact: true });

test("Update all on Skills filtered to Updates updates every row, and Home then counts no updates", async ({
  page,
}) => {
  const shown = await openUpdatesFromHome(page);

  await grid(page).getByRole("button", { name: "Update all" }).click();

  await expect(page.getByText(`Updated ${shown} of ${shown} skills`)).toBeVisible();
  await expect(rowUpdateButtons(page)).toHaveCount(0);
  await expect(grid(page).getByText("Updated", { exact: true }).first()).toBeVisible();

  await backHome(page);
  await expect(home(page).getByRole("button", { name: UPDATES_COUNT })).toHaveCount(0);
});

// A wildcard dotagents entry (`name = "*"`) installs read-only copies; the backend lists their
// update only when `dotagents install` would refresh them (apps/desktop/src-tauri/src/skills/commands.rs,
// `a_skill_from_a_wildcard_dotagents_entry_shows_its_update_and_updates`).
test("Update on a row updates a skill a wildcard dotagents entry installed, and Home counts one fewer", async ({
  page,
}) => {
  const shown = await openUpdatesFromHome(page);
  const name = await page.evaluate(async () => {
    const harness = window.__harness!;
    const skill = harness
      .snapshot()
      .skills.find(
        (item) =>
          item.source_kind === "dotagents" &&
          item.deployments.length === 1 &&
          item.update_owner_ids.includes(item.deployments[0].owner_id ?? ""),
      )!;
    await harness.updateSkill(skill.name, (item) => ({
      ...item,
      deployments: item.deployments.map((copy) => ({
        ...copy,
        owner_kind: "wildcard-dotagents" as const,
        mutability: "read-only" as const,
      })),
    }));
    return skill.name;
  });

  await skillRow(page, name).getByRole("button", { name: "Update", exact: true }).click();

  await expect(
    skillRow(page, name).getByRole("button", { name: "Update", exact: true }),
  ).toHaveCount(0);
  await backHome(page);
  await expect.poll(() => updatesOnHome(page)).toBe(shown - 1);
});

// The real updater refreshes every dotagents skill of a scope with one `dotagents install`, and
// Stop lets the running command finish (crates/skill-studio-core/tests/update.rs,
// `update_all_finishes_the_running_call_...`). Here the Updates group holds the global dotagents
// skills, one command, and a dotagents skill installed only in a project, a second command.
test("Stop while Update all runs lets the running command finish and starts no other", async ({
  page,
}) => {
  test.slow();
  const shown = await openUpdatesFromHome(page);
  const { firstCommand, inProject, globalCopy } = await page.evaluate(() => {
    const dotagents = window
      .__harness!.snapshot()
      .skills.filter(
        (skill) => skill.update_owner_ids.length > 0 && skill.source_kind === "dotagents",
      )
      .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
    // The last by name, so the global command runs first.
    const last = dotagents[dotagents.length - 1];
    return {
      firstCommand: dotagents.length - 1,
      inProject: last.name,
      globalCopy: last.deployments[0],
    };
  });
  // The project's own dotagents ledger owns the moved copy: its id and owner id are the ones the
  // scanner derives for a project install, so the desktop would run its command.
  const projectOwner = scannerOwnerId("project", HARNESS_PROJECT, inProject);
  const projectCopy = withScannerIdentity({
    ...globalCopy,
    scope: "project",
    project_path: HARNESS_PROJECT,
    path: `${HARNESS_PROJECT}/.agents/skills/${inProject}`,
    owner_id: projectOwner,
  });
  await page.evaluate(
    async ([name, copy, owner]) => {
      await window.__harness!.updateSkill(name, (skill) => ({
        ...skill,
        deployments: [copy],
        update_owner_ids: [owner],
        update_owners: skill.update_owners.map((update) => ({ ...update, owner_id: owner })),
      }));
    },
    [inProject, projectCopy, projectOwner] as const,
  );
  // The first command stays running until Stop has landed, however slow the machine.
  await page.evaluate(() => window.__harness!.holdUpdateCommands());

  await grid(page).getByRole("button", { name: "Update all" }).click();
  // Only the row being updated spins; the rest wait.
  await expect(grid(page).locator(SKILL_ROW).locator('button[aria-busy="true"]')).toHaveCount(1);
  await expect
    .poll(() => page.evaluate(() => window.__harness!.updateCommandsStarted()), {
      intervals: [20],
    })
    .toBe(1);
  await grid(page).getByRole("button", { name: "Stop" }).click();
  await page.evaluate(() => window.__harness!.releaseUpdateCommands());

  await expect(
    page.getByText(`Stopped. Updated ${firstCommand} of ${shown} skills.`, { exact: true }),
  ).toBeVisible();
  // Nothing was refused: the project copy waited for its command, and Stop kept it from starting.
  // Counted once, while the toast is still up: a retrying check would pass once it closes.
  expect(await page.getByText(/\d+ failed/).count()).toBe(0);
  expect(await page.evaluate(() => window.__harness!.updateCommandsStarted())).toBe(1);
  await expect(grid(page).getByRole("button", { name: "Update all" })).toBeVisible();
  await expect(
    grid(page)
      .locator(SKILL_ROW)
      .filter({ has: page.getByRole("gridcell", { name: inProject, exact: true }) })
      .getByRole("button", { name: "Update", exact: true }),
  ).toBeVisible();

  await backHome(page);
  await expect.poll(() => updatesOnHome(page)).toBe(shown - firstCommand);
});

/**
 * Makes one outdated skill a global skills.sh copy, whose update replaces only its own folders, and
 * returns its name and a function that edits its SKILL.md outside the app.
 */
async function outdatedSkillsShSkill(page: Page) {
  const { name, skillMd } = await page.evaluate(async () => {
    const harness = window.__harness!;
    const skill = harness
      .snapshot()
      .skills.find(
        (item) =>
          item.source_kind === "dotagents" &&
          item.deployments.length === 1 &&
          item.deployments[0].scope === "global" &&
          item.update_owner_ids.includes(item.deployments[0].owner_id ?? ""),
      )!;
    await harness.updateSkill(skill.name, (item) => ({
      ...item,
      source_kind: "skills-sh",
      deployments: item.deployments.map((copy) => ({ ...copy, owner_kind: "skills-sh" as const })),
    }));
    return { name: skill.name, skillMd: `${skill.deployments[0].path}/SKILL.md` };
  });
  const edit = (content: string) =>
    page.evaluate(([path, text]) => window.__harness!.writeSkillMd(path, text), [
      skillMd,
      content,
    ] as const);
  return { name, edit };
}

// The backend takes back the folders the edit check saw and leaves alone one that changed since
// (crates/skill-studio-core/tests/update.rs,
// `update_refuses_a_folder_that_changed_after_it_was_confirmed_...`).
test("Update all leaves alone a skill edited again while the edits dialog was open, and updates the rest", async ({
  page,
}) => {
  const shown = await openUpdatesFromHome(page);
  const { name, edit } = await outdatedSkillsShSkill(page);
  await edit("an edit made before Update all");

  await grid(page).getByRole("button", { name: "Update all" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toBeVisible();
  await edit("an edit saved while the dialog was open");
  await dialog.getByRole("button", { name: "Overwrite all" }).click();

  await expect(grid(page).getByText("Updated", { exact: true })).toHaveCount(shown - 1);
  await expect(rowUpdateButtons(page)).toHaveCount(1);
  await expect(
    skillRow(page, name).getByRole("button", { name: "Update", exact: true }),
  ).toBeVisible();
});

test("Update on one row leaves the skill alone when it is edited again while the edits dialog is open", async ({
  page,
}) => {
  const shown = await openUpdatesFromHome(page);
  const { name, edit } = await outdatedSkillsShSkill(page);
  await edit("an edit made before Update");
  const update = skillRow(page, name).getByRole("button", { name: "Update", exact: true });

  await update.click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toBeVisible();
  await edit("an edit saved while the dialog was open");
  await dialog.getByRole("button", { name: "Overwrite edits" }).click();

  const notice = page.getByRole("region", { name: /Notifications/ }).getByText(new RegExp(name));
  await expect(notice.first()).toBeVisible();
  await expect(update).toBeVisible();
  await expect(rowUpdateButtons(page)).toHaveCount(shown);
});

// One `dotagents install` rewrites every dotagents skill, so the check covers the others too
// (crates/skill-studio-core/tests/pack_actions.rs,
// `the_app_hears_which_edits_an_update_would_replace_before_it_runs`).
test("Update on a dotagents skill asks before it replaces edits in another dotagents skill, and Cancel updates nothing", async ({
  page,
}) => {
  const shown = await openUpdatesFromHome(page);
  const { name, sibling } = await page.evaluate(() => {
    const harness = window.__harness!;
    const skills = harness
      .snapshot()
      .skills.filter(
        (item) =>
          item.source_kind === "dotagents" &&
          item.deployments.length === 1 &&
          item.deployments[0].scope === "global" &&
          item.deployments[0].owner_kind === "dotagents" &&
          item.deployments[0].destination === "universal" &&
          !item.deployments[0].is_symlink,
      );
    const outdated = skills.find((item) =>
      item.update_owner_ids.includes(item.deployments[0].owner_id ?? ""),
    )!;
    const other = skills.find((item) => item.name !== outdated.name)!;
    harness.writeSkillMd(`${other.deployments[0].path}/SKILL.md`, "my own text");
    return { name: outdated.name, sibling: other.name };
  });
  const update = skillRow(page, name).getByRole("button", { name: "Update", exact: true });

  await update.click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText(`overwrite the local edits in ${sibling}`);
  await expect(dialog.getByRole("button", { name: "Fork and update" })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(rowUpdateButtons(page)).toHaveCount(shown);

  await update.click();
  await dialog.getByRole("button", { name: "Overwrite edits" }).click();
  await expect(update).toHaveCount(0);
});

test("Update all reports each copy and the reason when one of two owners fails", async ({
  page,
}) => {
  await openApp(page, "/?persona=everything-wrong");
  await expect(home(page)).toBeVisible();
  const { skills } = await page.evaluate(() => window.__harness!.snapshot());
  const managed = skills.find(
    (skill) =>
      skill.source_kind === "dotagents" &&
      skill.update_owner_ids.length > 0 &&
      skill.deployments.length === 1 &&
      skill.deployments[0].scope === "global",
  )!;
  const global = managed.deployments[0];
  const relative = "long-folder/".repeat(16) + "project";
  const project = "/Users/demo/" + relative;
  const projectCopy = withScannerIdentity({
    ...global,
    scope: "project",
    project_path: project,
    path: project + "/.agents/skills/" + managed.name,
    owner_id: scannerOwnerId("project", project, managed.name),
  });
  const owners = [global.owner_id!, projectCopy.owner_id!];
  const plugin = skills.find((skill) => skill.deployments.some((copy) => copy.plugin))!;
  const pluginCopy = plugin.deployments.find((copy) => copy.plugin)!;
  const pluginOwner = "plugin:" + pluginCopy.plugin!.id;
  const rows = [
    {
      ...managed,
      has_update: true,
      deployments: [global, projectCopy],
      update_owner_ids: owners,
      update_owners: owners.map((owner_id) => ({
        owner_id,
        latest_commit: "next",
        latest_commit_at: null,
      })),
    },
    ...["one-plugin-skill", "two-plugin-skill"].map((name) => ({
      ...plugin,
      name,
      has_update: true,
      deployments: [{ ...pluginCopy, path: pluginCopy.path + "/" + name }],
      update_owner_ids: [pluginOwner],
      update_owners: [
        {
          owner_id: pluginOwner,
          latest_commit: null,
          latest_commit_at: null,
          plugin_scope: "user",
          plugin_project_path: null,
        },
      ],
    })),
  ];
  const manifest = "~/" + relative + "/agents.toml";
  const reason = "Invalid TOML: missing comma between array elements, expected `,`";
  await page.evaluate(
    async ({ rows, name, globalPath, target, manifest, reason }) => {
      const bridge: {
        invoke(
          ...args: Parameters<typeof window.__TAURI_INTERNALS__.invoke>
        ): ReturnType<typeof window.__TAURI_INTERNALS__.invoke>;
      } = window.__TAURI_INTERNALS__;
      const invoke = bridge.invoke.bind(bridge);
      bridge.invoke = async (command, ...args) => {
        if (command === "update_all_skills")
          return {
            items: [
              {
                skill: name,
                outcome: {
                  event_id: "updated",
                  skill: name,
                  deployment_path: globalPath,
                  tree_hash_before: "a",
                  tree_hash_after: "b",
                },
              },
              {
                skill: name,
                outcome: null,
                target_path: target,
                error: { code: "invalid_request", path: manifest, message: reason },
              },
            ],
            errors: { [name]: reason },
            not_run: [],
          };
        if (command === "update_plugin") return { outcome: "updated", message: null };
        return invoke(command, ...args);
      };
      const harness = window.__harness!;
      const snapshot = harness.snapshot();
      await harness.publish({
        ...snapshot,
        skills: rows,
        update_check: { ...snapshot.update_check, updates_available: rows.length },
      });
    },
    {
      rows,
      name: managed.name,
      globalPath: global.path,
      target: projectCopy.path,
      manifest,
      reason,
    },
  );
  await home(page).getByRole("button", { name: "3 updates", exact: true }).click();
  await grid(page).getByRole("button", { name: "Update all" }).click();
  const notice = page.getByRole("region", { name: /Notifications/ });
  await expect(notice).toContainText("2 of 3 copies");
  await expect(notice).toContainText(projectCopy.path);
  await expect(notice).toContainText(manifest);
  await expect(notice).toContainText("missing comma between array elements");
});

/** Uses the button on the toast that has `text`. Toasts stack until the pointer is on them. */
async function copyPromptFrom(page: Page, text: string): Promise<void> {
  const toast = page.getByRole("listitem").filter({ hasText: text });
  await page.getByText("Your dotfiles").hover();
  await toast.getByRole("button", { name: "Copy prompt", exact: true }).click();
}

test("Update all hands an agent the forks it could not update, and the dotfiles of the one it did", async ({
  page,
}) => {
  await catchClipboard(page);
  const shown = await openUpdatesFromHome(page);
  const held = await page.evaluate(async () => {
    const harness = window.__harness!;
    const names = harness
      .snapshot()
      .skills.filter((item) => item.update_owner_ids.some((id) => !id.startsWith("plugin:")))
      .slice(0, 3)
      .map((item) => item.name);
    harness.keepInChezmoi(names[2]!);
    for (const [index, name] of names.entries()) {
      harness.holdPull(name, index < 2);
      await harness.updateSkill(name, (item) => ({
        ...item,
        source_kind: "fork",
        deployments: item.deployments.map((copy) => ({ ...copy, owner_kind: "fork" })),
      }));
    }
    return names;
  });
  const inDotfiles = held.pop()!;
  expect(held).toHaveLength(2);

  await grid(page).getByRole("button", { name: "Update all" }).click();
  await expect(page.getByText(`Updated ${shown - 2} of ${shown} skills`)).toBeVisible();
  await copyPromptFrom(page, `Updated ${shown - 2}`);
  await expect
    .poll(async () =>
      [...(await copiedText(page)).matchAll(/fork pull ([\w-]+)/g)].map((m) => m[1]).sort(),
    )
    .toEqual([...held].sort());
  await copyPromptFrom(page, "Your dotfiles");
  await expect.poll(() => copiedText(page)).toContain(`skills/${inDotfiles}/SKILL.md`);
});

test("PROBE the row update as the test did it before #1183: one toast, then Update", async ({
  page,
}) => {
  await catchClipboard(page);
  await openUpdatesFromHome(page);
  const { name, edit } = await outdatedSkillsShSkill(page);
  await edit("an edit on the lines upstream changed");
  const copyPrompt = page.getByRole("button", { name: "Copy prompt", exact: true });
  const other = await page.evaluate((fork) => {
    const harness = window.__harness!;
    harness.holdPull(fork, true);
    return harness
      .snapshot()
      .skills.find(
        (item) => item.source_kind === "dotagents" && item.update_owner_ids.length === 1,
      )!.name;
  }, name);
  const row = skillRow(page, name);
  const update = row.getByRole("button", { name: "Update", exact: true });

  await row.getByRole("checkbox").click();
  await skillRow(page, other).getByRole("checkbox").click();
  await page.getByRole("button", { name: "Update 2", exact: true }).click();
  await page.getByRole("button", { name: "Fork edited and update all" }).click();
  await expect(skillRow(page, other).getByText("Updated", { exact: true })).toBeVisible();
  await copyPrompt.click();
  await expect.poll(() => copiedText(page)).toContain(`fork pull ${name}`);
  await page.evaluate(() => delete document.documentElement.dataset.copied);

  await page.evaluate(
    (fork) => window.__harness!.updateSkill(fork, (item) => ({ ...item, source_kind: "fork" })),
    name,
  );
  await update.click();
  await expect(page.getByText(/choose Pull latest again/)).toBeVisible();
});

test("a fork whose edits overlap upstream's stays outdated after a bulk and a row update, and updates once resolved", async ({
  page,
}) => {
  await catchClipboard(page);
  const shown = await openUpdatesFromHome(page);
  const { name, edit } = await outdatedSkillsShSkill(page);
  await edit("an edit on the lines upstream changed");
  const copyPrompt = page.getByRole("button", { name: "Copy prompt", exact: true });
  const other = await page.evaluate((fork) => {
    const harness = window.__harness!;
    harness.holdPull(fork, true);
    return harness
      .snapshot()
      .skills.find(
        (item) => item.source_kind === "dotagents" && item.update_owner_ids.length === 1,
      )!.name;
  }, name);
  await page.evaluate(async (fork) => {
    window.__harness!.keepInChezmoi(fork);
    await window.__harness!.updateSkill(fork, (item) => ({
      ...item,
      source_kind: "fork",
      deployments: item.deployments.map((copy) => ({ ...copy, owner_kind: "fork" })),
    }));
  }, other);
  const row = skillRow(page, name);
  const updated = row.getByText("Updated", { exact: true });
  const update = row.getByRole("button", { name: "Update", exact: true });

  await row.getByRole("checkbox").click();
  await skillRow(page, other).getByRole("checkbox").click();
  await page.getByRole("button", { name: "Update 2", exact: true }).click();
  await page.getByRole("button", { name: "Fork edited and update all" }).click();
  await expect(skillRow(page, other).getByText("Updated", { exact: true })).toBeVisible();
  await expect(updated).toHaveCount(0);
  await copyPromptFrom(page, "your edits overlap");
  await expect.poll(() => copiedText(page)).toContain(`fork pull ${name}`);
  await copyPromptFrom(page, "Your dotfiles");
  await expect.poll(() => copiedText(page)).toContain(`skills/${other}/SKILL.md`);
  await page.evaluate(() => delete document.documentElement.dataset.copied);

  await page.evaluate(
    (fork) => window.__harness!.updateSkill(fork, (item) => ({ ...item, source_kind: "fork" })),
    name,
  );
  await update.click();
  await expect(page.getByText(/choose Pull latest again/)).toBeVisible();
  await copyPrompt.click();
  await expect.poll(() => copiedText(page)).toContain(`fork pull ${name}`);
  await expect(updated).toHaveCount(0);

  await page.evaluate((fork) => {
    window.__harness!.holdPull(fork, false);
    window.__harness!.keepInChezmoi(fork);
  }, name);
  await openSkillPage(page, name);
  const pullLatest = page.getByRole("button", { name: "Pull latest", exact: true });
  await pullLatest.click();
  await expect(pullLatest).toHaveCount(0);
  await copyPrompt.last().click();
  await expect.poll(() => copiedText(page)).toContain(`chezmoi add`);
  await backHome(page);
  await expect.poll(() => updatesOnHome(page)).toBe(shown - 2);
});
