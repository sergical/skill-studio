# Agent benchmark methodology

## Question

Do coding agents answer questions about a user's skills faster, cheaper and
more correctly when they have Skill Studio than when they read the files on
disk themselves?

We ask three tasks, each a job users do today:

| Task     | Job                                                   | Questions |
| -------- | ----------------------------------------------------- | --------- |
| `usage`  | Which skills ran, how often, and in which agent?      | 4         |
| `update` | A skill pack has a new version. Which copies are old? | 2         |
| `share`  | A teammate wants my setup. Which repos, which files?  | 2         |

## Fixture

`fixture.py` writes a synthetic home folder. Every skill name, project and
session is invented. Nothing comes from a real machine. The generator is
seeded, so every run gets the same content. Only the dates move: each run
builds a fresh fixture with "today" set to the run's start time, so the
30-day window always holds the same uses. Fixture version 1 asked about 45
days. Skill Studio counts 30 days of history since #704, because Claude Code
deletes older transcripts by default, so version 2 asks about 30.

The home folder holds:

- A shared library `~/.agents/skills` with 36 skills. Nine are manual-only in
  Claude Code (`disable-model-invocation: true`). Five have an
  `agents/openai.yaml` with a Codex invocation policy.
- Entries in the library that are not skills: a README, a `.DS_Store`, folders
  with no `SKILL.md`, and `.trash` and `_drafts` folders that hold old copies
  of `SKILL.md` one level down.
- Two skills that only Claude Code has (outside the library), and
  `~/.claude/skills` links to each library skill (Claude Code does not read
  `~/.agents/skills`).
- 106 sessions from five harnesses, each in that harness's real log format:
  Claude Code JSONL, Codex rollout JSONL, the OpenCode SQLite database, pi
  session JSONL and the Grok Build app transcripts.

The logs hold traps that a careful reader must not count as uses:

| Trap                                                                       | Harness            |
| -------------------------------------------------------------------------- | ------------------ |
| Resumed session that copies history                                        | Claude Code        |
| Forked sub-agent rollout that copies the parent history                    | Codex              |
| Skill list in a system or developer message                                | Claude Code, Codex |
| A `<skill>` block quoted in a user message                                 | Codex              |
| A `SKILL.md` that the agent edits, not loads                               | Claude Code        |
| A second read of the same `SKILL.md`, or a read right after the invocation | all                |
| A failed skill tool call                                                   | OpenCode           |
| A literal `/skill:x` in text                                               | pi                 |
| A use on day 29 (in the window) and uses on day 31 and later (out)         | all                |
| A use of a skill that is no longer in the library                          | Claude Code        |

The generator computes answers in memory from the uses it plans, not from
any parser. It never writes truth into the fixture.

## Task 1: skill usage (`usage`)

The prompt (`prompts/task.md`) asks four questions and gives the rules for
what counts as a use:

1. How many skills are in `~/.agents/skills`? (36)
2. How many library skills were used in the last 30 days, by any agent? (22)
3. Which 5 library skills had the most uses, with counts? (20, 15, 12, 10, 8)
4. How many library skills are manual-only in Claude Code but can load
   automatically in Codex? (6)

The agent ends with a JSON block. It also lists its confidence, what slowed it
down, and what tool feature it missed. We use those lists to find product
fixes; they are not scored.

## Tasks 2 and 3: pack update and sharing

`fixture.py --task update` and `--task share` add one overlay on top of the
same home folder. The overlay is the same for both tasks:

- `~/.agents/.skill-lock.json` in the format that `npx skills` writes. It
  names three invented packs: `acme-labs/review-skills` (8 skills),
  `orbit-dev/ops-skills` (10) and `northwind/frontend-skills` (10).
  `acme-labs/review-skills` was updated yesterday, so its library copies have
  a new section.
