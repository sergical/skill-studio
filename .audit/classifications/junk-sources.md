# Junk-test generators (findings)

Measured from configs and agent-facing docs. No 100% line-coverage gate and no CI test retries exist today. Junk keeps appearing because agents read AGENTS.md, not CONTRIBUTING.md.

## Fixes (priority order)

1. **AGENTS.md Testing** — paste CONTRIBUTING.md "Do not add these tests" list and "no coverage target / no retry" so agents see it.
2. **AGENTS.md e2e bullet** — after the component-test warning, say not to add a component or store test for the same flow.
3. **AGENTS.md mutants** — default to an exclude in `.cargo/mutants.toml`; add a test only when the mutant changes user-visible or on-disk outcomes.
4. **AGENTS.md / docs/flows.md** — one lowest-seam test plus one `flow_parity` row (two generated surface tests). Do not add a new CLI/MCP file per flow. Replace "rejects missing coverage" wording.
5. **playwright.config.ts** — pin `retries: 0` (perf config already does).
6. **`.config/nextest.toml`** — pin `retries = 0`.
7. **vitest.browser.config.ts** — drop "layout" as the reason to add browser tests; focus/hit-target wording instead.

Full row inventory: [junk-sources.tsv](junk-sources.tsv).
