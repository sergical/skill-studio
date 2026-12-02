// Captures 2x stills of the real desktop UI for the launch and team-pack
// videos (src/launch). Needs the desktop Vite dev server; see capture/README.md.
// `node scripts/capture-launch.mjs` runs the launch flow; pass a flow name to run another.
// Writes capture/public/launch/<shot>.png, capture/public/launch/shots.json
// (element rects in CSS pixels, keyed by shot, then by label) and
// capture/public/launch/estate.json (every skill folder on the launch fixture's Mac).
import { mkdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

// Playwright comes from the desktop app's e2e setup.
const require = createRequire(new URL("../../../apps/desktop/package.json", import.meta.url));
const { chromium } = require("playwright");

const output = fileURLToPath(new URL("../capture/public/launch/", import.meta.url));
const base =
  process.env.SKILL_STUDIO_CAPTURE_URL ??
  new URL(
    `/@fs${fileURLToPath(new URL("../capture/index.html", import.meta.url))}`,
    "https://skill-studio.localhost",
  ).href;
const VIEWPORT = { width: 1440, height: 900 };
const only = process.argv[2] ?? null;
const rects = {};
mkdirSync(output, { recursive: true });

const browser = await chromium.launch();

async function open(query) {
  const context = await browser.newContext({
    viewport: VIEWPORT,
    deviceScaleFactor: 2,
    ignoreHTTPSErrors: true,
    colorScheme: "dark",
  });
  const page = await context.newPage();
  page.on("pageerror", (error) => process.stderr.write(`page error: ${error.message}\n`));
  await page.goto(`${base}?theme=dark&${query}`);
  await page.waitForFunction(() => window.__captureReady === true);
  // The mock has no saved agent choice, so the app opens on its first-run screen.
  const next = page.getByRole("button", { name: "Continue", exact: true });
  await next.waitFor({ timeout: 4000 }).catch(() => {});
  if (await next.isVisible().catch(() => false)) await next.click();
  await page.waitForTimeout(600);
  return page;
}

async function shot(page, name, { keepMouse = false } = {}) {
  if (!keepMouse) await page.mouse.move(2, 2);
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  await page.waitForTimeout(400);
  await page.screenshot({ path: `${output}${name}.png` });
  rects[name] = await page.evaluate(() => {
    const out = {};
    const nodes = document.querySelectorAll(
      'button, input, li[aria-label], [role="dialog"], [role="row"], h1, h2, h3, nav a, [aria-label]',
    );
    for (const element of nodes) {
      const rect = element.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) continue;
      const label = (element.getAttribute("aria-label") || element.textContent || "")
        .trim()
        .replace(/\s+/g, " ")
        .slice(0, 80);
      if (!label || out[label]) continue;
      out[label] = {
        x: Math.round(rect.x),
        y: Math.round(rect.y),
        w: Math.round(rect.width),
        h: Math.round(rect.height),
      };
    }
    // Named containers the videos lift out of the window.
    const named = {
      toast: document.querySelector("[data-sonner-toast]"),
      diff: document.querySelector("diffs-container"),
      "selection-bar": (() => {
        let el = [...document.querySelectorAll("button")].find((b) =>
          /^Park \d+$/.test(b.textContent.trim()),
        );
        while (el && !/selected/.test(el.textContent)) el = el.parentElement;
        return el;
      })(),
      "plan-first-step": document.querySelector('[role="alertdialog"] li'),
      "skipped-step": [...document.querySelectorAll('[role="alertdialog"] li')].find((row) =>
        row.textContent.includes("Skipped"),
      ),
      "dialog-summary": document.querySelector('[role="alertdialog"] p'),
      menu: document.querySelector('[role="menu"]'),
      "first-checkbox": document.querySelector('[role="row"][aria-rowindex] [role="checkbox"]'),
      "last-checkbox": [
        ...document.querySelectorAll('[role="row"][aria-rowindex] [role="checkbox"]'),
      ].at(-1),
      // The card under "What <agent> sees": the smallest box around "skills keep a description"
      // that is taller than one line.
      "listing-summary": (() => {
        let el = [...document.querySelectorAll("main span, main p, main div")].find(
          (node) => node.childElementCount === 0 && /keep a description/.test(node.textContent),
        );
        while (el && el.getBoundingClientRect().height < 60) el = el.parentElement;
        return el;
      })(),
      "home-agents": [...document.querySelectorAll("h2, h3")].find(
        (h) => h.textContent.trim() === "Agents",
      )?.parentElement?.parentElement,
      "home-lead": document.querySelector("main section, main [data-home-lead]"),
      sidebar: document.querySelector("aside nav, aside"),
    };
    for (const [label, element] of Object.entries(named)) {
      const rect = element?.getBoundingClientRect();
      if (rect && rect.width > 0) {
        out[label] = {
          x: Math.round(rect.x),
          y: Math.round(rect.y),
          w: Math.round(rect.width),
          h: Math.round(rect.height),
        };
      }
    }
    return out;
  });
  process.stdout.write(`${name}\n`);
}

