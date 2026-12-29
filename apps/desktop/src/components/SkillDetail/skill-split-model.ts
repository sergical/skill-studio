// ============================================================================
// Skill Studio - skill-split-model
// Pure helpers for the "Split into harness folders…" dialog: which harnesses
// it offers, which start checked, and which folders the split will write.
// ============================================================================

import { FOLDERS_ALSO_READ, INSTALL_HARNESSES, agentDisplayName } from "@skill-studio/lib";
import type { AgentId, SplitCopy } from "@skill-studio/lib";
import type { LocationRow, ScopeGroup } from "./skill-location-status";

/** Every harness the core `split` op can write a copy for, in dialog order. */
export const SPLIT_HARNESSES: AgentId[] = INSTALL_HARNESSES.map((row) => row.id);

/** Same text as the core's `ops_split::SPLIT_UPDATE_NOTE`, shown before the split runs. */
export const SPLIT_UPDATE_NOTE =
  "npx skills update only updates the Universal copy. Skill Studio updates unedited copies from the same source. Undo updates from Activity. Copies from another source stay unchanged and keep Update available.";

/** Harnesses that read the scope's Universal folder now - the dialog checks these first. */
export function splitReaders(group: ScopeGroup): AgentId[] {
  const reading = new Set<AgentId>();
  for (const row of group.rows) {
    if (row.kind === "reader" || row.kind === "link") reading.add(row.harness);
  }
  return SPLIT_HARNESSES.filter((harness) => reading.has(harness));
}

/** The agents not checked that still have the skill after the split of a scope with these `rows`:
 * a real copy of their own stays, or they also read the folder of an agent that has one. An agent
 * whose own setting has the skill off does not. */
export function splitKeepers(
  checked: ReadonlySet<AgentId>,
  rows: readonly LocationRow[],
): AgentId[] {
  const hasCopy = (agent: AgentId) =>
    checked.has(agent) || rows.some((row) => row.kind === "copy" && row.harness === agent);
  const isOff = (agent: AgentId) =>
    rows.some(
      (row) =>
        row.kind !== "plugin" &&
        row.harness === agent &&
        row.conditions.some((condition) => condition.agentSetting),
    );
  return SPLIT_HARNESSES.filter(
    (agent) =>
      !checked.has(agent) &&
      !isOff(agent) &&
      (hasCopy(agent) || (FOLDERS_ALSO_READ.get(agent) ?? []).some(hasCopy)),
  );
}

interface SplitFolderRow {
  harness: AgentId;
  label: string;
  path: string;
}

/** The folders a split writes for the checked harnesses, in `SPLIT_HARNESSES` order. */
export function splitFolderRows(
  targets: SplitCopy[],
  checked: ReadonlySet<AgentId>,
): SplitFolderRow[] {
  const pathByHarness = new Map(targets.map((target) => [target.harness, target.path]));
  return SPLIT_HARNESSES.flatMap((harness) => {
    const path = pathByHarness.get(harness);
    if (!checked.has(harness) || path === undefined) return [];
    return [{ harness, label: agentDisplayName(harness), path }];
  });
}
