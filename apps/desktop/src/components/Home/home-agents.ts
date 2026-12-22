// ============================================================================
// home-agents - What Home says about each set-up agent (what it sees, what its
// skill list cuts, its uses this week), the week's uses per day and the skills
// used most in that week.
// ============================================================================

import type { HarnessListing, SkillSnapshot } from "@skill-studio/lib";
import { hasBudgetEstimate, listedEntries } from "../Listing/client-allocation";

export interface HomeAgent {
  id: string;
  label: string;
  /** Skills behind `seesUnit`; null until its listing is read. */
  sees: number | null;
  /** What `sees` counts: the skill list only when there is an estimate to stand behind. */
  seesUnit: "in skill list" | "in its folders";
  /** True when the listing is read and has no budget estimate, so nothing can be called cut. */
  noEstimate: boolean;
  /** Null when this agent has no budget estimate. */
  shortened: string[] | null;
  nameOnly: string[] | null;
  notListed: string[] | null;
  /** Uses this week; null when no history record names this agent. */
  uses: number | null;
  historyNote?: string | null;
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
  hasHistory: boolean,
  weekUses: number[] | undefined,
  historyNote?: string | null,
): HomeAgent {
  const estimated = listing !== undefined && hasBudgetEstimate(listing);
  const offered = (listing?.entries ?? []).filter((e) => e.state !== "hidden");
  // Not listed skills are out of the list; without an estimate, the count is what its folders
  // hold, so an entry known only from a recorded session is left out.
  const sees = !listing
    ? null
    : estimated
      ? listedEntries(listing).length
      : offered.filter((e) => e.scanned).length;
  return {
    id: agent.id,
    label: agent.label,
    sees,
    seesUnit: estimated ? "in skill list" : "in its folders",
    noEstimate: listing !== undefined && !estimated,
    shortened: estimated ? namesIn(offered, "truncated") : null,
    nameOnly: estimated ? namesIn(offered, "name_only") : null,
    notListed: estimated ? namesIn(offered, "omitted") : null,
    historyNote,
    uses: hasHistory ? (weekUses ?? []).reduce((a, b) => a + b, 0) : null,
  };
}

/** Uses per day for the last `days` days (oldest first), from the hourly history of `agents`
 * (every agent when undefined): in total, per agent and per skill. Each day has a one-letter
 * weekday label for the axis and its full name ("Tuesday") for a tooltip. */
export function dailyUses(
  snapshot: SkillSnapshot,
  agents: readonly string[] | undefined,
  days = 7,
) {
  // Days are the user's local days, so an evening use lands on the day it happened.
  // Each moment uses its own offset, so a use before a daylight-saving change keeps its day.
  const localDay = (ms: number) =>
    Math.floor((ms - new Date(ms).getTimezoneOffset() * 60_000) / 86_400_000);
  const start = localDay(Date.parse(snapshot.scanned_at)) - days + 1;
  const total = Array.from({ length: days }, () => 0);
  const byAgent = new Map<string, number[]>();
  const bySkill = new Map<string, number>();
  const kept = agents && new Set(agents);
  for (const stats of snapshot.invocations) {
    for (const hour of stats.by_hour) {
      if (kept && !kept.has(hour.harness)) continue;
      const day = localDay(hour.hour * 3_600_000) - start;
      if (day < 0 || day >= days) continue;
      total[day] += hour.count;
      bySkill.set(stats.skill, (bySkill.get(stats.skill) ?? 0) + hour.count);
      const agent = byAgent.get(hour.harness) ?? Array.from({ length: days }, () => 0);
      agent[day] += hour.count;
      byAgent.set(hour.harness, agent);
    }
  }
  const scan = new Date(snapshot.scanned_at);
  const dates = Array.from(
    { length: days },
    (_, i) => new Date(scan.getFullYear(), scan.getMonth(), scan.getDate() - (days - 1 - i), 12),
  );
  const labels = dates.map((date) => date.toLocaleDateString(undefined, { weekday: "narrow" }));
  const names = dates.map((date) => date.toLocaleDateString(undefined, { weekday: "long" }));
  return { total, byAgent, bySkill, labels, names };
}

/** The `limit` skills with the most uses in `bySkill` (`dailyUses`' week), most used first. Only
 * skills an agent still reads are listed: a parked or removed skill has no row on Skills either. */
export function mostUsed(snapshot: SkillSnapshot, bySkill: ReadonlyMap<string, number>, limit = 6) {
  const live = new Set(snapshot.skills.flatMap((skill) => (skill.parked ? [] : [skill.name])));
  return [...bySkill]
    .filter(([name, uses]) => uses > 0 && live.has(name))
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .slice(0, limit)
    .map(([name, uses]) => ({ name, uses }));
}
