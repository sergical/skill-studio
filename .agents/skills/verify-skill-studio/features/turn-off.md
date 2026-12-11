# Turn off for one agent

For Codex, Claude Code and OpenCode, turn off writes one line in the agent's own settings (`.codex/config.toml`, `.claude/settings.json`, `.config/opencode/opencode.json`) and moves no file; `turn-on` or Undo takes it out. For any other agent, turn off splits a skill's shared copy into one real copy per agent that read it, then parks the copy of the agent that should lose it. One Undo puts the shared folder back.

## Sub-features

- `turn-off-switch` sets and clears the line for `--agent codex`, with no `--confirm`; `scan` lists Codex in `disabled_readers` in between, and the folders stay.
- `turn-off-check` previews refusals and git status and changes nothing.
- `turn-off-confirm` splits and parks.
- `turn-off-undo` restores the shared folder and removes the copies.
- `turn-off-then-update` a later pack update leaves the skill off.

## How to get to it (user POV)

- `skill-studio turn-off <skill> --agent <agent> --check`, then `--confirm`.
- MCP `turn_off {skills, agent}`, which applies at once; `undo` with its handle, or `turn_on`, brings it back.
- Desktop: the skill page's agent switch for an agent that reads the shared folder.

## Driving it with control-skill-studio

Preconditions: `pack add` of four pack skills and `track`. Run `mkdir -p $R/home/.pi` so pi is an agent in the home.

- **Check.** Run `control-skill-studio cli -- turn-off bench-skill-01 --agent pi --check`. Exit 0, `data.refusal` null; `state` shows nothing changed.
- **Confirm.** Run the same command with `--confirm`. Exit 0, 0 `npx` calls. `data.copies` lists Codex, OpenCode, pi, Cursor and Grok Build; `data.parked_path` is `$R/home/.agents/skills-parked/pi/bench-skill-01`.
- **Second view.** `state`: no `bench-skill-01` in `$R/home/.agents/skills`, its lock row stays, the journal has `split` and `park` rows. `find $R/home -path '*/.npm' -prune -o -name 'bench-skill-01*' -print` shows the four live copies, the parked copy with its `.origin` note, and a quarantine copy under `.agents/skills/.skill-studio-quarantine/`. Nothing at `$R/home/.pi/agent/skills/bench-skill-01`.
- **Undo.** `control-skill-studio cli -- restore --event-id <data.event_id>`. The shared folder is back; the agent copies and the parked copy are gone.
- **MCP.** `control-skill-studio mcp turn_off '{"skills":["bench-skill-03"],"agent":"pi"}'` gives one `changed` row to `parked/pi` with `kept_by` and an `undo` handle, and the same files as the CLI. `control-skill-studio mcp undo '{"handle":"<undo>"}'` puts the shared folder back.
- **Then update** (needs the pack update fix, [PR #821](https://github.com/sergical/skill-studio/pull/821); before it, the step is `failed` with "update needs an existing copy" and the status is `partial`). Run `control-skill-studio bump`, then `control-skill-studio cli -- pack update --all`. The turned-off skill is `skipped` with a reason, the status is `ok`, `npx skills update` names only the other skills, and pi still has no copy.

## Gotchas

- The split writes a copy for every built-in agent that reads the shared folder, also ones not installed in the home; that is why `$R/home/.pi`, `.cursor`, `.grok` and `.config/opencode` appear.
- After the split, `npx skills update` cannot update the copies. The desktop skill page's Update does, for GitHub sources only.
- Undo leaves the quarantine copy; the doctor's quarantine cap cleans it up.
