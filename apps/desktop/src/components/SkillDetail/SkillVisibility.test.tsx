// @vitest-environment happy-dom
import { cleanup, render, screen, within } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, it, vi } from "vitest";
import type { UsageAnswer } from "@skill-studio/lib";
import { buildHarnessSnapshot } from "../../dev/harness/skill-fixture";
import { mockListingReport } from "../../dev/harness/mock-listing";
import { listingReportKey, useAppStore } from "../../store/appStore";
import { currentListingRequest } from "../../hooks/useStoreReports";
import { SkillVisibility } from "./SkillVisibility";

const initial = useAppStore.getState();
afterEach(() => {
  cleanup();
  clearMocks();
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

it("keeps advice for two uses in the same session and reuses it when the skill reopens", async () => {
  const snapshot = buildHarnessSnapshot();
  const skill = snapshot.skills[0]!;
  const history = {
    invocations: [
      {
        ...snapshot.invocations[0]!,
        skill: skill.name,
        last_30_days: 2,
        by_harness_30_days: { codex: 2 },
        by_trigger_30_days: { user: 0, agent: 2, file_read: 0 },
      },
    ],
  };
  let comparisons = 0;
  mockIPC((command) => {
    if (command !== "skill_usage_compare") throw new Error(`unexpected command ${command}`);
    comparisons += 1;
    return {
      window: { days: 30, since: snapshot.scanned_at },
      by: "skill",
      uses: 1,
      used: 1,
      not_used: 0,
      rows: [
        {
          skill: skill.name,
          uses: 1,
          compare: {
            advice: "keep",
            why: "Used once in 30 days.",
            agents: { codex: { uses: 1, chose: 1 } },
          },
        },
      ],
    } satisfies UsageAnswer;
  });
  useAppStore.setState({ readListing: async () => mockListingReport(snapshot, {}) });
  const page = (
    <SkillVisibility skill={skill} deployment={skill.deployments[0]!} history={history} />
  );
  const first = render(page);
  const advice = await screen.findByRole("group", { name: "Advice" });
  expect(advice.textContent).toContain("Keep");
  expect(advice.textContent).not.toContain("once");
  const row = await codexRow();
  expect(row.textContent).toContain("2 uses");
  expect(row.textContent).not.toContain("chose 1");
  first.unmount();
  render(page);
  expect((await screen.findByRole("group", { name: "Advice" })).textContent).toContain("Keep");
  expect(comparisons).toBe(1);
});
