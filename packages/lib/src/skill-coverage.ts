// ============================================================================
// Skill Studio - skill-coverage
// Effective visibility of a skill to an agent: the shared `.agents/skills`
// root is read natively by Codex, OpenCode, pi and Grok Build, so a
// skill deployed only there is still visible to them even without a
// deployment in their own directory. Claude Code does not read the shared
// root (see docs/agent-skill-conventions.md line 67); it needs its own
// deployment.
// ============================================================================

import { HARNESS_CATALOG } from "./skill-types.generated";
import { ownDeployments } from "./skill-plugin-partition";
import type { AgentId, Deployment, InstalledSkill } from "./skill-types";
import { agentsThatSkip } from "./skill-violation-text";

/** First-class agents that read the shared `.agents/skills` root natively. */
export const AGENTS_READING_SHARED_ROOT: readonly AgentId[] = HARNESS_CATALOG.filter(
  (row) => row.readsSharedFolder,
).map((row) => row.id);

const ID_BY_LABEL = new Map<string, AgentId>(HARNESS_CATALOG.map((row) => [row.label, row.id]));
const LABEL_BY_ID = new Map<string, string>(HARNESS_CATALOG.map((row) => [row.id, row.label]));

/** The `Deployment.agent` value for a deployment placed in the shared root, not any one agent's own folder. */
const SHARED_AGENT_ID = "shared";

/**
 * Maps a `Deployment.agent` display label (the Rust side serializes
 * `AgentId::display_name()`, e.g. "Claude Code") to the first-class agent id.
 * `null` for the shared root and for agents outside the first-class set.
 */
export function agentIdFromDeploymentLabel(label: string): AgentId | "shared" | null {
  return label === SHARED_AGENT_ID ? "shared" : (ID_BY_LABEL.get(label) ?? null);
}

/** Inverse of agentIdFromDeploymentLabel. Use the wire label when constructing a deployment. */
export function deploymentLabelFromAgentId(id: string): string {
  return LABEL_BY_ID.get(id) ?? id;
}

/**
 * True when a deployment's symlink doesn't resolve: either the target is
 * confirmed missing (`symlink_is_broken`), or resolving it failed for some
 * other reason (`symlink_error`, e.g. a permissions error or a symlink loop).
 * Either way the deployment can't back visibility.
 */
export function isUnresolvedDeployment(deployment: Deployment): boolean {
  return deployment.symlink_is_broken || deployment.symlink_error != null;
}

/** Whether `reader` loads a copy of `skill` from `owner`'s own folder. */
function readsFolderOf(skill: InstalledSkill, owner: AgentId, reader: AgentId): boolean {
  return ownDeployments(skill).some(
    (d) =>
      agentIdFromDeploymentLabel(d.agent) === owner &&
      (d.scope === "global" || d.scope === "project") &&
      isCopyReadByAgent(skill, d, reader),
  );
}

/**
 * Whether the copy is off for `agent`. `disabled` is the setting of the folder's own agent, so
 * another reader still loads the copy, unless Skill Studio moved it aside; the readers with a
 * setting of their own are in `disabled_readers`.
 */
export function isCopyOffForAgent(deployment: Deployment, agent: AgentId): boolean {
  const offForAll = deployment.disabled_by == null || deployment.disabled_by === "studio-moved";
  return (
    (deployment.disabled &&
      (offForAll || agentIdFromDeploymentLabel(deployment.agent) === agent)) ||
    (deployment.disabled_readers ?? []).includes(agent)
  );
}

/**
 * Whether `agent` reads `deployment`, a copy of `skill` in a folder it reads: not when the skill
 * is parked, the copy's link does not resolve, or it is off for `agent`. The per-copy half of
 * `skillReadByAgent`.
 */
export function isCopyReadByAgent(
  skill: InstalledSkill,
  deployment: Deployment,
  agent: AgentId,
): boolean {
  return (
    !skill.parked && !isUnresolvedDeployment(deployment) && !isCopyOffForAgent(deployment, agent)
  );
}

/** True for a copy in the shared `.agents/skills` root whose link, if it is one, resolves. */
export function isResolvedSharedCopy(deployment: Deployment): boolean {
  return deployment.agent === SHARED_AGENT_ID && !isUnresolvedDeployment(deployment);
}

/** `pickCompareDefaults`'s picks, either of which is unset when `candidates` is empty. */
export interface CompareDefaults {
  left: Deployment | undefined;
  right: Deployment | undefined;
}

/**
 * `SkillCompareDialog`'s default left/right picks out of its candidate
 * deployments (own deployments with a `content_hash`): left is the copy with
 * a strict majority content hash, if one exists, else the first candidate;
 * right is the first candidate whose content differs from the left's, so the
 * dialog opens already showing a real difference when one exists.
 */
