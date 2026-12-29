# Set invocation

Invocation sets whether agents may load a skill on their own (`auto`) or only when the user runs it (`manual`), by writing `disable-model-invocation` into every copy's header (and Codex's own setting where Codex reads the skill). Each distinct copy written is one journal event, so a split skill needs one Undo per copy.

## Sub-features

- `invocation-check` lists each agent's mode and any mismatch.
- `invocation-set` writes every copy of one skill.
- `invocation-undo` puts the header back.

## How to get to it (user POV)

- `skill-studio invocation [skill]`, `skill-studio invocation <skill> --manual` or `--auto`, `skill-studio invocation --mismatches`.
- MCP `invocation` with `skill` and `policy` (`both`, `user-only`, `model-only`); without `policy` it only checks.
- Desktop: the skill page's invocation control.

## Driving it with control-skill-studio

Preconditions: pack skills added.

- **Check.** `control-skill-studio cli -- invocation bench-skill-02`: every agent that reads the shared copy is `auto`.
- **Set (CLI).** `control-skill-studio cli -- invocation bench-skill-02 --manual`. Exit 0; `data.event_ids` has one id (one shared copy), and the header gains `disable-model-invocation: true`.
- **Undo.** `control-skill-studio cli -- restore --event-id <id>`. The line is gone.
- **Set (MCP).** `control-skill-studio mcp invocation '{"skill":"bench-skill-01","policy":"user-only"}'`. Same header change; a check then shows `manual` only.

## Gotchas

- The id is in `data.event_ids`; the envelope's `event_id` is null for this command.
- A setting changed here is not a local edit: a later pack update brings the new text and keeps the setting. Any other change to the header is one, and the update skips the skill with "has local edits".
