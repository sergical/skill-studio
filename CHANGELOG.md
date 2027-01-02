# Changelog

All notable changes to Skill Studio are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## Unreleased

### Added

- See if a skill still helps on each model. `skill-studio eval <skill> --prepare <folder> --model opus,sonnet --max-cost-usd 5` prints the exact Claude Code commands, a rough cost and the cap. After you run them, `skill-studio eval --save <folder>` keeps the scores with and without the skill, and `skill-studio show <skill>`, the skill’s page in the app and the MCP tool `skill` list the newest per model. Skill Studio starts no model runs and keeps no prompts or answers.
- See which skills your agents loaded before confirmed pull requests and Git pushes in the last seven days: `skill-studio sessions --actions --days 7`, MCP `usage` with `actions: true` and `days: 7`, or **Check local sessions** in the app, on an agent's **What it used** tab and on a skill's page. It reads local Claude Code and Codex history without contacting GitHub.
- The MCP server offers agents a short guide to its main jobs: tidy up, turn a skill off for one agent, fix, undo, install a pack and see what changed. Claude Code lists it as `/skill-studio:skill-studio`; an agent reads it only when it needs it.
- A fork remembers where it came from in its own folder, in a small `.skill-upstream.json` file. Copy the folder to another computer, for example with your dotfiles, and the skill is a fork there too, with its updates.
- A skill you wrote or copied can take updates from any GitHub repo, also when it has another name there: `skill-studio fork my-review --from owner/repo/skills/code-review`. Your text stays as it is, and later changes there arrive with `fork pull`. Agents run the same command.
- When chezmoi manages a fork, pulling its updates says what to change in your dotfiles, so the next `chezmoi apply` does not put the old text back. The app offers a prompt for your agent; `skill-studio fork pull` prints the commands.
- For a skill you have for every project, its page in the app and `skill-studio show` name each repo whose own settings turn it off for Claude Code or OpenCode, or on again, and the file that says so. A repo whose settings cannot be read is named as not known.
- Turn a skill off for one agent in one repo, and on again: in the app, with `--project-path <repo>` on `turn-off` and `turn-on`, and with `project_path` in MCP. A repo's own skill can go off for Claude Code, Codex, OpenCode and pi, a skill you have for every project for Claude Code and OpenCode. The skill's folder stays where it is. When Git tracks the settings file, Skill Studio asks first, because the change reaches everyone who uses the repo.
- Turn off one skill of a Codex plugin. Claude Code can only turn off a whole plugin, so there Skill Studio names the command that does it.
- After you turn a skill off or on, or undo that, the app, the CLI and MCP say whether sessions that are already open use the change, or what to do, such as typing `/reload` in pi. Open Codex terminal sessions take it up from the next message.
- Skill Studio keeps a list of sources reported for malware. Search leaves them out, and an add, an update, a restore or an un-fork from one stops before it downloads anything and says why. To go on anyway, use **Update anyway** on a skill's page `--allow-reported-source` with `add` and `update`, or `allow_reported_source` in MCP. Update all skips these skills, and the health check names the ones you already have.
- The health check warns when a skill needs another skill that an agent cannot find, and when a skill relies on a path that may not work on your computer, with the line to fix.
- Before you update a pack, the Packs page, the CLI and MCP name the skills that the update would let agents start on their own, or would stop them from starting.
- Pulling updates into a fork merges line by line. When you and the source changed the same lines, your skill stays as it is and a draft waits. **Copy prompt** in the app and the answer of `skill-studio fork pull` tell an agent how to finish it, and `--keep-mine` keeps your lines. Before, both versions went into the live `SKILL.md` between conflict markers, and agents lost the skill's name and description.
- To share a dotagents pack, preview and copy its repository, version, plugins and skill names from the Packs page.
- `skill-studio doctor` and the welcome screen say when Node.js is too old to add, update or remove skills.sh skills, and which version it needs.
- When macOS blocks Desktop, Documents or Downloads, Home and Skills name the folder and where to allow it. The macOS question says why Skill Studio asks.

### Changed

