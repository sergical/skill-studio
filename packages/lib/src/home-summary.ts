// ============================================================================
// Skill Studio - home-summary
// Pure helpers behind Home's agents, unused skills and attention groups, kept
// separate from HomeView.tsx so they're unit-testable without React.
// ============================================================================

import { issueAttentionCategory } from "./skill-attention";
import { FIRST_CLASS_AGENTS, agentsCoveredByDeployment } from "./skill-health";
import type { HealthIssue } from "./skill-health";
import { ownSkillsView } from "./skill-plugin-partition";
import type { InstalledSkill, SkillInvocationStats, SkillSnapshot } from "./skill-types";

/**
 * Which of `FIRST_CLASS_AGENTS` at least one own deployment in the snapshot
 * gives coverage for, in `FIRST_CLASS_AGENTS` order. Coverage, not literal
 * deployments: a skill in the shared `.agents/skills` root is readable by
 * every shared-root reader (Codex, OpenCode, pi, ...) even with no
 * harness-specific deployment - see `agentsCoveredByDeployment`.
 */
export function harnessesPresent(snapshot: SkillSnapshot): string[] {
  const own = ownSkillsView(snapshot.skills);
  const present = new Set<string>();
  for (const skill of own) {
    for (const deployment of skill.deployments) {
      for (const agent of agentsCoveredByDeployment(deployment.agent)) {
        present.add(agent);
      }
    }
  }
  return FIRST_CLASS_AGENTS.filter((agent) => present.has(agent));
}

/**
 * Each skill's uses in the last 30 days, by `agents` only when given: the agents the user keeps.
 * The Skills row count, its "Most used" sort and the unused rule all read these numbers, so a
 * skill listed as unused never shows a use.
 */
export function usesIn30DaysBySkill(
  invocations: SkillInvocationStats[],
  agents?: readonly string[],
): Map<string, number> {
  return new Map(
    invocations.map((stat) => [
      stat.skill,
      agents
        ? Object.entries(stat.by_harness_30_days).reduce(
            (sum, [agent, count]) => (agents.includes(agent) ? sum + count : sum),
            0,
          )
        : stat.last_30_days,
    ]),
  );
}

export type SkillHistory = Pick<
  SkillSnapshot,
  "invocations" | "agents_with_history" | "history_status"
>;

const HISTORY_LABELS = {
  no_files: "No local history found",
  indexing: "Reading history…",
  skipped_records: "Some records skipped",
  unreadable: "Couldn’t read all history",
  disabled: "History turned off",
} satisfies Record<NonNullable<SkillHistory["history_status"]>[string], string>;

export function historyNote(history: SkillHistory, agent: string): string | null {
  const status = history.history_status?.[agent];
  if (status) return HISTORY_LABELS[status];
  return agentsWithHistory(history).has(agent) ? null : "No skill activity in 30 days";
}

/** Older snapshots only recorded agents in the per-skill activity totals. */
export function agentsWithHistory(history: SkillHistory): Set<string> {
  if (history.agents_with_history != null) return new Set(history.agents_with_history);
  const agents = new Set<string>();
  for (const row of history.invocations) {
    for (const [agent, count] of Object.entries(row.by_harness_30_days)) {
      if (count > 0) agents.add(agent);
    }
    for (const hour of row.by_hour ?? []) agents.add(hour.harness);
  }
  return agents;
}

/** What the 30-day history can say about one skill: core's `UsageState`. */
export type SkillUsageIn30Days = "used" | "unused" | "no-readable-history";

/**
 * Core's `skill_usage_state` (crates/skill-studio-core/src/skill_health.rs), over the history and
 * the agents that load the skill (`skill.health.readers`, from the core scan): used with a use;
 * else unused with evidence and no read gaps for its readers. The
 * shared cases in `usage-state-cases.json` hold both to the same answers.
 */
export function usageState(
  uses: number,
  readers: readonly string[],
  agentsWithReadableHistory: ReadonlySet<string>,
  status?: Readonly<Record<string, string | undefined>>,
): SkillUsageIn30Days {
  if (uses > 0) return "used";
  if (readers.some((id) => status?.[id] && status[id] !== "no_files")) return "no-readable-history";
  return readers.some((agent) => agentsWithReadableHistory.has(agent))
    ? "unused"
    : "no-readable-history";
}

/**
 * The one rule for "unused" (`usageState`) over the snapshot's history. `agents`, when given, are
 * the agents the user keeps: an agent they turned off adds no use and no history, even while its
 * records are still in the snapshot. Returns a classifier so a caller checking many skills reads
 * `invocations` once.
 */
export function skillUsageIn30Days(
  history: SkillHistory,
  agents?: readonly string[],
): (skill: InstalledSkill) => SkillUsageIn30Days {
  const usesBySkill = usesIn30DaysBySkill(history.invocations, agents);
  const status =
    agents && history.history_status
      ? Object.fromEntries(
          Object.entries(history.history_status).filter(([id]) => agents.includes(id)),
        )
      : history.history_status;
  const readable = new Set(
    [...agentsWithHistory(history)].filter((id) => !agents || agents.includes(id)),
  );
  return (skill) =>
    usageState(usesBySkill.get(skill.name) ?? 0, skill.health?.readers ?? [], readable, status);
}

/**
 * Own skills with no use in the last 30 days by `skillUsageIn30Days` (from the history of
 * `agents` only, when given), model-invocable (`"both"` or `"model-only"`) first, then
 * `"user-only"`, alphabetical within each group - the order Home's park prompt and Learn's
 * "unused" section list them in.
 */
export function unusedSkills(
  skills: InstalledSkill[],
  history: SkillHistory,
  agents?: readonly string[],
): InstalledSkill[] {
  const usage = skillUsageIn30Days(history, agents);
  const own = ownSkillsView(skills).filter((skill) => usage(skill) === "unused");

  return own.sort((a, b) => {
    const aModelInvocable = a.invocation !== "user-only";
    const bModelInvocable = b.invocation !== "user-only";
    if (aModelInvocable !== bModelInvocable) return aModelInvocable ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
}

/** Home's Broken and Warnings issues, split by `issueAttentionCategory`. */
export interface HomeAttentionGroups {
  broken: HealthIssue[];
  warnings: HealthIssue[];
}

/** Splits `issues` into Broken and Warnings, by the category the Skills page groups them under. */
export function attentionGroups(issues: HealthIssue[]): HomeAttentionGroups {
  const groups: HomeAttentionGroups = { broken: [], warnings: [] };
  for (const issue of issues) {
    if (issueAttentionCategory(issue) === "broken") groups.broken.push(issue);
    else groups.warnings.push(issue);
  }
  return groups;
}
