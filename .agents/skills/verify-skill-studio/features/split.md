# Split

Split replaces a skill's shared folder with one real copy per chosen agent. Agents not named lose the skill, unless they have a separate copy of their own or read another agent's folder with one. Undo puts the shared folder back.

## Sub-features

- `split-two` keeps the skill for two agents.
- `split-undo` restores the shared folder.

## How to get to it (user POV)

- `skill-studio split --deployment-id <id> --harness <agent> [--harness <agent>]...`
- MCP `split` with `deployment_id` and `harnesses`.
- Desktop: the skill page's Split.

## Driving it with control-skill-studio

Preconditions: pack skills added and tracked.

- **Split (CLI).** Run `control-skill-studio cli -- split --deployment-id "$(control-skill-studio dep bench-skill-00)" --harness claude-code --harness codex`. Exit 0, 0 `npx` calls; `data.copies` names `$R/home/.claude/skills/bench-skill-00` and `$R/home/.codex/skills/bench-skill-00`.
- **Second view.** `find $R/home -path '*/.npm' -prune -o -name 'bench-skill-00*' -print`: the two copies and a quarantine copy; no shared folder.
- **Undo.** `control-skill-studio cli -- restore --event-id <data.event_id>`. The shared folder is back and both copies are gone.
- **MCP.** `control-skill-studio mcp split "{\"deployment_id\":\"$(control-skill-studio dep bench-skill-01)\",\"harnesses\":[\"claude-code\"]}"`, then `mcp restore_event`. Same result for one agent.

## Gotchas

- `split` takes `--deployment-id`, not a skill name.
- The lock row stays after a split. With [PR #821](https://github.com/sergical/skill-studio/pull/821), pack update skips the skill; before it, the step fails (see turn-off.md).
