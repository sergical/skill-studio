# Performance measurements

The current baseline is provisional. Cargo was idle before each fixture. `baseline.json` records the check and a load snapshot taken during the large fixture. The final reference window follows wave 1. The CLI was built explicitly for this run.

Run `pnpm run perf:baseline` from the repository root. The command builds the release executables in the worktree and
creates temporary homes with 20, 378, and 5,000 skills. It deletes these homes
after the run. To reuse an existing release built with `SKILL_STUDIO_PERF_BUILD`, pass
`--built-id "$(target/release/skill-studio --perf-build-id)"` to the Python runner.
It checks the source commit and the marker in each executable before measuring.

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

The CI job (`.github/workflows/performance.yml`) uploads JSON and Markdown. It
runs on every push to main and by hand. A pull request runs it only when it
changes the workflow, the runner script or the two measured examples. It has no
duration assertion and cannot block a PR. Existing required job names are unchanged.

## Verification plan

| Issue                 | User flow                                             | Expectation                                                                  | Proof                                                                                  | Red before fix?                                               | Measured numbers                                       |
| --------------------- | ----------------------------------------------------- | ---------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- | ------------------------------------------------------------- | ------------------------------------------------------ |
| Baseline prerequisite | Read skills through core, CLI, MCP, and desktop IPC   | Repeatable release samples for all three fixture sizes                       | `pnpm run perf:baseline`                                                               | Baseline command and artifacts absent before this change      | See baseline JSON and Markdown                         |
| #224                  | Scan the owner's home                                 | Record actual home scan against 100 ms                                       | Owner must run the command against their home                                          | Not run: task safety rule forbids real-home access            | Fixture numbers do not close this issue                |
| #687                  | Add 5 skills from one pack                            | One `npx skills add` call for the whole set                                  | `tools/perf-writes.py`                                                                 | Yes: 5 calls on `main` before #690                            | 8.9 s → 5.5 s median, 5 → 1 calls                      |
| #687                  | Update 5 skills of one pack                           | One `npx skills update` call per scope                                       | `tools/perf-writes.py`                                                                 | Yes: 5 calls on `main` before #690                            | 8.4 s → 2.7 s median, 5 → 1 calls                      |
| Write baseline        | Park and unpark 5 skills                              | No `npx` call                                                                | `tools/perf-writes.py`                                                                 | Not applicable                                                | 0.45 s and 0.12 s median, 0 calls                      |
| Desktop rescan        | Rescan the owner's home (529 skills), nothing changed | No `SKILL.md` read, hash or token count for an unchanged folder (`ScanMemo`) | `scan_work_count.rs`, `a_rescan_with_a_scan_memo_reads_only_the_skill_md_that_changed` | Yes: 400 `SKILL.md` reads on the second scan without the memo | Scan step 1,350 → 350 ms; CPU per rebuild 1.5 → 0.65 s |

Lifecycle transitions are in `docs/state-machines.md`; user flows are in
`docs/flows.md`.

CLI, MCP and desktop scans have no time budget by default, so they read every
root of a large fixture. `read_timeout_ms` limits only the wait for the shared
lease; `scan_budget_ms` (CLI `--scan-budget-ms`) is the only scan time limit,
and the runner does not set it. Every fresh and warm core scan, CLI scan,
MCP scan and desktop snapshot must cover the fixture's full skill count.
A partial scan, a failed call or a count mismatch stops the run before it
writes either report. For paged CLI and MCP answers, `page.total` counts the
inventory and `page.returned` counts the rows in this response. The timed
operation is one round trip. Doctor may exit 1 with findings when it has
checked the full fixture.

Run `cargo test --workspace --all-features scan_work_count:: -- --nocapture`
to see file reads and bytes for the full scan and the inventory used by usage
reports at 400 and 4,000 skills. Each successful content read counts once,
including a second read of the same file. Bytes are the payloads returned
by those reads. Each query returns every skill name on disk. With seed 1, each
read 400 files (133,113 bytes) at 400 skills and 4,000 files (1,339,527 bytes)
at 4,000 skills.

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

## Write jobs

`perf:baseline` times reads only. `tools/perf-writes.py` times write jobs:
`pack add`, `pack update --all`, `park` and `unpark` of 5 skills from one
pack, through a built CLI and the real `npx skills`. Run it by hand:

```bash
cargo build --workspace --all-features --bins
python3 tools/perf-writes.py --cli target/debug/skill-studio --label "$(git rev-parse --short HEAD)"
```

