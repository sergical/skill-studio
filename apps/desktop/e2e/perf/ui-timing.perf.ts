// ============================================================================
// ui-timing - times the desktop app's main interactions on the dev harness.
// `pnpm --filter skill-studio run perf:ui` runs it and writes the summary; see
// docs/perf/README.md ("Desktop UI").
//
// Each test is one run of one flow on a new page. The first run of each flow
// warms the browser and is not counted.
// ============================================================================

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import type { BrowserContext, Page } from "@playwright/test";
import { openSkillPage, shipInPlugins, skillRow, toasts } from "../app-harness";
import { bootSample, installUiProbe, measure } from "./ui-probe";
import type { Sample } from "./ui-probe";

const RUNS = Number(process.env.PERF_UI_RUNS ?? 5);
const SAMPLES = process.env.PERF_UI_SAMPLES ?? "test-results/perf-ui/samples";
/** The default estate (every fixture skill: broken, outdated, parked, in packs) padded with
 * filler skills to 378, the middle size `perf:baseline` uses. The largest persona, `hoarder`
 * (250), keeps only healthy skills, so it has nothing to Fix, update or restore. */
const SKILL_COUNT = 378;
/** `returning` opens on Home, as for a user who passed the first-run screen before. */
const APP = `/?n=${SKILL_COUNT}&returning=1`;
/** One key that cuts the full list to 64 skills. */
const SEARCH_KEY = "v";

/** The manual copy with an unquoted colon in its frontmatter, the one problem Fix repairs. */
const FIX_SKILL = "release-notes-draft";
const RESTORE_SKILL = "code-review";
const PAGE_SKILL = "code-review";
const PACK = "getsentry/skills";
/** In the Universal folder, which pi reads. */
const SWITCH_SKILL = "test-flake-hunt";
const PARK_COUNT = 5;
/** How long the harness holds each remove call, about one real `npx skills remove`. */
const REMOVE_CALL_MS = 600;
/** Skills at the top of the list that keep a separate copy after a Remove, so their row stays. */
const LEAVES_A_COPY = [
  "api-contract-diff",
  "bundle-size-audit",
  "commit",
  "load-test-plan",
  "release-notes",
  "release-notes-draft",
];

/** A skill row, not a group header: only skill rows carry `aria-selected`. */
const SKILL_ROW = '[role="row"][aria-selected]';
const NAME_CELL = '[role="gridcell"]:nth-child(2) span.truncate';

type Flow = (page: Page, context: BrowserContext) => Promise<Record<string, Sample>>;

// --- Outcomes: run in the page on every frame, so each one stands alone. A toast fades in from
// opacity 0, so `opacityProperty` makes it count only once it is painted. ---------------------

function regionShown(doc: Document, label: string): Element | null {
  const region = doc.querySelector(`[aria-label="${label}"]`);
  return region?.checkVisibility() ? region : null;
}

/** The Skills heading and at least one skill row on screen. */
function skillsListed(doc: Document): Element | null {
  const heading = [...doc.querySelectorAll("h1")].some((h) => h.textContent?.trim() === "Skills");
  const grid = doc.querySelector('[role="grid"][aria-label="Skills"]');
  const row = grid?.querySelector('[role="row"][aria-selected]');
  return heading && row?.checkVisibility() ? grid : null;
}

/** The filter box holds `query` and the list has a row count other than `before`. The list
 * renders with the box's value (no deferred value), so a new count is the filtered list. */
function filtered(doc: Document, [query, before]: string[]): Element | null {
  const box = doc.querySelector<HTMLInputElement>('input[aria-label="Filter skills"]');
  const grid = doc.querySelector('[role="grid"][aria-label="Skills"]');
  if (box?.value !== query || !grid) return null;
  const count = grid.getAttribute("aria-rowcount");
  return count !== before && grid.querySelector('[role="row"][aria-selected]')?.checkVisibility()
    ? grid
    : null;
}

