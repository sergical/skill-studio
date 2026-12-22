// ============================================================================
// Skill Studio - skill-plugin-partition
// Pure functions that separate the user's own skills from ones shipped by an
// agent's plugin cache, so plugin-managed skills (Codex's openai-templates,
// Claude Code plugin caches, ~200 of the 308 rows on the old dashboard) stop
// counting toward "your skills", health checks, and coverage.
// ============================================================================

import type { Deployment, InstalledSkill } from "./skill-types";

/** One plugin's skills, grouped for the Plugins view. */
export interface PluginGroup {
  harness: string;
  pluginName: string;
  version: string | null;
  skills: { skill: InstalledSkill; deploymentPath: string }[];
}

/** `skill`'s deployments that are not plugin-managed. */
export function ownDeployments(skill: InstalledSkill): Deployment[] {
  return skill.deployments.filter((d) => !d.plugin);
}

/**
 * `skill`'s deployments that hold a physical SKILL.md - the only ones worth
 * editing. A per-skill symlink or a whole-root link just points at another
 * deployment's file, so editing "through" it would silently edit that one.
 */
export function editableDeployments(skill: InstalledSkill): Deployment[] {
  return ownDeployments(skill).filter((d) => !d.is_symlink && !d.shared_via_whole_dir_link);
}

/** `skill`'s deployments that are plugin-managed. */
export function pluginDeployments(skill: InstalledSkill): Deployment[] {
  return skill.deployments.filter((d) => Boolean(d.plugin));
}

/** Whether only plugins ship `skill`: it has copies, and none is the user's own. */
export function isPluginOnly(skill: InstalledSkill): boolean {
  return skill.deployments.length > 0 && ownDeployments(skill).length === 0;
}

/**
 * Every skill with at least one non-plugin deployment, or none at all (a lock entry with no
 * folder, which the core counts under Warnings), each cloned with
 * `deployments` narrowed to just the owned ones. A mixed-origin skill never
 * carries its plugin deployments along here, so they can't inflate scope
 * lists, agent chips, coverage, or stat counts derived from this view. The
 * skill's `spec_violations` are rebuilt from the owned copies for the same
 * reason: a plugin copy's problems are not the user's to fix.
 */
export function ownSkillsView(skills: InstalledSkill[]): InstalledSkill[] {
  return skills
    .filter((skill) => !isPluginOnly(skill))
    .map((skill) => {
      const deployments = ownDeployments(skill);
      return {
        ...skill,
        deployments,
        spec_violations: [...new Set(deployments.flatMap((d) => d.spec_violations))],
      };
    });
}

/** The plugin-deployment mirror of `ownSkillsView`, for plugin-side counts. */
export function pluginSkillsView(skills: InstalledSkill[]): InstalledSkill[] {
  return skills
    .filter((skill) => pluginDeployments(skill).length > 0)
    .map((skill) => ({ ...skill, deployments: pluginDeployments(skill) }));
}

/** The `plugin` info of the first plugin deployment shipping `skill`, if any. */
export function pluginInfoForSkill(skill: InstalledSkill): Deployment["plugin"] {
  return skill.deployments.find((d) => d.plugin)?.plugin;
}

/**
 * The Source-row and "Managed by" label for a plugin-shipped skill, e.g.
 * `Claude Code plugin · codex · v1.0.6`. `undefined` when `skill` has no
 * plugin deployment.
 */
export function pluginSourceLabel(
  skill: InstalledSkill,
  plugin = pluginInfoForSkill(skill),
): string | undefined {
  if (!plugin) return undefined;
  const version = plugin.version ? ` · v${plugin.version}` : "";
  return `${plugin.harness} plugin · ${plugin.name}${version}`;
}

/** The absolute path to `deployment`'s `SKILL.md`, for read/write commands. */
export function skillMdPathForDeployment(deployment: Deployment): string {
  return `${deployment.path}/SKILL.md`;
}

/**
 * Groups every plugin-shipped skill by (harness, plugin name), sorted by
 * harness then plugin name. A skill appears under each plugin that ships it.
 */
export function groupPluginSkills(skills: InstalledSkill[]): PluginGroup[] {
  const groups = new Map<string, PluginGroup>();

  for (const skill of skills) {
    const seenGroups = new Set<string>();
    for (const deployment of skill.deployments) {
      if (!deployment.plugin) continue;
      const key = `${deployment.plugin.harness}::${deployment.plugin.name}`;
      if (seenGroups.has(key)) continue;
      seenGroups.add(key);
      let group = groups.get(key);
      if (!group) {
        group = {
          harness: deployment.plugin.harness,
          pluginName: deployment.plugin.name,
          version: deployment.plugin.version,
          skills: [],
        };
        groups.set(key, group);
      }
      group.skills.push({ skill, deploymentPath: deployment.path });
    }
  }

  return [...groups.values()].sort(
    (a, b) => a.harness.localeCompare(b.harness) || a.pluginName.localeCompare(b.pluginName),
  );
}
