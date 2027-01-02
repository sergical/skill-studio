# MCP server

Connect Skill Studio to your agent. Then you can ask the agent to check, fix and park your skills.

The server is the stdio command `{{mcp-server-command}}`, named `skill-studio`. It needs Node.js and macOS. The first start downloads the package.

## Let your agent set it up

Copy this prompt into your agent. It adds the server, checks your skills without changing anything, and tells you what to try next.

<!-- setup-prompt -->

The Skill Studio app can do this too. Open **Settings** and select **Connect** in your agent's row. The Grok Build app opens a confirmation dialog. A row that says **Copy command** gives you the command to run in your terminal.

## Add it yourself

Each command adds the server for your user, so it works in every project. Restart the agent after you add the server.

<!-- agent-setups -->

### Any other agent

Add a stdio MCP server named `skill-studio` with the command `npx` and the arguments `-y skill-studio@latest mcp`.

## What your agent can do

- List your skills and find problems.
- Find unused skills, and skills that are past their review date.
- Compare how each agent uses a skill, with advice to keep, park or turn it off.
- Find skills that have copies with different content.
- Check how much of each agent's skill list budget your skills use.
- Fix broken skills.
- List hook events, MCP server names and instruction file paths.
- Set or clear a review date.
- Park and unpark skills. Parking turns a skill off for every agent.
- Turn a skill off for one agent only. In Claude Code, Codex and OpenCode it uses the agent's own settings, so no files move.
- Set whether a skill runs only when you ask for it, or when the model picks it too.
- Split a shared skill into separate copies for selected agents.
- Remove a duplicate copy.
- Install skills, find skills that have a newer version, and update them.
- List past changes and restore one.

## Try it

Ask your agent:

```text
Find my unused and broken skills and park the ones I don't need.
```

## Undo

Each change answers with an `undo` handle. Pass it to the `undo` tool to reverse everything that call changed. The same changes appear in the app: open **Activity** and select **Restore**. The CLI command `npx skill-studio@latest undo` tries the latest change. Undoing a park turns the skill back on; undoing an unpark parks it again.

## Preview a change

Remove, park, unpark, turn off, turn on, set mode, fix, split, update, set a review date, undo and the pack changes take `dry_run: true`. Skill Studio then answers what the change would do and changes nothing, not even history. Most previews also list the files the change would add, remove or move. Previews of an update or a pack change report the planned work and do not always list files. Your agent changes the skills you name at once. For skills it chose itself, as in "tidy up my skills", it is told to show you a dry run and wait for your yes.
