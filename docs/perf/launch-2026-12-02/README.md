# Launch measurements

Product revision [850f9b27](https://github.com/sergical/skill-studio/commit/850f9b272fa02ac42be53d99f62308eff22f30f5). The Rust CLI, MCP server and two performance examples came from one stamped workspace release build on a 14-core Apple M3 Max. The desktop timing runner uses its documented development harness with mocked IPC. The [binary and prompt fingerprints](provenance.json) identify the measured programs and model clients. The [claims table](claims.md) compares the published homepage with this run.

## Paid agent benchmark

73 attempts yielded 72 scored observations. All 24 cells have three scored observations. Campaign wall time was 51.6 minutes, including the sandbox sign-in retry and scheduling gaps. Agent time summed to 61.8 minutes. One-minute load ranged from 26.6 to 244.2 at trial boundaries. The 14-core Mac was heavily loaded. Median one-minute load at the start of a scored trial was 102.3. Contention can add more waiting to a method that makes more local calls. The [raw trials](../../../tools/agent-bench/results/runs-boxed-850f9b27.jsonl) include the one-, five- and fifteen-minute load averages before and after every attempt.

| Agent    | Attempts / scored | Summed agent time | Model use (USD) | Source                                                     |
| -------- | ----------------: | ----------------: | --------------: | ---------------------------------------------------------- |
| claude   |           19 / 18 |          11.2 min |         $2.9910 | harness-reported model use                                 |
| codex    |           18 / 18 |          17.2 min |         $1.7737 | estimated from tokens and the saved OpenRouter price sheet |
| opencode |           18 / 18 |          19.6 min |         $3.5368 | estimated from tokens and the saved OpenRouter price sheet |
| pi       |           18 / 18 |          13.9 min |         $2.4031 | harness-reported model use                                 |

Total model use was $10.7046. Model-equivalent cost includes subscription-backed calls and estimates. The first Claude Code attempt returned the harness error subtype `success` with no model turns or tokens. Its cost was zero. The retry used the same fixture after sandbox sign-in was corrected. The remaining Claude Code trials ran later than the other harnesses. Each pair compares the same harness and model, and provider latency and host contention can still differ across trials.

Results use a synthetic shared library of 200 skills and seed 20261129. The metadata-only [shape check](shape.json) counted 189 shared skills in the comparison home. Claude Code files modified during the last 30 days occupied 7,731.8 MB across 2,072 files there, compared with 2.2 MB across 356 fixture files. The observed speed ratios describe this fixture and load. Three samples per cell give a sample median and full range. No paid duration met both preregistered outlier criteria.

## Local runs

The trials below used no model API calls and cost $0 in provider charges. Timings include fixture preparation and cleanup. The read baseline also waits for Cargo to be idle before each fixture. The [load samples](timings.jsonl) record elapsed seconds and the one-, five- and fifteen-minute load averages. The clocks overlap.

| Eval                                     | Wall time | One-minute load range | Output or outcome                                                                                                        |
| ---------------------------------------- | --------: | --------------------: | ------------------------------------------------------------------------------------------------------------------------ |
| First CLI/MCP recording                  |     6.5 s |            94.9–126.8 | superseded recording                                                                                                     |
| Initial pack and park benchmark          |   482.2 s |            42.0–201.9 | [five samples before offline cache isolation](writes-initial.json)                                                       |
| First cleanup attempt                    |   278.9 s |           112.9–226.1 | stopped during local pack setup; the process failed before a complete result                                             |
| Cleanup CLI and MCP                      |   223.2 s |            88.8–138.1 | [22 steps × five, deterministic gate passed](flows.json)                                                                 |
| Single-call answer contracts             |  1110.1 s |            42.0–226.1 | [48 checks including 4,000 skills](contracts.json)                                                                       |
| Calculator probes                        |    19.7 s |           150.0–155.2 | superseded recording                                                                                                     |
| Desktop browser interactions             |   163.6 s |           109.8–186.1 | [nine interactions × two browsers × five measurements](ui.json)                                                          |
| Cost-report generation                   |     0.1 s |           183.5–183.5 | first run without historical input                                                                                       |
| Pack add/update, park/unpark             |   225.3 s |           118.5–191.1 | [five samples after cache warmup](writes.json)                                                                           |
| Final CLI, MCP and budget recording      |     9.8 s |           132.4–149.3 | [five CLI commands, seven MCP calls and calculator budgets](../../../packages/marketing/src/data/homepage-examples.json) |
| Agent directory discovery                |     0.4 s |             64.1–64.1 | [six real CLI discoveries](catalog.json)                                                                                 |
| Cross-platform cost comparison           |     0.1 s |           125.1–125.1 | same-revision CI reference exposed the misleading timing comparison                                                      |
| Comparable cost report                   |     0.1 s |           112.0–112.0 | [Mac and Linux deterministic metrics](cost-report.md)                                                                    |
| Cleanup timing repeat                    |   228.0 s |             39.6–95.0 | [five further samples of each step](flows-repeat.json)                                                                   |
| Read baseline idle wait                  |  1825.9 s |            32.7–202.2 | stopped before measurement at the coordinator’s request; to rerun on the final build                                     |
| Release example fingerprint verification |     9.2 s |             30.5–31.5 | [published recording](../../../packages/marketing/src/data/homepage-examples.json)                                       |
| Fixture / real-home shape                |    3.22 s |        inventory only | [counts and file sizes](shape.json)                                                                                      |

## Interpretation

The contract check requires a correct answer in one call and at most 2,048 bytes. It passed 15/16 at 40 skills, 12/16 at 400 and 12/16 at 4,000. All 27 protected cases at the first two sizes passed. At large sizes the complete list of skills to transfer exceeds the byte budget, and stale-copy results extend beyond one page. The full [failure reasons and byte counts](contracts.json) are retained. These are product limits and do not invalidate agent trials that use multiple calls.

The cleanup gate measures normalized CLI stdout and whole MCP response lines. The contracts measure serialized MCP tool results without the JSON-RPC envelope. Bytes divided by four approximate tokens. At five repeats the deterministic call, journal and byte counts match or improve on the existing baseline. Timing varies with a shared host. The [reference CI run](https://github.com/sergical/skill-studio/actions/runs/46804820579) used Linux on a different CPU. The weekly report compares deterministic costs across the two systems and leaves their timing changes unranked.

The initial cleanup preflight had a 1,027 ms maximum versus a 240 ms median. A separate five-run repeat gave a 229 ms median and a 290 ms maximum. Its 66 deterministic metrics were identical. The original samples remain in the primary data. [Diagnostic repeat](flows-repeat.json).

## What to rerun after MCP changes

Changes to MCP response size can change the paid agent’s subsequent choices and tokens, so rerun all 72 paired observations for time, cost, tool calls and accuracy, including the raw controls. Refresh the MCP answer-contract bytes, cleanup-flow wire bytes and token estimates, persistent MCP read baseline and recorded homepage tool outputs. The separate listing calculator, native CLI examples, desktop interactions, license and agent registry have independent sources. [MCP answer redesign](https://github.com/sergical/skill-studio/issues/833).

## Reproduction

The [agent bench guide](../../../tools/agent-bench/README.md) documents the release stamp, sandbox and paid matrix. The [performance guide](../README.md) covers the ten native samples, five write/cleanup samples, and five browser repetitions after warmup. [Grouped charts](https://github.com/sergical/skill-studio/pull/802) and the [previous boxed run](https://github.com/sergical/skill-studio/pull/806) supplied the old public numbers. The cost requirements, native runner, browser runner and CI report came from [cost checklist](https://github.com/sergical/skill-studio/pull/827), [cleanup costs](https://github.com/sergical/skill-studio/pull/828), [desktop costs](https://github.com/sergical/skill-studio/pull/829) and [cost CI](https://github.com/sergical/skill-studio/pull/830). The [answer contract gate](https://github.com/sergical/skill-studio/pull/812) established the protected cases.

### To rerun on the final build

Use a clean worktree on the final merged revision, on an idle machine. Check for at least 30 GiB free and an available shared build slot. The runner checks for idle Cargo before each estate. Keep the machine idle throughout the ten samples.

```sh
(
set -e
git fetch origin main
git worktree add -b perf/final-read-baseline ../skill-studio-final-reads origin/main
cd ../skill-studio-final-reads
df -h /
test "$(df -Pk / | awk 'NR==2 {print $4}')" -ge 31457280 || exit 1
pnpm install --frozen-lockfile
pnpm --filter skill-studio run build
SKILL_STUDIO_PERF_BUILD="$(git rev-parse HEAD):final-reads" cargo build \
  --workspace --all-features --release --bin skill-studio \
  --example perf_baseline --example perf_snapshot
(while true; do date -u; uptime; sleep 5; done) > docs/perf/baseline-load.txt &
load_monitor=$!
trap 'kill "$load_monitor" 2>/dev/null || true' EXIT
python3 tools/perf-baseline.py \
  --built-id "$(target/release/skill-studio --perf-build-id)" \
  --runs 10 --output docs/perf/baseline.json
kill "$load_monitor"
wait "$load_monitor" 2>/dev/null || true
trap - EXIT
)
```

The runner serves MCP through `skill-studio mcp`, so it needs no `skill-studio-mcp` build; the recorded run built that binary too, which is why `provenance.json` lists it. The runner creates and removes 20-, 378- and 5,000-skill homes using seed 1. The output contains core scans with fresh and warm runtimes, CLI scan/doctor/history, persistent MCP scan round trips, CLI peak memory and desktop IPC payloads. Read the per-sample skill counts and partial-scan flags before comparing times. Save both generated baseline files together.

**Homepage fields updated by the read baseline: none.** The historical read-time medians remain in this claims table. Homepage wall times come from `cells[].duration_s` in the paid agent report. Rerun its 72 paired trials after the MCP answer redesign.
