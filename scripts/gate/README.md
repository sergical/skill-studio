# Merge gate

The gate classifies a committed diff, checks contract snapshots, and records
the review for the head commit. It uses Python 3.11+ and `gh`, with no added package dependency.
Python is already used by this repo's performance scripts. Workflow shell fixtures also use the existing `jq` tool, which GitHub-hosted runners provide. Run commands with
`scripts/gate/gate`, or add that directory to PATH.

## Design and scope

All repo facts live in `.gate/config.toml`. Python code has no project paths.
Rules set a minimum tier; an operator can only raise it. Contract snapshots use
command output and JSON data, so edits to CLI or MCP implementation files alone
do not stop a PR.

Tiers: **ship** and **show** PRs merge by auto-merge when CI and the review
pass. The description of a **show** PR also says what the rule matched. A **stop** PR gets the `risk:owner` label and an advisory `gate/risk = success` status; agents run `gate risk` locally to decide whether to hold for the owner (`full-stop`) or auto-merge when explicitly requested.

A stop rule whose id is in `told` does not wait: a revert undoes such a change. Its PR is `show`, `gate risk --json` names the rule in `told`, and the PR gets the `told:owner` label. The owner reads the list of those PRs at the next release (AGENTS.md, "How a PR lands", 6). An edit to `.gate/config.toml` stops only when less waits for the owner afterwards: a waiting stop rule is gone or changed, a rule id joins `told`, or `version_files`, `dependency_files` or `lock_files` loses an entry. The program itself (`gate.py`, `proof.py`, `gate-risk.yml`) waits too.

Each stop rule has an `[owner.<rule id>]` table with `ask` (the decision the
owner makes) and `why` (why a person must make it). `gate risk --json` returns
them in `needs_you`, one entry per rule with the files that matched. A stop rule
without this text still stops, and its `why` says the text is missing.
`comment.jq` turns `needs_you` into a `Needed from you and why` PR comment:
the decision, why a person must make it, and the files. It names no rule: the
owner does not know the rules.
`gate risk --json` has the rule IDs.

A rule matches `paths`, minus the paths in `except`. With `adds`, a file counts
only when a line that the PR adds or changes in it matches that regular
expression: `workflow-access` finds a line that gives a job a secret or write
access, and one `dependencies` rule finds a GitHub Action we do not use yet.
With `keys`, a JSON file counts only when one of those top-level values changes.

A rule named in `[additive_migrations]` ships a drizzle migration that only adds:
new tables, indexes and foreign keys on them, and columns that are nullable or
have a constant default. Its other files must be the new snapshot, journal
entries after every older one, and the `schema` files. Anything else stops.

Snapshot checks run the configured executables. Build them first with
`cargo build --workspace --all-features --bins`, then run `gate snapshots`.
Use `gate snapshots --update` to accept a contract change. Review the snapshot
diff. CLI help includes visible commands recursively and the configured hidden
commands. MCP snapshots contain tool names and input schemas. Schema snapshots
contain the committed JSON schemas. A stale snapshot fails the check.

`gate risk --json` prints machine data. Without that flag it prints the tier and
reasons. `--base` defaults to the configured base; the comparison uses the merge
base. `--head` allows a historical commit. Renames include both old and new paths.
`--raise stop --reason "..."` prints a higher tier for this invocation.

A dependency is new when no lockfile in `lock_files` holds its name before the PR;
crates and npm packages are looked up apart. So is one that comes from
outside the registry: a git URL, a tarball, a folder outside the repo, a patch
or a registry setting. Both match the `dependencies` rule, which this repo lists in `told`. A new version of a package we use is `show`, at any size,
in a manifest, a lockfile or the `overrides` of `pnpm-workspace.yaml`. So is a
package that a lockfile already holds and that becomes a direct dependency.
Packages that such an update pulls in do not stop: the reviewer sees them in the
lockfile, and `cargo deny` checks the crates. Changed `package.json` scripts are
`show`.

The files cannot tell if a workflow or script edit weakens a check. The reviewer
answers that; see "Intent and review".

## Adopt in a TypeScript web app

```sh
# Copy scripts/gate/ and the gate workflows into your repo.
mkdir -p .gate
cat > .gate/config.toml <<'TOML'
repository = "owner/web-app"
base = "origin/main"
dependency_files = ["package.json"]
version_files = ["package.json"]
rules = [{ id = "gate", tier = "stop", paths = [".gate/**", "scripts/gate/**", ".github/**"] }]
TOML
scripts/gate/gate risk --json
```

No Rust code or Rust contracts are required. Add `[[contracts]]` with `kind =
"cli"` and a command array for help output, or `kind = "files"`, `glob`, and
`snapshot` for JSON contracts. Each contract needs a committed snapshot path.

## Tests

Run `python3 -m unittest discover -s scripts/gate -p 'test_*.py'`.
Tests create temporary git repositories and do not call a live account.

## Intent and review

`gate start "Users can ..." --author-model <model>` saves branch intent under
Git's private directory. `gate start --issue <HTTPS URL>` can link an issue.
Author model is optional. If both model names are known, a matching reviewer
is refused. Use exact provider model IDs, not aliases.

