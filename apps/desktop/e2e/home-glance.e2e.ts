import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import removedUsage from "../../../fixtures/removed-skill-usage.json" with { type: "json" };
import { deployment, HARNESS_HOME, skill } from "../src/dev/harness/skill-fixture";
import {
  catchClipboard,
  continueToHome,
  copiedText,
  openApp,
  openFirstRun,
  openSkillsPage,
  skillRow,
} from "./app-harness";

async function openHome(page: Page, persona: string) {
  await openApp(page, `/?persona=${persona}`);
  return page.getByRole("region", { name: "Your skills at a glance" });
}

/** The count the Skills page's filter bar gives for what it lists. */
async function skillsListed(page: Page): Promise<number> {
  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
  const status = page.getByRole("status").filter({ hasText: /^\d+ skills?$/ });
  return Number((await status.textContent())?.match(/\d+/)?.[0]);
}

test("Copy prompt copies the prompt the preview shows, one line per thing that needs the user", async ({
  page,
}) => {
  await catchClipboard(page);
  const home = await openHome(page, "everything-wrong");
  await expect(home.getByRole("button", { name: /^4 broken$/ })).toBeVisible();

  await home.getByRole("button", { name: "Show the prompt" }).click();
  const preview = home.getByRole("list", { name: "Prompt lines" });
  await expect(preview.getByRole("listitem").first()).toContainText("Fix the 4 broken skills:");

  await home.getByRole("button", { name: "Copy prompt for your agent" }).click();
  await expect(home.getByRole("button", { name: "Prompt copied" })).toBeVisible();
  const copied = await copiedText(page);
  const lines = await preview.getByRole("listitem").allInnerTexts();
  expect(lines.length).toBeGreaterThan(1);
  for (const line of lines) expect(copied).toContain(line.trim());

  // Each line copies on its own as a whole prompt.
  await preview
    .getByRole("button", { name: /^Copy only this line as a prompt: Fix the 4/ })
    .click();
  expect(await copiedText(page)).toMatch(/^Use the Skill Studio MCP tools to fix the 4 broken/);
});

test("Home offers to connect the MCP server beside Copy prompt when no agent has it", async ({
  page,
}) => {
  const home = await openHome(page, "everything-wrong");
  await expect(home.getByRole("button", { name: "Copy prompt for your agent" })).toBeVisible();
  await home.getByRole("button", { name: "Connect the MCP server" }).click();
  await expect(page.getByRole("heading", { name: "Settings", level: 1 })).toBeVisible();
});

for (const { word, status } of [
  { word: "broken", status: "Broken" },
  { word: "updates", status: "Updates" },
]) {
  test(`the ${word} count on Home opens Skills listing that many skills`, async ({ page }) => {
    const home = await openHome(page, "everything-wrong");
    const count = home.getByRole("button", { name: new RegExp(`^\\d+ ${word}$`) });
    const shown = Number((await count.textContent())?.match(/\d+/)?.[0]);
    expect(shown).toBeGreaterThan(0);
    await count.click();
    expect(await skillsListed(page)).toBe(shown);
    await expect(page.getByRole("button", { name: status, exact: true })).toBeVisible();
  });
}

test("the unused count on Home opens only the unused skill after the recorded skill was removed", async ({
  page,
}) => {
  const home = await openHome(page, "everything-wrong");
  const skills = removedUsage.installed.map(({ agent, folder, name }) =>
    skill({
      name,
      deployments: [
        deployment({ agent, scope: "global", path: `${HARNESS_HOME}/${folder}/${name}` }),
      ],
    }),
  );
  await page.evaluate(
    async (update) => {
      const harness = window.__harness;
      if (!harness) throw new Error("dev harness missing");
      await harness.publish({ ...harness.snapshot(), ...update });
    },
    { ...removedUsage.history, skills },
  );

  await home.getByRole("button", { name: "1 unused skill", exact: true }).click();
  expect(await skillsListed(page)).toBe(removedUsage.unused.length);
  for (const name of removedUsage.unused) {
    await expect(page.getByRole("gridcell", { name, exact: true })).toBeVisible();
  }
  await expect(
    page.getByRole("button", { name: "Not used in 30 days", exact: true }),
  ).toBeVisible();
});

