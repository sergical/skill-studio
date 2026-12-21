// ============================================================================
// Skill Studio - home-summary tests
// ============================================================================

import { describe, expect, it } from "vitest";
import {
  attentionGroups,
  homeInvocationCounts,
  homePromptCost,
  recentlyUsedSkills,
  unusedSkills,
  usageState,
} from "./home-summary";
import usageCases from "../../../crates/skill-studio-core/tests/golden/usage_state_cases.json";
import type { HealthIssue } from "./skill-health";
import type { Deployment, InstalledSkill, SkillInvocationStats } from "./skill-types";

function fixtureDeployment(overrides: Partial<Deployment> = {}): Deployment {
  return {
    agent: "Claude Code",
    scope: "global",
    path: "/home/.claude/skills/find-bugs",
    is_symlink: false,
    symlink_is_broken: false,
    content_hash: "abc",
    disabled: false,
    ...overrides,
  };
}

function fixtureSkill(overrides: Partial<InstalledSkill> = {}): InstalledSkill {
  return {
    name: "find-bugs",
    source: "getsentry/find-bugs",
    source_type: "github",
    installed_at: "2026-01-01T00:00:00Z",
    has_update: false,
    source_kind: "dotagents",
    deployments: [fixtureDeployment()],
    has_spec: false,
    spec_violations: [],
    skill_md_tokens: 0,
    description_tokens: 0,
    folder_bytes: 0,
    file_count: 0,
    content_hash: "",
    content_hashes: [],
    frontmatter_fields: {},
    folder_truncated: false,
    parked: false,
    invocation: "both",
    health: { problems: [], readers: ["claude-code"] },
    ...overrides,
    update_owner_ids: overrides.update_owner_ids ?? [],
  };
}

function fixtureStats(overrides: Partial<SkillInvocationStats> = {}): SkillInvocationStats {
  return {
    skill: "find-bugs",
    total: 0,
    last_24_hours: 0,
    last_7_days: 0,
    last_14_days: 0,
    last_30_days: 0,
    by_project_30_days: {},
    by_day: {},
    by_harness_30_days: {},
    by_trigger_30_days: { user: 0, agent: 0, file_read: 0 },
    ...overrides,
  };
}

describe("recentlyUsedSkills", () => {
  it("returns the n skills with the most recent invocation, newest first", () => {
    const skills = [
      fixtureSkill({ name: "a" }),
      fixtureSkill({ name: "b" }),
      fixtureSkill({ name: "c" }),
    ];
    const stats = [
      fixtureStats({ skill: "a", last_used: "2026-01-01T00:00:00Z" }),
      fixtureStats({ skill: "b", last_used: "2026-01-03T00:00:00Z" }),
      fixtureStats({ skill: "c", last_used: "2026-01-02T00:00:00Z" }),
    ];
    const result = recentlyUsedSkills(skills, stats, 2);
    expect(result.map((r) => r.skill.name)).toEqual(["b", "c"]);
  });

  it("excludes skills with no recorded invocation", () => {
    const skills = [fixtureSkill({ name: "a" })];
    const stats = [fixtureStats({ skill: "a" })];
    expect(recentlyUsedSkills(skills, stats, 5)).toEqual([]);
  });

  it("excludes stats for skills no longer installed", () => {
    const stats = [fixtureStats({ skill: "gone", last_used: "2026-01-01T00:00:00Z" })];
    expect(recentlyUsedSkills([], stats, 5)).toEqual([]);
  });

  it("carries the busiest 30-day project's basename as projectLabel", () => {
    const skills = [fixtureSkill({ name: "a" })];
    const stats = [
      fixtureStats({
        skill: "a",
        last_used: "2026-01-01T00:00:00Z",
        last_30_days: 7,
        by_project_30_days: { "/home/user/repo-a": 2, "/home/user/repo-b": 5 },
      }),
    ];
    const result = recentlyUsedSkills(skills, stats, 5);
    expect(result[0].projectLabel).toBe("repo-b");
    expect(result[0].usesIn30Days).toBe(7);
  });
});