It writes `docs/perf/writes.json` and `docs/perf/writes.md` unless `--out`
names another file. The launch run is saved under
[`launch-2026-12-02/`](launch-2026-12-02/writes.md).

The pack is a local bare git repo served by `git http-backend` on loopback, so
no number depends on GitHub or the network. Setup git runs with `GIT_*`
cleared and no global config. Each run uses a new temporary home whose npm
cache (`<home>/.npm`, the one the CLI points `npx` at) is warmed before the
first timed job. Upstream gets a new revision before each `pack update`, and
the script stops unless the update brought it in. A wrapper on `PATH` counts
the `npx` calls of each job. The count is the deterministic part. The times are for one machine and are not compared in CI; a
`cargo` build running at the same time doubles them.

`npx skills@1.13.1` writes no lock row for a loopback git URL, so the script
writes the rows it writes for a remote git source after `pack add`, with each
folder's hash as `npx skills` computes it (its own `computeSkillFolderHash`). Without them `pack update` finds no pack, and with an
empty hash `npx skills update` skips the skill without fetching.

Measured on 2026-11-19, Apple M3 Max, debug builds, idle machine, 5 runs,
medians: with `main` before #690, `pack add` 8.9 s (5 `npx` calls) and
`pack update` 8.4 s (5 calls); with #690, 5.5 s (1 call) and 2.7 s (1 call).
`park` and `unpark` take 0.45 s and 0.12 s and run no `npx`.

## Many skills in one call

`tools/perf-park.py` times `park`, `unpark`, their Undo and the MCP preview (`park` with
`dry_run`) of 100 skills named in one call, through a built CLI and one
`skill-studio mcp` process. Each sample starts from a new home made by
`tools/agent-bench/realistic_home.py` (140 global skills, 90 projects;
`--global-only` removes the projects). Give `--cli` twice to compare two
builds: the order alternates from run to run. The run stops when a call runs
`npx`, writes another number of history events than one per skill, or leaves
a skill where it was. Each Undo must also restore the starting files and
link targets. The second Park sets up Turn on and is excluded from the times.

```bash
python3 tools/perf-park.py --cli base=/path/to/main/skill-studio \
  --cli change=target/debug/skill-studio --out target/perf-park
```

