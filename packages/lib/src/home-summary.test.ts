// ============================================================================
// Skill Studio - home-summary tests
// ============================================================================

import { describe, expect, it } from "vitest";
import { attentionGroups, unusedSkills, usageState } from "./home-summary";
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
    const grokOnly = fixtureSkill({
      name: "grok-only",
      deployments: [fixtureDeployment({ agent: "Grok Build", path: "/home/.cursor/skills/x" })],
      health: { problems: [], readers: ["grok-build"] },
    });
    const claude = fixtureSkill({ name: "claude" });
    const history = [
      fixtureStats({ skill: "other", last_30_days: 2, by_harness_30_days: { "claude-code": 2 } }),
      fixtureStats({ skill: "claude", last_30_days: 1, by_harness_30_days: { "grok-build": 1 } }),
    ];
    expect(unusedSkills([grokOnly, claude], { invocations: history }).map((s) => s.name)).toEqual([
      "grok-only",
    ]);
    // With Grok Build off, its use of "claude" no longer counts and its history reads nothing.
    expect(
      unusedSkills([grokOnly, claude], { invocations: history }, ["claude-code"]).map(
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
