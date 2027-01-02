# Agent skill conventions

Reference for how each first-class agent discovers, invokes, and controls skills,
and what the agentskills.io spec requires. Verified against the linked docs on
2026-08-22. Re-verify a row before relying on it if the agent shipped a major
release since then.

## Before you say how an agent behaves

Run it. Skill Studio depends on what each agent really does, so test every
supported agent and every way Skill Studio changes a skill, not one of them.
List that grid first, then fill it. Use each agent's real terminal app in a
throwaway home, change the skills with Skill Studio's own CLI, and use a
stand-in model that logs its prompts. When a cell cannot run, say what blocks it.

## Grok Build

Grok Build is one agent: one name, one ID (`grok-build`), one count of uses. It
runs as an app and as the `grok` command in a terminal, and Skill Studio reads
what either reads:

- **Skills folders.** `~/.grok/skills`, `~/.cursor/skills`, `~/.agents/skills`,
  `~/.claude/skills` and `~/.codex/skills`, and the same folders in a project.
  Only the app reads the Codex ones. New copies go in `.grok/skills`.
- **Settings files.** `~/.grok/config.toml`, which turns a skill off in the
  terminal. The app has no setting for that.
- **MCP servers.** `~/.cursor/mcp.json`, which both read, and
  `~/.grok/config.toml`, which the terminal reads.

Where the app still loads a skill that the terminal does not, the answer says so
(`SkillException::app` in `dto.rs`); Skill Studio never calls that skill off. It
takes the app as present when `~/.cursor/argv.json` or `~/.cursor/cli-config.json`
exists.

`--agent cursor` and a saved `cursor` mean `grok-build` (`AgentId::current`).
`cursor` is also the key of the `.cursor/skills` folder in parked paths and copy
IDs.