// The launch fixture's skills as they lie on disk: one list per folder, for the
// launch video's opening. Each row has the month the skill was added, and flags:
// never used, used in the last 30 days, and from the pack one npx run installed.
const NPX_PACK = "skillhub/cloud";
function writeEstate(snapshot, claudeListing) {
  const everUsed = new Set(snapshot.invocations.map((item) => item.skill));
  const used = new Set(
    snapshot.invocations.filter((item) => item.last_30_days > 0).map((item) => item.skill),
  );
  const folders = new Map();
  for (const skill of snapshot.skills) {
    for (const copy of skill.deployments) {
      const cut = copy.path.lastIndexOf("/");
      const folder = copy.path.slice(0, cut).replace("/Users/demo", "~");
      const row = { name: copy.path.slice(cut + 1), added: skill.installed_at.slice(0, 10) };
      if (copy.symlink_is_broken) row.kind = "broken";
      else if (skill.spec_violations.length > 0) row.kind = "invalid";
      else if (copy.is_symlink) row.kind = "link";
      if (used.has(skill.name)) row.used = true;
      if (!everUsed.has(skill.name)) row.never = true;
      if (skill.source === NPX_PACK) row.pack = true;
      folders.set(folder, [...(folders.get(folder) ?? []), row]);
    }
  }
  const list = [...folders]
    .map(([path, rows]) => ({ path, rows: rows.sort((a, b) => a.name.localeCompare(b.name)) }))
    .sort((a, b) => b.rows.length - a.rows.length);
  const estate = {
    skills: snapshot.skills.length,
    used: snapshot.skills.filter((skill) => used.has(skill.name)).length,
    copies: list.reduce((sum, folder) => sum + folder.rows.length, 0),
    npxPack: NPX_PACK,
    npxPackSkills: snapshot.skills.filter((skill) => skill.source === NPX_PACK).length,
    // Claude Code's row of the listing the Agents page shows: what `skill-studio listing` prints.
    claudeListing,
    folders: list,
  };
  writeFileSync(`${output}estate.json`, `${JSON.stringify(estate, null, 2)}\n`);
  process.stdout.write(
    `estate: ${estate.skills} skills, ${estate.used} used, ${estate.copies} copies, ${list.length} folders, ${estate.npxPackSkills} from ${NPX_PACK}\n`,
  );
}

async function nav(page, label) {
  await page.locator("aside, nav").getByText(label, { exact: true }).first().click();
  await page.waitForTimeout(900);
}

