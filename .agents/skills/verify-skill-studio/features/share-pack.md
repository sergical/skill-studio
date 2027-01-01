# Share an installed pack

## Features

Copy the command for a teammate to install the same selected skills at the same ref in their current project, including when the sender installed them globally. A dotagents plugin shares its plugin name. An npm pack shares the package install and skills sync commands.

## How to get to it (user POV)

Open Packs, point at a row or focus its actions, and choose **Copy install command**. From the CLI run `skill-studio pack show SOURCE`. Use MCP `packs` with `source` and `detail: "full"`.

## Driving it with control-skill-studio

Install two skills from the fixture and run `cli -- pack show "$url" --detail full` and `mcp packs '{"source":"…","detail":"full"}'`. Compare the install lines and replay the command in an empty teammate project. Check the project lock for the two names, source and ref. A pack installed from a tag must share that tag.

## Gotchas

The ordinary pack list omits the command. A plugin installed by an agent has the agent’s own update action. An install URL with embedded credentials is shared without those credentials.

The command includes only skills the installer still manages. A pack containing only local forks has no shared install command.
