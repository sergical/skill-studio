# Agent benchmark

This benchmark measures whether coding agents answer questions about a user's
skills better with Skill Studio than without it. It runs each agent CLI
headless on a synthetic home folder with a known answer, three ways:

| Method | What the agent gets                                            |
| ------ | -------------------------------------------------------------- |
| `raw`  | Shell and file tools only. It reads the logs on disk.          |
| `cli`  | The same tools, plus `skill-studio` on `PATH`.                 |
| `mcp`  | The same tools, plus the Skill Studio MCP server (read tools). |

Read [METHODOLOGY.md](METHODOLOGY.md) for the fixture, the questions, the
scoring and the limits.

It also runs jobs: write tasks a person asks for (tidy up, turn a skill off
for Codex, fix broken skills, undo the last change) and one read task, on a
home shaped like a real one (90 projects, 180 skills). A job passes on what
is on disk afterwards, not on what the agent says. See
[METHODOLOGY.md](METHODOLOGY.md#jobs-phase-0-of-833-1-december-2026).

## Run it

You need:

- A release build. Stamp the binaries once so the run records the product revision.
- Signed-in Claude Code, Codex, OpenCode and pi. OpenCode and pi use OpenRouter.
- macOS and Python 3.11 or later.

```bash
df -h /
SKILL_STUDIO_PERF_BUILD="$(git rev-parse HEAD):launch" cargo build --workspace --all-features --release --bin skill-studio --bin skill-studio-mcp --example perf_baseline --example perf_snapshot
python3 tools/agent-bench/bench.py prices
pnpm run bench:agents
```

The default is the homepage matrix: three tasks, four agent/model pairs, two
methods, three repetitions, 200 synthetic library skills and seed 20261129.
Up to two agents run at once, with each harness running its own trials in order. At $30 in model use, including attempts already in
the selected raw file, the scheduler stops starting trials. The November 29
run used $10.77. Codex and OpenCode costs are API equivalents from the dated
price table. Claude Code and pi report model cost; this is not a billing receipt.

`run` and `report` default to `results/runs-boxed-<revision>.jsonl`. Use the
same `--out` on both to select a different campaign. A fresh binary needs
its own raw file. The homepage only updates from a complete sandboxed
published matrix. Partial and custom reports go alongside their raw file.
`run --dry-run` lists pending trials and `--retry-errors` retries failed or
changed fixtures. The earlier 36-skill experiment used `matrix.json` and
seed 20261114; its raw records remain in `results/runs.jsonl`.

Jobs:

```bash
# Every job, Claude Code and Codex, MCP and CLI, 3 runs each (matrix-jobs.json)
python3 tools/agent-bench/bench.py jobs --max-spend 15
# One job, one method
python3 tools/agent-bench/bench.py jobs --job tidy --method mcp --runs 1
# Success, calls, wrong calls, tokens and tool-result bytes per job
python3 tools/agent-bench/bench.py jobs-report
```

If a CLI is not on `PATH`, set `BENCH_<NAME>_BIN`, for example
`BENCH_CODEX_BIN=/path/to/native/codex`.

Each run uses a private fixture and runtime home. Its raw output is in
a fresh folder under `/tmp` printed at startup (change with `--workdir`). The runner deletes each trial’s home, scratch files and credential links after saving its result. The JSONL holds answers, scores, timing, tokens, costs and provenance. Each fixture is read-only and its hash is checked after the run. A fresh home is not a sandbox, so a run whose output names a path in
your real home is marked as an error and left out of the scores.

The [launch run notes](../../docs/perf/launch-2026-12-02/README.md) link the 73 raw attempts and explain the heavy host load recorded with their timings.

## Files

| File                      | Purpose                                                                   |
| ------------------------- | ------------------------------------------------------------------------- |
| `fixture.py`              | Builds the synthetic home; computes truth in memory.                      |
| `realistic_home.py`       | Builds a home shaped like a real one, for the jobs and the Cost check.    |
| `jobs.py`                 | The jobs: fixture, end-state checks, calls and bytes per run.             |
| `matrix-jobs.json`        | The harness × model cells, jobs and methods of the job suite.             |
| `results/runs-jobs.jsonl` | One record per job run.                                                   |
| `results/jobs.json`       | Success and medians per job, agent and method.                            |
| `prompts/`                | The task prompt and one note per method.                                  |
| `harnesses.py`            | How to start each agent CLI isolated, and how to read its output.         |
| `bench.py`                | Runs the matrix, scores answers, writes the results.                      |
| `matrix.json`             | The harness × model cells and the runs per cell.                          |
| `results/runs.jsonl`      | One record per run (answer, score, time, cost, tokens, tool calls).       |
| `results/results.json`    | Median and spread per cell, and per method.                               |
| `results/prices.json`     | OpenRouter list prices used to estimate cost when a CLI does not give it. |

`bench.py report` writes `packages/marketing/src/data/agent-benchmark.json`.
Generate the CLI, MCP and budget examples with `python3 tools/agent-bench/homepage_examples.py`.
The MCP examples on the homepage are from the 0.5 release. Before the next recording,
move the script's `library`, `listing` and `diagnose` calls, and the homepage panel that
shows them, to `usage`, `skill_lists` and `skills`: the server no longer lists the old three.
Both generators and the paid runner verify the CLI’s release stamp against HEAD.
When using an analysis branch with an earlier release, pass the same explicit
`--revision <product commit>` to all three commands. Start from clean native
sources when compiling the stamped release.

## Check the fixture by hand

```bash
python3 tools/agent-bench/fixture.py --out /tmp/skill-studio-fixture
target/debug/skill-studio usage --home /tmp/skill-studio-fixture/home --json
```

## Answer contracts

No agent account or API key is needed. Build the binaries from this checkout,
then run:

```bash
cargo build --workspace --all-features
python3 tools/agent-bench/bench.py contract --size 40 --size 400 --check
python3 tools/agent-bench/bench.py contract --size 4000
```

Each question gets one CLI `library` call and one MCP `skills` call. The runner extracts an
answer from that output and uses the existing scorer. Use `--profile release` to reuse the release binaries. A pass needs a correct
answer and at most 2,048 output bytes. The table
shows missing answers, wrong counts and output over the limit. MCP bytes count
what Claude Code, VS Code and Codex direct calls show the model: the structured
content as compact JSON. `whole_bytes` in the report also counts the text copy
and metadata, which Codex code mode can read. CLI bytes count stdout, including
its newline.
Both include the temporary home path. The runner uses a fixed-length path under
`/tmp` to reduce differences between runs.

The JSON report goes to `results/contracts.json`. Use `--json-out PATH` to
change it. It records calls, byte counts, reasons and total run time, including
fixture creation and cleanup. Each task and size uses a temporary home. The
runner pins HOME, CODEX_HOME and agent data paths there, then deletes it.
It does not read your skills or sessions.

`--check` fails if a passing contract in `contracts/baseline.json` turns red.
The `answer-contracts` job in `.github/workflows/rust.yml` runs it at sizes 40
and 400 on every pull request.
Expected red contracts do not fail the command. `--update-baseline` adds new
passes and never removes an entry, so a regression stays red. To retire a
contract, delete its line from `baseline.json` by hand in the same PR.
The default sizes are 40 and 400. `--seed N` selects another fixture seed.

`fixture.py --size 400 --seed 7 --out /tmp/example-home` creates a larger
fixture. Sizes of at least 36 are supported. The default 36 keeps the published
fixture. Larger fixtures add skills, copies, links, manual policies and months
of sessions, with repeated resume and fork traps. Their default clock is
2026-11-14 at noon UTC. Use `--now` to change it. With the same size, seed and
clock, content and truth stay the same. Contract runs set the clock to today
so the product's rolling usage window stays current. Truth stays in memory.
