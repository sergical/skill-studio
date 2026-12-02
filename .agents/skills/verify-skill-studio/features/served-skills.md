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

## Browse and approve a load in pi

For a new recording, use a disposable verify home, an empty project, pi
1.5.2 and `@jangmanj/pi-mcp-ext@0.2.0`. Start the catalog fixture, then set
`mcpServers.fixture.url` in the verify home's `.pi/agent/mcp.json` to its
printed loopback URL. Point `HOME`, `PI_CODING_AGENT_DIR` and pi's
`--session-dir` into that home. Use a local model that supports tool calls.

1. Start pi with the extension and `mcp_skills` enabled. Ask it to list
   skills from `fixture`. The wire log should show discovery and two list
   requests.
2. In that session ask pi to load `catalog://fixture/served-check/SKILL.md`
   and follow the skill's instruction. Check the named server and URI in
   the approval dialog, then approve. The fixture should receive one
   `resources/read` and pi should answer “fixture loaded”.
3. Run `python3 .agents/skills/verify-skill-studio/scripts/check_pi_served_skill.py
   --check <session.jsonl>` on the recording of these two turns. Keep the raw recording in the verify run's evidence
   folder before cleanup. The [recording notes](../../../../docs/verification/pi-served-skill.md)
   show how to replay the sanitized example.
