import { describe, expect, it } from "vitest";
import {
  applySkillListFilter,
  attentionIssues,
  defaultSkillListFilter,
  skillsPageRows,
} from "@skill-studio/lib";
import type { InstalledSkill, SkillInvocationStats } from "@skill-studio/lib";
import headerDiagnosis from "../../../../../crates/skill-studio-core/tests/golden/malformed_frontmatter.diagnosis.json";
import healthParity from "../../../../../crates/skill-studio-core/tests/golden/skill_health_parity.json";
import { buildHarnessSnapshot, deployment, skill } from "../../dev/harness/skill-fixture";
import type { HomeAgent } from "./home-agents";
import { homeAsks, homeCounts, homeNeeds, NEEDS_FILTER } from "./home-asks";

// Claude Code reads only its own folder, so its history covers these skills.
const inClaude = (name: string, overrides: Partial<InstalledSkill> = {}) =>
  skill({
    name,
    deployments: [
      deployment({ agent: "Claude Code", scope: "global", path: `/h/.claude/skills/${name}` }),
    ],
    ...overrides,
  });
const uses = (name: string, byAgent: Record<string, number>): SkillInvocationStats => {
  const count = Object.values(byAgent).reduce((a, b) => a + b, 0);
  return {
    skill: name,
    last_24_hours: 0,
    last_7_days: count,
    last_14_days: count,
    last_30_days: count,
    last_used: null,
    by_project_30_days: {},
    by_day: {},
    by_harness_30_days: byAgent,
    by_trigger_30_days: { user: 0, agent: count, file_read: 0 },
    by_hour: [],
  };
};

