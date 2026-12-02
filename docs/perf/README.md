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
They do not measure paint time or UI responsiveness. Paths in generated homes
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

## Cleanup flows

`tools/perf-flows.py` measures what each CLI and MCP cleanup flow costs:
Remove, Turn off for one agent (check and confirm), Split, Fix on a header
with an unquoted `: `, and Set invocation (check and set). Each step that
changes files except Fix is followed by its Undo (`restore` in the CLI,
`restore_event` in MCP), and the Undo is measured as its own step. The run
stops if Fix repairs nothing. It drives the built
CLI and one `skill-studio mcp` process per run (kept open, as an agent keeps
it), with the real `npx skills@1.8.1` and the local pack, `npx` wrapper and
clean environment of `tools/perf-writes.py`. Each run uses a new temporary
home with 388 skills: 378 hand-made filler skills (240 in `.agents/skills`,
90 in `.claude/skills`, 48 in `.codex/skills`), 2 with broken YAML for Fix,
and 8 pack skills added with `pack add` and tracked. 378 is the middle
fixture of `perf:baseline`, between a new user's 20 skills and the owner's
529, and large enough that the scan each command runs shows in its time. The
CLI steps use 4 pack skills and the MCP steps the other 4.

For each step it records:

- **Deterministic metrics**, the same on every run: `npx` calls (the
  wrapper's log), journal events written (rows added to the home's
  `events.sqlite3`), and answer bytes. Answer bytes are the CLI's raw `--json`
  stdout, and for MCP the whole `tools/call` response line the server writes
  (without its newline). Before counting, the temp home path (also
  percent-encoded, as in deployment ids) becomes `/Users/someone`, the pack
  URL gets port 65535, and timestamps become one fixed time, so the size does
  not depend on the temp path, the server port or the clock; the run stops if
  an answer still names the temp folder. Ids keep their real, fixed width.
  Request ids start at 100, so they add the same bytes to every answer. Answer bytes are the token proxy: the summary shows bytes / 4 next
  to them, labelled as an estimate.
- **Timings**: wall time per step, median and p95 over the runs (`--runs`,
  default 5). They include process start for the CLI, not for MCP.

Run it from the repository root:

```bash
cargo build --workspace --all-features --bins
python3 tools/perf-flows.py --cli target/debug/skill-studio --label "$(git rev-parse --short HEAD)" --check
```

It writes `target/perf-flows/flows.json` and `flows.md` (`--out` moves
them). A run of 5 takes about 3 minutes on an Apple M3 Max with debug builds.

- `--check` exits 1 when any deterministic metric is higher than
  [`flows-baseline.json`](flows-baseline.json), and names the metric, the old
  and the new value. It also fails when a baseline metric was not measured
  (a step renamed or dropped). A metric the baseline lacks is listed and not
  checked. A lower value passes; update the baseline to keep the gain.
- `--compare <earlier flows.json>` prints each step's median and p95 before
  and now, with the change. Timings never fail a run: they move with machine load (the
  committed baseline's run had a load average near 100 from other builds).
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
