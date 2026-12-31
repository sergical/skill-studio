#!/usr/bin/env node
// ============================================================================
// perf-ui - times the desktop app's main interactions on the dev harness and
// writes a JSON file and a Markdown summary. See docs/perf/README.md
// ("Desktop UI").
//
//   pnpm --filter skill-studio run perf:ui [--runs 5] [--project webkit|chromium]
//        [--out <file.json>] [--label <text>] [--check <earlier.json>]
//   pnpm --filter skill-studio run perf:ui --compare <earlier.json> <later.json>
//
// Paths are relative to the current folder; through `pnpm --filter` that is
// apps/desktop. The default --out is perf-results/ui-timing.json there, outside
// test-results/, which every Playwright run empties.
// --check and --compare print the change per interaction. They never fail on
// a time: the noise is not known yet. The exit code is Playwright's, so it
// fails only when an interaction did not reach its outcome.
// ============================================================================

import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { cpus, loadavg, release, totalmem, type } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const APP_DIR = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const SAMPLES = join(APP_DIR, "test-results/perf-ui/samples");

// Stable timing ID, flow name from docs/flows.md (null if none), and the measured step.
const INTERACTIONS = [
  ["app-open", null, "Open the app as a returning user → Home overview"],
  ["skills-open", null, "Home → Skills heading and a row"],
  ["skills-search", null, "Type v in Filter skills → shorter list"],
  ["row-fix", "Fix", "Click Fix on a Skills row → Fixed toast"],
  ["selection-park", "Park / unpark", "Park 5 from the selection bar → all 5 rows Parked"],
  ["remove-1-rows", "Remove + undo", "Confirm Remove 1 → row gone"],
  ["remove-1-done", "Remove + undo", "Confirm Remove 1 → Removed toast"],
  ["remove-10-rows", "Remove + undo", "Confirm Remove 10 → all 10 rows gone"],
  ["remove-10-done", "Remove + undo", "Confirm Remove 10 → Removed toast"],
  ["activity-undo", "Undo from Activity", "Restore removal → Restored toast and no Restore left"],
  ["skill-page-open", null, "Click an installed skill in Skills → page title"],
  ["packs-open", "List installed packs and their skills", "Home → getsentry/skills row in Packs"],
  ["pack-update-plan", "Update a pack, or every pack", "Click Update on one pack → plan count"],
  ["agent-switch-off", "Turn off for one agent", "Confirm Turn off for pi → switch off"],
  [
    "plugin-switch-off",
    "Turn off for one agent",
    "Confirm Turn off for Codex → plugin skill switch off",
  ],
];

const FLOW_NOTE = "Flow names follow `docs/flows.md`. A dash means the step has no matching row.";

function parseArgs(argv) {
  const args = {
    runs: 5,
    project: null,
    out: join(APP_DIR, "perf-results/ui-timing.json"),
    label: null,
  };
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const next = () => {
      const value = argv[++i];
      if (value === undefined) throw new Error(`${flag} needs a value`);
      return value;
    };
    if (flag === "--runs") args.runs = Number(next());
    else if (flag === "--project") args.project = next();
    else if (flag === "--out") args.out = next();
    else if (flag === "--label") args.label = next();
    else if (flag === "--check") args.check = next();
    else if (flag === "--compare") args.compare = [next(), next()];
    else if (flag === "--help" || flag === "-h") args.help = true;
    else throw new Error(`unknown argument ${flag}`);
  }
  if (!Number.isInteger(args.runs) || args.runs < 1)
    throw new Error("--runs takes a whole number from 1");
  return args;
}

/** Nearest-rank percentile, as `perf:baseline` reports it. With 5 runs, p95 is the slowest. */
function percentile(sorted, p) {
  return sorted[Math.max(0, Math.ceil((p / 100) * sorted.length) - 1)];
}

