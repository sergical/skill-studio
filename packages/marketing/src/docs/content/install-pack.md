# Install a pack

You'll have the skills you chose from a Git repository in your home or project.

Have Node and `npx` for the installer and Git access to the source. For a private repository, use credentials that work with that Git URL.

## Desktop

In **Packs**, select **Add from a repo**. Enter the repo, select the skills and agents, pick Global or a project, then install with skills.sh. Return to **Packs** and check the skill count on the source row. For a pack you already have, **Check upstream** can offer **Add N new**.

## CLI

This example pins the public fixture pack to a tag. Replace the source, ref and agent with your own. Add `--project-path` with a folder for a project install. Review the first result before you run the second command.

```sh
npx -y skill-studio@latest pack add sergical/skill-studio-fixtures --ref v1.0.0 --agent claude-code --dry-run
npx -y skill-studio@latest pack add sergical/skill-studio-fixtures --ref v1.0.0 --agent claude-code
npx -y skill-studio@latest pack list
```

The install summary counts installed, skipped and failed skills. Use an installed skill’s event ID with `restore --event-id` to undo just that skill.

## MCP

Preview with `install {"pack":"owner/repo","agents":["claude-code"],"dry_run":true}`. The pack always creates a shared copy. Check which other agents can read it before installing. Pass `ref_pin` to choose a revision or `skills` to choose names. Omit `skills` for all missing skills.

Repeat the call without `dry_run` to install. Pass its `undo` value to `undo` as `handle` to reverse the whole install. If you supplied `project_path`, include it again for Undo and Redo.

For more than 100 missing skills, pass up to 100 names from the preview’s `changed` list in `skills`. Preview again after installing each batch. To undo one skill, use **Activity**.

If the preview can't read the repo, check the ref and Git credentials. If install fails, check the step's error and [installation requirements](/docs/requirements/).
