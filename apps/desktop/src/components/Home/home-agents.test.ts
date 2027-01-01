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
      entries: entries(codex, ["described", "described", "omitted", "omitted", "omitted"]),
    },
    false,
    undefined,
  );
  expect(cell).toMatchObject({ sees: 2, seesUnit: "in skill list", noEstimate: false, uses: null });
  expect(cell.notListed).toHaveLength(3);
  expect(cutLine(cell)).toContain("skill-2");

  const grok = homeAgent(
    { id: "grok-build", label: "Grok Build" },
    listing("grok-build"),
    false,
    undefined,
  );
  expect(grok).toMatchObject({ seesUnit: "in its folders", noEstimate: true, nameOnly: null });
  expect(cutLine(grok)).toBeNull();
});

it("keeps name-only skills in a long Claude prompt and makes no cut claim without a budget estimate", () => {
  const claude = listing("claude-code");
  const agent = { id: "claude-code", label: "Claude Code" };
  const known = homeAgent(
    agent,
    {
      ...claude,
      entries: entries(claude, [
        "described",
        "name_only",
        ...Array<"truncated">(12).fill("truncated"),
      ]),
    },
    false,
    undefined,
  );
  expect(cutLine(known)).toMatch(/\bskill-1\b/);
  expect(cutLine(known)).toContain("skill-2");
  expect(cutLine(known)).not.toContain("skill-0");

  const cell = homeAgent(
    agent,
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
