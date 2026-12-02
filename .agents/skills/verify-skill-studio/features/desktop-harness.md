# Desktop UI on the dev harness

The React app runs in a browser against `src/dev/harness`, which mocks every Tauri command with fixture data. Use it to prove UI flows: keyboard, focus, dialogs, menus, and what the UI sends.

## Sub-features

- `ui-add-sheet` the Add Skill sheet, including skills already installed in the scope.
- `ui-packs` the Packs page: plan, confirm and result dialogs.
- `ui-selection-bar` the selection bar's bulk actions.
- `ui-remove` Remove on the skill page, and Restore in Activity (`e2e/remove-restore.e2e.ts`).
- `ui-turn-off-agent` an agent's switch on the skill page turns the skill off for that agent only, and Restore in Activity turns it back on (`e2e/skill-locations.e2e.ts`).
- `ui-split` Split into agent folders from the Universal row's menu on the skill page (`e2e/skill-locations.e2e.ts`).
- `ui-fix` Fix on a Skills row quotes an unquoted colon in the frontmatter, the one problem the core's Fix repairs (`e2e/skill-fix.e2e.ts`). The fixture skill is `release-notes-draft`.
- `ui-invocation` the skill page's invocation control (`e2e/skill-invocation.e2e.ts`).
- `ui-timing` how fast the main interactions respond (`e2e/perf/ui-timing.perf.ts`, run by `perf:ui`, not by `test:e2e`).

## How to get to it (user POV)

- Run the app: `pnpm --filter skill-studio run dev` serves the harness (see the `dev-servers` skill before you start a server).
- Run the specs: `pnpm --filter skill-studio run test:e2e` (WebKit and Chromium). Specs are in `apps/desktop/e2e/*.e2e.ts`.

## Driving it with Playwright

Preconditions: dependencies installed (`pnpm install`).

- **Run one spec file.** Run `cd apps/desktop && CI=1 pnpm exec playwright test e2e/packs.e2e.ts`. Each test passes on both browsers.
- **Write a new journey.** Start from `openApp(page)` in `e2e/app-harness.ts`, then use `getByRole` with accessible names, for example `page.getByRole("button", { name: "Add from a repo" })` and `sheet.getByRole("textbox", { name: "Source" })`.
- **Skip the first-run screen.** Open `/?returning=1`: the harness starts with a saved agent choice, as for a returning user, so the app opens on Home.
- **Time the main interactions.** Run `pnpm --filter skill-studio run perf:ui` (about 1.5 minutes). It writes `perf-results/ui-timing.json` and a Markdown summary: per interaction and browser, the median and p95 ms from the click or key to the painted outcome, long tasks (Chromium only) and long frames. Add `--check <earlier.json>` to print the change from an earlier run. Run it before and after a change that touches a list, a page or the store, on an idle machine, and compare the two files; two runs' medians differed by up to 7% on interactions over 100 ms, and by up to 6 ms on the faster ones. See `docs/perf/README.md` ("Desktop UI").
- **Prove it fails without the change.** Put the changed component back to `main` (`git show origin/main:<path> > <path>`), run the spec, see it fail, and restore the file.

## Gotchas

- The harness mocks the backend: a passing spec proves the UI, not the core. Pair it with a CLI run from the other feature files.
- Mock data must follow the core's real shapes and texts (`src/dev/harness/mock-packs.ts` copies the core's summaries by hand); a mismatch tests the mock, not the app.
- The real Tauri window is not reachable from Playwright or a browser tool.