test("a skill named under Needs attention on Home opens that skill's page", async ({ page }) => {
  const home = await openHome(page, "single-broken");
  const broken = await page.evaluate(() => {
    const harness = window.__harness;
    if (!harness) throw new Error("dev harness missing");
    return harness
      .snapshot()
      .skills.find((skill) => skill.deployments.some((d) => d.symlink_is_broken))?.name;
  });
  if (!broken) throw new Error("no broken skill");

  await home
    .getByRole("region", { name: "Needs attention" })
    .getByRole("button", { name: new RegExp(`^${broken}\\b`) })
    .click();
  await expect(page.getByRole("heading", { name: broken, level: 1, exact: true })).toBeVisible();
});

test("Most used this week on Home lists the most used skill first, opens its page and takes focus back", async ({
  page,
}) => {
  const home = await openHome(page, "one-dominant");
  const top = await page.evaluate(() => {
    const harness = window.__harness;
    if (!harness) throw new Error("dev harness missing");
    const [most] = [...harness.snapshot().invocations].sort(
      (a, b) => b.last_7_days - a.last_7_days,
    );
    return most.skill;
  });

  const first = home
    .getByRole("region", { name: "Most used this week" })
    .getByRole("listitem")
    .first();
  await expect(first).toContainText(top);
  await first.getByRole("button").click();
  await expect(page.getByRole("heading", { name: top, level: 1, exact: true })).toBeVisible();

  // Back on Home, the keyboard is on the row that was opened.
  await page.getByRole("main").getByRole("button", { name: "Home", exact: true }).click();
  await expect(first.getByRole("button")).toBeFocused();
});

test("an agent on Home opens What it sees for that agent", async ({ page }) => {
  const home = await openHome(page, "two-agents");
  await home
    .getByRole("list", { name: "Agents" })
    .getByRole("button", { name: /^Codex/ })
    .click();
  await expect(page.getByRole("heading", { name: "Agents", level: 1 })).toBeVisible();
  await expect(page.getByRole("tab", { name: "What it sees", selected: true })).toBeVisible();
  await expect(page.getByRole("combobox", { name: "Agent" })).toHaveText(/Codex/);
});

test("with no readable history Home says so, and calls nothing unused", async ({ page }) => {
  const home = await openHome(page, "no-history");
  await expect(home.getByRole("region", { name: "This week" }).getByRole("button")).toHaveCount(0);
  await expect(home.getByRole("button", { name: /unused skills?$/ })).toHaveCount(0);
  await expect(home.getByRole("button", { name: /^Uses this week/ })).toHaveCount(0);
});

test("Check for updates on Home runs a check and changes the caption from never checked to checked", async ({
  page,
}) => {
  const home = await openHome(page, "everything-wrong");
  await page.evaluate(() => {
    const harness = window.__harness;
    if (!harness) throw new Error("dev harness missing");
    const snapshot = harness.snapshot();
    return harness.publish({
      ...snapshot,
      update_check: { ...snapshot.update_check, checked_at: null },
    });
  });
  await expect(home).toContainText("Not checked yet");

  await home.getByRole("button", { name: "Check for updates" }).click();

  await expect(home).toContainText("Checked");
  await expect(home).not.toContainText("Not checked yet");
  await expect(page.getByRole("alert")).toHaveCount(0);
});

/** Gives Grok Build one use of a skill Claude Code also used, so only who has history changes; returns
 * the skill only Grok Build reads. */
async function addGrokBuildHistory(page: Page): Promise<string> {
  const name = await page.evaluate(() => {
    const harness = window.__harness;
    if (!harness) throw new Error("dev harness missing");
    const snapshot = harness.snapshot();
    const used = snapshot.invocations[0];
    const hour = used.by_hour[0];
    const invocations = [
      {
        ...used,
        last_30_days: used.last_30_days + 1,
        by_harness_30_days: { ...used.by_harness_30_days, "grok-build": 1 },
        by_hour: [...used.by_hour, { ...hour, harness: "grok-build", count: 1 }],
      },
      ...snapshot.invocations.slice(1),
    ];
    void harness.publish({ ...snapshot, invocations });
    return snapshot.skills.find((skill) => skill.deployments.every((d) => d.agent === "Grok Build"))
      ?.name;
  });
  if (!name) throw new Error("no Grok-Build-only skill");
  return name;
}