function toastSays(doc: Document, text: string): Element | null {
  return (
    [...doc.querySelectorAll('[aria-label^="Notifications"] [data-sonner-toast]')].find(
      (toast) =>
        toast.textContent?.includes(text) && toast.checkVisibility({ opacityProperty: true }),
    ) ?? null
  );
}

/** Each named row in the Skills grid shows Parked. */
function allParked(doc: Document, names: string[]): Element | null {
  const grid = doc.querySelector('[role="grid"][aria-label="Skills"]');
  if (!grid) return null;
  const rows = [...grid.querySelectorAll('[role="row"][aria-selected]')];
  const parked = names.every((name) => {
    const row = rows.find(
      (r) => r.querySelector('[role="gridcell"]:nth-child(2) span.truncate')?.textContent === name,
    );
    return [...(row?.querySelectorAll('[role="gridcell"]') ?? [])].some(
      (cell) => cell.textContent?.trim() === "Parked",
    );
  });
  return parked ? grid : null;
}

/** None of the named rows is in the Skills grid. */
function noneListed(doc: Document, names: string[]): Element | null {
  const grid = doc.querySelector('[role="grid"][aria-label="Skills"]');
  const cells = [...(grid?.querySelectorAll('[role="gridcell"]:nth-child(2) span.truncate') ?? [])];
  return cells.length > 0 && !cells.some((cell) => names.includes(cell.textContent ?? ""))
    ? grid
    : null;
}

/** "Restored" is in a toast and Activity no longer offers Restore. */
function restored(doc: Document): Element | null {
  const toast = [...doc.querySelectorAll('[aria-label^="Notifications"] [data-sonner-toast]')].find(
    (t) => t.textContent?.includes("Restored") && t.checkVisibility({ opacityProperty: true }),
  );
  const restore = [...doc.querySelectorAll("main button")].some(
    (b) => b.textContent?.trim() === "Restore",
  );
  return toast && !restore ? toast : null;
}

function headingShown(doc: Document, text: string): Element | null {
  return (
    [...doc.querySelectorAll("h1")].find(
      (h) => h.textContent?.trim() === text && h.checkVisibility(),
    ) ?? null
  );
}

function packListed(doc: Document, source: string): Element | null {
  const heading = [...doc.querySelectorAll("h1")].some((h) => h.textContent?.trim() === "Packs");
  const row = doc.querySelector(`main li[aria-label="${source}"]`);
  return heading && row?.checkVisibility() ? row : null;
}

function planShown(doc: Document): Element | null {
  const status = doc.querySelector('[role="alertdialog"] [role="status"]');
  return status && /^\d+ to update$/.test(status.textContent?.trim() ?? "") ? status : null;
}

function switchedOff(doc: Document, label: string): Element | null {
  return doc.querySelector(`[role="switch"][aria-label="${label}"][aria-checked="false"]`);
}

// --- Flows --------------------------------------------------------------------------------

async function openApp(page: Page, context: BrowserContext): Promise<void> {
  await installUiProbe(context);
  await page.goto(APP);
  await expect(page.getByRole("region", { name: "Your skills at a glance" })).toBeVisible();
}

/** Times the confirm in "Turn off for <agent>", from its click to the switch named `label` off. */
async function turnOff(page: Page, agent: string, label: string): Promise<Sample> {
  const row = page.getByRole("switch", { name: label, exact: true });
  await row.click();
  const confirm = page.getByRole("button", { name: `Turn off for ${agent}`, exact: true });
  await expect(confirm).toBeEnabled();
  const off = await measure(page, { outcome: switchedOff, arg: label, confirm: row }, () =>
    confirm.click(),
  );
  await expect(row).not.toBeChecked();
  return off;
}

function sidebar(page: Page, name: string | RegExp) {
  return page.getByRole("navigation").getByRole("button", { name, exact: true });
}

/** Removes `count` skills from the selection bar: the click on the confirm to the rows gone, and
 * to the outcome toast. The two run on their own pages, since `measure` waits for its outcome. */
