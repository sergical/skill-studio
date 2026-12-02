import { defineConfig, devices } from "@playwright/test";

// `pnpm --filter skill-studio run perf:ui` (scripts/perf-ui.mjs) runs this; see docs/perf/README.md.
// It times the main interactions on the dev harness, so it stays out of `test:e2e`.
//
// The app is a development build served as files, as the Tauri window loads it: Vite's dev
// server would add its module transforms to every page load. The harness needs a development
// build (`import.meta.env.DEV`), so React runs its development build too: compare one run with
// another, not with the packaged app.
const PORT = Number(process.env.PERF_UI_PORT ?? 1450);
const DIST = "test-results/perf-ui/dist";

export default defineConfig({
  testDir: "./e2e/perf",
  testMatch: "**/*.perf.ts",
  outputDir: "test-results/perf-ui/playwright",
  // One page at a time, in order, so runs do not compete for the CPU.
  workers: 1,
  fullyParallel: false,
  retries: 0,
  forbidOnly: !!process.env.CI,
  timeout: 120_000,
  reporter: process.env.CI ? "github" : "list",
  use: {
    baseURL: `http://localhost:${PORT}`,
    trace: "retain-on-failure",
  },
  projects: [
    {
      name: "webkit",
      use: { ...devices["Desktop Safari"], viewport: { width: 1280, height: 800 } },
    },
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"], viewport: { width: 1280, height: 800 } },
    },
  ],
  webServer: {
    command: `pnpm exec vite build --mode development --outDir ${DIST} --emptyOutDir --logLevel warn && pnpm exec vite preview --outDir ${DIST} --port ${PORT} --strictPort`,
    env: { NODE_ENV: "development" },
    url: `http://localhost:${PORT}`,
    // Always this checkout's build: a server left from another worktree would time its code.
    reuseExistingServer: false,
    timeout: 180_000,
  },
});
