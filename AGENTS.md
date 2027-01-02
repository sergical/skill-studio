# AGENTS.md - Skill Studio

## Project Overview

Skill Studio discovers and manages agent skills in a Tauri 2 desktop app
(React, TypeScript, Tailwind CSS and Zustand), a Rust CLI and a local MCP
server. The surfaces share core operations. The host crate provides
filesystem, process and other adapters.

## Commands

`package.json` lists the scripts. The ones to know:

```bash
pnpm run tauri dev     # the app (Vite + Tauri); `pnpm run dev` is the frontend only
pnpm run check:fast    # every check except the Rust tests
pnpm run check         # check:fast plus the Rust tests
pnpm run prepush       # format, lint, types and CLI/MCP contracts
pnpm run regen         # wire types, JSON schemas, command snapshots, golden fixtures, docs/map.md
cargo test --workspace --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings

# Only your uncommitted files, new ones included: pass no paths. The scripts
# exist only in the root package.json. -w runs them there from any folder, so
# a path you do pass starts at the repo root (apps/desktop/src/...).
pnpm -w run format --changed=HEAD
pnpm -w run lint --changed=HEAD

# Desktop unit tests of one file or folder (paths relative to apps/desktop)
pnpm --filter skill-studio run test src/components/Sidebar
```

If your commands run in zsh, two differences from bash stop work here:

- When an unquoted `*` matches no file, zsh does not run the command at all, so
  the search looks empty. Quote every pattern and let the tool match it:
  `grep -rn name apps --include='*.ts'` or
  `git grep -n name -- 'apps/desktop/src/*.test.ts*'`, never
  `grep name src/*.ts`. Search from the repo root: a `cd` in an earlier call
  may still apply.
- `$FILES` stays one argument, so a tool gets one long path that does not
  exist. Use an array (`files=(a.ts b.ts)`, then `"${files[@]}"`).

`bun` on the PATH can be older than the version this repo pins. Run the pinned
one through `pnpm run <script>` or `pnpm exec bun`.

Run Rust commands from the workspace root with the pinned toolchain.

### Worktrees and Disk Use

Parallel worktree builds once filled 156 GB in a night. These rules are firm:

- **Use mbx, a build cache that stands in for `cargo`.** `mbx setup` installs
  it once per machine, and `mbx doctor` checks it. It keeps each worktree's
  build folder in its own cache, shares compiled crates between worktrees, and
  deletes old folders itself. Its three limits add up, so give it one:
  `mbx settings set gc.max_total_size 40GiB`. Do not set
  `CARGO_BUILD_BUILD_DIR` or `--target-dir`, and set `CARGO_TARGET_DIR` only
  for `pnpm run perf:baseline` (see `docs/perf/README.md`).
- **Linked programs are the cost that no cache removes.** Each test file used
  to be a program of its own that linked the whole crate. Add a test file as a
  `mod` line in the crate's `tests/integration.rs`, not as a new `[[test]]`,
  unless its tests change the process, such as its environment variables.
- **Without mbx**, set `build-dir =
  "{cargo-cache-home}/build/{workspace-path-hash}"` and `incremental = false`
  under `[build]` in `~/.cargo/config.toml`. Cargo never deletes those folders;
  `tools/cargo-build-gc.pl` does, and its header gives the limits.
- **Clean up when the work is done.** When a worktree's PR merges or closes, or
  the session ends with its work pushed, run `git worktree remove <path>`. If
  the worktree has uncommitted changes, keep it, delete its `target/` and
  `node_modules/`, and tell the user it is still there.
- **No stray copies.** Do not clone the repo or run `pnpm install` in `.scratch/`, the
  scratchpad or `/tmp` unless the task needs it, and delete the copy in the same
  session.
- **Check before you report.** Before the final message of a session that
  created worktrees or builds, run
  `du -sh .claude/worktrees .scratch 2>/dev/null` and say what is left and why.
- **Build with one command shape.** Each package selection, toolchain or flag
  set gets its own full copy (1 to 2 GB). Always pass
  `--workspace --all-features` and narrow with a test-name filter: `<file name>::`
  picks one test file. The few files that are programs of their own, such as
  `mcp_server`, are `[[test]]` entries or the only file in `tests/`; for those
  use `--test <file name>`, because `<file name>::` runs no tests. Never set `RUSTFLAGS`, `RUSTC_WRAPPER`, or `RUSTC_WORKSPACE_WRAPPER`.