/** The middle value, or the mean of the two middle values. */
function median(sorted) {
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function stats(values) {
  if (values.some((value) => value === null)) return null;
  const sorted = [...values].sort((a, b) => a - b);
  return {
    median: median(sorted),
    p95: percentile(sorted, 95),
    min: sorted[0],
    max: sorted[sorted.length - 1],
    samples: values,
  };
}

function git(...args) {
  const result = spawnSync("git", args, { cwd: APP_DIR, encoding: "utf8" });
  return result.status === 0 ? result.stdout.trim() : null;
}

function readSamples() {
  const browsers = {};
  if (!existsSync(SAMPLES)) return browsers;
  for (const project of readdirSync(SAMPLES)) {
    const files = readdirSync(join(SAMPLES, project)).filter((file) => file.endsWith(".json"));
    const byInteraction = {};
    let version = null;
    let skillCount = null;
    for (const file of files.sort()) {
      const sample = JSON.parse(readFileSync(join(SAMPLES, project, file), "utf8"));
      version = sample.browser;
      skillCount = sample.skillCount;
      if (sample.warmup) continue;
      for (const [name, measured] of Object.entries(sample.samples)) {
        (byInteraction[name] ??= []).push({ run: sample.run, ...measured });
      }
    }
    const interactions = {};
    for (const [name, flow, step] of INTERACTIONS) {
      const runs = (byInteraction[name] ?? []).sort((a, b) => a.run - b.run);
      if (runs.length === 0) continue;
      interactions[name] = {
        flow,
        step,
        ms: stats(runs.map((r) => r.ms)),
        longTasks: stats(runs.map((r) => r.longTasks)),
        longTaskMs: stats(runs.map((r) => r.longTaskMs)),
        longFrames: stats(runs.map((r) => r.longFrames)),
        longestFrameMs: stats(runs.map((r) => r.longestFrameMs)),
        unsettled: runs.filter((r) => r.settled === false).length,
      };
    }
    const longTaskApi = Object.values(interactions).some((i) => i.longTasks !== null);
    browsers[project] = { version, skillCount, longTaskApi, interactions };
  }
  return browsers;
}

const cell = (value) => (value === null || value === undefined ? "n/a" : String(value));

function summary(results) {
  const lines = [
    `# Desktop UI timing${results.label ? `: ${results.label}` : ""}`,
    "",
    `Commit ${results.commit ?? "unknown"}${results.dirty ? " (uncommitted changes)" : ""}, ${results.date}.`,
    `${results.runs} counted run${results.runs === 1 ? "" : "s"} per interaction after 1 warm-up, ${results.durationSeconds} s in all.`,
    `${results.machine.cpu}, ${results.machine.cores} cores, ${results.machine.memoryGb} GB, ${results.machine.os}.`,
    `Load average before ${results.loadAverage.before}, after ${results.loadAverage.after}.`,
    "",
    FLOW_NOTE,
    "Times start at navigation for launch or at user input for other steps and end at the first frame showing the outcome.",
    "Long tasks are 50 ms or longer (Long Tasks API); long frames are animation-frame gaps of 50 ms or more.",
    `Each cell is the median. p95 is the nearest rank${results.runs < 20 ? `, so with ${results.runs} runs it is the slowest` : ""}.`,
  ];
  for (const [project, browser] of Object.entries(results.browsers)) {
    lines.push(
      "",
      `## ${project} ${browser.version ?? ""}`.trimEnd(),
      "",
      browser.longTaskApi
        ? `Estate: ${browser.skillCount} skills.`
        : `Estate: ${browser.skillCount} skills. This browser has no Long Tasks API, so only long frames are shown.`,
      "",
      "| Flow | Timed step | Median ms | p95 ms | Long tasks | Long-task ms | Long frames | Longest frame ms |",
      "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    );
    for (const [name, flow, step] of INTERACTIONS) {
      const row = browser.interactions[name];
      if (!row) continue;
      lines.push(
        `| ${flow ?? "—"} | ${step} | ${row.ms.median} | ${row.ms.p95} | ${cell(row.longTasks?.median)} | ${cell(row.longTaskMs?.median)} | ${row.longFrames.median} | ${row.longestFrameMs.median} |`,
      );
    }
    const busy = INTERACTIONS.filter(([name]) => browser.interactions[name]?.unsettled);
    if (busy.length)
      lines.push(
        "",
        `Started before the page settled (still had long frames after 5 s): ${busy
          .map(([name]) => `${name} ${browser.interactions[name].unsettled}×`)
          .join(", ")}.`,
      );
  }
  return `${lines.join("\n")}\n`;
}

function signed(value, unit = "") {
  if (value === null) return "n/a";
  return `${value > 0 ? "+" : ""}${value}${unit}`;
}

/** The change per interaction from `before` to `after`, as Markdown. Reports; never judges. */
function comparison(before, after, beforeName, afterName) {
  const lines = [
    `# Desktop UI timing: change`,
    "",
    `Before: ${beforeName} (commit ${before.commit ?? "unknown"}, ${before.date}, ${before.machine?.cpu ?? "unknown machine"}).`,
    `After: ${afterName} (commit ${after.commit ?? "unknown"}, ${after.date}, ${after.machine?.cpu ?? "unknown machine"}).`,
  ];
  if (before.machine?.cpu !== after.machine?.cpu)
    lines.push("", "The two runs come from different machines; their times do not compare.");
  lines.push(
    "",
    FLOW_NOTE,
    "Report only: nothing here fails the check until the noise is known.",
    "Long tasks marked ▲ rose above every earlier run's count. In 10 runs on one Mac each",
    "interaction kept one count, so a rise is worth a look.",
  );
  for (const [project, later] of Object.entries(after.browsers)) {
    const earlier = before.browsers?.[project];
    if (!earlier) continue;
    lines.push(
      "",
      `## ${project}`,
      "",
      "| Flow | Timed step | Median ms | Change | p95 ms | Long tasks (median) | Long frames (median) |",
      "| --- | --- | ---: | ---: | ---: | ---: | ---: |",
    );
    for (const [name, flow, step] of INTERACTIONS) {
      const a = earlier.interactions[name];
      const b = later.interactions[name];
      if (!a || !b) continue;
      const delta = b.ms.median - a.ms.median;
      const percent = a.ms.median ? Math.round((delta / a.ms.median) * 100) : null;
      const rose = a.longTasks && b.longTasks && b.longTasks.median > a.longTasks.max;
      const tasks =
        a.longTasks && b.longTasks
          ? `${a.longTasks.median} → ${b.longTasks.median}${rose ? " ▲" : ""}`
          : "n/a";
      lines.push(
        `| ${flow ?? "—"} | ${step} | ${a.ms.median} → ${b.ms.median} | ${signed(delta, " ms")} (${signed(percent, "%")}) | ${a.ms.p95} → ${b.ms.p95} | ${tasks} | ${a.longFrames.median} → ${b.longFrames.median} |`,
      );
    }
  }
  return `${lines.join("\n")}\n`;
}

/** Whether two paths name one file, also when they differ only in case on macOS. */
function sameFile(a, b) {
  if (!existsSync(b)) return false;
  const [first, second] = [statSync(a), statSync(b)];
  return first.dev === second.dev && first.ino === second.ino;
}

function readResults(path) {
  return JSON.parse(readFileSync(resolve(path), "utf8"));
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.help) {
    const header = readFileSync(fileURLToPath(import.meta.url), "utf8")
      .split("\n")
      .slice(2);
    const end = header.findIndex((line) => line.startsWith("// ===="));
    process.stdout.write(`${header.slice(0, end).join("\n")}\n`);
    return 0;
  }
  if (args.compare) {
    const [earlier, later] = args.compare;
    process.stdout.write(comparison(readResults(earlier), readResults(later), earlier, later));
    return 0;
  }

  const out = resolve(args.out);
  // Read the earlier file first: a run that writes over it would compare with itself.
  const earlier = args.check ? readResults(args.check) : null;
  if (args.check && sameFile(args.check, out))
    throw new Error("--check names the file this run writes; pass --out <another file>");

  const loadBefore = loadavg()[0].toFixed(2);
  const started = Date.now();
  rmSync(SAMPLES, { recursive: true, force: true });
  const playwright = spawnSync(
    "pnpm",
    [
      "exec",
      "playwright",
      "test",
      "-c",
      "playwright.perf.config.ts",
      ...(args.project ? ["--project", args.project] : []),
    ],
    {
      cwd: APP_DIR,
      stdio: "inherit",
      env: { ...process.env, PERF_UI_RUNS: String(args.runs), PERF_UI_SAMPLES: SAMPLES },
    },
  );
  const status = playwright.status ?? 1;

  const results = {
    schema: 1,
    label: args.label,
    commit: git("rev-parse", "--short", "HEAD"),
    dirty: (git("status", "--porcelain") ?? "") !== "",
    date: new Date(started).toISOString(),
    runs: args.runs,
    durationSeconds: Math.round((Date.now() - started) / 1000),
    machine: {
      cpu: cpus()[0]?.model ?? "unknown",
      cores: cpus().length,
      memoryGb: Math.round(totalmem() / 2 ** 30),
      os: `${type()} ${release()}`,
    },
    loadAverage: { before: loadBefore, after: loadavg()[0].toFixed(2) },
    browsers: readSamples(),
  };
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, `${JSON.stringify(results, null, 2)}\n`);
  const markdown = summary(results);
  writeFileSync(out.replace(/\.json$/, "") + ".md", markdown);
  process.stdout.write(`\n${markdown}\nWrote ${out} and its .md summary.\n`);
  if (earlier) process.stdout.write(`\n${comparison(earlier, results, args.check, args.out)}`);
  if (status !== 0)
    process.stderr.write(
      `Playwright exited ${status}: an interaction did not reach its outcome.\n`,
    );
  return status;
}

try {
  process.exitCode = main();
} catch (error) {
  process.stderr.write(`perf:ui: ${error instanceof Error ? error.message : String(error)}\n`);
  process.exitCode = 2;
}