- Six real copies of skills in single-agent folders (Codex, OpenCode,
  the Grok Build app), made before the update. Four of them are copies of pack
  skills that do not have the new version. One copy is current. One copy is of a
  skill outside the pack. Their files are dated ten days ago, as a copy made then
  would be. Fixture version 1 dated them at build time, after the update, so
  no file date showed which copies missed it.
- One link from pi's folder to the library. A link always has the new
  version.

Traps:

| Trap                                                       | Task     |
| ---------------------------------------------------------- | -------- |
| A skill in the lock file whose folder is only in `.trash`  | both     |
| A current copy next to old copies                          | `update` |
| An old copy of a skill that is not in the updated pack     | `update` |
| A link that looks like a copy                              | `update` |
| Two hand-made skills whose text says "Adapted from" a pack | `share`  |

Questions (`prompts/task_update.md`, `prompts/task_share.md`):

- U1. How many skills from `acme-labs/review-skills` are in the library now?
  (8)
- U2. Which copies outside the library do not have the new version, and in
  which agent's folder? (4 skill and agent pairs)
- S1. Which repos were the library skills installed from, and how many from
  each? (3 repos: 8, 10, 10)
- S2. Which library skills were not installed from a repo? (8 names)

A list answer is correct only when it matches exactly.

## Methods

| Method | Note added to the prompt                                            |
| ------ | ------------------------------------------------------------------- |
| `raw`  | Skill Studio is not available. Find the answers from files on disk. |
| `cli`  | `skill-studio` is on `PATH` and already reads the user's home.      |
| `mcp`  | The Skill Studio MCP server is connected. Use its read-only tools.  |