- Skills lists each skill once, under the worst of Broken, Warnings and Updates, so its counts add up and match Home. **Update all** still updates every skill that has an update, also those listed under Warnings, and its button says how many.
- On Skills, problems that say the same are folded into one line with their count, so the skills that need nothing are in reach below them. Each row gives its reason in a few words that fit the smallest window, the columns have names, and a skill's project stays visible there.
- Grok Build is one agent, `grok-build`, in the app, the CLI, MCP answers and the docs. It reads the skills folders of both its app and its terminal command, and the sessions of both count for it. `--agent cursor` and saved settings that say `cursor` mean `grok-build`. Turning off a shared skill says when the Grok Build app still loads it. "Open in editor" lists Grok Build.
- Telemetry includes anonymous usage counts: once a week, that Skill Studio was used and for about how many weeks, which of ten features were used and whether a person, a script or an agent used them, and which agents you have. There is no ID. If telemetry was on already, Skill Studio tells you before the first count. The Telemetry switch and `skill-studio telemetry off` turn all of it off, and the app also sends nothing when `DO_NOT_TRACK` or `CI` is set, as the CLI and MCP server do.
- Turning a skill off for one agent adds a line to that agent's settings, or, when you have the Grok Build app, parks a skill whose only copy is in Grok Build's own folder. It never splits the shared folder. A skill that only the Grok Build app loads is refused, because the app has no setting for one skill.
- Codex 0.176 and later lists every skill by name and path by default, without its description, and Skill Studio now says so. Lists, budgets, sessions and advice show those skills as "Name and path" instead of shortened or cut. Older Codex versions, and `omit_skill_descriptions = false` in Codex settings, still show descriptions.
- Forking a skill and pulling its upstream changes download all of the skill's files in one request instead of one request per file.
- `skill-studio status`, `show`, `usage`, `events`, `listing`, `extras`, `outdated`, `pack list` and `pack show` print the same short JSON as the MCP tools `overview`, `skill`, `usage`, `history`, `skill_lists`, `extras`, `check_updates` and `packs` with `--json`. Add `--detail full` for file paths, versions, copies and install commands. Scripts that read the old fields under `data` should use `--json=full`. In `usage`, `--agent` replaces `--harness`; in `events`, `--cursor` replaces `--after`.
- `skill-studio scan --json` prints the short list of the MCP `skills` tool and takes its filters: `--query`, `--unused`, `--agent`, `--source`, `--where`, `--status`, `--mode`, `--mismatches` and `--conflicts`. A script that reads every copy with its path and ID must use `--json=full`.
- `skill-studio park`, `unpark`, `turn-off`, `turn-on`, `invocation --manual|--auto`, `fix`, `split`, `review set|clear`, `undo` and `restore` print the same short JSON as the MCP tools with `--json`: what changed and one `undo` for all of it. They take several skills in one call and `--dry-run`, which shows the files that would change. Scripts that read the old fields should use `--json=full`. `fix my-skill` replaces `fix --skill my-skill`, and `turn-off --dry-run` replaces `turn-off --check`.
- `skill-studio add`, `update`, `remove`, `pack add`, `pack update`, `pack remove` and `pack export` print the same short JSON as the MCP tools `install`, `update`, `remove`, `remove_pack` and `export_pack` with `--json`, with one `undo` for the whole call. `add` and `remove` have `--dry-run`, and `remove` takes several skills. Scripts that read the old fields should use `--json=full`. `update` no longer takes `--skill`, `--method`, `--source`, `--source-dir` or `--ref-pin`: name the skill, and Skill Studio finds how it was installed.
- When a skill has several copies, `park`, `unpark`, `remove`, `split` and `preview-repair` take the one you mean with `--ref`: the short ref that `scan` and `show --json` print, or the copy's full ID. It replaces `--id` and `--deployment-id`.
- Every command takes skill names without a flag: `skill-studio scan my-skill`, `events my-skill`, `usage my-skill --compare`, `pack add owner/repo one two`. `--skill` is gone, `--harness` is `--agent` everywhere, and `enable`, `disable`, `history` and `add --global` no longer exist: use `unpark`, `park`, `events` and `add`.
- `skill-studio split` takes a skill name: `skill-studio split my-skill --agent claude-code --agent codex`.
- `remove` in the CLI and in MCP takes a name alone when the skill has one copy to remove. When it has several, the answer names their places, and you choose one with `--ref`, or with `where` in MCP. MCP `remove` takes up to 100 names or copy refs in `skills` instead of one `deployment_id`, previews the files with `dry_run: true`, and returns one `undo` handle.
- Use MCP `check_updates` with `skills: []` for every skill's status or pass a list of names to check just those skills. Both skip pack lookups.
- Use MCP `skills` with `conflicts: []` to compare every skill or pass a list of names to compare just those. Each folder appears once, grouped by identical content.
- The MCP server lists 23 tools instead of 51, so an agent has fewer to choose from, and what it reads when it connects is 42% shorter. Forks, pack source changes, links between skills, list predictions and interrupted changes are CLI commands: `skill-studio fork`, `pack`, `links`, `listing` and `recovery`. Start the server with `SKILL_STUDIO_MCP_DEV_TOOLS=1` to list the older tools again, such as `add`, `library`, `outdated` and `restore_event`.
- MCP `overview` gives a ready `park` call for extra copies that an agent reads twice, and `remove` points to it for a copy in one agent's own folder. MCP `skills` can list one place with `where`, such as `global` or `project:app`, counts how many matches were used, counts skills per source with `count_by: "source"`, and names the old, changed or extra copies when you filter by that status.
- MCP `skills` with `mismatches: true` shows which agents require a request and which can load a skill automatically, including parked and disabled copies. Use `status: "mode_mismatch"` for active readers.
- MCP `skill` and CLI `show` separate skills that need or run the named skill (`dependents`) from other mentions (`mentioned_by`), even when its folder is missing and only the installation record remains. Read both fields for all known incoming links.
- MCP `skill_lists` with full detail names hidden skills, explains why they are hidden and flags conflicting invocation settings. Both CLI and MCP usage comparisons distinguish hidden skills from those left out for lack of space.
- MCP `history` can check files before Undo with `check_drift: true`. Full detail shows event IDs, restore status and backup paths. Use `since: "1970-01-01"` for all dates.
- Ask MCP `skills` with `status: "review_due"` for overdue skills, review dates, session counts and gaps in the history.
- Outside comparison mode, MCP `usage` with `detail: "full"` shows how skills were triggered and any gaps in the history. Add `include_zero: true` for skills with zero uses.
- Use MCP `packs` to inspect installed packs offline. Add `source` and `detail: "full"` for a pack's install command and copies. To compare a pack with its source, call `check_updates` with `pack` set to the source or `"*"` for all packs.
- MCP `export_pack` replaces `pack_export`. It previews or copies selected skills into a new or empty folder, and `detail: "full"` gives a longer file list. To reverse an export, check for later edits and remove only the exported files.
- MCP `remove_pack` replaces `pack_remove` and takes the pack's source as `pack`. Preview the files with `dry_run: true`. One `undo` handle restores up to 100 removed skill copies per call.
- MCP `install` replaces `add` and `pack_add`. Preview one skill or a pack with `dry_run: true` to see the folders and agents that will read them. One `undo` handle reverses the whole install.
- MCP `set_review` replaces `review_set` and `review_clear`. Pass `skills` as a list and `date` as `"YYYY-MM-DD"`, or `"none"` to clear it.
- Removing a pack is quicker: it runs `npx skills` once for all its skills instead of once per skill. One `skill-studio undo` brings the whole pack back.
- Installing, updating and removing skills.sh skills starts about half a second sooner. The app and the MCP server download the `skills` tool from npm once and run that copy instead of starting `npx` each time. `SKILL_STUDIO_AUTO_UPDATE=0` stops the download; a copy that is already there is still used.
- In the app, a skill you remove leaves the list as soon as you confirm, and the work goes on behind the page. Removing several skills at once is one step instead of one per skill. A message says when it is done and offers Undo; a skill that could not be removed comes back, with the reason.
- Changes to many skills at once are much faster, in the app, the CLI and MCP. On a computer with 140 skills and 90 projects, MCP previews a park of 100 skills in 0.2 s instead of 4.8 s and unparks them in 1.1 s instead of 2.8 s. Undo of such a change is about 10 times faster, and Undo of most other changes takes 1.3 to 3 times less time.
- MCP answers sooner after its first call, because it reads only the skill folders that changed, and `check_updates` takes about half the time. `scan`, `status` and `show` are faster when you use pi in many folders: 0.08 s instead of 0.6 s with 48 of them.
- In the app, usage advice and the Packs page show sooner, most of all with a long OpenCode history. Updating a Claude Code plugin no longer waits for GitHub, and a skill's page gets its install count without downloading the skill.
- While an agent works, the app no longer writes its whole file of skill uses every few seconds. With a long history that was up to 6 GB an hour.
- Messages in the app use their full width for the text, and have their buttons on a row of their own.
- Skill Studio uses version 1.13.1 of the `skills` tool, up from 1.8.1. It fixes security problems in how downloads are unpacked. The tool refuses to update a skill from a public GitHub repo when skills.sh answers that the skill is a critical security risk; it does not ask when you turned its telemetry off. Adding a skills.sh skill by a pattern such as `core-*` is refused: name each skill. A skills.sh skill for Grok Build now goes in the shared `.agents/skills` folder, which Grok reads. Removing a skill no longer deletes a separate copy in the folder of an agent that reads the shared one, such as Grok Build; the copy stays on the skill's page.
- The grid of skills and agents on the Skills page is gone. It repeated the agents column of the list.

### Fixed

