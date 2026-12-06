# Test suite audit workflow

Goal: fewer truer tests. Delete low-value ones, rewrite brittle ones as integration/property tests, add missing high-value ones, fix junk generators.

## Done when (predicate)

1. Inventory TSV lists every kept/deleted/rewritten/added test with verdict + reason.
2. Every deleted duplicate names the surviving test that still covers the behavior.
3. Low-value classes gone or justified keep: flaky/retry-masked, skipped, tautological/mock-mirroring, cross-level duplicates, copy/styling/DOM, framework/library, dead-code-only.
4. Brittle/hand-picked examples that matter are property or real integration tests.
5. Missing high-value set checked against docs/flows.md critical flows, invariants, past bug-fix commits, migrations.
6. Junk generators fixed (coverage gates, CI retries, agent/AI test-writing instructions).
7. `pnpm run typecheck`, lint, and the full suite pass.
8. Small reviewable commits + draft PR with before/after counts.

## Rigor

High. Blast radius is the whole verification story. Deletions are reversible via git. Gates: per-seam audit artifact, post-delete suite, full gate before PR.

## Data shape

`.audit/classifications/<seam>.tsv` columns:
`path	test_name	level	verdict	reason	covered_by	notes`
verdict ∈ keep | delete | rewrite | add | missing
level ∈ unit | integration | e2e | property | contract

## Fan-out seams (parallel read-only audit)

Each worker writes only its own file under `.audit/classifications/`.

1. core — crates/skill-studio-core
2. host — crates/skill-studio-host
3. cli-mcp — apps/cli + apps/mcp
4. desktop-unit — apps/desktop Vitest/component (not e2e)
5. desktop-e2e — apps/desktop/e2e
6. packages — packages/* + apps/server
7. junk-sources — CI, coverage gates, agent/AI configs, CONTRIBUTING, skills that tell agents to write junk tests
8. gaps — missing high-value vs docs/flows.md, property invariants, bug-fix commits, migrations

## Execution order after audits merge

A. Build lever: count script + merge classifications
B. Subtract: delete batch (one commit per major seam), each deletion row names covered_by
C. Rewrite brittle survivors as property/integration
D. Add missing high-value only
E. Fix junk generators
F. Full verify + draft PR

## Out of scope this PR if time-bound

Do not rewrite every hand-picked example in core property modules that already exist. Prefer deleting duplicates of those. Screen-state visual snapshots stay unless they assert copy/CSS only.