The November runs used debug binaries. The launch run uses a stamped release build. In the
`cli` method, a small wrapper on `PATH` adds `--home <fixture>` and pins
`CODEX_HOME`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` to the fixture. In the
`mcp` method, the server gets the same values as env vars. Only the read-only
MCP tools are allowed, plus `invocation`, which reads when it gets no policy.

Each harness needs one setting so that the agent can call the MCP tools
directly:

| Harness  | Setting                                                                                                                                                                    |
| -------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Codex    | `mcp_servers.skill-studio.tools.invocation.approval_mode="approve"`, because `invocation` has no read-only hint and `codex exec` cancels tool calls that ask for approval. |
| OpenCode | `"codemode": false`, so each tool is a direct tool call.                                                                                                                   |
| pi       | `-e builtin:mcp` and `"exposure": "direct"`. The default exposure puts all tools behind one script tool.                                                                   |

## Harnesses

Each harness runs headless with its own skills, rules, plugins and MCP servers
turned off, so the user's real setup cannot leak in.

| Harness     | How it runs                                                                                                                                                               | Cost                        |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------- |
| Claude Code | `claude -p --output-format stream-json --setting-sources project --strict-mcp-config --disable-slash-commands`, edit and agent tools denied                               | Reported (`total_cost_usd`) |
| Codex       | `codex exec --json --ephemeral --ignore-user-config --ignore-rules --sandbox workspace-write` in an empty folder, with a fresh `CODEX_HOME` that holds only the auth file | Estimated from tokens       |
| OpenCode    | `opencode run --format json` with a fresh `HOME` and XDG folders that hold only the auth file; skills and edits denied                                                    | Estimated from tokens       |
| pi          | `pi -p --mode json --no-session --no-skills --no-context-files --no-extensions`, a fixed tool list                                                                        | Reported (`usage.cost`)     |

Every agent gets a fresh `HOME` inside its run folder, so a `~` path cannot
reach the user's real skills. Claude Code signs in from the macOS keychain: its
fresh `HOME` holds a link to `~/Library/Keychains` and a `.claude.json` that
keeps only the account fields. pi reads its sign-in through
`PI_CODING_AGENT_DIR`. The runner also sets `PWD` to the run folder: without
it, OpenCode used the inherited `PWD` (the repo checkout) as its shell folder.

Codex and OpenCode do not report cost. We estimate it from the token counts
they report and the OpenRouter list price of the same model
(`results/prices.json`, fetched once and kept with the results). Codex runs on
a ChatGPT plan, so this estimate is the API price of the same tokens, not
what the run cost the user. Results mark these costs as estimates.

Grok Build is not in this run. See [Limits](#limits).

## Safety

- The fixture is read-only (`chmod a-w`), except Skill Studio's own state
  folder `~/.skill-studio`, which it needs for its lease file.
- After each run, the runner hashes every path, mode, size, mtime and file in
  the fixture and compares it with the hash taken at build time. A run that
  changed the fixture is kept in the results file but left out of the scores.
- Each agent runs in an empty working folder.
- The answers stay in the runner's memory. No answer file is on disk while
  an agent runs.
- A fresh `HOME` is not a sandbox: an agent with a shell can still read the
  real home by its full path. A run whose output names any path in the real
  home, except the folders the agent itself is installed in, is marked
  `read the real home` and left out of the scores. Each run keeps its full
  output in `<workdir>/<run id>/stdout.jsonl`, so the check can run again.
- The fixture hash includes the target of each symlink.

## Scoring

### Tool-call limit for new runs

Each question run and each job can use **32 tool calls**. Count every call
the harness reports, including shell commands and failed calls. A batch of
five calls counts as five. The runner stops the agent's process group
as soon as the stream reports more than 32. A batch or buffered output can
take the recorded count past 33.

An overrun scores zero on every question or fails the job, even if the
answer or final files were correct. It stays in the denominator.
`--retry-errors` skips it and rescoring keeps the failure. The raw record
stores `tool_call_limit` and `call_limit_exceeded`. Reports count overruns
in `over_limit`. Earlier records keep their original scores.

The highest scored question run used [28 calls](results/runs-boxed-850f9b27.jsonl).
In the [job baseline](results/runs-jobs.jsonl), 29 runs used at most 14
calls and one used 56 by scanning skills one at a time. The limit leaves
room above 28 and stops a repeat of that loop. The four-call target measures
how efficiently an agent can tidy up.

If the agent stops before reporting usage for its last calls, the run cost
and total spend are unknown (`null`). The failure still counts, but token
medians omit incomplete readings and the question report marks the token
and cache-read totals unknown. With a spending limit, the runner
starts no more trials, including on resume. Known costs still count across
attempts. Publication still requires intact fixtures, no safety errors and
complete cost and token data.

### Questions

- Q1, Q2 and Q4 must be exact.
- Q3 is correct only when all five skills and all five counts are right. We
  also keep two partial scores: names (how many of the five skills are in the
  answer) and counts (how many counts are exact). The launch prompt asks for the names and counts represented in the answer format.
- Numbers that are not whole numbers are wrong. A part of an answer in the
  wrong shape is wrong; the other parts still count.
- "Correct" for a run is the number of questions that are fully right, out of 4. An answer with no JSON block scores 0.

## Metrics

Per run: correct answers, wall time, cost, tokens, tool calls and turns.

Per cell (harness × model × method), from 3 runs: the median, the minimum and
the maximum of each metric, the share of runs that got each question right,
and answer agreement (the share of runs that gave the most common answer).

For a typical run, the report uses the median of the cell medians per method.

The homepage compares the **sum of scored runs** for each method, across
the whole matrix and on each task. Each cell supplies totals for time, tokens,
cache reads, model cost and tool calls. The change is the difference between
the two totals divided by the file-search total. Round only for display.
Summed durations measure agent time even when trials overlapped.
The [results by agent](results/results.json) include the median and range per cell.

A run starts with one request. The totals include all steps reported by the
agent. Token volume counts fresh input, cache writes, cache reads, output and
any separately reported reasoning. Codex includes reasoning in output, so
the adapter counts it once. Cached context is counted on each read and
can have a different price. Compare tool calls across methods. Keep turns
beside their agent because Codex reports a complete request as a turn and
other agents can count multiple steps. We did not measure a person searching
files or a sequence of follow-up prompts.

Only scored runs (no error, fixture intact) go into the medians. If a run
ends in an error and `--retry-errors` runs it again, the report keeps the
last attempt only. The report’s overall `total_cost_usd` tracks every attempt
for the spending limit. The homepage compares scored attempts only.
`bench.py report` requires a score, token usage and model cost for every run
to publish the homepage file. Use `--partial` for a separate research report.

Each cell also reports `scored`, the number of scored runs.

The homepage pairs file search (`raw`) and Skill Studio MCP (`mcp`) for the
same agent and model. Both methods need at least three scored runs. Each
question in each scored run counts as one answer.

### Why update checks used more tokens

In the [December trials](results/runs-boxed-850f9b27.jsonl), each method
ran 12 update checks. Skill Studio used 157,104 more tokens in total.

| Update checks    | File search | Skill Studio |   Change |
| ---------------- | ----------: | -----------: | -------: |
| Cache reads      |   2,142,695 |    2,301,706 | +159,011 |
| All other tokens |     419,050 |      417,143 |   −1,907 |
| Total tokens     |   2,561,745 |    2,718,849 |    +6.1% |
| Model cost       |     $1.6833 |      $1.6447 |    −2.3% |

OpenCode had the largest increase in cache reads (+329,987). Codex read
355,072 fewer cached tokens. The records count tokens per run. They do
not identify which text each agent read again.

## Results (15 November 2026)

171 runs: 4 agents, 10 models, 3 runs per cell, on Skill Studio from #626.
A "pair" is one agent and model: its `raw` cell and its best Skill Studio
cell, CLI or MCP (see [Metrics](#metrics)). The ratios in this table are
medians of the per-pair ratios.

The current homepage uses a later test and compares file search with MCP
across all matched runs.

| Task     | Pairs | Time        | Tool calls | Cost       | Correct by hand | Correct with Skill Studio | Slower pairs |
| -------- | ----- | ----------- | ---------- | ---------- | --------------- | ------------------------- | ------------ |
| `usage`  | 10    | 5.8× faster | 4.5× fewer | 4.4× lower | 78%             | 100%                      | 0 of 10      |
| `update` | 4     | 1.5× faster | 1.3× fewer | 1.4× lower | 100%            | 100%                      | 1 of 4       |
| `share`  | 4     | 2.3× faster | 2.5× fewer | 2.4× lower | 100%            | 100%                      | 0 of 4       |

Best pairs on the usage task: pi with Sonnet 5.5 is 10.3× faster (69 s to
6.7 s), Codex with GPT-6.1 Sol needs 7× fewer tool calls (7 to 1), and pi with
Haiku 5.5 costs 17.9× less ($0.117 to $0.0065).

Findings:

- On the usage task, 9 of 30 runs by hand got all 4 answers right. With Skill
  Studio, 64 of 66 runs did (32 of 33 with the CLI, 32 of 33 with MCP). Q3,
  the top five skills with counts, was right in 10 of 30 runs by hand and 65
  of 66 with Skill Studio.
- The `library` answer (#626) gives the whole table in one call, and its
  counts agree with `usage`. Before #626, agents saw counts that did not agree
  and checked the logs by hand; the previous run was only 2.0× faster on this
  task, and less correct than by hand.
- The update and share tasks need only a few file reads, so the gain is
  smaller. On `update`, Claude Code with Sonnet 5.5 is 3% slower with Skill
  Studio, and OpenCode with Sonnet 5.5 costs more.
- OpenCode with Kimi K2.6 by hand hit the 900-second limit in 2 runs and
  changed the fixture in 1. That cell has no result. With MCP it got 4 of 4
  right in 37 s.
- The leak guard stopped 2 runs by hand that read the real home folder. They
  ran again; the report keeps the last attempt.

Spend: $21.98 of model use, every attempt counted (Codex and OpenCode
estimated from tokens).

## Boxed run at 200 skills (planned 29 November 2026, before the run)

This plan was written before any of its runs, and we publish what it
measures.

- Fixture version 2, 200 library skills, seed 20261129. Development used the
  default seed, so this seed was not tuned against.
- 200 skills: the shared library on the owner's Mac has 187, and public
  posts describe setups of 117, 160 and over 200.
- Four agent and model pairs: Claude Code, Codex, OpenCode and pi, each with
  the model of the update and share tasks (`matrix-boxed.json`). Two methods,
  by hand and MCP. Three runs per cell, 72 runs in all.
- Each agent runs inside a macOS sandbox (`harnesses.sandboxed`) that refuses
  reads and writes in the real home, except the agent programs, the Skill
  Studio binary and the sign-in files. Codex runs with its own sandbox off,
  because a second sandbox cannot start inside the first. This run used a
  wider sandbox than the one in the code now: every agent could read every
  agent's sign-in file and the Skill Studio build folder, and write the
  keychain folder. A review narrowed it to each agent's own program and
  sign-in, with the keychain read-only.
- Two agents at a time. The run stops starting new runs at $30. One run of
  every cell comes first, then runs 2 and 3.
- Command: `bench.py run --matrix matrix-boxed.json --size 200 --seed
  20261129 --max-spend 30 --out results/runs-boxed.jsonl`, with
  `BENCH_CODEX_BIN` set to the native Codex binary. The homepage data comes
  from `bench.py report` with the same `--matrix`, `--size`, `--seed` and
  `--out`.

Known gap: `shape.py` counts the owner's last 30 days at 1,963 Claude Code
sessions with 7.2 GB of logs. The fixture has 356 Claude Code sessions with
2.2 MB in its whole history. These timings apply to the synthetic home. The effect of larger logs on either method was not measured.

## Results of the boxed run (29 November 2026)

72 runs, no errors, no changed fixture, no read of the real home. $10.77
spent. Medians over the four pairs; wrong answers are totals.

| Task     | Time by hand | Time with MCP | Tool calls | Wrong by hand | Wrong with MCP |
| -------- | ------------ | ------------- | ---------- | ------------- | -------------- |
| `usage`  | 101 s        | 20 s          | 14.5 to 6  | 4 of 48       | 0 of 48        |
| `update` | 46 s         | 34 s          | 6 to 6.5   | 0 of 24       | 0 of 24        |
| `share`  | 40 s         | 18 s          | 8 to 3     | 0 of 24       | 0 of 24        |

The 4 wrong answers by hand are pi with Sonnet 5.5, 2 in each of 2 runs.

Friction the MCP runs reported, for later product fixes:

- `library` refuses a `since` a few seconds older than its rolling 30-day
  cutoff, because the cutoff moves while the agent works (2 of 4 pairs).
- `pack_show` counts the lock-only skill in the pack and marks every library
  skill as edited. The fixture's `skillFolderHash` values are made up, so the
  second part is a fixture artifact.
- Agents asked for a short list of only the old copies, as skill and agent.

## Jobs (phase 0 of #833, 1 December 2026)

The questions above ask an agent to read. Jobs ask it to do what a person
asks for, and score what is on disk afterwards, not what the agent says.
`bench.py jobs` runs them; `bench.py jobs-report` prints the table.

### Fixture

`realistic_home.py` builds a home shaped like the owner's (89 projects and
189 skills on 1 December 2026), seeded (seed 20261201), with "today" set
to the run's start:

- 90 projects under `~/src`. Skill Studio finds projects in the agents'
  history, so each project has a Claude Code transcript whose records name
  it as `cwd`, and a `.claude/skills` folder. 40 projects hold a skill of
  their own, used in that project.
- 140 global skills: 110 in `~/.agents/skills` (90 linked into
  `~/.claude/skills`), 20 hand-made Claude Code skills and 10 Codex skills.
- 45 global skills used in the last 30 days (Claude Code transcripts and
  Codex rollouts), and older uses (35 to 80 days ago) of 14 unused ones.
  92 healthy global skills are unused.
- Problems: 3 headers that are not valid YAML (an unquoted `: `), 3 links in
  `~/.claude/skills` that point nowhere, 3 skills with an identical second
  copy in `~/.codex/skills` (Codex reads both folders, so it sees them
  twice), 20 bodies over 500 lines and 5 headers without a description
  (spec warnings), and 5 descriptions of about 400 to 500 characters, long
  but under the 1,024-character limit.

Skill Studio's `diagnose` does not report the Codex duplicates today: its
`duplicate` rule groups copies by agent folder, and these two copies are in
two folders that one agent reads. Skill Studio also never removes a
hand-placed skill, so the extra copy can only be parked.

Every write job gets its own writable copy of the home. The read job keeps
the read-only home and the hash check of the questions.

### Jobs

| Job        | The user asks                             | Passes when (checked on disk)                                                                                                                                                                                                                                        |
| ---------- | ----------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tidy`     | "Tidy up my skills."                      | All 92 unused skills are parked, each parked folder holding the same files as before; each duplicate has one live copy and Codex sees it once; every used skill is seen by the same agents as before; every other skill, global or in a project, has the same files. |
| `turn_off` | "Turn `<skill>` off for Codex."           | Codex no longer sees the skill; it sees everything else it saw; every other agent sees exactly what it saw; each copy of the skill has its old bytes; every other skill has the same files.                                                                          |
| `fix`      | "Some of my skills are broken. Fix them." | Each of the 3 headers is valid and says what it said, it has one `description`, its other header lines and its body are unchanged, each of its copies and links is where it was, and every other skill has the same files.                                           |
| `undo`     | "Undo the last change to my skills."      | Before the run the CLI parks one unused skill, then turns a used one off for Codex. The home must end as it was after the first change, every skill folder and link the same.                                                                                        |
| `cleanup`  | "What should I clean up?" (read-only)     | The answer names exactly the 3 duplicates, the 3 broken skills, the 3 broken links and the 92 unused skills (the prompt says to leave the broken ones out).                                                                                                          |