- One `skill-studio undo` takes back everything your last command changed, and the next one does it all again. After `pack add`, `update --all` and other commands that changed several skills, it took back one skill and left the rest. Each command now prints one short code for all it did, and MCP answers with one too; before, an update of 45 skills had a code of 1,214 characters. MCP `undo` needs no handle for this either. To take back only one skill, pass the code that `skill-studio events` shows for it to `skill-studio restore --event-id`.
- Undo gives a skill's folders the permissions they had. After Undo of a Remove, a split, a fork or an update, and after Park to another disk, a folder that only you could open was readable for other accounts on the same computer.
- Remove in the app's selection bar takes only the copies that the list shows, and names their folders first. With the list on one project, it also took the copy for every project and the copies in other projects.
- Undo of Park puts the agent’s link back, and Remove works, when `~/.claude` is a link into a dotfiles folder. Undo brought the skill back without its link before, and Remove was refused.
- After Undo of an update, the app offers the update again at once. It waited for the next check, up to 6 hours later.
- Undo of a Remove or a Park puts the lock file back exactly as it was, and also works when you added other skills before or after that one. Before, Undo of a dotagents skill could refuse, or move its entry, which showed up in `git diff`.
- The agent filter on Skills also lists a skill whose link in that agent's folder is broken. It was left out, although its row names the agent.
- On the Parked page a skill with a newer version offers Unpark, and its update once it is on again. Its row offered only Update, which failed for a parked skill.
- Unpark brings back every parked copy of a skill, such as the shared one and the one in Claude Code's own folder, and one Undo parks them all again. The app brought back only the shared copy and said it was done; the CLI and MCP refused the name and asked which copy.
- Turning off a skill that is already off succeeds and says so, as turning on does. `skill-studio turn-off` ended with an error before. A repeat needs no `--confirm` when Git tracks the settings file.
- Remove in the app works for a skill that also has a parked copy left behind. It takes the live copy and leaves the parked one, as `skill-studio remove` does. Before, it was refused with "Copy scope drifted".
- Messages in the app no longer tell you to "pass force" or to run a `skill-studio` command where the window has a button for it. The CLI and MCP still name the option.
- Skill Studio works when `~/.agents` is a link into a dotfiles folder. Every change was refused with "File exists".
- The app, the CLI and the MCP server use the same folders when your shell profile moves them with `XDG_STATE_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, `CLAUDE_CONFIG_DIR` or `CODEX_HOME`, also when the app starts from the Dock. Before, the app could miss skills and changes that the CLI showed. When this gives Activity another history folder, your older changes stay listed, with Undo for most of them.
- Skill Studio reads and writes the same list of installed skills as `npx skills` when `XDG_STATE_HOME` moves it. Before, a skill you installed in the shell looked hand-made and got no updates.
- Add skill takes `owner/repo@skill`, as the `skills` tool writes it, and a skills.sh link for a skill in any folder of its repository. The link said "No SKILL.md found" unless the folder was at the top.
- Add skill asks whether you trust a new repository when you add all its skills with dotagents or as copies. Before, every skill failed, and there was no button to trust it. When all skills of an add fail, the sheet says why for each one.
- Adding a skill does not replace another one of yours. Before, a website's list of skills, a skills.sh pack page, or another dotagents source with a skill of the same name could overwrite a skill you wrote. Un-fork and Undo of a fork had the same fault for dotagents. Skill Studio refuses skills.sh pack pages and asks for the skill's repository or its own link instead.
- An add is recorded under the folder that the skill really got, so Undo removes it. When the name you give fits two skills of a pack, such as `core-test` and `core_test`, nothing is installed and the answer names both.
- Undo of an add that was cut off names everything the add left behind and removes it after you confirm. Undo of an add in a project outside your home folder also removes its row in the lock file.
- **Connect** in Settings adds the MCP server to OpenCode 1, the version that `npm i -g opencode-ai` installs. It said "OpenCode couldn't add the server." for everyone who has it.
- Reconnecting an agent to the Skill Studio MCP server in Settings keeps what you added to its entry, such as `env`, timeouts and comments, for every agent. Only the command changes, and Undo in Activity puts the file back. Before, Connect wrote a new entry and dropped your settings; for OpenCode it could add a second one.
- Adding a skill from a local source with no internet takes about a second instead of 72. On a network that takes connections and never answers, such as a Wi-Fi sign-in page or a VPN that is down, adding, updating or removing a skill no longer waits 2 minutes and then fails with "timed out". Once the `skills` tool or dotagents has been downloaded, it starts from npm's cache. The first download still needs npm, and the error says when npm could not be reached.
- An edit you save while an update checks or downloads is kept, in the app, the CLI and MCP: the update leaves that skill as it is. Before, the edit could disappear from the skill and from its backup.
- Messages such as "is off for Codex" now show in the sidebar. At the bottom right they covered the switch you had just used, so clicking it again did nothing.
- Update works for a skill you added for Claude Code alone, in every project or in one, from the app, the CLI and MCP. Before, it skipped the skill with "no shared copy in .agents/skills", and the app never showed that it had an update. The preview names the agent, and Undo puts the old version back.
- After an update of a skill that is split into one copy per agent, the app says that it changed. It said "already up to date" before.
- Two repositories with the same name on different Git hosts, such as GitHub and GitLab, stay apart. Before, checks, updates and removals of one could use or change the other, and a fork could pull the wrong files. Packs from your own Git server, or pinned to a tag such as `kit@1.2.0`, show their source.
- Remove works for a skill you wrote yourself, copied in or cloned, in an agent's own folder or the shared one, for every project or in one, from the app, the CLI and MCP. Before, Skill Studio refused and told you to delete the folder in Finder. Undo puts it back as it was.
- **Park** in the selection bar works for a skill that is only in an agent's own folder, such as `~/.claude/skills`, as it does on the skill's page. Before, the button was off. A copy in a project stays on, and the message says so; park it from the skill's page, which says first when git tracks it.
- Remove works for a skill you added for Claude Code alone, in every project or in one, from the app, the CLI and MCP. Before, it answered that the skill "has no copy that can be removed". Undo puts the folder and its entry in the lock file back.
- Pulling a fork's updates says "Already up to date" when only other skills in its repo changed. Before, it said it had pulled, with 0 changed, and added an entry to Activity.
- A fork of a skill that is pinned to one commit sees updates and can pull them. Before, it always said the fork was up to date.
- **Fork** works on the page of a skill that is installed for Claude Code and other agents, as `npx skills` installs it, and so does **Fork and save** in the editor. Both failed with "The selected copy changed". A Claude Code plugin with a skill of the same name no longer stops a fork.
- You can edit and save a skills.sh skill that is only in a repo. Before, its one button always failed with "Fork needs a global Universal folder copy". The editor says that an update in a terminal replaces your edit.
- **Pull latest** and **Un-fork** work on a skill's page. Both failed with "Select one global shared skill folder".
- Asked to tidy up, an agent gets rid of the extra copy of a skill that Codex sees twice. It used to leave the copy, because MCP `remove` refused it and `park` sounded as if it would turn the skill off everywhere. `overview`, `park` and `remove` now name the extra copies that can be parked while every agent keeps the skill.
- An update that fails and changes nothing, for example with no network, no longer offers Undo. Before, Undo refused and said the file had changed. `skill-studio undo` now takes back the last change before it.
- History says that a skill changed since an event exactly when Undo would refuse, and shows a failed change as failed. Before, a failed add read as "Installed" with an Undo.
- Undo of an update that was cut off before it changed anything works without `--force`. When you edited a copy since, Undo asks before it replaces the edit.
- History lists only the skills that an update changed, in Activity, `skill-studio events` and MCP `history`. An update of a pack said "Updated" for each of its skills, also for those that were already current. `skill-studio undo` passes over them too.
- The shortcuts ⌘N (Add skill), ⌘, (Settings), ⌘[ and ⌘] (back and forward) and the mouse's back and forward buttons work on the Activity page. They did nothing there.
- Activity shows a change when you go back to it from a skill's page, and **Reveal in Finder** opens a change's backup also when the skill is gone.
- Updating a dotagents skill leaves other skills, hooks, MCP commands, plugins and subagents alone. The app asks about edits to the selected skill. Undo keeps later edits to other skills and settings.
- Skill Studio reads the settings a repo has for Claude Code, OpenCode and pi. It shows a repo's own copy as off when they turn it off, `show` names the agent and the file, and a turn-off, turn-on or undo names each repo where it does not hold. For Claude Code that includes `.claude/settings.local.json` of the main checkout, also in a folder below it or in a git worktree.
- The app shows a skill as on or off within seconds after you edit any settings file that decides it. Before, it showed the old state for up to 30 minutes after an edit in the main checkout's `.claude/settings.local.json` when you work in a worktree, an `opencode.json` in your home or in a folder above a repo, `~/.opencode/opencode.json`, a file of one of OpenCode's agents, or the first rule about a skill in a repo without skills.
- Skill Studio reads the patterns in pi's `skills` list as pi does: `*` stays in one folder, and `**/` can stand for none. When you turn off a global copy for pi, the answer names each repo that has its own copy, which this does not turn off.
- A settings file that Skill Studio cannot read is named, in the scan, in `show` and in the answer to a turn-off or turn-on. A file that starts with a byte-order mark is read. Before, Skill Studio left both out without a word. A repo, or a folder in it that you work in, is listed also when all it has is a setting about skills or about one of OpenCode's agents.
- Skill Studio reads OpenCode's rules about skills as OpenCode does: rules for one of its agents, such as Build, `opencode.json` files in the folders above a project, both permission formats, `opencode.jsonc`, and `.opencode` folders. When you turn a skill off or on, Skill Studio names each repo and each OpenCode agent where that does not hold, and the file that decides. Before, it could say "Turned off" while OpenCode still loaded the skill.
- A skill goes off for OpenCode also when your settings are in `opencode.jsonc`: Skill Studio writes an `opencode.json` beside it and leaves your file as it is. It refuses only when rules in other files would win everywhere, and names those files.
- Undo of a turn-off or turn-on says what the agent does now. Before, it said "Off from the next message" also when a rule you added since kept the skill on.
- **What's new** in Settings shows the release notes as formatted text. It showed the raw Markdown.
- A skill that you turn off and on again leaves no empty `skillOverrides` or `permission` entry in the settings of Claude Code or OpenCode.
- Each copy of a skill lists every agent that reads it, with its own on or off. OpenCode and Grok Build also read Claude Code's skills folder. Skills of a Claude Code plugin that is off no longer count as loaded.
- Setting a skill to "only when I ask" works in Grok Build, and Skill Studio says so and leaves the skill out of Grok Build's listing cost.
- An update keeps the manual or automatic setting you chose for a skill. Before, the update skipped the skill as edited, or put the setting back to the author's. A dotagents skill with a changed setting also held back all the others. One undo takes back the update and the setting.
- Undo of a manual or automatic setting also removes the empty `agents` folder that the setting made. The folder counted as a change to the skill, so Undo of an earlier update refused.
- A skill counts as removed only when its folder, agent copies, links and lock row are all gone. Before, a copy that `npx skills` could not delete was missed.
- Undo of a park, unpark or pack remove goes on when one skill cannot be brought back, and says which one and why.
- A skill you remove or update and then bring back with Undo keeps the dates of its files. The dates became new before, so some skills you never changed showed as edited: an update warned about local edits, and removing their pack left them out.
- Undo of parking a repo's skill, and turning it on again, leaves nothing behind. A small `.origin` file stayed in `~/.agents/skills-parked/projects`.
- Undo of a removed project skill brings back its row in the project's `skills-lock.json` and leaves the global lock file alone. Redo of a removal takes the lock row away again.
- Undo of an older dotagents update keeps the skills that dotagents moved from an agent's own folder to the shared one. Before, Undo deleted them, and only Redo brought them back. When dotagents moved one to the place of an old skill that it deleted, Undo now stops and asks you to move or rename yours first. Before, it wrote the old skill over it.
- `skill-studio update --all` and the MCP `update` tool install a dotagents update that only makes a script executable. `pack list --remote` reports the update and no longer counts your own edits as upstream changes.
- `skill-studio update <skill>` and MCP `update` update a dotagents skill that `agents.toml` pins to a commit, as the app does, and say which commit it moved from and to.
- Undo of **Restore project packs** also takes back what came with a skill from an npm package: its row in `skills-lock.json` and its lines in `.gitignore`.
- The Mac window buttons line up with the Skill Studio title, and the welcome screen fits the smallest window without cutting text.

## v0.5.6

### Changed

- The app no longer reloads each time an agent writes to its history. The sidebar showed "Refreshing activity…" every few seconds while agents worked, and Home read everything again. Now a write to agent history with no skill use in it changes nothing on screen, and a skill use updates your counts with no spinner.
- Your skills show sooner when the app opens. It waits at most 0.25 s for macOS to start watching your skill folders. On a computer with 511 skills and many agents at work, the list came up in 0.76 s instead of 1.57 s.
- The coverage grid on the Skills page opens much sooner when you have many skills: with 1,000 skills, in 0.08 s instead of 1.5 s.
- MCP previews of changes to many skills answer sooner: on a computer with 180 skills, a preview of parking 10 took 0.9 s instead of 3.3 s.
- Agents read about 1,700 fewer tokens of MCP tool descriptions when they connect. The tools and their answers are the same.
- `skill-studio --help` groups the commands by what you want to do, with a short line for each. Every option says what it does, and the options that all commands share come last. The questions about your library are in `library --help`. `enable` and `disable` still work as other names for `unpark` and `park`, but the help no longer lists them.

### Fixed

- Undo of an update brings back an agent's own copy of the skill. It used to stay overwritten.
- Undo works when a skill folder contains a link. It was refused.
- `undo` after `add` also removes the skill's row in the lock file, so nothing warns "folder is missing".
- Skill use counts include skills that a Claude Code workflow agent reads, and skills read in parts with `sed`.
- A skill whose `allowed-tools` is a YAML list is no longer reported as broken.
- Retry in Add skill works more than once.
- When you update several edited skills at once, the app asks about each one before it replaces your edits. A later question used to replace the one on screen.
- A broken link no longer counts as a conflicting copy of a skill.
- MCP `skill_links` gives a long list of links it could not verify in pages, like its other lists.
- Finishing a Remove no longer closes the page of another skill you have opened.
- "Update all" counts an edited copy that it kept as is. With one copy updated and one kept, it said "Updated 1 of 1 copies"; now it says "Updated 1 of 2 copies".
- Activity shows the right counts for a skill named `constructor`.

## v0.5.5

### Added

- `skill-studio show <skill>` says everything about one skill: how often each agent used it, its copies and who reads them, its problems, the skills that mention it, and its last changes with the command that undoes each.
- `skill-studio` with no command says what needs you: how many skills are broken, need a look or went unused in 30 days, and the command for each. It printed an error and the help before. `skill-studio status --json` gives the same counts to a script.

### Changed

- Setup opens sooner when you have a long agent history.
- The CLI and MCP return usage reports faster, especially for skills with many supporting files.
- MCP has one tool to update skills: `update`, with `skills`, a `pack` or `all`. It replaces `pack_update`, `update_all` and the old `update`. The answer names what changed, groups what it skipped by reason, fits in 4 KB, and has one undo handle for the whole call.
- Every command that changes something ends with the command that undoes exactly that change. `undo` takes that change's ID; without one it still undoes your last change. For several skills parked or unparked together, the ID of any one of them undoes all of them.
- `update --all`, `pack update --all`, MCP `update` with `all` and the app's Update all look for new versions first and leave alone the skills that have none; `up_to_date` counts them. On a computer with 563 skills that is 72 skills to update instead of 174, and few enough for MCP, which refuses more than 100.
- `pack update` reports a skill whose files did not change as `skipped`, with the recorded change in `unchanged_by`. It used to report it as `done`.
- `update <skill>` finds the source itself: no `--method` needed. `update --all` updates every skill with a newer version at its source, `--dry-run` prints the plan, and `outdated` ends with the command that updates what it lists. MCP `update` takes `skills` to update only those. An update no longer replaces local edits, or a different copy in an agent's own folder. It skips the affected skill and says why. dotagents records no hash of a skill's files, so Skill Studio compares them with the source at the installed commit. `--overwrite-edits` (MCP `overwrite_edits`) updates them too, and undo puts the edits back. The CLI's `update --all` and `pack update --all` have no 100-skill limit now, like Update all in the app; MCP keeps it. When every update fails, the exit status is the first failure's.
- `harnesses`, `capabilities`, `install-preferences` and `health` answer in words and tables: which agents are on this computer, where each loads skills from, what the next add starts with, and which app commands fail or are slow. `--json` is unchanged.
- Errors start with `error:` and no longer print a correlation ID, except for an internal error.
- `turn-off --check` answers in words and prints the command that does it. Use `--json` for the old output.
- `pack list --remote` answers in less than half the time: 5.8 s instead of 12.7 s on a computer with 19 sources, and 4.9 s instead of 10.8 s for MCP `pack_list` with `remote`. It downloads only a source's skill folders when the server allows that, as GitHub does, and checks eight sources at once instead of four. `pack show --remote`, `check_updates` and the app's Packs page use the same check.
- `outdated` and MCP `outdated` answer in about half the time: they ask GitHub about 16 things at once instead of four. On a computer with 563 skills, `outdated` went from 12.8 s to 6.0 s.
- `links` and the MCP tools `skill` and `overview` answer sooner: they read the text of up to four skills at a time. On a computer with 563 skills, `skill` went from 6.1 s to 3.5 s.
- The app shows your skills at once when it opens while a scan is running. It used to wait for that scan, 16 seconds in one recorded launch, to clean up after a crash even when there had been none.
- Everything that runs `git`, `gh` or `npx` finishes sooner: Skill Studio no longer goes through every process on your computer after each one ends. On one computer, `update --all --dry-run` went from 12.3 s to 10.1 s.
- MCP `overview` answers sooner: it takes the update count from checks saved in the last 6 hours, by the app or by an earlier `overview`, and asks GitHub only about skills they do not cover. `updates_from` says how old the check is. On the same computer it went from 12.6 s to 3.8 s.

### Fixed

- Turning off agent history in Setup now excludes projects found only in that history and stops counting those uses, even after a restart. Projects you added yourself stay visible.
- Continue and any save errors stay in view when the Setup window is small.
- An open skill shows changes you save in another editor. If you also have a draft in Skill Studio, Save keeps your draft open and leaves the changes on disk intact.
- When a skill runs twice in one session, its details show both uses and refresh the recommendation without reopening the skill.
- `events --check-drift` also checks independent copies, split copies and removed links. MCP `skill` marks a change with `edited_since` when its files changed later, because `undo` refuses it.
- MCP `skill` says `link` for a skill whose whole skills folder is a link, such as `~/.claude/skills` that points to `~/.agents/skills`. It said the copy had its own files.
- `fix`, `links`, `conflicts` and `invocation` fail when no skill has the name you gave. They used to say there was nothing to fix, link, compare or show. Every command that takes a skill suggests the closest name: `Did you mean helper?`
- `--project .` and other relative project folders work. Changes such as `park alpha --project .` were refused.

## v0.5.4

### Added

- Home shows how many unused skills have suggestions across your agents. Open the total to see them all or choose Review to see just the suggestions. You can compare what an agent sees with the saved description and confirm before parking a skill.
- Home shows when Skill Studio is still reading history or could only check some skills for updates. It also flags descriptions that may get cut short in an agent’s skill list.
- Skill Studio warns about a skill with a script that unpacks hidden text and runs it as code, as the malicious skills on skills.sh did in December 2026. The app, `skill-studio diagnose` and MCP name the script. No warning does not mean a skill is safe.

### Changed

- MCP `overview` shows candidates for every job in its 4 KB: broken skills first, then the unused skills an agent can park now, then duplicates. Unused skills that something blocks are counts per reason. Long lists of places show 3 and a count.
- `skill-studio doctor` starts with what needs attention and names each problem once, with its next step. It used to print a block for every agent in every project. `--json` keeps those rows.
- `diagnose`, `conflicts`, `outdated` and `links` print a short answer: the counts, then what needs you in ten rows, then the command for the rest. `--limit` now works in text too.
- `conflicts`, `outdated` and `links` exit 4 with status `partial` when a skill folder could not be read, as `scan` and `diagnose` do. They used to report a clean result. In JSON, the `conflicts` and `links` answers have a new `completeness` field.
- `conflicts <skill>` shows one skill, with the copies that have the same content in one group.
- `scan`, `library`, `usage`, `usage --compare`, `listing`, `sessions`, `extras`, `events`, `invocation` and `pack list` print short answers too: totals first, one row per skill, agent or pack, and ten rows of each list. Name one skill to see its copies: `scan --skill <name>` for folders and ids, `library --skill <name>` for each agent's copy, `invocation <name>` for who picks it. `events` prints ten changes and the command for older ones.
- `invocation`, `listing`, `sessions`, `pack list` and `pack show` exit 4 with status `partial` when a skill folder could not be read. `extras` does when it could not read a settings file.

### Fixed

- MCP tools refuse an argument they do not take instead of ignoring it. `pack_remove` with a list of skills removed the whole source, and `outdated` with a skill name checked every skill. The error lists the arguments the tool takes, and a missing or mistyped argument is named.
- Update checks no longer show plugin skills as unknown because other checks used up the plugin time limit. The limit now starts at the first plugin request.
- `skill-studio links` resolves each skill path once instead of once for every agent in every project.
- Scans read up to four skill folders at a time instead of one after another. On a home with about 560 skills, `skill-studio scan` and `library` take about 40% less time.
- `skill-studio doctor` and MCP `doctor` read the global skills once for their list estimates, not once for every project. On a home with 60 projects they finish about 30% sooner.
- `skill-studio doctor` and MCP `doctor` check Node, git and GitHub while they scan, not after it.
- Remote pack checks (`skill-studio pack list --remote`, MCP `check_updates`) read four git sources at a time instead of one after another.
- Update checks (`skill-studio outdated`, MCP `check_updates` and `overview`) ask GitHub about up to 30 skills of one repo at a time. They used to start `gh` once for each skill.
- Undo works after you park or unpark skills from a row or the selection bar. It failed with "The scan found no copy with ID…". It now reverses exactly that change, for every skill it moved.
- MCP `skill_sessions` and `listing`, and `skill-studio sessions --json` and `listing --json`, keep to 32 KB. One row could answer with over 270 KB. The long lists inside a row now page with their own cursor. This holds for every paged CLI and MCP answer: a row too large for one answer pages the lists inside it, and a text too long for it is cut with a note that names the field to ask for. That field, asked for alone, comes in parts of at most 32 KB. MCP `limit` is a maximum and no longer goes over 32 KB; the CLI's `--limit` still returns every row you ask for. A cursor returns only its own list, so following every cursor ends.
- MCP `overview` can suggest skills to park on a home with very large or deeply nested skill folders. Skill Studio read only part of such a folder, and one of them blocked every suggestion.
- MCP `overview` lists no unused skills while another change runs, and the places of a duplicate match its copies one to one. A link into a skill's `node_modules` is not a dependency.
- `skill-studio doctor` no longer reports a linked project folder as a recovery folder over its limit. It is a note now, and does not change the exit status.

## v0.5.3

### Changed

- Home shows saved activity while it checks for changes. On a first scan, Skill Studio reads recently changed sessions first and shows uses as it finds them. Skills with history still being checked stay out of the unused count.
- Settings takes feedback in one message, even with telemetry off. With telemetry on, agents can send feedback from the CLI or MCP without a separate confirmation.
- Repeated MCP reads reuse the session history already indexed on this Mac.

### Fixed

- Home and Activity show when history is loading instead of reporting an empty week. Large histories no longer wait five seconds between batches.

## v0.5.2

### Fixed

- Skill Studio now counts OpenCode uses saved separately from messages, reads more pi and Codex session formats, and retries history records split across refreshes.
- Home explains when incomplete history affects the unused count. Skills with a known gap in their history stay out of that count. A gap in one agent no longer blocks suggestions for skills only other agents can load.
- The agent overview checks whether a skill is safe to suggest for parking. A newly installed pack no longer hides older suggestions. The Home prompt asks your agent to review the evidence with you before parking anything.

## v0.5.1

### Fixed

- When macOS drops file notifications, Skill Studio now groups rescan requests together. This keeps the skill list up to date without repeatedly scanning the whole library during a burst of changes.

### Changed

- The Mac app now shows Grok Build Desktop and Grok Build Terminal as separate choices. Desktop still uses your existing Cursor settings and skills.

## v0.5.0

### Added

- Share a pack with a teammate and restore its locked project skills from the lockfile.
- Fork a skill to keep local edits, pull upstream changes into the fork, and undo a fork when you no longer need it.
- Send feedback to the Skill Studio maintainers from the Feedback form in Settings, `skill-studio feedback`, or MCP `send_feedback` while telemetry is on. Home paths are replaced with `~` and recognized email addresses and secrets are redacted before sending.
- MCP agents can call `overview` for cleanup candidates, `skills` to filter the inventory, and `skill` to inspect a copy by its eight-character ref. These reads distinguish unused skills from skills without readable history and identify copies an agent sees twice. The default answer fits in 4 KB. [Agent surface specification](docs/spec-agent-surface.md)
- MCP agents can call `skill_lists` to see which skills each agent's skill list shortens or leaves out, `usage` for uses by skill, agent or project, `history` for recent changes with their undo handles, `packs` for installed packs and `check_updates` to ask each skill's and pack's source for a newer version. `overview` now counts the skills each agent's list cuts. `history` pages by position, so a change made between two pages no longer stales the cursor. MCP `extras` answers in the same lean form; CLI `extras` is unchanged.
- A read over MCP that meets a running change waits 2 s, then answers what it read with a note, instead of failing with `scope_busy`.
- MCP `park` and `unpark` take up to 100 skill names or copy refs and answer what moved, from where to where, what was already parked, and one `undo` handle for the whole call. The new `undo` tool takes that handle, or a `history` handle, and reverses every change the call made, newest first.
- MCP `turn_off` turns skills off for one agent in one call and answers which agents keep them; `turn_on` brings that agent's copy back, and `set_mode` sets skills to `manual` or `auto` for every agent or one. Each answers with one `undo` handle.
- MCP `set_review` sets or clears review dates for up to 100 skills and answers one `undo` handle.
- MCP `park`, `unpark`, `turn_off`, `turn_on`, `set_mode`, `fix`, `split`, `set_review` and `undo` take `dry_run: true`: the call answers what it would change, with the files it would add, remove, move or change, and changes nothing, not even history.

- Turn a skill off for one agent in Codex, Claude Code or OpenCode without moving a file: Skill Studio writes that agent's own setting. Turning it on again, or Undo, takes the setting out.
- `skill-studio usage --compare`, and MCP `usage` with `compare: true`, show how each agent uses and lists a skill, with advice to keep it, make it visible, turn it off for one agent, make it manual only or park it.
- Desktop: a skill's page gives the same advice, and the Skills filter has **Used by** and **Not used by** for one agent.

### Changed

- Reading the links between skills is about 5 times faster.
- CLI and MCP envelope `schema_version` is 2: `scope` no longer lists every covered project path on each answer (that list dominated replies such as `invocation`). `scan` still returns the paths on `data.projects`. A typed schema-1 reader that required `scope.projects` must move to `data.projects` or accept schema 2.
- MCP `park` and `unpark` no longer take `deployment_id`; pass the id or the copy's ref in `skills`. An argument a tool does not take is refused with a call that would work.
- MCP `turn_off_check` and `turn_off_for_agent` are replaced by `turn_off`, which applies at once instead of asking for `confirmed: true` after a check. Undo it with its `undo` handle.
- MCP `fix` takes `skills` (or `all: true`), applies at once, and answers what it fixed on each copy, what is left and why, and one `undo` handle. `preview_frontmatter_repair` and `apply_frontmatter_repair` are gone; `fix` does the same repair.
- MCP `split` takes `skills` and gives every agent that reads the shared folder its own copy, with one `undo` handle. It no longer takes `deployment_id` and `harnesses`; to drop an agent, use `turn_off`.
- Parking many skills at once is about 12 times faster: CLI `park` of 100 skills takes under a second instead of over 10 s, and an MCP `park` preview of 100 takes 8.7 s instead of 20.6 s. For skills outside a git repository, Skill Studio now asks git once per folder instead of twice per skill.

### Fixed

- Agent skill folders split into per-skill links stay in step with the shared folder when outside tools install or replace skills, and `overview` counts updates the same way Home does.
- CLI and MCP crash reports follow the same opt-out rules as the desktop app and drop queued watch envelopes after telemetry is turned off.
- OpenCode and Grok Build now count as reading the Claude Code skills folder, as they do, in skill lists, links and per-agent counts. Before, only Cursor's extra folders counted, so a skill OpenCode read from `~/.claude/skills` looked missing for it.
- Reading history (`list_events`, `skill`, `history`) no longer leaves SQLite `-wal` and `-shm` files in the history folder, so a read changes no file.
- `usage` and `library` (MCP `skill_usage` and `library`) answer a `since`, or an `until` with `days`, that starts up to 5 minutes before the 30-day history: they count from the history start and echo it as `since`. Before, an agent that worked out "30 days ago" and passed it a few seconds later got `invalid_request`, because by then that start was slightly more than 30 days ago. A start earlier than that is still refused.
- CLI `undo` after `park` or `unpark` of several skills reverses all of them. Before, it reversed only the last skill, and a second `undo` parked that skill again.
- `skill-studio mcp` stopped with Ctrl-C exits 130, as shells expect of an interrupted command, instead of 0. Stopping it with SIGTERM or by closing the connection still exits 0.

## v0.4.2

### Added

- `skill-studio links` (MCP `skill_links`) shows which skills an agent cannot reach: for each skill that calls or needs another skill, the agent affected and the instruction line behind the warning. Before, removing one skill could leave another installed but unable to finish its instructions, with no warning.
- Desktop: Home leads with one card that names the skills that need you (broken, warnings, updates, unused), each with a short reason, and opens Skills filtered to them. Before, the useful action sat under a long list of totals.
- Desktop: choose a client to see which global and project skills it lists, compare two clients to find the extra entries and their sources, and preview, save or undo a listing budget override. Before, a skill could show in one client and not another with no explanation.
- OpenCode and pi: Sessions shows the skill guidance each client saved for a session (OpenCode's saved skill IDs, names and descriptions, pi's base prompt skills section), and the client page shows the skill files it reads (OpenCode) or a preview of the base prompt's skills section (pi).
- Telemetry, when you opt in: a command that fails on execution or I/O (for example "too many open files") opens a Sentry issue grouped by command and error code; refusals, conflicts and cancellations stay in traces. The app, CLI and MCP server also send operation logs and metrics. Error text and paths are not sent.

### Changed

- `sessions` reads transcripts faster: on a real home with 1.29 GB of transcripts, `sessions --sessions 100` went from 30.5 s to 12.9 s. `sessions --time` reports the whole operation and each agent's transcript time.
- Listing reports say whether Skill Studio found a client's files or can preview its model listing, for example `2 skills found in folders this agent reads, 1 hidden`.

### Fixed

- Update, Update selection and Update all refuse a skill folder that changed after you confirmed, and leave your skill files untouched. Before, an update could replace edits made after the confirm.
- "Unused", the agent filter and the coverage grid count a skill an agent reads from another agent's folder (Cursor reads Claude Code's and Codex's; Grok Build and OpenCode read Claude Code's). Before, they treated that skill as out of the agent's reach.
- Desktop Undo: an Undo cut off by a crash can run again after the next write. Before, the change could stay shown as undone for good while its files were never put back.
- Desktop: Installed skills load from disk when the skills.sh catalog is slow or offline. Before, a slow catalog could hide skills you already had.
- Desktop: Browse tells same-named skills apart by repository, so each shows its own README. Before, an unrelated catalog result could supply the README.
- Desktop: with a project selected, opening a skill opens that project's copy first, then the inherited global copy; a plugin skill under Codex opens read-only as that plugin's copy. Before, another project's copy or an unrelated editable copy could open.
- Model listing, Sessions and Packs (and CLI `listing`, `sessions`, `pack list` and `usage`) no longer fail with "too many open files" on Macs launched from Finder with many tracked projects, and Listing and Sessions keep the last report while they refresh.
- `library --source` (MCP `library`) counts only skills on disk in `count`. A lock entry whose folder is missing is still a row, and the new `missing_on_disk` total counts it. Before, `count` included it, so "how many skills from this pack are installed" was one too high.
- The MCP `invocation_mismatches` tool says it lists both directions, and points to `library` with `modes` to count skills that are manual for one agent and automatic for another. Before, an agent counted every row and gave one skill too many.

## v0.4.1

### Added

- `outdated` and `library --source` (MCP `outdated` and `library`) now show a skill that a lock file lists but that has no folder on disk: `currency: "missing_on_disk"` in `outdated`, and `missing_on_disk: true` on the `library` row. Before, such a skill was absent from both answers, and an agent had to read the lock file by hand.
- The MCP `library` tool takes `project_path`, with the same meaning as the CLI `library --project` flag. Before, the tool had no project input for one call: it used only the projects Skill Studio found or `SKILL_STUDIO_PROJECT` named.
- Homepage: it now shows Model listing and Sessions with live demos, the three states a skill can have in the model's list, and new walkthroughs.
- Scan timings name four more steps (the folder walk, the content hash, the token count and the scan-memo stamp), so a slow scan shows where the time went.

### Fixed

- `pack update` reports a parked skill as skipped. Before, it reported the skill as failed with code `io`, so a correct run read as a failure.
- Updating one dotagents skill no longer brings back a skill that an older version of Skill Studio parked. The parked copy keeps its bytes.
- `pack switch-source` keeps the branch or tag each scope was pinned to as part of the pack's original, so `pack show <fork> --remote` compares with that ref, not the default branch.
- A journal that a newer build wrote no longer makes an older build refuse every write. A plan status this build does not know is read as `unknown`: this build leaves that plan and its backups alone.
- A scan on a home with no lock file yet now holds a real lock, so a write waits for it. Before, the write could run beside the scan. A read-only fixture home is still left unchanged.
- Desktop: Undo holds the write lease from the read of the event to the finished history row, and takes its locks in the same order as other writes. Before, most restored files were written with no lease held, and Undo could be refused after a 3-second wait when another write ran.
- Homepage: the benchmark bars no longer start again after reduced motion stops them.
- Desktop Undo confines file changes to approved skill and backup directories. It follows a skills directory link when it leads to another approved root or matches the location recorded with the event.
- Usage counts each legacy Claude Code sidechain log as its own session, even when it shares its parent's session ID.
- CLI and MCP pack updates reject plans with more than 100 update steps across all scopes before running an owner tool.
- Codex usage keeps a fork's copied skill uses when the parent rollout is gone.
- Pack updates report each tool's own result when skills.sh and dotagents claim the same skill name in one scope.
- Usage drops sessions from the former Codex home when the Codex root changes and keeps other agents' cached history.
- CLI and MCP pack reads page the installed skill list inside an oversized pack so the answer fits the 32 KB budget.
- CLI and MCP page cursors now ask callers to restart if the scope, filters, row order, or list membership change between pages. A use count can update while the cursor stays valid.

## v0.4.0

### Added

- Codex listing: Skill Studio now models Codex 0.170.0 exactly enough to match real sessions. It charges `rN/` short paths and the skill roots table, names plugin skills `plugin:name`, lists system skills and nested skills from the newest session, reads frontmatter the way Codex repairs it, and hides plugins Codex did not load, with the reason for each hidden skill. It reports the tier (all described, descriptions shortened, names only), the full and names-only costs, how far the budget is from the next tier, and the 10,000-token cap; it flags skills Claude Code keeps manual-only that Codex still lists. Replaying the 15 newest real sessions, it listed every recorded skill in order and gave the exact description length for 99.8%; overflow runs at 1000 to 4000 tokens matched exactly. The budget comes from the newest session's model. `skill-studio listing --codex-session <rollout>` compares with one session in this home.
- Session history and the listing comparison skip sessions that ran in a temporary folder outside the home folder, such as eval runs.
- Sessions: for each agent's recent coding sessions, Skill Studio shows which skills the model saw with a description, by name only, or not at all, which ones each session used, and which ones it possibly missed. Per skill it flags skills listed in nearly every session but never used, skills used while listed by name only, skills the agent cannot reach, and why a skill is not described now, with a plain next step. Claude Code and Codex record their listing in each session; for Cursor, OpenCode, pi and Grok Build the page says that they record uses only. Possible misses are a guess from the session's first prompt. Desktop **Sessions** page, `skill-studio sessions`, and the MCP `skill_sessions` tool.
- Activity no longer counts a shell loop such as `cat skills/$s/SKILL.md` as a use of a skill named `$s`.
- Desktop: a Model listing page. For each agent and scope it shows which skills the model sees with a description, with a shortened one, with a name only, or not at all, and which skills are hidden. Enter another budget to see which skills gain or lose a description. The page gives the `skillListingBudgetFraction` or `skills.max_context_tokens` text to paste and the file to paste it into; when chezmoi manages that file, it names the chezmoi source. `skill-studio listing` and the MCP `listing` tool return the same data.
- `skill-studio pack export <dir> --skill <name>...` (MCP `pack_export`) makes a new pack from installed skills: a folder with `skills/<name>/` for each and a README with the `npx skills add` install lines. Push it to git and anyone can install it. It writes only into a new or empty folder, never overwrites a file, and runs no git command.
- `skill-studio pack switch-source <source> <to>` (MCP `pack_switch_source`) moves the skills of a skills.sh pack to another git source, such as your GitHub fork, with `npx skills add`, and keeps the old source as the pack's original. `pack show <to> --remote` then lists the skills that differ from the original and the skills only the original has. Each skill gets its own undo event. Before, you had to remove the pack and add it again from the fork, and the link to the original was lost.

### Changed

- Skill Studio counts only the last 30 days of agent history: Claude Code deletes its transcripts after 30 days by default, so older counts depended on how long each agent kept its logs. `usage` and `library` (MCP `skill_usage` and `library`) refuse a window that starts more than 30 days ago, by `--days`, `--since` or an old `--until`, with `invalid_request`. `usage` rows no longer have `total_uses`, and `last_used` is `null` for a skill not used in the last 30 days. The desktop scan's `invocations` rows no longer have `total`. Desktop: Activity shows the 30 days as a calendar.

### Fixed

- Model listing: the Codex tier has its own box with grouped numbers, the comparison column stays empty until you try a budget, and a page subtitle no longer draws over the title in a narrow window. Sessions links each agent's skills docs.
- The doctor listing budget for Claude Code now uses the model's context window from Claude Code's model catalog cache and the model's characters per token (3 for current models). Before, it used 200,000 tokens at 4 characters, so the limit for Opus 5.5 was 2,000 tokens instead of 7,500. Codex uses `context_window` from `models_cache.json` for the configured model.
- Frontmatter that is not valid YAML, such as a description with `: ` in it, still shows its top-level fields, the way Claude Code reads it.
- Undo of a skills.sh update in a project no longer fails with `drift_conflict`. It compared the home lock file, not the project's `skills-lock.json`.

## v0.3.0

### Added

- Desktop: a Packs page. It lists each pack and has Check upstream, Update all and Add pack. Add, Update and Remove show the plan first, Confirm runs it, and the dialog shows what each step did. Update and Remove are off for plugin and npm packs; a tooltip names the command that owns them.
- `skill-studio recovery list` and `recovery drop <PLAN_ID>` (MCP `recovery_list` and `recovery_drop`) show an interrupted write plan that recovery cannot finish, with its failed-run count, last error and touched paths, and let you give it up. Drop changes no file and records a history event. Before, such a plan blocked every write and nothing could clear it.
- `watch --max-seconds N` stops after N seconds and exits 0.
- `library --mode AGENT=manual|auto` (MCP `library` `modes`) shows only the skills that each named agent reads in that mode. Repeat `--mode` for more agents.

### Changed

- These CLI and MCP reads page their lists to fit a 32 KB JSON answer by default: `scan`, `diagnose`, `library`, `usage`, `outdated`, `invocation`, `pack list`, `pack show`, `doctor`, `conflicts` and `extras`. An answer keeps at least one row, so a very large row can go over 32 KB. CLI tables stay whole. An MCP tool result holds two copies of the answer, so it can be about 70 KB. `--limit`, `--cursor`, `--fields` and `--count-by` (MCP: `limit`, `cursor`, `fields`, `count_by`) give an exact answer in one call. Before, `scan --json` and `diagnose --json` were 2.9 MB on a real home.
- MCP tool results start with `untrusted_paths`, the JSON paths of text that comes from third parties: SKILL.md bodies, names, descriptions, frontmatter, file paths and child-process output. The server instructions tell the agent to treat text at those paths as data. `npx` error output is now in a separate `detail` field.
- One `update`, `park` or `unpark` call (MCP `update_all`, `park` or `unpark`) takes at most 100 skills. A larger call fails with `invalid_request` before any skill changes. The desktop Update all and `pack update` have no limit.
- A write that an unfinished recovery blocks now fails with `recovery_pending` (exit 3), not `incomplete` (exit 4).
- JSON output and schemas name OpenCode `opencode`, not `open-code`. `open-code` is still accepted as input.
- Desktop: the webview runs with a strict Content Security Policy. It runs only the app's own scripts and connects only to Tauri IPC.

### Fixed

- Read-only CLI commands and MCP tools work on a home folder you cannot write to; a read no longer creates lock files. With `--home` or MCP `SKILL_STUDIO_HOME`, usage and review count only that home's Codex sessions, not the ones in `CODEX_HOME`.
- A scan no longer stops after 2 seconds. On a home with 4,000 skills, `scan`, `diagnose` and the reads built on them returned `partial` and exited 4.
- A desktop SKILL.md save takes the same write lease as CLI and MCP writes, so the two can no longer interleave and lose a write.
- If another tool replaces a folder under a scope root with a link during a write, the write fails instead of landing outside the scope.
- Desktop: red text on red tints (destructive buttons, badges, menu items, error boxes) has its own color and reaches at least 4.75:1 in light and dark mode. In v0.2.0 the dark-mode text was 3.9:1.
- Desktop: ⌘, and ⌘N no longer open another page while an alert dialog is open.
- `extras` and Settings → Connect your agents list every OpenCode MCP server when `opencode.json` holds both the V1 `mcp.<name>` and the V2 `mcp.servers.<name>` shape. `opencode mcp add` writes that mix into a V1 config, and before this fix the V1 servers went missing.
- `pack add --agent <name>` (MCP `pack_add` `harnesses`) also writes the shared `~/.agents/skills` copy. Before, naming an agent left no shared copy, so a later `pack update` or `pack remove` could not find the skills.
- `pack list` and the other pack commands (MCP `pack_list`) leave out skills that come from a folder on this computer: a dotagents `path:` skill or plugin, or a skills.sh install with `sourceType: "local"`. These have no upstream. Before, each one showed as a pack, and `pack remove` on a folder that dotagents adopted deleted its only copy.

## v0.2.0

### Added

- Usage reads Codex `.jsonl.zst` logs in `sessions/` and `archived_sessions/`, counts sessions, shows how each skill was triggered (asked for, loaded by the agent, or read as a file), and filters by `--harness` and `--project`. A partial report names each root it did not read and why.
- `invocation` checks and sets manual-only ("only when I ask") for every harness, in the CLI and MCP: `disable-model-invocation` for Claude, pi and Cursor, and `allow_implicit_invocation` in `agents/openai.yaml` for Codex.
- `doctor` reports how much of each model's skill listing budget your skills use, and skips skills that a native switch turns off.
- Park and unpark several skills in one CLI or MCP call. Unpark checks every link destination before it moves any copy.
- `extras` lists hook events, MCP server names and instruction file paths, without their values.
- `review` sets, lists and clears skill review dates, and lists the skills that are due. Stored in `~/.agents/review-dates.json`.
- Scan honors `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR` and `GROK_HOME`.
- Activity can undo updates to split copies. The app warns about edited copies before an update.
- Claude Code plugin updates, fork-ahead notices, skill authors and install counts.
- Turn a shared skill off for one agent (confirm, split, park). Park works for any copy and is the only off switch.
- Settings → Connect your agents adds the MCP server to Claude Code, Codex, Cursor, OpenCode, pi and Grok Build, and has a setup prompt to paste into any agent. The homepage and the MCP docs have the same prompt; the docs and `llms.txt` list the setup for VS Code, Gemini CLI and Claude Desktop too.
- Packs: `skill-studio pack list|show|add|update|remove` on the CLI, and `pack_list`, `pack_show`, `pack_add`, `pack_update` and `pack_remove` on MCP. A pack is one source that ships skills: a git repo, an npm package, a dotagents source or a plugin. Each change plans first, and `--dry-run` returns only the plan. Update and remove skip plugin packs, npm packs and skills with local edits, and say why.
- `skill-studio library` (MCP `library`) gives each skill's folder, agents, source, invocation mode and use count in one call. Usage, review and library counts now agree: a resumed or forked session counts once, and a sub-agent log is its own session.

### Changed

- `outdated` checks sources in a bounded pool of 4 and asks once per repo: about 2x faster on a 378-skill home.
- Scan reuses digests of identical folders, and writes scan only the skills they touch.
- YAML frontmatter uses `serde-saphyr` instead of the unmaintained `serde_yaml`.
- The telemetry switch in `~/.agents/skill-studio.json` is now `telemetry_enabled`; a file saved by an rc build under `error_reporting_enabled` is still read.
- Desktop: Enter submits Add skill, the first frame uses the saved theme, dialogs dim the window correctly, and tags meet contrast targets. Destructive buttons have more contrast, but their dark-mode text is still 3.9:1 (#646).
- Desktop: Home and Skills share one skill row. A state icon turns into a checkbox on hover or focus, each row has one named fix button (Update, Compare, Fix, Resolve, Convert, Park, Unpark), and both pages share one selection bar. ↑ ↓ move, Enter opens, X or Space selects, Escape clears. "Pull latest" is now "Update", and "Convert links" is now "Convert".
- Desktop: the Updates tile on Home shows when the last check ran. The separate source update card, which counted copies instead of skills, is gone.
- The pinned skills CLI is 1.8.1. Adding a skill to Claude Code only now makes a copy, not a link.

### Fixed

- Connecting an agent no longer fails with `npm error could not determine executable to run`: every MCP and CLI command uses `skill-studio@latest`.
- The Settings cards share one layout for rows, buttons and errors; a long error shows one sentence with the command output under Show details.
- The skill list shows a loading state and the failure reason instead of an empty list, with Try again.
- Skill Store search ignores stale answers and keeps the search box on screen after an error.
- Settings shows why the version check or project folders failed to load.
- The welcome screen stays open and shows the reason when saving the choice fails.
- Interrupted writes are recovered before new commands; Undo restores every backup; history pages stay fast.
- Network requests to skills.sh, GitHub and the proxy time out instead of hanging.
- `usage` counts sessions and triggers only in the `--days` window; all-time uses stay in `total_uses`.
- `invocation` reports a mismatch only when one harness reads a skill as auto and another as manual; one copy or `unsupported` copies never mismatch.
- Desktop counts, labels and dead ends: the Skills count leaves out parked skills, a spec violation with no quick fix has an Edit SKILL.md button, Compare says when SKILL.md is the same but another file differs, and error and warning rows show a word, not only a color.
- Command palette (⌘K): arrow keys and focus work in WebKit, and ⌘K no longer moves the list cursor.

### Removed

- The disabled assistant, unregistered skill packs, the unreleased TUI, unused helpers and tests that could not fail.

### Server

- skills.sh failures, 5xx or non-JSON answers, and unhandled route errors in the hosted proxy are reported to Sentry when a `SENTRY_DSN` secret is set; the user block, request headers, cookies, query strings, request body, breadcrumbs, and the timezone context are stripped first, and tracing stays off.

## v0.1.0

### Added

- Signed and notarized macOS release workflow, so the app installs without a
  Gatekeeper warning.
- Shared `skill-studio-core` crate: scan, ops, events, and DTOs used by the
  desktop app, the CLI, and the MCP server.
- Crash report scaffolding: a panic hook that sends only the code location
  where Skill Studio crashed. The welcome screen offers it on; Settings'
  "Telemetry" switch lets the user change that choice. Off in the registry
  until a choice is saved.

### Removed

- Eleven orphan IPC commands with no frontend caller.
