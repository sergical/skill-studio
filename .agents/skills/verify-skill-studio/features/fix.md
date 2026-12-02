# Fix

Fix repairs what it can in one skill (today: a header whose YAML breaks on an unquoted `: `) and lists what is still wrong afterwards. Each repair is one journal event.

## Sub-features

- `fix-yaml` repairs an unquoted colon in `description`.
- `fix-nothing-left` after a repair, `unrepaired` is empty and the CLI exits 0.

## How to get to it (user POV)

- `skill-studio fix --skill <skill>`
- MCP `fix` with `skill`.
- Desktop: a row's Fix, or the skill page's Fix.

## Driving it with control-skill-studio

Preconditions: a run from `launch`.

- **Break a skill.** Run `mkdir -p $R/home/.agents/skills/broken-yaml && printf -- '---\nname: broken-yaml\ndescription: Use when: the user asks: for things\n---\n\nBody.\n' > $R/home/.agents/skills/broken-yaml/SKILL.md`. `control-skill-studio cli -- diagnose` lists a `repairable_frontmatter` and a `spec_violation` issue for it.
- **Fix (CLI).** Run `control-skill-studio cli -- fix --skill broken-yaml`. With [PR #817](https://github.com/sergical/skill-studio/pull/817): exit 0, 0 `npx` calls, one `applied` entry with an `event_id`, `unrepaired` empty. The file now has `description: |-`.
- **Second view.** `control-skill-studio cli -- diagnose` lists no issue for `broken-yaml`.
- **Fix (MCP).** Break a second skill the same way, named `broken-mcp`, and run `control-skill-studio mcp fix '{"skill":"broken-mcp"}'`. Same result.

## Gotchas

- Before [PR #817](https://github.com/sergical/skill-studio/pull/817), `unrepaired` still listed the YAML error it had just repaired, and the CLI without `--json` printed "could not repair" and exited 1.