- **Stay above the free-disk floor.** Do not start a build below 30 GB free.
  Run `pnpm run clean:target` yourself first; it runs `mbx gc` and only
  empties build folders that nobody uses, so it needs no approval. If less than 30 GB is free after
  the cleanup, start no build: finish the work that needs none, and say which
  checks did not run and why. Do not ask the owner to free space.
  Run at most 2 Rust builds at once.

### Versions

The app, CLI, MCP server, npm packages and workspace packages share one version, taken from `[workspace.package]` in the root `Cargo.toml`. Change it only with `pnpm run version:set <major.minor.patch>`, which writes every manifest and `Cargo.lock`. `pnpm run versions:check` fails on drift; CI runs it on every PR, and `release.yml` runs it against the tag.

## Project Structure

Top-level workspaces only. Update this tree when a workspace is added or
removed; do not list individual source files here.

```
/
├── apps/
│   ├── cli/                      # Rust CLI, thin adapter over skill-studio-core
│   ├── desktop/                  # Tauri app (npm package "skill-studio")
│   │   ├── src/                  # React frontend: components/, hooks/, lib/, store/
│   │   └── src-tauri/src/skills/ # Rust backend: scan, lifecycle, Tauri commands
│   ├── mcp/                      # Rust MCP server over skill-studio-core, stdio
│   └── server/                   # skills.sh proxy (Node dev server and Cloudflare Worker)
├── crates/
│   ├── skill-studio-core/        # Scope-confined core: scan, ops, events, DTOs, schema/
│   └── skill-studio-host/        # Real-world port adapters for the core crate
├── packages/
│   ├── lib/                      # Shared TypeScript library
│   ├── marketing/                # Marketing site (Vite + StyleX) and Remotion walkthroughs
│   ├── npm/                      # npm packages for the CLI, outside the pnpm workspace
│   └── ui/                       # Shared UI primitives (@skill-studio/ui)
├── docs/                         # Specs and reference docs
├── fixtures/                     # Test fixtures shared across crates
├── scripts/                      # Gate, release, verify and nightly scripts
├── tools/
│   └── oxlint/anti-slop/         # Local oxlint JS plugin
└── pnpm-workspace.yaml           # pnpm workspace
```

## Code Style Guidelines

- Use form controls and buttons from [@skill-studio/ui](packages/ui/src/index.ts).
  Raw form elements belong inside that package.
- Before you add or change desktop UI text, a page section or a card, read
  [apps/desktop/DESIGN.md](apps/desktop/DESIGN.md): the words, page anatomy,
  spacing and color roles every page shares.
- Group imports by React, external libraries, internal modules and types.
  Use explicit prop interfaces and type guards. Keep hooks prefixed with
  `use` and use selectors on the [Zustand store](apps/desktop/src/store/appStore.ts).
- Name components and types in PascalCase, variables and hooks in camelCase,
  constants in SCREAMING_SNAKE_CASE and Rust files in snake_case. Use
  domain-specific file names. Keep `index.ts` to re-exports.
- Prefer Tailwind utilities and CSS variables for theme colors. Catch UI
  action errors and show a toast.
- Follow [core error rule D7](docs/spec-core-primitives.md).
  Use typed errors and stable codes for shared operations. Return their
  result envelopes from adapters. Some desktop IPC commands still return
  strings. Keep their existing contract when editing unrelated code.

### Testing

