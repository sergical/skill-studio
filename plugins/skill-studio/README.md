# Skill Studio plugin

One plugin for Claude Code and Codex. It adds the Skill Studio MCP server and
the `skill-studio` skill, which tells the agent how to tidy up, fix, install,
update and undo changes to the agent skills on your computer. It needs Node.js;
the server starts with `npx -y skill-studio@latest mcp`.

Claude Code:

```bash
claude plugin marketplace add sergical/skill-studio
claude plugin install skill-studio@skill-studio
```

Codex:

```bash
codex plugin marketplace add sergical/skill-studio
codex plugin add skill-studio@skill-studio
```

If you already added the server by hand, remove that entry, or the agent sees
every tool twice.

`plugin.json` and `mcp.json` follow the [Agent Plugins](https://agent-plugins.org)
format, which Codex reads. Claude Code reads `.claude-plugin/plugin.json`,
which points at the same `mcp.json`. The server normally serves the same skill
over MCP; the plugin turns that off with `SKILL_STUDIO_MCP_SKILL=0`, so the
skill is listed once.
