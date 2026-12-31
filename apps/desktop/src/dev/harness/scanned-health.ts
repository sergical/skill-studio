// ============================================================================
// Skill Studio - Dev Harness Scanned Health
// The harness has no Rust scan, so it fills `skill.health` the way the core
// rules (`crates/skill-studio-core/src/skill_health.rs`) would for its
// fixtures, as `scanned-deployment.ts` fills scanner identity. This is a
// stand-in for the backend: app code never classifies skills, it reads
// `skill.health`. Change the rule in core first, then follow here.
// ============================================================================

import {
  HARNESS_CATALOG,
  agentIdFromDeploymentLabel,
  ownDeployments,
  skillVisibleToAgent,
  specViolationSeverity,
} from "@skill-studio/lib";
import type { Deployment, InstalledSkill, SkillSnapshot } from "@skill-studio/lib";

type SkillHealth = InstalledSkill["health"];
type HealthProblem = SkillHealth["problems"][number];

function problem(
  level: HealthProblem["level"],
  code: HealthProblem["code"],
  copy: Deployment | null,
  extra: Partial<HealthProblem> = {},
): HealthProblem {
  return { level, code, copy: copy?.id ?? null, other_copy: null, message: "", ...extra };
}

function headerCode(violation: string): HealthProblem["code"] {
  if (violation.startsWith("missing required frontmatter field: description"))
    return "no_description";
  return specViolationSeverity(violation) === "error" ? "unreadable_header" : "header_warning";
}

/** Where a live folder sits, in the shape a parked copy records its origin. */
function folderKey(kind: string | null, scope: string, project: string | null | undefined) {
  return `${kind}|${scope}|${project ?? ""}`;
}

/** Health of one skill, root links aside (see `withScannedHealth`). */
export function scannedSkillHealth(skill: InstalledSkill): SkillHealth {
  if (skill.deployments.length === 0)
    return { problems: [problem("warning", "no_folder", null)], readers: [] };
  const own = ownDeployments(skill);
  const counted = own.length > 0 ? own : skill.deployments;
  const live = counted.filter((d) => d.scope !== "parked");
  // Script contents, the list of reported sources and the text of other files are not in the
  // fixtures, so a fixture states these problems itself.
  const problems: HealthProblem[] = skill.health.problems.filter(
    (p) =>
      p.code === "hidden_code" ||
      p.code === "reported_source" ||
      p.code === "needs_missing_skill" ||
      p.code === "home_path",
  );

  for (const copy of live) {
    if (copy.symlink_is_broken) {
      problems.push(problem("broken", "broken_link", copy));
      continue;
    }
    for (const violation of copy.spec_violations) {
      if (specViolationSeverity(violation) === "note") continue;
      const code = headerCode(violation);
      if (problems.some((p) => p.code === code && p.message === violation)) continue;
      const level = code === "header_warning" ? "warning" : "broken";
      problems.push(problem(level, code, copy, { message: violation }));
    }
  }

  const real = live.filter((d) => !d.is_symlink && !d.symlink_is_broken);
  const universal = (global: boolean) =>
    real.find((d) => d.agent === "shared" && (d.scope === "global") === global);
  const reference = universal(true) ?? universal(false) ?? real.find((d) => d.content_hash);
  if (reference?.content_hash) {
    for (const copy of real) {
      if (copy === reference || !copy.content_hash || copy.content_hash === reference.content_hash)
        continue;
      problems.push(problem("warning", "copies_differ", copy, { other_copy: reference.id }));
    }
  }

  const liveFolders = new Map<string, Deployment>();
  for (const copy of real) {
    if (copy.shared_via_whole_dir_link || copy.disabled) continue;
    const id = agentIdFromDeploymentLabel(copy.agent);
    const key = folderKey(id === "shared" ? "universal" : id, copy.scope, copy.project_path);
    if (!liveFolders.has(key)) liveFolders.set(key, copy);
  }
  for (const parked of counted) {
    const origin = parked.scope === "parked" ? parked.parked_origin : null;
    const liveCopy =
      origin && liveFolders.get(folderKey(origin.kind, origin.scope, origin.project_path));
    if (liveCopy)
      problems.push(
        problem("warning", "parked_copy_left_behind", parked, { other_copy: liveCopy.id }),
      );
  }

  problems.sort((a, b) => Number(a.level === "warning") - Number(b.level === "warning"));
  const liveSkill = { ...skill, deployments: live };
  const readers = HARNESS_CATALOG.flatMap(({ id }) =>
    skillVisibleToAgent(liveSkill, id) === "none" ? [] : [id],
  );
  return { problems, readers };
}

/** `snapshot` with every skill's health filled in, root-link warnings on the first skill by name
 * per agent and root. */
export function withScannedHealth(snapshot: SkillSnapshot): SkillSnapshot {
  const firstByRoot = new Map<string, { name: string; copy: Deployment; root: string }>();
  for (const skill of snapshot.skills) {
    for (const copy of skill.deployments) {
      const agent = agentIdFromDeploymentLabel(copy.agent);
      if (copy.scope !== "global" || !copy.shared_via_whole_dir_link) continue;
      if (!agent || agent === "shared") continue;
      const root = copy.path.slice(0, copy.path.lastIndexOf("/"));
      const key = `${agent}|${root}`;
      const found = firstByRoot.get(key);
      if (!found || skill.name < found.name) firstByRoot.set(key, { name: skill.name, copy, root });
    }
  }
  return {
    ...snapshot,
    skills: snapshot.skills.map((skill) => {
      const linked = [...firstByRoot.values()].filter(({ name }) => name === skill.name);
      const linkedKey = linked.map(({ copy, root }) => `${copy.id}|${root}`).join("\n");
      const cached = scanned.get(skill);
      if (cached?.linkedKey === linkedKey) return cached.skill;
      const health = scannedSkillHealth(skill);
      for (const { copy, root } of linked)
        health.problems.push(problem("warning", "linked_root", copy, { message: root }));
      const withHealth = { ...skill, health };
      scanned.set(skill, { linkedKey, skill: withHealth });
      scanned.set(withHealth, { linkedKey, skill: withHealth });
      return withHealth;
    }),
  };
}

/** Each skill object's filled-in copy, so a publish that leaves a skill unchanged hands React the
 * same object it had, as the harness did before it filled health. */
const scanned = new WeakMap<InstalledSkill, { linkedKey: string; skill: InstalledSkill }>();
