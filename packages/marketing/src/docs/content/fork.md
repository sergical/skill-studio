# Fork and pull upstream

You'll have an editable local fork of a skill and a way to bring upstream changes into it.

Use an eligible shared Global skill installed from Git, with no independent agent copies. You'll need Git with access to the repository. Keep Node and `npx` available for the original installer.

## Desktop

1. Open the skill and choose **Fork**. Check that the skill shows its fork source, then choose **Edit** to change it.
2. For a fork of a GitHub skill, select **Check for updates** on **Home**. This check needs signed-in `gh`. When the fork has an upstream update, open it and choose **Pull latest**. Edits in different places are merged. If you and upstream changed the same lines, your skill stays as it was and a draft opens in your editor. Choose **Copy prompt** in the message and paste it into your agent to have the agent finish the update, or resolve the conflict markers yourself, save, and choose **Pull latest** again. For a skill from another Git host, pull with the CLI or MCP steps below.
3. Back up any edits you want to keep before choosing **Un-fork**. Confirm that the skill is reinstalled from its original source.

A fork of a skill that was pinned to one commit takes updates from the default branch. A fork that follows a branch or tag keeps following it.

If Fork is missing, check that the skill is the shared Global copy and has a recorded Git source.

## Follow a repo with your own skill

A skill you wrote, or copied and rewrote, can take updates from a skill in a GitHub repo, also when it has another name there. Name the repo and the skill's folder in it:

```sh
npx -y skill-studio@latest fork my-review --from owner/repo/skills/code-review
```

Your text stays as it is, and only later changes in that folder arrive. A link to the folder on GitHub works too. Add `#branch` to follow a branch. If you know which version you copied, add `#` and its full commit ID to also get what changed since then. `fork undo my-review` stops following and keeps your text. With MCP, call `fork` with `{"skill":"my-review","from":"owner/repo/skills/code-review"}`.

## Use a fork on another computer

A fork keeps a small `.skill-upstream.json` file in its folder, with the repository and version it came from. Copy or sync the whole folder to `~/.agents/skills` on the other computer, for example with your dotfiles, and Skill Studio shows it as a fork there and can pull its updates. If your dotfiles tool lists files one by one, add this file. Forks made with an older version get the file at their next pull that brings changes.

If chezmoi manages the skill, a pull changes only the installed copy. Skill Studio then shows the `chezmoi` commands that bring the update into your dotfiles, and names any template to edit by hand. In the app, choose **Copy prompt** in the message and paste it into your agent. Do this before the next `chezmoi apply`, which can put the old text back.

## CLI

```sh
npx -y skill-studio@latest fork fixture-greeting
npx -y skill-studio@latest fork pull fixture-greeting
npx -y skill-studio@latest fork undo fixture-greeting
```

When edits overlap, `fork pull` leaves the skill as it was and prints a draft folder. Resolve the conflict markers there and run the command again, or ask your agent to: the output tells it how. To keep your lines wherever both sides changed them, run `fork pull fixture-greeting --keep-mine`. `fork undo` reinstalls the original.

## MCP

Call `fork`, `pull_upstream` or `unfork` with `{"skill":"fixture-greeting"}`. When edits overlap, `pull_upstream` returns a `draft` with the versions to resolve and `how_to_resolve` with the steps; call it again to finish. Add `"keep_mine": true` to keep your lines instead.

## Switch a pack's source

The CLI's `pack switch-source` and MCP's `pack_switch_source` move a skills.sh pack to an existing Git source, such as a fork you already host. This is available in the CLI and MCP. It installs from the new source and remembers the original for comparison.

Use the source shown by `pack list` or `pack_list` and the new Git URL as the destination. Preview with `--dry-run` or `dry_run: true`, then apply and verify the source in the pack list. Restore each changed skill with the event ID if you need to switch it back. Local edits are skipped.