export function pickCompareDefaults(candidates: Deployment[]): CompareDefaults {
  if (candidates.length === 0) return { left: undefined, right: undefined };

  const counts = new Map<string, number>();
  for (const d of candidates) counts.set(d.content_hash, (counts.get(d.content_hash) ?? 0) + 1);
  const majorityHash = [...counts.entries()].find(
    ([, count]) => count * 2 > candidates.length,
  )?.[0];

  const left =
    majorityHash !== undefined
      ? candidates.find((d) => d.content_hash === majorityHash)
      : candidates[0];
  const right = candidates.find((d) => d !== left && d.content_hash !== left?.content_hash);
  return { left, right };
}

/**
 * `SkillCompareDialog`'s selected path for one side, kept stable across a
 * background rescan: `selectedPath` stays selected as long as some candidate
 * still has it, since that's a choice the user made and it must never be
 * overridden while it remains valid. Once it stops existing (the deployment
 * was removed or renamed), falls back to `fallbackPath` - the side's default
 * pick recomputed from the current candidates.
 */
export function resolveCompareSelection(
  selectedPath: string | undefined,
  candidates: Deployment[],
  fallbackPath: string | undefined,
): string | undefined {
  if (selectedPath !== undefined && candidates.some((d) => d.path === selectedPath)) {
    return selectedPath;
  }
  return fallbackPath;
}

/**
 * A broken, disabled, or parked shared-root deployment doesn't make a skill
 * visible via the shared root, nor does one that explicitly disables `reader`.
 */
function isSharedRootDeployment(skill: InstalledSkill, reader: AgentId): boolean {
  return ownDeployments(skill).some(
    (d) => d.agent === SHARED_AGENT_ID && isCopyReadByAgent(skill, d, reader),
  );
}

/** The agents whose own folder each agent reads too: Grok Build reads Claude Code's and Codex's. */
export const FOLDERS_ALSO_READ: ReadonlyMap<AgentId, readonly AgentId[]> = new Map<
  AgentId,
  readonly AgentId[]
>(HARNESS_CATALOG.map((row) => [row.id, row.readsFoldersOf]));

/**
 * The agent whose folder gives `reader` its copy of `skill`, when `reader` has none of its own
 * and none in the shared root: Grok Build reads a skill that sits only in Claude Code's folder.
 */
export function folderOwnerReadBy(skill: InstalledSkill, reader: AgentId): AgentId | undefined {
  return (FOLDERS_ALSO_READ.get(reader) ?? []).find((owner) => readsFolderOf(skill, owner, reader));
}

/**
 * Whether `agent` can actually see `skill`: "own" via a deployment in the
 * agent's own directory, "shared" via the shared root (only for agents that
 * read it), "cross" via another agent's folder that it also reads
 * (`folderOwnerReadBy` names that agent), or "none". This is effective
 * visibility only - it says nothing about whether the agent's *own*
 * deployment is a healthy link; a broken own deployment with a healthy
 * shared fallback still reports "shared" here.
 */
export function skillVisibleToAgent(
  skill: InstalledSkill,
  agent: AgentId,
): "own" | "shared" | "cross" | "none" {
  if (readsFolderOf(skill, agent, agent)) return "own";
  if (AGENTS_READING_SHARED_ROOT.includes(agent) && isSharedRootDeployment(skill, agent)) {
    return "shared";
  }
  return folderOwnerReadBy(skill, agent) ? "cross" : "none";
}

/** A live plugin copy in `agent`'s own plugin cache. `skillVisibleToAgent` counts only the skill's
 * own global and project deployments. A plugin cache copy can come without its plugin's details. */
function readsThroughPlugin(skill: InstalledSkill, agent: AgentId): boolean {
  return skill.deployments.some(
    (d) =>
      (d.plugin || d.scope === "plugin") &&
      agentIdFromDeploymentLabel(d.agent) === agent &&
      isCopyReadByAgent(skill, d, agent),
  );
}

/**
 * How `agent` reads `skill`: `skillVisibleToAgent`, or `plugin` through a live plugin copy. The one
 * reader rule for the Skills row's agent icons and the agent filter, so a row that shows an
 * agent's icon is also listed under that agent. Pass the skill with its plugin copies.
 */
export function skillReadByAgent(
  skill: InstalledSkill,
  agent: AgentId,
): "own" | "shared" | "cross" | "plugin" | "none" {
  const visible = skillVisibleToAgent(skill, agent);
  if (visible !== "none") return visible;
  return readsThroughPlugin(skill, agent) ? "plugin" : "none";
}

/** `skill` without the copies `agent` skips because of their header, so a row whose reason says
 * that an agent skips the skill does not show that agent as reading it. */
export function withoutSkippedCopies(skill: InstalledSkill, agent: AgentId): InstalledSkill {
  const isSkipped = (copy: Deployment) =>
    copy.spec_violations.some((violation) => agentsThatSkip(violation).includes(agent));
  if (!skill.deployments.some(isSkipped)) return skill;
  return { ...skill, deployments: skill.deployments.filter((copy) => !isSkipped(copy)) };
}

/** Every agent's display label, in the order lists and menus show them. */
export const AGENT_LABELS = HARNESS_CATALOG.map((row) => row.label);
