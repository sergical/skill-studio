# Performance measurements

The current baseline is provisional. Cargo was idle before each fixture. `baseline.json` records the check and a load snapshot taken during the large fixture. The final reference window follows wave 1. The CLI was built explicitly for this run.

Run `pnpm run perf:baseline` from the repository root. Set `CARGO_TARGET_DIR`
to the shared build folder first. The command builds release executables and
creates temporary homes with 20, 378, and 5,000 skills. It deletes these homes
after the run. It never selects the real home.

Each home uses `bench_estate::estate` and `FixtureBuilder`, seed 1. Two skills
are plugins in the Claude Code and Codex caches. Three shared skills have
invalid YAML. The estate generator places about 63% of skills globally and
places the rest in explicit projects. The JSON records the exact global count.
It includes shared skill links and variable name and description lengths.

The command records at least ten samples and reports the median, nearest-rank
p95, maximum, and raw samples. The JSON contains the commit, dirty state,
CPU, RAM, OS, compiler, build profile, seed, and cache state. The adjacent
Markdown file contains the same summary. Units are in metric names.

`core_scan_fresh_runtime_ms` creates a new runtime before each timed scan.
`core_scan_warm_runtime_ms` reuses one runtime. Neither clears the OS disk
cache. Fixture generation warms disk pages. These results do not claim cold
disk performance. CLI times include process launch and JSON serialization.
MCP times exclude initialize and include request and response serialization
on a persistent stdio connection. History uses an empty history folder.

Peak RSS is measured for each CLI command with the OS `time` tool. It is
process RSS, not combined desktop or webview memory. Desktop payload bytes
come from serializing `Some(SkillSnapshot)` from the real snapshot builder.
They do not measure paint time or UI responsiveness; `perf:ui` does (see
Desktop UI below). Paths in generated homes
can change payload sizes by a few bytes between runs.

The CI job uploads JSON and Markdown. It has no duration assertion and cannot
block a PR. Existing required job names are unchanged.

## Verification plan

| Issue                 | User flow                                             | Expectation                                                                  | Proof                                                                                  | Red before fix?                                               | Measured numbers                                       |
| --------------------- | ----------------------------------------------------- | ---------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- | ------------------------------------------------------------- | ------------------------------------------------------ |
| Baseline prerequisite | Read skills through core, CLI, MCP, and desktop IPC   | Repeatable release samples for all three fixture sizes                       | `pnpm run perf:baseline`                                                               | Baseline command and artifacts absent before this change      | See baseline JSON and Markdown                         |
| #224                  | Scan the owner's home                                 | Record actual home scan against 100 ms                                       | Owner must run the command against their home                                          | Not run: task safety rule forbids real-home access            | Fixture numbers do not close this issue                |
| #687                  | Add 5 skills from one pack                            | One `npx skills add` call for the whole set                                  | `write_spawn_count.rs` (#690); `tools/perf-writes.py`                                  | Yes: 5 calls on `main` before #690                            | 8.9 s → 5.5 s median, 5 → 1 calls                      |
| #687                  | Update 5 skills of one pack                           | One `npx skills update` call per scope                                       | `write_spawn_count.rs` (#690); `tools/perf-writes.py`                                  | Yes: 5 calls on `main` before #690                            | 8.4 s → 2.7 s median, 5 → 1 calls                      |
| Write baseline        | Park and unpark 5 skills                              | No `npx` call                                                                | `tools/perf-writes.py`                                                                 | Not applicable                                                | 0.45 s and 0.12 s median, 0 calls                      |
| Desktop rescan        | Rescan the owner's home (529 skills), nothing changed | No `SKILL.md` read, hash or token count for an unchanged folder (`ScanMemo`) | `scan_work_count.rs`, `a_rescan_with_a_scan_memo_reads_only_the_skill_md_that_changed` | Yes: 400 `SKILL.md` reads on the second scan without the memo | Scan step 1,350 → 350 ms; CPU per rebuild 1.5 → 0.65 s |

