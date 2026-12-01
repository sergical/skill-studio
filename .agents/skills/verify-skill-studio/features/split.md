# Split

Split replaces a skill's shared folder with one real copy per chosen agent. Agents not named lose the skill. Undo puts the shared folder back.

## Sub-features

- `split-two` keeps the skill for two agents.
- `split-undo` restores the shared folder.

## How to get to it (user POV)

- `skill-studio split --deployment-id <id> --harness <agent> [--harness <agent>]...`
- MCP `split` with `deployment_id` and `harnesses`.
- Desktop: the skill page's Split.

## Driving it with control-skill-studio

Preconditions: pack skills added and tracked.

- **Split (CLI).** Run `control-skill-studio cli -- split --deployment-id "$(control-skill-studio dep bench-skill-00)" --harness claude-code --harness codex`. Exit 0, 0 `npx` calls; `data.copies` names `home/.claude/skills/bench-skill-00` and `home/.codex/skills/bench-skill-00`.
- **Second view.** `find home -name 'bench-skill-00*'`: the two copies and a quarantine copy; no shared folder.
- **Undo.** `control-skill-studio cli -- restore --event-id <data.event_id>`. The shared folder is back and both copies are gone.
- **MCP.** `control-skill-studio mcp split "{\"deployment_id\":\"$(control-skill-studio dep bench-skill-01)\",\"harnesses\":[\"claude-code\"]}"`, then `mcp restore_event`. Same result for one agent.

## Gotchas

- `split` takes `--deployment-id`, not a skill name.
- The lock row stays after a split, so pack update skips the skill (see turn-off.md).