// Code review round 3: with Grok Build turned off and its earlier history still in the snapshot, Home
// offered 10 skills to park, one of them read only by Grok Build. Only the kept agents' history counts.
test("with Grok Build turned off, its history adds nothing to Home's unused count, the prompt or the Skills list", async ({
  page,
}) => {
  // Two app loads and a page change: twice the work of the other tests here, and CI runs each
  // about ten times slower than a laptop.
  test.slow();
  await catchClipboard(page);
  // Grok Build kept: its history makes its one skill unused, ten to park.
  let home = await openHome(page, "claude-history-grok-build-skill");
  const grokOnly = await addGrokBuildHistory(page);
  await expect(home.getByRole("button", { name: /^10 unused skills$/ })).toBeVisible();

  // The other nine skills are shared with Claude. A gap in its history
  // leaves only the skill that Grok Build reads on its own.
  await page.evaluate(() => {
    const harness = window.__harness!;
    return harness.publish({
      ...harness.snapshot(),
      history_status: { "claude-code": "unreadable" },
    });
  });
  await home.getByRole("button", { name: "1 unused skill", exact: true }).click();
  expect(await skillsListed(page)).toBe(1);
  await expect(page.getByRole("gridcell", { name: grokOnly, exact: true })).toBeVisible();

  await openFirstRun(page, "/?persona=claude-history-grok-build-skill");
  await page.getByRole("checkbox", { name: "Grok Build", exact: true }).press("Space");
  await continueToHome(page);
  home = page.getByRole("region", { name: "Your skills at a glance" });
  await addGrokBuildHistory(page);
  await page.evaluate(() => {
    const harness = window.__harness!;
    return harness.publish({ ...harness.snapshot(), history_status: { "grok-build": "disabled" } });
  });

  const unused = home.getByRole("button", { name: /^9 unused skills$/ });
  await expect(unused).toBeVisible();
  await home.getByRole("button", { name: "Agent options" }).click();
  await page.getByRole("menuitem", { name: "Show the prompt" }).click();
  const lines = home.getByRole("list", { name: "Prompt lines" });
  await expect(lines).toContainText(/9 skills/);
  await expect(lines).not.toContainText(grokOnly);
  await home.getByRole("button", { name: "Agent options" }).click();
  await page.getByRole("menuitem", { name: "Copy prompt" }).click();
  await expect.poll(() => copiedText(page)).toContain("9 skills");
  expect(await copiedText(page)).not.toContain(grokOnly);

  await unused.click();
  expect(await skillsListed(page)).toBe(9);
});

// Code review round 5: Most used must rank by the kept agents' uses too. With Grok Build turned off,
// a skill Grok Build used 20 times ranks below one Claude Code used 5 times.
test("with Grok Build turned off, Most used ranks a skill by Claude Code's uses, not Grok Build's", async ({
  page,
}) => {
  await openFirstRun(page, "/?persona=claude-history-grok-build-skill");
  await page.getByRole("checkbox", { name: "Grok Build", exact: true }).press("Space");
  await continueToHome(page);
  const [byGrokBuild, byClaude] = await page.evaluate(() => {
    const harness = window.__harness;
    if (!harness) throw new Error("dev harness missing");
    const snapshot = harness.snapshot();
    const used = new Set(snapshot.invocations.map((stat) => stat.skill));
    const [grokSkill, claudeSkill] = snapshot.skills
      .filter((s) => !used.has(s.name) && s.deployments.every((d) => d.agent === "Claude Code"))
      .map((s) => s.name);
    if (!claudeSkill) throw new Error("need two idle Claude Code skills");
    const template = snapshot.invocations[0];
    const stat = (skill: string, harnessId: string, uses: number) => ({
      ...template,
      skill,
      last_24_hours: 0,
      last_7_days: uses,
      last_14_days: uses,
      last_30_days: uses,
      by_project_30_days: {},
      by_day: {},
      by_harness_30_days: { [harnessId]: uses },
      by_hour: [],
    });
    // One shared description, so a filter lists just these two.
    const probe = (skill: (typeof snapshot.skills)[number]) =>
      skill.name === grokSkill || skill.name === claudeSkill
        ? { ...skill, description: "Most used sort probe" }
        : skill;
    void harness.publish({
      ...snapshot,
      skills: snapshot.skills.map(probe),
      invocations: [
        ...snapshot.invocations,
        stat(grokSkill, "grok-build", 20),
        stat(claudeSkill, "claude-code", 5),
      ],
    });
    return [grokSkill, claudeSkill];
  });

  await openSkillsPage(page, "Skills", "Most used sort probe");
  await page.getByRole("combobox", { name: "Sort" }).click();
  await page.getByRole("option", { name: "Most used" }).click();

  const rows = page.getByRole("grid", { name: "Skills" }).locator('[role="row"][aria-selected]');
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0).getByRole("gridcell", { name: byClaude, exact: true })).toBeVisible();
  await expect(rows.nth(1).getByRole("gridcell", { name: byGrokBuild, exact: true })).toBeVisible();
});