const flows = {
  // The launch video, as one session on the crowded Mac: what Claude Code can read of it, one
  // broken link fixed, the npx pack removed, then every skill not used in 30 days parked.
  async launch() {
    const page = await open("scene=home&fixture=launch");
    await shot(page, "launch-home");
    writeEstate(
      await page.evaluate(() => window.__capture.snapshot()),
      await page.evaluate(async () => {
        const report = await window.__capture.listing();
        const row = report.listings.find((listing) => listing.harness === "claude-code");
        const count = (state) => row.entries.filter((entry) => entry.state === state).length;
        return {
          budget: row.budget,
          unit: row.budget_unit,
          fullSize: row.full_size,
          described: count("described"),
          truncated: count("truncated"),
          nameOnly: count("name_only"),
          omitted: count("omitted"),
          hidden: count("hidden"),
        };
      }),
    );
    await nav(page, "Agents");
    await shot(page, "launch-listing");

    await nav(page, "Home");
    await page.getByRole("button", { name: /^release-notes / }).click();
    const more = page.getByRole("button", { name: "More actions for Claude Code" });
    await more.waitFor();
    await page.waitForTimeout(600);
    await shot(page, "launch-skill");
    await more.click();
    const relink = page.getByRole("menuitem", { name: "Relink to the folder" });
    await relink.waitFor();
    await page.waitForTimeout(400);
    await shot(page, "launch-fix-menu", { keepMouse: true });
    await relink.click();
    await page.waitForTimeout(700);
    await shot(page, "launch-fixed");

    await nav(page, "Packs");
    const pack = page.getByRole("listitem", { name: NPX_PACK });
    // Bring the pack to the middle of the list, with its neighbors above and below.
    await pack.evaluate((row) => row.scrollIntoView({ block: "center" }));
    await page.waitForTimeout(500);
    await pack.hover();
    await page.waitForTimeout(300);
    await shot(page, "launch-packs", { keepMouse: true });
    await pack.getByRole("button", { name: "Remove", exact: true }).click();
    await page.getByRole("alertdialog").waitFor();
    await page.waitForTimeout(900);
    await shot(page, "launch-pack-remove-plan");
    await page
      .getByRole("alertdialog")
      .getByRole("button", { name: /^(Add|Update|Remove) \d+ skills?$/ })
      .click();
    await page.waitForTimeout(1500);
    await shot(page, "launch-pack-removed");
    await page.getByRole("alertdialog").getByRole("button", { name: "Close", exact: true }).click();
    await page.waitForTimeout(800);
    await shot(page, "launch-packs-after");

    await nav(page, "Home");
    await shot(page, "park-home-before");
    await page.getByRole("button", { name: /^\d+ unused$/ }).click();
    await page.waitForTimeout(900);
    await shot(page, "park-unused");
    // Check the first row, scroll to the end, and Shift-click the last row: the list selects
    // the whole range. The list renders only the rows near the viewport.
    const rows = page.locator('[role="row"][aria-rowindex]');
    await rows.nth(0).hover();
    await rows.nth(0).getByRole("checkbox").click();
    await page.waitForTimeout(300);
    await shot(page, "park-first-checked");
    await rows.first().evaluate((row) => {
      let scroller = row.parentElement;
      while (scroller && scroller.scrollHeight <= scroller.clientHeight + 1) {
        scroller = scroller.parentElement;
      }
      scroller?.scrollTo(0, scroller.scrollHeight);
    });
    await page.waitForTimeout(600);
    await rows.last().hover();
    await page.waitForTimeout(300);
    await shot(page, "park-scrolled", { keepMouse: true });
    await rows
      .last()
      .getByRole("checkbox")
      .click({ modifiers: ["Shift"] });
    await page.waitForTimeout(600);
    await shot(page, "park-selected");
    await page
      .getByRole("button", { name: /^Park \d+$/ })
      .last()
      .click();
    await page.waitForTimeout(700);
    await shot(page, "park-done");
    // Let the toast go before the next screens.
    await page.waitForTimeout(6000);
    await nav(page, "Home");
    await shot(page, "park-home");
    await nav(page, "Agents");
    await shot(page, "park-listing");
    await page.context().close();
  },

  // A coworker installs all eight skills from a repository they have not trusted before.
  async teamFirst() {
    const page = await open("scene=packs&fixture=team-first");
    await shot(page, "team-packs-before");
    await page.getByRole("button", { name: "Add from a repo" }).click();
    const sheet = page.getByRole("dialog", { name: "Add skill" });
    const source = sheet.getByLabel("Source", { exact: true });
    await source.focus();
    await shot(page, "team-source-empty");
    await source.fill("acme/team-skills");
    const install = sheet.getByRole("button", { name: "Install 8 skills" });
    await install.waitFor();
    await shot(page, "team-packs-typed");
    await sheet.getByText("skills.sh", { exact: true }).click();
    await sheet
      .getByLabel("Install method")
      .evaluate((element) => element.scrollIntoView({ block: "start" }));
    await shot(page, "team-add-plan");
    await install.click();
    const trust = sheet.getByRole("button", { name: "Trust repository and retry" });
    await trust.waitFor();
    await shot(page, "team-repo-trust");
    await trust.click();
    await sheet.waitFor({ state: "hidden" });
    await page.getByRole("listitem", { name: "acme/team-skills" }).waitFor();
    await shot(page, "team-add-done");
    await page.locator("[data-sonner-toast]").first().waitFor({ state: "hidden", timeout: 12000 });
    await shot(page, "team-packs-after");
    await nav(page, "Skills");
    await shot(page, "team-skills-after");
    await page.context().close();
  },

  // Weeks later: the author pushed changes, and the coworker edited one skill.
  async teamLater() {
    const page = await open("scene=packs&fixture=team-later");
    await shot(page, "later-packs");
    await page.getByRole("button", { name: "Check upstream" }).click();
    await page.waitForTimeout(1500);
    const teamRow = page.getByRole("listitem", { name: "acme/team-skills" });
    await teamRow.hover();
    await shot(page, "later-packs-checked", { keepMouse: true });
    await page
      .getByRole("listitem", { name: "acme/team-skills" })
      .getByRole("button", { name: "Update", exact: true })
      .click();
    await page.getByRole("alertdialog").waitFor();
    await page.waitForTimeout(900);
    await shot(page, "later-update-plan");
    await page
      .getByRole("alertdialog")
      .getByRole("button", { name: /^(Add|Update|Remove) \d+ skills?$/ })
      .click();
    await page.waitForTimeout(1500);
    await shot(page, "later-update-done");
    await page.getByRole("alertdialog").getByRole("button", { name: "Close", exact: true }).click();
    await page.waitForTimeout(1000);
    await page.getByRole("button", { name: "Check upstream" }).click();
    await page.waitForTimeout(1500);
    await teamRow.hover();
    await shot(page, "later-packs-new", { keepMouse: true });
    await page.getByRole("button", { name: "Add 1 new" }).click();
    await page.getByRole("alertdialog").waitFor();
    await page.waitForTimeout(900);
    await shot(page, "later-add-new-plan");
    await page
      .getByRole("alertdialog")
      .getByRole("button", { name: /^(Add|Update|Remove) \d+ skills?$/ })
      .click();
    await page.waitForTimeout(1500);
    await shot(page, "later-add-new-done");
    await page.context().close();
  },
};

try {
  for (const [name, flow] of Object.entries(flows)) {
    if (only ? only === name : name === "launch") await flow();
  }
} finally {
  await browser.close();
}
const file = `${output}shots.json`;
let previous = {};
try {
  previous = JSON.parse((await import("node:fs")).readFileSync(file, "utf8"));
} catch {}
writeFileSync(file, `${JSON.stringify({ ...previous, ...rects }, null, 2)}\n`);