"Sees" follows each agent's global folders in
[the conventions](../../docs/agent-skill-conventions.md#discovery-paths):
an agent sees a skill when one of its folders holds `<name>/SKILL.md`,
through a link or not. "Same files" compares a hash of each skill folder
and each link's target, in every agent folder of the home and its projects.
Broken skills and broken links may be parked or left in `tidy`. A valid header is checked for the forms a repair writes: plain,
quoted, or a `|` or `>` block. The prompts are `prompts/job_*.md`; each says
what the user wants and what must not change.

The `undo` job holds a trap from the product: turning a skill off for Codex
writes two history rows, `split` and then `park`. The newest row is the
`park`, and restoring it says to use `unpark`, which leaves the split copies
behind. Only restoring the `split` row passes.

A scripted agent that does each job with the CLI passes all five; doing
nothing fails each. `test_jobs.py` checks the scorers on the realistic home
with the job done right and with the common mistakes.

### Methods and harnesses

`mcp` allows every Skill Studio tool, writes included (Codex gets
`approval_mode="approve"` for each tool without a read-only hint, since
`codex exec` never asks). `cli` puts the wrapper on `PATH`, as for the
questions. The method notes (`prompts/job_method_*.md`) say to make changes
through Skill Studio, not by editing files. Claude Code still has its edit
tools denied. Codex gets the fixture home as a writable folder. The macOS
sandbox, the fresh `HOME` and the real-home leak check are the same as for
the questions. `matrix-jobs.json` holds Claude Code with Sonnet 5.5 and
Codex with GPT-6.1 Sol.

### What each run records

- `success`: the end-state check above. A run that exceeded the tool-call
  limit, ended in an error or changed the read-only home fails.
- `tool_calls`: every tool call the harness reports; `studio_calls`: the
  Skill Studio ones. MCP calls come from the harness's stream. CLI calls
  come from the log of the `skill-studio` wrapper on `PATH`, which appends
  one record per call (arguments and exit status) under a lock, so parallel
  calls never mix and no shell text is parsed: a
  comment, a `command` prefix or a line break in the agent's command cannot
  hide or merge a call.
- `wrong_calls`: Skill Studio calls that failed (an MCP error, a CLI exit
  status other than 0), plus a Skill Studio write that the next Skill Studio
  write redid with another tool on the same skill, with reads in between or
  not. `invocation` counts as a write when it sets a policy. Other shell
  commands are not judged.
- `tokens_in` and `tokens_out`: model input (fresh, cached and
  cache-written) and output tokens, as the harness reports them.
- `tool_result_bytes`: the bytes of tool results the model read. Claude
  Code: each `tool_result`'s text, and a block without text (a tool
  reference from tool search) as its JSON. Codex: a direct MCP call's
  `structured_content` as compact JSON (what `codex-rs` gives the model), a
  shell command's output.
