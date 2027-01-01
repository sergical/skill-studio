# Add skills from a repo

A user installs one or more skills from a git source. Several skills of one source and scope cost one `npx skills add` call (#687), and each skill gets its own journal event, so each can be undone alone.

## Sub-features

- `add-batch` installs several skills of one source with one `npx` call.
- `add-undo` gives each skill its own install event.
- `add-skip-installed` skips a skill already installed in the scope (pack add plans it as skipped; the Add Skill sheet shows it as Installed).
- `add-dry-run` plans and changes nothing.
- `add-reported-source` installs nothing from a source on the list of sources reported for malware, until the person allows it.

## How to get to it (user POV)

- `skill-studio pack add <source> --skill a --skill b`.
- `skill-studio add` for one skill.
- Desktop: the Add Skill sheet (⌘N, sidebar, or Packs → Add from a repo), and Packs → a row's Add N new.

## Driving it with control-skill-studio

Preconditions: baseline; `url` is the run's `pack-url`.

- **Dry run.** Run `control-skill-studio cli -- pack add "$url" --skill bench-skill-00 --skill bench-skill-01 --dry-run`. Exit 0, both skills under `changed`, 0 `npx` calls, and `state` lists no skill.
- **Add two.** Run `control-skill-studio cli -- pack add "$url" --skill bench-skill-00 --skill bench-skill-01`. Exit 0, both skills under `changed`, two IDs in `undo`, and exactly 1 `npx` call whose argv has both `--skill` flags.
- **Second view.** Run `control-skill-studio state`. Both folders exist under `home/.agents/skills`, and the journal has two `install` rows.
- **Skip installed.** Run `control-skill-studio cli -- pack add "$url" --skill bench-skill-00 --skill bench-skill-02`. `bench-skill-00` is under `unchanged` ("already installed here"), `bench-skill-02` under `changed`, 1 `npx` call naming only `bench-skill-02`.

- **Subagents.** Include `agents/reviewer.md` in the served pack before adding it. A whole-pack add reports one subagent to install separately. Run `track`, then `cli -- pack list --remote` and `mcp check_updates '{"pack":"*"}'`. Both return `subagents_not_installed: ["reviewer"]`. Check that the install created only the skills.

- **Reported source.** The list holds real account names: never type one. Use `reported-source.example`, which is always listed. Run `control-skill-studio cli -- add reported-source.example --method skills-sh --name demo`. Exit 2, code `reported_source`, 0 `npx` calls, and `state` lists no skill. `pack add reported-source.example --skill demo --dry-run` gives the same error. With `--allow-reported-source` the add reaches `npx` (1 call), which then fails because that address does not exist. For a skill that is already installed: add two from the local pack, run `track` (it writes the lock rows the real tool skips for a local pack), set `source` of one entry in `.agents/.skill-lock.json` to `reported-source.example`, and run `cli -- diagnose`. Exit 1, and `data.issues` holds one issue of kind `reported_source`, for that skill only. `mcp diagnose '{}'` gives the same issue. An update must not fetch for that skill: `bump`, then `cli -- update <that skill>` exits 2 with code `reported_source` and 0 `npx` calls, `cli -- update --all` updates the other skill and skips that one with the reason (its `SKILL.md` keeps its `Revision`), and `--allow-reported-source` (MCP: `allow_reported_source`) updates it. The lock entry's `sourceUrl` still names the local pack, so the allowed update can fetch.

- **Cached dotagents with a stalled registry.** Serve the pack over the [loopback Git daemon](pack-update.md) and run `cli -- add "git:git://127.0.0.1:<port>/pack.git" --method dotagents --name bench-skill-00 --trust` online. In a fresh verification run with Node already working, copy the first run's `home/.npm` with symlinks intact. Point both `HTTPS_PROXY` and `https_proxy` at a local listener that accepts connections and never replies, using a CLI wrapper as in the [measurement script](https://github.com/sergical/skill-studio/pull/1284). Repeat the add. Expect one `npx` call, one successful install event and `home/.agents/skills/bench-skill-00/SKILL.md`. Check npm's log for the stalled request. A Node version manager downloading Node in an empty home can stall before npm even starts. Stop the listener and Git daemon after the run.

## Gotchas

- `npx skills@1.13.1` writes no lock row for a loopback git URL (127.0.0.1 or localhost). After an add, `pack list` shows no pack until you run `control-skill-studio track`. A GitHub source does get lock rows.
- Times depend on machine load (a `cargo` build or test run nearby doubles them). Compare times only across runs of the same shape on an idle machine; `tools/perf-writes.py` does that over several runs.
- `pack add` without `--skill` lists the source with git; that path needs the pack server too.
