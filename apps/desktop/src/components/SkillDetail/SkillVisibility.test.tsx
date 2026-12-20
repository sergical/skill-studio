// @vitest-environment happy-dom
import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { buildHarnessSnapshot } from "../../dev/harness/skill-fixture";
import { mockListingReport } from "../../dev/harness/mock-listing";
import { listingReportKey, useAppStore } from "../../store/appStore";
import { currentListingRequest } from "../../hooks/useStoreReports";
import { SkillVisibility } from "./SkillVisibility";

const initial = useAppStore.getState();
afterEach(() => {
  cleanup();
  useAppStore.setState(initial, true);
});
/** The Agents section's row for Codex. */
async function codexRow() {
  const list = await screen.findByRole("list", { name: "Agents" });
  return within(list)
    .getAllByRole("listitem")
    .find((item) => item.textContent?.startsWith("Codex"))!;
}

it("does not claim an agent with recent uses is missing from a list that failed to load", async () => {
  const snapshot = buildHarnessSnapshot();
  const skill = snapshot.skills[0]!;
  let read = false;
  useAppStore.setState({
    readListing: async () => {
      read = true;
      throw new Error("Skill list read failed");
    },
  });
  render(
    <SkillVisibility
      skill={skill}
      deployment={skill.deployments[0]!}
      history={{
        invocations: [
          {
            skill: skill.name,
            last_24_hours: 0,
            last_7_days: 3,
            last_14_days: 3,
            last_30_days: 3,
            last_used: null,
            by_project_30_days: {},
            by_day: {},
            by_harness_30_days: { codex: 3 },
            by_trigger_30_days: { user: 0, agent: 3, file_read: 0 },
            by_hour: [],
          },
        ],
      }}
      listingScope="global"
    />,
  );
  await vi.waitFor(() => expect(read).toBe(true));
  await screen.findByText("Skill list read failed");
  const row = await codexRow();
  expect(row.textContent).toContain("3 uses");
  expect(row.textContent).not.toContain("Not in its list");
});

it("says the list was not read when a refresh fails after an earlier report", async () => {
  const snapshot = buildHarnessSnapshot();
  const skill = snapshot.skills[0]!;
  const cached = mockListingReport(snapshot, {});
  const paths = new Set(skill.deployments.map((copy) => copy.path));
  for (const row of cached.listings)
    row.entries = row.entries.filter((entry) => !entry.path || !paths.has(entry.path));
  let read = false;
  useAppStore.setState({
    listingReports: {
      [listingReportKey(currentListingRequest(null))]: { data: cached, refreshing: false },
    },
    readListing: async () => {
      read = true;
      throw new Error("Skill list read failed");
    },
  });
  render(
    <SkillVisibility
      skill={skill}
      deployment={skill.deployments[0]!}
      history={{
        invocations: [
          {
            skill: skill.name,
            last_24_hours: 0,
            last_7_days: 3,
            last_14_days: 3,
            last_30_days: 3,
            last_used: null,
            by_project_30_days: {},
            by_day: {},
            by_harness_30_days: { codex: 3 },
            by_trigger_30_days: { user: 0, agent: 3, file_read: 0 },
            by_hour: [],
          },
        ],
      }}
      listingScope="global"
    />,
  );
  await vi.waitFor(() => expect(read).toBe(true));
  await screen.findByText("Skill list read failed");
  const row = await codexRow();
  expect(row.textContent).toContain("List not read");
  expect(row.textContent).not.toContain("Not in its list");
});

it("marks a listed agent's row as from an earlier read when a refresh fails", async () => {
  const snapshot = buildHarnessSnapshot();
  const cached = mockListingReport(snapshot, {});
  const entry = cached.listings
    .find((row) => row.harness === "codex")!
    .entries.find((item) => item.path && item.scanned)!;
  const skill = snapshot.skills.find((item) =>
    item.deployments.some((copy) => copy.path === entry.path),
  )!;
  let read = false;
  useAppStore.setState({
    listingReports: {
      [listingReportKey(currentListingRequest(null))]: { data: cached, refreshing: false },
    },
    readListing: async () => {
      read = true;
      throw new Error("Skill list read failed");
    },
  });
  render(
    <SkillVisibility
      skill={skill}
      deployment={skill.deployments.find((copy) => copy.path === entry.path)!}
      listingScope="global"
    />,
  );
  await vi.waitFor(() => expect(read).toBe(true));
  await screen.findByText("Skill list read failed");
  expect((await codexRow()).textContent).toContain("From an earlier read");
});
