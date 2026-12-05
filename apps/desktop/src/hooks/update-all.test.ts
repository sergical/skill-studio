// ============================================================================
// update-all.test - "Update all"'s batching (review round 1's B4 fix:
// one `update_all_skills` request for every outdated owner instead of one
// `updateSkill` round trip per skill).
// ============================================================================

import { describe, expect, it } from "vitest";
import type {
  Deployment,
  ForkRecord,
  UpdateAllItem,
  UpdateAllOutcome,
  UpdateOutcome,
} from "@skill-studio/lib";
import { updateAllFailureMessage, updateAllOutdatedSkills, updateAllTitle } from "./update-all";

const noDeployments: Deployment[] = [];

function ownerSkill(name: string, ownerId: string) {
  return {
    name,
    source_kind: "skills-sh" as const,
    update_owner_ids: [ownerId],
    update_owners: [{ owner_id: ownerId, latest_commit: "next", latest_commit_at: null }],
    deployments: noDeployments,
  };
}

const canonicalDeployment: Deployment = {
  id: "dep:v1/global/1/universal/forked/-/1",
  destination: "universal",
  owner_kind: "fork",
  owner_id: null,
  mutability: "mutable",
  backing: { kind: "canonical" },
  agent: "shared",
  scope: "global",
  path: "/home/.agents/skills/forked",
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

const forkSkill = {
  name: "forked",
  source_kind: "fork" as const,
  update_owner_ids: ["owner:v1/global/forked"],
  update_owners: [
    { owner_id: "owner:v1/global/forked", latest_commit: "next", latest_commit_at: null },
  ],
  deployments: [canonicalDeployment],
};

function outcomeFor(target: string): UpdateOutcome {
  return {
    event_id: `evt-${target}`,
    skill: target,
    deployment_path: "/home/.agents/skills/x",
    tree_hash_before: "aaa",
    tree_hash_after: "bbb",
  };
}

function succeedAll(items: UpdateAllItem["skill"][]): UpdateAllOutcome {
  return {
    items: items.map((skill) => ({ skill, outcome: outcomeFor(skill) })),
    errors: {},
    not_run: [],
  };
}

function failAll(items: UpdateAllItem["skill"][]): UpdateAllOutcome {
  return {
    items: items.map((skill) => ({ skill, outcome: null })),
    errors: Object.fromEntries(items.map((skill) => [skill, "update failed"])),
    not_run: [],
  };
}

describe("updateAllOutdatedSkills", () => {
  it("update_all_sends_one_request_for_every_outdated_owner_or_names_the_extra_call", async () => {
    const skills = [
      ownerSkill("alpha", "owner:v1/global/alpha"),
      ownerSkill("beta", "owner:v1/global/beta"),
      ownerSkill("gamma", "owner:v1/global/gamma"),
    ];
    let updateAllCalls = 0;
    let pullForkCalls = 0;
    const seenTargets: string[] = [];

    const tally = await updateAllOutdatedSkills(
      skills,
      async () => {
        pullForkCalls += 1;
        throw new Error("no forks in this batch");
      },
      async (targets) => {
        updateAllCalls += 1;
        const owners = targets.map((target) => target.owner_id ?? "");
        seenTargets.push(...owners);
        return succeedAll(owners);
      },
    );

    expect(updateAllCalls).toBe(1);
    expect(pullForkCalls).toBe(0);
    expect(seenTargets).toEqual([
      "owner:v1/global/alpha",
      "owner:v1/global/beta",
      "owner:v1/global/gamma",
    ]);
    expect(tally).toEqual({
      attempted: 3,
      succeeded: 3,
      failures: 0,
      skillsAttempted: 3,
      skillsSucceeded: 3,
      errors: [],
      updated: ["alpha", "beta", "gamma"],
    });
  });

  it("update_all_reports_the_skill_that_starts_next_or_shows_a_stale_name", async () => {
    const skills = [
      ownerSkill("alpha", "owner:v1/global/alpha"),
      ownerSkill("beta", "owner:v1/global/beta"),
    ];
    const seen: [number, number, string | null][] = [];

    await updateAllOutdatedSkills(
      skills,
      async () => {
        throw new Error("no forks in this batch");
      },
      async (targets, onOwnerDone) => {
        const owners = targets.map((target) => target.owner_id ?? "");
        ["alpha", "beta"].forEach((name, index) => onOwnerDone(index + 1, name));
        return succeedAll(owners);
      },
      (done, total, current) => seen.push([done, total, current]),
    );

    expect(seen).toEqual([
      [0, 2, "alpha"],
      [1, 2, "beta"],
      [2, 2, null],
    ]);
  });

  it("update_all_keeps_the_current_name_when_a_later_skill_finishes_first_or_names_the_wrong_skill", async () => {
    const skills = ["alpha", "beta", "gamma"].map((name) =>
      ownerSkill(name, `owner:v1/global/${name}`),
    );
    const seen: [number, number, string | null][] = [];

    await updateAllOutdatedSkills(
      skills,
      async () => {
        throw new Error("no forks in this batch");
      },
      async (targets, onOwnerDone) => {
        const owners = targets.map((target) => target.owner_id ?? "");
        onOwnerDone(1, "beta");
        onOwnerDone(2, "alpha");
        onOwnerDone(3, "gamma");
        return succeedAll(owners);
      },
      (done, total, current) => seen.push([done, total, current]),
    );

    expect(seen).toEqual([
      [0, 3, "alpha"],
      [1, 3, "alpha"],
      [2, 3, "gamma"],
      [3, 3, null],
    ]);
  });

  it("update_all_pulls_a_fork_upstream_separately_from_the_batched_owner_call_or_names_the_extra_call", async () => {
    const owner = ownerSkill("alpha", "owner:v1/global/alpha");

    let pullForkCalls = 0;
    let updateAllCalls = 0;

    const tally = await updateAllOutdatedSkills(
      [forkSkill, owner],
      async () => {
        pullForkCalls += 1;
        return {
          from_commit: "aaa",
          to_commit: "bbb",
          merged: [],
          conflicts: [],
          added: [],
          removed: [],
          unchanged: 0,
          message: null,
        };
      },
      async (targets) => {
        updateAllCalls += 1;
        return succeedAll(targets.map((target) => target.owner_id ?? ""));
      },
    );

    expect(pullForkCalls).toBe(1);
    expect(updateAllCalls).toBe(1);
    expect(tally).toEqual({
      attempted: 2,
      succeeded: 2,
      failures: 0,
      skillsAttempted: 2,
      skillsSucceeded: 2,
      errors: [],
      updated: ["forked", "alpha"],
    });
  });

  it("update_all_counts_every_owner_update_all_skills_reports_as_failed_or_names_the_uncounted_owner", async () => {
    const skills = [
      ownerSkill("alpha", "owner:v1/global/alpha"),
      ownerSkill("beta", "owner:v1/global/beta"),
    ];

    const tally = await updateAllOutdatedSkills(
      skills,
      async () => {
        throw new Error("no forks in this batch");
      },
      async (targets) => failAll(targets.map((target) => target.owner_id ?? "")),
    );

    expect(tally).toEqual({
      attempted: 2,
      succeeded: 0,
      failures: 2,
      skillsAttempted: 2,
      skillsSucceeded: 0,
      errors: ["update failed"],
      updated: [],
    });
  });

  it("update_all_summary_counts_each_failed_owner_or_names_the_overcounted_success", async () => {
    // "alpha" is installed twice (two owners, e.g. a skills-sh copy and a
    // dotagents copy) and both updates fail. `errors` is keyed by skill
    // name, so it collapses the two failures to one key - counting
    // failures from `Object.keys(errors).length` reports 1 failure and
    // credits the other owner as succeeded even though neither did.
    const skills = [
      ownerSkill("alpha", "owner:v1/global/alpha-skills-sh"),
      ownerSkill("alpha", "owner:v1/global/alpha-dotagents"),
    ];

    const tally = await updateAllOutdatedSkills(
      skills,
      async () => {
        throw new Error("no forks in this batch");
      },
      async () => ({
        items: [
          {
            skill: "alpha",
            outcome: null,
            target_path: "/work/.agents/skills/alpha",
            error: { code: "stale_proposal", message: "Copy changed", path: null },
          },
          {
            skill: "alpha",
            outcome: null,
            target_path: "~/.agents/skills/alpha",
            error: {
              code: "execution_failed",
              message: "Update failed",
              detail: "Reference unavailable",
              path: null,
            },
          },
        ],
        errors: { alpha: "Update failed: Reference unavailable" },
        not_run: [],
      }),
    );

    expect(tally).toEqual({
      attempted: 2,
      succeeded: 0,
      failures: 2,
      skillsAttempted: 1,
      skillsSucceeded: 0,
      errors: [
        "/work/.agents/skills/alpha: Copy changed",
        "~/.agents/skills/alpha: Update failed: Reference unavailable",
      ],
      updated: [],
    });
  });

  it("update_all_reports_every_item_error_and_counts_each_failed_item_or_names_the_lost_reason", async () => {
    const skills = [
      ownerSkill("alpha", "owner:v1/global/alpha"),
      ownerSkill("beta", "owner:v1/global/beta"),
      ownerSkill("gamma", "owner:v1/global/gamma"),
    ];

    const tally = await updateAllOutdatedSkills(
      skills,
      async () => {
        throw new Error("no forks in this batch");
      },
      async () => ({
        items: [
          { skill: "alpha", outcome: outcomeFor("alpha") },
          { skill: "beta", outcome: null },
          { skill: "gamma", outcome: null },
        ],
        errors: { beta: "beta is wildcard-dotagents (read-only)", gamma: "gamma failed" },
        not_run: [],
      }),
    );

    expect(tally).toEqual({
      attempted: 3,
      succeeded: 1,
      failures: 2,
      skillsAttempted: 3,
      skillsSucceeded: 1,
      errors: ["beta is wildcard-dotagents (read-only)", "gamma failed"],
      updated: ["alpha"],
    });
  });

  it("update_all_counts_every_target_failed_and_keeps_the_error_text_when_the_call_rejects_or_drops_the_ipc_error", async () => {
    const skills = [
      ownerSkill("alpha", "owner:v1/global/alpha"),
      ownerSkill("beta", "owner:v1/global/beta"),
    ];

    const tally = await updateAllOutdatedSkills(
      skills,
      async () => {
        throw new Error("no forks in this batch");
      },
      async () => {
        throw new Error("backend unreachable");
      },
    );

    expect(tally).toEqual({
      attempted: 2,
      succeeded: 0,
      failures: 2,
      skillsAttempted: 2,
      skillsSucceeded: 0,
      errors: ["backend unreachable"],
      updated: [],
    });
  });

  it("update_all_progress_counts_forks_then_owner_targets_toward_one_total_or_names_the_skipped_step", async () => {
    const seen: [number, number][] = [];

    await updateAllOutdatedSkills(
      [forkSkill, ownerSkill("alpha", "owner:v1/global/alpha")],
      async () => ({
        from_commit: "aaa",
        to_commit: "bbb",
        merged: [],
        conflicts: [],
        added: [],
        removed: [],
        unchanged: 0,
        message: null,
      }),
      async (targets, onOwnerDone) => {
        onOwnerDone(1, "alpha");
        return succeedAll(targets.map((target) => target.owner_id ?? ""));
      },
      (done, total) => seen.push([done, total]),
    );

    expect(seen).toEqual([
      [0, 2],
      [1, 2],
      [2, 2],
    ]);
  });
});

describe("updateAllFailureMessage", () => {
  it("update_all_toast_reports_failed_skills_and_the_reason", () => {
    const tally = {
      attempted: 5,
      succeeded: 2,
      failures: 3,
      skillsAttempted: 5,
      skillsSucceeded: 2,
      errors: ["read-only"],
      updated: [],
    };
    expect(updateAllFailureMessage(tally)).toBe("3 failed: read-only");
    expect(updateAllFailureMessage({ ...tally, failures: 0, errors: [] })).toBeUndefined();
  });

  it("update_all_toast_counts_skills_not_copies_so_it_agrees_with_its_title", () => {
    const base = { attempted: 2, errors: ["read-only"], updated: [] };
    // One skill, both copies failed: title "Updated 0 of 1 skill", so one failed.
    expect(
      updateAllFailureMessage({
        ...base,
        succeeded: 0,
        failures: 2,
        skillsAttempted: 1,
        skillsSucceeded: 0,
      }),
    ).toBe("1 failed: read-only");
    // The title counts copies when some succeeded and others failed.
    expect(
      updateAllFailureMessage({
        ...base,
        attempted: 4,
        succeeded: 1,
        failures: 3,
        skillsAttempted: 2,
        skillsSucceeded: 1,
      }),
    ).toBe("3 failed: read-only");
  });
});

describe("updateAllOutdatedSkills with edited skills", () => {
  const edited = {
    ...ownerSkill("edited", "owner:v1/global/edited"),
    deployments: [
      {
        ...canonicalDeployment,
        id: "dep:v1/edited",
        owner_kind: "skills-sh" as const,
        owner_id: "owner:v1/global/edited",
      },
    ],
  };
  const twoOwners = {
    ...edited,
    update_owner_ids: ["owner:v1/global/edited", "owner:v1/project/edited"],
    update_owners: [
      { owner_id: "owner:v1/global/edited", latest_commit: "next", latest_commit_at: null },
      { owner_id: "owner:v1/project/edited", latest_commit: "next", latest_commit_at: null },
    ],
  };
  const pulled = {
    from_commit: "a",
    to_commit: "b",
    merged: [],
    added: [],
    removed: [],
    conflicts: [],
    unchanged: 0,
    message: null,
  };
  const forkRecord: ForkRecord = {
    deployment_id: "dep:v1/forked",
    forked_at: "2026-10-01T00:00:00Z",
    origin_tool: "skills-sh",
    origin_source: "owner/repo",
    repo: "owner/repo",
    path: "skills/edited",
    declared_ref: null,
    base_commit: "a",
  };
  const plain = ownerSkill("plain", "owner:v1/global/plain");

  it("update_all_forks_then_pulls_an_edited_skill_and_updates_the_rest_or_overwrites_the_edit", async () => {
    const calls: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [edited, plain],
      async (target) => {
        calls.push(`pull ${target.deployment_id}`);
        return {
          from_commit: "a",
          to_commit: "b",
          merged: [],
          added: [],
          removed: [],
          conflicts: [],
          unchanged: 0,
          message: null,
        };
      },
      async (targets) => {
        const owners = targets.map((target) => target.owner_id ?? "");
        calls.push(`update ${owners.join(",")}`);
        return succeedAll(owners);
      },
      undefined,
      {
        names: new Set(["edited"]),
        fork: async (target) => {
          calls.push(`fork ${target.deployment_id}`);
          const record: ForkRecord = {
            deployment_id: "dep:v1/forked",
            forked_at: "2026-10-01T00:00:00Z",
            origin_tool: "skills-sh",
            origin_source: "owner/repo",
            repo: "owner/repo",
            path: "skills/edited",
            declared_ref: null,
            base_commit: "a",
          };
          return record;
        },
      },
    );

    expect(calls).toEqual([
      "fork dep:v1/edited",
      "pull dep:v1/forked",
      "update owner:v1/global/plain",
    ]);
    expect(tally.skillsAttempted).toBe(2);
    expect(tally.skillsSucceeded).toBe(2);
  });

  it("update_all_counts_an_edited_skill_whose_fork_fails_as_failed_and_never_updates_it_or_loses_the_edit", async () => {
    const tally = await updateAllOutdatedSkills(
      [edited],
      async () => {
        throw new Error("pull must not run after a failed fork");
      },
      async () => {
        throw new Error("the edited skill must not be overwritten");
      },
      undefined,
      {
        names: new Set(["edited"]),
        fork: async () => {
          throw new Error("fork refused");
        },
      },
    );

    expect(tally.failures).toBe(1);
    expect(tally.skillsSucceeded).toBe(0);
    expect(tally.errors[0]).toBe("fork refused");
  });

  it("update_all_names_the_skill_whose_pull_left_conflict_markers_or_the_toast_hides_them", async () => {
    const tally = await updateAllOutdatedSkills(
      [edited],
      async () => ({
        from_commit: "a",
        to_commit: "b",
        merged: [],
        added: [],
        removed: [],
        conflicts: ["SKILL.md"],
        unchanged: 0,
        message: null,
      }),
      async () => succeedAll([]),
      undefined,
      {
        names: new Set(["edited"]),
        fork: async () => ({
          deployment_id: "dep:v1/forked",
          forked_at: "2026-10-01T00:00:00Z",
          origin_tool: "skills-sh",
          origin_source: "owner/repo",
          repo: "owner/repo",
          path: "skills/edited",
          declared_ref: null,
          base_commit: "a",
        }),
      },
    );
    expect(tally.conflicted).toEqual(["edited"]);
    expect(tally.skillsSucceeded).toBe(1);
  });

  it("update_all_still_updates_the_other_copy_of_a_forked_skill_or_silently_skips_it", async () => {
    const updated: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [twoOwners],
      async () => pulled,
      async (targets) => {
        updated.push(...targets.map((target) => target.owner_id ?? ""));
        return succeedAll(["edited"]);
      },
      undefined,
      { names: new Set(["edited"]), fork: async () => forkRecord },
    );
    expect(updated).toEqual(["owner:v1/project/edited"]);
    expect(tally.attempted).toBe(2);
    expect(tally.succeeded).toBe(2);
    expect(tally.skillsSucceeded).toBe(1);
  });

  it("update_all_forks_no_skill_whose_global_copy_left_the_batch_and_only_updates_the_copy_still_in_it", async () => {
    const calls: string[] = [];
    const projectOnly = {
      ...edited,
      update_owner_ids: ["owner:v1/project/edited"],
      update_owners: [
        { owner_id: "owner:v1/project/edited", latest_commit: "next", latest_commit_at: null },
      ],
    };
    await updateAllOutdatedSkills(
      [projectOnly],
      async (target) => {
        calls.push(`pull ${target.deployment_id}`);
        return pulled;
      },
      async (targets) => {
        const owners = targets.map((target) => target.owner_id ?? "");
        calls.push(`update ${owners.join(",")}`);
        return succeedAll(["edited"]);
      },
      undefined,
      {
        names: new Set(["edited"]),
        fork: async (target) => {
          calls.push(`fork ${target.deployment_id}`);
          return forkRecord;
        },
      },
    );
    expect(calls).toEqual(["update owner:v1/project/edited"]);
  });

  it("update_all_holds_an_edited_copy_chosen_for_a_fork_when_a_rescan_makes_it_unforkable_and_still_updates_its_project_copy", async () => {
    const calls: string[] = [];
    const unforkable = {
      ...twoOwners,
      deployments: [
        ...edited.deployments,
        {
          ...canonicalDeployment,
          id: "dep:v1/edited-claude",
          destination: "per-harness" as const,
          backing: { kind: "independent" as const },
          is_symlink: false,
          owner_kind: "skills-sh" as const,
          owner_id: "owner:v1/global/edited-claude",
        },
      ],
    };
    const tally = await updateAllOutdatedSkills(
      [unforkable],
      async (target) => {
        calls.push(`pull ${target.deployment_id}`);
        return pulled;
      },
      async (targets) => {
        calls.push(`update ${targets.map((target) => target.owner_id ?? "").join(",")}`);
        return succeedAll(["edited"]);
      },
      undefined,
      {
        names: new Set(["edited"]),
        fork: async (target) => {
          calls.push(`fork ${target.deployment_id}`);
          return forkRecord;
        },
      },
    );
    expect(calls).toEqual(["update owner:v1/project/edited"]);
    expect(tally.failures).toBe(1);
    expect(tally.skillsSucceeded).toBe(0);
  });

  it("update_all_counts_a_forked_skill_as_failed_when_its_other_copy_fails_or_reports_a_false_success", async () => {
    const tally = await updateAllOutdatedSkills(
      [twoOwners],
      async () => pulled,
      async () => failAll(["edited"]),
      undefined,
      { names: new Set(["edited"]), fork: async () => forkRecord },
    );
    expect(tally.failures).toBe(1);
    expect(tally.skillsSucceeded).toBe(0);
  });

  it("update_all_leaves_every_copy_alone_when_the_fork_fails_or_the_other_copy_is_overwritten", async () => {
    const tally = await updateAllOutdatedSkills(
      [twoOwners],
      async () => pulled,
      async () => {
        throw new Error("no owner may be updated after a failed fork");
      },
      undefined,
      {
        names: new Set(["edited"]),
        fork: async () => {
          throw new Error("fork refused");
        },
      },
    );
    expect(tally.skillsSucceeded).toBe(0);
    expect(tally.errors[0]).toBe("fork refused");
  });

  it("update_all_says_the_fork_was_made_when_only_the_pull_fails_or_the_user_thinks_the_edits_are_gone", async () => {
    const tally = await updateAllOutdatedSkills(
      [edited],
      async () => {
        throw new Error("network down");
      },
      async () => succeedAll([]),
      undefined,
      { names: new Set(["edited"]), fork: async () => forkRecord },
    );
    expect(tally.errors[0]).toContain("The fork was made and your edits are kept");
    expect(tally.errors[0]).toContain("network down");
  });

  it("update_all_counts_a_forked_skills_other_copy_as_failed_when_the_whole_batch_rejects_or_it_reads_as_updated", async () => {
    const tally = await updateAllOutdatedSkills(
      [twoOwners],
      async () => pulled,
      async () => {
        throw new Error("ipc down");
      },
      undefined,
      { names: new Set(["edited"]), fork: async () => forkRecord },
    );
    expect(tally.skillsSucceeded).toBe(0);
    expect(tally.failures).toBe(1);
  });

  it("update_all_progress_reaches_its_total_when_a_fork_fails_or_the_bar_stalls", async () => {
    const seen: [number, number][] = [];
    await updateAllOutdatedSkills(
      [twoOwners],
      async () => pulled,
      async () => succeedAll([]),
      (done, total) => seen.push([done, total]),
      {
        names: new Set(["edited"]),
        fork: async () => {
          throw new Error("fork refused");
        },
      },
    );
    expect(seen[seen.length - 1]).toEqual([1, 1]);
  });
});