Measured on 2026-12-30 on a 16-core Linux server, debug builds, 5 runs,
medians, 90 projects, before and after one write session per call (#1006):
the preview 13.0 s and 0.5 s, MCP `park` 2.8 s and 0.9 s, MCP `unpark` 3.3 s
and 1.2 s. Release builds: 4.7 s and 0.2 s, 2.5 s and 0.8 s, 2.5 s and 1.1 s.

`--desktop` in place of `--cli` times the app's bulk Park, Turn on and Undo:
what `park_skills`, `unpark_skills` and `restore_skill_events` run for those skills,
called by the desktop crate's `perf_snapshot` example in a process of its
own. The time includes the runtime each command builds and leaves out the
list refresh that follows in the app. The example writes only to the home
that both `HOME` and `SKILL_STUDIO_FIXTURE` name; the runner sets them.

```bash
cargo build --workspace --all-features --example perf_snapshot
python3 tools/perf-park.py --desktop change=target/debug/examples/perf_snapshot \
  --size 10 --out target/perf-park
```

Same server and date, release builds, before and after the app shares that
session: bulk Park of 100 skills 3.3 s and 0.7 s, bulk Turn on 3.7 s and
1.0 s; of 10 skills 0.28 s and 0.13 s, 0.29 s and 0.11 s.

## Cleanup flows

The runner also measures MCP pack preview, install and update in a separate
fresh home. Before that, it does a whole tidy-up there (`mcp.tidy_*`):
`overview`, the names of the unused skills from `skills`, one `park` of those
and of every extra copy `overview` found, then one `undo`. The run stops
unless each skill and copy moved and Undo brought every folder and link back.
For packs it requests eight skills, checks the preview left no folders
or history, installs them and checks each updated file against a new Git
revision. It uses `install` when available and `pack_add` on older builds.
It supplies the local Git lock entries as in the write jobs above.

`tools/perf-flows.py` measures what each CLI and MCP cleanup flow costs:
the reads a CLI user starts a tidy-up with (`library`, `diagnose`, and
`diagnose` with `limit 0` and `count_by kind`), Remove, Turn off for one
agent (check and confirm), Split, Fix on a header with an unquoted `: `,
Set invocation (check and set, CLI only), and Park then Unpark. Each step that changes
files except Fix and Park is followed by its Undo (`restore` in the CLI,
`undo` in MCP), and the Undo is measured as its own step; Unpark
undoes Park, and in MCP `undo` then reverses the Unpark with its handle.
MCP Remove measures the `skill` lookup, file preview, removal by ref and
`undo` separately. On older builds it requests the full ID and calls
`restore_event`. Only the removal itself can run the installer.
In MCP, Turn off is one `turn_off` call undone with `undo`, then `turn_on`
after a second, unmeasured `turn_off`; Split, Fix and `set_review` are each
undone with `undo`; `set_mode` and its `undo` take the place of Set invocation. The run
stops if Fix repairs nothing, and if Park, Unpark, `undo`, `turn_off`,
`turn_on`, `set_mode`, `split`, `fix` or `set_review` runs `npx` even once. It
drives the built CLI and one `skill-studio mcp` process per run (kept open,
as an agent keeps it), with the real `npx skills@1.13.1` and the local pack,
`npx` wrapper and clean environment of `tools/perf-writes.py`.

Each run uses a new temporary home shaped like a real one
(`tools/agent-bench/realistic_home.py`, seeded; the owner's home had 89
projects and 189 skills on 2026-12-01): 90 projects that Skill Studio finds
through Claude Code transcripts naming them as `cwd`, 140 global skills and
40 project skills, 30 days of uses, 3 duplicates, 3 broken headers, 3
broken links, and 25 skills with spec warnings. Then 2 skills with broken
YAML for Fix and 8 pack skills added with `pack add` and tracked: 190 skills
in all. Until 2026-12-01 the home had 388 filler skills and no projects, so
no answer carried the project list that every answer carries on a real
machine. The CLI steps use 4 pack skills and the MCP steps the other 4.
Each home sits at a 64-character path under `/tmp` on every machine: the
read answers fill a byte budget per page with the real paths, before the
runner normalises them, so a shorter temporary path would fit more rows on
the first page and the numbers would differ between macOS and Linux.

For each step it records:

- **Deterministic metrics**, the same on every run: `npx` calls (the
  wrapper's log), journal events written (rows added to the home's
  `events.sqlite3`), answer bytes, and for MCP model bytes. Answer bytes are
  the CLI's raw `--json` stdout, and for MCP the whole `tools/call` response
  line the server writes (without its newline): the most a model can read,
  as in Codex code mode and ChatGPT Apps, which read both copies of the
  result. Model bytes are what Claude Code, VS Code and Codex direct calls
  give the model: `structuredContent` as compact JSON
  (`json.dumps(..., separators=(",", ":"), ensure_ascii=False)`), or the
  text block when the result is an error, as Claude Code does (see the
  client table in [apps/mcp/README.md](../../apps/mcp/README.md)). Before
  counting, the temp home path (also
  percent-encoded, as in deployment ids) becomes `/Users/someone`, the pack
  URL gets port 65535, and timestamps become one fixed time, so the size does
  not depend on the temp path, the server port or the clock; the run stops if
  an answer still names the temp folder. Ids keep their real, fixed width.
  Request ids start at 100, so they add the same bytes to every answer.
  Model bytes are the token proxy: the summary shows bytes / 4 next to
  them, labelled as an estimate.
- **Connect metrics** (`mcp.connect.*`), once per MCP run: `tools` (how
  many tools `tools/list` returns), `tools_list_bytes` (the `tools` list as
  compact JSON: names, descriptions and schemas an agent loads) and
  `instructions_bytes` (the server instructions from `initialize`). They
  are deterministic and checked like the others.
- **Timings**: wall time per step, median and p95 over the runs (`--runs`,
  default 5). They include process start for the CLI, not for MCP.

Run it from the repository root:

```bash
cargo build --workspace --all-features --bins
python3 tools/perf-flows.py --cli target/debug/skill-studio --label "$(git rev-parse --short HEAD)" --check
```

`tools/perf-history-cache.py --base <old build> --change <new build>` times the
MCP reads that count uses, twice each, over generated session history in a
temporary home. Run it for a change to how history is read or cached.

It writes `target/perf-flows/flows.json` and `flows.md` (`--out` moves
them). A run of 3 took 6.5 minutes on an Apple M3 Max with debug builds and
other builds running; each command scans 90 projects.

- `--check` exits 1 when any deterministic metric is higher than
  [`flows-baseline.json`](flows-baseline.json), and names the metric, the old
  and the new value. It also fails when a baseline metric was not measured
  (a step renamed or dropped). A metric the baseline lacks is listed and not
  checked. A lower value passes; update the baseline to keep the gain.
- `--compare <earlier flows.json>` prints each step's median and p95 before
  and now, with the change. It never fails a run: timings move with machine
  load (the committed baseline's run had a load average near 100 from other
  builds). In CI, the timing gate below judges them.
- `--from-results <flows.json>` checks or compares a saved result without
  measuring again.
- `--update-baseline` rewrites `flows-baseline.json` from this run (not
  together with `--check`). Do it
  only in a PR that says why each metric went up (a new field an agent needs,
  one more journal event an Undo needs). A metric that went down may be
  updated without a reason. When a step is added, its metrics join the
  baseline the same way.

When runs disagree on a deterministic metric, the result keeps the highest
value and lists every value under `varies`; the Markdown summary names them.
Find the cause before updating the baseline.

## Desktop UI

`pnpm --filter skill-studio run perf:ui` times the main interactions of the
desktop app on the dev harness, in WebKit (the engine of the Tauri window on
macOS) and Chromium:

| Interaction         | From                                        | To (first painted frame that shows it)    |
| ------------------- | ------------------------------------------- | ----------------------------------------- |
| `app-open`          | navigation start                            | Home's "Your skills at a glance"          |
| `skills-open`       | click Skills in the sidebar                 | the Skills heading and a skill row        |
| `skills-search`     | press `v` in empty Filter skills            | the list with its new, shorter row count  |
| `row-fix`           | click Fix on a Skills row                   | the "Fixed" toast                         |
| `selection-park`    | click Park 5 in the selection bar           | all 5 rows show Parked                    |
| `remove-N-rows`     | confirm Remove for N selected               | the N rows gone, N = 1 and 10             |
| `remove-N-done`     | confirm Remove for N selected               | the "Removed" toast                       |
| `activity-undo`     | click Restore in Activity                   | the "Restored" toast, and no Restore left |
| `skill-page-open`   | click a skill row                           | the skill page title                      |
| `packs-open`        | click Packs in the sidebar                  | the `getsentry/skills` pack row           |
| `pack-update-plan`  | click Update on that pack                   | the plan's "N to update" count            |
| `agent-switch-off`  | confirm Turn off for pi                     | pi's switch is off                        |
| `plugin-switch-off` | confirm Turn off for a Codex plugin's skill | that row's switch is off                  |

The **Flow** column in the summary and comparisons uses the names in the
[flow map](../flows.md). **Timed step** gives the action and the result that
ends the measurement. For example, **Remove + undo** has four timings for
Remove (1 or 10 skills, rows gone or toast shown). **Undo from Activity**
times Restore separately. Both switches measure **Turn off for one agent**.
The Codex switch hides one skill and leaves the rest of the plugin on.

A dash marks a step without a matching flow. Returning to Home, opening
Skills, filtering the installed list and opening an installed skill from
that list are local navigation steps. The store search and detail rows
cover a different screen.

In JSON, each entry under `browsers.<browser>.interactions` adds `flow`
(`null` for a dash) and `step`. The interaction IDs above stay the keys for
comparisons, the timing gate and the weekly report. Older files without
these fields still compare by ID.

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

For `remove-N`, the harness holds each remove call for 600 ms, about one real
`npx skills remove`, so the time to "Removed" follows the number of calls.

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
They never fail on a time; in CI, the timing gate below does. The exit
code is Playwright's: it fails only when an interaction never reached its
outcome. A long-task count is marked ▲ when its median rose above every
earlier run's count. In 10 runs on an Apple M3 Max (2026-12-01, load average
7 to 11), Chromium gave each interaction the same long-task count in every
run: 1 for `app-open`, `skills-open`, `skills-search` and `selection-park`,
0 for the rest. That holds for one machine only: on a slower CI runner, Fix's
45 to 53 ms would put a 30 to 40 ms task over 50 ms. So the count does not
fail the check either, until runs on the CI runner show it holds there too.

