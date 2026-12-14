// @vitest-environment happy-dom

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";

import { TRIAL_PROMPT } from "../trial-prompt";
import { CopyAgentPromptButton } from "./HeroParts";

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
