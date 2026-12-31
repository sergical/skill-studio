# Split

Split replaces a skill's shared folder with one real copy per chosen agent. Agents not named lose the skill, unless they have a separate copy of their own or read another agent's folder with one. Undo puts the shared folder back.

## Sub-features

- `split-two` keeps the skill for two agents.
- `split-undo` restores the shared folder.

## How to get to it (user POV)

- `skill-studio split <skill> --json`: a copy for each agent that reads the shared folder.
- `skill-studio split --deployment-id <id> --harness <agent> [--harness <agent>]...`: for the agents you name, as text or `--json=full`.
- MCP `split` with `skills`.
- Desktop: the skill page's Split.

## Driving it with control-skill-studio

Preconditions: pack skills added and tracked.

- **Split (CLI).** Run `control-skill-studio cli -- split bench-skill-00`. Exit 0, 0 `npx` calls; `changed` has one row per agent, such as `global/codex`.
- **Second view.** `find $R/home -path '*/.npm' -prune -o -name 'bench-skill-00*' -print`: the copies and a quarantine copy; no shared folder.
- **Undo.** `control-skill-studio cli -- undo <undo>`. The shared folder is back and the copies are gone.
- **MCP.** `control-skill-studio mcp split '{"skills":["bench-skill-01"]}'`, then `mcp undo '{"handle":"<undo>"}'`. Same rows as the CLI.

## Gotchas

- The lock row stays after a split. With [PR #821](https://github.com/sergical/skill-studio/pull/821), pack update skips the skill; before it, the step fails (see turn-off.md).
