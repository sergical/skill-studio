# Contributing to Skill Studio

Thank you for your interest in this project.

## Prerequisites

- Node.js `^22.18.0` or `>=24.11.0` (see `engines` in `package.json`)
- pnpm 12.30.1 (pinned in `packageManager` in `package.json`)
- Rust `1.95.0` with `rustfmt` and `clippy` (see `.github/workflows/rust.yml`)
- Tauri CLI prerequisites: https://tauri.app/start/prerequisites/

## Setup

```bash
pnpm install
pnpm run tauri dev
```

## Local gate

Before you open a pull request, run the quick checks and the Rust tests for
what you changed. CI runs the full suite on every pull request, on Linux, so
run a macOS-only test yourself when you change what it covers.

```bash
pnpm run check:fast
cargo test --workspace --all-features <test name>
```

`pnpm install` turns on two git hooks for the clone and all its worktrees. `.githooks/pre-commit` checks the format and
lint of what the commit will contain (`bun fmt --check --staged`, `bun lint
--staged`, rustfmt on each staged Rust file) and changes nothing. `.githooks/pre-push` runs
the part of `pnpm run check:fast` that fits the changed files: a push without
Rust changes skips the Rust checks, and a push of only Rust skips the
TypeScript ones. When a workflow changed, it also runs zizmor. CI runs
everything.

For a small change, the scoped commands below are faster. Run the ones that
match what you touched:

```bash
# TypeScript / frontend
pnpm run typecheck
pnpm run lint
pnpm run format:check

# Rust
cargo fmt --all --check
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo test --workspace --all-features
```

CI runs the same checks (job `test` from `rust.yml`, job `check` from
`web.yml`) on every pull request.

## How a change lands

1. Fork the repository and create a branch off `main`.
2. Make your change and commit it.
3. Open a pull request against `main`.
4. CI must go green on both required checks, `test` and `check`.
5. If you are an outside contributor, every workflow run from your fork
   waits for a maintainer's approval; CI starts only after they approve it.
   This applies to each push, not just the first one.
6. A maintainer squash-merges the pull request. There is no required review
   count, but a maintainer may still ask for changes.

## Commit and pull request titles

Say in one plain sentence what changes for the user, for example `Suggest the
right skill when a name is mistyped`. Run `git log` to see recent examples.

## Test rule

A pull request adds a test only if it is one of the six kinds in
[AGENTS.md](AGENTS.md#testing): a main flow end to end, the real `skills`
tool, a property test of a rule that must always hold, old saved data read by
new code, a bug that a user reported or that showed up in real use, or a
security or privacy rule. It says
which in its description. A new test
must fail without its matching production change. Everything else is proved
by running the change and showing the output.

There is no coverage target and no retry setting. Fix a flaky test by
injecting time or state, or delete it. Do not assert on wall-clock time.

## UI rule

Form controls and buttons come from `@skill-studio/ui`
(`packages/ui/src/index.ts`). Raw `<input>`, `<textarea>`, `<select>`, and
`<button>` elements are only allowed inside that package; the
`anti-slop/no-raw-form-elements` lint rule enforces this.

## Test safety

Tests must never read or write a real home folder
(`~/.claude`, `~/.codex`, `~/.config/opencode`, and similar). Use a temporary
`HOME` directory or the project's fixture builder.

## Code style

See `CLAUDE.md` (also read by AI agents as `AGENTS.md`) for naming
conventions, file layout, and language-specific style rules. This file does
not repeat them.

## AI-assisted pull requests

AI-assisted pull requests are welcome, as long as the author has read and
run the change themselves before submitting it.

## Where to ask

Open a [GitHub issue](https://github.com/sergical/skill-studio/issues) for
questions, bugs, and feature ideas.