## In CI

`.github/workflows/cost.yml` runs on every pull request, every push to main,
and Mondays.

CLI and MCP results and the deterministic baseline carry a `fixture_version`.
Bump it when the home layout, usage history, or measured workload changes.
The timing gate, retuning, and weekly report compare matching versions only.
Untagged historical artifacts still supply desktop comparisons. The first
main run with the new fixture establishes the CLI and MCP timing baseline.

- **`flows`** runs `tools/perf-flows.py --runs 3` on the CLI and MCP server
  and fails when an `npx` call count, journal event count, answer or model
  size, tool count or connect size is above `docs/perf/flows-baseline.json`. A PR that raises one on purpose runs
  `--update-baseline` and says why. It is a required check.
- **`ui`** runs `perf:ui` on the dev harness and uploads the result. It runs
  on main after each merge and for the weekly report, not on pull requests:
  it was the longest wait on every pull request, and in 300 pull request runs
  no desktop step went past its limit.
- **`desktop-timing`** (main) runs the timing gate on that merge's desktop
  timings. A slowdown fails the Cost run on main; the commit names its pull
  request. A slowdown that stays becomes the new median after about 3 merges,
  so act on the first failed run.
- **`compare`** (pull requests) prints the CLI and MCP timings against the latest
  main run, then runs the timing gate on them (`tools/cost-timing-check.py check`).
  The gate fails a step only when its median is at least the group's ratio
  times main **and** at least its floor slower, against the median of the
  last 5 main runs. The limits are in
  [`timing-thresholds.json`](timing-thresholds.json): CLI and MCP steps
  2.5× and +350 ms, desktop interactions 2.25× and +100 ms. They were set on
  2026-12-02 from the last 27 runs, each compared with the up to 5 pushes to
  main before it. The worst CLI or MCP run seen was 14.52× on a 20 ms step
  and +869 ms on Remove, which runs `npx`; the worst desktop run was 1.81×
  and +235 ms.

  On 2026-12-16 the limits were checked against two weeks of main: each of
  the 153 successful Cost runs on main since 2026-12-02 was judged as the
  gate judges a pull request, against the median of the up to 5 pushes to
  main before it. The goal was a false failure in under 1 run in 20. A
  step's median moves a lot from one run to the next: per step, the 90th
  percentile of the change between consecutive runs is 33% to 117%, median
  46%. The limits failed 1 of 109 CLI and MCP runs and 0 of 152 desktop runs
  (fewer CLI and MCP runs count because only runs on the current fixture
  compare). The one failure looks like noise: two of Remove's three samples
  took 1.74 s and 1.78 s, against about 0.7 s before, and the next runs were
  back to 0.6 to 0.9 s. Tighter CLI and MCP limits fail more often: 2× and
  +200 ms failed 2 of 109 runs, and 2× and +150 ms failed 4. So the limits
  stayed as they were.

  `compare` also fails when this run measured nothing for a group (a
  measuring job failed), and lists steps that are new or renamed and so not
  judged. A first run, with no main history, passes.

