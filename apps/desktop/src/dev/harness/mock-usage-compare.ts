// The harness answer for `skill_usage_compare`: the fixture's own use counts, with advice that
// names an agent for a skill Codex ignores. Enough for the skill page's flow.

import type { SkillSnapshot, UsageAnswer } from "@skill-studio/lib";

export function mockUsageCompare(snapshot: SkillSnapshot): UsageAnswer {
  const rows = snapshot.skills.map((skill): UsageAnswer["rows"][number] => {
    const stats = snapshot.invocations.find((s) => s.skill === skill.name);
    const uses = stats?.by_harness_30_days ?? {};
    const ignored = (uses["claude-code"] ?? 0) > 0 && !uses.codex;
    return {
      skill: skill.name,
      uses: stats?.last_30_days ?? 0,
      compare: {
        advice: ignored ? "turn_off" : "keep",
        advice_agent: ignored ? "codex" : null,
        why: ignored
          ? `Codex shows it in full and never used it; other agents used it ${stats?.last_30_days} times.`
          : "Used in 30 days.",
        agents: Object.fromEntries(
          Object.entries(uses).map(([agent, count]) => [agent, { uses: count, chose: count }]),
        ),
        days_here: 45,
        linked_from: [],
      },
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
