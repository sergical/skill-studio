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

- A debug build from this checkout:
  `cargo build --workspace --all-features`.
- The agent CLIs you want to test, signed in: `claude`, `codex`, `opencode`
  (with an OpenRouter key), `pi` (with an OpenRouter key).
- Python 3.11 or later. The scripts use only the standard library.

```bash
# Run the full matrix (3 runs per cell). Runs already in the results file are skipped.
# Its report step replaces the homepage data with this run's results.
pnpm run bench:agents

# Or pick cells
python3 tools/agent-bench/bench.py run --harness claude --method mcp --runs 1

# Show what would run
python3 tools/agent-bench/bench.py run --dry-run

# Write results/results.json and the homepage data file from the published run
# (200 skills, seed 20261129; see METHODOLOGY.md). Other flags report other runs.
python3 tools/agent-bench/bench.py report --matrix tools/agent-bench/matrix-boxed.json \
  --size 200 --seed 20261129 --out tools/agent-bench/results/runs-boxed.jsonl
```

A run takes `--size`, `--seed`, `--jobs` (agents at once, default 2) and
`--max-spend` (stop starting runs once this command has spent this many dollars). Each agent runs in a
macOS sandbox that blocks the real home except its own program and sign-in;
`--no-sandbox` turns it off.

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

Each run writes its fixture, its runtime home and the agent's raw output to
`/tmp/skill-studio-bench/<run>/` (change with `--workdir`). Nothing goes to
your real home folder: the fixture is read-only and its hash is checked after
each run. A fresh home is not a sandbox, so a run whose output names a path in
your real home is marked as an error and left out of the scores.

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

The homepage reads `packages/marketing/src/data/agent-benchmark.json`, which
`bench.py report` writes.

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

Each question gets one CLI call and one MCP tool call. The runner extracts an
answer from that output and uses the existing scorer. A pass needs a correct
answer and at most 2,048 output bytes. The table
shows missing answers, wrong counts and output over the limit. MCP bytes count
the complete tool result, including text and structured content, without the
JSON-RPC envelope or handshake. CLI bytes count stdout, including its newline.
Both include the temporary home path, so the runner always makes it under
`/tmp`: the same answer has the same byte count on macOS and Linux.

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
