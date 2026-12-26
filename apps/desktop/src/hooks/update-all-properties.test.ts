// ============================================================================
// update-all-properties.test - rules "Update all" must keep for any batch:
// any mix of copies, forks, edited skills and shared plugins, any step failing,
// and a stop at any point. update-all.test holds the single past cases.
// ============================================================================

import * as fc from "fast-check";
import { describe, expect, it } from "vitest";
import type { Deployment } from "@skill-studio/lib";
import { updateAllOutdatedSkills } from "./update-all";

/** What one generated skill has installed, before "Update all" runs. */
interface SkillPlan {
  /** `edited`: changed since the install, and the user chose to fork it. `blocked`: the same, but
   * an independent copy found since then means it can no longer be forked. */
  kind: "plain" | "fork" | "edited" | "blocked";
  hasProjectCopy: boolean;
  /** Plugins this skill ships in; two skills can share one. */
  plugins: number[];
}

const skillPlan: fc.Arbitrary<SkillPlan> = fc.record({
  kind: fc.constantFrom("plain", "fork", "edited", "blocked"),
  hasProjectCopy: fc.boolean(),
  plugins: fc.uniqueArray(fc.nat({ max: 2 }), { maxLength: 2 }),
});

function globalFolder(name: string, isFork: boolean): Deployment {
  return {
    id: `dep:v1/global/1/universal/${name}/-/1`,
    destination: "universal",
    owner_kind: isFork ? "fork" : "skills-sh",
    owner_id: `owner:v1/global/${name}`,
    mutability: "mutable",
    backing: { kind: "canonical" },
    agent: "shared",
    scope: "global",
    path: `/home/.agents/skills/${name}`,
    is_symlink: false,
    symlink_is_broken: false,
    content_hash: "x",
    disabled: false,
    codex_implicit_invocation: null,
    disabled_by: null,
    invocation: "both",
    spec_violations: [],
    shared_via_whole_dir_link: false,
  };
}

function skillFrom(plan: SkillPlan, index: number) {
  const name = `skill-${index}`;
  const owners = [`owner:v1/global/${name}`];
  if (plan.hasProjectCopy && plan.kind !== "fork") owners.push(`owner:v1/project/${name}`);
  const folder = globalFolder(name, plan.kind === "fork");
  const independent: Deployment = {
    ...folder,
    id: `${folder.id}-own`,
    destination: "per-harness",
    owner_id: null,
    agent: "claude-code",
    path: `/home/.claude/skills/${name}`,
    backing: { kind: "independent" },
  };
  return {
    name,
    source_kind: plan.kind === "fork" ? ("fork" as const) : ("skills-sh" as const),
    update_owner_ids: owners,
    update_owners: [
      ...owners.map((owner_id) => ({ owner_id, latest_commit: "next", latest_commit_at: null })),
      ...plan.plugins.map((plugin) => ({
        owner_id: `plugin:p${plugin}@market`,
        latest_commit: null,
        latest_commit_at: null,
        plugin_scope: "user",
        plugin_project_path: null,
      })),
    ],
    deployments: plan.kind === "blocked" ? [folder, independent] : [folder],
  };
}

const batch = fc.record({
  plans: fc.array(skillPlan, { minLength: 1, maxLength: 6 }),
  /** One draw per step, in the order the steps ask: true makes that step fail. */
  failures: fc.iterator(fc.boolean()),
  /** The stop check that answers yes, or null when nobody presses Cancel. */
  stopAt: fc.option(fc.nat({ max: 8 }), { nil: null }),
});

type Batch = typeof batch extends fc.Arbitrary<infer T> ? T : never;