Tests exist for two promises: Skill Studio never loses a user's files, and Undo
really undoes. Beyond that they keep the main flows working and guard security
and privacy. Nothing else is tested
([why](https://github.com/sergical/skill-studio/issues/1222)).

**A PR adds a test only if it is one of these six kinds, and says which in its
description.** A test of any other kind is not kept up: when it fails after a
change that was meant, delete it. The reviewer still answers the question
about weakened checks as `scripts/gate/README.md` says.

1. A main flow, end to end, once: for a flow the CLI and MCP have, a row in
   `apps/cli/tests/flow_parity.rs` (it runs through both); for a flow only
   the desktop app has, a spec in `apps/desktop/e2e`.
2. The real `skills` tool: `tools/random-ops.py` (random add, update, park,
   remove and undo in a throwaway home; extend it when a flow gains a write)
   and `skills_cli_contract`.
3. A property test of a rule that must always hold (`proptest`, `fast-check`):
   a round trip, a second run that changes nothing, a write that stays inside
   its folder, a crash at every step.
4. Old saved data read by new code.
5. A bug that a user reported, or that we first met by using the app or by
   running the real tool: one test at the level it was seen, that fails
   without the fix. A bug first found by reading code or in review is not of
   this kind, also when someone reproduces it afterwards.
6. Security and privacy: a secret or personal detail that must not leak,
   nothing sent after telemetry is off, file permissions that must not widen,
   untrusted text or sources, and a read or write that must stay inside its
   folder.

One exception: a cost guard for adding several skills at once, which the Cost
check below does not measure (`write_spawn_count.rs`: one installer call per
pack; `copy_batch_downloads_the_repo_once...`: one download per batch).

Everything else gets no test: a fix found in review, a rare case, a second
entry point, wording, the shape of an answer, a helper function, a mock.
Prove such a change by running it (`tools/random-ops.py`, the
`verify-skill-studio` skill, the dev harness) and put the output in the PR.
When a review asks for a test outside the six kinds, answer "not one of the
six kinds" and add none. There is no coverage target and no retry setting.
Fix a flaky test by injecting time or state, or delete it.

- Rust: tests live in colocated `#[cfg(test)]` modules and crate-level `tests/` directories.
- Frontend: `pnpm run test`. The desktop app and `packages/lib` run on
  `bun test`; `vitest run` on their files reports false failures. Only
  `apps/server`, `packages/marketing` and `*.browser.test.tsx` use Vitest.
- End to end: `pnpm --filter skill-studio run test:e2e` runs the whole app on
  the dev harness (`src/dev/harness`) in WebKit (the Tauri engine on macOS)
  and Chromium, with real key presses and clicks. Specs live in
  `apps/desktop/e2e/*.e2e.ts`. A change to a main flow's keyboard shortcuts,
  focus, menus or dialogs updates that flow's spec. A new spec needs one of
  the six kinds above, and must fail without the change. Specs find
  controls by role and accessible name and check the outcome (the list, the
  switch state, the page), not copy or CSS. Component tests that set
  the store directly do not prove these flows: a window key handler in
  another component broke ⌘K while they all passed. Do not add a component or
  store test for the same flow.
- Real CLI runs: the e2e harness and the Rust tests mock `npx skills`. To
  prove a change against the real `npx skills` and real files, use the
  `verify-skill-studio` skill (`.agents/skills/verify-skill-studio/`): a
  disposable home, a local git pack, and saved evidence for each command.
- Telemetry: a change to what Sentry receives is done when data from the
  released build shows it, not when a test event does. A test event proves
  that Sentry can read an event; it does not prove that production sends a
  complete one. Before the PR, check the change as close to production as
  you can and say in the PR what only the next release or deploy can prove.
  After the release or deploy, read the result back from production data.
  The monitors in [launch-alerts.json](docs/observability/launch-alerts.json)
  alert on production data without a release or environment. A test event
  you send to a Sentry project uses a non-production environment, and you
  resolve the issue it opens once you have checked it.
- Cost: a change to a user flow shows what that flow costs before and after
  the change. This list is the one checklist; the PR template and the
  `verify-skill-studio` skill point here.
  - Measure each entry point the change reaches: CLI, MCP, desktop. A shared
    core operation is measured through every one of them that calls it.
  - Run the same script, fixture and starting state on the base build and on
    the change, at least 5 runs each, and give the median.
  - CLI and MCP: wall time, `npx` calls, journal events written, and answer
    bytes, the token proxy (tokens ≈ bytes / 4). CLI answer bytes are the raw
    stdout of `--json`. MCP answer bytes are the UTF-8 bytes of the whole
    `tools/call` response line, newline excluded, taken before any parsing
    (`verify-skill-studio`'s `mcp` command saves it as `.raw`).
  - Desktop: time from the user's action to the result on the dev harness.
  - Use the runners in [docs/perf/README.md](docs/perf/README.md). Where no
    runner covers the flow yet, time it with a script on both builds under
    the rules above and put the script in the PR. A new flow compares with
    the way users reached the same result before, or says that its first
    numbers are the baseline.
  - The product goal is about 100 times less time and tokens than doing the job
    by hand, counted for a correct, finished job with its retries. "About the
    same" and "2 times faster" do not count as value.
  - A cost that goes up needs a reason in the PR. A cost that can go down
    without losing what the user sees is a review finding, not a follow-up.
- Undo: a model checker tries every order of Undo's steps, with a crash
  between any two. When you change `restore_event_body`,
  `recover_interrupted`, the desktop Undo command or a write of `reverted_by`,
  run `.agents/skills/verify-undo/check` (about 15 seconds, needs Java, no
  Rust build) and follow the `verify-undo` skill for each line it prints.

## Before you implement an issue

Review findings and follow-up issues often ask for a guarantee in one rare
case. If you implement each case as written, you get fixes on top of fixes;
one such chain reached 11,000 lines and was closed.

Two agents once fixed the same three issues, six minutes apart. Before you read
code for an issue, or start another agent on it, look at the issue for an open
PR and for a "Taken by" comment of the last day. If you find one that names
neither your thread nor the thread that started you, stop and tell whoever gave
you the task. If you find none, comment `Taken by <your thread's title>`; an
agent you start on the issue works under your comment.

Before you write code for an issue:

1. Write the user need in one sentence. Find the cause of the problem and fix
   it there. The test: will the next feature need another exception for the
   same problem? The next agent copies the code it finds, so a workaround
   spreads. A small diff can be the right root-cause fix, and a large diff can
   avoid the cause. Keep each commit to one vertical slice. If the issue asks
   for more than the need (for example byte-exact output), implement the need
   and say why in the PR.
2. Check that the approach follows the rules in
   `docs/agent-skill-conventions.md`. The main rule: the tool that owns a file
   writes it. Skill Studio runs `npx skills` and `npx @sentry/dotagents` for
   every change they have a command for. Where they have none, Skill Studio
   edits their file itself; each such write is listed in
   [who writes a tool's files](docs/agent-skill-conventions.md#who-writes-a-tools-files).
   A new one needs a row there and a reason in its PR.
3. For edits that happen at the same time, use one shared guard: read, keep
   the hash, check again before the write, and refuse on change. Do not add a guard for one case only.
4. Do not fix a rare race or a rare layout in the PR, and do not open an issue
   for it. Describe it in the PR description under the heading
   "Rare cases not fixed".
5. If the change grows past about 500 lines, or a fix needs a fix, stop and
   write a design note in the issue before you continue.

## How a PR lands

1. Commit. The pre-commit hook checks the format and lint of what the commit
   will contain (under 1 s). It changes nothing; a failure names its fix
   (`pnpm run format`, `cargo fmt`).
2. Push. The pre-push hook runs the part of `pnpm run check:fast` that fits the
   changed files, and zizmor when a workflow changed. Fix what fails. Do not use `--no-verify`. The hook runs no
   Rust tests: run the ones for what you changed yourself, and leave the full
   suite and the contract snapshots to CI, which blocks the merge if they fail.
   CI runs that suite on Linux, so run a macOS-only test
   (`cfg(target_os = "macos")`) yourself when you change what it covers.
3. Open the PR with `.github/PULL_REQUEST_TEMPLATE.md` and turn on
   `gh pr merge --auto --squash`. Run `scripts/gate/gate risk --json` after
   every push. Leave auto-merge off, or turn it off again, only when the
   change is one of the five in 6 (`gate risk` prints `stop`, or you know it
   from the task) and the owner did not ask for exactly that change in this
   thread, or when the owner said to hold.
   A `show` PR says in its description what the rule matched: an updated
   package, a changed workflow or script.
   A PR that changes a screen (anything under `apps/desktop/src` that a user
   sees) is not ready for review until its author has rendered the whole screen
   with the `verify-screen-states` skill, for `five-agents-450` and for the
   setups its content depends on, at the three sizes, and opened every picture.
   The PR description shows the whole screen at `five-agents-450`, before and
   after. A picture of only the changed piece is not enough.
4. Get a review from a model of another provider and post it with
   `scripts/gate/gate review-status` (see `scripts/gate/README.md`). Each push
   needs a new review. Ask the reviewer this question word for word, and copy
   its answer into the findings: "Does this PR remove, skip or weaken any
   check, test, or merge rule? yes/no, with the line." The README says what counts
   as a yes. The command refuses a pass without the answer. A "yes" does not
   hold the merge: the command puts the `told:owner` label on the PR, and the
   PR description says what got weaker. Before you post a passing review, run
   `scripts/gate/gate risk --json` on the current head again: if step 3 now
   says off, turn auto-merge off first.
   The reviewer of a PR that changes a screen also opens the pictures from 3 and
   answers these questions as a user, not as a tester. The code answers what a
   picture cannot show. A "no" is a `should` finding.
   - Do the numbers on the screen agree with each other and with the list under
     them?
   - Does every label mean something to a person who does not know how the app
     is built?
   - Is there one way to each place and one behavior for each action?
   - Is there a sign of work while something loads or changes?
   - Does it hold at 900×600 and with 450 skills?

   A PR that changes only prose for people (Markdown under `docs/`, a
   `README.md`, `CHANGELOG.md`) gets no review: run
   `scripts/gate/gate docs-only` after each push. It refuses any other file,
   also Markdown that agents act on (`AGENTS.md`, `CLAUDE.md`,
   `CONTRIBUTING.md`, skill files, prompts, the gate README), which gets a
   review like code.

5. Watch the PR via `babysit-pr` (`watch_pull_request`). GitHub merges `--auto`
   PRs when required checks pass; if handing off unmerged, always call
   `unwatch_pull_request` once real CI is green.
6. **What waits for the owner.** One question decides it: does a revert take
   the change back before it reaches anyone outside? If yes, decide, merge and
   say what you chose. Only these five wait, because a revert does not undo
   them:
   1. **Publishing.** A release or version number, how the app is packaged,
      signed and updated, what `packages/npm/` publishes, an announcement, and
      anything in the owner's name outside our repos: a PR or comment in a
      repo we do not own, a private repo made public.
   2. **A secret or new access.** A workflow line that gives a job a secret or
      write access (to more than issues and discussions), a file that holds
      the live server's secrets, a new key or token.
   3. **Money.** More than $30 for one task.
   4. **Privacy and promises.** Personal data that Skill Studio did not
      collect before, a new place it sends data to, a change to the privacy
      text, the license or a project policy file. Collecting less does not
      wait.
   5. **What has no copy.** Deleting the owner's own files or backups;
      merging a change that is known to lose a user's file in normal use (a
      feature that deletes on purpose and has Undo is not that); and making
      this list, or the program that enforces it, weaker.

   For the files among these, `gate risk` prints `stop` and the PR gets the
   `risk:owner` label and a `Needed from you and why` comment. The rest you
   know from the task.

   Everything else merges after the review and green checks: a new outside
   package, an edit to a workflow, a hook or the merge rules, a removed or
   weaker check, the live server's settings, the homepage, a new screen, new
   wording, new behavior, a dropped feature. Where the owner was asked before, the
   `told:owner` label takes the place of the question. `gate risk` adds it for
   a new outside package, the merge rules and the server's settings, and the
   review adds it for a weaker check. Add it yourself (`gh pr edit --add-label told:owner`) when
   the PR changes what users see or do, and put the before and after
   screenshot in the description (for a screen, the pictures from 3).

   **The owner reads the list at the release, and it needs no reply.** The
   release question carries what merged without them since the last release:
   `gh pr list --state merged --label told:owner --limit 500 --search "merged:>=<date of the last release>" --json number,title,url`,
   one line per PR, grouped as new outside packages, checks removed or
   weakened, rule changes, and what users see differently, and after it every
   open issue that says a user's file can be lost. What the owner dislikes
   becomes a task before the release.

   **Pass counts do not make a build ready.** Before the thread that runs a
   release tells the owner that a build is ready to try, it opens the pictures
   of every screen at `five-agents-450` itself.

   **Ask once, and only for the five.**
   - Do not ask "can I merge", "can I start", "can I go on", "one more review
     round?" or "which of these?" about something a revert undoes. Pick, do
     it, and say what you chose. When the task was to explore, the
     recommendation is the result, not a question.
   - Ask in one message, as a `Needed from you and why` section: the PR link,
     one decision in plain words, why it is the owner's, your pick and why.
     Later messages do not repeat it; they link to it. Keep working on
     everything that does not depend on the answer.
   - A thread that runs other agents answers their questions itself. It passes
     on only a question that is one of the five.
   - "Only you can do this" is true for Touch ID, a macOS privacy switch and a
     consent screen in the owner's name. Try a login, a token or a setting
     yourself first.
   - The owner has not followed the work and does not know our merge tooling.
     Leave out the names that only agents use: `stop`, `show`, `ship`, tiers,
     rule IDs, labels, `gate/...` checks and `scripts/gate` commands. Say what
     a file, tool, package or advisory ID is where you first name it.
   - Never use `--admin` without the owner's go-ahead in the chat, and never
     remove the `risk:owner` label.

   **An answer is a rule.** When the owner answers a question that can come up
   again, write the answer as one dated line under "Standing answers" below,
   in the PR at hand or in one of its own; it merges like any docs change.
   Read that list before you ask: a question it answers is not asked again.
   An answer about every repo or about the owner's machines goes in the
   dotfiles source, as `~/.agents/AGENTS.md` says.

7. Brief the reviewer as the `diff-review` skill says, but stop sooner than it
   does: when a round has no `blocker` or `should` findings, else after 2
   rounds. A change to Undo, to security or privacy, or to code that writes or
   deletes users' files gets 3. Round 2 checks only the fixes. In 64 rounds on
   28 PRs, round 3 and later found mostly rare cases and bugs in the fix before.
   Do not fix a rare case a review finds, and do not open an issue for it: list
   them all in the PR description under the heading "Rare cases not fixed". A
   finding still open after the last round: fix it when normal use hits it, else
   it goes under that heading and the PR merges.
   An open `blocker` means the PR does not merge; it does not go to the owner.
   A change past about 500 lines, or a fix that needs a fix, gets a design
   note first (see "Before you implement an
   issue").

### Standing answers

What the owner already decided. Do not ask these again. Add a line when the
owner answers something new (see 6); when a line becomes a rule above, delete
it here.

- 2026-12-09: Before a release, finish what is open. Do not move known bugs to
  the next version to release sooner.
- 2026-12-10: The owner uses a build themselves before it is released.
- 2026-12-13: A login, a token or a setting is the agent's job when it has the
  access. Try before you say only the owner can.
- 2026-12-29: The app has almost no users yet. Behavior, commands and names
  may change without a question.
- 2026-12-29: A feature that deletes skills because that is its job needs no
  extra question. Make it work, and keep Undo.
- 2026-12-30: Homepage changes do not wait. The owner sees previews while
  they are worked on.
- 2026-12-31: The goal is 0 open PRs, 0 open issues and a new release that is
  tested end to end and verified to work as expected.
- 2027-01-01: Docs, labels and answers describe how things are now. They do not
  say what something used to be called or how it changed.

## Reference docs

Do not add a document for the decision behind one feature or component. Put the
reason in the PR description; `docs/` holds what applies across the system.

- [Machine requirements](docs/capabilities.md) lists what each feature needs
  and what users see when a requirement is missing.
- [Agent skill conventions](docs/agent-skill-conventions.md) covers roots,
  including cross-harness reads and plugin caches, invocation and provenance.
  The core owns [agent IDs and lifecycle ownership](crates/skill-studio-core/src/identity.rs).
  Skill Studio runs skills.sh and dotagents for their managed installs and
  moves removed Skill Studio copies and forks into quarantine.
- [Flow map](docs/flows.md) links each user flow to its entry points and tests.
  A new main flow that the CLI and MCP have adds one `executable_coverage` row
  in `flow_parity.rs` (two generated surface tests from one scenario); a main
  flow only the desktop app has adds one e2e spec. Neither adds another test,
  and another way into a flow that exists updates its row and adds no test.
- [App map](docs/map.md) is generated from the code: each operation and the
  files that call it, the CLI commands, MCP tools and desktop commands, the
  history tables, the event kinds and the status diagrams. Run `pnpm run regen` after
  a change it lists; CI fails when it is stale.
- [State machines](docs/state-machines.md) lists the states and legal moves.
  A new transition rule adds one row; if the machine has a table test, that
  test walks it.
- [Core contracts](docs/spec-core-primitives.md), [event store](docs/spec-event-store.md)
  and [headless performance](docs/spec-headless-performance-observability.md)
  describe shared behavior.
- [CLI](apps/cli/README.md), [MCP](apps/mcp/README.md) and
  [skills.sh proxy](apps/server/README.md) cover the adapters.
- [Shared skill types](packages/lib/src/skill-types.ts),
  [core scanner](crates/skill-studio-core/src/ops.rs) (`scan`) and
  [desktop commands](apps/desktop/src-tauri/src/skills/commands.rs) are
  starting points for code changes.
- [Performance checks](docs/perf/README.md), [verification notes](docs/verification)
  and the [verify-skill-studio skill](.agents/skills/verify-skill-studio/SKILL.md)
  cover checks against real files and tools.
