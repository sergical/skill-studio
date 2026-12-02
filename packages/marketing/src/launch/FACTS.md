# Launch and team-pack videos: fact sheet

Every on-screen claim in `LaunchVideo.tsx`, `PackAuthorVideo.tsx` and
`TeamPackVideo.tsx`, with its source. Numbers come from the capture fixtures
(`capture/launch-fixture.ts`, `capture/team-fixture.ts`), which drive the real
desktop UI through the dev harness. People, the company "Acme" and the pack
`acme/team-skills` are fictional.

Recapture after a UI change: start the desktop Vite server (see
`capture/README.md`), then `node scripts/capture-launch.mjs` from this package.
That runs the launch flow. The team flows drive the Packs page as it was before
#691 and no longer run, so the team videos still show the older app.

## Launch video (LaunchX)

The idea is "You probably have too many skills." The script follows the Human
Action Model from the `copywriting` skill (coreyhaines31/marketingskills):
current discomfort, better vision, path to action. Every pain in the first 12
seconds has a matching screen later.

Release: the v8 stills are `main` at `f68e7578` (2026-12-01), after v0.4.2. Two
lines on them are not in v0.4.2: the scope line under the Skills title ("Skill
folders on this Mac. Skills that MCP servers serve are not shown.") and the one
at the top of Agents ("Estimated from skill folders and recorded sessions on
this Mac. ..."), both from #825. They ship in the next release.

The launch fixture leaves out `release-notes-draft`, a harness skill added in
#823 for one e2e test of Fix (`E2E_ONLY` in `capture/launch-fixture.ts`). With
it, Home shows a fourth warning and the park leaves one name-only skill ("79 of
80"), neither of which any scene shows.

Pacing: each caption holds about 1 s plus 0.3 s a word, longer for a number.
v8 is 53.3 s; the music is the v7 track with groove bars 4 to 7 played twice
(`CREDITS.md`), so the final hit still lands on the URL.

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

| Claim                                                                                                                                                                                    | Source                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         | Status                                    |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------- |
| "You probably have too many skills."                                                                                                                                                     | The fixture mirrors the author's own Mac on 2026-11-17: Skill Studio MCP `library` counted 512 skills, 116 used in 30 days (559 and 166 on 2026-12-01). Skill names and sources are fictional                                                                                                                                                                                                                                                                                                                                                                                  | Checked                                   |
| The wall of folder windows                                                                                                                                                               | `capture/public/launch/estate.json`, written by the capture script from the same fixture as the app stills: 16 folders, 1,519 folders and links                                                                                                                                                                                                                                                                                                                                                                                                                                | Checked                                   |
| "The ones you installed and forgot."                                                                                                                                                     | `estate.json`: rows added in 2025 with no recorded use                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         | Checked                                   |
| "The ones your agent snuck in with npx." and the terminal `npx skills add skillhub/cloud -g --all` then "Installed 79 skills"                                                            | `npx skills add --all` is "Shorthand for --skill '_' --agent '_' -y". `npx skills` 1.9.1 ends such a run with "Installed N skills" after "Installing to all 79 agents" (run on 2026-12-01 in a throwaway home). The agent session is illustrative, not a recording. The pack and its 79 skills are in the fixture, placed as that command places them, and none of them was ever used                                                                                                                                                                                          | Checked (illustrative)                    |
| "The ones that are broken."                                                                                                                                                              | Home: 4 broken (three links that point nowhere, one SKILL.md with no description an agent can read) and 3 warnings (one SKILL.md with no name)                                                                                                                                                                                                                                                                                                                                                                                                                                 | Checked                                   |
| "Every skill on your Mac."                                                                                                                                                               | Home and Skills (`launch-home`): 512 skills                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    | Checked                                   |
| "For you and your agents." with the App, CLI and MCP server panels                                                                                                                       | The app (`launch-home`). The CLI panel is the first line `skill-studio listing` prints in 0.4.1 (`apps/cli/src/output.rs`), filled from Claude Code's row of the listing the Agents page shows, which the capture writes to `estate.json` (`claudeListing`): budget 30000, full listing 68372 characters, described 165, name only 262. The MCP panel names Home's three "Link points nowhere" rows, which are the three `broken_link` errors MCP `diagnose` returned in the real run below; the question ("which links are broken?") and the agent's wording are illustrative | Checked (CLI and MCP output illustrative) |
| "Home names the 4 broken skills."                                                                                                                                                        | Home's lead card lists api-contract-diff, load-test-plan, release-notes and commit-message-lint with their reason (`launch-home`)                                                                                                                                                                                                                                                                                                                                                                                                                                              | Checked                                   |
| "Relink one." / "Fixed. The link works."                                                                                                                                                 | release-notes page: "Claude Code does not load it in agent-studio: its link is broken." (`launch-skill`) → Locations → Claude Code → More actions → "Relink to the folder" (`launch-fix-menu`) → no warning and no "Broken link" (`launch-fixed`)                                                                                                                                                                                                                                                                                                                              | Checked                                   |
| "79 came from that one npx command."                                                                                                                                                     | Packs lists each source with its skill count: "skillhub/cloud · 79 skills" (`launch-packs`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    | Checked                                   |
| "Remove the pack: 79 skills gone."                                                                                                                                                       | Packs → Remove → "Remove skillhub/cloud? 79 to remove" → "Remove 79 skills" → "Done. 79 removed" (`launch-pack-remove-plan`, `launch-pack-removed`); after Close, Packs has no skillhub/cloud and the sidebar shows Skills 433 (`launch-packs-after`)                                                                                                                                                                                                                                                                                                                          | Checked                                   |
| "317 more, unused for 30 days. Park them."                                                                                                                                               | Home after the removal: "317 unused" (`park-home-before`); a click opens Skills filtered to "Not used in 30 days", 317 skills (`park-unused`). A click on the first row's checkbox, then a Shift-click on the last row's, selects the range (`park-first-checked`, `park-scrolled`, `park-selected`: "317 selected · Park 317"). The desktop parks each selected skill in turn, with no batch limit (`run_batch` in `apps/desktop/src-tauri/src/skills/skill_park.rs`)                                                                                                         | Checked                                   |
| "Hidden from agents. Undo any time."                                                                                                                                                     | Toast "Parked 317 skills · Undo" (`park-done`); the sidebar shows Skills 116, Parked 317. A park moves the skill's folders under `~/.agents/skills-parked/`, which no agent reads (`docs/agent-skill-conventions.md`)                                                                                                                                                                                                                                                                                                                                                          | Checked                                   |
| "Claude Code sees 165 of 427 descriptions." / "Now it sees all 80."                                                                                                                      | Agents → What Claude Code sees, before (`launch-listing`: "165 of 427 skills keep a description") and after the park (`park-listing`: "80 of 80 skills keep a description"); Home → Agents after the park: "Claude Code 80 in skill list" (`park-home`)                                                                                                                                                                                                                                                                                                                        | Checked                                   |
| "Or ask your agent to clean up." and the transcript: "park the skills I haven't used in 30 days" → `skill-studio · park 100 + 100 + 100 + 17` → "Parked 317. Undo any time with unpark." | MCP tools `park` and `unpark`. The server parks at most 100 skills a call (`MAX_BATCH_ITEMS` in `crates/skill-studio-core/src/ops.rs`), so 317 takes four calls. A park is undone with `unpark`: `restore_event` refuses a park ("Use unpark to turn it on."). Illustrative agent turn, not a recording                                                                                                                                                                                                                                                                        | Checked (illustrative)                    |
| "In any of these 6 agents." and the six agent icons                                                                                                                                      | The agents Skill Studio supports, from `register_agents!`: Claude Code, Codex, Cursor, OpenCode, pi, Grok Build. Home's "Connect the MCP server" adds the server to each of them (`apps/desktop/src-tauri/src/skills/skill_mcp_connect.rs`). Icons from `apps/desktop/src/components/ui/HarnessIcon.tsx`                                                                                                                                                                                                                                                                       | Checked                                   |
| "Free and open source. App, CLI and MCP server."                                                                                                                                         | `site-links.ts` TRUST_LINE; the app, `apps/cli` and `apps/mcp` ship from this repo, and the CLI is on npm as `skill-studio`                                                                                                                                                                                                                                                                                                                                                                                                                                                    | Checked                                   |

### Real CLI and MCP run on the launch Mac

On 2026-12-01 the launch fixture was written to disk in a throwaway HOME (every
copy as a folder or link with its SKILL.md) and the released CLI and MCP server
ran against it: `npx -y skill-studio@0.4.2 listing`, `diagnose`, and `mcp` over
stdio with `tools/call diagnose`. Claude Code's 1M-token window came from the
home's own `~/.claude/settings.json` (`"model": "opus[1m]"`), so the budget is
the same 30,000 characters.

|                        | Real CLI and MCP                                                                                                          | Dev harness (the stills)                         |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------ |
| `listing`, Claude Code | "budget 30000 characters, full listing 68838 characters. Described 163, truncated 0, name only 264, omitted 0, hidden 0." | full listing 68372, described 165, name only 262 |
| `diagnose`             | 3 `broken_link` errors (api-contract-diff, load-test-plan, release-notes) and 3 spec warnings                             | Home: 4 broken, 3 warnings                       |

The CLI panel keeps the harness numbers in the real line's format, so it agrees
with the Agents page later in the video. The real core ranks descriptions by
Claude Code's own usage record (`skillUsage`) and counts a separator between
lines; the harness mock (`apps/desktop/src/dev/harness/mock-listing.ts`) fills
them in fixture order, which moves 2 skills. Home calls a SKILL.md with no
description "broken"; core `diagnose` calls it a warning. Not reproduced: three
disabled copies (the fixture gives them no folder) and per-agent usage.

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

| Claim                                                                                    | Source                                                                                                                                            | Status                                                               |
| ---------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| A git repo with `skills/<name>/SKILL.md` folders is a pack                               | `npx skills` 1.8.1 reads that layout; verified in the "Skill Packs and Upstream Updates" thread                                                   | Checked                                                              |
| "Private is fine. Each person signs in with their own GitHub account. No shared tokens." | `docs/flows.md`: one `git ls-remote` and one shallow clone per git pack with the user's own git credentials; private-repo test in the same thread | Checked                                                              |
| Packs → paste → Add pack → plan → "Add 8 skills" → "Installed 8 skills"                  | `team-*` captures; `apps/desktop/e2e/packs.e2e.ts`                                                                                                | Checked, **not released**                                            |
| "Later, they click Check upstream." / "2 behind, 1 new" / "Add 1 new"                    | `later-packs-checked`; `pack_list --remote` finds changed and new upstream skills                                                                 | Checked, **not released**                                            |
| "Jo's edited skill is skipped. Her edits stay."                                          | Update plan skips skills with local edits (`pack_update_dry_run_plans_clean_skills_and_skips_edited_ones`)                                        | Checked                                                              |
| Skills reach the coworker's agents                                                       | Packs → Add pack installs for the same agents as the Add Skill sheet, Claude Code included (#672, merged 2026-11-17)                              | Checked, **not released**: ship after the release that includes #672 |
| "Node.js 18 or later. Skill Studio runs npx skills."                                     | `pack_action.rs` installs with `npx skills add`; `npx skills` needs Node 18+ (`AGENTS.md`)                                                        | Checked                                                              |
| "Or let it pick the right skill on its own."                                             | Team skills use invocation "both" (you or the model)                                                                                              | Checked                                                              |
| Chat lines from Maya, Sam, Leo, Jo                                                       | Fictional, illustrative                                                                                                                           | n/a                                                                  |