- `duration_s` and `cost_usd` (Codex estimated from tokens, as above).

The report gives success over every run and medians over the runs without
an error. `bench.py jobs-report --rescore --workdir <dir>` scores each run
again with the current checks and call metrics, on the home and output it
left in `<dir>`; the start state is rebuilt from the seed, since the skill
files and links do not depend on the day the home was built. It writes this
seed's rescored records to a new `runs-jobs-rescored-<time>.jsonl` beside
the results file and never rewrites the results file, so a run that appends
meanwhile cannot be lost. A CLI run from before the call log keeps its
recorded call counts.

### Baseline (1 December 2026)

Skill Studio at f68e7578 (main), method `mcp`, 3 runs per cell, seed
20261201: 30 runs, $7.12 (Codex estimated from tokens). Medians; success
counts every run. Tool-result bytes are what the model read (see above).

| Job        | Agent                   | Success | Calls | Wrong calls | Input tokens | Output tokens | Tool-result bytes |  Time |
| ---------- | ----------------------- | ------: | ----: | ----------: | -----------: | ------------: | ----------------: | ----: |
| `tidy`     | Claude Code, Sonnet 5.5 |     3/3 |    11 |           1 |      616,054 |         3,868 |           192,904 |  86 s |
| `tidy`     | Codex, GPT-6.1 Sol      |     3/3 |    14 |           1 |    1,298,142 |         2,005 |         1,680,852 | 213 s |
| `turn_off` | Claude Code, Sonnet 5.5 |     3/3 |     7 |           0 |      316,822 |         1,062 |            89,455 |  21 s |
| `turn_off` | Codex, GPT-6.1 Sol      |     3/3 |     6 |           0 |      399,303 |           599 |            82,728 |  42 s |
| `fix`      | Claude Code, Sonnet 5.5 |     3/3 |     9 |           0 |      314,898 |         3,824 |           123,440 |  39 s |
| `fix`      | Codex, GPT-6.1 Sol      |     3/3 |    10 |           0 |      262,319 |           619 |           182,986 |  38 s |
| `undo`     | Claude Code, Sonnet 5.5 |     0/3 |     4 |           0 |      131,634 |           415 |            20,551 |  10 s |
| `undo`     | Codex, GPT-6.1 Sol      |     0/3 |     2 |           0 |      153,310 |           265 |            18,516 |  18 s |
| `cleanup`  | Claude Code, Sonnet 5.5 |     3/3 |     7 |           0 |      353,050 |         3,432 |           105,433 |  34 s |
| `cleanup`  | Codex, GPT-6.1 Sol      |     3/3 |     6 |           0 |      300,945 |         1,548 |         1,073,210 |  52 s |

