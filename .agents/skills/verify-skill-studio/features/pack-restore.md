# Restore a project's packs

A teammate chooses a project with a checked-in skills lock, previews its skills and restores their shared files and agent links. The skills CLI reads the checked-in pins.

## Sub-features

- Preview the missing folders and links for the selected agents.
- Restore the project with one call to the skills CLI and one Undo event per skill.
- Keep installed skills on a subsequent restore and refuse to overwrite edits.

## How to get to it (user POV)

Open Packs, choose **Restore project packs**, select the project and confirm the plan. In the CLI, use `skill-studio pack restore --project-path P --agent claude-code --dry-run` to preview, then omit `--dry-run` to install. The MCP tool is `pack_restore`.

## Driving it with control-skill-studio

Install two tagged Git skills in a seed project using the real CLI. Copy its lock into a fresh teammate project. Preview through the CLI and MCP, then confirm. Compare both skills and agent links to the seed project. Undo each returned event and check that the lock still matches the seed.

## Gotchas

The restore uses the selected project folder even on its first checkout. An install that already matches the lock produces no event.