/** Runs one generated batch and records every write it asked for. */
async function run({ plans, failures, stopAt }: Batch) {
  const skills = plans.map(skillFrom);
  const chosen = new Set(
    skills
      .filter((_, i) => plans[i].kind === "edited" || plans[i].kind === "blocked")
      .map((skill) => skill.name),
  );
  const fails = () => failures.next().value === true;
  const failedForks = new Set<string>();
  const overwritten: string[] = [];
  const plugins: string[] = [];
  const progress: { done: number; total: number }[] = [];
  let checks = 0;
  let batchRefused = false;
  const nameIn = (id: string | null | undefined) => /skill-\d+/.exec(id ?? "")?.[0] ?? "";

  const tally = await updateAllOutdatedSkills(
    skills,
    async () => {
      if (fails()) throw new Error("pull failed");
      return {
        from_commit: "a",
        to_commit: "b",
        merged: ["SKILL.md"],
        conflicts: [],
        added: [],
        removed: [],
        unchanged: 0,
        message: null,
      };
    },
    async (targets, onOwnerDone) => {
      if (fails()) {
        batchRefused = true;
        throw new Error("batch refused");
      }
      const items = targets.map((target, index) => {
        const skill = nameIn(target.owner_id);
        overwritten.push(target.owner_id ?? "");
        onOwnerDone(index + 1, skill);
        const outcome = fails()
          ? null
          : {
              event_id: "evt",
              skill,
              deployment_path: "/x",
              tree_hash_before: "a",
              tree_hash_after: "b",
            };
        return { skill, outcome };
      });
      return { items, errors: {}, not_run: [] };
    },
    (done, total) => progress.push({ done, total }),
    {
      names: chosen,
      fork: async (target) => {
        if (fails()) {
          failedForks.add(nameIn(target.deployment_id));
          throw new Error("fork refused");
        }
        return {
          deployment_id: target.deployment_id ?? undefined,
          forked_at: "2026-11-04T15:20:00Z",
          origin_tool: "skills-sh",
          origin_source: "o/r",
          repo: "o/r",
          path: "skills",
          declared_ref: null,
          base_commit: "a",
        };
      },
    },
    async (target) => {
      plugins.push(target.plugin_id);
      if (fails()) throw new Error("plugin failed");
      return { outcome: "updated", message: null };
    },
    () => stopAt !== null && checks++ >= stopAt,
  );
  return { skills, tally, chosen, failedForks, overwritten, plugins, progress, batchRefused };
}

describe("updateAllOutdatedSkills, for any batch", () => {
  it("never overwrites an edited copy, or any copy of a skill whose fork failed", () => {
    return fc.assert(
      fc.property(batch, async (plan) => {
        const { chosen, failedForks, overwritten, plugins } = await run(plan);
        for (const owner of overwritten) {
          const name = /skill-\d+/.exec(owner)?.[0] ?? "";
          expect(chosen.has(name) && owner.includes("/global/")).toBe(false);
          expect(failedForks.has(name)).toBe(false);
        }
        expect(new Set(overwritten).size).toBe(overwritten.length);
        expect(new Set(plugins).size).toBe(plugins.length);
      }),
    );
  });

  it("counts every copy once, and names as updated only skills with no failure", () => {
    return fc.assert(
      fc.property(batch, async (plan) => {
        const { skills, tally } = await run(plan);
        const finished = tally.succeeded + tally.failures;
        if (tally.stopped) expect(finished).toBeLessThanOrEqual(tally.attempted);
        else expect(finished).toBe(tally.attempted);
        expect(tally.updated).toHaveLength(tally.skillsSucceeded);
        expect(tally.skillsSucceeded).toBeLessThanOrEqual(tally.skillsAttempted);
        expect(tally.skillsAttempted).toBe(skills.length);
        if (tally.failures === 0 && !tally.stopped) {
          expect(new Set(tally.updated)).toEqual(new Set(skills.map((s) => s.name)));
        }
      }),
    );
  });

  it("moves progress only forward, never past its total, and ends at the total unless stopped", () => {
    return fc.assert(
      fc.property(batch, async (plan) => {
        const { tally, progress, batchRefused } = await run(plan);
        for (const [index, { done, total }] of progress.entries()) {
          expect(done).toBeLessThanOrEqual(total);
          if (index > 0) expect(done).toBeGreaterThanOrEqual(progress[index - 1].done);
        }
        const last = progress[progress.length - 1];
        // A refused batch ends the run at once, and the bar goes away with it.
        if (!tally.stopped && !batchRefused) expect(last.done).toBe(last.total);
      }),
    );
  });
});
