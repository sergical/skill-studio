# Update a pack

A user updates every skill of a pack, or of every pack. The skills.sh skills of one scope update with one `npx skills update a b c` call per run of consecutive requests (#687), each with its own backup and event. Skills with local edits are skipped.

## Sub-features

- `update-batch` updates the skills of one scope with one `npx` call.
- `update-undo` gives each skill its own update event.
- `update-skip-edited` skips a skill whose folder no longer matches its lock hash.

## How to get to it (user POV)

- `skill-studio pack update <source>` or `pack update --all`.
- `skill-studio update a b`, or `update --all`.
- Desktop: Packs → a row's Update, or Update all; Home → Update all.

## Driving it with control-skill-studio

Preconditions: baseline, then `pack add` of three pack skills, then `control-skill-studio track`, then `control-skill-studio bump` (upstream is now at Revision 1).

- **Plan.** Run `control-skill-studio cli -- pack update --all --dry-run`. Three steps `planned`, 0 `npx` calls.
- **Update.** Run `control-skill-studio cli -- pack update --all`. Three steps `done` with different `event_id`s and 1 `npx` call: `skills@1.12.2 update <three names> --global`.
- **Second view.** Run `control-skill-studio state`. The journal has three `update` rows, and each skill's `SKILL.md` under `home/.agents/skills` says `Revision 1.`

- **Move to a fork.** Use a second Git pack with the same skill names. In Packs, open Move to fork on a skills.sh pack, enter the second source, preview, and confirm the move. The new source shows the original. Check upstream and open the differences to see the skill names. The CLI equivalent is `pack switch-source <source> <fork>`, followed by `pack show <fork> --remote`.

- **Update an edited fork.** Fork one installed skill and edit its instructions. Change the same file upstream and add a guide. Preview the pack update and confirm it. Open the reported conflict file to see both edits, then restore the returned event and check the original edit. With a dotagents wildcard, change another managed member too and check that the pack update installs its new version.

- **An agent's separate copy.** After the add and `track`, write other text to `home/.claude/skills/<name>/SKILL.md` and `home/.trae/skills/<name>/SKILL.md`, then `bump`. `pack update --all --dry-run` plans the skill, and after `pack update --all` the shared copy has the new revision and both copies still have your text. Add `"installMode": "copy"` to the skill's row in `home/.agents/.skill-lock.json` and `bump` again: the dry run skips the skill and names both copies, and with `--overwrite-edits` both get the new revision.

- **A dotagents skill pinned to a commit.** `npx @sentry/dotagents` refuses the pack's `http://` loopback URL, so serve the same repo over the git protocol: `git daemon --base-path="$R/pack/srv" --export-all --listen=127.0.0.1 --port=<free port> --pid-file="$R/daemon.pid" --detach`, and stop it by that PID when you are done. Add one skill with `cli -- add "git:git://127.0.0.1:<port>/pack.git" --method dotagents --name bench-skill-00 --trust`, `bump`, and write the pin as the app's Update does: `cli -- update --method dotagents --skill bench-skill-00 --source <same source> --ref-pin <upstream HEAD>`. `bump` again. `update bench-skill-00 --dry-run` names the old and the new commit and leaves `agents.toml` as it was; `update bench-skill-00` (and MCP `update`) moves `ref`, and `SKILL.md` has the new revision; `restore --event-id` puts the old `ref` back. With a line added to `SKILL.md`, the update is skipped and `ref` stays.

## Gotchas

- Without `track`, `pack update --all` plans no step: no pack is tracked for a loopback URL.
- Without `bump`, upstream has not changed: `npx skills update` finds nothing new and writes nothing, so the run proves the call count only, not that new content arrives.
- `track` must run after the add: it records each folder's hash as `npx skills` computes it. `npx skills` skips a lock row whose hash is empty, and reinstalls one whose hash does not match. Without `bump`, `pack update --all` makes its 1 `npx` call and rewrites nothing.
