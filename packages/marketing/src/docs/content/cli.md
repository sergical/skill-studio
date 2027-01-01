# CLI

The Skill Studio CLI does the same jobs as the app, from the terminal. It uses the same history, so you can undo a CLI change in the app.

Grok Build Desktop still uses the agent ID `cursor` and may appear as “Cursor” in CLI and MCP results. Grok Build Terminal uses `grok-build`.

## Run it

The CLI needs Node.js and macOS. Run it with `npx`. You do not need to install it first. `@latest` makes `npx` get the newest version, not a copy it saved before.

```sh
npx skill-studio@latest diagnose
```

To see all commands:

```sh
npx skill-studio@latest --help
```

## Check your skills

List your skills with their source and number of copies:

```sh
npx skill-studio@latest scan
```

See the path and id of each copy of one skill:

```sh
npx skill-studio@latest scan --skill my-skill
```

Find problems, for example broken links or bad frontmatter:

```sh
npx skill-studio@latest diagnose
```

Find skills that have copies with different content:

```sh
npx skill-studio@latest conflicts
```

Check how much of each agent's skill listing budget your skills use:

```sh
npx skill-studio@latest doctor
```

## Find unused skills

Show which skills your agents used in the last 30 days, and which they did not. Unused skills come first.

```sh
npx skill-studio@latest usage
```

To use a different number of days:

```sh
npx skill-studio@latest usage --days 7
```

## Fix a skill

```sh
npx skill-studio@latest fix my-skill
```

The CLI repairs what it can. If it cannot fix a problem, it prints the path to the file, so you can fix it yourself.

## Park and unpark

Park a skill to hide it from every agent. The CLI does not delete it. You can park a skill that is in the shared `.agents/skills` folder.

```sh
npx skill-studio@latest park my-skill
```

To use the skill again, or to undo a park:

```sh
npx skill-studio@latest unpark my-skill
```

If more than one copy has the same name, the CLI lists each copy with its path and its ref, a short code. Run the command again with the ref:

```sh
npx skill-studio@latest park --ref <ref>
```

## Turn a skill off

Turn a skill off for all agents with `park`:

```sh
npx skill-studio@latest park my-skill
```

To turn it on again:

```sh
npx skill-studio@latest unpark my-skill
```

To turn a skill off for one agent only:

```sh
npx skill-studio@latest turn-off my-skill --agent codex
npx skill-studio@latest turn-on my-skill --agent codex
```

For Codex, Claude Code and OpenCode this changes one line in that agent's settings. For Claude Code and OpenCode it applies in every project.

For other agents, add `--dry-run` to see what would happen, then `--confirm`. This splits a shared skill into one copy for each agent, then parks the copy of the agent you name. After this, `npx skills update` does not update these copies.

## Undo

Undo the last change. Undoing a park turns the skill back on; undoing an unpark parks it again.

```sh
npx skill-studio@latest undo
```

To undo an older change, list the history, then restore one event:

```sh
npx skill-studio@latest events
npx skill-studio@latest restore --event-id <id>
```

## Keep skills current

Find skills that have a newer version:

```sh
npx skill-studio@latest outdated
```

Update one skill, or every skill that has a source. Add `--dry-run` to see the plan first:

```sh
npx skill-studio@latest update my-skill
npx skill-studio@latest update --all
```

## Add and remove

Install a skill from a GitHub repository:

```sh
npx skill-studio@latest add owner/repo --name my-skill
```

Remove a skill managed by skills.sh or dotagents, or a copy or fork tracked by Skill Studio:

```sh
npx skill-studio@latest remove my-skill
```

To get the skill back, run `undo`.

## Use it in scripts

Add `--json` to get output that a script can read:

```sh
npx skill-studio@latest diagnose --json
```

Commands such as `diagnose`, `conflicts`, `fix` and `doctor` exit with code 1 when they complete with findings. When a skill in a batch update fails, the code depends on the other skills. If the update ran successfully for at least one of them, the code is 4, even if it changed nothing. If it did not, for example because the others were skipped for local edits, the first failure sets the code. With `--json`, `failed` has the first failure and its code sets the exit code.