async function removeFlow(page: Page, context: BrowserContext, count: number) {
  const samples: Record<string, Sample> = {};
  for (const until of ["rows", "done"] as const) {
    const each = until === "rows" ? page : await context.newPage();
    await openApp(each, context);
    await sidebar(each, /^Skills/).click();
    const grid = each.getByRole("grid", { name: "Skills" });
    await expect(grid).toBeVisible();
    const live = grid.locator(`${SKILL_ROW}:not(.text-text-tertiary)`);
    const names: string[] = [];
    for (let i = 0; names.length < count; i++) {
      const row = live.nth(i);
      const name = (await row.locator(NAME_CELL).textContent()) ?? "";
      if (LEAVES_A_COPY.includes(name)) continue;
      names.push(name);
      await row.focus();
      await each.keyboard.press("x");
    }
    await each.getByRole("button", { name: "Remove", exact: true }).click();
    const confirm = each.getByRole("alertdialog").getByRole("button", { name: /^Remove \d+$/ });
    await expect(confirm).toBeEnabled();
    await each.evaluate((ms) => window.__harness!.setLatency(ms), REMOVE_CALL_MS);
    const remove = () => confirm.click();
    samples[`remove-${count}-${until}`] =
      until === "rows"
        ? await measure(each, { outcome: noneListed, arg: names, confirm: grid }, remove)
        : await measure(
            each,
            {
              outcome: toastSays,
              arg: "Removed ",
              confirm: toasts(each).getByText(/^Removed /),
            },
            remove,
          );
  }
  return samples;
}

