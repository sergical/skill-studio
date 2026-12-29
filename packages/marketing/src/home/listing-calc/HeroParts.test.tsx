// @vitest-environment happy-dom

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";

import { countSiteClicks } from "../../site-click-counts";
import { TRIAL_PROMPT } from "../trial-prompt";
import { CopyAgentPromptButton, DownloadButton, SetupLinks } from "./HeroParts";

afterEach(() => {
  vi.restoreAllMocks();
  cleanup();
});

it("offers the assessment for manual copying when access is denied and copies it on retry", async () => {
  const user = userEvent.setup();
  render(<CopyAgentPromptButton />);
  const copy = screen.getByRole("button", { name: /copy agent prompt/i });
  vi.spyOn(navigator.clipboard, "writeText").mockRejectedValueOnce(
    new DOMException("Denied", "NotAllowedError"),
  );

  await user.click(copy);
  const manual = await screen.findByRole("tooltip", { name: /manual/i });
  expect(manual.textContent).toContain(TRIAL_PROMPT);

  await user.click(copy);
  expect(await navigator.clipboard.readText()).toBe(TRIAL_PROMPT);
  expect(screen.getByRole("button", { name: /copied/i })).toBeTruthy();
  expect(screen.queryByRole("tooltip", { name: /manual/i })).toBeNull();
});

it("counts which download and which prompt a visitor chose, and no other click", async () => {
  const count = vi.fn();
  countSiteClicks({ count });
  const user = userEvent.setup();
  render(
    <>
      <CopyAgentPromptButton />
      <DownloadButton />
      <SetupLinks />
    </>,
  );
  await user.click(screen.getByRole("button", { name: /copy agent prompt/i }));
  await user.click(screen.getByRole("link", { name: "Download for macOS" }));
  await user.click(screen.getByRole("link", { name: "Intel build" }));
  await user.click(screen.getByRole("button", { name: /send to my mac/i }));

  expect(count.mock.calls.map(([name, , options]) => [name, options.attributes])).toEqual([
    ["skill_studio.site.copy_command", { command: "trial_prompt" }],
    ["skill_studio.site.download", { chip: "apple_silicon" }],
    ["skill_studio.site.download", { chip: "intel" }],
  ]);
});
