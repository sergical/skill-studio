// @vitest-environment happy-dom
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, it } from "vitest";
import type { SkillEvent } from "@skill-studio/lib";
import { SkillHistorySection } from "./SkillHistorySection";

function event(kind: string): SkillEvent {
  return {
    id: `event-${kind}`,
    ts: "2026-11-01T00:00:00Z",
    kind,
    skill: `skill-${kind}`,
    status: "done",
    restorable: false,
    force_restorable: false,
    harness: null,
    project_path: null,
    reverted_by: null,
    scope: "global",
    backup_path: "/fixture/backup",
  };
}
afterEach(() => {
  cleanup();
  clearMocks();
});

it("Reveal in Finder on an Activity row opens that event's backup folder", async () => {
  const revealed: unknown[] = [];
  mockIPC((command, args) => {
    if (command === "list_skill_events") return { events: [event("remove"), event("install")] };
    if (command === "reveal_skill_backup") {
      revealed.push(args);
      return;
    }
    throw new Error(`Unexpected ${command}`);
  });
  const user = userEvent.setup();
  render(<SkillHistorySection />);
  const buttons = await screen.findAllByRole("button", { name: "Reveal in Finder" });
  await user.click(buttons[1]);
  expect(revealed).toEqual([{ eventId: "event-install" }]);
});
it("a failed Park row explains unavailable restore without promising Unpark or gives an action for a move that failed", async () => {
  mockIPC((command) => {
    if (command === "list_skill_events")
      return { events: [{ ...event("park"), status: "failed" }] };
    if (command === "reveal_skill_backup") return;
    throw new Error(`Unexpected ${command}`);
  });
  const user = userEvent.setup();
  render(<SkillHistorySection />);
  expect(await screen.findByText("This event has no saved change to restore.")).toBeTruthy();
  expect(screen.queryByText("Unpark the skill to reverse this.")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Reveal in Finder" }));
});
