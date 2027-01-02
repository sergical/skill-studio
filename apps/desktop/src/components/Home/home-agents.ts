// ============================================================================
// home-agents - What Home says about the kept agents: what each one's skill
// list cuts, and how often they used a skill this week.
// ============================================================================

import type { HarnessListing, SkillSnapshot } from "@skill-studio/lib";
import { hasBudgetEstimate } from "../Listing/client-allocation";

/** What one agent's skill list cuts. Null lists: there is no budget estimate to stand behind. */
export interface HomeAgent {
  id: string;
  label: string;
  shortened: string[] | null;
  nameOnly: string[] | null;
  notListed: string[] | null;
}

/** The names of the entries in `state`. */
function namesIn(
  entries: HarnessListing["entries"],
  state: HarnessListing["entries"][number]["state"],
) {
  return entries.flatMap((e) => (e.state === state ? [e.name] : []));
}

export function homeAgent(
  agent: { id: string; label: string },
  listing: HarnessListing | undefined,
): HomeAgent {
  const estimated = listing !== undefined && hasBudgetEstimate(listing);
  return {
    id: agent.id,
    label: agent.label,
    shortened: estimated ? namesIn(listing.entries, "truncated") : null,
    nameOnly: estimated ? namesIn(listing.entries, "name_only") : null,
    notListed: estimated ? namesIn(listing.entries, "omitted") : null,
  };
}

/** The skills at least one agent's list cuts. A skill two agents cut counts once. */
export function cutSkillCount(agents: readonly HomeAgent[]): number {
  return new Set(
    agents.flatMap((a) => [...(a.shortened ?? []), ...(a.nameOnly ?? []), ...(a.notListed ?? [])]),
  ).size;
}

/** Uses in the last seven local days, by `agents` only. */
export function usesThisWeek(snapshot: SkillSnapshot, agents: readonly string[]): number {
  const kept = new Set(agents);
  const scan = new Date(snapshot.scanned_at);
  const start = new Date(scan.getFullYear(), scan.getMonth(), scan.getDate() - 6).getTime();
  let uses = 0;
  for (const stats of snapshot.invocations)
    for (const hour of stats.by_hour)
      if (kept.has(hour.harness) && hour.hour * 3_600_000 >= start) uses += hour.count;
  return uses;
}