Lifecycle transitions are in `docs/state-machines.md`; user flows are in
`docs/flows.md`.

CLI, MCP and desktop scans have no time budget by default, so they read every
root of a large fixture. `read_timeout_ms` limits only the wait for the shared
lease; `scan_budget_ms` (CLI `--scan-budget-ms`) is the only scan time limit,
and the runner does not set it. The JSON records CLI status,
MCP status and skill counts, and every desktop sample's skill count and `scan_partial`. The Markdown summary labels mixed desktop counts or completeness. Check these fields before comparing
results. A partial scan is not a complete inventory benchmark.

The runner copies each executable out of the shared target folder before it
measures it. Other worktrees can then build without replacing that executable
during the sample run. Before measurement, it checks each copy's embedded build
marker against this run's source SHA and unique build token. A mismatch stops
the run. The JSON records each verified marker and executable SHA-256.
Timing still includes contention from other processes.

The committed baseline predates these checks. Its executable identities and
per-sample desktop completeness were not recorded and cannot be recovered.
Its numbers remain historical, provisional measurements. New runs record these
fields and pass `--runs` to the desktop example. Run
`python3 tools/perf-baseline.py --check` to check the runner without a baseline.

The profile metadata records the copied executable hash, source commit, load average, Cargo process counts before and after, and `DEVELOPER_DIR`. The commands in `profile.md` generate the folded stacks and SVG from the same trace as the summary table. These derived files are not committed.

## Write jobs

`perf:baseline` times reads only. `tools/perf-writes.py` times write jobs:
`pack add`, `pack update --all`, `park` and `unpark` of 5 skills from one
pack, through a built CLI and the real `npx skills`. Run it by hand:

```bash
cargo build --workspace --all-features --bins
python3 tools/perf-writes.py --cli target/debug/skill-studio --label "$(git rev-parse --short HEAD)"
```

