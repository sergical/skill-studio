import { afterAll, afterEach, beforeAll, expect, it, onTestFinished, vi } from "vitest";
import { page, server, userEvent } from "vitest/browser";
import { cleanup, render } from "vitest-browser-react";
import * as stylex from "@stylexjs/stylex";
import { lightSiteTheme } from "../../../../packages/marketing/src/SiteTheme.stylex";
import { LiveScenarioPreview } from "../../../../packages/marketing/src/home/JobsLivePreviews";
import { SCENARIOS } from "../../../../packages/marketing/src/home/jobs-scenarios";
import { FaqSection } from "../../../../packages/marketing/src/home/FaqSection";
import { HeroSurfaceShowcase } from "../../../../packages/marketing/src/home/listing-calc/HeroSurfaceShowcase";
import "../../../../packages/marketing/src/marketing-site.css";

// macOS WebKit uses Option-Tab to include buttons in keyboard navigation.
const tab =
  server.browser === "webkit" && server.platform === "darwin" ? "{Alt>}{Tab}{/Alt}" : "{Tab}";
const tabAwayAndBack = `${tab}{Shift>}${tab}{/Shift}`;

const componentStyles = document.createElement("style");
beforeAll(async () => {
  const response = await fetch("/virtual:stylex.css");
  if (!response.ok) throw new Error("StyleX component CSS did not load");
  componentStyles.textContent = `@layer reset;\n${await response.text()}`;
  document.head.prepend(componentStyles);
});
afterAll(() => componentStyles.remove());
afterEach(cleanup);

it.each(["dark", "light"] as const)(
  "component focus rings survive the global fallback in %s theme instead of losing their offset",
  async (theme) => {
    document.documentElement.dataset.siteTheme = theme;
    await render(
      <div {...stylex.props(theme === "light" && lightSiteTheme)}>
        <FaqSection />
        <HeroSurfaceShowcase theme={theme} onToggleTheme={() => {}} />
      </div>,
    );
    const summary = page.getByText("Which agents does it work with?", { exact: true });
    await summary.click();
    await userEvent.keyboard(tabAwayAndBack);
    expect(getComputedStyle(summary.element()).outlineOffset).toBe("4px");
    await page.getByRole("tab", { name: "CLI" }).click();
    const replay = page.getByRole("button", { name: "Replay" });
    await replay.click();
    await userEvent.keyboard(tabAwayAndBack);
    expect(getComputedStyle(replay.element()).outlineOffset).toBe("1px");
  },
);

it.each(["dark", "light"] as const)(
  "CLI copy command keeps its component ring in %s theme instead of the global color",
  async (theme) => {
    document.documentElement.dataset.siteTheme = theme;
    await render(
      <div {...stylex.props(theme === "light" && lightSiteTheme)}>
        <HeroSurfaceShowcase theme={theme} onToggleTheme={() => {}} />
      </div>,
    );
    await page.getByRole("tab", { name: "CLI" }).click();
    const copy = page.getByRole("button", { name: /copy command/i });
    await userEvent.keyboard(tab);
    await expect.element(copy).toHaveFocus();
    expect(getComputedStyle(copy.element()).outlineOffset).toBe("2px");
  },
);

it.each(["dark", "light"] as const)(
  "the MCP unpark example shows the restored skill and can be replayed by keyboard in %s theme",
  async (theme) => {
    document.documentElement.dataset.siteTheme = theme;
    await render(
      <div {...stylex.props(theme === "light" && lightSiteTheme)}>
        <HeroSurfaceShowcase theme={theme} onToggleTheme={() => {}} />
      </div>,
    );
    await page.getByRole("tab", { name: "MCP Server" }).click();
    await page.getByRole("button", { name: "Show unpark result" }).click();
    const unpark = page.getByRole("button", { name: /skill-studio \/ unpark/ });
    await unpark.click();
    const result = page.getByLabelText("Result of unpark");
    await expect.element(result).toBeVisible();
    expect(JSON.parse(result.element().textContent ?? "")).toMatchObject({
      restored_path: "~/.agents/skills/release-notes",
    });
    await result.click();
    await userEvent.keyboard(tab);
    const replay = page.getByRole("button", { name: "Replay example" });
    await expect.element(replay).toHaveFocus();
    const ring = getComputedStyle(replay.element());
    expect(ring.outlineStyle).toBe("solid");
    expect(ring.outlineColor).toBe(ring.color);
    await userEvent.keyboard("{Enter}");
    await expect.element(unpark).not.toBeInTheDocument();
    await expect.element(page.getByRole("button", { name: "Show unpark result" })).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    await expect.element(unpark).toHaveAttribute("aria-expanded", "false");
    await expect.element(result).not.toBeInTheDocument();
  },
);

it("previews just the selected pack skills and clears copy feedback when the selection changes", async () => {
  const clipboard = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
  onTestFinished(() => {
    clipboard.mockRestore();
  });
  const share = SCENARIOS.find((scenario) => scenario.id === "share")!;
  await render(<LiveScenarioPreview scenario={share} resolved />);
  await page.getByRole("button", { name: `Copy ${share.command}`, exact: true }).click();
  await expect
    .element(page.getByRole("button", { name: `Copied ${share.command}`, exact: true }))
    .toBeVisible();

  await page.getByRole("checkbox", { name: /fixture-greeting/ }).click();
  const selected = page.getByRole("button", { name: /^Copy .*--dry-run/ });
  await expect.element(selected).toBeVisible();
  expect(clipboard).toHaveBeenCalledTimes(1);
  expect(clipboard).toHaveBeenLastCalledWith(share.command);
  await selected.click();
  expect(clipboard).toHaveBeenLastCalledWith(
    `${share.command} --skill fixture-changelog --skill fixture-notes`,
  );
});