describe("homeCounts", () => {
  it("lists the same skills under Broken and Warnings as the diagnostic for their headers", () => {
    const skills = headerDiagnosis.inventory.skills.map(({ name, deployments }) =>
      skill({
        name,
        deployments: deployments.map((copy) =>
          deployment({
            agent: "Claude Code",
            scope: "global",
            path: copy.path,
            spec_violations: copy.spec_violations,
          }),
        ),
      }),
    );
    const counts = homeCounts({ ...buildHarnessSnapshot(), skills, invocations: [] }, undefined);
    const namesAt = (severity: string) =>
      [
        ...new Set(
          headerDiagnosis.issues
            .filter((issue) => issue.kind === "spec_violation" && issue.severity === severity)
            .map((issue) => issue.skill),
        ),
      ].sort();
    expect([...counts.broken].sort()).toEqual(namesAt("error"));
    // A skill is counted once, so a broken one with a warning is under Broken only.
    const broken = new Set(namesAt("error"));
    expect([...counts.warnings].sort()).toEqual(namesAt("warning").filter((n) => !broken.has(n)));
  });

  it("names the same skills under Broken and Warnings as an agent's skills read of the same home", () => {
    // The home and both agent answers come from the host test that writes this golden.
    const skills = healthParity.skills.map(({ name, deployments, health }) =>
      skill({
        name,
        // SAFETY: the golden holds core's serialized `SkillHealth`, the type this one is generated from.
        health: health as InstalledSkill["health"],
        deployments: deployments.map(({ id, scope }) => ({
          ...deployment({ agent: scope === "parked" ? "parked" : "shared", scope, path: id }),
          id,
        })),
      }),
    );
    const counts = homeCounts({ ...buildHarnessSnapshot(), skills, invocations: [] }, undefined);
    expect([...counts.broken].sort()).toEqual(healthParity.broken);
    const broken = new Set(healthParity.broken);
    expect([...counts.warnings].sort()).toEqual(
      healthParity.warnings.filter((name) => !broken.has(name)),
    );
  });

  it("offers no parked skill for parking, so the count names only skills an agent still reads", () => {
    const parked = skill({
      name: "parked-idle",
      parked: true,
      deployments: [
        deployment({ agent: "parked", scope: "parked", path: "/h/.agents/skills-parked/x" }),
      ],
    });
    const counts = homeCounts(
      {
        ...buildHarnessSnapshot(),
        skills: [inClaude("live-used"), inClaude("live-idle"), parked],
        invocations: [uses("live-used", { "claude-code": 3 })],
      },
      undefined,
    );
    expect(counts.unused).toEqual(["live-idle"]);
  });

  it("counts only the broken skills its Skills filter lists, so a parked broken skill adds none", () => {
    const broken = (name: string, parked: boolean) =>
      skill({
        name,
        parked,
        spec_violations: ["missing required frontmatter field: description"],
        deployments: [
          deployment({
            agent: parked ? "parked" : "shared",
            scope: parked ? "parked" : "global",
            path: parked ? `/h/.agents/skills-parked/${name}` : `/h/.agents/skills/${name}`,
            spec_violations: ["missing required frontmatter field: description"],
          }),
        ],
      });
    const skills = [broken("live-broken", false), broken("parked-broken", true)];
    const counts = homeCounts({ ...buildHarnessSnapshot(), skills }, undefined);
    const [chip] = homeAsks(counts, []).chips;
    const listed = applySkillListFilter(skillsPageRows(skills), {
      ...defaultSkillListFilter(),
      ...chip.filter,
    });
    expect(chip).toMatchObject({ id: "broken", count: 1 });
    expect(listed.map((s) => s.name)).toEqual(["live-broken"]);
  });

  it("warns about a script that hides its code when only a plugin ships the skill, and Skills lists it", () => {
    const copy = deployment({
      agent: "Claude Code",
      scope: "global",
      path: "/h/.claude/plugins/cache/m/p/skills/flagged",
      plugin: { harness: "Claude Code", id: "p@m", name: "p", marketplace: "m", version: "1" },
    });
    const flagged = skill({
      name: "flagged",
      deployments: [copy],
      health: {
        problems: [
          {
            level: "warning",
            code: "hidden_code",
            copy: copy.id,
            other_copy: null,
            message: "run.js",
          },
        ],
        readers: [],
      },
    });
    const counts = homeCounts({ ...buildHarnessSnapshot(), skills: [flagged] }, undefined);
    const claude: HomeAgent = {
      id: "claude-code",
      label: "Claude Code",
      sees: 1,
      seesUnit: "in skill list",
      noEstimate: false,
      shortened: ["p:flagged"],
      nameOnly: [],
      notListed: [],
      uses: null,
    };
    const { chips, tasks } = homeAsks(counts, [claude]);
    expect(chips).toMatchObject([{ id: "warnings", count: 1 }]);
    expect(tasks.map((task) => task.id)).toEqual(["warnings", "cut:claude-code"]);
    for (const task of tasks) expect(task.line).toMatch(/Do not run any script from (p:)?flagged/);
    const listed = applySkillListFilter(
      skillsPageRows([flagged]),
      { ...defaultSkillListFilter(), ...chips[0].filter },
      attentionIssues([flagged]),
    );
    expect(listed.map((s) => s.name)).toEqual(["flagged"]);
    // Home shows only its first rows, so this skill comes before the broken ones.
    expect(homeNeeds({ ...counts, broken: ["broken-link"] })[0].name).toBe("flagged");
    // Home never offers a plugin's skill as unused, so that filter leaves it out too.
    const history = { invocations: [], agents_with_history: ["claude-code"], history_status: {} };
    const unused = applySkillListFilter(
      skillsPageRows([{ ...flagged, health: { ...flagged.health, readers: ["claude-code"] } }]),
      { ...defaultSkillListFilter(), usage: "unused-30d" },
      [],
      history,
    );
    expect(unused).toEqual([]);
  });

  it("puts a skill with an unquoted colon in its description under warnings, not broken", () => {
    const colon =
      "invalid YAML frontmatter at line 3, column 296: mapping values are not allowed in this context (unquoted colon in a value)";
    const withViolation = (name: string, violation: string) =>
      skill({
        name,
        spec_violations: [violation],
        deployments: [
          deployment({
            agent: "shared",
            scope: "global",
            path: `/h/.agents/skills/${name}`,
            spec_violations: [violation],
          }),
        ],
      });
    const counts = homeCounts(
      {
        ...buildHarnessSnapshot(),
        skills: [
          withViolation("verify-skill-studio", colon),
          withViolation("no-description", "missing required frontmatter field: description"),
        ],
      },
      undefined,
    );
    expect(counts.broken).toEqual(["no-description"]);
    expect(counts.warnings).toEqual(["verify-skill-studio"]);
  });
});

describe("homeNeeds", () => {
  it("names each skill behind the broken, warnings and updates counts once, and no parked one: the skills its Skills filter lists", () => {
    // The default estate has broken, warnings and updates skills. One broken skill and every
    // parked skill also get an update here.
    const base = buildHarnessSnapshot();
    const [brokenAndStale] = homeCounts(base, undefined).broken;
    const snapshot = {
      ...base,
      skills: base.skills.map((s) =>
        s.parked || s.name === brokenAndStale ? { ...s, update_owner_ids: ["owner"] } : s,
      ),
    };
    const counts = homeCounts(snapshot, undefined);
    const needs = homeNeeds(counts);
    const group = { broken: counts.broken, warning: counts.warnings, update: counts.updates };
    expect(counts.broken).toContain(brokenAndStale);
    expect(counts.updates).not.toContain(brokenAndStale);
    for (const need of needs) expect(group[need.category]).toContain(need.name);
    const listed = applySkillListFilter(skillsPageRows(snapshot.skills), {
      ...defaultSkillListFilter(),
      ...NEEDS_FILTER,
    });
    expect(needs.map((need) => need.name).sort()).toEqual(listed.map((s) => s.name).sort());
    expect(needs.map((need) => need.name)).not.toContain(base.skills.find((s) => s.parked)?.name);
  });
});
