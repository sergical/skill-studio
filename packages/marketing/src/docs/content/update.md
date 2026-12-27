# Update skills and packs

You'll know which skills have changed upstream and will have applied the updates you chose.

**The installed-skill update check needs signed-in `gh`** with access to the source. The installer also needs Node, `npx` and source access. A pack's **Check upstream** uses Git to compare its recorded ref.

## Desktop

1. On **Home**, select **Check for updates**, then select the updates count in the top card. It opens **Skills** with those skills. Choose **Update** on a row, or **Update all** in the **Updates** group.
2. For a whole pack, open **Packs**, choose **Update** on its row and review the plan. Confirm and read the result for each skill.
3. If you edited a skill, read the overwrite warning. For an eligible copy, [fork it](/docs/fork/) to keep your edits.

## CLI

```sh
npx -y skill-studio@latest outdated
npx -y skill-studio@latest pack update sergical/skill-studio-fixtures --dry-run
npx -y skill-studio@latest pack update sergical/skill-studio-fixtures
```

The update summary counts updated, skipped and failed skills.

For one skill, or every skill that has a source:

```sh
npx -y skill-studio@latest update fixture-greeting
npx -y skill-studio@latest update --all
```

The fixture command reported `updated fixture-greeting` with an event ID. A pack pinned at a tag updates from that tag. The fixture run reapplied v1.0.0.

## MCP

Call `outdated`. Then call `update` with `{"skills":["fixture-greeting"]}`, or `{"all":true}` for every skill that is not known to be up to date. One call updates at most 100 skills; for more, name them in several calls. For a pack, pass its source from `pack_list`: `{"pack":"sergical/skill-studio-fixtures"}`. Add `"dry_run":true` to preview what will update. Verify the finished result, including any skipped or failed steps.

Pack updates skip skills with local edits and plugin and npm packs. Use the plugin's own owner for plugin updates. If the check shows `unknown`, check `gh` sign-in and repository access. Restore an update from **Activity**, CLI `restore`, or `restore_event` with its event ID. A dotagents update can refresh multiple skills in the same scope under one event.
