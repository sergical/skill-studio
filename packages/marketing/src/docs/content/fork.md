# Fork and pull upstream

You'll have an editable local fork of a skill and a way to bring upstream changes into it.

Use an eligible shared Global skill installed from Git, with no independent agent copies. You'll need Git with access to the repository. Keep Node and `npx` available for the original installer.

## Desktop

1. Open the skill and choose **Fork**. Check that the skill shows its fork source, then choose **Edit** to change it.
2. For a fork of a GitHub skill, select **Check for updates** on **Home**. This check needs signed-in `gh`. When the fork has an upstream update, open it and choose **Pull latest**. Review the files it changed. If both sides changed the same file, resolve the conflict markers and save the file. For a skill from another Git host, pull with the CLI or MCP steps below.
3. Back up any edits you want to keep before choosing **Un-fork**. Confirm that the skill is reinstalled from its original source.

If Fork is missing, check that the skill is the shared Global copy and has a recorded Git source.

## CLI

```sh
npx -y skill-studio@latest fork fixture-greeting
npx -y skill-studio@latest fork pull fixture-greeting
npx -y skill-studio@latest fork undo fixture-greeting
```

`fork pull` lists the files with conflicts. `fork undo` reinstalls the original.

## MCP

Call `fork`, `pull_upstream` or `unfork` with `{"skill":"fixture-greeting"}`.

## Switch a pack's source

The CLI's `pack switch-source` and MCP's `pack_switch_source` move a skills.sh pack to an existing Git source, such as a fork you already host. This is available in the CLI and MCP. It installs from the new source and remembers the original for comparison.

Use the source shown by `pack list` or `pack_list` and the new Git URL as the destination. Preview with `--dry-run` or `dry_run: true`, then apply and verify the source in the pack list. Restore each changed skill with the event ID if you need to switch it back. Local edits are skipped.
