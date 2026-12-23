# skill-studio

The Skill Studio command line: a thin adapter over `skill-studio-core`. It
builds a `RuntimeScope` and a set of ports from flags and the environment,
calls one core operation, and prints the result. It holds no policy of its
own — issue derivation, capability facts, and exit statuses all live in the
core, so the CLI, the desktop app, and the MCP server agree.

## Commands

`skill-studio --help` lists these:

```text
status          Show what needs you. `skill-studio` alone does the same
show            Show everything about one skill
invocation      Check invocation across copies, or set every copy of a skill
scan            List every skill installed for your agents
diagnose        Find broken skills and say what is wrong with each
conflicts       Find skills that have different copies in different places
review          Set, clear, or list skill review dates
library         Show library skills, their sources, uses, invocation modes and agent copies
fork            Keep a local copy of an installed skill and record its upstream for later pulls
pack            List, add, update, remove or switch the source of packs: one source that ships skills
recovery        List or drop interrupted writes that recovery cannot undo
usage           Show which skills your agents used in the last 30 days, and which they did not
park            Turn a skill off for all agents. You can turn it on again later
turn-off        Turn a skill off for one agent and keep it on for the others
turn-on         Turn a skill back on for one agent, after turn-off in its settings
unpark          Turn a parked skill on again
enable          Same as `unpark`: turn a parked skill on again
disable         Same as `park`: turn a skill off for all agents
remove          Remove a skill. Copies you made go to a recovery folder
fix             Repair a skill's problems and list the ones it cannot repair
undo            Reverse your last change
events          List your past changes, newest first [alias: history]
restore         Reverse one change from your history
add             Install a skill for one or more agents
outdated        List skills that have an update
update          Update installed skills
mcp             Start the MCP server so an agent can tidy your skills
links           Show which skills read, run or mention other skills, and whether each link works for every agent that loads the skill. Writes nothing
served-skills   List skills advertised by one running loopback MCP server, without loading them
extras          List hook events, MCP server names, and instruction file paths. Writes nothing
listing         Show which skills each agent lists for the model with a description, with a name only, or not at all. This writes nothing
sessions        Show, per recent session, which skills were listed with a description, by name only, or not at all, which were used, and which were possibly missed. This writes nothing
doctor          Check skill state and model listing budgets. This writes nothing
report-problem  Save a local problem report using the fields from a previous result
help            Print this message or the help of the given subcommand(s)
```

Run `skill-studio <command> --help` for each command's flags.

- `park` and `unpark` take up to 100 skill names in one call; `remove`
  takes one. When a name matches more than one copy, the command lists each
  copy's path and id and exits 2; run it again with `--id`. `scan` prints the
  id of each copy.
- Repeating `park` on a copy already parked returns its parked path and
  `already_parked: true`. Only a copy moved by this request gets a new event id.
- `usage` lists skills not used in the last `--days` (default and maximum 30) when an agent that loads them has readable history. With no such
  history, the skill stays in the report under “Usage unknown.”
- `usage --compare` shows each skill agent by agent: uses, whether you asked
  or the agent chose it, how much of its description the agent sees, and
  whether to keep it. `--harness claude-code --not-used-by codex` keeps the
  skills Claude Code uses and Codex does not.
- `mcp` serves the Skill Studio MCP server over stdio.

The [CLI contract snapshot](../../.gate/snapshots/cli.snap) also records
help for internal commands and nested subcommands. For example,
`preview-repair` and `apply-repair` serve the frontmatter repair flow.
`watch` emits one JSON line per inventory change. Use `--since <revision>`
to skip the first line if the revision matches. `schema` writes the core
DTO schemas.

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