describe("updateAllOutdatedSkills with plugin updates", () => {
  const pluginOwner = (name: string) => ({
    name,
    source_kind: "plugin" as const,
    update_owner_ids: ["plugin:codex@official"],
    update_owners: [
      {
        owner_id: "plugin:codex@official",
        latest_commit: null,
        latest_commit_at: null,
        plugin_scope: "user",
        plugin_project_path: null,
      },
    ],
    deployments: noDeployments,
  });

  it("names the failed copy of a partly updated skill", async () => {
    const target = `/work/${"long-folder/".repeat(18)}.agents/skills/alpha`;
    const manifest = `~/${"project/".repeat(25)}.agents/agents.toml`;
    const tally = await updateAllOutdatedSkills(
      [
        {
          ...ownerSkill("alpha", "owner:global"),
          update_owner_ids: ["owner:global", "owner:project"],
          update_owners: ["owner:global", "owner:project"].map((owner_id) => ({
            owner_id,
            latest_commit: "next",
            latest_commit_at: null,
          })),
        },
        pluginOwner("beta"),
        pluginOwner("gamma"),
      ],
      async () => {
        throw new Error("no fork in this batch");
      },
      async () => ({
        items: [
          { skill: "alpha", outcome: outcomeFor("alpha") },
          {
            skill: "alpha",
            outcome: null,
            target_path: target,
            error: {
              code: "invalid_request",
              message: "Invalid TOML: missing bracket",
              path: manifest,
            },
          },
        ],
        errors: { alpha: "Invalid manifest" },
        not_run: [],
      }),
      undefined,
      undefined,
      async () => ({ outcome: "updated", message: null }),
    );
    expect(updateAllTitle(tally)).toBe("Updated 2 of 3 copies");
    expect(updateAllFailureMessage(tally)).toBe(
      `1 failed: ${target}: ${manifest}: Invalid TOML: missing bracket`,
    );
  });

  it("update_all_updates_a_plugin_shared_by_two_skills_once_and_counts_both_skills", async () => {
    const plugins: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [pluginOwner("one"), pluginOwner("two")],
      async () => {
        throw new Error("no forks");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      undefined,
      async (target) => {
        plugins.push(target.plugin_id);
        return { outcome: "updated", message: null };
      },
    );
    expect(plugins).toEqual(["codex@official"]);
    expect(tally).toMatchObject({ skillsAttempted: 2, skillsSucceeded: 2, failures: 0 });
  });

  it("update_all_counts_no_skill_as_updated_when_its_plugin_update_fails", async () => {
    const tally = await updateAllOutdatedSkills(
      [pluginOwner("one")],
      async () => {
        throw new Error("no forks");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      undefined,
      async () => {
        throw new Error("marketplace unreachable");
      },
    );
    expect(tally).toMatchObject({ skillsSucceeded: 0, failures: 1 });
    expect(tally.errors[0]).toContain("marketplace unreachable");
  });

  /** Failure: a skill whose copy update failed still has its plugin updated. */
  it("update_all_leaves_the_plugin_of_a_skill_whose_copy_update_failed_alone", async () => {
    const both = {
      ...ownerSkill("both", "owner:v1/global/both"),
      update_owner_ids: ["owner:v1/global/both", "plugin:codex@official"],
      update_owners: [
        ...ownerSkill("both", "owner:v1/global/both").update_owners,
        ...pluginOwner("both").update_owners,
      ],
    };
    const plugins: string[] = [];
    const seen: [number, number][] = [];
    const tally = await updateAllOutdatedSkills(
      [both],
      async () => {
        throw new Error("no forks");
      },
      async () => failAll(["both"]),
      (done, total) => seen.push([done, total]),
      undefined,
      async (target) => {
        plugins.push(target.plugin_id);
        return { outcome: "updated", message: null };
      },
    );
    expect(plugins).toEqual([]);
    expect(tally).toMatchObject({ skillsSucceeded: 0, attempted: 1 });
    expect(seen[seen.length - 1]).toEqual([1, 1]);
  });

  /** Failure: a failed project-scope install marks a skill tied only to the user-scope install as failed. */
  it("update_all_fails_only_the_skills_of_the_failed_plugin_scope", async () => {
    const scoped = (name: string, scope: string, projectPath: string | null) => ({
      ...pluginOwner(name),
      update_owners: [
        {
          ...pluginOwner(name).update_owners[0],
          plugin_scope: scope,
          plugin_project_path: projectPath,
        },
      ],
    });
    const tally = await updateAllOutdatedSkills(
      [scoped("usr", "user", null), scoped("proj", "project", "/p")],
      async () => {
        throw new Error("no forks");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      undefined,
      async (target) => {
        if (target.scope === "project") throw new Error("project install broken");
        return { outcome: "updated", message: null };
      },
    );
    expect(tally).toMatchObject({ skillsAttempted: 2, skillsSucceeded: 1, failures: 1 });
  });

  const pulledResult = {
    from_commit: "aaa",
    to_commit: "bbb",
    merged: [],
    conflicts: [],
    added: [],
    removed: [],
    unchanged: 0,
    message: null,
  };
  const updated = { outcome: "updated", message: null };
  const forkWithPlugin = (forkOutdated: boolean) => ({
    ...forkSkill,
    update_owner_ids: [
      ...(forkOutdated ? forkSkill.update_owner_ids : []),
      ...pluginOwner("forked").update_owner_ids,
    ],
    update_owners: [
      ...(forkOutdated ? forkSkill.update_owners : []),
      ...pluginOwner("forked").update_owners,
    ],
  });

  /** Flow: a fork also ships from a plugin, and only the plugin is outdated.
   * Expectation: no fork pull, the plugin update runs. Failure: the fork
   * classification hides the plugin update, or pulls a fork that is current. */
  it("update_all_runs_the_plugin_of_a_fork_without_pulling_a_current_fork", async () => {
    let pulls = 0;
    const plugins: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [forkWithPlugin(false)],
      async () => {
        pulls += 1;
        return pulledResult;
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      undefined,
      async (target) => {
        plugins.push(target.plugin_id);
        return updated;
      },
    );
    expect(pulls).toBe(0);
    expect(plugins).toEqual(["codex@official"]);
    expect(tally).toMatchObject({ skillsAttempted: 1, skillsSucceeded: 1, failures: 0 });
  });

  it("update_all_pulls_the_fork_and_runs_its_plugin_when_both_are_outdated", async () => {
    let pulls = 0;
    const plugins: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [forkWithPlugin(true)],
      async () => {
        pulls += 1;
        return pulledResult;
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      undefined,
      async (target) => {
        plugins.push(target.plugin_id);
        return updated;
      },
    );
    expect(pulls).toBe(1);
    expect(plugins).toEqual(["codex@official"]);
    expect(tally).toMatchObject({ skillsAttempted: 1, skillsSucceeded: 1, failures: 0 });
  });

  /** Failure: a failed fork pull stops the unrelated plugin update. */
  it("update_all_still_updates_the_plugin_of_a_fork_whose_pull_failed", async () => {
    const plugins: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [forkWithPlugin(true)],
      async () => {
        throw new Error("merge exploded");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      undefined,
      async (target) => {
        plugins.push(target.plugin_id);
        return updated;
      },
    );
    expect(plugins).toEqual(["codex@official"]);
    expect(tally).toMatchObject({ skillsSucceeded: 0, failures: 1, errors: ["merge exploded"] });
  });

  /** Flow: Update all with edited-skill forking on, and a skill that is already a fork fails its
   * pull. Expectation: its plugin still updates. Failure: a pull on an existing fork is mistaken
   * for a refused fork and holds the plugin back. */
  it("update_all_still_updates_the_plugin_of_an_existing_fork_whose_pull_failed_while_forking_is_on", async () => {
    const plugins: string[] = [];
    await updateAllOutdatedSkills(
      [forkWithPlugin(true)],
      async () => {
        throw new Error("merge exploded");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      {
        names: new Set(),
        fork: async () => {
          throw new Error("an existing fork must not be forked again");
        },
      },
      async (target) => {
        plugins.push(target.plugin_id);
        return updated;
      },
    );
    expect(plugins).toEqual(["codex@official"]);
  });

  const editedWithPlugin = {
    ...pluginOwner("edited"),
    source_kind: "skills-sh" as const,
    update_owner_ids: ["owner:v1/global/edited", "plugin:codex@official"],
    update_owners: [
      { owner_id: "owner:v1/global/edited", latest_commit: "next", latest_commit_at: null },
      ...pluginOwner("edited").update_owners,
    ],
    deployments: [
      {
        ...canonicalDeployment,
        id: "dep:v1/edited",
        owner_kind: "skills-sh" as const,
        owner_id: "owner:v1/global/edited",
      },
    ],
  };

  /** Flow: Update all forks an edited skill that also ships from a plugin, and the fork is
   * refused. Expectation: no plugin update runs, for it or for a skill sharing the plugin.
   * Failure: the plugin changes every skill it ships although the protective fork never happened. */
  it("update_all_runs_no_plugin_when_the_fork_is_refused", async () => {
    const plugins: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [editedWithPlugin, pluginOwner("sharer")],
      async () => {
        throw new Error("pull must not run after a failed fork");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      {
        names: new Set(["edited"]),
        fork: async () => {
          throw new Error("permission denied");
        },
      },
      async (target) => {
        plugins.push(target.plugin_id);
        return updated;
      },
    );
    expect(plugins).toEqual([]);
    expect(tally).toMatchObject({ skillsSucceeded: 0, errors: ["permission denied"] });
  });

  /** Flow: the fork of an edited skill is made but the pull onto it fails. Expectation: its
   * plugin still updates. Failure: a pull problem holds back an unrelated plugin update. */
  it("update_all_still_runs_the_plugin_when_only_the_new_fork_pull_fails", async () => {
    const plugins: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [editedWithPlugin],
      async () => {
        throw new Error("merge exploded");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      undefined,
      {
        names: new Set(["edited"]),
        // SAFETY: only `deployment_id` is read from the record.
        fork: async () => ({ deployment_id: "dep:v1/forked" }) as ForkRecord,
      },
      async (target) => {
        plugins.push(target.plugin_id);
        return updated;
      },
    );
    expect(plugins).toEqual(["codex@official"]);
    expect(tally).toMatchObject({ skillsSucceeded: 0, failures: 1 });
  });

  /** Failure: a `skipped` outcome counts as updated, and progress stops short after a failed plugin. */
  it("update_all_counts_a_skipped_plugin_as_not_updated_and_still_finishes_progress", async () => {
    const seen: [number, number][] = [];
    const tally = await updateAllOutdatedSkills(
      [pluginOwner("one")],
      async () => {
        throw new Error("no forks");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      (done, total) => seen.push([done, total]),
      undefined,
      async () => ({ outcome: "skipped", message: "Pinned to 1.0.0" }),
    );
    expect(tally).toMatchObject({ skillsSucceeded: 0, failures: 1, errors: ["Pinned to 1.0.0"] });
    expect(seen[seen.length - 1]).toEqual([1, 1]);

    const failedSeen: [number, number][] = [];
    await updateAllOutdatedSkills(
      [pluginOwner("one")],
      async () => {
        throw new Error("no forks");
      },
      async (targets) => succeedAll(targets.map((target) => target.owner_id ?? "")),
      (done, total) => failedSeen.push([done, total]),
      undefined,
      async () => {
        throw new Error("marketplace unreachable");
      },
    );
    expect(failedSeen[failedSeen.length - 1]).toEqual([1, 1]);
  });

  /** Failure: a plugin shared with a skill whose copy update failed is still updated. */
  it("update_all_leaves_a_plugin_alone_when_another_skill_sharing_it_failed_its_copy_update", async () => {
    const both = {
      ...ownerSkill("both", "owner:v1/global/both"),
      update_owner_ids: ["owner:v1/global/both", "plugin:codex@official"],
      update_owners: [
        ...ownerSkill("both", "owner:v1/global/both").update_owners,
        ...pluginOwner("both").update_owners,
      ],
    };
    const plugins: string[] = [];
    const tally = await updateAllOutdatedSkills(
      [both, pluginOwner("sharer")],
      async () => {
        throw new Error("no forks");
      },
      async () => failAll(["both"]),
      undefined,
      undefined,
      async (target) => {
        plugins.push(target.plugin_id);
        return updated;
      },
    );
    expect(plugins).toEqual([]);
    expect(tally).toMatchObject({ skillsAttempted: 2, skillsSucceeded: 0 });
  });
});
