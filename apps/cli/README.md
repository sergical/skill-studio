# skill-studio

The Skill Studio command line: a thin adapter over `skill-studio-core`. It
builds a `RuntimeScope` and a set of ports from flags and the environment,
calls one core operation, and prints the result. It holds no policy of its
own — issue derivation, capability facts, and exit statuses all live in the
core, so the CLI, the desktop app, and the MCP server agree.

## Commands

`skill-studio --help` lists the commands by what they are for.
Run `skill-studio <command> --help` for each command's flags.

- `show blue` lists skills known to need or run blue under “Needed by”
  (`dependents` in JSON). “Mentioned by” (`mentioned_by`) now contains
  only other references. Check `links blue` for source lines and which
  agents can follow each link before removing a copy.
- `park` and `unpark` take up to 100 skill names in one call, and so does
  `remove --json`. `unpark` brings back every parked copy of a name. When a
  name matches more than one copy, `park` and `remove` name each copy and exit
  2; run them again with `--ref` and the ref of one. `scan <name>` prints the
  ref of each copy. `remove --json` also takes the place, as in
  `--where global`.
- Repeating `park` on a copy already parked returns its parked path and
  `already_parked: true` with `--json=full`, and lists the skill under
  `unchanged` with `--json`. Only a copy moved by this request gets a new event id.
- `turn-off blue --agent pi --project . --dry-run` previews the change for a
  skill in this repo. Drop `--dry-run` to apply it. Use `turn-on` to reverse it.
  Both directions require `--confirm` if Git tracks the settings file or
  Skill Studio cannot check. Sharing the change affects everyone using that
  agent in this repo.
- `--project-path .` also finds a skill that is only in this repo. For a skill installed at home, use `turn-off blue --agent claude-code
  --project-path .` to change only this repo. Use the same arguments with
  `turn-on`. Claude Code and OpenCode support this. The same confirmation
  applies to a shared setting.
- `usage` lists skills not used in the last `--days` (default and maximum 30) when an agent that loads them has readable history. With no such
  history, the skill stays in the report under “Usage unknown.”
- `usage --compare` shows each skill agent by agent: uses, whether you asked
  or the agent chose it, how much of its description the agent sees, and
  whether to keep it. A hidden skill can be manual-only or turned off. An
  over-budget skill did not fit in the agent's list.
  `--agent claude-code --not-used-by codex` keeps the
  skills Claude Code uses and Codex does not.
- `mcp` serves the Skill Studio MCP server over stdio.

The [CLI contract snapshot](../../.gate/snapshots/cli.snap) also records
help for internal commands and nested subcommands. For example,
`preview-repair` and `apply-repair` serve the frontmatter repair flow.
`watch` emits one JSON line per inventory change. Use `--since <revision>`
to skip the first line if the revision matches. `schema` writes the core
DTO schemas.

## Prepare a local skill comparison

```sh
skill-studio eval ./draft --prepare ./comparison --model opus,sonnet --runs 2 --max-cost-usd 5
```

