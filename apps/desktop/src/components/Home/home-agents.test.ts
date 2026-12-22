import { expect, it } from "vitest";
import type { HarnessListing, ListingEntry } from "@skill-studio/lib";
import { mockListingReport } from "../../dev/harness/mock-listing";
import { buildHarnessSnapshot } from "../../dev/harness/skill-fixture";
import { homeAgent } from "./home-agents";
import { cutLine } from "./home-asks";

const report = mockListingReport(buildHarnessSnapshot(), {});
const listing = (harness: string) => {
  const row = report.listings.find((r) => r.harness === harness);
  if (!row) throw new Error(`no ${harness} row`);
  return row;
};
const entries = (row: HarnessListing, states: ListingEntry["state"][]) =>
  states.map((state, i) => ({ ...row.entries[0], name: `skill-${i}`, path: `/s/${i}`, state }));

it("counts only the skills an agent's list holds, and says No estimate for an agent without one", () => {
  const codex = listing("codex");
  const cell = homeAgent(
    { id: "codex", label: "Codex" },
    {
      ...codex,
      entries: entries(codex, ["described", "truncated", "omitted", "omitted", "omitted"]),
    },
    false,
    undefined,
  );
  expect(cell).toMatchObject({ sees: 2, seesUnit: "in skill list", noEstimate: false, uses: null });
  expect(cell.notListed).toHaveLength(3);
  expect(cutLine(cell)).toContain("skill-1");
  expect(cutLine(cell)).toContain("skill-2");
  expect(cutLine(cell)).not.toContain("skill-0");

  const cursor = homeAgent({ id: "cursor", label: "Cursor" }, listing("cursor"), false, undefined);
  expect(cursor).toMatchObject({ seesUnit: "in its folders", noEstimate: true, nameOnly: null });
  expect(cutLine(cursor)).toBeNull();
});

it("makes no cut claim or park advice when Claude's model window is unknown, and counts only skills found in its folders", () => {
  const claude = listing("claude-code");
  const cell = homeAgent(
    { id: "claude-code", label: "Claude Code" },
    {
      ...claude,
      uses_default_context_window: true,
      entries: [
        ...entries(claude, ["truncated", "name_only", "omitted"]),
        // Known only from a recorded session: it is in no folder.
        { ...claude.entries[0], name: "bundled", path: null, scanned: false, state: "described" },
      ],
    },
    false,
    undefined,
  );
  expect(cell).toMatchObject({ sees: 3, noEstimate: true, nameOnly: null, notListed: null });
  expect(cutLine(cell)).toBeNull();
});
