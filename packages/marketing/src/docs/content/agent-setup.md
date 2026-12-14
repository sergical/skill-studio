# Set up with an agent

You'll have a connected MCP server and a read-only skill report from your agent.

Use a supported Mac, Node.js 18 or later, working `npx` and an MCP client that can launch a stdio process. The first start downloads the package from npm.

## Desktop

Open **Settings**. In the **Agents** table, select **Connect** in the row of the agent you want to use. If the row says **Copy command**, the app could not find that agent's program: select it and run the copied command in your terminal. Grok Build Desktop (formerly Cursor) opens a confirmation dialog. Grok Build Terminal has its own connection. Restart the agent after adding the server.

## Setup prompt

Copy this prompt into your agent to have it configure and check Skill Studio.

<!-- setup-prompt -->

## Set up by hand

Add a server named `skill-studio` at user scope. Choose the instructions for your client.

<!-- agent-setups -->

For any other MCP client, add a stdio server named `skill-studio` with command `npx` and arguments `-y skill-studio@latest mcp`.

## Verify the connection

Restart the client and look for Skill Studio in its MCP server list. Ask it to call `diagnose` and show the issues it found. The MCP handshake reports the installed version. Read `data.issues` even when the tool call succeeds.

If the client shows the entry but the call fails, see [Troubleshooting](/docs/troubleshooting/). To undo setup, remove the `skill-studio` entry from the same client or config file and restart. Your skills stay in place.
