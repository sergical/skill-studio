// @vitest-environment happy-dom
import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import type { PackActionReport } from "@skill-studio/lib";
import { useAppStore } from "../../store/appStore";
import { PackPlanDialog } from "./PackPlanDialog";

const initial = useAppStore.getState();

afterEach(() => {
  cleanup();
  useAppStore.setState(initial, true);
});
it("removing a pack from two projects with the same folder name tells them apart", async () => {
  const plan: PackActionReport = {
    dry_run: true,
    summary: "",
    steps: ["/work/client/app", "/work/personal/app"].map((project) => ({
      source: "owner/repo",
      skill: "review",
      scope: { scope: "project", project },
      action: "remove",
      state: { state: "planned" },
    })),
  };
  useAppStore.setState({ runPackAction: async () => plan });
  render(<PackPlanDialog intent={{ kind: "remove", source: "owner/repo" }} onClose={() => {}} />);

  const steps = await screen.findByRole("list", { name: "Steps" });
  expect(within(steps).getByText("client/app")).toBeTruthy();
  expect(within(steps).getByText("personal/app")).toBeTruthy();
});
