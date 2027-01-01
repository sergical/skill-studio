# Turn off for one agent

For Codex, Claude Code, OpenCode, pi and Grok Build, turning a global skill off writes one entry in the agent's own settings (`.codex/config.toml`, `.claude/settings.json`, `.config/opencode/opencode.json`, `.pi/agent/settings.json`, `.grok/config.toml`) and moves no file; `turn-on` or Undo takes it out. A project's copy goes the same way for Codex only. A copy in the own folder of any other agent is parked, with no `--confirm`. For the other agents, a project's shared copy is split into one real copy per agent that read it, and the copy of the agent that should lose it is parked. One Undo puts the shared folder back. The Grok Build app reads no such setting: with the app in the home (`.cursor/argv.json`), a shared skill goes off in the terminal and the answer says that the app still loads it.

## Sub-features

- `turn-off-switch` sets and clears the entry, with no `--confirm`; `scan --json=full` lists the agent in `disabled_readers` in between, and the folders stay.
- `turn-off-check` previews refusals and git status and changes nothing.
- `turn-off-confirm` splits and parks a project's copy.
- `turn-off-undo` restores the shared folder and removes the copies.
- `turn-off-then-update` a later pack update leaves the skill off.

## How to get to it (user POV)

- `skill-studio turn-off <skill> --agent <agent> --dry-run`, then without it. As text or `--json=full` it also needs `--confirm` when files move.
- MCP `turn_off {skills, agent}`, which applies at once; `undo` with its handle, or `turn_on`, brings it back.
- Desktop: the skill page's agent switch, for each agent that reads the shared folder, has a copy of its own or links one from elsewhere. All three ask `ops_agent_off::turn_off_way`; the desktop does so through `turn_off_check`, which also gives the reason when the copy cannot go off for that agent alone.

## Driving it with control-skill-studio

Preconditions: `pack add` of four pack skills and `track`. Run `mkdir -p $R/home/.pi` so pi is an agent in the home.

- **Global.** Run `control-skill-studio cli -- turn-off bench-skill-01 --agent pi`. Exit 0, one `changed` row to `off/pi`, and `$R/home/.pi/agent/settings.json` holds `"!bench-skill-01"`. `state`: the shared folder is unchanged. `turn-on` with the same arguments takes the entry out, or puts back a copy that an earlier version parked from the agent's folder. The entry alone proves nothing: ask the real agent, in this home, before and after. `printf '{"type":"get_commands"}\n' | HOME=$R/home pi --mode rpc --no-session` lists `skill:<name>` for each skill pi loads. Before the turn-off it must list `bench-skill-01` and `bench-skill-02`; after it, still `bench-skill-02` and no `bench-skill-01`. If a version manager's `pi` rejects `--mode` in this home, call the `bin/pi` inside the package it installed. No `pi` on the path, or no `bench-skill-02` in the answer, is not a pass: say that this part was not checked.
- **Project check.** Put a skill in `$R/home/work/.agents/skills/local-01/SKILL.md`. Run `control-skill-studio cli -- turn-off local-01 --agent pi --project $R/home/work --dry-run`. Exit 0, `dry_run` true; `state` shows nothing changed.
- **Project confirm.** Run the same command with `--json=full --confirm` through the `skill-studio` binary. Exit 0. `data.copies` lists Codex, OpenCode, pi and Grok Build; `data.parked_path` is under `$R/home/.agents/skills-parked/projects/`.
- **Undo.** `control-skill-studio cli -- restore --event-id <data.event_id>`. The shared folder is back; the agent copies and the parked copy are gone.
- **MCP.** `control-skill-studio mcp turn_off '{"skills":["bench-skill-03"],"agent":"pi"}'` gives one `changed` row to `off/pi` with `kept_by` and an `undo` handle. `control-skill-studio mcp undo '{"handle":"<undo>"}'` takes the entry out.
- **Then update.** Turn `bench-skill-01` off for pi, run `control-skill-studio bump`, then `control-skill-studio cli -- pack update --all`. The status is `ok` and the entry for pi is still there.

## Gotchas

- The split writes a copy for every built-in agent that reads the shared folder, also ones not installed in the home; that is why `.pi`, `.cursor`, `.grok` and `.opencode` appear in the project.
- Undo leaves the quarantine copy; the doctor's quarantine cap cleans it up.
