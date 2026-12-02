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
current discomfort, better vision, path to action. Every pain in the opening
has a matching screen later.

The 17 desktop stills were captured on December 2, 2026, against
[main at the time of capture](https://github.com/sergical/skill-studio/commit/37f04f9b1326a7ab1865718ff4978daec0b7ed18).
The Skills and Agents scope lines and the new Packs controls appear after
v0.4.2. The video uses the desktop from main and the released v0.4.2 CLI and MCP server.

The launch fixture leaves out `release-notes-draft`, a harness skill added in
#823 for one e2e test of Fix (`E2E_ONLY` in `capture/launch-fixture.ts`). With
it, Home shows a fourth warning and the park leaves one name-only skill ("79 of
80"), neither of which any scene shows.

Pacing: each caption holds about 1 s plus 0.3 s a word, longer for a number.
The v8 picture runs 3,227 frames at 60 fps (53.8 s). The master and share MP4s
run 53.9 s including the audio tail. The v7 track repeats groove bars 4 to 7
([audio credits](./CREDITS.md)) so the final hit lands on the URL.

The app scenes are one capture session (`node scripts/capture-launch.mjs`), in
the order a user would work: fix a broken link, remove the npx pack, park what
is left unused. Each screen shows the result of the step before it. Every number
in a caption is read from the captured screen that shows it (`countIn` in
`launch-engine.tsx` reads `shots.json`; the CLI and MCP panels read the real
run's output in `real-run.json`, and the render stops if its unused count differs
from Home's), so a recapture that changes a number changes the caption, and one that loses a label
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

| Claim                                                                                                                         | Source                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | Status                 |
| ----------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------- |
| "You probably have too many skills."                                                                                          | The fixture mirrors the author's own Mac on 2026-11-17: Skill Studio MCP `library` counted 512 skills, 116 used in 30 days (559 and 166 on 2026-12-01). Skill names and sources are fictional                                                                                                                                                                                                                                                                                                                                                          | Checked                |
| The wall of folder windows                                                                                                    | `capture/public/launch/estate.json`, written by the capture script from the same fixture as the app stills: 16 folders, 1,519 folders and links                                                                                                                                                                                                                                                                                                                                                                                                        | Checked                |
| "The ones you installed and forgot."                                                                                          | `estate.json`: rows added in 2025 with no recorded use                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | Checked                |
| "The ones your agent snuck in with npx." and the terminal `npx skills add skillhub/cloud -g --all` then "Installed 79 skills" | `npx skills add --all` is "Shorthand for --skill '_' --agent '_' -y". `npx skills` 1.9.1 ends such a run with "Installed N skills" after "Installing to all 79 agents" (run on 2026-12-01 in a throwaway home). The agent session is illustrative, not a recording. The pack and its 79 skills are in the fixture, placed as that command places them, and none of them was ever used                                                                                                                                                                  | Checked (illustrative) |
| "The ones that are broken."                                                                                                   | Home: 4 broken (three links that point nowhere, one SKILL.md with no description an agent can read) and 3 warnings (one SKILL.md with no name)                                                                                                                                                                                                                                                                                                                                                                                                         | Checked                |
| "Skill folders on this Mac."                                                                                                  | Home and Skills (`launch-home`): 512 skills. Skills says "Skill folders on this Mac. Skills that MCP servers serve are not shown."                                                                                                                                                                                                                                                                                                                                                                                                                     | Checked                |
| "For you and your agents." with the App, CLI and MCP server panels                                                            | App: Home (`launch-home`). CLI: `skill-studio diagnose`, its three `[error] broken link` lines and the count of its warnings, as the released CLI printed them in the real run below (`capture/public/launch/real-run.json`, paths removed); the long lines wrap in the narrow panel. MCP: the `library` tool's answer in the same run, 510 skills and 114 used in 30 days, shown as "396 unused", the number Home shows; the render stops if the two differ. The question to the agent ("how many skills haven't I used in 30 days?") is illustrative | Checked                |
| "Home names the 4 broken skills."                                                                                             | Home's lead card lists api-contract-diff, load-test-plan, release-notes and commit-message-lint with their reason (`launch-home`)                                                                                                                                                                                                                                                                                                                                                                                                                      | Checked                |
| "Relink one." / "Fixed. release-notes loads again."                                                                           | release-notes page: "Claude Code does not load it in agent-studio: its link is broken." (`launch-skill`) → Locations → Claude Code → More actions → "Relink to the folder" (`launch-fix-menu`) → no warning and no "Broken link" (`launch-fixed`)                                                                                                                                                                                                                                                                                                      | Checked                |
| "79 came from that one npx command."                                                                                          | Packs lists each source with its skill count: "skillhub/cloud · 79 skills" (`launch-packs`)                                                                                                                                                                                                                                                                                                                                                                                                                                                            | Checked                |
| "79 skills gone."                                                                                                             | Packs → Remove → "Remove skillhub/cloud? 79 to remove" → "Remove 79 skills" → "Done. 79 removed" (`launch-pack-remove-plan`, `launch-pack-removed`); after Close, Packs has no skillhub/cloud and the sidebar shows Skills 433 (`launch-packs-after`)                                                                                                                                                                                                                                                                                                  | Checked                |
| "317 more, unused for 30 days. Park them."                                                                                    | Home after the removal: "317 unused" (`park-home-before`); a click opens Skills filtered to "Not used in 30 days", 317 skills (`park-unused`). A click on the first row's checkbox, then a Shift-click on the last row's, selects the range (`park-first-checked`, `park-scrolled`, `park-selected`: "317 selected · Park 317"). The desktop parks each selected skill in turn, with no batch limit (`run_batch` in `apps/desktop/src-tauri/src/skills/skill_park.rs`)                                                                                 | Checked                |
| "Hidden from agents. Undo any time."                                                                                          | Toast "Parked 317 skills · Undo" (`park-done`); the sidebar shows Skills 116, Parked 317. A park moves the skill's folders under `~/.agents/skills-parked/`, which no agent reads (`docs/agent-skill-conventions.md`)                                                                                                                                                                                                                                                                                                                                  | Checked                |
| "Claude Code saw 165 of 427 descriptions." / "Now it sees all 80."                                                            | Agents → What Claude Code sees, before (`launch-listing`: "165 of 427 skills keep a description") and after the park (`park-listing`: "80 of 80 skills keep a description"); Home → Agents after the park: "Claude Code 80 in skill list" (`park-home`)                                                                                                                                                                                                                                                                                                | Checked                |
| "Your agent can bring one back." The example asks for a11y-audit, calls `unpark` and reports it restored.                     | Released stdio MCP, December 2. After the pack removal, a fresh copy of the fixture recorded a successful `park` and `unpark` for a11y-audit. The rendered skill name comes from the returned restored path in `real-run.json`. The prompt and confirmation are written for the video.                                                                                                                                                                                                                                                                 | Checked                |
| "In any of these 6 agents." and the six agent icons                                                                           | The agents Skill Studio supports, from `register_agents!`: Claude Code, Codex, Cursor, OpenCode, pi, Grok Build. Home's "Connect the MCP server" adds the server to each of them (`apps/desktop/src-tauri/src/skills/skill_mcp_connect.rs`). Icons from `apps/desktop/src/components/ui/HarnessIcon.tsx`                                                                                                                                                                                                                                               | Checked                |
| "Free and open source. App, CLI and MCP server."                                                                              | `site-links.ts` TRUST_LINE; the app, `apps/cli` and `apps/mcp` ship from this repo, and the CLI is on npm as `skill-studio`                                                                                                                                                                                                                                                                                                                                                                                                                            | Checked                |

### Real CLI and MCP run on the launch Mac

On 2026-12-01 the launch fixture was written to disk in a throwaway HOME (every
copy as a folder or link with its SKILL.md) and the released CLI and MCP server
ran against it: `npx -y skill-studio@0.4.2 listing`, `diagnose`, `library`, and
`mcp` over stdio with `tools/call diagnose` and `tools/call library`. The video's
CLI and MCP panels read `capture/public/launch/real-run.json`, the trimmed output
of that run. The script that wrote the fixture to disk is not in the repo: rerun
it by hand after a fixture change. Claude Code's 1M-token window came from the
home's own `~/.claude/settings.json` (`"model": "opus[1m]"`), so the budget is
the same 30,000 characters.

|                        | Real CLI and MCP                                                                                                          | Dev harness (the stills)                         |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------ |
| `listing`, Claude Code | "budget 30000 characters, full listing 68838 characters. Described 163, truncated 0, name only 264, omitted 0, hidden 0." | full listing 68372, described 165, name only 262 |
| `diagnose`             | 3 `broken_link` errors (api-contract-diff, load-test-plan, release-notes) and 3 spec warnings                             | Home: 4 broken, 3 warnings                       |
| `library`              | 510 skills, 114 used in 30 days: 396 unused                                                                               | Home: 396 unused                                 |

The video shows no `listing` numbers from this run: they differ from the Agents
page by 2 skills, and the panel would contradict the payoff. The real core ranks descriptions by
Claude Code's own usage record (`skillUsage`) and counts a separator between
lines; the harness mock (`apps/desktop/src/dev/harness/mock-listing.ts`) fills
them in fixture order, which moves 2 skills. Home calls a SKILL.md with no
description "broken"; core `diagnose` calls it a warning. Not reproduced: three
disabled copies (the fixture gives them no folder) and per-agent usage, which is
why `library` counts 510 skills and 114 used where Home counts 512 and 116.

On December 2 the released MCP server also ran on a fresh fixture home with
the 79-skill pack omitted. A bulk park call stopped on changelog-formatter
because it had no eligible folder. A single-skill call parked a11y-audit.
Unpark returned `~/.agents/skills/a11y-audit`, and its SKILL.md existed there.
The desktop bulk-park totals come from the dev harness. The agent scene shows
the individually verified restore.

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
