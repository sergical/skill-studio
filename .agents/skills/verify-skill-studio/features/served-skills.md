# Read a served catalog

A person can list the names, descriptions and URIs advertised by one local MCP server.

## Sub-features

Discovery distinguishes an unsupported server from one returning an empty catalog.

## How to get to it (user POV)

In Settings, enter the server name and its loopback HTTP URL, then choose
**List skills**. The name and address last for this visit. To compare with the
CLI, run `served-skills --server fixture --url <url>`.

## Driving it with control-skill-studio

Start the [catalog fixture](../scripts/served_skills_fixture.py) with Python 3.
Use the printed URL with `control-skill-studio cli -- served-skills --server fixture --url <url>`.
The output lists two entries, and the fixture logs discovery and two list requests.
Replace the final `/mcp` with `/empty` or `/unsupported` to check the other
successful outcomes. Stop the fixture and repeat to see the connection error.

In a disposable desktop instance, open Settings before clicking anything and
check the fixture has logged zero requests. Submit its name and URL and compare
the two visible names and descriptions with the CLI. Stop the fixture, submit
again, and check the stale entries disappear and **Try again** is available.

## Gotchas

The verification wrapper records zero npx calls on each request. Opaque catalog
URIs identify rows, and nothing reads skill bodies during listing.
