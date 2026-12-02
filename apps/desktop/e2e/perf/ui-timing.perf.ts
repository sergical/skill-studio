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
import { skillRow, toasts } from "../app-harness";
import { bootSample, installUiProbe, measure } from "./ui-probe";
import type { Sample } from "./ui-probe";

const RUNS = Number(process.env.PERF_UI_RUNS ?? 5);
const SAMPLES = process.env.PERF_UI_SAMPLES ?? "test-results/perf-ui/samples";
/** The default estate (every fixture skill: broken, outdated, parked, in packs) padded with
 * filler skills to 378, the middle size `perf:baseline` uses. The largest persona, `hoarder`
 * (250), keeps only healthy skills, so it has nothing to Fix, update or restore. */
const SKILL_COUNT = 378;
const APP = `/?n=${SKILL_COUNT}`;

/** The manual copy with an unquoted colon in its frontmatter, the one problem Fix repairs. */
const FIX_SKILL = "release-notes-draft";
const RESTORE_SKILL = "code-review";
const PAGE_SKILL = "code-review";
const PACK = "getsentry/skills";
const PARK_COUNT = 5;

/** A skill row, not a group header: only skill rows carry `aria-selected`. */
const SKILL_ROW = '[role="row"][aria-selected]';
const NAME_CELL = '[role="gridcell"]:nth-child(2) span.truncate';

type Flow = (page: Page, context: BrowserContext) => Promise<Record<string, Sample>>;

// --- Outcomes: run in the page on every frame, so each one stands alone. ---------------------

function continueReady(doc: Document): Element | null {
  return (
    [...doc.querySelectorAll("button")].find(
      (b) => b.textContent?.trim() === "Continue" && !b.disabled && b.checkVisibility(),
    ) ?? null
  );
}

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

/** The filter box holds `name` and the list shows that skill's rows and no other. */
function filteredTo(doc: Document, name: string): Element | null {
  const box = doc.querySelector<HTMLInputElement>('input[aria-label="Filter skills"]');
  const grid = doc.querySelector('[role="grid"][aria-label="Skills"]');
  if (box?.value !== name || !grid) return null;
  const names = [...grid.querySelectorAll('[role="row"][aria-selected]')].map(
    (row) => row.querySelector('[role="gridcell"]:nth-child(2) span.truncate')?.textContent,
  );
  return names.length > 0 && names.every((shown) => shown === name) && grid.checkVisibility()
    ? grid
    : null;
}

function toastSays(doc: Document, text: string): Element | null {
  return (
    [...doc.querySelectorAll('[aria-label^="Notifications"] [data-sonner-toast]')].find(
      (toast) => toast.textContent?.includes(text) && toast.checkVisibility(),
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

/** "Restored" is in a toast and Activity no longer offers Restore. */
function restored(doc: Document): Element | null {
  const toast = [...doc.querySelectorAll('[aria-label^="Notifications"] [data-sonner-toast]')].find(
    (t) => t.textContent?.includes("Restored") && t.checkVisibility(),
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

// --- Flows --------------------------------------------------------------------------------

async function openApp(page: Page, context: BrowserContext): Promise<void> {
  await installUiProbe(context);
  await page.goto(APP);
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("region", { name: "Your skills at a glance" })).toBeVisible();
}

function sidebar(page: Page, name: string | RegExp) {
  return page.getByRole("navigation").getByRole("button", { name, exact: true });
}

/** Two timed steps as one: their times, long tasks and long frames add up. */
function joined(a: Sample, b: Sample): Sample {
  return {
    ms: a.ms + b.ms,
    longTasks: a.longTasks === null || b.longTasks === null ? null : a.longTasks + b.longTasks,
    longTaskMs: a.longTaskMs === null || b.longTaskMs === null ? null : a.longTaskMs + b.longTaskMs,
    longFrames: a.longFrames + b.longFrames,
    longestFrameMs: Math.max(a.longestFrameMs, b.longestFrameMs),
  };
}

const FLOWS = {
  /** App open to Home, the Skills list, search, then Fix on the row the search found. */
  async browse(page, context) {
    await installUiProbe(context, { outcome: continueReady, arg: null });
    await page.goto(APP);
    const proceed = page.getByRole("button", { name: "Continue" });
    // The harness always shows the first-run screen; a returning user never sees it, so the
    // time spent on it is left out: navigation to Continue ready, plus Continue to Home ready.
    const firstScreen = await bootSample(page, proceed);
    const home = await measure(
      page,
      {
        outcome: regionShown,
        arg: "Your skills at a glance",
        confirm: page.getByRole("region", { name: "Your skills at a glance" }),
      },
      () => proceed.click(),
    );

    const skills = await measure(
      page,
      { outcome: skillsListed, arg: null, confirm: page.getByRole("grid", { name: "Skills" }) },
      () => sidebar(page, /^Skills/).click(),
    );
    await expect(page.getByRole("heading", { name: "Skills", level: 1 })).toBeVisible();

    // The name goes in as one input event, as a paste does. Typed key by key, Playwright's own
    // pace (about 13 ms a key, 240 to 280 ms for this name) would hide the app's time.
    const filter = page.getByRole("textbox", { name: "Filter skills" });
    await filter.click();
    const search = await measure(
      page,
      { outcome: filteredTo, arg: FIX_SKILL, confirm: skillRow(page, FIX_SKILL) },
      () => filter.fill(FIX_SKILL),
    );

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
      "app-open": joined(firstScreen, home),
      "skills-open": skills,
      "skills-search": search,
      "row-fix": fix,
    };
  },

  /** Park several skills at once from the selection bar. */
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
      await expect(skillRow(page, name).getByText("Parked", { exact: true })).toBeVisible();
    }
    return { "selection-park": park };
  },

  /** Remove a skill, then Restore it from Activity. */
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

  /** Open a skill's page from the Skills list. */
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

  /** Open Packs, then the update plan for one pack. */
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
