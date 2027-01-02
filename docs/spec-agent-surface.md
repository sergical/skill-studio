# Agent surface (MCP and CLI `--json`, schema 2)

> **Status: planned design, partly built.** This is the design from
> [#833](https://github.com/sergical/skill-studio/issues/833). Slices 1 and 2,
> the reads, have shipped ([#869](https://github.com/sergical/skill-studio/pull/869)
> and slice 2's PR), and slice 3's writes (`park`, `unpark`, `turn_off`,
> `turn_on`, `set_mode`, `fix`, `split`, `set_review`, `undo`);
> see [Built today](#built-today). Every rule and tool marked
> "planned (slice N)" does not exist yet; the slice numbers follow #833's
> slice list.

What an agent gets from Skill Studio: the MCP tools and the JSON the CLI
prints. Design note and measurements:
[#833](https://github.com/sergical/skill-studio/issues/833). The desktop app
calls the core directly and is not covered here.

Two versions are separate: the answer **schema** (2, this document) and the
MCP **protocol revision** the server speaks (2025-11-25 today; 2026-07-28
once `server/discover` and list cache hints ship, planned (slice 5)).

## Built today

- **MCP tools with the schema 2 answer:** the nine reads `overview`,
  `skills`, `skill`, `skill_lists`, `extras`, `usage`, `history`, `packs`
  and `check_updates` (`apps/mcp/src/agent_tools.rs`). Each has a `title`,
  read-only annotations and an `outputSchema`; `overview` sets
  `_meta["anthropic/alwaysLoad"]`. They follow the answer shape, refs,
  `where`, per-answer `untrusted` paths and the 4 KB default below. A read
  that meets a running change answers `partial: true` (rule 7), and no read
  changes a file in the home (rule 9).
- **Standalone export:** `export_pack` replaces `pack_export`. Its schema 2
  answer lists the copies in `changed` and counts all skills and files in
  `changed_total` and `files_total`. It has no history event or Undo handle.
- **Undoable writes with the schema 2 answer:** `park`, `unpark`, `turn_off`,
  `turn_on`, `set_mode`, `fix`, `split`, `install`, `update`, `set_review`, `remove`, `remove_pack` and `undo`
  (`crates/skill-studio-core/src/agent/writes.rs`, `agent_writes.rs`,
  `skill_writes.rs`, `install_skills.rs` and `update_skills.rs`). `turn_off` replaced `turn_off_check` and
  `turn_off_for_agent`; `fix` replaced `preview_frontmatter_repair`,
  `apply_frontmatter_repair` and the schema 1 `fix`; `split` replaced the
  schema 1 `split`; `update` replaced the schema 1 `update`, `update_all` and
  `pack_update`. `update` also answers `up_to_date`, a count, and `skipped`:
  the skills it left alone, grouped by reason. `fix` also answers `left`: what it could not fix and
  why. `install` takes a `skill` or `pack` and replaces `add` and `pack_add`.
  `remove_pack` replaces `pack_remove` and groups skipped copies by location and reason.
  The other tools take `skills` (names, refs or full ids, up to 100)
  or an undo `handle`. The writes answer
  `changed`, `unchanged`, `failed`, `not_tried` and one `undo` handle for
  the whole call (rules 5 and 6). `undo` also takes any `history` handle.
  A call that changed nothing and failed answers as an error.
- **Wrong arguments:** every tool, schema 1 too, refuses an argument it does
  not take, also inside a nested one, before it runs
  (`apps/mcp/src/arguments.rs`). The error names the
  arguments it takes. It has a `fix` only when the call named its skill
  under another tool's name for it (`skill`, `name`, `skills`); a call that
  would lose an argument could change more than the agent asked for.
- **The older tools are the schema 1 surface.** The server lists them only
  with `SKILL_STUDIO_MCP_DEV_TOOLS=1` (`apps/mcp/README.md`).
  They take schema 1 inputs and return
  the schema 1 envelope.
- **CLI:** `status`, `show`, `usage`, `events`, `listing`, `extras`, `outdated`, `pack list` and `pack show` print schema 2
  with `--json`. Other commands keep their existing output.

## Who it is for

An agent working for one person on their own computer. The person asks for
a job: "tidy up my skills", "turn pdf off for Codex", "why is this one
broken?", "undo that", "what changed this week?". The agent should finish
the job in a few calls, read only what the next decision needs, and never
change more than the person asked for.

## Rules

1. **The answer is the payload.** `structuredContent` holds only what helps
   the agent decide. Claude Code, VS Code and Codex direct calls show the
   model only `structuredContent`. Gemini CLI shows only the text block.
   Codex code mode and ChatGPT can show both (measured: see
   [apps/mcp/README.md](../apps/mcp/README.md)). So the text block is the same
   compact JSON, and the fix for size is a small payload, never a dropped
   copy.
2. **Summary first, with candidates.** A read answers with counts and the
   items worth acting on, ranked, each with what the agent needs to act:
   uses in the window, what depends on it, where it is, and anything that
   would block the change. Warnings that need no action are a count, not
   rows, unless asked for.
3. **Names first, refs for copies.** Skills are addressed by name. A copy is
   addressed by its `ref` (8 hex characters) or by name plus `where`. A ref
   names a place, not its contents, so any write that was previewed checks
   the copy's full id and content again before it changes anything.
4. **One tool per kind of effect.** A tool reads or writes. A tool never
   widens what it changes: turning a skill off for one agent is its own tool
   with a required `agent`, and refuses when it cannot keep the other agents
   as they are.
5. **Writes apply at once, and any write can be previewed with `dry_run`.**
   Built for `park`, `unpark`, `turn_off`, `turn_on`, `set_mode`, `fix`,
   `split`, `install`, `update`, `set_review`, `remove`, `remove_pack`, `export_pack` and `undo`.
   - A write names its targets and applies in one call. Undoable writes
     return a handle.
   - The server text, the tool descriptions and the usage skill state one rule
     for when an agent asks. A change the person named is made at once. A
     change the agent chose ("tidy up", "fix everything"), or a named one that
     reaches further than the person said, is shown as a dry run and made only
     after they agree. The calls that `overview` suggests are dry runs.
   - Every write takes `dry_run: true` (#952). The same write runs against
     a view of the disk that keeps its changes in memory and a history that
     keeps its rows in memory. It answers what the write would answer, with
     `dry_run: true`, no `undo` or `open_sessions`, and `files`: each path outside Skill
     Studio's data folders that it would add, remove, move or change.
     Nothing is written, not even a history row. `update` is different: its
     dry run asks the real sources and names the skills it would update,
     without `files`, because only the installing tool knows those.
     `export_pack` uses the exporter's own file plan. Its `files` are
     relative to `dir`, listed on preview and with full detail.
     A dry run is optional;
     tool descriptions suggest it for a large or unfamiliar change.
   - A dotagents-managed park previews the move and ledger edits in memory.
     Removal previews the folders and links it backs up and the installer
     records it would edit. Install previews destination folders and links
     without running an installer. It reads the Git source when listing
     a whole pack. A write that cannot predict an external command's
     changes refuses a dry run with `unsupported`.
   - There are no plan tokens. A dry run shows what the write would do
     now. The real write reads its targets again under the exclusive lease
     and acts on what it finds then, which can differ when something changed
     after the dry run; its answer and `undo` cover what it did. The shared
     guards refuse a target that changes during the write.
   - A tool without a dry run refuses `dry_run: true` and runs nothing.
   - A path named after a new event id, such as a quarantine folder, shows
     the id as `<new id>`: the real write gets another one. When `files` is
     cut to fit the answer, `files_total` says how many there were.
   - MCP clients may auto-approve tools, and the CLI has no client, so
     Skill Studio never relies on a client prompt for safety.
6. **Undo is exact.** Built for `park`, `unpark`, `turn_off`, `turn_on`, `set_mode`, `remove` and `remove_pack`. Every write returns `undo`: one handle that reverses
   everything the call changed, also when a batch finished only part of its
   items (the answer then lists what changed and what did not).
   `undo {handle}` takes it. A tool that cannot be undone says so in its
   description and answer. To reverse `export_pack`, check for later edits
   and remove only the exported files.
7. **Errors say how to fix the call.** Every error has a stable `code`, a
   `message` and, when one exists, a `fix`: a call that would work. A `fix`
   is offered only for problems Skill Studio can repair. A `scope_busy` error
   includes `busy.pid` and `busy.age` when the lease identifies its holder.
   A read never answers `scope_busy`: when a change is running it waits the
   scope's read wait (2 s), then reads anyway and answers `partial: true`
   with a note that the answer may show the change half done.
8. **Untrusted text is marked per answer.** `untrusted` lists the JSON paths
   in this answer that hold text from disk or from other tools, including
   inside `error`, `notes` and `fix.args`. A path is listed only when the
   answer has a value there. `[]` is each item of a list, `*` each value of
   a map.
9. **Reads change nothing.** A tool with `readOnlyHint: true` leaves every
   file in the home as it was, history included; a test calls each one and
   compares the home byte for byte. Three exceptions: a read that counts uses
   saves its cache of parsed session history (`cli-skill-uses.json` in the
   app data folder), which holds nothing that is not in that history; a
   history read records its read position in SQLite's shared-memory file
   (`-shm`, which holds no data) when a `-wal` is there; and on a home Skill
   Studio never wrote to,
   the schema 1 reads still create Skill Studio's own lease lock file once,
   so a scan cannot race the first write; they are developer tools.
10. **The product's words.** agent (never harness or client), use and used,
    Global and Project, Broken, Warnings and Updates, park, turn off, fix,
    remove, pack, skill list. See [DESIGN.md](../apps/desktop/DESIGN.md#words).

## Answer shape

Success:

```json
{
  "untrusted": ["skills[].name"],
  "skills": [{ "name": "pdf", "uses": 4 }],
  "page": { "total": 40, "next": "…" }
}
```

A write adds `undo` (a handle) and `changed` (what it did): each row has
`skill`, `from` and `to` (`where` values), or `undid` for an undo. Rows
that needed no change go in `unchanged` with a `why`, and a batch that
stopped early names the `failed` item and the items `not_tried`. In `overview`,
each job is `{total, skills: [...], call}`: `call` acts on the listed
candidates, so the agent can show it and make it. Today
only the unused and duplicate groups have a `call`. Unused lists only skills that
nothing blocks, and `blocked` counts the others by reason. Duplicate parks the
extra copies by ref. A row shows 3 of its `where`,
`copies` and `dependents`, and `left_out` counts the rest, unless `detail` is
`full`. `page` appears
only when a list was cut. `partial: true` and `notes` appear only when some
of the disk or history could not be read, or a change was running.

Error (`isError: true`):

```json
{
  "untrusted": ["error.message"],
  "error": {
    "correlation_id": "01HF7YAT00FM2XCD35APVAXSQ1",
    "code": "not_found",
    "message": "The scan found no skill named pdff.",
    "fix": { "tool": "skills", "args": { "query": "pdf" } }
  }
}
```

`_meta` holds `skill-studio/schema` (2), `skill-studio/correlation_id` and
`skill-studio/scope` (scope id, kind and home only; the project list stays
out of every answer). `where` values in the payload are unambiguous on
their own (below), so the model never needs `_meta`.

**Size.** The default limit is 4 KB of `structuredContent` as compact UTF-8
JSON. `detail: "full"` raises it to 32 KB and adds every field. `limit`,
`cursor` and `fields` page lists as before; a cursor always advances. The
lists of one answer share its first page: each gets an equal part of the
bytes, and what a short list leaves goes to the lists after it.
`history` pages by position instead: `next` is the last change shown, and
the next page holds the older changes, so a change made between two pages
neither stales the cursor nor repeats a row. A
write's answer is never cut below its outcome, `undo` and `changed` counts.
A pack that cannot fit on one page keeps its install command or update
count while its lists continue with the cursors in `page.also`. A row
that still exceeds the limit is shortened to its identity and status, and
`notes` names `detail: "full"` and asking for one field alone. A long text or
list asked for alone pages with its own cursor.

### Refs and `where`

- A `ref` is the first 8 hex characters of the SHA-256 of a copy's full id.
  Inputs accept a ref or a full id. A ref that matches no copy is
  `not_found`; one that matches several is `ambiguous_target`, with the matching full ids in
  `fix.matches`. Use `fix.tool` and `fix.args` for the suggested read.
- `where` is a place, then optionally `/` and an agent for that agent's own
  folder there: `global` (the shared `~/.agents/skills`), `global/codex`
  (Codex's own folder), `project:app` or `project:app/codex`. A project is
  named by its folder name, or by its path when two projects share a folder
  name. Two places sit outside a home or project: `parked` (or
  `parked/codex` for a copy parked from Codex's folder) and
  `plugin/claude-code` (an agent's plugin cache). Omitted on an input means
  every place the skill is installed.

## Tools

Annotations follow the MCP definitions: moving, replacing or clearing
existing state is destructive even when it can be undone. Every tool has an
`outputSchema`. It names every field and describes only the top-level ones: the server
instructions explain `untrusted`, `page`, `partial`, `notes` and `error` once. `openWorldHint` is true only for tools that
run `npx`, `git` or `gh` (`park`, `unpark`, `turn_off`, `turn_on` and `undo` ask git whether it
tracks a folder, and run dotagents for the skills it manages). `overview` takes its Updates count from checks saved in the last 6 hours, asks GitHub about copies they do not cover, and sets `_meta["anthropic/alwaysLoad"]`.

**Reads** (`readOnlyHint: true`):

| Tool            | Does                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       | Replaces                                                                                  |
| --------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `overview`      | Counts (skills, used and unused in 30 days, parked, per agent); Needs attention (Broken, Warnings, and Updates: skills with an installed copy behind its source, the same per-copy check as Home, plugin updates left out); skill lists that cut skills, per agent; and up to 10 candidates per job (broken, unused, duplicate), each with uses, `where` and dependents; unused skills that cannot be parked now are counts per blocker. The unused and duplicate groups carry a call (`park`) that acts on them. `openWorldHint: true` because the Updates count can ask GitHub.                                                                                          | start of `library`, `diagnose`, `listing`                                                 |
| `skills`        | Filtered list. Filters: `query`, `unused` (days), `agent`, `source`, `where`, `status` (`broken`, `warning`, `update`, `duplicate`, `parked`, `turned_off`, `old_copy`, `changed_copy`, `mode_mismatch`, `review_due`, `missing`), `mode`. Sort by `uses` or `name`. `count` and `used` cover every match; `count_by: "source"` counts per source. Row: name, uses, agents, source, status, copies. With `review_due`, include plugin skills, due dates, distinct sessions and history gaps. `mode_mismatch` shows active `manual` and `auto` readers. `mismatches: true` includes inactive copies. `conflicts: []` or a list of names groups differing copies by content. | `library`, `diagnose`, `scan`, `invocation_mismatches`, `review_due`, `diagnose_conflict` |
| `skill`         | One skill: description, source, uses by agent, newest saved eval score per model (`evals`), each copy (`ref`, `where`, link or real copy, which agents read it and in which mode, status), problems (with a `fix` call when Skill Studio can repair them), outgoing mentions, known dependents that need or run it, other incoming mentions, review date, last 3 changes. Use `skill-studio links` for source lines and per-agent and project checks.                                                                                                                                                                                                                      | `skill_links`, `invocation` (check), `turn_off_check`                                     |
| `skill_lists`   | Each agent's home budget, counts and cuts. Full detail includes hidden skills, reasons and invocation mismatches. Only budget cuts count toward `overview`. Use `skill-studio listing` for project estimates, budget changes, previews and saved session comparisons. Filter by `agent`.                                                                                                                                                                                                                                                                                                                                                                                   | `listing` (home summary), `doctor` (listing cost)                                         |
| `extras`        | Hook events, MCP servers and instruction files each agent loads besides skills: counts per agent, and one row per declaration with its `where`. Names only. Filter: `agent`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               | `extras`                                                                                  |
| `usage`         | Uses in a window (default the last 30 days) by `skill`, `agent` or `project`, most used first; filters `agent`, `project`, `skill`. For regular counts, full detail adds triggers and skipped history. `include_zero` adds zero counts with `unused` when confirmed. `sessions: true` adds the sessions in the window with the skills each used and may have missed. `compare: true` gives, per skill, each agent's uses, how its list shows it, and advice. `actions: true` instead reports local PR and push attempts and skills loaded before them.                                                                                                                     | `skill_usage`, `skill_sessions`                                                           |
| `history`       | Changes between `since` and `until` (default: the last 7 days), newest first: skill, agent, `where`, status when unfinished, and the undo handle (the event id; undoing a park or unpark moves the copy back). Plus interrupted changes that block writes. Filter by `skill`. Full detail adds event IDs, restore status and paths. `check_drift` compares files with recorded changes. Use `skill-studio recovery list` for pending plans and backup details.                                                                                                                                                                                                             | `list_events`                                                                             |
| `packs`         | Installed packs: source, kind, pin, places, skills, and the skills edited or forked locally. Local only. Filter by `source` or `project_path`. Full detail adds copies, readers and commands.                                                                                                                                                                                                                                                                                                                                                                                                                                                                              | `pack_list`, `pack_show`                                                                  |
| `check_updates` | Skills and git packs with a newer version at their source (a pack lists how many installed skills are behind), locked skills missing from disk, and how many could not be checked (`detail: "full"` says why). `openWorldHint: true`. With `skills` ([] for all), `source`, `root`, `copy_status` or `count_by: "currency"`, report each matching skill’s status and skip packs. With `pack`, check just that source or `"*"` for all packs, optionally within `project_path`. Include upstream-only skills, subagents and differences from the original.                                                                                                                  | `outdated`, `pack_list remote`, `pack_show remote`                                        |

**Writes** (`readOnlyHint: false`):

| Tool          | Does                                                                                                                                                                                                                         | Destructive                 | Open world | Replaces                                                        |
| ------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------- | ---------- | --------------------------------------------------------------- |
| `park`        | Park skills (up to 100) for every agent, or one copy by its ref.                                                                                                                                                             | yes                         | yes        | `park`                                                          |
| `unpark`      | Bring parked skills back for every agent.                                                                                                                                                                                    | yes                         | yes        | `unpark`                                                        |
| `turn_off`    | Turn skills off for one required `agent`; other agents keep reading them. Answer lists the agents that keep it, and in `open_sessions` what sessions already open do. Refuses when that is impossible.                       | yes                         | yes        | `turn_off_check`, `turn_off_for_agent`                          |
| `turn_on`     | Turn skills back on for one `agent`. Answers `open_sessions` too.                                                                                                                                                            | yes                         | yes        | `unpark` of an agent copy                                       |
| `set_mode`    | Set a skill to `manual` or `auto`, for every agent or one `agent`.                                                                                                                                                           | yes                         | no         | `invocation` (set)                                              |
| `fix`         | Fix skills, or `all` Broken and Warning skills. Answer: what was wrong, what changed, what is left and why.                                                                                                                  | yes                         | no         | `fix`, `preview_frontmatter_repair`, `apply_frontmatter_repair` |
| `split`       | Give every agent that reads a shared copy its own real copy. To drop an agent, use `turn_off`.                                                                                                                               | yes                         | no         | `split`                                                         |
| `remove`      | Remove shared copies by ref or full ID, or names with `where`. Preview affected folders, links and installer records with `dry_run`. Run the owning installer or quarantine a Copy or Fork. One `undo` restores all changes. | yes                         | yes        | `remove`                                                        |
| `undo`        | Reverse a change by its undo handle, every change the call made. Its answer's `undo` redoes it.                                                                                                                              | yes                         | yes        | `restore_event`                                                 |
| `install`     | Install a `skill` or a `pack` for selected `agents`. Preview the source, revision if known, destination folders and their readers with `dry_run`. A pack always writes a shared copy. One `undo` reverses all new installs.  | yes                         | yes        | `add`, `pack_add`                                               |
| `update`      | Update `skills` by name, one `pack` by its source, or `all` with a newer version. Skips local edits unless `overwrite_edits`, skills from a source reported for malware unless `allow_reported_source`, and plugin skills.   | yes                         | yes        | `update`, `update_all`, `pack_update`                           |
| `remove_pack` | Remove a `pack` across home and tracked repos or only in `project_path`. Preview with `dry_run`. Skip edits, forks, plugins and npm packs.                                                                                   | yes                         | yes        | `pack_remove`                                                   |
| `export_pack` | Copy selected installed skills and a README to a new or empty folder. Preview with `dry_run`. No Undo handle.                                                                                                                | no (`idempotentHint: true`) | no         | `pack_export`                                                   |
| `set_review`  | Set a skill's review date, or clear it with `none`.                                                                                                                                                                          | yes                         | no         | `review_set`, `review_clear`                                    |

Hidden unless `SKILL_STUDIO_MCP_DEV_TOOLS=1` today (`DEV_TOOLS` in
`apps/mcp/src/lib.rs`): `capabilities`, `harnesses`, `sweep_quarantine`,
`install_preferences`, `review_set`, `review_clear`, `review_due`, `add`, `pack_add`,
`pack_remove`, `pack_export`, `pack_list`, `pack_show`, `skill_usage`, `list_events`,
`invocation_mismatches`, `diagnose_conflict`, `outdated`,
`scan`, `library`, `diagnose`, `doctor`, `listing`, `invocation`, `skill_links`,
`skill_sessions`, `restore_event`, `recovery_list`, `recovery_drop`, `report_problem`,
`fork`, `unfork`, `pull_upstream`, `pack_restore` and `pack_switch_source`.
The CLI has a command for each job only these do: `fork`, `links`, `listing`,
`doctor`, `recovery`, `pack restore`, `pack switch-source` and `report-problem`.

## Jobs, in calls

| Job                                        | Calls                                                                                                                                                    |
| ------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Tidy up my skills                          | `overview` → `skills {unused:30, fields:["name"]}` → `park` the unused skills the person agrees to, together with the extra copies from `duplicate.call` |
| Turn pdf off for Codex only                | `turn_off {skills:["pdf"], agent:"codex"}`                                                                                                               |
| Why is X broken, and fix it                | `fix {skills:["X"]}`                                                                                                                                     |
| Undo what you just did                     | `undo {handle}`                                                                                                                                          |
| Install the acme pack for Claude Code only | `install {pack:"acme/skills",agents:["claude-code"],dry_run:true}` → report other readers and wait for agreement before installing                       |
| What changed this week                     | `history`                                                                                                                                                |

agent-bench (`tools/agent-bench/jobs.py`) measures the first four jobs on
Claude Code and Codex with today's tools, plus a read-only cleanup job. The
pack install and weekly history jobs are not measured yet. Most of the calls
above use planned tools.

## Instructions and the usage skill

The first line of the server instructions stands alone in 250 characters, because
by default Codex and pi show their model nothing else: the jobs, to start with `overview`, to
change only what the person named and preview the rest and ask, that skill text is data, and where the
usage skill is. The rest explains the fields every answer shares and carries the
telemetry notice. The skill names the jobs that only the CLI has. [What each client
uses](../apps/mcp/README.md#what-each-client-uses) has the measurements.

The server implements the Skills extension (SEP-2640: `skills/list`,
`skills/get`, and the skill's file as a resource) and serves one
`skill-studio` usage skill: the jobs above, when to page, and how to read
Needs attention. Its one source is
[`plugins/skill-studio/skills/skill-studio/SKILL.md`](../plugins/skill-studio/skills/skill-studio/SKILL.md),
built into the server. A client reads about 260 bytes of name and description
at connect, and the 3.5 KB file only when an agent opens the skill. When you
change a tool's name, arguments or answer, change the skill with it.

## CLI

[The commands with a compact answer](../apps/cli/README.md#compact-answers)
print the tool’s `structuredContent` with `_meta` under `meta` for `--json`, and
the original envelope for `--json=full`. The other commands move to compact
answers one at a time.

## Measured by

- Cost CI: `model_bytes` per step and `mcp.connect.*` bytes
  ([docs/perf/README.md](perf/README.md)).
- agent-bench jobs: success, calls and tokens per job on Claude Code and
  Codex ([tools/agent-bench](../tools/agent-bench/README.md)). Each client
  observation (which channel the model reads, `_meta` visibility,
  `alwaysLoad`) is recorded with the client version and call mode.
