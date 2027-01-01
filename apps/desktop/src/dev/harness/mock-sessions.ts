// ============================================================================
// Skill Studio - Dev Harness Sessions
// The harness answer for `skill_sessions`: three Claude Code sessions over
// the fixture's skills. The first skill is used while listed by name only,
// the second is listed in every session and never used, and the third is a
// possible miss. Enough for the Sessions page's flow.
// ============================================================================

import type {
  SessionActionReport,
  SkillSessionRollup,
  SkillSessionsReport,
  SkillSnapshot,
} from "@skill-studio/lib";

export function mockSkillSessionsReport(snapshot: SkillSnapshot): SkillSessionsReport {
  const [used, idle, missed] = snapshot.skills.map((s) => s.name);
  const rollup = (
    name: string,
    counts: Partial<SkillSessionRollup>,
    flags: SkillSessionRollup["flags"],
  ): SkillSessionRollup => ({
    harness: "claude-code",
    name,
    path: null,
    described: 0,
    truncated: 0,
    name_and_path: 0,
    name_only: 0,
    not_listed: 0,
    used: 0,
    used_name_only: 0,
    used_not_listed: 0,
    missed: 0,
    now: "described",
    reach: null,
    flags,
    ...counts,
  });
  const session = (index: number) => ({
    harness: "claude-code",
    id: `s${index}`,
    transcript: `/home/.claude/projects/-work/s${index}.jsonl`,
    project_path: "/work/app",
    at: `2026-11-1${index}T10:00:00Z`,
    model: "claude-opus-5-5",
    prompt: index === 3 ? `Make ${missed} work here` : `Session ${index}`,
    listing_recorded: true,
    listed: 3,
    described: 2,
    name_and_path: 0,
    name_only: 1,
    entries: [
      { skill: used, listed_as: "name_only" as const },
      { skill: idle, listed_as: "truncated" as const, description_index: 0 },
      { skill: missed, listed_as: "described" as const },
    ],
    used:
      index === 1
        ? [{ skill: used, listed_as: "name_only" as const, trigger: "agent" as const }]
        : [],
    missed:
      index === 3
        ? [{ skill: missed, listed_as: "described" as const, score: 12.5, words: ["work"] }]
        : [],
  });
  return {
    history_days: 30,
    skills: [
      rollup(used, { name_only: 3, used: 1, used_name_only: 1, now: "name_only" }, [
        "used_while_name_only",
        "not_described_now",
      ]),
      rollup(idle, { described: 3 }, ["listed_never_used"]),
      rollup(missed, { described: 3, missed: 1 }, ["possibly_missed"]),
    ],
    sessions: [
      session(3),
      session(2),
      session(1),
      {
        harness: "opencode",
        id: "saved-plan",
        agent_name: "plan",
        project_path: "/work/app",
        transcript: "/home/.local/share/opencode/opencode.db",
        at: "2026-11-19T10:00:00Z",
        model: null,
        prompt: null,
        listing_recorded: true,
        listed: 1,
        described: 1,
        name_and_path: 0,
        name_only: 0,
        used: [],
        missed: [],
        entries: [
          {
            skill: "web-design-guidelines",
            locator: "web-design-guidelines",
            listed_as: "described",
            description_index: 0,
          },
        ],
      },
    ],
    agents: [
      {
        harness: "claude-code",
        records: "listing_and_uses",
        note: "Claude Code records each session's skill listing and its skill uses.",
        doc: "https://code.claude.com/docs/en/skills",
        captured_descriptions: ["Original wording from the session."],
        sessions_read: 3,
        sessions_with_listing: 3,
        sessions_with_use: 1,
        sessions_with_miss: 1,
      },
      {
        harness: "opencode",
        records: "saved_guidance",
        note: "Latest saved skill guidance for each OpenCode session and agent.",
        doc: null,
        captured_descriptions: ["Review UI code for Web Interface Guidelines compliance."],
        sessions_read: 1,
        sessions_with_listing: 1,
        sessions_with_use: 0,
        sessions_with_miss: 0,
      },
      {
        harness: "grok-build",
        records: "uses_only",
        note: "Skill Studio does not yet read saved listings for Grok Build.",
        doc: "https://docs.grok.com/build/agents-window/skills",
        sessions_read: 0,
        sessions_with_listing: 0,
        sessions_with_use: 0,
        sessions_with_miss: 0,
      },
    ],
  };
}

export function mockSessionActions(harness: string, limit: number): SessionActionReport {
  const before = ["commit"];
  const both = ["commit", "code-review"];
  return {
    sessions_read: { [harness]: 3 },
    history_days: 30,
    limit_per_agent: limit,
    coverage: "Reads Git, GitHub CLI and T3 calls. Complex scripts and shell chains can be missed.",
    window: { days: 7, undated: 1 },
    confirmed: 1,
    failed: 0,
    unknown: 1,
    confirmed_by_skill: { commit: 1, "code-review": 1 },
    pushes: {
      confirmed: 1,
      unchanged: 1,
      failed: 1,
      unknown: 0,
      confirmed_by_skill: { commit: 1 },
    },
    attempts: [
      { harness, session: 1, action: "push", status: "confirmed", skills_before: before },
      { harness, session: 1, action: "push", status: "unchanged", skills_before: both },
      { harness, session: 1, action: "push", status: "failed", skills_before: both },
      { harness, session: 1, action: "pr_create", status: "unknown", skills_before: both },
      { harness, session: 2, action: "pr_create", status: "confirmed", skills_before: both },
    ],
  };
}