When no choice is saved, the CLI sends crash reports and anonymized traces.
With telemetry on, agents can also send written feedback to the Skill Studio team
through Sentry using `skill-studio feedback` or the MCP tool `send_feedback`, without
a separate confirmation from Skill Studio.
A choice saved in the app, or with `skill-studio telemetry off`, stays off.
`skill-studio telemetry on` turns it back on, and `skill-studio telemetry status`
prints the live answer. Set `SKILL_STUDIO_TELEMETRY` to `0` or `false`,
`DO_NOT_TRACK=1`, or `CI` to turn telemetry off for that process. The first
run that sends prints one line on stderr. Other values of
`SKILL_STUDIO_TELEMETRY` leave the saved setting in effect.

## Output

`--json` prints the `ResultEnvelope` as one compact JSON document with a
trailing newline, and exits with `envelope.exit_status()`. Without
`--json`, it prints text for a person or an agent and uses the same exit
status. `diagnose`, `conflicts`, `outdated` and `links` follow the rules in
[CLI output](../../docs/cli-output.md): the counts first, then ten rows, then
the command that prints the rest. `--json` never prompts and never colors.

### Bounded answers

`scan`, `diagnose`, `library`, `usage`, `outdated`, `invocation`,
`conflicts`, `doctor`, `extras`, `links`, `listing`, `sessions`,
`recovery list` and `pack list|show` return their main list in pages. The main list of `doctor` is `violations`; `listing_cost` gets the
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

An error — including a scope that fails to normalize, such as
`--fixture /nonexistent` — still prints a full envelope with
`status: "error"` and `data: null` in JSON mode; the CLI never panics
bare. Every invocation carries a fresh ULID `correlation_id`. An error in
human-readable output prints that ID on stderr. Pass it to
`skill-studio report-problem <correlation-id>` to save a local report; add
`--operation` and `--error-code` from that result when you have them.

### Exit statuses

| Exit | Meaning                                                                                                                                                                             |
| ---- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0    | `status: "ok"` with no findings. A `diagnose` or `doctor` result containing only informational notes (JSON severity `off`) also exits 0.                                            |
| 1    | `status: "ok"`, with findings. Examples include `diagnose` (warning or higher), `conflicts`, `doctor` (also a missing or outdated tool), and `fix` (unrepaired items or conflicts). |
| 2    | `status: "error"`, a request- or scope-shaped error (`invalid_request`, `invalid_scope`, `not_found`, `ambiguous_target`, `unsupported`, `backup_expired`).                         |
| 3    | `status: "error"`, a concurrency conflict (`scope_busy`, `stale_proposal`, `drift_conflict`, `ownership_changed`, `already_reverted`, `recovery_pending`).                          |
| 4    | `status: "partial"` when only some results are available, or `status: "error"` with code `incomplete` when a partial scan cannot resolve the requested target.                      |
| 5    | An external tool could not complete the operation (`execution_failed`).                                                                                                             |
| 69   | The npm launcher could not find, install or start the native package for this platform. It writes a diagnostic to stderr and produces no result.                                    |
| 70   | An internal operation failed (`internal`), or the CLI could not serialize its result as JSON.                                                                                       |
| 74   | Skill Studio could not read or write a file or database (`io`), or could not write to stdout or stderr.                                                                             |
| 130  | `status: "error"`, `code: "cancelled"`.                                                                                                                                             |
| 141  | The reader closed the output pipe first, as in `skill-studio scan \| head`. The command stops without an error message, like a Unix tool that SIGPIPE ends.                         |

A batch that updates some skills and fails on others exits 4. When every update fails, the first failure determines the exit status. Each failed item has its own `error`. The envelope’s `errors` list names each failed skill.

See [result status](../../crates/skill-studio-core/src/ops.rs) and
[error codes](../../crates/skill-studio-core/src/error.rs) for the full rules.

List hook events and counts, MCP server names, and instruction file paths:

```sh
skill-studio extras --project /path/to/repo --json
```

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

This reads declarations only. It does not show config values or instruction
contents. Unreadable files have an `unreadable` row. Agent trust and enable
settings can prevent a declaration from loading.