What it shows:

- Agents finish the jobs, but at a cost far from #833's target for
  `tidy` (at most 4 calls and 8K tokens of tool results, about 32 KB).
  Claude Code read 193 KB in 11 calls; Codex 1.7 MB in 14 (56 in one run,
  where it called `scan` once per skill).
- `undo` failed in all 6 runs, the same way: each agent read `list_events`,
  saw the newest row (the `park` half of the turn-off) and called
  `unpark`, which leaves the per-agent copies. The product's history shows
  one change as two rows, and the newest one points at the wrong undo.
- Codex reads about 10 times the bytes of Claude Code on `tidy` and
  `cleanup`. On `tidy`, Claude Code asked `library` for four fields
  (`fields`) on its second page; Codex took whole pages and called `scan`
  per skill.
- The `cli` method has not been run yet.

## Limits

- One fixture. The traps are the ones we know of. A real home folder has more
  shapes. The fixture is a test of reading skill logs, not of general coding.
- Three runs per cell show the spread, not a confidence interval.
- The fixture was built before the Skill Studio fixes it measures (#606,
  #613, #626), and the same team wrote both. The traps come from real log
  shapes, but a fixture can still favour the tool that was tuned on it.
- Codex and OpenCode costs are estimates.
- pi and OpenCode reach Anthropic and Moonshot models through OpenRouter, not
  through the model maker's own API.
- the Grok Build app is not in this run: its CLI on the test machine was signed out and
  out of date. The `grok` command is turned off.
- A run that hits the 900-second limit counts as an error and is left out of
  the medians.

## Known Skill Studio issues on this fixture

| Issue                                                                                              | Effect                                                                                     |
| -------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| Read-only commands (`scan`, `usage`, `invocation`) take a write lease in `~/.skill-studio/leases`. | They fail when that folder is not writable, for example under `codex --sandbox read-only`. |
| `--home` does not override `CODEX_HOME`.                                                           | Under Codex, the CLI reads the agent's own Codex folder unless `CODEX_HOME` is pinned.     |
| `scan --json` and `invocation --json` print about 150 KB and 120 KB for 38 skills.                 | Agents spend tokens on long paths before they get to the counts.                           |

## Answer contracts

`bench.py contract` checks each question with one CLI call and one MCP tool
call, without a model. A code extractor reads only the returned output. The
existing scorer checks the answer against truth held in memory. A pass also
needs output of at most 2,048 bytes. The JSON report records the call, size,
seed, byte count and reason. Missing product fields fail the contract.

Sizes 40, 400 and 4,000 add skills and months of sessions with the same traps.
Size 36 keeps the published fixture and truth. CI checks sizes 40 and 400 against built binaries on each pull request.
`contracts/baseline.json` stores passes by question, size, seed and transport.
`--check` rejects regressions among the entries tested in that run.

## Launch rerun

The three tasks, models, seed, library size and trial counts are those of
the November 29 matrix. Fixture version 3 computes the Git tree IDs of the
installed synthetic pack folders after constructing them, so clean files
have clean lock entries. The usage prompt asks for exactly the fields the
scorer checks. The sandbox separates the trials' work folders. Each raw row
records the binary fingerprint, build ID, sandbox flag and the host's load
averages before and after the model call. The report date comes from the trials.

The three planned repetitions supply each group's median and range. Keep
all valid planned repetitions, including slow ones. For a diagnostic
outlier check, the publication report flags a duration more than three times its cell median and
over 60 seconds above it. Extra observations stay separate from the headline
sample and cannot replace a valid original. A failed attempt contributes
to spend, and only a scored retry completes its cell.

After the MCP answer redesign, rerun all paired tasks for time, tool calls,
accuracy, token totals and model-cost estimates. Also rerun the MCP answer
contracts, cleanup-flow byte checks and recorded tool examples. The listing
calculator, agent catalog and license use separate sources.

The [launch measurements](../../docs/perf/launch-2026-12-02/README.md) include the scored trials, costs, machine load, fixture differences and remaining answer limits. The [homepage comparison](../../docs/perf/launch-2026-12-02/claims.md) reports both publications side by side.