This creates a [Claude Code plugin](https://code.claude.com/docs/en/plugin-evals)
in a new folder outside both inputs. It starts no runs, sends nothing and
needs no Claude installation. Three cases in this example would mean 12 runs
with the skill and 12 without, before grading. Model names describe the plan
only. Add `--json` to save the plan from stdout.

It then prints one `claude plugin eval` command per model, a rough cost and
the cap for each. You run the commands yourself. They use your Claude plan or
API credit, and send the skill and its cases to the model. `--max-cost-usd` is
required and split evenly over the models. Claude Code checks it before each
run, so the last run can pass it. The cost is a guess from two other
comparisons until this skill has saved scores for every model. `--judge-model`
picks the model that grades (`haiku` by default). If a case needs a tool such
as Bash, add `--allow-tools` to the printed command.

Each case needs `evals/<case>/prompt.md` and at least one `graders/*.md`
with a grader type in its frontmatter. Use `--cases ./my-cases` instead of
editing a managed skill. Preparation checks the layout and grader types. Use flat cases without
mocks, `case.yaml`, transcript-based baseline graders or prompt overrides
for name, runs, model, plugins or environment.

The command copies `SKILL.md` and looks for literal paths under `scripts/`,
`references/` and `assets/`, including paths starting with `${CLAUDE_SKILL_DIR}/`.
It also recognizes Markdown links to files beside `SKILL.md`. Check the lists
of copied and unresolved references. Links into other folders appear as
unresolved. The command never expands a pattern or copies
a whole directory. Repeat `--resource scripts/helper.py` for dependencies and
paths with spaces. A missing explicit file stops preparation.

Keep credentials out of the input files. Check the copy before using it
elsewhere. Delete the new folder to discard the comparison.

## Save the scores of a comparison

After you ran the printed commands:

```sh
skill-studio eval --save ./comparison
```

`--save` reads the results in the comparison folder and keeps the complete
ones in `~/.agents/skill-evals.json`: the model, the judge, the date, the
cost, a score with and without the skill for each case, and a fingerprint of
the SKILL.md that was compared. It keeps no prompts, answers or case names,
starts no runs and sends nothing. Partial or failed results are left out, with
the reason. Saving the same result twice changes nothing. The newest 50 results
of each skill stay; delete the file to clear them all.

It then prints the newest score per model, as the average over the cases, also
for a draft that is not installed. Once the skill is installed,
`skill-studio show draft` and the MCP tool `skill` list the scores too, and say
when SKILL.md has changed since. Do not edit SKILL.md inside the comparison
folder: `--save` refuses then, because it cannot know which text was scored.

## Read local comparison scores

```sh
skill-studio eval --result 'Opus 5.5=./first.json' --result 'Fable 5.2=./second.json'
```

Give each [Claude Code version 1 result](https://code.claude.com/docs/en/plugin-evals#json-result)
a unique label. Skill Studio does not verify which model ran. It reads only
the files you name (regular files up to 16 MiB each, no symbolic links).
It needs no skill folder, starts no runs and saves or sends nothing.

Cases are numbered in file order to keep their names private. Each report
stands alone. A score of 0.75 with a difference of +0.50 means 0.25 without
the skill. The reader withholds that comparison for incomplete reports,
missing scores or differences, missing or uneven runs, skipped paid graders
and failed or aborted runs. The reported cost is a list-price estimate.
Use `--json` for unrounded scores. Unknown amounts and unavailable scores are
`null`.

## Scope flags

- `--fixture <dir>` uses a fixture directory and opens existing leases at
  `<dir>/.skill-studio/leases`.
- `--home <dir>` uses that directory as a live home. It keeps history at
  `<dir>/.skill-studio/history` and leases at `<dir>/.skill-studio/leases`.
- With neither flag, the CLI uses the host home. It keeps history and leases
  under `$XDG_DATA_HOME/skill-studio` or, if unset or empty,
  `~/.local/share/skill-studio`.
- Repeat `--project <dir>` to name projects. Live scopes with no explicit
  projects use `HostProjectDiscovery`.

When no choice is saved, the CLI sends crash reports, anonymized traces and
anonymous usage counts.
With telemetry on, agents can also send written feedback to the Skill Studio team
through Sentry using `skill-studio feedback` or the MCP tool `send_feedback`, without
a separate confirmation from Skill Studio.
A choice saved in the app, or with `skill-studio telemetry off`, stays off.
`skill-studio telemetry on` turns it back on, and `skill-studio telemetry status`
prints the live answer. Set `SKILL_STUDIO_TELEMETRY` to `0` or `false`,
`DO_NOT_TRACK=1`, or `CI` to turn telemetry off for that process. The first
run that sends prints one line on stderr, and usage counts start after it, also
when an agent runs the CLI and gets that line. Other values of
`SKILL_STUDIO_TELEMETRY` leave the saved setting in effect.

## Output

`--json` prints one JSON document with a trailing newline. Most commands
print a `ResultEnvelope`. The commands under [Compact answers](#compact-answers)
print the answer of the matching MCP tool, and the envelope with
`--json=full`. Without `--json`, it prints text for a person or an agent and
uses the same exit status. `diagnose`, `conflicts`, `outdated` and `links` follow the rules in
[CLI output](../../docs/cli-output.md): the counts first, then ten rows, then
the command that prints the rest. `--json` never prompts and never colors.

### Compact answers

| Command                  | MCP tool                    | `--detail full` adds                             |
| ------------------------ | --------------------------- | ------------------------------------------------ |
| `status`                 | `overview`                  | every place, copy and dependent of a candidate   |
| `show`                   | `skill`                     | each copy's full ID and path                     |
| `scan`                   | `skills`                    | descriptions, and where each copy is             |
| `usage`                  | `usage`                     | who asked for each use, and gaps in the history  |
| `events`                 | `history`                   | event IDs, whether each can be undone, and paths |
| `listing`                | `skill_lists`               | every skill, hidden ones too                     |
| `extras`                 | `extras`                    | each row's `file`                                |
| `pack list`, `pack show` | `packs`                     | each pack's copies, readers and install command  |
| the same with `--remote` | `check_updates` with `pack` | each copy's result                               |
| `outdated`               | `check_updates`             | versions, and why a check could not run          |
| `park`, `unpark`         | the same name               | up to 32 KB of rows and files, for every write   |
| `turn-off`, `turn-on`    | `turn_off`, `turn_on`       |                                                  |
| `invocation` with a mode | `set_mode`                  |                                                  |
| `fix`, `split`           | the same name               |                                                  |
| `review set`, `clear`    | `set_review`                |                                                  |
| `undo`, `restore`        | `undo`                      |                                                  |
| `add`, `pack add`        | `install`                   |                                                  |
| `update`, `pack update`  | `update`                    | every skipped skill                              |
| `remove`                 | `remove`                    |                                                  |
| `pack remove`            | `remove_pack`               | every skipped skill                              |
| `pack export`            | `export_pack`               | the files, also after the export                 |

The answer has the fields of the MCP tool, with its schema, correlation ID and
scope under `meta`. It keeps the rows that fit in 4 KB, or 32 KB with
`--detail full`. To continue a cut list, repeat the scope and filters with
`--cursor <page.next>`. `--limit`, `--fields` and `--count-by` work as below.

An answer that could not read everything, or that met a change still running
after a 2 second wait, has `partial: true` and `notes`, and exits 4.
`pack list|show --remote` also exits 4 when `packs_unknown` says that a source
could not be asked. An error prints `error.code` and `error.message`.

A `call` or `fix` names the MCP tool and arguments that act on the answer. The
table gives the CLI command. The `skills` argument is the names on the command
line, `confirm_shared` is `--confirm`, and `handle` is what follows `undo`.

Scripts that read `data`, `page.next_cursor`, `errors` or `timings` should use
`--json=full`. It keeps the original fields, paging and filters. Start a new
page sequence when you switch formats.

`outdated --json` gives the counts, the skills and packs with an update, and
the skills missing from disk. It asks each pack's source too, which the text
output and `--json=full` leave to `pack list --remote`. With skill names it
gives one verdict per skill, and `--count-by currency --limit 0` counts the
verdicts of all skills.

`status --json` counts a skill whose script hides the code it runs under
`warnings`. The text and `--json=full` also name it. It does not ask GitHub:
`needs_attention.updates` comes from the last saved check, and
`updates_from` says when there is none. Use `outdated` for a new check.
With `--project`, it adds the project's skills but counts uses everywhere, so a
skill used in another project is not called unused. The text and `--json=full`
count uses in the named projects only.

`scan --json` lists the skills that are not parked, most used first, with their
uses, agents, source, status and number of copies. Filter them with `--query`,
`--unused DAYS`, `--agent`, `--source`, `--where`, `--status` and
`--mode manual|auto`;
sort them with `--sort name`. Two questions have their own rows and take no
other filter: `--mismatches` (skills that are manual for one agent and auto for
another) and `--conflicts` (skills whose copies differ, of all or of the skills
you name). For the paths of one skill, use `show NAME --json --detail full`. `--json=full`
lists every copy with its ID, and the text lists the copies of a skill you name
with their refs. Both take `--root` and `--copy-status` instead.

`usage --json` lists the skills that were used. Add `--include-zero` for the
rest, `--by agent` or `--by project` for other rows, `--sessions` for recent
sessions, or name one skill. It counts uses in one `--project`.
Use `--json=full` to count several projects together or to keep the `--top` skills.

`events --json` lists the last 7 days. Use `--since` and `--until` for others:
`--since 1970-01-01` is every change. The text and `--json=full` start from the
newest change, whatever its date.

`listing --json` describes each agent's own list as it is now. `--for-project`,
the budget forecasts and `--claude-session`/`--codex-session` need the text or
`--json=full`.

#### Changes

A change lists what it did under `changed`, what was already so under
`unchanged`, and one `undo` for all of it. `skill-studio undo <undo> --json`
reverses the whole answer, and its own `undo` puts it back. Add `--dry-run` to
see the same rows and the files that would change, without changing them.

`park`, `unpark`, `turn-off`, `turn-on`, `invocation --manual|--auto`, `fix`,
`split`, `remove` and `update` take several skills in one call, as names or as
copy refs from `show` (`update` takes only names). All are checked before the
first one changes. When one fails, the answer has `failed` and `not_tried`, its
`undo` covers the earlier ones, and the command exits 4. When none of them
worked, the answer is that `error` and the command exits with its status.
`update` and `remove` still try the other skills, and name a later failure
under `skipped` or `warnings`.

`turn-off` asks for `--confirm` only for a shared settings file. `split --json` gives every agent
that reads the skill its own copy; to choose the agents, use
`--agent` with the text or `--json=full`. `fix --all` fixes every skill
that has a problem.

`undo` without an ID reverses everything the last command changed, whichever
command that was, and the next `undo` does it all again. To reverse one skill
of a command that changed several, pass the ID that `events` prints for it to
`restore --event-id`. `undo <id>` does the same, except for a park, unpark or
remove of several skills, which it reverses whole.

`add --json` refuses a dotagents source you have not used before and names it;
ask the person, then add `--trust`. `pack export` has no `undo`: it only
creates files in the new folder.

### Bounded answers

`scan --json=full`, `diagnose`, `library`, `usage --json=full`, `outdated --json=full`, `invocation`,
`conflicts`, `doctor`, `extras --json=full`, `links`, `listing --json=full`, `sessions`,
`recovery list` and `pack list|show --json=full` return their main list in pages. The main list of `doctor` is `violations`; `listing_cost` gets the
space that is left. Without view flags, the
lists keep the rows that fit in a 32 KB answer, `page` included, main list
first. When a list loses rows, the envelope gets a top-level `page`:

```json
{
  "page": {
    "list": "/skills",
    "total": 4002,
    "returned": 61,
    "next_cursor": "<opaque token>",
    "also": [
      {
        "list": "/inventory/skills",
        "total": 4002,
        "returned": 58,
        "next_cursor": "<opaque token>"
      }
    ]
  }
}
```

Copy a `next_cursor` exactly and repeat the same scope and filters. It
continues its own list. The other lists return only totals. If the cursor
is from an older version or the list has changed, the CLI returns
`invalid_request` and asks you to start again without a cursor.

If one row alone exceeds the 32 KB budget, the answer keeps its other fields
and starts paging each of its lists that does not fit in `page.also`, such as
`/packs/0/skills`, `/listings/0/entries` or `/sessions/0/entries`.
Pass that list's cursor to the same command. On continuation, `page`
describes the nested list and `--limit`, `--fields`, and `--count-by` apply to
its rows. The outer cursor, when present, continues with the next row. A
text too long for the answer is cut, and its note names the field to ask
for. `--fields <name>` with that field alone starts paging the text the same
way: `total` and `returned` count its characters, and the parts in order are
the whole text. A text further inside a row, such as one skill's description in
`listing`, gives a longer part and says how long the whole is. `sessions` pages each agent's
recorded descriptions at `/agents/<n>/captured_descriptions`.

These flags need `--json`. The MCP read tools take the same names
(`limit`, `cursor`, `fields`, `count_by`) as arguments.

| Flag                 | Effect                                                                |
| -------------------- | --------------------------------------------------------------------- |
| `--limit <n>`        | Return `n` rows, even over 32 KB. `0` returns only the totals.        |
| `--cursor <c>`       | Continue the list of a `next_cursor` from an earlier call.            |
| `--fields a,b`       | Keep only these keys in each row.                                     |
| `--count-by <field>` | Put row counts per value of `field` in `page.counts`, over every row. |

A field that is not a row key, or a cursor that is not a `next_cursor`,
gives `invalid_request` and exit 2. `timings` is in the envelope only with
`--time`; MCP answers do not include it.

`library --mode <agent>=<manual|auto>` (repeatable; MCP `modes`) keeps the
rows that each named agent reads in that mode.

In envelope mode an error — including a scope that fails to normalize, such as
`--fixture /nonexistent` — still prints a full envelope with
`status: "error"` and `data: null` in JSON mode. Every invocation carries a fresh ULID `correlation_id`. An error in
human-readable output prints that ID on stderr. Pass it to
`skill-studio report-problem <correlation-id>` to save a local report; add
`--operation` and `--error-code` from that result when you have them.

### Exit statuses

| Exit | Meaning                                                                                                                                                                             |
| ---- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0    | `status: "ok"` with no findings. A `diagnose` or `doctor` result containing only informational notes (JSON severity `off`) also exits 0.                                            |
| 1    | `status: "ok"`, with findings. Examples include `diagnose` (warning or higher), `conflicts`, `doctor` (also a missing or outdated tool), and `fix` (unrepaired items or conflicts). |
| 2    | `status: "error"`, a request- or scope-shaped error (`invalid_request`, `invalid_scope`, `not_found`, `ambiguous_target`, `unsupported`, `backup_expired`, `reported_source`).      |
| 3    | `status: "error"`, a concurrency conflict (`scope_busy`, `stale_proposal`, `drift_conflict`, `ownership_changed`, `already_reverted`, `recovery_pending`).                          |
| 4    | `status: "partial"` when only some results are available, or `status: "error"` with code `incomplete` when a partial scan cannot resolve the requested target.                      |
| 5    | An external tool could not complete the operation (`execution_failed`), or `npx` could not download it with no connection to npm (`registry_unreachable`).                          |
| 69   | The npm launcher could not find, install or start the native package for this platform. It writes a diagnostic to stderr and produces no result.                                    |
| 70   | An internal operation failed (`internal`), or the CLI could not serialize its result as JSON.                                                                                       |
| 74   | Skill Studio could not read or write a file or database (`io`), or could not write to stdout or stderr.                                                                             |
| 130  | `status: "error"`, `code: "cancelled"`.                                                                                                                                             |
| 141  | The reader closed the output pipe first, as in `skill-studio scan \| head`. The command stops without an error message, like a Unix tool that SIGPIPE ends.                         |

A batch with a failed skill exits 4 if the update ran successfully for at least one other skill, even if it changed nothing. If it did not, for example because the others were skipped for local edits, the first failure determines the exit status. The envelope’s `errors` list names each failed skill. In `data`, a failed step has its `code` and `reason` under `state`.

See [result status](../../crates/skill-studio-core/src/ops.rs) and
[error codes](../../crates/skill-studio-core/src/error.rs) for the full rules.

### Extras

List hook events, MCP servers and instruction files by agent and project.

```sh
skill-studio extras --project /path/to/repo --json
skill-studio extras --json --agent codex --detail full
skill-studio extras --json=full --fields harness,path
```

The [compact answer](#compact-answers) has per-agent counts in `agents` and
rows with `agent`, `where`, `kind`, `name` and optional `handlers` in `extras`.
Use `--agent` to filter or `--count-by agent --limit 0` for totals. Unreadable
files in the selected results give a partial answer.

This reads declarations only. It does not show config values or instruction
contents. Unreadable files have an `unreadable` row. Agent trust and enable
settings can prevent a declaration from loading.

### Listing

Show which skills each agent lists for the model with a description, with a
name only, or not at all, and what changes at a 2% Claude Code budget:

```sh
skill-studio listing --claude-fraction 0.02
```

`--codex-max-tokens N` does the same for Codex. `--claude-session <file.jsonl>`
compares with one recorded Claude Code session instead of the newest, and
`--codex-session <rollout-*.jsonl>` with one Codex session. For Codex the
output also gives the tier, the full and names-only costs, how far the budget
is from the next tier, and skills that Claude Code keeps manual-only but Codex
lists. The
command writes no agent settings; it prints the setting text and the file to
put it in.

Show, for the newest 100 sessions of each agent, which skills the model saw
with a description, by name only, or not at all, which ones each session
used, and which ones it possibly missed:

```sh
skill-studio sessions
```

The text output groups skills by finding: listed in nearly every session but
never used, used while listed by name only, possibly missed (a guess from the
session's first prompt), not described now, and installed but out of the
agent's reach. `--sessions N` reads up to 500 sessions per agent;
`--for-project <path>` reads one project's sessions. For each session,
`listing_recorded` tells you whether the client saved a listing. A recorded
count of zero means the listing was empty. OpenCode reports the latest saved
guidance for the session’s agent. pi reports the skills section on the saved branch.

## Local pull requests and pushes

Run `skill-studio sessions --actions` to see which skills were used before
each local pull request or Git push attempt. Session 1 is the newest file for
that agent.
The report covers Claude Code and Codex files modified in the last 30 days,
including older calls in those files. It shows how many sessions it read
per agent and the `--sessions` cap. Copies of a call with the same tool ID
count once per agent and action in the selected files. Skills appear once in order of
first use. A skill used after the call cannot count toward it.

To see which skills ran before PRs were created in the last week, run
`skill-studio sessions --actions --days 7`. The window ends now and uses
the time of the call, even if its result came later. Earlier skill loads in
the same session still count. Choose 1 to 30 days. The same file limits apply.
JSON shows the requested `window.days` and the number of distinct attempts
excluded for missing or invalid call times in `window.undated`. Without
`--days`, the report includes undated attempts too.

The PR table shows how often each skill ran before a confirmed creation.
For example, `3 of 5` means the skill ran before three of the five confirmed
PRs, even if it ran repeatedly. Both agents contribute to the same exact
skill name. The JSON field `confirmed_by_skill` gives these counts across
all selected sessions before paging. `confirmed` gives the total, including
PRs with no recorded skill use.

For pushes in the same week, run `skill-studio sessions --actions --days 7 --json`.
Look at `pushes.confirmed` and `pushes.confirmed_by_skill`. A skill can precede
2 of 3 pushes and 1 of 1 PRs. The top-level counts still cover only PRs.
Each row in `attempts` has an `action` of `push` or `pr_create`.
A direct `git push origin HEAD && gh pr create` can supply both rows in order.
If creation fails after Git reports an update, the push still counts.
Longer chains that include a commit can supply a push without adding a PR
attempt. A failed chain can stop before Git reaches the push.
The undated count covers both kinds of attempt.

A confirmed push needs a Git destination and evidence of an updated,
created or deleted remote branch or tag. Several updates in one push count
once. Dry runs are skipped. An up-to-date result is `unchanged`, a reported
error is `failed` and a quiet success without evidence is `unknown`. Only
confirmed pushes count toward skill totals. The reader recognizes a push
after `git add` and `git commit` joined by `&&`, and `git push 2>&1 | tail -5`
when the output still shows the destination and update. It can miss aliases,
other pipelines, more complex commands and localized output.

A direct `gh pr create` call needs a GitHub pull request URL on its
own line. Warnings and the GitHub CLI hint can accompany it. T3 Code’s
`pull_request_create` must report that it created the PR and return its URL.
Errors and existing PRs reported by T3 count as failed.
Missing or inconclusive results count as unknown. Only confirmed calls count
as new PRs. It recognizes a final create after `cd` or `git push` joined by `&&`,
direct T3 tools and simple Codex scripts that await a single T3 or
`exec_command` call. It skips browser and dry runs. More complex shell
chains and scripts can be missed. The report uses only local evidence.
It does not check GitHub or show prompts, commands or URLs.
