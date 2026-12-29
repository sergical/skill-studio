# Fork an installed skill

Fork keeps a global shared skill editable and remembers its upstream Git tree. The skill's installer detaches it. The CLI returns the event that restores the original ownership and files.

## Sub-features

- Fork a named skill or a member of a dotagents wildcard.
- Restore its installer ownership and local files with Activity Undo.

## How to get to it (user POV)

Choose **Fork** on the skill page, run `skill-studio fork NAME`, or call the MCP tool `fork` with `{"skill":"NAME"}`. Use the Activity event, `skill-studio restore --event-id ID` or MCP `restore_event` to undo it.

## Driving it with control-skill-studio

Install one skill from the Git fixture and edit its shared copy. Fork it. Check its original owner no longer supplies it, the shared folder still contains the edit and the saved upstream tree contains the original. Undo. Check the installer manages it again, local changes survive, and other skills are untouched. Repeat with a skill from a dotagents wildcard.

## Gotchas

Fork requires a global shared skill installed from Git. Keep the returned event ID to undo it through the same surface.

## Follow a repo with your own skill

Write a skill by hand in the shared folder. Run `skill-studio fork NAME --from
OWNER/REPO/FOLDER`, or MCP `fork` with `from`, for a folder with another name. Check
the text did not change. Change upstream, pull, and check the change arrived.
`fork undo NAME` keeps the text and stops the updates.

## Pull upstream

After forking, change the same text file locally and upstream and add a guide
upstream. Use **Pull latest**, `skill-studio fork pull NAME`, or MCP
`pull_upstream`. Check the conflict paths, both edits in the text file, and
the new guide. Undo the returned event and confirm the local edit and previous
base are back. Run with both skills.sh and dotagents.

When `~/.local/share/chezmoi/dot_agents/skills/NAME` exists in the disposable home,
the result also has `dotfiles_steps`. Run its `chezmoi` commands with `HOME` set to that
home. `chezmoi status` then lists only files that come from a template.

## Un-fork

Choose **Un-fork** on a forked skill, run `skill-studio fork undo NAME`, or
call MCP `unfork`. Check the installer manages the skill again at the declared
source and ref. Undo the returned event. Check the fork is editable again,
its edits and previous upstream folder are back, and the owner no longer
selects it.