test("Home shows activity as it arrives and waits for history before offering unused skills", async ({
  page,
}) => {
  const home = await openHome(page, "one-dominant");
  const complete = await page.evaluate(() => window.__harness!.snapshot());
  const pending = {
    ...complete,
    history_status: { "claude-code": "indexing" as const, codex: "indexing" as const },
  };
  await page.evaluate((snapshot) => window.__harness!.publish(snapshot), {
    ...pending,
    invocations: [],
    agents_with_history: [],
  });
  const progress = home.getByRole("status", { name: "Activity progress" });
  await expect(progress).toBeVisible();
  await page.evaluate((snapshot) => window.__harness!.publish(snapshot), pending);
  await expect(home.getByRole("region", { name: "Most used this week" })).toBeVisible();
  await expect(progress).toBeVisible();
  await expect(home.getByRole("button", { name: /unused skills?$/ })).toHaveCount(0);
  const sidebar = page.getByRole("navigation");
  const indexing = sidebar.getByRole("status", { name: "Reading history" });
  await sidebar.getByRole("button", { name: /^Skills/ }).click();
  await expect(indexing).toBeVisible();
  await page.evaluate((snapshot) => window.__harness!.publish(snapshot), complete);
  await expect(indexing).toHaveCount(0);
  await sidebar.getByRole("button", { name: "Home" }).click();
  await expect(progress).toHaveCount(0);
  await expect(home.getByRole("button", { name: /unused skills?$/ })).toBeVisible();
});

test("Home reads the agents' lists again only after a scan, and compares skills again only when the unused ones change", async ({
  page,
}) => {
  const home = await openHome(page, "unused-pile");
  const used = home.getByRole("region", { name: "Most used this week" });
  const reads = () => page.evaluate(() => window.__harness!.homeReads());
  await expect.poll(async () => (await reads()).listing).toBeGreaterThan(0);
  await expect.poll(async () => (await reads()).compare).toBeGreaterThan(0);
  const before = await reads();

  const name = await page.evaluate(async () => {
    const [first, ...rest] = window.__harness!.snapshot().invocations;
    const more = {
      ...first,
      by_harness_30_days: { "claude-code": 900 },
      by_hour: first.by_hour.map((hour) => ({ ...hour, count: 300 })),
    };
    await window.__harness!.publishActivity({ invocations: [more, ...rest] });
    return first.skill;
  });
  await expect(used.getByRole("button").first()).toHaveAccessibleName(
    new RegExp(`^${name} [\\d,.]+K? uses$`),
  );
  expect(await reads()).toEqual(before);

  // Its last use is now over 30 days old, so Home lists it as unused and needs advice for it.
  await page.evaluate(() =>
    window.__harness!.publishActivity({
      invocations: window.__harness!.snapshot().invocations.slice(1),
    }),
  );
  await expect.poll(reads).toEqual({ listing: before.listing, compare: before.compare + 1 });

  await page.evaluate(() => window.__harness!.publish(window.__harness!.snapshot()));
  await expect.poll(async () => (await reads()).listing).toBe(before.listing + 1);
});

