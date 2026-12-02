# Launch and team-pack videos: fact sheet

Every on-screen claim in `LaunchVideo.tsx`, `PackAuthorVideo.tsx` and
`TeamPackVideo.tsx`, with its source. Numbers come from the capture fixtures
(`capture/launch-fixture.ts`, `capture/team-fixture.ts`), which drive the real
desktop UI through the dev harness. People, the company "Acme" and the pack
`acme/team-skills` are fictional.

Recapture after a UI change: start the desktop Vite server (see
`capture/README.md`), then `node scripts/capture-launch.mjs` from this package.
That runs the launch flow. Pass `teamFirst` for the first install and `teamLater`
for the update and the new upstream skill.

## Launch video (LaunchX)

The idea is "You probably have too many skills." The script follows the Human
Action Model from the `copywriting` skill (coreyhaines31/marketingskills):
current discomfort, better vision, path to action. Every pain in the first 11
seconds has a matching screen later.

Release: the stills are the app at v0.4.2 (`e1d51111`), captured again after
that commit with no pixel changed. v0.4.2 is the first release with the Home
lead card and the Agents page shown here; on 2026-12-01 at 14:30 its GitHub
release was not yet published. Post the video after it is.

The app scenes are one capture session (`node scripts/capture-launch.mjs`), in
the order a user would work: fix a broken link, remove the npx pack, park what
is left unused. Each screen shows the result of the step before it. Every number
in a caption is read from the captured screen that shows it (`countIn` in
`launch-engine.tsx` reads `shots.json`; the CLI line reads the listing the
capture saves in `estate.json`), so a
recapture that changes a number changes the caption, and one that loses a label
fails the render.

The launch fixture uses Claude Code's default skill list budget (1% of the
context window). The harness estimates it as 1,000,000 tokens at 3 characters per
token, so 30,000 characters. The core uses the same numbers for a 1M-token
model such as Claude Fable 5.2 (measured with Skill Studio's `listing` on
2026-12-01). The fixture's descriptions have a median of 143 characters. The six
real packs measured below have a median of 196, so the fixture errs toward more
skills keeping their description.

