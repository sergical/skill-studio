# Remove

Remove deletes the shared copy of a skill in `.agents/skills`. A skill installed by `npx skills` is removed by `npx skills remove`, which also drops its lock row; Undo puts the folder and the lock row back without `npx`.

## Sub-features

- `remove-skills-sh` removes a pack skill through `npx skills remove`.
- `remove-undo` puts it back from the journal backup.
- `remove-pack` removes every skill of a pack with one `npx` call, and one Undo brings them all back.
- `remove-hand-made` refuses a skill that lives only in an agent's own folder.

## How to get to it (user POV)

- `skill-studio remove <skill>` (when the name matches more than one copy, use `remove --ref <ref>`, or add `--where <place>` with `--json`).
- MCP `remove` with the name or the shared copy ref from `skill`, then `undo`.
- Desktop: Remove on the Skills selection bar or the skill page, then Undo on the toast or Restore in Activity.

## Driving it with control-skill-studio

Preconditions: `pack add` of `bench-skill-00` to `bench-skill-03`, then `control-skill-studio track`.

- **Remove (CLI).** Run `control-skill-studio cli -- remove bench-skill-00`. Exit 0, 1 `npx` call: `skills@1.13.1 remove bench-skill-00 --yes --global`. `changed` has the skill at `global`, and `undo` has one ID. With `--dry-run` first: the same `changed`, the folder and lock file under `files`, and nothing written.
- **Second view.** Run `control-skill-studio state`. The folder and its lock row are gone; the journal's newest row is `remove bench-skill-00`.
- **Undo.** Run `control-skill-studio cli -- undo <undo>`. Exit 0, 0 `npx` calls. The folder and the lock row are back.
- **Remove (MCP).** Run `control-skill-studio mcp skill '{"name":"bench-skill-02"}'` and take the ref at `global`. Run `control-skill-studio mcp remove '{"skills":["<ref>"],"dry_run":true}'`. The preview shows the folder and lock file and writes nothing. Repeat without `dry_run`, then `control-skill-studio mcp undo '{"handle":"<undo>"}'`. Same files and `npx` call as the CLI.
- **Remove a pack.** Run `control-skill-studio cli -- pack remove "$url"`. Exit 0, 1 `npx` call that names every skill, one `remove` row per skill, one `undo`. Then run `control-skill-studio cli -- undo`: 0 `npx` calls, and every folder and lock row is back.
- **Hand-made skill.** Run `mkdir -p $R/home/.claude/skills/hand-made && printf -- '---\nname: hand-made\ndescription: Mine.\n---\nBody.\n' > $R/home/.claude/skills/hand-made/SKILL.md`, then `control-skill-studio cli -- remove hand-made`. Exit 0, 0 `npx` calls. The folder is in `.agents/skills/.skill-studio-quarantine`. Then run `control-skill-studio cli -- undo <undo>`: the folder is back with the same bytes, modes and dates.

## Gotchas

- Remove takes real folders only. A link that stands alone, a parked copy and a copy that Split made from a skills.sh skill are refused on purpose.