Vendor docs: [settings](https://docs.grok.com/build/settings/reference),
[skills](https://docs.grok.com/build/agents-window/skills),
[what the app reads](https://docs.grok.com/build/agents-window/customize-cursor),
[MCP servers](https://docs.grok.com/build/features/mcp-servers).

## Adding a harness

Register the harness in [the Rust catalog](../crates/skill-studio-core/src/harness/registration.rs).
Give it its native skill folders, detection adapter, discovery facts and supported operations.
An install policy opts the harness into per-harness writes. A format-specific reader belongs
with the other readers. Run `pnpm --filter skill-studio run types:generate` to update the
desktop catalog. The generated picker lists require no startup IPC.

For listing views, `HarnessListing.evidence` identifies a discovery result or a rendered
preview. A saved listing has its own session and per-entry observations. Show the budget
control only when the report supplies the setting. The catalog's `verifiedVisibility`
describes a specific vendor revision and cites its sources. It is reference material
for that revision. Use the actual report to describe what Skill Studio saw.

## agentskills.io SKILL.md spec

Source: https://agentskills.io/specification

| Field           | Required | Constraint                                                                                             |
| --------------- | -------- | ------------------------------------------------------------------------------------------------------ |
| `name`          | yes      | 1–64 chars; `a-z`, `0-9`, `-` only; no leading/trailing/consecutive hyphens; equals the directory name |
| `description`   | yes      | 1–1024 chars; what the skill does and when to use it                                                   |
| `license`       | no       | License name or a bundled license file reference                                                       |
| `compatibility` | no       | 1–500 chars; environment requirements                                                                  |
| `metadata`      | no       | Arbitrary string-keyed map                                                                             |
| `allowed-tools` | no       | Space-separated pre-approved tools (experimental)                                                      |

Directory layout: `SKILL.md` (required), optional `scripts/`, `references/`, `assets/`.
The spec has **no** invocation-control fields; those are agent extensions (below).
Reference validator: `skills-ref validate ./my-skill`.

Skill Studio enforces these rules in `crates/skill-studio-core/src/frontmatter.rs`
(`validate_skill`) and reports failures as `spec_violations`.

## What agents do with a spec violation

Measured 2026-10-01: Claude Code 2.1.287, Codex 0.159.2, OpenCode 1.18.30, pi 0.99.1.
Grok Build: the app was blocked at login, the `grok` command was not installed.

| Violation                          | Claude Code             | Codex                 | OpenCode              | pi                    |
| ---------------------------------- | ----------------------- | --------------------- | --------------------- | --------------------- |
| No description                     | Loads (first body line) | Skips, warns          | Skips silently        | Skips, warns          |
| No name                            | Uses folder name        | Uses folder name      | Skips silently        | Uses folder name      |
| Bad YAML                           | Repairs and loads       | Repairs and loads     | Repairs and loads     | Skips, warns          |
| Name differs from folder           | Uses folder name        | Uses frontmatter name | Uses frontmatter name | Uses frontmatter name |
| Bad name format                    | Loads                   | Loads                 | Loads                 | Loads, warns          |
| Description over 1024 characters   | Loads                   | Loads                 | Loads                 | Loads, warns          |
| Compatibility over 500, 500+ lines | Loads                   | Loads                 | Loads                 | Loads                 |

`specViolationSeverity` in `packages/lib/src/skill-health.ts` encodes this (error, warning, note).
Re-check it when an agent changes.

## Invocation control and per-agent off settings

Clients use the skill description to decide when to load a skill. The table lists
their invocation controls. Skill Studio implements a subset of these controls.
[Skill uses](#skill-uses) covers recorded invocations. [Listing evidence](research/harness-listing-evidence.md)
covers discovery, prompt rendering and session records by client version.

| Agent       | Explicit invocation | Restrict model auto-invoke                                                                                       | Agent setting that hides a skill (Skill Studio reads it)                              |
| ----------- | ------------------- | ---------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| Claude Code | `/name [args]`      | frontmatter `disable-model-invocation: true` (user only); `user-invocable: false` (model only)                   | `~/.claude/settings.json` → `skillOverrides: {"<name>": "off"}`                       |
| Codex       | `$name`, `/skills`  | sidecar `agents/openai.yaml` → `policy.allow_implicit_invocation: false`                                         | `~/.codex/config.toml` → `[[skills.config]]` with `name` or `path`, `enabled = false` |
| OpenCode    | `/name`             | `disable-model-invocation: true`; `metadata["opencode/autoinvoke"]` overrides it (boolean or number 1/0, v2.2.6) | `permission.skill` in `opencode.json`: `"name": "deny"` (wildcards allowed)           |
| pi          | `/skill:name`       | frontmatter `disable-model-invocation: true`                                                                     | `~/.pi/agent/settings.json` → `skills: ["!<name>"]`                                   |
| Grok Build  | `/name`             | frontmatter `disable-model-invocation: true`                                                                     | terminal: `~/.grok/config.toml` → `[skills] disabled = ["<name>"]`; app: none         |

Sources: https://code.claude.com/docs/en/skills · https://developers.openai.com/codex/skills ·
https://opencode.ai/docs/skills/ · https://opencode.ai/v2/docs/skills/ · https://pi.dev/docs/latest/skills ·
https://docs.grok.com/build/agents-window/skills · https://docs.x.ai/build/features/skills-plugins-marketplaces

Frontmatter-based controls (`disable-model-invocation`, `user-invocable`) edit the
Universal SKILL.md, so they apply to every agent that reads that folder or a symlink
to it. Config-based controls for Codex and OpenCode apply to one harness.

`skill-studio invocation [skill]` checks both skill-owned controls and reports
manual, auto, or unsupported for each harness and copy. `--manual` or `--auto`
writes the controls to all editable copies of the named skill. OpenCode v2.2.6
uses `metadata["opencode/autoinvoke"]` when set, otherwise it uses
`disable-model-invocation`, otherwise model invocation is allowed. Manual mode
sets the frontmatter flag and changes an existing auto-invoke override to false.
Grok Build follows the same flag. Measured with `grok` 2.0.31: an open session
drops the skill from the model's list, and `/name` still runs it. An agent without
a known control reports unsupported. The setter does not change harness config
files.

An update by skills.sh or dotagents replaces these files, so Skill Studio writes the
setting back into the new ones, inside the update's own event
([code](../crates/skill-studio-core/src/invocation_setting.rs)). It does so only for a
person's choice: a setting that differs from what the source said at the installed
version. A copy that still says what its source said takes the author's new setting.
A copy differs from its source only in the setting when Skill Studio's own edit, run on
the source's files, gives exactly the files that are there. Anything else, also a comment
on the setting's line or a flag changed by hand in one of the two files, is a local edit.
Nothing extra is stored: the old source is recognized by its recorded hash or commit. When
that gives no answer, because the text was edited too, the last setting made in Skill
Studio counts. Split copies are not covered: a changed setting still counts as an edit
there.

### Other Claude Code frontmatter fields

`allowed-tools`, `disallowed-tools`, `context: fork`, `agent`, `background`, `paths`
(globs that gate auto-loading), `model`, `effort`, `argument-hint`, `arguments`,
`hooks`, `shell`, `when_to_use`, `metadata`, `license`, `compatibility`.

## Scope and destination

Choose a scope and a destination separately:

| Choice      | Values                 | Meaning                                                                                                                                   |
| ----------- | ---------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| Scope       | Global, Project        | Global writes below the user's home directory. Project writes below one selected project.                                                 |
| Destination | Universal, Per harness | Universal writes one canonical deployment to `.agents/skills/<name>`. Per harness writes a separate copy to each selected harness folder. |

Global Universal deployments go in `~/.agents/skills`. Project Universal deployments
go in `.agents/skills`. Codex, OpenCode, pi, and Grok Build read these paths
directly. For each selected agent with its own folder (Claude Code, and pi and Grok
Build for native Copy and dotagents installs), a Universal install also writes into
that folder, as skills CLI 1.13.1 does: a per-skill link to the shared copy with Link,
a real folder with Copy. The shared copy in `.agents/skills` is written with Link, or
with Copy when a selected agent reads that folder (`install_targets.rs`). In Copy mode
the agents you pick decide which folders get a copy.

A skills.sh install for Claude Code alone writes only `.claude/skills/<name>` and the
lock row. When that is the skill's only copy in the scope, skills.sh owns it like a
shared copy: Update and Remove run `npx skills update` and `npx skills remove`, and Undo
puts the folder and the row back (`skills_sh_agent_copy` in `ops_update.rs`). Next to a
shared or parked copy, or copies in other agents' folders, the row does not speak for
it. Remove also takes a copy that the Copy method put in one agent's own folder, and
keeps it in the shared folder's quarantine.

A folder that no installer and no record of Skill Studio's names is the user's own: they
wrote it, copied it there or cloned it. Remove takes it from the shared folder and from any
agent's own folder, global or project (`check_removable` in `ops_remove.rs`). It moves the
folder to the quarantine in `~/.agents/skills`, also for a project, so the repository gets no
new files. Undo brings the folder back with its bytes, modes, dates and the links into it.
When git tracks a folder in a project, the skill's page says so before it removes it.

Remove refuses a link that stands alone, a skill in an agent's skills folder that is itself a
link, a plugin's skill, a dotagents wildcard's skill and a parked copy. A parked copy is turned on
first.

Per harness never writes `.agents/skills` and never creates links back to Universal.
Each selected harness gets its own directory copy. Each copy has an independent
lifecycle and can differ from the others. Only the Copy method supports Per harness.
dotagents and skills.sh, including Store installs, support Universal only.

### Parking (disable globally, for every harness)

Parking is Skill Studio's own way to turn a skill off. It moves a real copy (a
rename, not a copy) under the global `~/.agents/skills-parked/`, after removing
every link into it (`park_layout.rs`):

- `universal/<name>` for the global `~/.agents/skills/<name>`;
- `<agent-id>/<name>` for a global agent folder, such as `~/.codex/skills/<name>`;
- `projects/<project-key>/<universal|agent-id>/<name>` for a project copy.
  `projects/<project-key>/.origin` holds the project path.

The park is a `park` row in the event journal, with the links it removed. Unpark
moves the copy back and recreates those links. The old flat
`skills-parked/<name>` layout (global Universal only) is still scanned and
unparked. A dotagents skill is parked through `dotagents remove` (see
[who writes a tool's files](#who-writes-a-tools-files)).

An install or update can bring a live copy back while the parked one exists.
The skill page shows both, and the parked row offers **Keep live** (delete the
parked copy) or **Keep parked** (delete the live copy). Keep parked is off when
an installer owns the live copy; remove it with `npx skills remove` or
`dotagents remove` first.

### Agent settings that hide a skill

Every agent has a setting that hides a skill; the Grok Build app does not read it. "Turn off for
<agent>" writes it (`ops_agent_switch`), and the same switch takes it out. No file
moves. The scan reads the same settings, also entries written by hand, and the
skill page shows "Hidden by <agent> setting" (`harness_switch`):

| Agent                 | File                                                                | Entry for a global skill                                 | Name the agent matches                                   |
| --------------------- | ------------------------------------------------------------------- | -------------------------------------------------------- | -------------------------------------------------------- |
| Claude Code           | `~/.claude/settings.json`                                           | `"skillOverrides": {"x": "off"}`                         | folder                                                   |
| Codex                 | `~/.codex/config.toml`                                              | `[[skills.config]]` with `name = "x"`, `enabled = false` | header, or the folder without one                        |
| OpenCode              | `~/.config/opencode/opencode.json`                                  | `"permission": {"skill": {"x": "deny"}}`, globs too      | folder                                                   |
| pi                    | `$PI_CODING_AGENT_DIR/settings.json` or `~/.pi/agent/settings.json` | `"skills": ["!x"]`, globs too                            | folder (measured with pi 1.12.0)                         |
| Grok Build (terminal) | `$GROK_HOME/config.toml` or `~/.grok/config.toml`                   | `[skills]` with `disabled = ["x"]`                       | header in lower case with dashes; the folder without one |

- **One name.** Skill Studio writes only the name from the last column, one for
  each global copy, so a skill whose header says another skill's folder name
  does not take that skill along (`SkillCopy::names_for`). When Codex or Grok
  Build knows two skills by one name, it refuses and names both.
- **Several copies in Grok Build.** Of the copies with one header name, only the
  first that it reads goes by it; each other goes by its folder name
  (measured with `grok` 1.0.122). Those copies get both entries.
- **A project's own settings.** Three agents also read a settings file in the
  project, for that project alone. Skill Studio follows the agent’s read order
  (`harness_switch::AGENT_SETTINGS_FILES`):

  | Agent             | Files in the project, each overrules the ones before it                                                | What they decide there                     |
  | ----------------- | ------------------------------------------------------------------------------------------------------ | ------------------------------------------ |
  | Claude Code       | `.claude/settings.json`, `.claude/settings.local.json`, then the main checkout's `settings.local.json` | global and project copies, off or on again |
  | OpenCode          | `opencode.json`, `opencode.jsonc`, then `.opencode/`; see below                                        | global and project copies, off or on again |
  | pi                | `.pi/settings.json`                                                                                    | the project's own copies only              |
  | Codex, Grok Build | none: `.codex/config.toml` and `.grok/config.toml` in a project say nothing about skills, also trusted | nothing                                    |

  The project's file wins over the user's in both directions, so a skill the
  user turned off can be on in one project. In pi each list is about the copies
  beside it: the user's about the global ones, the project's about its own.
  A turn-off of a global copy names each project that has its own copy, which
  it does not turn off.
  In pi's patterns `*` stays in one folder and `**/` can be none (`minimatch`;
  Skill Studio uses `glob`, without `{a,b}`).
  Measured with Claude Code 2.1.358, OpenCode 2.6.7, pi 1.12.0, Codex 0.180.0
  and `grok` 1.0.122 in throwaway homes.

- **Claude Code's local file.** In a folder below the top of a git repository,
  and in a git worktree, Claude Code also reads `.claude/settings.local.json`
  at the top of the main checkout, and that one wins. It does not read
  `settings.json` there, the local file at the top of the worktree from a folder
  below it, or the one in the home folder.
- **Where it shows.** The scan names such a file on the project's own copy, and
  a turn-off, a turn-on and undo name each project where they do not hold. A
  folder where an agent reads such a setting counts as a project also without a
  skills folder, and also when the file is in a folder above it or in the main
  checkout (`harness_switch::files_read` is the one list of those files). So
  does any setting about one of OpenCode's agents, even a color: it can turn on
  again an agent that the user's file disables. A model at the top level does
  not count.
  For a global copy, `exceptions` of the skill in the scan names each project
  where an agent has it otherwise than everywhere else, and the file. Each of
  OpenCode's agents is compared with what it has itself everywhere, by itself
  (`opencode_config::BUILT_IN`) or because a file takes it out or brings it
  back. A place where a file that cannot be read counts is only named as not
  known, unless it is the user's own, which a project overrules. pi has none: a
  project's list there is about the project's own copies
  (`AgentSettings::differences`).
- **A settings file that cannot be read** makes the scan partial, and the scan
  names it. So does the answer to a change for that agent. Every agent reads
  past a byte-order mark, and so does Skill Studio.
- **Beside these.** A manual-only `SKILL.md` stays manual whatever Claude Code's
  `skillOverrides` say. Grok Build's `[skills] ignore = ["<path>"]` in
  the user's file hides every copy at or under a path, and counts as off too.
- **OpenCode's files in order.** OpenCode puts the rules of all its files one
  after another, and the last that matches a skill decides. For a session in one
  folder, `harness_switch` reads the same files:
  1. `opencode.json` and `opencode.jsonc` in the user's config folder.
  2. The same two in each folder from `/` down to that folder. The top of the
     git repository does not stop it, so a repository's file counts in every
     folder below, and `~/opencode.json` in every project under the home. One
     that links to a file under 1 is skipped; a link to any other file counts. For a
     project opened through a link, OpenCode goes up from the real folder, not
     from the link.
  3. `.opencode/opencode.json` and `.jsonc`, in the same folders. An `.opencode`
     that links to the config folder is skipped: it was read under 1.

  In one file `tools` comes first, then `permission`, then the newer
  `permissions` list, wherever they stand. So one format can undo the other, and
  `"permission": "allow"` turns every skill on again.

- **OpenCode's own agents.** A rule for one of OpenCode's agents (`build`,
  `plan`, `general`, `explore` or one of the user's) beats every rule for all of
  them, whichever file it is in. It stands under `agent.<name>` or `mode.<name>`
  (with `permission` and `tools`), under `agents.<name>` (with `permissions`),
  or in the header of a Markdown file in `agent/`, `agents/`, `mode/` or
  `modes/` of the config folder or an `.opencode` folder; links to folders
  count too. In one file `mode`
  replaces `agent`, and `agents` replaces both. `explore` has a skill only when
  a rule allows it, or after one file disables it and a later one enables it
  again: then it has every skill (measured with 2.6.7). A copy counts as off only when none of these agents loads
  it. Measured with OpenCode 2.6.7 in throwaway homes.
- **Where a change does not hold.** A turn-off, a turn-on and their undo name
  each project, and each of OpenCode's agents, that the settings give the
  opposite, with the file that decides (`AgentSettings::exceptions`). A file in
  the home, such as `~/.opencode/opencode.json`, does not count for a project
  outside it, so it is named too. A change is refused only when it would hold
  nowhere, and the message names each file and agent to edit. They say
  what the settings do after the change, not what the change meant to do.
- **Global settings.** A name also hides a project's skill of the same name
  in Claude Code, Codex, OpenCode and Grok Build. pi's own file leaves
  project copies alone.
- **Global skill in one project.** In Locations, choose a project under
  Global. The CLI takes `--project-path` on `turn-off` and `turn-on` and MCP
  takes `project_path`. The setting applies to a name in that repo, so this
  works for Claude Code and OpenCode. If the agent has a copy in the repo,
  use its switch instead. The same Git warning applies in both cases.
- **Project copies.** Codex can hide one copy by its canonical SKILL.md path
  (`path = "…/SKILL.md"`), so one project's copy has its own switch. Earlier
  versions wrote such rows for global copies too; they still count as off, and
  turning the skill on removes them. Claude Code uses the personal override
  `.claude/settings.local.json`. OpenCode uses `opencode.json` and pi uses
  `.pi/settings.json`. If Git tracks the setting or the check fails, the skill
  page warns before either change, the CLI requires `--confirm` and MCP
  requires `confirm_shared: true`.
  Agents without a repo switch leave the skill in place and explain why.
- **Plugin skills.** Only Codex can hide one skill of a plugin, as
  `name = "plugin:skill"` (`plugin:` plus the header name, or the folder
  without one). Measured with Codex 0.180.0: a `path` row works too, but it
  names a version folder of the plugin cache and stops working when the plugin
  updates; a plain `name = "skill"` hides the user's own skill and not the
  plugin's. The name leaves out the marketplace, so two plugins with the same
  name share the row. Claude Code ignores `skillOverrides` for plugin skills:
  `claude plugin disable <plugin>@<marketplace>` turns off the whole plugin,
  and open sessions then need `/reload-plugins`. Skill Studio refuses with that
  command.
- **Grok Build.** With the app present, a turn-off of a shared skill writes the
  setting, and the answer says: "Off in the terminal. The Grok Build app has no
  setting for this and still loads <skill>." A skill whose only global copy is in
  Grok Build's own folder is parked, which turns it off in both. A skill that is
  only in Codex's folder shows "Grok Build loads <skill> in the app only." A
  turn-off of it writes nothing and says that the app has no setting for it: a
  line in the terminal's settings would change nothing.

Skill Studio does not write a file that chezmoi renders whole, a link or a
read-only file: it names the line to add. It never writes `opencode.jsonc`; when
rules there, or in other files read later, would still win everywhere, it names
those files and changes nothing. A chezmoi `modify_` script keeps the agent's edits, so its file is written. History
records the entries a change took out and put in, and the file. Agents and
people write these files too, so Undo puts back only what is still as the switch
left it:

1. The file did not change: it gets its old bytes back.
2. The list the entry is in did not change: the list gets back what it held, in
   the old order, and the rest of the file stays. What stands around the list,
   such as `permission` in OpenCode, is never put back: when it can no longer
   hold a list, nothing changes and the error says what to put back by hand.
3. The list changed too: only the switch's own entry goes back. When that entry
   changed as well, or the skill would not be as before, nothing changes and the
   error says what to put back by hand.

The old bytes can hold secrets, so they stay in the journal's own folder,
readable by the user only. Backups expire; without one, Undo starts at step 3.

A skill a setting hides stays hidden after unpark. Older builds also wrote these
files and, for Claude Code, removed the per-skill link. Scans still report those
leftovers (`disabled_by`), and the journal still loads their events.
Sources: [pi's settings](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/settings.md) ·
[xAI's skill configuration](https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-pager/docs/user-guide/08-skills.md)

### When an open session uses a change

What a session that is already open does after a skill changes. Turning a skill
off or on for one agent, and parking or unparking a copy from one agent's own
folder, answers with this in `open_sessions`, and so does Undo of these; the facts live
beside the other agent facts (`open_sessions` in `harness.rs`).

| Agent       | After the agent's own setting changed       | After a skill folder was moved or added                                                  |
| ----------- | ------------------------------------------- | ---------------------------------------------------------------------------------------- |
| Claude Code | uses it from the next message               | uses it from the next message                                                            |
| Codex       | terminal: next message; other apps: restart | uses it from the next message                                                            |
| OpenCode    | uses it from the next message               | uses it from the next message                                                            |
| pi          | the person types `/reload`                  | the person types `/reload`                                                               |
| Grok Build  | terminal: restart it; `grok -c` resumes     | terminal: uses it from the next message; app: not measured, so Skill Studio says restart |

Measured 2026-12-28 in each agent's terminal app, with one session kept open:
Claude Code 2.1.358, Codex 0.180.0, OpenCode 2.6.7, pi 1.12.0, `grok`
2.0.31. Codex takes up to 11 seconds to see a moved folder. In every agent, a
session that already used a skill can keep following what it read.

Codex reads `config.toml` again only when asked. Its terminal sessions share
one background server, on a Unix socket at
`<codex home>/app-server-control/app-server-control.sock`. After it saves a
switch, Skill Studio sends that server `config/batchWrite` with no edits and
`reloadUserConfig`, waits at most 2 seconds, and adds nothing to a
conversation. It never starts the server. Codex in another app, such as T3
Code, runs on a server of its own that Skill Studio cannot reach, so the answer
is `terminal_updated`: terminal sessions use the change, and Codex in other apps
needs a restart. When there is no shared server, or it does not accept, the
answer is `restart`.

## Discovery paths

| Agent       | Project                               | Global                                                         | Notes                                                                                                                                                                                                                                                      |
| ----------- | ------------------------------------- | -------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code | `.claude/skills/`                     | `$CLAUDE_CONFIG_DIR/skills/` or `~/.claude/skills/`            | also plugin cache `~/.claude/plugins/cache`. Claude Code also reads nested `.claude/skills/` in subdirs; Skill Studio does not scan them yet                                                                                                               |
| Codex       | `.codex/skills/`                      | `~/.codex/skills/`                                             | also plugin cache `~/.codex/plugins/cache`                                                                                                                                                                                                                 |
| OpenCode    | `.opencode/skills/` (legacy `skill/`) | `~/.config/opencode/skills/` (legacy `skill/`)                 | also reads the .agents and .claude skill dirs; walks up to the git worktree root                                                                                                                                                                           |
| pi          | `.pi/skills/`                         | `$PI_CODING_AGENT_DIR/skills/` or `~/.pi/agent/skills/`        | pi also reads root `.md` files with valid frontmatter; Skill Studio scans only `<name>/SKILL.md` folders                                                                                                                                                   |
| Grok Build  | `.grok/skills/`, `.cursor/skills/`    | `$GROK_HOME/skills/` or `~/.grok/skills/`; `~/.cursor/skills/` | also reads .agents, .claude and (app only) .codex skill dirs; project .grok/skills walks up to the repo root; plugins in ~/.cursor/plugins/{cache,local} and ~/.grok/plugins (marketplaces in ~/.grok/config.toml [[marketplace.sources]]) are not scanned |
| Universal   | `.agents/skills/`                     | `~/.agents/skills/`                                            | Canonical deployment. Codex, OpenCode, pi and Grok Build read it directly. Claude Code needs a symlink.                                                                                                                                                    |
| parked      | n/a (global only)                     | `~/.agents/skills-parked/`                                     | Skill Studio's own root for parked skills, global and project - see "Parking" above; excluded from coverage                                                                                                                                                |

The terminal stops reading `.claude` or `.cursor` skills when its
`~/.grok/config.toml` has `skills = false` under `[compat.claude]` or `[compat.cursor]`
(both measured with `grok` 1.0.122). Skill Studio does not read that switch and
shows them as read.

Plugin caches also hold the harness's bookkeeping, which is never a plugin.
Claude Code writes `<plugin>/<version>/.in_use/<pid>` each time one of its
processes starts or stops, and clones a marketplace into `temp_git_<ms>_<id>`
before it moves a plugin into place. Codex writes
`.codex-remote-plugin-install.json` through a `.tmp*` file. The plugin walk
skips dot-named entries (except the `.claude-plugin`, `.codex-plugin` and
`.cursor-plugin` manifest folders) and `temp_git_*`, and the desktop watcher
does not rescan when they change (`harness::is_plugin_cache_bookkeeping`).

## Local data sources Skill Studio reads

| Purpose                              | Location                                                                                           | Shape                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| ------------------------------------ | -------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Installed-skill lock                 | `~/.agents/.skill-lock.json`, or `$XDG_STATE_HOME/skills/` ([overrides](#agent-home-overrides))    | `{version, skills: {name: {source, sourceType, sourceUrl, skillFolderHash, installedAt, updatedAt}}}`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| dotagents declared skills            | `~/.agents/agents.toml`                                                                            | `[[skills]]` rows: `{name, source, path, ref?}` - `ref` absent means unpinned; no `[[skills]]` row for a lock entry means a wildcard (`--all`) install                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| dotagents resolved skills            | `~/.agents/agents.lock`                                                                            | `[skills.<name>]` tables: `{source, resolved_url, resolved_path, resolved_commit}` - the commit actually on disk                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| Fork registry (Skill Studio-owned)   | `~/.agents/skill-studio.json`                                                                      | `{version, write_version, forks: {name: {forked_at, origin_tool, origin_source, repo, path, declared_ref, base_commit}}, copies: {deployment_id: {name, path, scope, destination, project_path?, content_hash, disabled}}, pack_originals: {scope: {skill: [{source, original, linked_at}]}}, projects: {added: [path], excluded: [path]}, discovery: {harness: false}, trusted_dotagents_sources: [source], skills_sh_api_key?, server_url?, preferred_editor?, telemetry_enabled, telemetry_notice_shown?, automatic_app_updates_disabled, harnesses?}` plus the legacy `parked`, `harness_disabled` and `packs` maps that older builds wrote. Park now records in the event journal, not here - a harness id mapped to `false` switches its project history off for discovery in the desktop, CLI, and MCP server; a missing key means on. Trials were removed in #285; a leftover `trials` map from before that round-trips unchanged and is otherwise ignored |
| Skill uses                           | see [Skill uses](#skill-uses)                                                                      | one reader per harness                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| Projects list (Codex)                | `~/.codex/config.toml`                                                                             | `[projects."/abs/path"]` sections                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| Projects list (Claude Code)          | `~/.claude/projects/<encoded-path>/`                                                               | `cwd` field inside the transcripts (dir name encoding is lossy)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| Projects list (pi)                   | `~/.pi/agent/sessions/--<encoded-cwd>--/*.jsonl`                                                   | `cwd` in the first (`"type":"session"`) record (dir name encoding is lossy: `/ \ :` all become `-`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| Projects list (Grok Build, app)      | `<user data dir>/Cursor/User/workspaceStorage/<hash>/workspace.json`                               | `{folder: "file:///abs/path"}`; `workspace` (multi-root) and `vscode-remote://` entries name no local folder. User data dir: `~/Library/Application Support` (macOS), `~/.config` (Linux), `%APPDATA%` (Windows). Not in its docs                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| Projects list (OpenCode)             | `~/.local/share/opencode/opencode.db`, `opencode-<channel>.db`; legacy `storage/project/<id>.json` | `project.worktree` (SQLite, WAL mode) and the legacy `worktree` key. Channels `latest`, `beta` and `prod` use `opencode.db`; any other channel (`next` = v2 beta, `local` = source build) uses `opencode-<channel>.db`. Sessions outside a project have worktree `/`. Open with `mode=ro` only while both `-wal` and `-shm` exist, else `mode=ro&immutable=1`: a plain read-only open creates the missing files. `$XDG_DATA_HOME` and `OPENCODE_DB` move the files; Skill Studio follows both (`opencode_db.rs`)                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| Projects list (Grok Build, terminal) | `~/.grok/sessions/<encoded-cwd>/<session-id>/`                                                     | Folder name is the cwd percent-encoded (only `A-Z a-z 0-9 - _ . ~` kept, so `/` is `%2F`) while that fits in 255 bytes. A longer cwd gets `<slug>-<blake3 hex16>` and a `.cwd` file with the path; a slug never decodes to an absolute path. Source: `encode_cwd_dirname` / `decode_cwd_from_dirname` in xai-org/grok-build `crates/codegen/xai-grok-config/src/paths.rs`. `$GROK_HOME` moves the store; Skill Studio uses the resolved root                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| skills.sh search                     | `https://skills.sh/api/v1/skills/search`                                                           | `{data: [{id, name, installs, source}]}` (`source`, not `topSource`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |

### Worktrees

A git worktree counts as its repository in every list and count of projects
(`project_repo.rs` in the core): uses, sessions, project menus and the folder
list in Settings. Agents leave worktrees behind in the history after they are
removed. Those are placed by where they were: `app/.claude/worktrees/fix`
belongs to `app`, and a folder in `~/.t3/worktrees/app` to the repository of the
worktrees beside it, else to the known repository with that name. A copy of a
skill in a worktree keeps its own folder, and a write goes there. Stop tracking a
repository, and its worktrees are left out too, unless the user added one by hand.

### Skill uses

Skill Studio counts only the last 30 days of history (`HISTORY_DAYS` in
`crates/skill-studio-core/src/skill_uses.rs`, mirrored in
`packages/lib/src/skill-stats.ts`). Claude Code deletes its transcripts after
30 days by default (`cleanupPeriodDays`), so older history is missing for most
people, and agents keep their logs for different times. Every count, last
use, heatmap day and window uses this one horizon. A use older than 30 days
counts nowhere. A resumed session still counts once, at its first load: the
session dedupe runs before the history cut. CLI `usage` and `library` and MCP
`usage` and `library` refuse `days` above 30 and a `since` before the
first day of the history with `invalid_request`. A start at most 5 minutes
before the history start (`HISTORY_START_TOLERANCE` in
`crates/skill-studio-host/src/usage_report.rs`) counts from the history start
instead, and the answer echoes that start: an agent that works out "30 days
ago" passes it seconds or minutes later, when it is already slightly too old.

Each skill use has one of three triggers. The names follow Grok Build's
own telemetry (`SkillTrigger` in xai-org/grok-build
`crates/codegen/xai-grok-telemetry/src/events/skills.rs`):

- **user**: the person typed the skill command (`/name`, `$name`, `/skill:name`).
- **agent**: the model called a skill tool.
- **file read**: the model read a `SKILL.md` with a file or shell tool. Count it
  only when the path is inside a known skill root. The skill list in the
  instructions names every `SKILL.md` path on every turn, so text that only
  mentions a path is not a use.

Checked on 2026-09-16 against harness source, local history, and one live CLI
run per harness. `docs/research/harness-primitives.md` section 7 has the
evidence.

| Harness              | Store and folder                                                                                                                                                                                                                                                                                                        | user                                                                                                                                                                                                                                                 | agent                                                                                                                                                                                                                                                                                                                                                                                                | file read                                                                                                                                                                                                                     |
| -------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code          | `~/.claude/projects/*/*.jsonl` and `~/.claude/projects/*/<session>/subagents/*.jsonl`; `cwd` on each record                                                                                                                                                                                                             | user text `<command-message>X</command-message>` + `<command-name>/X</command-name>`, with no tool call                                                                                                                                              | assistant `tool_use` `{"name":"Skill","input":{"skill":"X","args"?}}`                                                                                                                                                                                                                                                                                                                                | not seen: the model uses `Skill`                                                                                                                                                                                              |
| Codex                | `$CODEX_HOME/{sessions,archived_sessions}/**/*.jsonl` and `*.jsonl.zst` (default `~/.codex`); `session_meta.payload.cwd`. `originator` names the surface (`Codex Desktop`, `codex_exec`, ...)                                                                                                                           | `response_item` user `message` with a content item whose text starts with `<skill>\n<name>X</name>\n<path>P</path>`. `$X` makes it in the CLI, IDE, desktop app, and `codex exec`. Other items quote `<skill>` mid-text; do not count them           | none in use. The source has a `skills` namespace tool (`read`, `list`; openai/codex `codex-rs/ext/skills/src/tools/`) that no local session calls and the docs do not name. Read a `function_call` with `namespace: "skills"`. `package` is either the host provider's `SKILL.md` path or the executor provider's `skill://<root-id>/<path>` URI; the skill name is the folder that holds `SKILL.md` | `custom_tool_call` `exec` with a string or template literal that reads a `SKILL.md` (`cat`), passed to `tools.exec_command` or to a stored shell helper (`await eval(load('s'))(…)`); a path built from `${…}` names no skill |
| OpenCode (v2)        | `~/.local/share/opencode/opencode.db` and `opencode-next.db`, tables `session_message` and (when present) `session_part`. Use `session_v2.directory` or `session.directory`. Count each message ID once across databases.                                                                                               | `type='skill'` row, `data` `{skill, name, text, time.created}`, from the client `session.skill` action (event `session.skill.activated`). `opencode2 run "/X ..."` stores plain user text instead, and the model then calls the tool                 | Assistant tools live in `session_message.data.content[]` or in `session_part.data` joined by `message_id`. For `{type:"tool", name:"skill"}`, read `state.input.id` or `state.input.name`. A change to one part requires reading the other tools in the same message again.                                                                                                                          | `read` tool on a `SKILL.md` via `state.input.path` or `state.input.filePath`.                                                                                                                                                 |
| pi                   | `~/.pi/agent/sessions/**/*.jsonl`; `cwd` in the `session` header                                                                                                                                                                                                                                                        | user text starts with `<skill name="X" location="P">` (`/skill:X`, interactive and `pi -p`). The text stays a literal `/skill:X` when pi did not load the skill, for example project `.agents/skills` in an untrusted folder (`--approve` trusts it) | none: pi has no skill tool                                                                                                                                                                                                                                                                                                                                                                           | `toolCall` `read` of a `SKILL.md` (`bash` `cat` also seen)                                                                                                                                                                    |
| Grok Build, app      | `~/.cursor/projects/<name>/agent-transcripts/<session>/*.jsonl`; `<name>` is the workspace folder's path, without the leading `/` and with every non-letter/digit changed to `-`; `<session>` is the `agent-transcripts/<session>` dir                                                                                  | docs name `/skill-name` (https://docs.grok.com/build/agents-window/skills); not seen in local data                                                                                                                                                   | none: no skill tool in transcripts or in `state.vscdb` tool names                                                                                                                                                                                                                                                                                                                                    | `Read`, `ReadFile`, or `Shell` call on a `SKILL.md`                                                                                                                                                                           |
| Grok Build, terminal | `~/.grok/sessions/<encoded-cwd>/<session-id>/updates.jsonl` plus `summary.json`; a long cwd falls back to a `.cwd` file. A forked session copies its parent's lines with fresh timestamps but keeps `toolCallId`; its `summary.json` gets `forked_at`, so copied lines (`timestamp <= forked_at`) are skipped on replay | ACP `user_message_chunk` whose text starts with `/name` (skip `_meta.hostTurn: true` echoes)                                                                                                                                                         | `tool_call`/`tool_call_update` with `_meta["x.ai/tool"].kind == "skill"`, title `Skill: <name>`                                                                                                                                                                                                                                                                                                      | `tool_call`/`tool_call_update` `read` of a known skill's `SKILL.md` (path from `_meta["x.ai/tool"].input.path`, `locations[0].path`, or `rawInput` with `variant: "ReadFile"`), or an `execute`/shell call that reads one     |

Claude Code adds an `isMeta` user message that starts with
`Base directory for this skill:` after both the typed command and the `Skill`
call. It is part of the same use; do not count it again.

CLI `usage` reports `recent_uses` and MCP `usage` reports `uses` for the requested window. Both report `last_used` across the 30-day history. Outside comparison mode, full MCP detail by skill includes nonzero windowed `triggers`. The `include_zero` option includes skills with zero uses and marks confirmed ones `unused`. These reports count each installed skill once per session, after applying the window; the desktop keeps its separate event and file-read counting rules. Usage rows do not expose a separate session count. The review-date report keeps its standalone distinct `(harness, session identity)` count for the last 30 days. Transcript logs without a native session id use their file path as the identity; sub-agent logs have their own identity. The normalized `use_session` identity is shared with the review-date count. The native `session` remains unchanged for desktop counts. Database records without a session identity do not add a review-date session. Trigger keys are `user`, `agent`, `file_read`, and `unknown`; `unknown` is zero because readers require direct evidence. A mention of a skill is not evidence of use. The table above states which signals each reader accepts. In particular, pi has no agent skill tool, and the Grok Build app supplies only file reads, with file mtime as the use time. The terminal also supplies typed commands and skill calls, with their recorded times.

Codex history includes streaming reads of `.jsonl.zst` files in both `sessions`
and `archived_sessions`. `$CODEX_HOME` moves both the reader and its live watch.
Claude Code also writes a typed command wrapper for built-ins such as
`/context`. A following system record with subtype `local_command` links to
that wrapper by its parent UUID. Skill Studio excludes that command from skill
use counts.

A changed compressed file is decoded again; an unchanged file uses the cache.
Large files resume at a decoded byte offset. The decoder replays the prefix
without buffering it because zstd does not provide a byte seek.
A refresh pauses at a record boundary. A single record may exceed the 16 MiB
file slice within the 128 MiB refresh budget. Records larger than 32 MiB,
invalid UTF-8 and malformed records are reported separately. Older cache
entries with skip warnings are read again once. A skip stops affecting the
report once the whole file predates the selected window.

The usage reader reports missing files, indexing in progress, disabled sources,
skipped records and read failures by agent. An observed use still counts when
another record is missing. A zero can count as unused only when at least one
agent that loads this skill has recorded skill activity and none of its readers
has a known gap. An absent agent with no local history does not veto another
agent's evidence. Unreadable inventory and dependency links still block parking
across the library.

CLI `usage --agent codex --project /absolute/project` and MCP
`usage({"agent":"codex","project":"/absolute/project"})` select exact
recorded values before counting. In the text and `--json=full`, CLI `--project`
can repeat to include several paths. Home shows the agents selected during setup. An unfiltered CLI or MCP
report checks every agent with discovery enabled, including agents added
after setup, because parking affects shared copies. Records with no project path
do not match a project filter. Existing file-read deduplication still applies.

Outside comparison mode, CLI and full MCP `observations` name disabled, unreadable, corrupt or skipped history. Missing
roots mean no history and do not make the report partial. Existing history
that could not be read makes the report partial; CLI exits with status 4.
CLI and MCP read all changed history in one pass without byte deferral.
They read the desktop cache but never write it. Both save what they read to
`cli-skill-uses.json` beside that cache with an atomic rename. They start
from that file, or from the desktop cache when their version cannot read it.

## Update check

The core's `ops::outdated` decides whether an installed skill has an update,
for the CLI, MCP and the desktop alike. Only a verified GitHub source goes to
GitHub for an individual check. A short dotagents source needs its matching
`resolved_url` from `agents.lock`. Another host or an uncertain address gives
an unknown result. Update checks the installer destination before it runs
and checks the staged lock again before publishing. A bare HTTPS skill site
must still match its exact address and uses no Git checkout.

A dotagents skill from GitHub compares the commit
pinned in `agents.lock` with the newest commit `gh api` reports for its path:
on the entry's own branch or tag for a named entry that has one, on the
default branch for a named entry with no `ref` or with the installed commit as
its `ref`, and on the wildcard's `ref` for a skill a `name = "*"` entry
installed. A commit never moves, so an update moves such a pin to the newest
commit instead (`dotagents_ledger::update_moves_pin`, one rule for the app,
the CLI and MCP). `agents.lock` records the repository's
HEAD, so when the two differ Skill Studio asks GitHub whether the pinned commit
already contains the newest one (`compare`, once per pair of commits for all
skills that share it); when it does, the copy is current. A
skills.sh skill compares the lock entry's `skillFolderHash` with the source
repository's tree SHA for that folder, one tree lookup per repository. A fork
compares its recorded base commit with its upstream path. The CLI and MCP
return one row per skill name. The desktop
(`src-tauri/src/skills/skill_update_check.rs`) asks `ops::outdated_by_owner`
for one result per installed copy, on a 6-hour timer plus Home's **Check for
updates**, and saves the results per lifecycle owner at
`<app data dir>/skill-studio/update-check.json` so a snapshot rebuild can read
them without shelling out. Access is read-only through the user's own `gh`
login; the app stores no tokens. "Update" runs the tool that owns the skill
(`npx @sentry/dotagents install` or `npx skills update`). It publishes the selected folders and lock entries after checking for
edits. The writes Skill Studio makes itself are listed in
[who writes a tool's files](#who-writes-a-tools-files).

## Fork / Pull upstream / Un-fork

A dotagents or skills.sh skill's local edits don't survive that CLI's own
lifecycle: dotagents `install` overwrites the folder outright (`sync`
preserves edits, but `install`/re-adding does not), and a folder `sync`
finds with neither a `[[skills]]` row nor a lock table gets silently adopted
as `source = "path:.agents/skills/<name>"` rather than kept as the skill the
user meant to edit. "Fork" in `skill-studio-core::ops_fork` detaches a
skill from its owner. It saves the installed Git tree and the local edits,
removes the skill from its ledger (`npx @sentry/dotagents remove` or
`npx skills remove`), restores the folder if the removal deleted it, and
records a `ForkRecord` in `~/.agents/skill-studio.json` and in the skill's own
folder (see [The note in the skill folder](#the-note-in-the-skill-folder)). For a wildcard row,
dotagents adds the skill to its exclusions. Fork checks the manifest and lock
before it reports success. Un-fork adds a named declaration with the saved
source and pin. Dotagents prepares that declaration in the same temporary
home as [Add](#add-skill). Un-fork publishes only the selected folder and
its records. Undo Fork and Redo take only the generated ownership entries
and restore the selected files from the archive. Later changes to the wildcard's pin affect its other skills.
Activity Undo asks the owner CLI to reinstall the same revision. If the original
branch or tag moved, Undo compares the skill's own Git tree. If that tree changed,
Undo pins the install to the saved commit and reports the pin in Activity and the
CLI/MCP result. An unrelated upstream change keeps the original branch or tag. It then puts
back the local edits. The owner needs access to its source to reinstall.

A dotagents fork keeps the installer declaration in `origin_source` and the
verified Git address in `repo`. An old short name alone cannot establish the
host after detaching. Pull, Un-fork and Undo Fork leave that copy alone.
Undo Un-fork also stops before detaching an installed copy whose host the
saved fork cannot confirm. Changing the default cannot redirect a reinstall.

Undo Pull can still recover the local backup. To recover edits from an older
Un-fork, run `skill-studio events NAME --json=full` in the same scope.
Find the install event by its time and ID. If the backup is still available,
open its `backup_dir` under `scope.history_root`. Copy the edited files to
a separate folder before comparing them with the installed skill.

Pull compares the saved upstream folder, the local copy and the latest version
at the fork's declared Git ref. A ref that is a full commit ID never moves, so a
fork cut from one follows the default branch, and each pull moves the pin that
Un-fork reinstalls at. Files changed on just one side keep those changes.
When both sides change the same text file, Pull merges it line by line. A binary
conflict keeps the local file. A deletion conflicting with an edit keeps the edited
file.

When both sides change the same lines, or the merged `SKILL.md` header does not
parse, Pull changes nothing in the skill folder: agents load that file, and
conflict markers would break it. The merge waits in `forks/<name>/draft/merged`,
with the new upstream in `draft/upstream`. The CLI and MCP return the paths, and
the desktop opens the files in the editor. The next Pull applies the draft once no
marker is left. A draft nobody edited is made again from the latest upstream.

The waiting result carries `how_to_resolve`, so an agent that did not make the
edits can finish the merge. The desktop's Copy prompt names the CLI command that
returns it. Keep mine (`fork pull --keep-mine`, `keep_mine` in MCP)
skips the draft: overlapping lines, and files Pull cannot merge, stay as they are
locally, and every other upstream change is taken. An overlapping block can hold
unedited lines next to the edit, and those stay at their old text too. It refuses when the draft has
edits. The result names the files where the local side won.

The saved upstream folder advances to the pulled commit when the skill folder
changes. Activity Undo restores the local edits and the preceding
upstream folder and commit. An already-current pull writes no event.

Un-fork reinstalls the skill through its original installer at its recorded
source and ref. Activity Undo restores the editable copy, its saved upstream
folder and the fork record. The CLI and MCP return the event ID.

### Following a repo with your own skill

`fork <skill> --from owner/repo/folder` makes a fork of a skill that no
installer manages, for example one kept in dotfiles or a rewrite under another
name. The skill's text stays as it is. The saved base is the upstream text at that
moment, or at the commit after `#`, so Pull brings only what changes upstream
after it. The record has `linked: true`. Un-fork then keeps the text and deletes
the record and the note, because there is no installer to go back to. A
skill that an installer manages forks without `--from` and follows the source it
came from.

### The note in the skill folder

Fork and Pull write `.skill-upstream.json` into the skill folder: the fork record
without this machine's paths and pull time. It travels with the text, for example
through a dotfiles repo, so another machine knows the skill is a fork.

- The note describes the text beside it. The row in `skill-studio.json` describes
  the upstream folder this machine saved. When they name different commits, the
  note is right about the skill, and the next Pull downloads the saved folder again
  at the note's commit. It does the same when the folder is missing.
- A note counts as a fork without a row only when neither dotagents nor skills.sh
  lists the skill. Someone can publish a skill folder that is a fork, note included,
  and the people who install it did not fork it.
- Pull never merges the note, and takes none from upstream.
- No note is written when the source address holds a login, because the folder can
  end up in a public repo. That fork stays on this machine.
- A fork made before this note existed gets one at its next pull that changes it.
- When chezmoi keeps the skill, a pull that changes it also returns
  `dotfiles_steps`: the `chezmoi` commands that bring the update there. Without them
  the next `chezmoi apply` puts the old text back while the fork counts as updated.
  Skill Studio does not run them. It names a templated file to edit by hand, because
  `chezmoi add` would replace the template with its result.

## Lifecycle targets and safety

Each discovered deployment has a stable `deployment_id`, destination, backing
relationship, owner kind, and mutability. A mutating command receives one exact
`deployment_id` or one explicit `owner_id`. If a scope has more than one mutable
owner, the command does not select one by skill name. Before writing, the backend
reloads the snapshot and confirms that the id still matches the path, scope, and
destination.

An owner-wide update or removal affects only deployments with that owner id. Global
and Project ledgers have different owner ids. A Per harness Copy has its own lifecycle
and does not inherit a Universal ledger. Park and unpark move any real folder in the
shared folder or an agent's own folder, global or project, whoever owns it.

Skill Studio can change deployments owned by skills.sh, dotagents, Copy, or a fork.
A wildcard-dotagents deployment can be forked. Manual and in-repo deployments, the
user's own folders, can be parked, removed, edited, repaired and forked, but have no
installer to update them from. Other direct writes to a wildcard-dotagents deployment and
all direct writes to plugin and ambiguous deployments are refused. Lifecycle commands do
not guess an owner. Source reads, update checks, plugin-cache
enumeration, and GitHub fetches do not write to those sources. Managed updates and
removals run the owning CLI; the only direct edits to its files are listed below.

### Who writes a tool's files

Skill Studio runs the owning tool (`npx skills`, `npx @sentry/dotagents`) for
every change that tool has a command for. It starts the skills CLI from
[its own copy of the pinned version](capabilities.md#the-skills-cli-without-npx)
when it has one, with the same arguments as `npx skills`. Where the tool has no command for the
job, Skill Studio edits that tool's file itself, while it holds its own write
lock (`ExclusiveGuard`). These are the only such writes:

| Write                                                                                                 | Files                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | Code                                                                            |
| ----------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| Turn a parked dotagents skill back on (dotagents has no command)                                      | `agents.toml`, `agents.lock`, `.gitignore`                                                                                                                                                                                                                                                                                                                                                                                                                            | `ops_park_dotagents.rs`                                                         |
| Publish or undo a staged dotagents Add or fork reattachment (Add installs unrelated declarations)     | Only the selected folder, its own declaration and lock table, and its project ignore line. Undo removes only the added entries and keeps later edits to other entries.                                                                                                                                                                                                                                                                                                | `ops_install/dotagents.rs`, `dotagents_saved_entries.rs`                        |
| Publish a staged dotagents update (the installer has no guarded, single-skill command)                | Only the selected shared folder, its `agents.lock` section and the `ref` of its own `agents.toml` entry when moving a pin. Unchanged skills keep their lock entries.                                                                                                                                                                                                                                                                                                  | `ops_update/dotagents.rs`, `ops_update/staged.rs`, `dotagents_saved_entries.rs` |
| Publish a staged skills.sh update (the CLI has no guarded publish command)                            | Only the installed folders and the installer’s row in `.skill-lock.json` or `skills-lock.json`, after checking the originals again. The update time reflects publication. Links stay in place.                                                                                                                                                                                                                                                                        | `ops_update/staged.rs`, `lock_file.rs`                                          |
| Set `skillFolderHash` after a skills.sh update                                                        | `.skill-lock.json`                                                                                                                                                                                                                                                                                                                                                                                                                                                    | `lock_file.rs`, `set_skill_folder_hash_with_undo`                               |
| Undo of a dotagents or skills.sh Remove or Update, or of a skills.sh add, and redo of a Remove or add | Remove: the saved entry in `.skill-lock.json` (global) or the project's `skills-lock.json`, or the saved `agents.toml` and `agents.lock` sections, keeping other edits. Update: the saved entry in the same lock file, or only the changed dotagents entries. Older updates keep their whole-file backups. Redo of a skills.sh Remove takes the lock entry out again. Add: the lock entry goes back to what it was before the add, and redo puts the add's entry back | `ops.rs` (`restore_event_body`), `lock_file.rs`, `dotagents_saved_entries.rs`   |
| Undo of a pack restore from an npm dependency, and its redo (`skills remove` leaves the ignore lines) | The skill's row in the project's `skills-lock.json` and its lines in the `# skills:start` block of the project's `.gitignore`. Other lines stay. A `.gitignore` that the restore made goes away again.                                                                                                                                                                                                                                                                | `pack_restore.rs`, `dotagents_saved_entries.rs`                                 |
| Save a skill listing budget (Agents › What it sees)                                                   | Claude Code `settings.json`, Codex `config.toml`                                                                                                                                                                                                                                                                                                                                                                                                                      | `listing_setting_edit.rs`                                                       |
| Turn a skill off or on for one agent                                                                  | Claude Code `settings.json` or project `settings.local.json`, pi `settings.json`, Codex and Grok Build `config.toml`, OpenCode `opencode.json`                                                                                                                                                                                                                                                                                                                        | `ops_agent_switch.rs`                                                           |
| Connect over an existing `skill-studio` MCP entry (`mcp add` drops the user's other settings)         | Only the outdated part of that entry's command line: Claude Code `~/.claude.json`, Codex and Grok Build `config.toml`, OpenCode `opencode.json` or `.jsonc`, Grok Build (`~/.cursor`) and pi `mcp.json`. Without an entry, the agent's own `mcp add` or install link writes it                                                                                                                                                                                        | `mcp_server_entry.rs`                                                           |

Turning a parked dotagents skill back on keeps no backup to restore; its backup is for
recovery by hand. Undo of a dotagents park or turn-on runs the opposite move
(`ops_undo_move`), the same turn-on or park the app runs, never a file restore. The listing budget settings are `skillListingBudgetFraction` and
`skillListingMaxDescChars` for Claude Code and `skills.max_context_tokens` for
Codex. A chezmoi-managed file is not written; the desktop opens its source.
Each new direct write must be added to this table, with its reason in the PR
that adds it.

### Compatibility identifiers

The scanner and existing DTOs can still use the machine value `shared` for the
Universal `.agents/skills` root. Existing fields such as
`claude_reads_shared_folder`, `shared_via_whole_dir_link`, event kinds such as
`explode_shared_dir`, and internal `shared-root` relationship names remain on the
wire for compatibility. UI copy must call this destination Universal. These
compatibility values do not define another destination.

## Add skill

The "Add skill" sheet (`src/components/AddSkill/AddSkillSheet.tsx`, backend
`skills/skill_add.rs`) accepts a free-text source - `owner/repo`,
`owner/repo/<path>`, a `github.com` URL (bare, `/tree/<ref>/<path>`, or
`/blob/<ref>/<path>/SKILL.md`), a `skills.sh/<owner>/<repo>/<skill>` URL,
`git:<url>` or a bare `*.git` URL, or an absolute/`~/` local path - parsed by
`packages/lib/src/skill-source-parse.ts` into a `ParsedSkillSource`. One of three
methods installs it: **dotagents** (`npx -y @sentry/dotagents add`, tracked in
`agents.toml`/`agents.lock`), **skills.sh** (tracked in `.skill-lock.json`;
GitHub sources only), or **Copy** (untracked, with no update ledger).

Use Copy for local folders in the desktop app, CLI and MCP. The isolated
dotagents installer requires a repository.

A named dotagents Add runs in a temporary home or project with the source
and trust settings and only the selected declaration. A normal Add also
runs a full install, so running it in place can change unrelated skills
and replace handwritten folders. Skill Studio checks the destination and
settings again before publishing the requested skill and its entries.

For skills.sh installs and moves, use the underlying repository instead of a
`https://skills.sh/p/<pack>` page. Even with `--rename`, skills 1.13.1 can
follow a pack entry to a different skill name and replace that folder. Skill
Studio refuses those pages before planning a move or starting an install.

dotagents and skills.sh always install one Universal deployment. A skills.sh install
uses its Universal target. It does not use a direct reader such as Codex as a proxy
target. The install can also request a Claude Code link. Copy can install one
Universal deployment or separate Per harness copies. For Per harness, the backend
copies the fetched source into each selected harness path and rejects an empty
selection. Project scope uses the same layout below the selected project.

The sheet's **Paste** tab makes a new skill from pasted text (a whole SKILL.md,
or the instructions plus a name and description). The desktop builds the file,
shows `validate_skill`'s problems before saving, and writes it as a Global
Universal Copy through the same `ops::install`, so it is a Copy Skill Studio
owns. It refuses a folder that already exists.

## Trials (removed)

The 24-hour trial install was removed in #285. There is no time-boxed install
mode anymore. To switch a skill off without deleting it, use park
(`park_skills`/`unpark_skills`, `src-tauri/src/skills/skill_park.rs`) - see
[Flows](flows.md). A `trials` map left over
in `~/.agents/skill-studio.json` from before #285 round-trips unchanged and is
otherwise ignored.

## Navigation

The app shell keeps two different jobs apart: the sidebar (`Sidebar.tsx`) holds
_places_ - Home, Skills (with a Parked row when something is parked), Plugins
(when any plugin skill exists), Packs, Agents and Activity - and the Skills view's
filter bar (`SkillListFilterBar.tsx`) holds _filters_ over that one list:
scope (all/global/project), harness, source, and a
free-text query. There is no separate page per scope, per harness, or per
issue kind; every one of those is a value of `SkillListFilter`
(`packages/lib/src/skill-list-filter.ts`), applied to the same `SkillsView`. Deep
links (Home's "N missing" card, the sidebar's Parked row) work by handing
`ActiveView`'s `{ kind: "skills", filter }` a partial filter, not by routing
to a different view.

Plugin-shipped skills have their own Plugins page (`PluginSkillsView`), which
lists them by plugin. The Skills list holds the skills you manage - see
`ownSkillsView`/`pluginSkillsView` in
`packages/lib/src/skill-plugin-partition.ts`.

Health issues (`collectDashboardIssues`, `packages/lib/src/skill-health.ts`) are
surfaced on Home's "Needs attention" card and reachable from the Skills view
via `filter.issue`. The kinds are: `parked-but-reinstalled`, `duplicate`,
`broken-symlink`, `linked-root`, `spec-violation` (error-severity agentskills.io violations, see
`specViolationSeverity`), `spec-warning`, `lock-only`, `hidden-code` (a script that unpacks
hidden text and runs it as code, see `crates/skill-studio-core/src/hidden_code.rs`), and
`reported-source` (the source in the skill's lock entry is on the list of sources reported for
malware, see `crates/skill-studio-core/src/reported_sources.rs`). Two things that look like
issues deliberately are not: a skill that has never been invoked (noise, not
something worth fixing for every skill) and a skill with an update available
(that's the "Updates" section on Home, a routine action, not a health
problem).

## Model listing budgets

Verified on 2026-11-11 against Claude Code 2.1.319 and Codex CLI
0.167.0, and on 2026-11-19 against Claude Code 2.1.327 and Codex CLI 0.170.0. `skill-studio doctor --json` and the MCP `doctor` tool return
`listing_cost` for each harness and session scope. Project rows include global
skills. Codex counts distinct files, including files with the same skill name.
Claude Code lists each visible name once. Parked, hidden, disabled-plugin, and manual-only skills
do not enter the count. Codex also rejects missing or blank descriptions.
The five largest entries help the owner choose skills to park or make manual-only.

Claude's installed executable at `~/.local/share/claude/versions/2.1.327`
contains its JavaScript (checked on 2026-11-19).
`hVt` computes the character budget as context tokens times characters per
token times `skillListingBudgetFraction`, default 0.01, at least 1.
`SLASH_COMMAND_TOOL_CHAR_BUDGET` replaces it. Only when the fraction is not
set, an account experiment (`tengu_typed_pebble`, cached in `~/.claude.json`
`cachedGrowthBookFeatures`, capped at 100000) can raise it; this path is
inferred from the code, not observed. The context size is the active model's
window (`$h`); characters per token (`Ky`) are 4 for Claude 3.x and the 4.0 to
4.6 models and 3 for newer models. Skill Studio resolves the model from the
`model` setting, else the last session's model, through Claude Code's cache
`~/.claude/cache/model-catalog/*.json`: `provider_alias_targets.<alias>.default`
gives the id, and `runtime.max_input_tokens` the window. A `[1m]` suffix means 1000000. On this machine `opus` is `claude-opus-5-5` with 1000000 tokens, so
0.01 is 30000 characters; a `--debug-file` log of `claude -p` printed
"9000 budget" at 0.003, which matches.

`oVn` builds the listing. An entry is `- name: description`, or `- name`
without one. The description is the frontmatter `description` plus
` - when_to_use` when set, cut to `skillListingMaxDescChars` (default 1536)
with an ellipsis. Width is display width (`Bun.stringWidth`); entries are
joined by newlines. When the full listing fits, every entry keeps its
description. Otherwise bundled skills and `skillOverrides` `name-only`
entries keep their form, every other entry starts as a name, and descriptions
come back in usage-score order while each still fits in what is left (a
greedy pass: a smaller description later in the order can still fit). The
score (`jBr`) is `usageCount × max(0.5^(days since lastUsedAt / 7), 0.1)` from
`skillUsage` in `~/.claude.json`. The sort is stable, so equal scores keep
listing order: user and plugin skill folders, bundled skills, then built-in
commands and synced plugins. `skillOverrides` `off` and `user-invocable-only`
remove an entry. Plugin skills are listed as `plugin:name`, and only for user
installs or installs for the session's project (`plugins/installed_plugins.json`).
The listing keeps one entry per name.

Claude Code records each session's listing in its transcript
(`~/.claude/projects/<path with non-alphanumerics as ->/<session>.jsonl`) as an
`attachment` of type `skill_listing` with `isInitial`, `names` and `content`.
Skill Studio reads the newest 20 transcripts for the scope: the newest gives
the observed state and the listing order, and all of them size the entries
Skill Studio does not scan (bundled skills, built-in commands, synced plugins).
An entry never seen with a description stays a name; one seen both ways
competes for the budget. The settings loader is the same as before: `yt`
merges user `~/.claude/settings.json`, project `.claude/settings.json`, and
project `.claude/settings.local.json`; managed settings and session flags can
also apply. The skill directory loader removes duplicate real file paths.
Disabled plugins do not supply skills. When an estimate uses a saved listing
from a known project to account for bundled entries, it scans that project's
skills as well. Entries supplied by the project stay in the project count.
For an unconfigured project, the global estimate includes synced names and
entries also observed in a home session. It reports how many other recorded
names it could not assign to a scope.

Codex's installed package identifies version 0.167.0. Its binary contains
`SkillsConfig.max_context_tokens`, `SkillMetadataBudget`, and the bounded-list
warnings from `ext/skills/src/render.rs`. The matching
[tagged renderer source](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/ext/skills/src/render.rs)
sets the budget to 2% of the supplied context window. Without one, it uses 8000
characters. An explicit `skills.max_context_tokens` overrides this and is capped
at 10000 tokens. The renderer caps descriptions at 1024 characters. It counts
names, descriptions, locators, line syntax, and any root-alias overhead. It uses
UTF-8 bytes divided by four for token estimates. When the full list does not fit, it gives
each description one more character per pass, in list order, while the line
still fits (so all descriptions shrink about evenly from the end); if even
names and locators do not fit, it keeps names in list order while they fit
and omits the rest. The core-compatible order is repository skills, then
user skills, by name, then path. Codex 0.170.0 `render.rs` is unchanged. The
context window is the model's `context_window` (else `max_context_window`)
in `$CODEX_HOME/models_cache.json` for the `model` setting; on this machine
`gpt-6-astra` has 272000, so the budget is 5440 tokens. Extension listings
can use `interface.short_description` from `agents/openai.yaml`. The
[config type](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/config/src/skills_config.rs)
loads through Codex's config layers, which can include user, project, and session
settings. The [host merge](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/ext/skills/src/loader/host_merge.rs)
uses document paths as identity. Each distinct file keeps its own locator.
The [parser](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/skills/src/parser.rs)
rejects descriptions that are empty after whitespace normalization.
`[[skills.config]] enabled = false` selects a document by canonical path or
frontmatter name (`plugin:name` for a plugin's skill) in any root, including
Universal. Rules apply in order; later
matching rules override earlier rules. Other readers of that file stay enabled.
The [config loader](https://github.com/openai/codex/blob/rust-v0.167.0/codex-rs/config/src/loader/mod.rs)
loads project layers from the project root to the working directory. It checks
user `projects.<path>.trust_level` records for the directory, then the project
root, then the repository trust root. Untrusted project layers do not apply.
The active model supplies the context size; `model_context_window`
can override it.

Checked again on 2026-11-20 against the Codex 0.170.0 source (`ext/skills/src/render.rs`,
`host_aliases.rs`, `aliases.rs`, `catalog_prompt.rs`, `skills/src/parser.rs`) and
the `### Available skills` block of real sessions:

- **Reading a skill.** Codex parses the frontmatter as YAML. On an error it
  quotes each plain `key: value` line whose value holds `: ` and parses again
  (`repair_frontmatter_scalar_fields`). Any other error, such as a repeated
  `metadata:` key, drops the skill. Whitespace runs in `name` and
  `description` become one space. Codex ignores `disable-model-invocation`:
  only `policy.allow_implicit_invocation: false` in `agents/openai.yaml` hides
  a skill, so a skill that Claude Code keeps manual-only can still be listed
  by Codex. `listing` flags this as `invocation_mismatch`.
- **Names and order.** Plugin skills are `plugin:name`. Names over 64 characters, and a `metadata`
  that is not a mapping, drop the skill. The list is in catalog
  order: system skills (`$CODEX_HOME/skills/.system`), then repository skills,
  then user skills, each by name, then path. The `description` is used, not
  `metadata.short-description`.
- **Short paths.** Each line ends in `(file: <path>)`. Codex renders the list
  once with absolute paths and once with `rN/...` aliases plus a
  `### Skill roots` table, and keeps the one that lists more skills, then cuts
  fewer description characters, then costs less. The table costs the token
  difference between the aliased and the absolute `## Skills` header. A plugin
  version with one skill shares its `plugins/cache/<marketplace>` folder as
  its root.
- **Descriptions off (0.176 and later).** The feature `omit_skill_descriptions`
  is on by default since 0.176.0 (`features/src/lib.rs`; off by default through
  0.175.0). Each line is then `- name: (file: path)` at any budget, the intro
  says "a name and" instead of "a name, description, and", and skills past the
  budget are left out in list order. `[features] omit_skill_descriptions =
  false` in `config.toml` brings the descriptions and the tiers below back.
  Checked on 2026-12-31 against the 0.171.0 to 0.180.0 source and 1,004
  recorded lists: 189,805 of 189,805 entries from 0.177.1 to 0.180.0 have no
  description, and 299 of 299 from 0.171.0 have one. Skill Studio follows the
  setting, else the version of the compared session (`session_meta.cli_version`),
  else that of the Codex that last wrote `models_cache.json`
  (`client_version`), else the current default (`codex_omits_descriptions`).
  It calls such an entry `name_and_path`, which is never a budget cut;
  `name_only` stays the word for a description the budget removed. For what a
  recorded session showed, the intro of its own list decides
  (`codex_block_omits`), not the version or today's setting.
- **Tiers.** All lines fit: every description is whole. Otherwise, if every
  name-and-path line fits, every skill stays and the rest of the budget goes
  round robin, one character at a time, so descriptions end up about the same
  length. Otherwise there are no descriptions and lines are kept in order
  while they fit. Host skills render with the core-compatible policy, so
  there is no `- N additional skills omitted` line (none appears in real
  sessions, also at budgets that leave skills out). A line costs
  `ceil(bytes / 4)` tokens with its newline.
- **Budget.** The model of the newest session decides the budget, through
  `context_window` in `$CODEX_HOME/models_cache.json`: T3 Code sessions on
  `gpt-6.1-sol` (500,000) get 10,000 tokens, while the configured
  `gpt-6-astra` (272,000) gets 5,440. The `model_context_window` a session
  logs in `task_started` (475,000 for `gpt-6.1-sol`) is the usable part and is
  used only when the model is not in the cache; 2% of 475,000 (9,500) does not
  match the real lists.
- **What Skill Studio adds from a session.** The newest rollout outside a
  temporary folder (for the global listing, the newest without repository
  skills, among the 20 newest) gives the entries Skill Studio does not scan
  (system skills, skills in nested folders such as
  `~/.agents/skills/synced/<id>/`), with their descriptions read from their
  `SKILL.md` inside the home. It also gives the alias order, the observed
  state of each skill, and the model. `--codex-session <rollout>` compares
  with one chosen session instead. Codex prints paths with links resolved.
- **Plugin load state.** A listing that kept some description, or that has none
  by default and has room for one more line in that session's own budget, left
  no skill out (Codex does not record the budget, so a session from before the
  last change to `config.toml` is not evidence), so an installed plugin with no skill in it was not loaded ("plugin not
  loaded"; `codex exec` does not load the `openai-primary-runtime` plugins,
  the T3 Code app does, and only the curated-remote `visualize` of two copies
  is loaded). A names-only listing is not evidence: the newest complete
  listing in any session supplies the load state and the unscanned skills.
- **Match rate.** Replaying the 15 newest real sessions with `--codex-session`
  listed 2,774 of 2,774 recorded entries in the same order and tier, and gave
  the exact description length for 2,769 (99.8%); 14 sessions matched
  exactly. The ground-truth session `rollout-2026-11-20T13-41-23-...` (185
  lines, 182 names, every copy counted) matched 185 of 185. The overflow runs
  of the `codex exec` eval home (`skills.max_context_tokens` 1000, 2000, 2800,
  3200, 4000), replayed with `--home` on that home, matched exactly: 52
  listed and 126 omitted at 1000, 111 and 67 at 2000, 163 and 15 at 2800,
  and 178 of 178 description lengths at 3200 and 4000. `--codex-session`
  reads only rollouts inside the home's `sessions` or `archived_sessions`
  folder, after resolving links.

Skill Studio estimates name, capped description, punctuation, and Codex's file
locator in UTF-16 characters, or UTF-8 bytes for Codex, divided by four,
rounded up. This is a planning
estimate before budget reduction, not a copy of a running session's prompt.
It does not reproduce plugin namespaces, cloud skills, alias tables, short
descriptions, runtime flags, environment overrides, managed policy, or model
catalog selection. The scan's completeness still applies. It reads Claude user
and selected project settings. It reads Codex's user config,
`model_context_window`, and trusted project
`.codex/config.toml` layers. Each budget reports the file that supplied it.
Project trust uses exact and canonical path records and the nearest configured
project root marker, `.git` by default. Separate worktree repository trust
roots, system config, and session overrides are not resolved. Without a known
model, it reports Claude's 200000-token default at 4 characters per token,
or Codex's 8000-character fallback, as 2000 estimated tokens. The
`limit_source` and `uses_default_context_window` fields state the fallback.
An unknown limit is null with source `no known limit`.

`skill-studio listing`, the MCP `listing` tool and the desktop Agents page (What it sees)
page report each skill's state per agent and scope: `described`, `truncated`,
`name_and_path`, `name_only`, `omitted` or `hidden` (manual-only, off in settings, parked,
plugin off or installed for another project, or rejected by Codex). Inputs
predict another Claude fraction, context window or Codex
`skills.max_context_tokens`. The desktop saves supported numeric settings in regular JSON and
TOML config files. For chezmoi-managed files it opens the owning source.
Previewing a budget only estimates the effect. Measured on 2026-11-19 with five `claude -p` sessions at
fractions 0.003 to 0.02: 418 of 420 predicted skill states matched the
recorded listing (99.5%), and the model named the described skills of its
own listing correctly in 755 of 755 cases. Skill Studio currently computes budgets for
Claude Code and Codex. Grok Build also publishes a budgeted renderer.
OpenCode and pi publish listing formats that can be rendered without a budget
setting. See [the six-client evidence](research/harness-listing-evidence.md) for version and session coverage. `near_limit` starts at 80%;
`over_limit` means the estimate exceeds the budget. These are warning findings.

Manual-only checks are per harness. Claude, pi, and Grok Build read
`disable-model-invocation: true`; Codex reads
`policy.allow_implicit_invocation: false` in `agents/openai.yaml`; OpenCode reads
`metadata["opencode/autoinvoke"]: false`. A restriction for one harness does not
hide a skill from another harness that does not support that field.

## Skill sessions

Checked on 2026-11-20 against the session files on one machine (500 Claude
Code transcripts, 301 Codex rollouts). `skill-studio sessions`, the MCP
`skill_sessions` tool and the desktop **Sessions** page join each session's
recorded listing with its skill uses.

- **Claude Code** writes the listing into the transcript as `attachment`
  rows of type `skill_listing` (`names`, `content`). The first has
  `isInitial: true`; later ones add skills that appear during the session.
  An entry `- name: description` is described; `- name` is name only. Claude
  Code can save the actual description text. Sessions preserves that text, including line breaks.
  Subagent transcripts (`<session>/subagents/*.jsonl`) carry no listing and
  are not read.
- **Codex** writes the listing into the developer message inside
  `<skills_instructions>`, under `### Available skills`, as
  `- name: description (file: rN/...)`. Plugin skills are `plugin:name`. A
  skill that is not in the block was omitted. A description shorter than the
  scanned one (whitespace collapsed) is reported as shortened.
- **OpenCode 2.3.2** saves the current skill IDs, names and descriptions for each session in the instruction blob referenced by `current_values["core/skill-guidance"]`. The saved set reflects that agent’s permissions and auto-invocation settings. What it sees shows current folder discovery. What it used shows the saved guidance.
- **pi 1.6.0** formats the base prompt from eligible skills in loader order. What it sees previews the default read tool and scanned roots in a trusted project, including XML-escaped locations. What it used reads the most recent structured system skills section on the saved JSONL branch, including replacements and explicit removal. An extension can also force a different outgoing prompt without recording it.
- **Grok Build** has usage readers and folder discovery. The version-specific [listing research](research/harness-listing-evidence.md) describes additional sources.

Uses come from the same parsers as Activity ("Skill uses"): a skill tool
call, a typed command, or a `SKILL.md` read. A use names a listing entry by
name, or by the part after `plugin:`. Skill Studio reads the newest 100
sessions per agent from the last 30 days (`--sessions` up to 500), streams
each file line by line, and skips lines above 8 MB.

Flags per skill: **listed, never used** (listed in at least 3 sessions and in
at least 80% of the sessions with a listing, no use); **used while name
only**; **possibly missed**; **not described now** (the `listing` prediction
is name only, shortened, omitted or hidden, with the reason); and **not
reachable** (installed in scope, but in no folder the agent reads). Each agent
row links its skills doc: [Claude Code](https://code.claude.com/docs/en/skills),
[Codex](https://developers.openai.com/codex/skills),
[Grok Build](https://docs.grok.com/build/agents-window/skills),
[OpenCode](https://opencode.ai/docs/skills),
[pi](https://docs.pi.dev/latest/skills).

**Possibly missed is a guess.** No agent has a skill search, and there is no
record of what the model should have used. Skill Studio scores the session's
first prompt (400 characters or less) against every skill description with
BM25. When the best score is 10 or more and the session used no skill, that
skill is a possible miss. On 282 eval sessions with known expected skills
(`~/.agents/evals/ui-skills`), this flagged 62 sessions with precision 0.58,
and found 36 of the 75 sessions that really missed. Phrase lists taken from
"Triggers on:" lines reached about 0.15 precision in a prototype. To know for
sure, run an eval like `compare.py` for the chosen skills.

Parse checks on the same machine: every recorded name appeared in 500 of 500
Claude Code listings, and 301 of 301 Codex listings matched their block.
Model-started uses agreed with `compare.py`'s parser (Skill calls and `Read` of
`SKILL.md`) in 442 of 500 sessions. Every difference was a use that Skill
Studio also counts and `compare.py` does not, such as `cat SKILL.md` through
the shell.

## Non-skill configuration inventory

`skill-studio extras [--project <path>] [--json]` and the MCP `extras` tool
list declaration names and file paths. They do not run hooks, connect to MCP
servers, or read instruction bodies. Hook counts count declared handlers,
including handlers with the same command. A file that cannot be read or parsed
gets one `unreadable` row. Parser messages never enter the output.

These are declarations, not proof that an agent loaded them. Trust, enable
settings, compatibility switches, and precedence can change what loads. The
inventory covers the global root and each selected project root. It does not
walk project children, parent directories, plugin caches, managed policy files,
or config paths named by a value in another config file. It does not expand
instruction imports, globs, or environment variables. Codex and OpenCode use the
config roots already resolved by the runtime scope. Live scope uses `CODEX_HOME`
for Codex and `OPENCODE_CONFIG_DIR` or `XDG_CONFIG_HOME/opencode` for OpenCode,
with the default paths below when unset. Explicit `--home` and fixture scopes
keep these roots under the selected home. Other roots use the default paths below.

Checked against upstream docs on 2026-11-11:

| Agent       | Hooks                                                                                                                                                                         | MCP servers                                                                                                                                                                                                                                              | Instruction files                                                                                                                                                           |
| ----------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code | `~/.claude/settings.json`; project `.claude/settings.json`, `settings.local.json`; `hooks.<event>[]` contains handler groups                                                  | `~/.claude.json` has `mcpServers` and `projects.<absolute-project-path>.mcpServers`; project `.mcp.json` has `mcpServers`                                                                                                                                | Global `~/.claude/CLAUDE.md`; project `CLAUDE.md`, `CLAUDE.local.md`, `.claude/CLAUDE.md`                                                                                   |
| Codex       | Global and project `.codex/hooks.json` or inline `[hooks]` in `.codex/config.toml`; event arrays contain handler groups                                                       | Global and project `.codex/config.toml`, `[mcp_servers.<name>]`                                                                                                                                                                                          | Global `.codex/AGENTS.md`, `AGENTS.override.md`; project `AGENTS.md`, `AGENTS.override.md`                                                                                  |
| OpenCode    | No declarative hook file in this inventory; plugins can register events in code                                                                                               | Global `~/.config/opencode/opencode.json` or `.jsonc`; project `opencode.json` or `.jsonc` and `.opencode/opencode.json` or `.jsonc`; `mcp.<name>` (V1) and `mcp.servers.<name>` (V2), both in one file; `opencode mcp add` writes V2 next to V1 entries | Global config directory `AGENTS.md`, fallback `~/.claude/CLAUDE.md`; project `AGENTS.md`, `CLAUDE.md`                                                                       |
| Grok Build  | Global and project `.cursor/hooks.json`; `hooks.<event>[]` contains handlers; `~/.grok/hooks/*.json`, project `.grok/hooks/*.json`, inline `[hooks]` in `~/.grok/config.toml` | Global and project `.cursor/mcp.json`; `mcpServers`; Global and project `.grok/config.toml`, `[mcp_servers.<name>]`                                                                                                                                      | Project `AGENTS.md`; Global `~/.grok/` and project root: `AGENTS.md`, `AGENT.md`, `CLAUDE.md`, `CLAUDE.local.md`                                                            |
| pi          | Events are registered by extensions in code, not a declarative hooks file                                                                                                     | `~/.pi/agent/mcp.json`, project `.pi/mcp.json`; `mcpServers` in current pi                                                                                                                                                                               | Global `~/.pi/agent/AGENTS.override.md`, `AGENTS.md`, `CLAUDE.md`; project equivalents; global agent directory and project `.pi/` also have `SYSTEM.md`, `APPEND_SYSTEM.md` |

Grok Build also reads the rule directories of Claude Code. Rule directories are outside this inventory. Its instruction filenames in
the table are listed under it at both scopes. Older pi versions did
not include native MCP support. Case-only filename variants use the same lookup
on the default macOS filesystem. The inventory uses the usual `.md` spelling.

Sources: [Claude settings](https://code.claude.com/docs/en/settings),
[Claude MCP](https://code.claude.com/docs/en/mcp),
[Claude memory](https://code.claude.com/docs/en/memory),
[Codex hooks](https://developers.openai.com/codex/hooks),
[Codex MCP](https://developers.openai.com/codex/mcp),
[Codex instructions](https://developers.openai.com/codex/guides/agents-md),
[OpenCode config](https://opencode.ai/docs/config/),
[OpenCode rules](https://opencode.ai/v1/docs/rules/),
[Grok Build app hooks](https://docs.grok.com/build/agents-window/hooks),
[Grok Build app MCP](https://docs.grok.com/build/agents-window/mcp),
[Grok Build app rules](https://docs.grok.com/build/agents-window/rules),
[pi MCP](https://pi.dev/docs/latest/mcp),
[pi configuration](https://pi.dev/docs/latest/configuration),
[Grok Build terminal settings](https://docs.x.ai/build/settings),
[Grok Build terminal project rules](https://docs.x.ai/build/features/project-rules#discovery),
[Grok Build terminal MCP](https://docs.x.ai/build/features/mcp-servers),
[Grok Build terminal hook source](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/10-hooks.md).

### Agent home overrides

The host resolves these roots in one place, `agent_home_override` in [discovery.rs](../crates/skill-studio-host/src/discovery.rs), for scan, extras, skill operations and the folders the desktop app watches; project paths do not move. A new reader asks `agent_path` or the scope's `global_root_path`, never `home.join(".codex")`. Explicit `--home` and fixture scopes use defaults under the selected home and ignore these variables.

| Agent       | Variable and meaning                                                                                                                                                                                                                                                                   | Source checked on 2026-11-11                                                                                                                                                                       |
| ----------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code | Non-empty `CLAUDE_CONFIG_DIR` replaces `~/.claude`. Skills, settings, plugins and sessions move with it. The global MCP file moves from `~/.claude.json` to `$CLAUDE_CONFIG_DIR/.claude.json`.                                                                                         | Installed `~/.local/share/claude/versions/2.1.319`, embedded `Ue`, `G` and `PFr` path functions.                                                                                                   |
| Codex       | Non-empty `CODEX_HOME` replaces `~/.codex`, including skills, config, plugins and sessions.                                                                                                                                                                                            | `codex_home` in `crates/skill-studio-host/src/discovery.rs` and `RuntimeScope::global_root_path`.                                                                                                  |
| OpenCode    | Non-empty `OPENCODE_CONFIG_DIR` replaces `~/.config/opencode`; otherwise `$XDG_CONFIG_HOME/opencode` when set. Skills and `opencode.json` move with it. History databases follow `XDG_DATA_HOME` and `OPENCODE_DB` (see [Local data sources](#local-data-sources-skill-studio-reads)). | `opencode_config_dir` in `crates/skill-studio-host/src/discovery.rs`, matching upstream `packages/core/src/global.ts`.                                                                             |
| pi          | Non-empty `PI_CODING_AGENT_DIR` replaces `~/.pi/agent`, including skills, settings and sessions. A leading `~/` expands to the home directory.                                                                                                                                         | Installed `~/.volta/tools/image/packages/@earendil-works/pi-coding-agent/lib/node_modules/@earendil-works/pi-coding-agent/dist/config.js`, `getAgentDir` and `expandTildePath`.                    |
| Grok Build  | Non-empty `GROK_HOME` replaces `~/.grok`, including skills, hooks, config, plugins and sessions. The value is a directory path used as given.                                                                                                                                          | `grok` is not installed on this machine. Checked upstream `xai-org/grok-build`, `crates/codegen/xai-dirs/src/lib.rs`, `resolve_grok_home_from`, and `crates/codegen/xai-grok-config/src/paths.rs`. |
| skills.sh   | Non-empty `XDG_STATE_HOME` moves the global lock file to `$XDG_STATE_HOME/skills/.skill-lock.json`. Skill folders stay. Skill Studio uses that file (`lock_file::global_lock_file_path`) and starts the skills CLI with the same value, so both keep one list.                         | `skills@1.13.1`, `getSkillLockPath` in `dist/_chunks/global.mjs`, checked on 2026-12-31.                                                                                                           |

On macOS, an app opened from Finder or the Dock can start without shell variables. The desktop app asks the login shell for folders once at launch, along with `PATH`. The [MCP server](../apps/mcp/README.md#environment-variables) uses the same lookup on its first tool call when it has the default home and no `XDG_DATA_HOME`.

The list is `FOLDER_VARIABLES` in [tools.rs](../crates/skill-studio-host/src/tools.rs): the variables in this table, `XDG_DATA_HOME`, `COPILOT_HOME` and `CURSOR_CONFIG_DIR`. A variable exported only in a shell profile then moves these folders for the app as it does for the CLI and the MCP server, and the tools the app starts (`npx skills`, `npx @sentry/dotagents`, `gh`) get the same values. Skill Studio's own data folder follows `XDG_DATA_HOME` by the same rule (`data_root` in the same file), so the app, the CLI and the MCP server keep one history and one `leases` folder. History the app wrote in `~/.local/share/skill-studio` before that stays there.

When the Mac app gets `XDG_DATA_HOME` from the login shell, Activity lists those older changes and can undo and redo frontmatter repairs and review date changes. Restoring a date preserves every other skill’s date. A global listing limit can be restored when the same personal settings file is still editable and its entire contents and backup match the saved change. An invocation change can also be undone and redone when the saved copy ID still identifies a global skill folder and every affected file and backup matches. Activity can also undo and redo global removals and updates with a verified skills.sh lock entry or Skill Studio copy record. An update needs both versions of that entry and each affected folder. Updates that replaced an agent folder with a link stay read-only in both directions. Activity can reverse a broken link repair between known global skill folders if the original target is still missing and both link states can be verified. Converted folders keep their active link settings and stay read-only for these repairs. Undo and Redo of ordinary global Park and Unpark moves keep the live copy and its edits. The original folder, parked slot and agent links must still match. A later move in either history blocks the older action even if the copy returns to the same path. A later change in the active history blocks Restore, even when the bytes still match. Other older changes stay read-only. If the read fails, it names the folder and still shows current changes.

A variable that Skill Studio sets itself for an installer stays as set: `XDG_CONFIG_HOME` is always `~/.config` there (`cli_env_pins` in [skills_cli_agents.rs](../crates/skill-studio-core/src/skills_cli_agents.rs)). That does not move an install: `skills@1.13.1` and dotagents 3.5.0 put a skill for Codex or OpenCode in `~/.agents/skills`, which both agents read wherever their own folder is, and never in the agent's own folder (checked on 2026-12-30).

- A value the app or server inherited wins, even an empty one. The shell fills only a variable the process lacks.
- A shell profile can print anything. Only a listed variable that the shell exports, with an absolute path, counts. When the shell does not answer in time, missing values fall back to the default folders.
- `OPENCODE_DB` names a file, not a folder, and is read from the process only.

## skills CLI pack contract

`crates/skill-studio-core/tests/skills_cli_contract.rs` records the pinned
`npx skills` pack behavior for global installs, updates, removal, project
restore at a tag, and npm sync. It uses the offline smart-HTTP git fixture in
`tests/support/git_pack.rs`. Upstream changes overwrite local edits; unchanged
skills keep edits, and update does not add new upstream skills. Adding with one
selected agent defaults to copies in 1.13.1 and an update keeps them; a restore links.
The tests set the host-agent identity to Claude so updates target the same agent
when run from Codex or another agent.

The tests are ignored by default because fetching the CLI needs npm registry
access. Run `cargo test --workspace --all-features -- --ignored skills_cli_contract`.
The non-required `skills-cli-contract` workflow runs on pull requests and weekly.
It also checks the app's universal/pi flags and verifies that every folder
created by an all-agent install is covered by the removal backup table.
skills 1.13.1 places every agent that reads `.agents/skills` there, Codex, pi,
OpenCode and Grok Build among them. In such an
agent's own folder it deletes only a link to the shared copy, on a removal and on
an update. A real folder there stays, so after a removal Skill Studio still shows
it as a separate copy.

An update rewrites every real copy it finds in the agents' folders, such as
`~/.claude/skills/<name>` or `~/.trae/skills/<name>`, also when the skill was installed as
links to the shared copy (`placementResolver` in the CLI's `update.mjs`). It leaves links
alone. `cli_update_targets` lists these folders, so Update asks about a separate copy that
differs from the shared one, and backs it up. 1.12.2 left the separate copies of a linked
install alone: read this rule again when the pinned version moves.

Skill Studio sets `SKILLS_NO_CONFIG=1`, so a `skills.config.yaml` does not change the scope,
agents or lock file of a run it starts. The run also ignores the `git.minimumAge` and
`git.verifiedOnly` settings that 1.13.0 added. Turn telemetry off with `DISABLE_TELEMETRY=1`.
For a skill from a public GitHub repo, the CLI asks skills.sh for security audits before an
update and refuses when it receives a critical finding. The update goes on when the service
does not answer, or when `DISABLE_TELEMETRY` or `DO_NOT_TRACK` is set. An install passes `--yes`, which the CLI takes as agreement.
