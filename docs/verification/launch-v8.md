# Skill Studio launch video, v7 to v8

The v7 export runs 44.8 seconds. The v8 export runs 53.9 seconds. The opening shows the problem immediately and spends 12.9 seconds on four captions, compared with 11.4 seconds on five in v7. The numerical comparison now appears once, after the cleanup.

## Scene checks

All 17 desktop stills come from one run of the [desktop capture](../../packages/marketing/scripts/capture-launch.mjs) against [the December 2 build](https://github.com/sergical/skill-studio/commit/37f04f9b1326a7ab1865718ff4978daec0b7ed18). The first-run requirements screen is outside the cut. The six agents also match the [homepage list at capture](https://github.com/sergical/skill-studio/blob/37f04f9b1326a7ab1865718ff4978daec0b7ed18/packages/marketing/src/home/FaqSection.tsx). Counts in the film describe the launch fixture. The film uses no homepage benchmark result.

| v8 time   | Screen                                 | What changed and what the viewer sees                                                                                                                                                                                                                     |
| --------- | -------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0:00–0:13 | Folder windows and install terminal    | The opening drops the listing statistic. Folder names and the 79-skill pack come from the fixture. The install conversation is illustrative and uses the real tool's output format.                                                                       |
| 0:13–0:17 | Title, Home, CLI, MCP                  | The title now says “Skill folders on this Mac.” The CLI shows three broken links from a real diagnosis. The MCP library returns 510 skills, 114 used, for 396 unused.                                                                                     |
| 0:17–0:24 | Home and the release-notes detail      | Home shows four broken skills. The close-up keeps the Locations heading, the menu's Relink command, and the repaired row in frame.                                                                                                                        |
| 0:24–0:30 | Packs, remove plan, result             | The refreshed screen includes Copy install command and Move to fork. The close-up brings the pack name, 79-skill count, and Remove button together. The real dialog reports 79 removed.                                                                   |
| 0:30–0:37 | Home, filtered Skills, selection, Undo | The current Skills scope line appears. After removing the pack, Home reports 317 unused. The desktop harness selects and parks all 317, and the pointer clears the Undo toast.                                                                            |
| 0:37–0:44 | Agents listing before and after        | The current Agents scope line appears. Claude Code showed 165 descriptions among 427 skills before cleanup and all 80 remaining descriptions afterward.                                                                                                   |
| 0:44–0:50 | MCP and six agent icons                | The released MCP server restored a11y-audit from a parked folder. The prompt and confirmation paraphrase the operation. A bulk request hit a skill with no eligible folder in the on-disk fixture, so this scene shows the individually verified restore. |
| 0:50–0:54 | End card                               | App, CLI and MCP stay together. Four extra bars of the existing track put the final musical hit on the website.                                                                                                                                           |

The [fact sheet](../../packages/marketing/src/launch/FACTS.md) gives the sources and the differences between the desktop harness and the released tools.

## Caption timing

![Caption hold times in v7 and v8, in seconds](./launch-v8-timing.png)

Seconds run from the first word appearing until the caption or its scene begins to exit, whichever comes first, rounded to a tenth. The guide allows 1 second plus 0.3 seconds per word and another 0.5 seconds for either side of the listing comparison. The website gets 1.5 seconds. The product name also stays visible on the end card.

| Beat                  | v7 caption                                        | v7 hold | v8 caption                                     | v8 hold | v8 guide |
| --------------------- | ------------------------------------------------- | ------: | ---------------------------------------------- | ------: | -------: |
| Hook                  | You probably have too many skills.                |     1.8 | You probably have too many skills.             |     2.7 |      2.8 |
| Forgotten skills      | The ones you installed last year and forgot.      |     1.8 | The ones you installed and forgot.             |     2.7 |      2.8 |
| Agent install         | The ones that snuck in when your agent ran npx.   |     2.7 | The ones your agent snuck in with npx.         |     3.7 |      3.4 |
| Broken skills         | The ones that aren't up to spec.                  |     1.8 | The ones that are broken.                      |     2.7 |      2.5 |
| Initial listing count | Claude Code sees 427. 262 lose their description. |     2.3 | Moved to the listing comparison                |       — |        — |
| Product name          | Skill Studio                                      |     0.6 | Skill Studio                                   |     1.1 |      1.6 |
| Mac folders           | Every skill on your Mac.                          |     3.0 | Skill folders on this Mac.                     |     2.9 |      2.5 |
| App, CLI and MCP      | For you and your agents.                          |     2.5 | For you and your agents.                       |     2.7 |      2.5 |
| Four broken skills    | Home names the 4 broken skills.                   |     2.3 | Home names the 4 broken skills.                |     2.8 |      2.8 |
| Relink action         | Relink one.                                       |     1.4 | Relink one.                                    |     1.9 |      1.6 |
| Relink result         | Fixed. The link works again.                      |     1.7 | Fixed. release-notes loads again.              |     2.1 |      2.2 |
| Pack source           | 79 came from that one npx command.                |     3.3 | 79 came from that one npx command.             |     3.3 |      3.1 |
| Removal result        | Remove the pack: 79 skills gone.                  |     2.1 | 79 skills gone.                                |     2.6 |      1.9 |
| Park selection        | 317 more, unused for 30 days. Park them.          |     3.4 | 317 more, unused for 30 days. Park them.       |     3.9 |      3.4 |
| Park result           | Parked. Undo brings them back.                    |     2.1 | Hidden from agents. Undo any time.             |     2.6 |      2.8 |
| Listing before        | Before: 165 of 427 described.                     |     1.8 | Claude Code saw 165 of 427 descriptions.       |     3.8 |      3.6 |
| Listing after         | Now: 80 of 80.                                    |     1.8 | Now it sees all 80.                            |     2.7 |      3.0 |
| Agent request         | Or ask your agent to clean up.                    |     2.0 | Your agent can bring one back.                 |     3.0 |      2.8 |
| Six agent icons       | In every agent you use.                           |     1.7 | In any of these 6 agents.                      |     2.6 |      2.8 |
| End card              | Free and open source. App, CLI and MCP server.    |     4.7 | Free and open source. App, CLI and MCP server. |     4.2 |      3.7 |
| Website               | useskillstudio.com (URL)                          |     2.8 | useskillstudio.com (URL)                       |     2.8 |      1.5 |
