// ============================================================================
// Skill Studio - skill-split-model
// Pure helpers for the "Split into harness folders…" dialog: which harnesses
// it offers, which start checked, and which folders the split will write.
// ============================================================================

import { FOLDERS_ALSO_READ, INSTALL_HARNESSES, agentDisplayName } from "@skill-studio/lib";
import type { AgentId, SplitCopy } from "@skill-studio/lib";
import type { ScopeGroup } from "./skill-location-status";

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

/** Agents with a real copy of their own in the scope, which a split leaves in place. */
export function agentsWithOwnCopy(group: ScopeGroup | undefined): AgentId[] {
  return (group?.rows ?? []).flatMap((row) => (row.kind === "copy" ? [row.harness] : []));
}

/** The agents not checked that still have the skill after the split: their own copy stays, or
 * they also read the folder of an agent that has one. */
export function splitKeepers(
  checked: ReadonlySet<AgentId>,
  withOwnCopy: readonly AgentId[],
): AgentId[] {
  const hasCopy = (agent: AgentId) => checked.has(agent) || withOwnCopy.includes(agent);
  return SPLIT_HARNESSES.filter(
    (agent) =>
      !checked.has(agent) && (hasCopy(agent) || (FOLDERS_ALSO_READ.get(agent) ?? []).some(hasCopy)),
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