describe("homeInvocationCounts", () => {
  it("counts own skills by invocation policy", () => {
    const skills = [
      fixtureSkill({ name: "a", invocation: "both" }),
      fixtureSkill({ name: "b", invocation: "model-only" }),
      fixtureSkill({ name: "c", invocation: "user-only" }),
      fixtureSkill({ name: "d", invocation: "both" }),
    ];
    expect(homeInvocationCounts(skills)).toEqual({ both: 2, modelOnly: 1, userOnly: 1 });
  });

  it("excludes plugin-only skills", () => {
    const skills = [
      fixtureSkill({
        name: "plugin-only",
        invocation: "both",
        deployments: [
          fixtureDeployment({
            agent: "Claude Code",
            plugin: { name: "acme", harness: "claude-code" },
          }),
        ],
      }),
    ];
    expect(homeInvocationCounts(skills)).toEqual({ both: 0, modelOnly: 0, userOnly: 0 });
  });
});

describe("homePromptCost", () => {
  it("sums description_tokens for model-invocable skills, split by 30-day use", () => {
    const skills = [
      fixtureSkill({ name: "used", invocation: "both", description_tokens: 10 }),
      fixtureSkill({ name: "idle", invocation: "model-only", description_tokens: 20 }),
      fixtureSkill({ name: "user-only", invocation: "user-only", description_tokens: 100 }),
    ];
    const invocations = [fixtureStats({ skill: "used", last_30_days: 3 })];
    expect(homePromptCost(skills, invocations)).toEqual({
      totalTokens: 30,
      usedTokens: 10,
      usedCount: 1,
      idleTokens: 20,
      idleCount: 1,
    });
  });
});

describe("unusedSkills", () => {
  it("returns own skills with no 30-day use, model-invocable first then alphabetical", () => {
    const skills = [
      fixtureSkill({ name: "zebra", invocation: "user-only" }),
      fixtureSkill({ name: "apple", invocation: "model-only" }),
      fixtureSkill({ name: "mango", invocation: "both" }),
      fixtureSkill({ name: "used-up", invocation: "both" }),
    ];
    const invocations = [
      fixtureStats({
        skill: "used-up",
        last_30_days: 4,
        by_harness_30_days: { "claude-code": 4 },
      }),
    ];
    const result = unusedSkills(skills, { invocations });
    expect(result.map((s) => s.name)).toEqual(["apple", "mango", "zebra"]);
  });

  it("calls nothing unused when no history could be read", () => {
    expect(unusedSkills([fixtureSkill({ name: "apple" })], { invocations: [] })).toEqual([]);
  });

  it("gives core's answer for every shared case, so Home and an agent's read agree on unused", () => {
    const core = new Map([
      ["used", "used"],
      ["unused", "unused"],
      ["no_history", "no-readable-history"],
    ]);
    for (const { uses, readers, agents_with_history, history_status, expected } of usageCases) {
      expect(usageState(uses, readers, new Set(agents_with_history), history_status)).toBe(
        core.get(expected),
      );
    }
  });

  it("counts only the kept agents' history, so a turned-off agent's records add no unused skill", () => {
    const cursorOnly = fixtureSkill({
      name: "cursor-only",
      deployments: [fixtureDeployment({ agent: "Cursor", path: "/home/.cursor/skills/x" })],
      health: { problems: [], readers: ["cursor"] },
    });
    const claude = fixtureSkill({ name: "claude" });
    const history = [
      fixtureStats({ skill: "other", last_30_days: 2, by_harness_30_days: { "claude-code": 2 } }),
      fixtureStats({ skill: "claude", last_30_days: 1, by_harness_30_days: { cursor: 1 } }),
    ];
    expect(unusedSkills([cursorOnly, claude], { invocations: history }).map((s) => s.name)).toEqual(
      ["cursor-only"],
    );
    // With Cursor off, its use of "claude" no longer counts and its history reads nothing.
    expect(
      unusedSkills([cursorOnly, claude], { invocations: history }, ["claude-code"]).map(
        (s) => s.name,
      ),
    ).toEqual(["claude"]);
  });
});

describe("attentionGroups", () => {
  it("splits issues into broken and warnings by the core level", () => {
    const skill = fixtureSkill();
    const issues: HealthIssue[] = [
      { kind: "broken-symlink", level: "broken", skill, detail: "target missing", problems: [] },
      { kind: "lock-only", level: "warning", skill, detail: "no deployment", problems: [] },
    ];
    const groups = attentionGroups(issues);
    expect(groups.broken.map((i) => i.kind)).toEqual(["broken-symlink"]);
    expect(groups.warnings.map((i) => i.kind)).toEqual(["lock-only"]);
  });
});