Write findings as `{"head":"<full SHA>","weakens_checks":"no",
"findings":[{"severity":"high","resolved":false}]}`. Run `gate review-status --verdict pass --reviewer <model>
--findings findings.json`. Any unresolved high or critical finding posts failure.
A deferred finding remains unresolved.

`weakens_checks` is the reviewer's answer to "Does this PR remove, skip or weaken
any check, test, or merge rule? yes/no, with the line." Write `"no"` or
`"yes: <file:line, and what is lost>"`. A pass without it is refused. "Yes" means
that a break which a check, a test or a merge rule stops today could merge after
this PR. The rules for agents in AGENTS.md count as merge rules. It is a "no" to
delete a test that another test repeats, a test of a feature that is gone, or a
report that never blocks a PR, and to relax a lint inside test code only.
Deleting a test that is neither one of the six kinds in AGENTS.md nor the
exception it names is a no. With a "yes", a pass still posts `gate/review` as
success, and the command adds the `told:owner` label to the PR.

Unknown authors are permitted and are not
proof of model independence. Statuses belong to the head SHA; pushes need a new
review. Run review-status only after the review is complete.

A PR that changes only prose for people needs no review: `gate docs-only` posts
`gate/review` as success for the head commit. Prose is Markdown under `docs/`,
a `README.md` and `CHANGELOG.md`. It refuses when the PR, compared with
`origin/main`, changes any other file. That includes Markdown that agents act
on: `AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`, skill files, prompts, and
anything under `.agents/`, `.claude/`, `.github/` or `scripts/gate/`.

## Workflows and metrics

`gate-risk.yml` runs the `risk` job on `pull_request_target`, only for PRs to the default branch. GitHub uses base-branch YAML for this event. The job checks out the base SHA without stored credentials. It fetches the PR head as git objects and runs only base-branch scripts. For a stop tier it adds the `risk:owner` label, posts one PR comment from `comment.jq`, and posts advisory `gate/risk = success` with the first `ask`. Otherwise it removes that label and that comment and posts `gate/risk = success`. It never posts pending or failure, so real CI and email notifications stay quiet.

`gate.yml` runs `unit` and `contracts` on `pull_request` with read access only. These checks run PR code. They do not control the risk job. Both are required checks in the ruleset.

Do not execute PR code in a workflow that has write access. Agents push with the owner's account, so the label and comment surface risk while the agent checks `gate risk` locally to hold unasked `stop` PRs via `full-stop`.

A PR does not have to be up to date with main to merge: the ruleset has
`strict_required_status_checks_policy` off, and no job updates PR branches. A
new head commit loses the recorded review and starts the automated checks again,
so merge main into a PR only to resolve a conflict or to use a change from main.
The checks can therefore have run against an older main. They run again on main
after each merge, and that is where a clash between two PRs shows. The exception
is `compare`, the timing limits in `cost.yml`: it runs only on PRs.
Agents enable auto-merge only when the local risk decision allows it.

`gate-metrics.yml` runs on day 1 of each month and on manual dispatch. It reports the previous calendar month in the Actions job summary. It has read access to contents, pull requests, Actions runs, and commit statuses. It does not write to the repository.

`gate metrics --since 2026-08-01 --until 2026-11-14 --last 250` prints outcomes
and an optional backtest. Only PRs merged into the repository's default branch are selected; the branch name comes from GitHub repository metadata. It paginates GitHub API data and caches immutable PR
merge facts in `.gate/out/history`. Delete that cache to refresh it. Rates use
PRs as the denominator; a PR can match several rules. Behind means the main
parent immediately before the merge was absent from the PR head. Review proof
must be success before the merge timestamp. Follow-up fixes use titles and
shared files or PR references within 14 days; this is a heuristic. Recent PRs
have an incomplete observation period. Historical CLI and MCP snapshots do not
exist, so historical contract stop counts are a lower bound. No code can recover
those outputs from file paths alone. Reports state this limitation.

The privileged risk job checks out base-branch gate code and policy, so PR
changes cannot change their own classification. A change to `gate-risk.yml`
runs only after it merges. Unit and contract jobs run PR code with read-only
permissions. The private-repo fetch uses a one-time auth header.

Main CI metrics count push runs from this repository and the configured `ci_workflows` only. Historical merge ancestry supports squash and merge commits; rebase-merge history needs a separate base reconstruction and is not supported. `--last` refuses a window with too few PRs; widen `--since`. Main-commit and PR follow-up windows both extend 14 days past the reporting period, and merged PR commits are counted once.

After #978, Trusted merge risk concurrency no longer reads `github.event.changes`.

## Trusted merge risk and `pull_request_target`

GitHub blocks `pull_request_target` by default on public repositories (enforced
2026-12-02). The `Trusted merge risk` workflow needs that event so it can post
`gate/risk` with a write token while classifying from base-branch code only.

Allow it with a repository Actions event policy scoped to
`.github/workflows/gate-risk.yml` (settings → Actions → Policies). Without that
policy, runs fail at startup with zero jobs and no logs.