test("a returning user sees progress until the first scan arrives", async ({ page }) => {
  await page.goto("/?returning&await-scan");
  const progress = page
    .getByRole("main")
    .getByRole("status", { name: "Scanning installed skills" });
  await expect(progress).toBeVisible();
  await page.evaluate(() => window.__harness!.publish(window.__harness!.snapshot()));
  await expect(page.getByRole("region", { name: "Your skills at a glance" })).toBeVisible();
  await expect(progress).toHaveCount(0);
});

test("a partial background check explains the missing updates and clears on recovery", async ({
  page,
}) => {
  const home = await openHome(page, "everything-wrong");
  const failure = "GitHub requires organization sign-in for one repository.";
  const update = async (revision: number, running: boolean, last_error: string | null) => {
    await page.evaluate(
      ({ revision, running, last_error }) =>
        window.__harness!.publishBackgroundStatus({
          revision,
          tasks: [
            {
              worker: "update_check",
              running,
              last_error,
              last_started_at: null,
              last_finished_at: running ? null : new Date().toISOString(),
            },
          ],
        }),
      { revision, running, last_error },
    );
  };
  await update(1, true, null);
  await expect(home.getByRole("button", { name: /Checking/ })).toBeDisabled();
  const checking = page
    .getByRole("navigation")
    .getByRole("status", { name: "Checking for updates" });
  await expect(checking).toBeVisible();
  await update(2, false, failure);
  await expect(checking).toHaveCount(0);
  await page
    .getByRole("navigation")
    .getByRole("button", { name: /^Skills/ })
    .click();
  await page.getByRole("navigation").getByRole("button", { name: "Home" }).click();
  const warning = home.getByRole("button", { name: /Update check incomplete/ });
  await warning.press("Enter");
  await expect(page.getByRole("dialog")).toContainText(failure);
  await page.keyboard.press("Escape");
  await expect(warning).toBeFocused();
  await update(3, true, failure);
  await update(4, false, null);
  await expect(warning).toHaveCount(0);
  await expect(home.getByRole("button", { name: "Check for updates" })).toBeEnabled();
});

