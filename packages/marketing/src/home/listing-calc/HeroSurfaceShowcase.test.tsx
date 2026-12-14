// @vitest-environment happy-dom

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { HeroSurfaceShowcase } from "./HeroSurfaceShowcase";

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("copies the selected CLI command and keeps its selection separate from MCP setup", async () => {
  const user = userEvent.setup();
  render(<HeroSurfaceShowcase theme="dark" desktop={null} />);

  await user.click(screen.getByRole("tab", { name: /CLI/ }));
  await user.click(screen.getByRole("button", { name: /usage/i }));
  const copy = screen.getByRole("button", { name: /^Copy command/, description: /\busage\b/ });
  await user.click(copy);
  expect(await navigator.clipboard.readText()).toMatch(/\busage\b/);
  expect(screen.getByRole("button", { name: "Copied command" })).toBeTruthy();

  await user.click(screen.getByRole("tab", { name: /MCP/ }));
  expect(screen.getByRole("button", { name: "Copy MCP setup prompt" })).toBeTruthy();

  await user.click(screen.getByRole("tab", { name: /CLI/ }));
  expect(screen.getByRole("button", { name: /usage/i, pressed: true })).toBeTruthy();
});