The harness has no shortened Codex tier, so `capture/main.tsx` marks Codex's
listed skills as shortened, which is what Codex does with this many skills (on
the author's Mac, 559 skills are cut to about 57 characters each). The fixture
does not compute its own cut length. Home's Codex row ("511 in skill list, 2 name
only") counts only the two skills that have no description. The skill page shows
a Codex length, so the camera frames that page on Locations and the length never
appears on screen.

The fixture puts each agent's global copies in the folder Skill Studio registers
for it (`register_agents!` in `crates/skill-studio-core/src/harness/registration.rs`):
`~/.config/opencode/skills` for OpenCode and `~/.pi/agent/skills` for pi. The npx
pack sits where `npx skills add -g --all` (1.9.1) puts it: in the shared
`~/.agents/skills`, which Codex, Cursor, OpenCode and pi read, with links in
Claude Code's and Grok Build's own folders.

| Claim                                                                                                                                                                                    | Source                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | Status                                    |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------- |
| "You probably have too many skills."                                                                                                                                                     | The fixture mirrors the author's own Mac on 2026-11-17: Skill Studio MCP `library` counted 512 skills, 116 used in 30 days (559 and 166 on 2026-12-01). Skill names and sources are fictional                                                                                                                                                                                                                                                                          | Checked                                   |
| The wall of folder windows                                                                                                                                                               | `capture/public/launch/estate.json`, written by the capture script from the same fixture as the app stills: 16 folders, 1,519 folders and links                                                                                                                                                                                                                                                                                                                        | Checked                                   |
| "The ones you installed last year and forgot."                                                                                                                                           | `estate.json`: rows added in 2025 with no recorded use                                                                                                                                                                                                                                                                                                                                                                                                                 | Checked                                   |
| "The ones that snuck in when your agent ran npx." and the terminal `npx skills add skillhub/cloud -g --all` then "Installed 79 skills"                                                   | `npx skills add --all` is "Shorthand for --skill '_' --agent '_' -y". `npx skills` 1.9.1 ends such a run with "Installed N skills" after "Installing to all 79 agents" (run on 2026-12-01 in a throwaway home). The agent session is illustrative, not a recording. The pack and its 79 skills are in the fixture, placed as that command places them, and none of them was ever used                                                                                  | Checked (illustrative)                    |
| "The ones that aren't up to spec."                                                                                                                                                       | Home: 4 broken (three links that point nowhere, one SKILL.md with no description an agent can read) and 3 warnings (one SKILL.md with no name)                                                                                                                                                                                                                                                                                                                         | Checked                                   |
| "Claude Code sees 427. 262 lose their description."                                                                                                                                      | Home → Agents: "Claude Code 427 in skill list, 262 name only" (`launch-home`). Agents → What Claude Code sees: "165 of 427 skills keep a description", Name only 262, budget 30,000 characters, 1% of context (Default) (`launch-listing`)                                                                                                                                                                                                                             | Checked                                   |
| "Every skill on your Mac."                                                                                                                                                               | Home and Skills (`launch-home`): 512 skills                                                                                                                                                                                                                                                                                                                                                                                                                            | Checked                                   |
| "For you and your agents." with the App, CLI and MCP server panels                                                                                                                       | The app (`launch-home`). The CLI panel is the first line `skill-studio listing` prints in 0.4.1 (`apps/cli/src/output.rs`), filled from Claude Code's row of the listing the Agents page shows, which the capture writes to `estate.json` (`claudeListing`): budget 30000, full listing 68372 characters, described 165, name only 262. The MCP server has a `diagnose` tool; the agent turn in that panel is illustrative                                             | Checked (CLI and MCP output illustrative) |
| "Home names the 4 broken skills."                                                                                                                                                        | Home's lead card lists api-contract-diff, load-test-plan, release-notes and commit-message-lint with their reason (`launch-home`)                                                                                                                                                                                                                                                                                                                                      | Checked                                   |
| "Relink one." / "Fixed. The link works again."                                                                                                                                           | release-notes page: "Claude Code does not load it in agent-studio: its link is broken." (`launch-skill`) → Locations → Claude Code → More actions → "Relink to the folder" (`launch-fix-menu`) → no warning and no "Broken link" (`launch-fixed`)                                                                                                                                                                                                                      | Checked                                   |
| "79 came from that one npx command."                                                                                                                                                     | Packs lists each source with its skill count: "skillhub/cloud · 79 skills" (`launch-packs`)                                                                                                                                                                                                                                                                                                                                                                            | Checked                                   |
| "Remove the pack: 79 skills gone."                                                                                                                                                       | Packs → Remove → "Remove skillhub/cloud? 79 to remove" → "Remove 79 skills" → "Done. 79 removed" (`launch-pack-remove-plan`, `launch-pack-removed`); after Close, Packs has no skillhub/cloud and the sidebar shows Skills 433 (`launch-packs-after`)                                                                                                                                                                                                                  | Checked                                   |
| "317 more, unused for 30 days. Park them."                                                                                                                                               | Home after the removal: "317 unused" (`park-home-before`); a click opens Skills filtered to "Not used in 30 days", 317 skills (`park-unused`). A click on the first row's checkbox, then a Shift-click on the last row's, selects the range (`park-first-checked`, `park-scrolled`, `park-selected`: "317 selected · Park 317"). The desktop parks each selected skill in turn, with no batch limit (`run_batch` in `apps/desktop/src-tauri/src/skills/skill_park.rs`) | Checked                                   |
| "Parked. Undo brings them back."                                                                                                                                                         | Toast "Parked 317 skills · Undo" (`park-done`); the sidebar shows Skills 116, Parked 317. A park moves the skill's folders under `~/.agents/skills-parked/`, which no agent reads (`docs/agent-skill-conventions.md`)                                                                                                                                                                                                                                                  | Checked                                   |
| "Before: 165 of 427 described." / "Now: 80 of 80."                                                                                                                                       | Agents → What Claude Code sees, before (`launch-listing`: "165 of 427 skills keep a description") and after the park (`park-listing`: "80 of 80 skills keep a description"); Home → Agents after the park: "Claude Code 80 in skill list" (`park-home`)                                                                                                                                                                                                                | Checked                                   |
| "Or ask your agent to clean up." and the transcript: "park the skills I haven't used in 30 days" → `skill-studio · park 100 + 100 + 100 + 17` → "Parked 317. Undo any time with unpark." | MCP tools `park` and `unpark`. The server parks at most 100 skills a call (`MAX_BATCH_ITEMS` in `crates/skill-studio-core/src/ops.rs`), so 317 takes four calls. A park is undone with `unpark`: `restore_event` refuses a park ("Use unpark to turn it on."). Illustrative agent turn, not a recording                                                                                                                                                                | Checked (illustrative)                    |
| "In every agent you use." and the six agent icons                                                                                                                                        | The agents Skill Studio supports, from `register_agents!`: Claude Code, Codex, Cursor, OpenCode, pi, Grok Build. Home's "Connect the MCP server" adds the server to each of them (`apps/desktop/src-tauri/src/skills/skill_mcp_connect.rs`). Icons from `apps/desktop/src/components/ui/HarnessIcon.tsx`                                                                                                                                                               | Checked                                   |
| "Free and open source. App, CLI and MCP server."                                                                                                                                         | `site-links.ts` TRUST_LINE; the app, `apps/cli` and `apps/mcp` ship from this repo, and the CLI is on npm as `skill-studio`                                                                                                                                                                                                                                                                                                                                            | Checked                                   |

### Measured: six popular packs on a fresh Mac

Run on 2026-12-01 in a throwaway HOME, with `npx skills` 1.9.1 and
`npx skill-studio@0.4.1`, never in the owner's home. Each pack went in with
`npx skills add <repo> -g --all`, the command an agent runs.

| Pack                     | Skills |
| ------------------------ | ------ |
| backnotprop/pstack       | 59     |
| mattpocock/skills        | 38     |
| anthropics/skills        | 20     |
| obra/superpowers         | 15     |
| vercel-labs/agent-skills | 9      |
| pbakaus/impeccable       | 1      |
| Total                    | 142    |

`skill-studio listing`, per agent:

| Agent                                                                  | Budget            | Full description | Shortened | Name only | Hidden |
| ---------------------------------------------------------------------- | ----------------- | ---------------- | --------- | --------- | ------ |
| Claude Code, 200k-token window (the default when the model is unknown) | 8,000 characters  | 20               | 0         | 41        | 81     |
| Claude Code, 1M-token window                                           | 40,000 characters | 61               | 0         | 0         | 81     |
| Codex (no context window known)                                        | 8,000 characters  | 2                | 60        | 0         | 80     |
| OpenCode, Grok Build                                                   | no known limit    | 142              | 0         | 0         | 0      |
| pi, Cursor                                                             | no known limit    | 61               | 0         | 0         | 81     |

Hidden skills are manual-only: their SKILL.md asks the agent not to pick them
by itself. The real descriptions average 233 characters (median 196). The
video does not use these numbers: Claude Code's result depends on the model's
context window, which a viewer cannot see.

## Pack author video (PackAuthor) and coworker video (TeamPack)

Both films use the same first installation. The second session starts weeks later with one local edit, two upstream revisions and one new upstream skill. The 15 stills come from the desktop running [the December 2 build](https://github.com/sergical/skill-studio/commit/812289b98b20788ee9ada8a257c9b45ad202a208) with the [coworker fixture](../../capture/team-fixture.ts). The fixture supplies the contents of the fictional GitHub repository and the desktop processes the selection, trust decision, install, and update.

| Claim                                                                                                                                                            | Source                                                                                                                                                                                                                                                        |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| One Git repository contains the team’s skills. Listing a private repository uses the coworker’s GitHub CLI sign-in. Installing uses their Git clone credentials. | The fixture defines eight skills with a name and description. Later, the upstream listing also includes customer-story. See [source access requirements](../../../../docs/capabilities.md).                                                                   |
| In Packs, “Add from a repo” opens the Add skill sheet.                                                                                                           | Captures `team-packs-before`, `team-source-empty` and `team-packs-typed` show the current button, empty Source field, and pasted `acme/team-skills`.                                                                                                          |
| The sheet lists eight selected skills. Coworkers review the install method, scope and destinations.                                                              | `team-packs-typed` shows the eight checked rows. `team-add-plan` shows skills.sh, Global, Universal, Claude Code and “Install 8 skills”. Both films read the count from that button.                                                                          |
| “Trust this repository?” appears on a first install from an unfamiliar publisher.                                                                                | `team-repo-trust` shows the source identity, the app’s explanation and “Trust repository and retry”. The capture clicks that control before installing.                                                                                                       |
| The team pack adds eight skills beside the coworker’s three personal skills.                                                                                     | `team-add-done` shows the “Added 8 skills” toast. `team-packs-after` lists the pack with eight skills. `team-skills-after` has eleven skills and includes brand-voice.                                                                                        |
| Check upstream finds two behind and one new. Local edits are skipped.                                                                                            | `later-packs-checked` shows the counts. `later-update-plan` lists seven to update and identifies brand-voice as skipped because of its local edits. After confirmation, `later-update-done` reports seven updated and one skipped. Both cuts show the result. |
| A new upstream skill can be added separately.                                                                                                                    | On `later-packs-new`, the “Add 1 new” action opens `later-add-new-plan` with customer-story. `later-add-new-done` shows the result.                                                                                                                           |
| Coworkers need Skill Studio on macOS 13+, Node.js and npx, a signed-in GitHub CLI to list private skills, and Git credentials to clone the repository.           | The [site requirements](../site-links.ts) and [desktop capability reference](../../../../docs/capabilities.md) give the OS and tooling requirements.                                                                                                          |
| The team chat, assistant reply, Git commands, names, and role examples describe the fictional Acme team.                                                         | Illustrations. The demonstrations of install, trust, and update use the running desktop harness.                                                                                                                                                              |
