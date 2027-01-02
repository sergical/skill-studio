// The harness answer for `skill_usage_compare`: the fixture's own use counts, with advice that
// names an agent for a skill Codex ignores. Enough for the skill page's flow.

import type { SkillCompare, SkillSnapshot, UsageAnswer } from "@skill-studio/lib";

// Sample all-agent answers for the unused review. A skill can be used outside
// the agents selected for Home, or referenced even without a recorded use.
const examples = new Map<string, SkillCompare>(
  Object.entries<SkillCompare>({
    "changelog-draft": {
      advice: "park",
      why: "No agent used it in 30 days, and no skill points to it.",
      agents: {},
      days_here: 45,
    },
    "dependency-upgrade-plan": {
      advice: "keep",
      why: "No uses, but code-review points to it.",
      agents: {},
      linked_from: ["code-review"],
    },
    "internal-runbook": {
      advice: "not_enough_evidence",
      why: "No uses, but it is only 6 days old here.",
      agents: {},
      days_here: 6,
    },
    "schema-migration-check": {
      advice: "make_visible",
      advice_agent: "codex",
      why: "Codex never used it, but lists only its name.",
      agents: { codex: { uses: 0, listed_as: "name_only" } },
      linked_from: ["code-review"],
    },
  }),
);

export function mockUsageCompare(
  snapshot: SkillSnapshot,
  review: boolean,
  compareUnused?: (unused: string[], used: string[]) => Map<string, SkillCompare>,
): UsageAnswer {
  const own = snapshot.skills.filter((s) => !s.parked && s.source_kind !== "plugin");
  const usedNames = new Set(snapshot.invocations.map((s) => s.skill));
  const unusedAnswers = compareUnused?.(
    own.flatMap((s) => (usedNames.has(s.name) ? [] : [s.name])),
    own.flatMap((s) => (usedNames.has(s.name) ? [s.name] : [])),
  );
  const rows = snapshot.skills.map((skill): UsageAnswer["rows"][number] => {
    const stats = snapshot.invocations.find((s) => s.skill === skill.name);
    const uses = stats?.by_harness_30_days ?? {};
    const ignored = (uses["claude-code"] ?? 0) > 0 && !uses.codex;
    return {
      skill: skill.name,
      uses: stats?.last_30_days ?? 0,
      compare:
        unusedAnswers?.get(skill.name) ??
        ((review && !stats?.last_30_days && examples.get(skill.name)) || {
          advice: ignored ? "turn_off" : stats?.last_30_days ? "keep" : "not_enough_evidence",
          advice_agent: ignored ? "codex" : null,
          why: ignored
            ? `Codex shows it in full and never used it; other agents used it ${stats?.last_30_days} times.`
            : stats?.last_30_days
              ? "Used in 30 days."
              : "No skill activity recorded for the agents that can use it.",
          agents: Object.fromEntries(
            Object.entries(uses).map(([agent, count]) => [agent, { uses: count, chose: count }]),
          ),
          days_here: 45,
          linked_from: [],
        }),
    };
  });
  return {
    window: { days: 30, since: snapshot.scanned_at },
    uses: rows.reduce((sum, row) => sum + row.uses, 0),
    used: rows.filter((row) => row.uses > 0).length,
    not_used: 0,
    by: "skill",
    rows,
  };
}
