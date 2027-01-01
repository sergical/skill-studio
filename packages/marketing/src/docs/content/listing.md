# Check listing budgets

You'll see which skill descriptions fit in each agent's estimated model listing.

A description budget limits how much text an agent includes in the list of skills shown to the model. Skill Studio knows budgets for Claude Code and Codex. For OpenCode, pi and Grok Build, it has no budget estimate. Estimates depend on your installed skills, settings and any recent listing evidence the app can read.

## Desktop

Open **Agents** and stay on **What it sees**. Pick an agent and scope. For Claude Code or Codex, open **Every skill** and check the entries:

| State            | What the model's list gets                                              |
| ---------------- | ----------------------------------------------------------------------- |
| Full description | The complete description.                                               |
| Shortened        | Part of the description.                                                |
| Name and path    | How Codex 0.176 and later list every skill by default. Nothing was cut. |
| Name only        | A name without the description.                                         |
| Not listed       | No entry. The budget ran out.                                           |
| Hidden           | Excluded by design, for example a parked skill. This is expected.       |

## CLI

```sh
npx -y skill-studio@latest listing
```

The global Claude Code row shows the budget and full listing length in characters, then the counts for each listing state.

## MCP

Call `listing` and read the per-agent totals and states in `data.listings`. The fixture call returned each agent's `budget`, `budget_unit` and `entries` there. To see what a past session recorded, call `skill_sessions` and check for Claude Code or Codex listing evidence in that session.

Compare the estimated full listing with the budget for the agent and scope you selected. Claude Code reports characters. Codex reports estimated tokens.

The report changes no settings. When a current estimate and a past session differ, check their scope, settings and available history. Use the **Show N hidden skills** button if you're looking for an intentionally hidden entry.
