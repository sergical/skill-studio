import { defineConfig, devices } from "@playwright/test";

// Worktrees run their harness at the same time and the server is reused, so each run on a
// shared machine sets its own E2E_PORT; otherwise one worktree's tests run another's code.
const PORT = Number(process.env.E2E_PORT ?? 1440);

// The whole app on the dev harness (`src/dev/harness`), driven with real key presses. WebKit is
// the engine the Tauri window uses on macOS; Chromium catches the cases where they differ.
const config = defineConfig({
  testDir: "./e2e",
  testMatch: "**/*.e2e.ts",
  // TEMPORARY PROBE for issues #1176 and #1155. Never merge.
  grep: /a fork whose edits overlap|PROBE|coverage grid on 1,000 skills/,
  globalSetup: "./e2e/warm-up.ts",
  forbidOnly: !!process.env.CI,
  retries: 0,
  // Each test opens its own page on its own harness state, so tests in one file can run at the
  // same time, and CI shards split by test, not by file. CI uses one worker per core.
  fullyParallel: true,
  workers: process.env.CI ? "100%" : undefined,
  reporter: process.env.CI ? "github" : "list",
  use: {
    baseURL: `http://localhost:${PORT}`,
    trace: "retain-on-failure",
  },
  projects: [
    {
      name: "webkit",
      repeatEach: Number(process.env.PROBE_REPEAT ?? 300),
      use: { ...devices["Desktop Safari"], viewport: { width: 1280, height: 800 } },
    },
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"], viewport: { width: 1280, height: 800 } },
    },
  ],
  webServer: {
    command: `pnpm exec vite --port ${PORT} --strictPort`,
    url: `http://localhost:${PORT}`,
    reuseExistingServer: !process.env.CI,
  },
});

// Contact sheets for verify-screen-states. Keep them out of the default suite so skipped junk
// does not pad the run; when SCREEN_STATES is set, discover them so the skill can pass the
// file path on the command line.
if (!process.env.SCREEN_STATES) {
  config.testIgnore = ["**/screen-states*.e2e.ts"];
}

export default config;