### Re-tuning the timing limits

Re-tune over the last 30 Cost runs of every kind (pull request, push,
manual), with only the pushes to main as baselines, and commit what `tune`
prints to `timing-thresholds.json` with the date and run count:

```bash
F="$(mktemp -d)/runs" && tools/cost-timing-check.py fetch "$F" && tools/cost-timing-check.py tune --from "$F"
```

`fetch` writes only into a new, empty folder, skips artifacts GitHub lists as
missing or expired, stops when a listed one fails to download, and records
each run's kind, so `tune` uses exactly those runs and their pushes.

Do this when the gate fails a change that did not touch a flow, or when the
runner image changes. The rule, in code: in the order the runs ran, compare
each with the median of the up to 5 pushes to main before it (as the gate
judges a pull request), find the smallest ratio (steps of 0.25) and floor
(steps of 50 ms) under which no run fails, choosing the pair that catches
the smallest slowdown of a typical step, then add one step of each as
margin.

- **`weekly-report`** (Mondays, main only) runs `tools/cost-report.py` against
  the previous Monday's run and writes the report to the run's summary: every
  cost that rose, and a pick to make cheaper next. Read it at the latest
  scheduled run of the
  [Cost workflow](https://github.com/sergical/skill-studio/actions/workflows/cost.yml?query=event%3Aschedule).
  It opens an issue labelled `cost-report`, titled with what rose, only when a
  size or a count rose more than 20% or a timing rose past
  `timing-thresholds.json`. The pull request that brings the cost down closes it.
  With nothing risen, the pick is the larger of the biggest MCP answer in
  model bytes and the tool definitions plus instructions read at connect.
  `tools/cost-earlier-results.sh` finds the earlier run's results.
  `tools/merge-times.py` adds how long pull requests took to merge in each of
  the last 5 weeks, read from GitHub, for every pull request but Dependabot's.