The pack is a local bare git repo served by `git http-backend` on loopback, so
no number depends on GitHub or the network. Setup git runs with `GIT_*`
cleared and no global config. Each run uses a new temporary home whose npm
cache (`<home>/.npm`, the one the CLI points `npx` at) is warmed before the
first timed job. Upstream gets a new revision before each `pack update`, and
the script stops unless the update brought it in. A wrapper on `PATH` counts
the `npx` calls of each job. The count is the deterministic part, and
`crates/skill-studio-core/tests/write_spawn_count.rs` (#690) checks it on
every commit. The times are for one machine and are not compared in CI; a
`cargo` build running at the same time doubles them.

`npx skills@1.8.1` writes no lock row for a loopback git URL, so the script
writes the rows it writes for a remote git source after `pack add`, with each
folder's hash as `npx skills` computes it (its own `computeSkillFolderHash`). Without them `pack update` finds no pack, and with an
empty hash `npx skills update` skips the skill without fetching.

Measured on 2026-11-19, Apple M3 Max, debug builds, idle machine, 5 runs,
medians: with `main` before #690, `pack add` 8.9 s (5 `npx` calls) and
`pack update` 8.4 s (5 calls); with #690, 5.5 s (1 call) and 2.7 s (1 call).
`park` and `unpark` take 0.45 s and 0.12 s and run no `npx`.

## Desktop UI

`pnpm --filter skill-studio run perf:ui` times the main interactions of the
desktop app on the dev harness, in WebKit (the engine of the Tauri window on
macOS) and Chromium:

| Interaction        | From                              | To (first painted frame that shows it)    |
| ------------------ | --------------------------------- | ----------------------------------------- |
| `app-open`         | navigation start                  | Home's "Your skills at a glance"          |
| `skills-open`      | click Skills in the sidebar       | the Skills heading and a skill row        |
| `skills-search`    | press `v` in empty Filter skills  | the list with its new, shorter row count  |
| `row-fix`          | click Fix on a Skills row         | the "Fixed" toast                         |
| `selection-park`   | click Park 5 in the selection bar | all 5 rows show Parked                    |
| `activity-undo`    | click Restore in Activity         | the "Restored" toast, and no Restore left |
| `skill-page-open`  | click a skill row                 | the skill page title                      |
| `packs-open`       | click Packs in the sidebar        | the `getsentry/skills` pack row           |
| `pack-update-plan` | click Update on that pack         | the plan's "N to update" count            |

The app opens as a returning user (`?returning=1`, a saved agent choice), so
`app-open` is one interval from navigation start to Home, with no first-run
screen in it.

`skills-search` times one keystroke on the full list: `v` cuts the 372 rows
to 64 skills. The first key a user types is the one that redraws the most. A
whole name typed by Playwright would mostly time Playwright's own pace, about
13 ms a key.

How it times. Playwright's own waits poll at 100 to 1,000 ms steps, too
coarse for a click. A probe in the page (`apps/desktop/e2e/perf/ui-probe.ts`)
checks the outcome on every animation frame, from the timestamp of the
trusted pointer, key or input event to the frame that paints the outcome.
Then the run checks the same outcome with the role and name locators the e2e
specs use, and fails if the two find different elements. A toast fades in
from opacity 0, so it counts only once it is painted. Before each action the
run waits until the page had no long frame for 300 ms; a sample that started
on a busy page after 5 s of waiting is counted and named in the summary. Each
interaction also records:

- **Long tasks**: tasks of 50 ms or more that overlap it, from the Long Tasks
  API, as a count and a total. Chromium has the API; WebKit does not, so its
  long-task columns read `n/a`.
- **Long frames**: gaps of 50 ms or more between animation frames, and the
  longest gap. Both browsers have these.

The data is fixed: the default harness estate padded to 378 skills (`?n=378`),
the middle size `perf:baseline` uses. It keeps every fixture skill that the
interactions need: a broken frontmatter for Fix, outdated skills and packs for
the update plan, and `code-review` to remove and restore. The largest persona,
`hoarder` (250 skills), keeps only healthy skills, so it has nothing to fix or
update.

Each flow runs on a new page in a new browser context, one at a time. The
first run of each flow is a warm-up and is not counted; then `--runs` runs
(default 5) are. The summary gives the median and the nearest-rank p95 (with
fewer than 20 runs, the slowest run). The app is a development build served
as files, as the Tauri window loads it; the harness needs a development
build, so React runs its development build too. Compare one run with another,
not with the packaged app.

```bash
# Run (about 1.5 minutes for 5 runs in both browsers); writes
# apps/desktop/perf-results/ui-timing.json and ui-timing.md
pnpm --filter skill-studio run perf:ui

# One browser, more runs, a named file, and the change from an earlier file
pnpm --filter skill-studio run perf:ui --project webkit --runs 10 \
  --out perf-results/after.json --check perf-results/before.json

# Compare two files without running
pnpm --filter skill-studio run perf:ui --compare before.json after.json
```

Paths are relative to `apps/desktop`. Keep results in `perf-results/`
(ignored by git): every Playwright run empties `test-results/`. `--check`
reads the earlier file before the run and refuses the file the run writes.
The run builds the app into
`test-results/perf-ui/dist` and serves it on port 1450 (`PERF_UI_PORT`), and
stops the server when it ends. It is its own Playwright config
(`apps/desktop/playwright.perf.config.ts`), so `test:e2e` does not run it.

`--check` and `--compare` print the change in median and p95 per interaction.
They never fail on a time until two weeks of data show the noise. The exit
code is Playwright's: it fails only when an interaction never reached its
outcome. A long-task count is marked ▲ when its median rose above every
earlier run's count. In 10 runs on an Apple M3 Max (2026-12-01, load average
7 to 11), Chromium gave each interaction the same long-task count in every
run: 1 for `app-open`, `skills-open`, `skills-search` and `selection-park`,
0 for the rest. That holds for one machine only: on a slower CI runner, Fix's
45 to 53 ms would put a 30 to 40 ms task over 50 ms. So the count does not
fail the check either, until runs on the CI runner show it holds there too.