const FLOWS = {
  async browse(page, context) {
    await installUiProbe(context, { outcome: regionShown, arg: "Your skills at a glance" });
    await page.goto(APP);
    const home = await bootSample(
      page,
      page.getByRole("region", { name: "Your skills at a glance" }),
    );

    const skills = await measure(
      page,
      { outcome: skillsListed, arg: null, confirm: page.getByRole("grid", { name: "Skills" }) },
      () => sidebar(page, /^Skills/).click(),
    );
    await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();

    // One key on the full list, the keystroke that drops the most rows.
    const grid = page.getByRole("grid", { name: "Skills" });
    const filter = page.getByRole("textbox", { name: "Filter skills" });
    await filter.click();
    const fullCount = (await grid.getAttribute("aria-rowcount")) ?? "";
    const search = await measure(
      page,
      { outcome: filtered, arg: [SEARCH_KEY, fullCount], confirm: grid },
      () => filter.press(SEARCH_KEY),
    );
    const shown = Number(await grid.getAttribute("aria-rowcount"));
    expect(shown).toBeGreaterThan(1);
    expect(shown).toBeLessThan(Number(fullCount));

    await filter.fill(FIX_SKILL);

    const fix = await measure(
      page,
      {
        outcome: toastSays,
        arg: `Fixed ${FIX_SKILL}`,
        confirm: toasts(page).getByText(`Fixed ${FIX_SKILL}`),
      },
      () => skillRow(page, FIX_SKILL).getByRole("button", { name: "Fix" }).click(),
    );
    return {
      "app-open": home,
      "skills-open": skills,
      "skills-search": search,
      "row-fix": fix,
    };
  },

  async park(page, context) {
    await openApp(page, context);
    await sidebar(page, /^Skills/).click();
    const grid = page.getByRole("grid", { name: "Skills" });
    await expect(grid).toBeVisible();
    const live = grid.locator(`${SKILL_ROW}:not(.text-text-tertiary)`);
    const names: string[] = [];
    for (let i = 0; i < PARK_COUNT; i++) {
      const row = live.nth(i);
      names.push((await row.locator(NAME_CELL).textContent()) ?? "");
      await row.focus();
      await page.keyboard.press("x");
    }
    const park = await measure(page, { outcome: allParked, arg: names, confirm: grid }, () =>
      page.getByRole("button", { name: `Park ${PARK_COUNT}`, exact: true }).click(),
    );
    for (const name of names) {
      // The state icon says it too, for a screen reader.
      const note = skillRow(page, name).getByText("Parked", { exact: true }).last();
      await expect(note).toBeVisible();
    }
    return { "selection-park": park };
  },

  "remove-1": (page, context) => removeFlow(page, context, 1),
  "remove-10": (page, context) => removeFlow(page, context, 10),

  async restore(page, context) {
    await openApp(page, context);
    await sidebar(page, /^Skills/).click();
    await page.getByRole("textbox", { name: "Filter skills" }).fill(RESTORE_SKILL);
    await page.getByRole("gridcell", { name: new RegExp(`^${RESTORE_SKILL}( |$)`) }).click();
    await page.getByRole("button", { name: "More actions", exact: true }).click();
    await page.getByRole("menuitem", { name: "Remove" }).click();
    await expect(toasts(page).getByText("Removed")).toBeVisible();
    await sidebar(page, "Activity").click();
    const history = page.getByRole("main");
    await history.getByText("Removed", { exact: true }).hover();
    const restore = await measure(
      page,
      { outcome: restored, arg: null, confirm: toasts(page).getByText("Restored") },
      () => history.getByRole("button", { name: "Restore" }).click(),
    );
    await expect(history.getByRole("button", { name: "Restore" })).toHaveCount(0);
    return { "activity-undo": restore };
  },

  async "skill-page"(page, context) {
    await openApp(page, context);
    await sidebar(page, /^Skills/).click();
    await page.getByRole("textbox", { name: "Filter skills" }).fill(PAGE_SKILL);
    const cell = page
      .getByRole("grid", { name: "Skills" })
      .getByRole("gridcell", { name: new RegExp(`^${PAGE_SKILL}( |$)`) });
    const open = await measure(
      page,
      {
        outcome: headingShown,
        arg: PAGE_SKILL,
        confirm: page.getByRole("heading", { name: PAGE_SKILL, level: 1 }).first(),
      },
      () => cell.click(),
    );
    return { "skill-page-open": open };
  },

  async packs(page, context) {
    await openApp(page, context);
    const row = page.getByRole("main").getByRole("listitem", { name: PACK, exact: true });
    const packsOpen = await measure(page, { outcome: packListed, arg: PACK, confirm: row }, () =>
      sidebar(page, "Packs").click(),
    );
    const dialog = page.getByRole("alertdialog");
    const plan = await measure(
      page,
      { outcome: planShown, arg: null, confirm: dialog.getByRole("status") },
      () => row.getByRole("button", { name: "Update" }).click(),
    );
    await expect(dialog.getByRole("status")).toHaveText(/^\d+ to update$/);
    return { "packs-open": packsOpen, "pack-update-plan": plan };
  },

  async "agent-switch"(page, context) {
    await openApp(page, context);
    await openSkillPage(page, SWITCH_SKILL);
    await page.getByRole("button", { name: "Global", exact: true }).click();
    return { "agent-switch-off": await turnOff(page, "pi", "Global · pi") };
  },

  async "plugin-switch"(page, context) {
    await openApp(page, context);
    await openSkillPage(page, SWITCH_SKILL);
    await shipInPlugins(page, SWITCH_SKILL);
    return { "plugin-switch-off": await turnOff(page, "Codex", "Global · Codex plugin") };
  },
} satisfies Record<string, Flow>;

for (const [flow, run] of Object.entries(FLOWS)) {
  // Run 0 warms the browser and the server and is not counted.
  for (let index = 0; index <= RUNS; index++) {
    test(`${flow} #${index}`, async ({ page, context, browser }, info) => {
      const samples = await run(page, context);
      const dir = join(SAMPLES, info.project.name);
      mkdirSync(dir, { recursive: true });
      writeFileSync(
        join(dir, `${flow}-${index}.json`),
        JSON.stringify({
          flow,
          run: index,
          warmup: index === 0,
          browser: browser.version(),
          skillCount: SKILL_COUNT,
          samples,
        }),
      );
    });
  }
}