test("a failed first scan offers a single retry through background attempts", async ({ page }) => {
  await page.goto("/?returning&await-scan");
  const main = page.getByRole("main");
  await expect(main.getByRole("status", { name: "Scanning installed skills" })).toBeVisible();
  for (const [revision, running] of [false, true, false].entries()) {
    await page.evaluate(
      ({ revision, running }) =>
        window.__harness!.publishBackgroundStatus({
          revision: revision + 1,
          tasks: [
            {
              worker: "scan",
              running,
              last_error: "Skill folder unavailable",
              last_started_at: null,
              last_finished_at: null,
            },
          ],
        }),
      { revision, running },
    );
    await expect(main.getByRole("alert")).toContainText("Skill folder unavailable");
  }
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(main.getByRole("region", { name: "Your skills at a glance" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Try again" })).toHaveCount(0);
});

test("Review keeps the unused selection separate from parking advice and opens the evidence", async ({
  page,
}) => {
  const home = await openHome(page, "unused-pile");
  await home.getByRole("button", { name: /1 description to check/ }).click();
  const grid = page.getByRole("grid", { name: "Skills" });
  await expect(grid.getByRole("gridcell", { name: "schema-migration-check" })).toBeVisible();
  await expect(grid.getByRole("gridcell", { name: "changelog-draft" })).toHaveCount(0);
  await grid.getByRole("button", { name: "Compare" }).click();
  await expect(page.getByRole("dialog")).toContainText("schema-migration-check");
  await page.keyboard.press("Escape");
  await page.keyboard.press("ControlOrMeta+k");
  await page.getByRole("combobox", { name: "Command or skill" }).fill("Skills");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
  await expect(grid.getByRole("gridcell", { name: "code-review", exact: true })).toBeVisible();
  await page.getByRole("navigation").getByRole("button", { name: "Home" }).click();
  await home.getByRole("button", { name: "Review 2 of 5" }).click();
  await expect(grid.getByRole("gridcell", { name: "changelog-draft" })).toBeVisible();
  await expect(grid.getByRole("gridcell", { name: "dependency-upgrade-plan" })).toHaveCount(0);
  await page.getByRole("button", { name: /All 5 unused/ }).click();
  const linked = grid
    .getByRole("rowgroup", { name: "Keep" })
    .getByRole("row")
    .filter({ hasText: "dependency-upgrade-plan" });
  await expect(linked).toContainText("code-review");
  const usedElsewhere = grid
    .getByRole("rowgroup", { name: "Keep" })
    .getByRole("row")
    .filter({ hasText: "test-flake-hunt" });
  await expect(usedElsewhere).toContainText("Codex");
  const park = grid.getByRole("rowgroup", { name: "Park", exact: true });
  await expect(park).toContainText("changelog-draft");
  await expect(park).not.toContainText("internal-runbook");
  await expect(grid.getByRole("rowgroup", { name: "Not enough evidence" })).toContainText(
    "internal-runbook",
  );
  await expect(grid.getByRole("rowgroup", { name: /Make visible in Codex/ })).toContainText(
    "schema-migration-check",
  );

  await linked.press("Enter");
  await expect(
    page.getByRole("heading", { level: 1, name: "dependency-upgrade-plan" }).first(),
  ).toBeVisible();
  await expect(page.getByRole("group", { name: "Advice" })).toContainText("code-review");
  await page.keyboard.press("Escape");
  await expect(linked).toBeFocused();

  const search = page.getByRole("textbox", { name: "Filter skills" });
  await search.fill("dependency-upgrade-planx");
  await expect(linked).toHaveCount(0);
  await search.press("Backspace");
  await expect(linked).toBeVisible();
  await expect(search).toBeFocused();

  await search.fill("changelog-draft");
  await expect(park).toBeVisible();
  await expect(linked).toHaveCount(0);
  await page.getByRole("button", { name: "List view" }).click();
  await expect(page.getByRole("gridcell", { name: "changelog-draft", exact: true })).toBeVisible();
});

test("a skill whose script hides its code is named on Home, Skills and its page, and every prompt that covers it says not to run it", async ({
  page,
}) => {
  await catchClipboard(page);
  const home = await openHome(page, "everything-wrong");
  const script = "node_modules/helper/index.js";
  // A skill that is broken and has an update too: neither may hide the safety warning.
  const name = await page.evaluate(async (message) => {
    const harness = window.__harness!;
    const broken = harness
      .snapshot()
      .skills.find((s) => s.health.problems.some((p) => p.level === "broken"))!;
    await harness.updateSkill(broken.name, (s) => ({
      ...s,
      update_owner_ids: ["test-owner"],
      health: {
        ...s.health,
        problems: [
          { level: "warning", code: "hidden_code", copy: s.deployments[0].id, message },
          ...s.health.problems,
        ],
      },
    }));
    return broken.name;
  }, script);

  await expect(home.getByText("Script hides its code")).toBeVisible();
  await home.getByRole("button", { name: "Copy prompt for your agent" }).click();
  await expect.poll(() => copiedText(page)).toContain(`Do not run any script from ${name}`);
  await home.getByRole("button", { name: "Show the prompt" }).click();
  await home
    .getByRole("button", { name: /^Copy only this line as a prompt: Show me what changed/ })
    .click();
  await expect
    .poll(() => copiedText(page))
    .toMatch(new RegExp(`^Use [^:]* to show me what changed.*Do not run any script from ${name}`));

  for (const count of [/^\d+ updates?$/, /^\d+ warnings?$/]) {
    await page.getByRole("navigation").getByRole("button", { name: "Home" }).click();
    await home.getByRole("button", { name: count }).click();
    await expect(skillRow(page, name).getByText(script)).toBeVisible();
  }

  await skillRow(page, name).click();
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();
  await expect(page.getByText(`${script} unpacks hidden text`)).toBeVisible();
});

test("a skill from a source reported for malware is named on Home and its page, every prompt that covers it says not to use it, and its row offers no update", async ({
  page,
}) => {
  await catchClipboard(page);
  const home = await openHome(page, "everything-wrong");
  const message = "Made-up warning about where this skill came from.";
  // A skill that is broken and has an update too: neither may hide the safety warning.
  const name = await page.evaluate(async (message) => {
    const harness = window.__harness!;
    const broken = harness
      .snapshot()
      .skills.find((s) => s.health.problems.some((p) => p.level === "broken"))!;
    await harness.updateSkill(broken.name, (s) => ({
      ...s,
      update_owner_ids: ["test-owner"],
      health: {
        ...s.health,
        problems: [
          { level: "warning", code: "reported_source", copy: s.deployments[0].id, message },
          ...s.health.problems,
        ],
      },
    }));
    return broken.name;
  }, message);

  await expect(home.getByText("Source reported for malware")).toBeVisible();
  await home.getByRole("button", { name: "Copy prompt for your agent" }).click();
  await expect.poll(() => copiedText(page)).toContain(`Do not use ${name}`);
  const covering = (await copiedText(page)).split("\n").filter((line) => line.includes(name));
  expect(covering.length).toBeGreaterThan(1);
  for (const line of covering) expect(line).toContain(`Do not use ${name}`);
  await home.getByRole("button", { name: "Show the prompt" }).click();
  await home
    .getByRole("button", { name: /^Copy only this line as a prompt: Show me what changed/ })
    .click();
  await expect
    .poll(() => copiedText(page))
    .toMatch(new RegExp(`^Use [^:]* to show me what changed.*Do not use ${name}`));

  await home.getByRole("button", { name: /^\d+ updates?$/ }).click();
  await expect(skillRow(page, name)).toBeVisible();
  await expect(skillRow(page, name).getByRole("button", { name: "Update" })).toHaveCount(0);

  await page.getByRole("navigation").getByRole("button", { name: "Home" }).click();
  await home.getByRole("button", { name: /^\d+ warnings?$/ }).click();
  await skillRow(page, name).click();
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();
  await expect(page.getByText(message)).toBeVisible();
});

test("a large review shows the group total and searches beyond the current page", async ({
  page,
}) => {
  const home = await openHome(page, "codex-only");
  await home.getByRole("button", { name: /43 with limited evidence/ }).click();
  const grid = page.getByRole("grid", { name: "Skills" });
  const first = await grid.getByRole("gridcell").first().getAttribute("aria-label");
  if (!first) throw new Error("Missing skill name");
  const skill = grid.getByRole("gridcell", { name: first, exact: true });
  await page.getByRole("button", { name: "Next", exact: true }).click();
  await expect(skill).toHaveCount(0);
  await expect(grid.getByRole("columnheader")).toContainText("43");
  await page.keyboard.press("/");
  await expect(page.getByRole("textbox", { name: "Filter skills" })).toBeFocused();
  await page.keyboard.insertText(first);
  await expect(skill).toBeVisible();
  await page
    .getByRole("navigation")
    .getByRole("button", { name: /^Skills/ })
    .click();
  await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();
  await expect(page.getByRole("gridcell", { name: "code-review", exact: true })).toBeVisible();
});

test("parking from a review requires confirmation and updates Home", async ({ page }) => {
  const home = await openHome(page, "unused-pile");
  await home.getByRole("button", { name: /1 worth parking/ }).click();
  const park = page.getByRole("button", { name: "Park…", exact: true });
  await park.click();
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await park.click();
  // An unrelated use arriving in the background must not dismiss the confirmation.
  await page.evaluate(() => {
    const harness = window.__harness!;
    const snapshot = harness.snapshot();
    const invocations = snapshot.invocations.map((stat, i) =>
      i
        ? stat
        : {
            ...stat,
            last_30_days: stat.last_30_days + 1,
            by_harness_30_days: {
              ...stat.by_harness_30_days,
              "claude-code": (stat.by_harness_30_days["claude-code"] ?? 0) + 1,
            },
          },
    );
    return harness.publish({ ...snapshot, invocations });
  });
  await page.getByRole("button", { name: "Park skill", exact: true }).click();
  await expect(park).toHaveCount(0);
  await page.getByRole("button", { name: "Review 1 remaining skill" }).click();
  await expect(page.getByRole("gridcell", { name: "schema-migration-check" })).toBeVisible();
  await expect(page.getByRole("gridcell", { name: "changelog-draft" })).toHaveCount(0);
  await page.getByRole("navigation").getByRole("button", { name: "Home" }).click();
  await expect(home.getByRole("button", { name: "Review 1 of 4", exact: true })).toBeVisible();
  await expect(home.getByRole("button", { name: "4 unused skills" })).toBeVisible();
});
