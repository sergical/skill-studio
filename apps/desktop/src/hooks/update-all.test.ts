// ============================================================================
// update-all.test - "Update all"'s batching (review round 1's B4 fix:
// one `update_all_skills` request for every outdated owner instead of one
// `updateSkill` round trip per skill).
// ============================================================================

import { describe, expect, it } from "vitest";
import type { Deployment, UpdateAllItem, UpdateAllOutcome, UpdateOutcome } from "@skill-studio/lib";
import { updateAllOutdatedSkills } from "./update-all";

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
  it("update_all_counts_an_edited_skill_whose_fork_fails_as_failed_and_never_updates_it_or_loses_the_edit", async () => {
    const tally = await updateAllOutdatedSkills(
      [twoOwners],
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
    const tally = await updateAllOutdatedSkills(
      [both],
      async () => {
        throw new Error("no forks");
      },
      async () => failAll(["both"]),
      undefined,
      undefined,
      async (target) => {
        plugins.push(target.plugin_id);
        return { outcome: "updated", message: null };
      },
    );
    expect(plugins).toEqual([]);
    expect(tally).toMatchObject({ skillsSucceeded: 0, attempted: 1 });
  });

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
  const updated = { outcome: "updated" as const, message: null };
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

  it("update_all_updates_a_forks_outdated_project_copy_and_pulls_the_fork_only_when_it_is_outdated", async () => {
    const projectOwner = "owner:v1/project/%2Fp/forked";
    const projectUpdate = { owner_id: projectOwner, latest_commit: "next", latest_commit_at: null };
    const projectCopy: Deployment = {
      ...canonicalDeployment,
      id: "dep:project",
      owner_kind: "skills-sh",
      owner_id: projectOwner,
      scope: "project",
      project_path: "/p",
      path: "/p/.agents/skills/forked",
    };
    for (const forkOutdated of [false, true]) {
      let pulls = 0;
      const updatedOwners: (string | null | undefined)[] = [];
      const updates = [...(forkOutdated ? forkSkill.update_owners : []), projectUpdate];
      const tally = await updateAllOutdatedSkills(
        [
          {
            ...forkSkill,
            deployments: [canonicalDeployment, projectCopy],
            update_owner_ids: updates.map((update) => update.owner_id),
            update_owners: updates,
          },
        ],
        async () => {
          pulls += 1;
          return pulledResult;
        },
        async (targets) => {
          updatedOwners.push(...targets.map((target) => target.owner_id));
          return succeedAll(["forked"]);
        },
      );
      expect(updatedOwners).toEqual([projectOwner]);
      expect(pulls).toBe(forkOutdated ? 1 : 0);
      expect(tally).toMatchObject({ failures: 0, succeeded: pulls + 1, updated: ["forked"] });
    }
  });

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
});
