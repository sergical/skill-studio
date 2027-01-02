# skill-studio-mcp

The local MCP server uses stdio. Each call builds a fresh core runtime and
resolves its scope again. The server keeps no conversation state. Reads that
count uses save the parsed session history to `cli-skill-uses.json`, so the
next call, in this server or another, parses only what changed. The server
also keeps the facts of each skill folder in memory for its read tools, so a
later read opens only the skill folders that changed. Writes and dry runs do
not use those facts: they read the folders from disk.

## Tools

The [MCP contract snapshot](../../.gate/snapshots/mcp.snap) lists the 23 tools
published by default and their input schemas:

```text
check_updates  export_pack  extras  fix  history  install
overview  packs  park  remove  remove_pack  set_mode
set_review  skill  skill_lists  skills  split  turn_off
turn_on  undo  unpark  update  usage
```

Call `skills` with `{"conflicts":[]}` to compare all copies or
`{"conflicts":["design","review"]}` to check only those skill names.
Each skill with differing copies gets one row. Compare folders in `paths`
with different `version` numbers within that skill. Matching numbers mean
the contents are identical. `count` counts affected skills and `pairs` counts
differing pairs, both before paging. For per-skill totals, request
`fields: ["name","pairs"]`. Use `page.next` for more skills and
`page.also[].next` for more paths in a large row. A partial scan can miss
differences even if it returns zero pairs.

Use `skills` with `status: "mode_mismatch"` to see which active readers load
each skill automatically (`auto`) and which require a request (`manual`).
For all configured copies, including parked and disabled ones, use
`{"mismatches":true}` on its own. It returns `name`, `manual` and `auto`
in name order without reading sessions. The same agent can appear on both
sides if two copies differ. Add `"count_by":"manual"` or `"count_by":"auto"`
for per-agent totals in `page.counts` and `"limit":0` to leave out rows.

Run `skill-studio report-problem` with a failed call’s correlation ID to save its
diagnostic details locally. Compact reads such as `skill` include the ID in `error.correlation_id`
and in the MCP response metadata. The report contains the ID, binary
version, and any supplied operation and error code.

`send_feedback` sends a written report to the Skill Studio maintainers. It is
published only while telemetry is on, because the report goes to Sentry. It
holds the task, kind, impact, description and optional tool name that the
agent writes; the privacy page lists what is scrubbed.

