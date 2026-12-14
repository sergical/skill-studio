# Check skill usage

You'll know which skills show up in the last 30 days of local history Skill Studio can read.

You need readable agent history and installed skills to match against it. A skill counts as used when Skill Studio finds evidence that the agent loaded it. A skill can have zero recorded uses when sessions are missing or history was deleted.

## Desktop

Open **Home**. **This week** shows the uses of the last seven days and the skills used most. The unused count in the top card opens **Skills** filtered to **Not used in 30 days**. Open **Agents**, then **What it used**, and pick an agent to inspect its recent sessions and the evidence. A skill's own page shows its uses for each agent, with advice.

| Agent               | Local evidence                                                                                                      |
| ------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Claude Code         | Project transcripts and supported subagent transcripts. Can show use and a listing when the transcript includes it. |
| Codex               | Session and archived-session rollouts. Can show use and a listing when the rollout includes it.                     |
| Grok Build Desktop  | Agent transcripts for local projects. Use evidence only.                                                            |
| OpenCode            | Local SQLite sessions can include uses and saved skill guidance.                                                    |
| pi                  | Local session transcripts can include uses and a saved skills section.                                              |
| Grok Build Terminal | Completed sessions with an update log and a summary. Use evidence only.                                             |

## CLI

```sh
npx -y skill-studio@latest usage
```

Read the used and unused groups in the output. The final line gives the unused count and the total for the selected window.

To see which agent uses each skill, and whether to keep it, add `--compare`:

```sh
npx -y skill-studio@latest usage --compare
npx -y skill-studio@latest usage --compare --skill example-review
```

## MCP

Call `library` with `{"days":30,"fields":["name","uses"]}` for counts per skill, or `skill_sessions` for recent sessions. The report includes the window and whether the data is partial. Call `usage` with `{"compare":true}` for each agent's uses of a skill, with advice.

These reports leave skills and sessions alone. If you expected a use that isn't shown, check that the agent is enabled in Skill Studio and that its session file still exists. Claude Code deletes transcripts after 30 days by default. [Claude Code settings](https://code.claude.com/docs/en/settings)