The server also serves a usage skill, `skill-studio`, over the MCP
[Skills extension](https://modelcontextprotocol.io/extensions/skills/overview):
the main jobs step by step, and how to read an answer. A client that does not
support the extension can read the same file as the resource
`skill://skill-studio/SKILL.md`. [What each client uses](#what-each-client-uses)
says who sees it.

Set `SKILL_STUDIO_MCP_DEV_TOOLS=1` to also publish `capabilities`,
`harnesses`, `sweep_quarantine`, `install_preferences` and the older
`review_set`, `review_clear`, `review_due`, `add`, `pack_add`, `pack_remove`, `pack_export`,
`pack_list`, `pack_show`, `skill_usage`, `list_events`, `invocation_mismatches`,
`diagnose_conflict`, `outdated`,
`scan`, `library`, `diagnose`, `doctor`, `listing`, `invocation`, `skill_links`,
`skill_sessions`, `restore_event`, `recovery_list`, `recovery_drop`, `report_problem`,
`fork`, `unfork`, `pull_upstream`, `pack_restore` and `pack_switch_source` tools.
Without the switch, use the CLI for the jobs only those do: `fork`, `links`,
`listing`, `doctor`, `recovery`, `pack restore`, `pack switch-source` and
`report-problem`.
See the [tool naming rules](../../docs/spec-core-primitives.md#82-mcp-tools)
and the [flow map](../../docs/flows.md) for CLI equivalents. The server
returns a result envelope in `structuredContent`. It sets `isError`
when the envelope has `status: "error"`.

### What each client uses

The server offers four things: 23 tools (24 with `send_feedback`), the server
instructions, the usage skill and its file as a resource. It has no prompts.
Measured on 2027-01-01 by running each client against this server and a fake
local model that recorded every request:

| Client              | Tools in the first request                                       | Instructions                                                                                  | Usage skill                                       |
| ------------------- | ---------------------------------------------------------------- | --------------------------------------------------------------------------------------------- | ------------------------------------------------- |
| Claude Code 2.1.358 | `overview` in full, the other names; `ToolSearch` loads the rest | all                                                                                           | only in the sessions listed below                 |
| Codex 0.180.0       | no tool names; the model finds them from its `exec` script       | the first line, at most 250 characters                                                        | never listed; readable as a resource              |
| OpenCode 2.7.0      | no tool names; the model calls `search` in its `execute` script  | all                                                                                           | listed from the second model request on, in `run` |
| pi 1.12.0           | no tool names; the model calls `api` in its `codemode` script    | the first line, at most 250 characters, once the server is connected; all when the model asks | never listed; readable as a resource              |

A Codex model that has no `exec` script gets all tools with their input schemas
in the first request (about 33 KB).

According to its docs, Claude Code asks for the skill only in an interactive
session with a direct connection to Anthropic. The run above used `claude -p`,
and it did not ask. `claude -p`, the Agent SDK, GitHub Actions and a custom
`ANTHROPIC_BASE_URL` do not get it, and with a Team or Enterprise login it is
off by default until 2027-01-21. See
[where MCP skills are supported](https://code.claude.com/docs/en/mcp#where-mcp-skills-are-supported).

The first line of the instructions therefore stands alone: the jobs, where to
start, the two safety rules and the skill's resource address, which is how a
model in Codex, pi or `claude -p` learns of the skill.

Not measured: Cursor (its command line needs a login), Grok Build, VS Code and
Claude Desktop.

### What the model gets back

The text block carries the same JSON, as the MCP spec recommends for
clients that read only `content`. Each client gives its model a different
part of the result. Claude Code 2.1.358, Codex 0.180.0, OpenCode 2.7.0 and pi 1.12.0
were measured on 2027-01-01 as above. A version in brackets is from 2026-11-16,
with a probe server whose two copies held different words. The Codex 0.172 row is from its source
(`codex-rs/protocol/src/models.rs`, `as_function_call_output_payload`) and the
Gemini CLI row from its source (`packages/core/src/tools/mcp-tool.ts`).

| Client                               | Success: the model sees                                                         | Error: the model sees                                  |
| ------------------------------------ | ------------------------------------------------------------------------------- | ------------------------------------------------------ |
| Claude Code 2.1.358                  | one copy (2.1.326: `structured_content`)                                        | one copy, marked as an error (2.1.326: the text block) |
| Codex 0.180.0, code mode (JS `exec`) | what the script prints; the script gets both channels                           | the same; the script does not throw                    |
| Codex 0.172, direct tool call        | `structured_content` only                                                       | not measured                                           |
| OpenCode 2.7.0                       | what the script returns; the script gets one copy (2.3.0: `structured_content`) | the script throws, with the JSON as text               |
| pi 1.12.0                            | what the script returns; the script gets both channels                          | the same; the script does not throw                    |
| Gemini CLI (main)                    | text block only                                                                 | the whole result                                       |

An answer with `detail: "full"` can be 32 KB, so both copies are about 68 KB.
When a Codex or pi script prints that whole result, the client cuts its middle
out. `structuredContent` alone fits, and so does a default answer (4 KB).

In code mode, Codex calls tools from a JavaScript `exec` script. The script
gets the whole result, and when it prints the result, the model reads both
copies. A direct call gives the model `structured_content` only. So Codex and
pi in code mode, like ChatGPT Apps, can read each answer twice, and Gemini CLI loses
the data if the text block does not hold the JSON. Keep both copies. To make
an agent read less, make the envelope smaller; do not shorten the text block
or branch on the client name. The Cost check measures both: `model_bytes`
(`structured_content` only) and `answer_bytes` (the whole response), see
[docs/perf/README.md](../../docs/perf/README.md#cleanup-flows).

The server gives write calls, `list_events`, `outdated` and the schema 2
`skill`, `history` and `check_updates` reads access to SQLite history; reads
open it without creating any file. Core operations use the same lease rules as
the CLI and desktop app. A write that cannot acquire its lease in time returns
`scope_busy`. A schema 2 read waits the same 2 s, then reads anyway and answers
`partial: true` with a note that a change was running.

A tool that gets an argument it does not take runs nothing and answers
`invalid_request` with the arguments it takes. A missing argument or one of
the wrong type is named the same way.

## Schema 2 reads

`overview`, `skills`, `skill`, `skill_lists`, `extras`, `usage`, `history`,
`packs` and `check_updates` answer in schema 2, the lean answer the
[agent surface spec](../../docs/spec-agent-surface.md) describes. The other
tools keep the schema 1 envelope until later slices replace them.

- `overview` (loaded up front through `_meta["anthropic/alwaysLoad"]`):
  counts over 30 days, Broken, Warnings and Updates, and up to 10
  candidates per job (broken, unused, duplicate) with uses, `where` and
  dependents. The jobs share the answer, so a long one does not hide the
  others. `unused` lists only the skills its `park` call names: those with a
  single eligible target, complete scan, link and usage evidence, and no
  strong dependents or Git changes to consider. `unused.blocked` counts the
  others by reason, and a skill counts once per reason. A row shows 3 of its
  `where`, `copies` and `dependents`, and `left_out` counts the rest;
  `detail: "full"` or `skill` shows them all. Duplicate rows identify
  extra copies visible to the same agent; those with `blockers` come last.
  `unused.call` and `duplicate.call` carry `dry_run: true`: the agent shows the result and repeats the
  call without it once the person agrees.
  `duplicate.call` parks the listed extra copies by ref, and every agent keeps
  the skill through another copy. It leaves out copies in a Git repo, copies
  with their own edits (`content_differs`), a copy that is the only one some
  agent reads (`only_copy_for_an_agent`), and copies of a skill that another
  skill needs, because it can read them by path (`has_dependents`).
  Broken rows identify the problem for inspection with `skill`. Updates counts
  each skill once if any installed copy is behind its source, even if Home
  cannot update it (`openWorldHint: true`; needs `gh`). Excludes plugins. It
  uses answers from the last 6 hours, from the check the desktop app saves and
  from the server's own, `mcp-update-check.json` beside it, and asks GitHub
  about the other copies. `updates_from` says how old the oldest answer is.
- `skills`: filters `query`, `unused` (days), `agent`, `source`, `where`,
  `status`, `mode`, sorted by `uses` or `name`, paged with `limit` and `cursor`.
  `count` and `used` cover every match, so `{"where":"global","limit":0}`
  counts the shared folder without listing it. Add `"count_by":"source"` for
  the number of skills from each source in `page.counts`. With `status`
  `old_copy`, `changed_copy` or `duplicate`, a row's `where` names only the
  old, changed or extra copies.
  For the old `review_due` report, pass
  `{"status":"review_due","sort":"name","fields":["name","review_date","sessions"]}`.
  This includes parked and plugin-only skills with a saved date before today
  in UTC. `sessions` counts distinct sessions across agents in the last 30 days
  or the shorter `unused` window. An `agent` filter narrows `uses` to that agent
  and keeps the session total across agents. If history was skipped, check
  `partial` and page through `observations` for the paths and reasons.
- `skill` looks up a skill by name or a copy's `ref`. Across all copies,
  `dependents` names the skills known to need or run it. `mentioned_by` now
  holds only other mentions and index entries. Read both for all known
  incoming links, even when only the installation record remains. `mentions`
  lists outgoing links. Follow each list's pages and check `partial` and
  `notes` for gaps.
  Before removing, parking or turning off a copy, run `skill-studio links` to see
  the source lines and which agents can follow each link in each project.
  An empty list of known dependents alone cannot establish that a copy
  is safe to remove.
  `evals` gives the newest saved score per model, with and without the skill
  (0 to 1). `same_text: false` means SKILL.md changed after the comparison.
  Scores come from the CLI: see
  [saving a comparison](../cli/README.md#save-the-scores-of-a-comparison).
- `skill_lists` summarizes each agent's home budget and names the skills
  it shortens, lists by name only or leaves out. With `detail: "full"`,
  `listed_as: "hidden"` and `hidden_reason` explain exclusions such as
  manual-only skills. `left_out` means the budget ran out. Only budget cuts
  count in `overview`. Full detail includes the folder `path` for repeated
  names. An `invocation_mismatch` flag means Codex can choose a skill
  that Claude Code keeps manual-only.
  Run `skill-studio listing` for project scope, budget predictions, settings, exact
  description previews or a comparison with a saved Claude Code or Codex session.
- `extras`: hook events, MCP server names and instruction files per agent
  and place. Names only, never config values or file contents.
- `usage` counts uses by `skill`, `agent` or `project` in the last 30 days
  or a shorter window. For the old `skill_usage` report, pass `detail: "full"`.
  Use `agent` for `harness` and `limit` for the most used skills first.
  For ordinary counts, full detail lists skipped files or roots in
  `observations` and nonzero `triggers` on skill rows. Add `include_zero: true` to see
  skills with zero uses. Only `unused: true` confirms non-use.
  `last_used` looks back 30 days even for shorter windows. Pass `sessions: true` to
  include recent sessions. Use `compare: true` for advice based on how
  each agent uses and lists each skill.
  To see which skills loaded before pull requests and pushes, call
  `usage({"actions":true,"days":7})`. This reads up to 100 local sessions
  each for Claude Code and Codex, from files modified in the last 30 days.
  `sessions_read` shows coverage. Only confirmed actions count toward
  `confirmed_by_skill` for PRs and `pushes.confirmed_by_skill` for pushes.
  The window uses the time of each call. Earlier skill loads still count.
  `window.undated` counts excluded attempts. Omit `days` to include every
  attempt in those files. You can filter by an in-scope `project`.
  Page `attempts` with `page.next` and the two skill maps with `page.also`.
  See [local evidence and limits](../cli/README.md#local-pull-requests-and-pushes).
- `history`: changes between `since` and `until` (default 7 days), newest
  first, with undo handles and interrupted changes. `page.next` is the last
  change shown; the next page holds the older ones, so a new change never
  stales the cursor. Pass `{"since":"1970-01-01","detail":"full"}` for all
  dates, event IDs, restore status, project paths and backup directories.
  Add `check_drift: true` to see whether the files still match each change
  (`clean`, `drifted` or `unchecked`). Give the `undo` handle to `undo`. For
  pending recovery plans, affected files and saved copies, run
  `skill-studio recovery list`.
- `packs` reads local files only. Pass `{"source":"owner/repo","detail":"full"}`
  for the readers and path of each copy and any available commands. For
  dotagents, share the source, pin and skill names. A wildcard source on the
  receiving machine can overwrite a handwritten skill, so there is no install
  command. A name in `missing` has a lock entry without a folder in at least
  one place.
- `check_updates` lists skill and pack updates. GitHub skills need `gh` and
  packs need `git`. Pass `{"skills":["design","review"]}` to check just those
  skill names, or `{"skills":[]}` for every name. Each row gives the status
  in `currency`. For a large list use `{"skills":[],"detail":"full"}` to
  fit more rows per call. Each page checks the sources again. Full detail
  adds `installed`, `latest` and any lookup error in `why`.
  A `source`, `root` or `copy_status` filter also checks only skills.
  Use `{"count_by":"currency","limit":0}` for totals in `page.counts`.
  Check packs separately from skill filters.
  Pass `{"pack":"owner/repo","detail":"full"}` to check
  only that pack, including new upstream skills, separate subagents, each
  copy's update status and any differences from the original after a move.
  Use `{"pack":"*"}` for all packs. Both local and remote pack reads accept
  `project_path` to limit results to one project. When a pack is too large
  for one answer, `page.also` gives each unfinished list its own `next`.
  Pass that cursor with the same filters and detail to continue the list.

Each answer is `structuredContent` with `untrusted` first (only the paths
that hold a value in this answer), then the result's fields; `page` only
when a list was cut or grouped. `partial` marks incomplete reads, and `notes` explain missing or shortened content. An error is `{"error": {"code", "message",
"fix"}}` with `isError: true`, where `fix` is a call that would work. The
text block is the same compact JSON. `_meta` holds `skill-studio/schema`
(2), `skill-studio/correlation_id` and `skill-studio/scope` (id, kind and
home, never the project list). Answers stay under 4 KB of compact JSON;
`detail: "full"` allows 32 KB and adds every field. A copy's `ref` is the
first 8 hex characters of the SHA-256 of its full id; `where` reads
`global`, `global/codex`, `project:app` or `project:app/codex`. Each of the
tools has a `title`, `readOnlyHint: true`, `openWorldHint: false` (true for
`overview` and `check_updates`) and an `outputSchema`.

## Schema 2 writes

`export_pack` replaces `pack_export` with the same inputs. Preview with
`{"dir":"/tmp/team-pack","skills":["demo"],"source":"team/pack","dry_run":true}`.
It takes live copies from home or the given `project_path`. Check the
`changed` rows for the source folders and `files` for paths relative to
`dir`. Omit `dry_run` to write the pack to a new or empty folder. With
`source`, the result includes the README's `install_command` for use after
publishing. Use `detail: "full"` for the command and file list on either call.
`changed_total` and `files_total` count all skills and files even when the
lists are cut. Export never publishes or changes the originals. It has no
history event or Undo handle. Check for later edits before removing the
exported files.

`park`, `unpark`, `turn_off`, `turn_on`, `set_mode`, `fix`, `split`,
`install`, `update`, `set_review`, `remove`, `remove_pack` and `undo` answer in schema 2 too.
Except for `install`, `remove_pack` and `undo`, they take up to 100 names,
copy refs or full IDs in `skills` (`update` takes names only).

- `remove` takes names in `skills`, or refs or full IDs of copies
  from `skill`, also of a skill you wrote or copied in by hand. For a name with several copies, include the exact `where`
  from `skill`, as in
  `{"skills":["demo"],"where":"global","dry_run":true}`. Preview first to
  see any extra agent folders, links and installer records affected. Omit
  `dry_run` to apply. The call checks each selection first, then tries each
  installer group. It reports the first failure in `failed` and later ones
  in `warnings`. Pass the returned `undo` to `undo` as `handle` to restore all
  changes, including partial removals. This replaces `deployment_id`.
  It refuses a copy that `split` made from a skills.sh skill: use `park`
  with its ref.
- `remove_pack` takes the source from `packs` in `pack` (formerly
  `pack_remove` with `source`). By default it covers home and every tracked
  repo. Pass `project_path` to limit it to one repo and repeat that path
  for Undo and Redo. Preview with `{"pack":"owner/repo","dry_run":true}`.
  Check the affected folders, links and installer records in `files`.
  The `skipped` groups tell you which skills stay and why, including
  local edits, forks, plugins and npm packages. Pass the returned `undo`
  as the `handle` of `undo`, including on partial failure. For more than
  100 eligible copies, narrow the scope or use `remove` with selected refs.
- `turn_off {skills, agent}` stops one agent loading each skill and keeps
  it for the others. For a global skill, the agent gets a line in its own
  settings (`to` is `off/<agent>`). The Grok Build app has no such setting:
  where it still loads the skill, `warnings` says so; a skill that only the
  app loads is refused; and a skill that is only in Grok Build's own folder
  is parked. The `changed` row names the agents that keep it in `kept_by`.
- To change a skill in just one repo, pass the repo's absolute folder as
  `project_path` to `turn_off` or `turn_on`. For a skill that the agent reads
  only in that repo, this is the same as its copy ref from `skill`. For a
  global skill, only the repo setting changes, and the agent must be
  `claude-code` or `opencode`. If the agent reads both a global copy and one in
  that repo, use the copy ref.
- For a skill in a repo, both directions leave the files in place and use a
  repo setting or a Codex path rule. The tool stops before writing if Git
  tracks the setting or the check fails. Ask the person before repeating with
  `confirm_shared: true`. An agent without a repo switch gets a refusal.
- `turn_on {skills, agent}` takes the line out again, or unparks the copies a `turn_off` (or a park
  from that agent's folder) put away. It refuses when another agent that
  reads that folder would start loading the skill too, and suggests `unpark`.
- Both, and an `undo` of them, answer `open_sessions`: what the agent's sessions that are already open
  do. `{"state": "updated"}` uses the change from the next message,
  `{"state": "terminal_updated"}` does so in Codex's terminal app, while Codex
  in other apps needs a restart,
  `{"state": "command", "command": "/reload"}` once the person types that, and
  `{"state": "restart"}` after the agent restarts.
- `set_mode {skills, mode, agent?}` sets `manual` (the user calls the
  skill) or `auto` (the model may also load it) on every copy, or only on
  the copies `agent` loads. An exact skill
  name wins over a ref. A skill with more than one copy that the call could
  change is refused with a `fix` that reads `skill`, so the agent can pass
  one copy's `ref`.
- `fix {skills}` or `fix {all: true}` repairs each skill's SKILL.md
  header on every copy, or every Broken and Warning skill (up to 100).
  Each `changed` row names the copy and what was `fixed`; `left` rows name
  what it could not fix and why. It replaced `preview_frontmatter_repair`
  and `apply_frontmatter_repair`.
- `split {skills}` gives every agent that reads a skill's shared folder its
  own copy, so no agent loses it; `warnings` says how updates reach the
  copies. To stop one agent loading it, use `turn_off`.
- `install` takes one `skill` and its `source` (default method `skills_sh`),
  or a `pack` source with optional `skills` and `ref_pin`. A pack installs
  up to 100 missing skills. It always writes a shared copy, even if you
  choose only Claude Code. Preview first, for example
  `{"pack":"owner/repo","agents":["claude-code"],"dry_run":true}`.
  Check the other readers before proceeding. The preview still lists
  installable skills when another skill fails. For a larger pack, pass
  up to 100 names from `changed` as `skills`, install that batch and
  preview again for the next names. Pass the returned `undo`
  handle to reverse the whole install, including a partial success.
  To migrate from `pack_add`, rename `source` to `pack`. For either old
  tool use `agents` for `harnesses` and omit `project_path` for home.
  For `add` in a project, use `project_path` in place of `scope.project`.
  For a single skill, `method: "copy"` takes inline `files` and supports
  `destination: "per_harness"`. A new dotagents source requires the
  person's confirmation before setting `trust_confirmed`.
- `update {skills}`, `update {pack}` or `update {all: true}` updates skills to
  their source's latest with the tool that installed them, up to 100 at once.
  `up_to_date` counts the skills with nothing newer, and `skipped` groups the
  ones it left alone by reason. It skips skills with local edits unless
  `overwrite_edits` is true. It leaves a skill from a source on the list of
  sources reported for malware as it is unless `allow_reported_source` is
  true: named in `skills` or `pack`, the call answers `reported_source`; with
  `all`, the skill is in `skipped`. `openWorldHint: true`: it asks the sources
  and runs `npx`.
- `set_review {skills, date}` sets a review date (`YYYY-MM-DD`) or clears
  it with `"none"`. To migrate from `review_set` or `review_clear`, pass the
  skill name in an array, as in `{"skills":["demo"],"date":"none"}`.

The answer lists `changed` rows (`skill`, `from` and `to` as `where`
values, such as `global` to `parked`), `unchanged` rows with a `why`
(`already parked`), and, when a batch stopped, the `failed` item and the
items `not_tried`. `undo` is one handle for every change the call made.
`undo {handle}` reverses them newest first and answers `undid` rows and
its own `undo` handle, which redoes them. When a change used `project_path`,
pass it again on undo and redo so the server can reach the repo even outside
the home folder. Without a `handle`, `undo` takes back all that the last
command on this computer changed. It also takes a `history`
handle, such as one for a review date change. A call that changed nothing
and failed answers as an error. These tools are destructive; `park`,
`unpark`, `turn_off`, `turn_on` and `undo` are open-world: they ask git
whether it tracks a folder, and run dotagents for the skills it manages.
`remove` and `remove_pack` also run the tool that installed the skill.

These writes, `undo` included, take `dry_run: true`. For `update`, that asks
the sources and answers which skills would change, without `files`, because
only the installing tool knows them. For `install`, the preview names the
source, revision if known, destination folders and their readers. Listing
a whole pack fetches its Git revision. A named subset needs no source
lookup. The installer runs only on the real call. Other calls run as usual
against a view of the disk that keeps its changes in memory, and answers what
it would answer with `dry_run: true`, no `undo`, and `files`: each path it
would add, remove, move or change, as `{change, path, to?}` with the home
written `~`. It leaves out `open_sessions`: Codex says whether its open
sessions took a change only once the change is made. Nothing on disk changes and no history row is written. A park
shows the move and any dotagents configuration edits. Running the real
command can also refresh the external tool's own caches. External commands
whose writes cannot be previewed return `unsupported`. A new event id in a
path shows as `<new id>`, and
`files_total` counts the paths when `files` was cut. Another tool given
`dry_run: true`, such as the developer tool `restore_event`, refuses the call and runs nothing.
The real call acts on the disk as it finds it, so a change made after the
dry run can change what it does.

## Bounded answers

A read tool may return a `page` with an opaque `next_cursor`. Copy the
cursor exactly and call the same tool with the same scope and filters.
The cursor continues its own list; the other lists return only totals.
`limit` is a maximum: an answer at 32 KB has fewer rows and a cursor. If the cursor is invalid or that
list has changed, the tool returns `invalid_request` and asks you to start
again without a cursor.

When one row alone exceeds the 32 KB answer budget, the answer holds that row
and pages each of its lists that does not fit in `page.also`: a pack's skills at
`/packs/0/skills`, a listing's at `/listings/0/entries`, a session's at
`/sessions/0/entries`. Pass the nested cursor to the same tool to continue
that list. On continuation, `page` describes the nested list. Any outer cursor
continues the outer list independently. A text too long for such an answer is
cut, and its note names the field to ask for. As the only one of `fields`,
that text pages the same way, for example at `/listings/0/base_prompt_skills`:
`total` and `returned` count its characters, and the parts in order are the
whole text. A text further inside a row, such as one skill's description in a
listing, gives a longer part and says how long the whole is.

32 KB is about 8,000 tokens. The limit is there so no agent shortens an answer
again: Codex drops the middle of a tool answer over 10,000 tokens, and Claude
Code moves one over 50,000 characters to a file. `skill_sessions` pages each agent's recorded descriptions at
`/agents/<n>/captured_descriptions`; a `description_index` counts from the
start of that whole list.

## Progress

A call whose `_meta.progressToken` is set receives at least one
`notifications/progress` message (one at the start, one at completion) over
the call's `peer`. A call with no progress token receives none. The core
does not currently emit granular per-op progress; this is start/done
bracketing around the call, not a step counter.

## Environment variables

A macOS client opened from the Dock can start the server without the variables
your shell exports. With the default home and no `XDG_DATA_HOME`, the first tool
call asks your login shell for [folder settings](../../docs/agent-skill-conventions.md#agent-home-overrides).
The server starts it once in your home directory and keeps the answer until
restart. Connecting and listing tools skip this step. To skip it for tool calls
too, set `XDG_DATA_HOME` in the client. An empty value selects the default.

| Variable                     | Effect                                                                                                                                                                                                                                     |
| ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `SKILL_STUDIO_FIXTURE`       | Read-only fixture. Looks for existing leases under `<dir>/.skill-studio/leases`. Takes precedence over `SKILL_STUDIO_HOME`.                                                                                                                |
| `SKILL_STUDIO_HOME`          | Alternate live home. History and leases are under `<dir>/.skill-studio/`.                                                                                                                                                                  |
| `SKILL_STUDIO_PROJECT`       | Explicit project directories. Use the platform path-list separator (`:` on Unix, `;` on Windows).                                                                                                                                          |
| `XDG_DATA_HOME`              | With the default home, a nonempty value puts history and leases under `$XDG_DATA_HOME/skill-studio`. Otherwise the root is `~/.local/share/skill-studio`.                                                                                  |
| `SKILL_STUDIO_MCP_DEV_TOOLS` | Set to `1` to include the developer tools in `tools/list`.                                                                                                                                                                                 |
| `SKILL_STUDIO_AUTO_UPDATE`   | Set to `0` to stop the server from downloading [its own copy of the skills CLI](../../docs/capabilities.md#the-skills-cli-without-npx) from npm.                                                                                           |
| `SKILL_STUDIO_TELEMETRY`     | Set to `0` or `false` to turn telemetry off. Other values leave the saved setting in effect. With no saved choice, crash reports and anonymized traces are on. Anonymous usage counts start after the app or the CLI has shown its notice. |
| `DO_NOT_TRACK`               | Set to `1` to turn telemetry off.                                                                                                                                                                                                          |
| `CI`                         | When set, including to an empty value or `false`, telemetry stays off.                                                                                                                                                                     |

## Example client configuration

Users run the published server through the CLI package:
`npx -y skill-studio@latest mcp` (see `packages/npm/skill-studio/README.md` for
each agent's setup). For a local build, point the client at the binary:

```json
{
  "mcpServers": {
    "skill-studio": {
      "command": "/path/to/checkout/target/debug/skill-studio",
      "args": ["mcp"],
      "env": {
        "SKILL_STUDIO_HOME": "/Users/you"
      }
    }
  }
}
```

Use `SKILL_STUDIO_FIXTURE` to test against a fixture tree. The server
refuses write calls in this scope with `invalid_scope`.

## Testing

The [stdio integration suite](tests/mcp_server.rs) starts the real server.
It checks that the server stays out of the real data folder and of another
home's history, that a fixture refuses writes, that read-only tools change
nothing, that third-party text is labelled as untrusted, that feedback is
refused after an opt-out, that every write tool publishes an undo, and that
the schema 2 write tools change the files they name and undo them.

## Read examples

The read-only `extras` tool takes `{}` (or an `agent`) and uses the server's
existing home and project scope. It lists the same declarations as
`skill-studio extras --json` in schema 2: counts per agent, then one row per
hook event (with its handler count), MCP server name or instruction file, with
its `where`; `detail: "full"` adds each file. It returns no config values or
instruction contents.

The read-only developer tool `listing` returns, for each agent and scope, the state of
each skill in the model's skill list: `described`, `truncated`,
`name_and_path` (all that Codex 0.176 and later shows of any skill by default), `name_only`,
`omitted` or `hidden`. Optional `claude_budget_fraction`,
`claude_context_window_tokens` and `codex_max_context_tokens` predict another
budget. `claude_transcript` compares with one Claude Code session and
`codex_transcript` with one Codex rollout. Codex rows add `thresholds` (tier,
full and names-only costs, the distance to the next tier, the cap) and
`invocation_mismatch` on skills Claude Code keeps manual-only that Codex
lists. It writes no agent settings.

The read-only developer tool `skill_sessions` reads each agent's newest sessions (100 by
default, `sessions` up to 500) and returns three lists: `skills`, one row per
agent and skill with counts of sessions that listed it `described`,
`truncated`, `name_and_path` or `name_only`, used it, or possibly missed it, plus `flags` and
the reason it is not described now; `sessions`, each session's listing totals,
uses and possible misses; and `agents`, what each agent records. Flagged skills
come first, so the first page holds the findings. Possible misses are a guess.
