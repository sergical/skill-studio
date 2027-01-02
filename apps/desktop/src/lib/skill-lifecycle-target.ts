import {
  agentIdFromDeploymentLabel,
  basename,
  leftBehindPairs,
  homeRelativePath,
  parentDirectory,
} from "@skill-studio/lib";
import type {
  Deployment,
  InstalledSkill,
  InstallScope,
  LifecycleTarget,
  ForkRecord,
  LocalEditsDto,
  ExpectedFolder,
  OwnerUpdateInfo,
  PullResult,
  Toast,
} from "@skill-studio/lib";
import type { PluginUpdateResult } from "./skill-api";
import { forkConflictHandOver } from "./fork-conflict-prompt";
import { behindDotfiles, dotfilesToast } from "./pulled-dotfiles";

type SkillLifecycleView = Pick<InstalledSkill, "name" | "deployments" | "source_kind">;

export interface SkillLifecycleScopeSelection {
  skillName: string;
  scope: InstallScope;
  projectPath: string | null;
}

export interface SkillRemovalPreview {
  target: LifecycleTarget;
  managedDeployments: Deployment[];
  linkedDeployments: Deployment[];
  /** Links the removal deletes that point somewhere other than the removed folder. */
  otherLinks: Deployment[];
  /** Copies in the same scope that this removal leaves alone. */
  staying: Deployment[];
}

type SkillRemovalAvailability =
  | { available: true; preview: SkillRemovalPreview }
  | { available: false; reason: string };

interface SkillOwnerUpdateFailure {
  ownerId: string;
  message: string;
}

interface SkillOwnerUpdateSummary {
  attempted: number;
  succeeded: number;
  failures: SkillOwnerUpdateFailure[];
  /** Plugin installs the CLI reported as already up to date; they count in `succeeded`. */
  alreadyCurrent?: number;
}

/** A failed plugin install update, with the install it ran for. */
export interface PluginUpdateFailure extends SkillOwnerUpdateFailure {
  target: PluginUpdateTarget;
  /** The CLI answered without an error but did not update the plugin (`skipped`, ...). */
  skipped?: boolean;
}

interface PluginUpdateSummary extends SkillOwnerUpdateSummary {
  failures: PluginUpdateFailure[];
  alreadyCurrent: number;
  /** Targets never started because `shouldStop` turned true. */
  notRun: PluginUpdateTarget[];
}

/** One install of a Claude Code plugin that has an update, as `update_owners` reports it. */
export interface PluginUpdateTarget {
  plugin_id: string;
  /** The install's own scope: `user`, `project`, `local`, or `managed`. */
  scope: string;
  project_path: string | null;
}

export type SkillUpdateAvailability =
  | { available: true; target: LifecycleTarget }
  | { available: true; plugin: PluginUpdateTarget }
  | { available: false; reason: string };

const PLUGIN_OWNER_PREFIX = "plugin:";

/** True when `skill` has an outdated owner that is not a plugin install: a managed copy or a fork. */
export function skillHasManagedUpdate(skill: Pick<InstalledSkill, "update_owner_ids">): boolean {
  return skill.update_owner_ids.some((ownerId) => !isPluginOwnerId(ownerId));
}

/** Plugin updates have no ledger owner: `updateSkill` cannot run them, `updatePlugin` does. */
export function isPluginOwnerId(ownerId: string | null | undefined): boolean {
  return ownerId?.startsWith(PLUGIN_OWNER_PREFIX) === true;
}

/** Every plugin install of `skill` with an update available. */
export function skillPluginUpdateTargets(
  skill: Pick<InstalledSkill, "update_owners">,
): PluginUpdateTarget[] {
  return uniquePluginTargets(
    (skill.update_owners ?? []).flatMap((update) =>
      isPluginOwnerId(update.owner_id)
        ? [
            {
              plugin_id: update.owner_id.slice(PLUGIN_OWNER_PREFIX.length),
              scope: update.plugin_scope ?? "user",
              project_path: update.plugin_project_path ?? null,
            },
          ]
        : [],
    ),
  );
}

const pluginOwnerIdFor = (target: PluginUpdateTarget) =>
  `${PLUGIN_OWNER_PREFIX}${target.plugin_id}`;

export const pluginTargetKey = (target: PluginUpdateTarget) =>
  `${target.plugin_id}|${target.scope}|${target.project_path ?? ""}`;

/** `targets` without repeats: one run per plugin id, scope, and project path. */
export function uniquePluginTargets(targets: PluginUpdateTarget[]): PluginUpdateTarget[] {
  return [...new Map(targets.map((target) => [pluginTargetKey(target), target])).values()];
}

/** Runs one plugin install update and resolves to the CLI's outcome and message. */
export type PluginInstallUpdater = (target: PluginUpdateTarget) => Promise<PluginUpdateResult>;

/** Only `updated` and `up_to_date` leave the plugin current; `skipped` and the rest do not. */
export function pluginUpdateSucceeded(result: PluginUpdateResult): boolean {
  return result.outcome === "updated" || result.outcome === "up_to_date";
}

/** A user-scope plugin serves every project; a project or local install serves only its own. */
function pluginUpdateAppliesTo(
  target: PluginUpdateTarget,
  selection: SkillLifecycleScopeSelection,
): boolean {
  if (target.scope === "project" || target.scope === "local") {
    return selection.scope === "project" && selection.projectPath === target.project_path;
  }
  return true;
}

/** Toast for a finished plugin update; any outcome but `updated` or `up_to_date` is a warning with the CLI's message. */
export function pluginUpdatedToast(
  pluginId: string,
  result: PluginUpdateResult,
): Omit<Toast, "id"> {
  if (!pluginUpdateSucceeded(result)) {
    return {
      type: "warning",
      title: `${pluginId} was not updated`,
      message: pluginNotUpdatedMessage(result),
    };
  }
  if (result.outcome === "up_to_date") {
    return { type: "info", title: `${pluginId} is already up to date` };
  }
  return {
    type: "success",
    title: "Plugin updated",
    message: `${pluginId} is updated. Restart Claude Code sessions to use it.`,
  };
}

function pluginNotUpdatedMessage(result: PluginUpdateResult): string {
  return result.message ?? `Claude Code reported "${result.outcome}" instead of updating it.`;
}

/**
 * Runs every plugin install of `skill` that has an update, toasting each result:
 * success and up-to-date as such, a skipped update as a warning with the CLI's message,
 * and a thrown error as an error. A failing install does not stop the next one.
 */
export async function updateSkillPluginsWithToasts(
  skill: Pick<InstalledSkill, "update_owners">,
  addToast: (toast: Omit<Toast, "id">) => void,
  updatePluginInstall: PluginInstallUpdater,
): Promise<PluginUpdateSummary> {
  const summary = await updatePluginTargets(skillPluginUpdateTargets(skill), (target) =>
    updatePluginInstall(target).then((result) => {
      if (pluginUpdateSucceeded(result)) addToast(pluginUpdatedToast(target.plugin_id, result));
      return result;
    }),
  );
  for (const failure of summary.failures) addToast(pluginFailureToast(failure));
  return summary;
}

/** A skipped plugin is a warning, any other failure an error. */
export function pluginFailureToast(failure: PluginUpdateFailure): Omit<Toast, "id"> {
  return failure.skipped
    ? {
        type: "warning",
        title: `${failure.target.plugin_id} was not updated`,
        message: failure.message,
      }
    : { type: "error", title: "Couldn't update plugin", message: failure.message };
}

/**
 * The header's "Pull latest" for a fork: pull upstream when the fork itself is outdated, then
 * run the skill's plugin installs. A failed pull is toasted and does not stop the plugins, which
 * are separate installs.
 */
export async function pullForkAndUpdatePlugins(
  skill: Pick<InstalledSkill, "name" | "update_owner_ids" | "update_owners">,
  pull: () => Promise<PullResult>,
  addToast: (toast: Omit<Toast, "id">) => void,
  updatePluginInstall: PluginInstallUpdater,
): Promise<void> {
  if (skillHasManagedUpdate(skill)) {
    try {
      const pulled = await pull();
      addToast(pullUpstreamToast(skill.name, pulled));
      const behind = behindDotfiles(skill.name, pulled);
      const dotfiles = dotfilesToast(behind && [behind]);
      if (dotfiles) addToast(dotfiles);
    } catch (error) {
      addToast({
        type: "error",
        title: "Pull upstream failed",
        message: error instanceof Error ? error.message : "Unknown error",
      });
    }
  }
  await updateSkillPluginsWithToasts(skill, addToast, updatePluginInstall);
}

/** List only scopes that hold a copy Remove can take. */
export function skillRemovableScopes(skill: SkillLifecycleView): SkillLifecycleScopeSelection[] {
  return lifecycleScopes(skill, isRemovalTarget);
}

/**
 * Scopes the skill page and bulk Update can act on: each scope with a mutable deployment, plus
 * each scope holding a copy whose owner the backend lists in `update_owners`. The backend lists
 * only owners it will update, such as a read-only copy that a wildcard dotagents entry installed.
 */
export function skillLifecycleScopes(
  skill: SkillLifecycleView & Pick<InstalledSkill, "update_owner_ids" | "update_owners">,
): SkillLifecycleScopeSelection[] {
  const updateOwnerIds = new Set(
    skillUpdateOwnerTargets(skill).flatMap(({ owner_id }) => owner_id ?? []),
  );
  return lifecycleScopes(
    skill,
    (deployment) =>
      deployment.mutability === "mutable" ||
      (deployment.owner_id != null && updateOwnerIds.has(deployment.owner_id)),
  );
}

function lifecycleScopes(
  skill: SkillLifecycleView,
  include: (deployment: Deployment) => boolean,
): SkillLifecycleScopeSelection[] {
  const selections: SkillLifecycleScopeSelection[] = [];
  const keys = new Set<string>();
  for (const deployment of skill.deployments) {
    if (!include(deployment)) continue;
    if (deployment.scope !== "global" && deployment.scope !== "project") continue;
    const projectPath = deployment.scope === "project" ? (deployment.project_path ?? null) : null;
    if (deployment.scope === "project" && !projectPath) continue;
    const key = `${deployment.scope}:${projectPath ?? ""}`;
    if (keys.has(key)) continue;
    keys.add(key);
    selections.push({ skillName: skill.name, scope: deployment.scope, projectPath });
  }
  return selections.sort((left, right) => {
    if (left.scope !== right.scope) return left.scope === "global" ? -1 : 1;
    return (left.projectPath ?? "").localeCompare(right.projectPath ?? "");
  });
}

/** Keep a valid scope selection for this skill, or select its first scope it can act on. */
export function skillLifecycleScopeSelection(
  skill: Parameters<typeof skillLifecycleScopes>[0],
  current?: SkillLifecycleScopeSelection | null,
): SkillLifecycleScopeSelection | null {
  const selections = skillLifecycleScopes(skill);
  if (current?.skillName === skill.name) {
    const match = selections.find(
      (selection) =>
        selection.scope === current.scope && selection.projectPath === current.projectPath,
    );
    if (match) return match;
  }
  return selections[0] ?? null;
}

/** Target the exact deployment selected in the UI. */
export function lifecycleTargetForDeployment(deployment: Deployment): LifecycleTarget {
  return { deployment_id: deployment.id };
}

/** A real folder that no installer knows: the user wrote it, copied it there or cloned it. */
export function isPlacedByUser(deployment: Deployment): boolean {
  return (
    (deployment.owner_kind === "manual" || deployment.owner_kind === "in-repo") &&
    !deployment.plugin &&
    !deployment.is_symlink &&
    deployment.backing.kind !== "linked-to" &&
    deployment.scope !== "parked"
  );
}

/** Whether a removal may start from this copy. A split copy goes with the skill it follows. */
function isRemovalTarget(deployment: Deployment): boolean {
  return deployment.mutability === "mutable" || isPlacedByUser(deployment);
}

/**
 * Whether the backend removes this copy (`check_removable` in `skill-studio-core`): a real folder
 * in the shared folder or in an agent's own folder, also one the user put there, unless a plugin
 * or a dotagents wildcard manages it. A split copy that still follows a skills.sh skill has that
 * skill's owner id, and stays.
 */
export function isRemovableCopy(deployment: Deployment): boolean {
  if (!isRemovalTarget(deployment)) return false;
  if (deployment.destination === "universal") return deployment.backing.kind === "canonical";
  return (
    deployment.backing.kind === "independent" &&
    (isPlacedByUser(deployment) ||
      deployment.owner_kind === "skills-sh" ||
      (deployment.owner_kind === "copy" && deployment.owner_id == null))
  );
}

function deploymentsInScope(
  skill: Pick<SkillLifecycleView, "deployments">,
  scope: "global" | "project",
  projectPath?: string | null,
): Deployment[] {
  return skill.deployments.filter(
    (deployment) =>
      deployment.scope === scope && (scope === "global" || deployment.project_path === projectPath),
  );
}

/** Where a folder's bytes really are: its own path unless the scan resolved it elsewhere. */
function realPath(deployment: Deployment): string {
  return deployment.resolved_path ?? deployment.path;
}

/**
 * The links the backend deletes together with `folder` (`links_into` in
 * `skill-studio-core`): per-skill links whose target is that folder. A
 * whole-directory link is the folder itself, so it is not one of them.
 */
function linksRemovedWith(skill: Pick<SkillLifecycleView, "deployments">, folder: Deployment) {
  return skill.deployments.filter(
    (deployment) =>
      (deployment.backing.kind === "linked-to" || deployment.is_symlink) &&
      !deployment.shared_via_whole_dir_link &&
      deployment.symlink_target === realPath(folder),
  );
}

/** Why Skill Studio removes nothing in a scope where no copy is one it can remove. */
function readOnlyScopeReason(skillName: string, inScope: Deployment[]): string {
  if (inScope.some((deployment) => deployment.plugin)) {
    return `${skillName} comes with a plugin. Uninstall the plugin from Locations.`;
  }
  if (inScope.every((deployment) => deployment.shared_via_whole_dir_link)) {
    return `The whole skills folder is a link here, so ${skillName} lives elsewhere. Remove it in the folder the link points to.`;
  }
  if (inScope.every((deployment) => deployment.is_symlink)) {
    return `${skillName} is a link to a folder elsewhere here. Use Reveal in Finder and delete the link; the folder it points to stays.`;
  }
  return `${skillName} is read-only here, so Skill Studio cannot remove it.`;
}

/** Resolve an aggregate skill only when one mutable owner matches the requested scope. */
export function lifecycleTargetForSkill(
  skill: SkillLifecycleView,
  scope: "global" | "project",
  projectPath?: string | null,
): LifecycleTarget {
  const inScope = deploymentsInScope(skill, scope, projectPath);
  const deployments = inScope.filter(isRemovalTarget);
  if (deployments.length === 0 && inScope.length > 0) {
    throw new Error(readOnlyScopeReason(skill.name, inScope));
  }
  const ownerIds = [...new Set(deployments.flatMap((deployment) => deployment.owner_id ?? []))];
  if (ownerIds.length === 1) return { owner_id: ownerIds[0] };
  if (ownerIds.length > 1) {
    throw new Error(
      `${skill.name} is installed from more than one source here. Manage each copy in Locations.`,
    );
  }
  const canonicalDeployments = deployments.filter(
    (deployment) =>
      deployment.backing.kind === "canonical" && deployment.destination === "universal",
  );
  // Without a shared copy, the one copy in an agent's own folder is the install.
  const installed =
    canonicalDeployments.length > 0 ? canonicalDeployments : deployments.filter(isRemovableCopy);
  if (installed.length === 1) {
    return lifecycleTargetForDeployment(installed[0]);
  }
  if (skill.deployments.length === 0 && skill.source_kind === "skills-sh" && scope === "global") {
    return { owner_id: `owner:v1/global/${skill.name}` };
  }
  throw new Error(
    `${skill.name} has separate copies in several agents' folders here. Remove each one from its row in Locations.`,
  );
}

/** Resolve aggregate removal without throwing during render. */
export function skillRemovalAvailability(
  skill: SkillLifecycleView,
  selection: SkillLifecycleScopeSelection,
): SkillRemovalAvailability {
  try {
    return { available: true, preview: skillRemovalPreview(skill, selection) };
  } catch (error) {
    return {
      available: false,
      reason: error instanceof Error ? error.message : "Remove each separate copy from Locations.",
    };
  }
}

export interface SkillRemovalChoice {
  /** Stable per scope and project path, since two projects can share a folder name. */
  key: string;
  selection: SkillLifecycleScopeSelection;
  preview: SkillRemovalPreview;
  label: string;
  confirmTitle: string;
  confirmMessage: string;
}

function pathSegments(path: string): string[] {
  return path.split("/").filter(Boolean);
}

/** The shortest trailing part of each path that no other path in `paths` ends with. */
export function distinctProjectNames(paths: string[]): Map<string, string> {
  const names = new Map<string, string>();
  for (const path of paths) {
    const segments = pathSegments(path);
    let name = path;
    for (let count = 1; count <= segments.length; count += 1) {
      const suffix = segments.slice(-count).join("/");
      const clash = paths.some(
        (other) => other !== path && pathSegments(other).slice(-count).join("/") === suffix,
      );
      if (!clash) {
        name = suffix;
        break;
      }
    }
    names.set(path, name);
  }
  return names;
}

/** Every scope the page header can remove the skill from, global first. */
export function skillRemovalChoices(skill: SkillLifecycleView): SkillRemovalChoice[] {
  const available = skillRemovableScopes(skill).flatMap((selection) => {
    const availability = skillRemovalAvailability(skill, selection);
    return availability.available ? [{ selection, preview: availability.preview }] : [];
  });
  const projectNames = distinctProjectNames(
    available.flatMap(({ selection }) => selection.projectPath ?? []),
  );
  return available.map(({ selection, preview }) => {
    const description = skillRemovalDescription(preview);
    if (selection.projectPath == null) {
      return {
        key: "global",
        selection,
        preview,
        label: available.length === 1 ? "Remove" : "Remove global install",
        confirmTitle: `Remove ${skill.name}?`,
        confirmMessage: description,
      };
    }
    const project = projectNames.get(selection.projectPath) ?? selection.projectPath;
    return {
      key: `project:${selection.projectPath}`,
      selection,
      preview,
      label: `Remove from ${project}`,
      confirmTitle: `Remove ${skill.name} from ${project}?`,
      confirmMessage: `Project: ${selection.projectPath}\n\n${description}`,
    };
  });
}

/** Why neither the page header nor the selection bar offers Remove - `null` when one does. */
export function skillRemovalBlockedReason(skill: SkillLifecycleView): string | null {
  if (skillRemovalChoices(skill).length > 0) return null;
  if (skill.deployments.some(isRemovableCopy)) {
    return "Has separate copies; remove each one from Locations";
  }
  if (skill.deployments.some((deployment) => deployment.plugin)) {
    return "Comes with a plugin; uninstall the plugin from Locations";
  }
  if (skill.deployments.some((deployment) => deployment.scope === "parked")) {
    return "Parked; turn it on first";
  }
  if (skill.deployments.some((deployment) => deployment.owner_kind === "wildcard-dotagents")) {
    return "Managed by dotagents; take it out of agents.toml first";
  }
  if (skill.deployments.some((deployment) => deployment.shared_via_whole_dir_link)) {
    return "In a skills folder that is a link; remove it where the link points to";
  }
  if (skill.deployments.some((deployment) => deployment.is_symlink)) {
    return "A link to a folder elsewhere; delete the link to remove it here";
  }
  return null;
}

/** One location a confirmed removal clears, and what it takes there. */
export type SkillLocationRemoval = Pick<SkillRemovalChoice, "selection" | "preview">;

/** Whether `removal` takes `deployment` away, as a folder or as a link to one. */
export function skillRemovalTakes(
  { selection, preview }: SkillLocationRemoval,
  deployment: Deployment,
): boolean {
  return (
    // Only uninstalling its plugin removes a plugin copy.
    !deployment.plugin &&
    deployment.scope === selection.scope &&
    (selection.scope === "global" || deployment.project_path === selection.projectPath) &&
    !preview.staying.includes(deployment)
  );
}

/** Whether the skill has no copy left once `removals` are done, so its row and its page can go. */
export function skillRemovalEmptiesSkill(
  skill: SkillLifecycleView,
  removals: SkillLocationRemoval[],
): boolean {
  return skill.deployments.every((deployment) =>
    removals.some((removal) => skillRemovalTakes(removal, deployment)),
  );
}

/**
 * Exact owner targets whose persisted update state reports a newer commit. The backend lists only
 * owners it will update, so a read-only copy it lists (a wildcard dotagents copy) stays here.
 */
export function skillUpdateOwnerTargets(
  skill: Pick<InstalledSkill, "update_owner_ids" | "update_owners">,
): LifecycleTarget[] {
  const ownerIds = (
    skill.update_owners?.map((update) => update.owner_id) ?? skill.update_owner_ids
  ).filter((ownerId) => !isPluginOwnerId(ownerId));
  return [...new Set(ownerIds)].map((owner_id) => ({ owner_id }));
}

/** Resolve an update only when the selected scope has one owner and that owner has an update. */
export function skillUpdateAvailability(
  skill: Pick<InstalledSkill, "name" | "deployments" | "update_owner_ids" | "update_owners">,
  selection: SkillLifecycleScopeSelection | null,
): SkillUpdateAvailability {
  // A skill with no managed folder (a plugin-only skill) has no scope to select; its plugin installs all apply.
  const ownerIds = new Set<string>();
  if (selection) {
    for (const deployment of deploymentsInScope(skill, selection.scope, selection.projectPath)) {
      if (deployment.owner_id) ownerIds.add(deployment.owner_id);
    }
  }
  const updateOwnerIds = new Set(
    skillUpdateOwnerTargets(skill).flatMap(({ owner_id }) => owner_id ?? []),
  );
  const ownersWithUpdate = [...ownerIds].filter((ownerId) => updateOwnerIds.has(ownerId));
  const pluginTargets = skillPluginUpdateTargets(skill).filter(
    (target) => !selection || pluginUpdateAppliesTo(target, selection),
  );
  if (ownersWithUpdate.length + pluginTargets.length > 1) {
    return {
      available: false,
      reason: `${skill.name} is installed from more than one source here. Update each copy in Locations.`,
    };
  }
  if (pluginTargets.length === 1) return { available: true, plugin: pluginTargets[0] };
  if (ownerIds.size === 0) {
    return { available: false, reason: "The selected scope has no managed update owner." };
  }
  if (ownersWithUpdate.length === 0) {
    return { available: false, reason: "The selected deployment is up to date." };
  }
  return { available: true, target: { owner_id: ownersWithUpdate[0] } };
}

type EditCheck = (targets: LifecycleTarget[]) => Promise<LocalEditsDto[]>;

/** An update flow's edit check, with the folders it reported. */
export interface CheckedFolders {
  /** The edit check, remembering the folders each verdict lists. */
  check: EditCheck;
  /** Every folder checked so far, as it was then: what the updates that follow may replace. */
  folders: () => ExpectedFolder[];
  /** What the updates checked so far would replace. */
  losses: () => EditLosses;
}

/** What the update of one install would replace. */
interface EditLoss {
  /** Why, when it is more than edits to the skill itself. */
  reason: string | null;
  /** True when no edit was found but some files could not be compared. */
  unsure: boolean;
}

/** The installs whose update would replace edits, by the owner (or deployment) checked. */
export type EditLosses = ReadonlyMap<string, EditLoss>;

export const NO_EDIT_LOSSES: EditLosses = new Map();

/** An `EditLoss` as the edits dialog names it. */
export interface NamedEditLoss extends EditLoss {
  skillName: string;
  /** The skill, and where it is installed when that is not clear. */
  label: string;
}

const lossesOf = (
  skill: Pick<InstalledSkill, "deployments" | "update_owner_ids">,
  losses: EditLosses,
) => {
  const own = new Set([
    ...skill.update_owner_ids,
    ...skill.deployments.flatMap((deployment) => [deployment.id, deployment.owner_id ?? ""]),
  ]);
  return [...losses].filter(([key]) => own.has(key));
};

/** Every install of `skills` whose update would replace edits, one entry per install. */
export function namedEditLosses(
  skills: readonly Pick<InstalledSkill, "name" | "deployments" | "update_owner_ids">[],
  losses: EditLosses,
): NamedEditLoss[] {
  const found = skills.flatMap((skill) =>
    lossesOf(skill, losses).map(([key, loss]) => ({
      ...loss,
      skillName: skill.name,
      projectPath: skill.deployments.find(({ id, owner_id }) => id === key || owner_id === key)
        ?.project_path,
    })),
  );
  const projects = distinctProjectNames(found.flatMap(({ projectPath }) => projectPath ?? []));
  return found.map(({ projectPath, ...loss }) => {
    const isAlone = found.filter((other) => other.skillName === loss.skillName).length === 1;
    const global = isAlone ? loss.skillName : `${loss.skillName} (Global)`;
    return {
      ...loss,
      label: projectPath ? `${loss.skillName} in ${projects.get(projectPath)}` : global,
    };
  });
}

/**
 * Wraps the edit check of one update flow so its updates can send back the folders it saw. The
 * backend updates only a folder that is among them and unchanged, so an edit made after the check,
 * such as while the edits dialog is open, is never replaced.
 */
export function recordCheckedFolders(checkEdits: EditCheck): CheckedFolders {
  const seen = new Map<string, ExpectedFolder>();
  const losses = new Map<string, EditLoss>();
  return {
    check: async (targets) => {
      const verdicts = await checkEdits(targets);
      for (const [index, verdict] of verdicts.entries()) {
        for (const folder of verdict.folders) seen.set(folder.path, folder);
        const key = targets[index]?.owner_id ?? targets[index]?.deployment_id;
        if (verdict.edited && key)
          losses.set(key, { reason: verdict.reason ?? null, unsure: verdict.unsure ?? false });
      }
      return verdicts;
    },
    folders: () => [...seen.values()],
    losses: () => losses,
  };
}

/**
 * The edit check failed, so nothing was checked and nothing may be updated. The check helpers'
 * callers turn a rejection into this with `.catch(editCheckFailed)` and tell the user.
 */
export class EditCheckFailed {
  readonly reason: string;
  constructor(cause: unknown) {
    this.reason = cause instanceof Error ? cause.message : String(cause);
  }
}

export const editCheckFailed = (cause: unknown) => new EditCheckFailed(cause);

/**
 * Checks every entry's target, so each has its folders on record, and returns the entries whose
 * update would replace edits. Rejects when the check fails: nothing was checked, so the caller
 * must not update.
 */
async function entriesWithLocalEdits<E extends { target: LifecycleTarget }>(
  entries: E[],
  checkEdits: EditCheck,
): Promise<E[]> {
  if (entries.length === 0) return [];
  const verdicts = await checkEdits(entries.map((entry) => entry.target));
  return entries.filter((_, index) => verdicts[index]?.checked && verdicts[index]?.edited);
}

/**
 * The skills among `skills` whose update would replace local edits. A target that Update refuses
 * itself (`checked: false`), such as a fork, counts as not edited; a check that fails rejects.
 * `targetsOf` narrows the check to the owners an update will actually replace.
 */
export async function skillsWithLocalEdits<
  T extends Pick<InstalledSkill, "update_owner_ids" | "update_owners">,
>(
  skills: T[],
  checkEdits: EditCheck,
  targetsOf: (skill: T) => LifecycleTarget[] = skillUpdateOwnerTargets,
): Promise<T[]> {
  const entries = skills.flatMap((skill) => targetsOf(skill).map((target) => ({ skill, target })));
  const edited = new Set((await entriesWithLocalEdits(entries, checkEdits)).map((e) => e.skill));
  return skills.filter((skill) => edited.has(skill));
}

type UpdateCopyView = Pick<InstalledSkill, "name" | "update_owner_ids" | "update_owners">;

/** Names one copy an update replaces: the skill, its owner, and for a plugin the install's scope and project. */
function updateCopyKey(skillName: string, update: OwnerUpdateInfo): string {
  return JSON.stringify([
    skillName,
    update.owner_id,
    update.plugin_scope ?? null,
    update.plugin_project_path ?? null,
  ]);
}

function updateCopiesOf(skill: UpdateCopyView): OwnerUpdateInfo[] {
  return (
    skill.update_owners ??
    skill.update_owner_ids.map((owner_id) => ({
      owner_id,
      latest_commit: null,
      latest_commit_at: null,
    }))
  );
}

/** Leave other owners of the same skill in the batch. */
export function skipReportedUpdates(skills: readonly InstalledSkill[]) {
  const skipped = new Map<string, Set<string>>();
  const keys = updateCopyKeys(skills);
  for (const skill of skills) {
    for (const owner of updateCopiesOf(skill)) {
      if (!owner.reported_source) continue;
      keys.delete(updateCopyKey(skill.name, owner));
      const names = skipped.get(owner.reported_source) ?? new Set<string>();
      names.add(skill.name);
      skipped.set(owner.reported_source, names);
    }
  }
  const message = [...skipped]
    .map(([why, names]) => "Skipped " + [...names].join(", ") + ". " + why)
    .join(" ");
  const names = new Set([...skipped.values()].flatMap((group) => [...group]));
  return {
    batch: skipped.size ? withUpdateCopies(skills, keys) : [...skills],
    reported: { message, names },
  };
}

/** Every copy of every skill in `skills` that has an update, by `updateCopyKey`. */
export function updateCopyKeys(skills: readonly UpdateCopyView[]): Set<string> {
  return new Set(
    skills.flatMap((skill) =>
      updateCopiesOf(skill).map((update) => updateCopyKey(skill.name, update)),
    ),
  );
}

/**
 * `skills` cut down to the copies named in `keys`: each skill keeps only
 * those of its update owners, and a skill left with none is dropped. A batch
 * runs on this, so it updates the copies that were checked for edits and
 * still have an update, never a copy that gained an update since.
 */
export function withUpdateCopies<T extends UpdateCopyView>(
  skills: readonly T[],
  keys: ReadonlySet<string>,
): T[] {
  return skills.flatMap((skill) => {
    const kept = updateCopiesOf(skill).filter((update) =>
      keys.has(updateCopyKey(skill.name, update)),
    );
    if (kept.length === 0) return [];
    return [
      {
        ...skill,
        update_owners: kept,
        update_owner_ids: [...new Set(kept.map((update) => update.owner_id))],
      },
    ];
  });
}

/**
 * The copies among `skills` whose update would replace local edits, by
 * `updateCopyKey`: the same check as `skillsWithLocalEdits`, one verdict per
 * copy, so a batch can tell which copies the user saw in the dialog.
 */
export async function editedUpdateCopies(
  skills: readonly UpdateCopyView[],
  checkEdits: EditCheck,
): Promise<Set<string>> {
  const entries = skills.flatMap((skill) => {
    const runnable = new Set(skillUpdateOwnerTargets(skill).map((target) => target.owner_id));
    return updateCopiesOf(skill).flatMap((update) => {
      const target = { owner_id: update.owner_id };
      return runnable.has(update.owner_id)
        ? [{ key: updateCopyKey(skill.name, update), target }]
        : [];
    });
  });
  return new Set((await entriesWithLocalEdits(entries, checkEdits)).map((entry) => entry.key));
}

/**
 * The one copy Fork accepts, by the rules of `ops_fork.rs`: the Global Universal folder of a skill
 * that skills.sh or dotagents installed, while no agent has a separate global copy.
 */
export function forkSource(skill: Pick<InstalledSkill, "deployments">): Deployment | undefined {
  const global = skill.deployments.filter((deployment) => deployment.scope === "global");
  if (global.some(({ backing, plugin }) => backing.kind === "independent" && !plugin))
    return undefined;
  return global.find(
    (deployment) =>
      deployment.destination === "universal" &&
      deployment.backing.kind === "canonical" &&
      !deployment.plugin &&
      (deployment.owner_kind === "skills-sh" ||
        deployment.owner_kind === "dotagents" ||
        deployment.owner_kind === "wildcard-dotagents"),
  );
}

/** Forks the folder behind `deployment`: an agent's link is not a folder that can be forked. */
export function forkTargetForCopy(deployment: Deployment): LifecycleTarget {
  return deployment.backing.kind === "linked-to"
    ? { deployment_id: deployment.backing.deployment_id }
    : lifecycleTargetForDeployment(deployment);
}

/** Whether saving an edit of `deployment` writes into the folder that Fork takes over. */
export function savingForks(
  skill: Pick<InstalledSkill, "deployments">,
  deployment: Deployment,
): boolean {
  const source = forkSource(skill);
  return source !== undefined && forkTargetForCopy(deployment).deployment_id === source.id;
}

/** The one deployment a skills.sh skill can be forked from: its Global Universal folder. */
export function forkableDeployment(
  skill: Pick<InstalledSkill, "deployments">,
): Deployment | undefined {
  const source = forkSource(skill);
  return source?.owner_kind === "skills-sh" ? source : undefined;
}

/** Whether a fork keeps every edit that the update of `skill` would replace. */
export function forkKeepsEdits(
  skill: Pick<InstalledSkill, "deployments" | "update_owner_ids">,
  losses: EditLosses,
): boolean {
  const deployment = forkableDeployment(skill);
  if (!deployment) return false;
  return lossesOf(skill, losses).every(
    ([key, { reason }]) =>
      reason === null && (key === deployment.owner_id || key === deployment.id),
  );
}

/** The outdated owners of a fork that are not the fork: a project copy still updates normally. */
export function besideForkTargets(
  skill: Pick<InstalledSkill, "deployments" | "update_owner_ids" | "update_owners">,
): LifecycleTarget[] {
  return skillUpdateOwnerTargets(skill).filter((target) =>
    skill.deployments.some(
      ({ owner_id, owner_kind }) => owner_id === target.owner_id && owner_kind !== "fork",
    ),
  );
}

/** Whether an update of `skill` pulls the fork it already is: not when only a copy beside it is outdated. */
export function pullsExistingFork(
  skill: Pick<InstalledSkill, "deployments" | "source_kind" | "update_owner_ids" | "update_owners">,
): boolean {
  return (
    skill.source_kind === "fork" &&
    skillUpdateOwnerTargets(skill).length > besideForkTargets(skill).length
  );
}

/** Pulls upstream on the fork `skill` is, or forks it first: `updateSkill` refuses a fork. */
export function pullSkillFork(
  skill: Pick<InstalledSkill, "name" | "deployments" | "source_kind">,
  pullFork: (target: LifecycleTarget) => Promise<PullResult>,
  fork?: (target: LifecycleTarget) => Promise<ForkRecord>,
): Promise<PullResult> {
  return fork && skill.source_kind !== "fork"
    ? forkThenPull(forkTargetForSkill(skill), fork, pullFork)
    : pullFork(lifecycleTargetForPark(skill));
}

export function partitionForkableSkills(skills: readonly InstalledSkill[], losses: EditLosses) {
  const forkable: InstalledSkill[] = [];
  const unforkable: InstalledSkill[] = [];
  for (const skill of skills) {
    if (forkKeepsEdits(skill, losses)) forkable.push(skill);
    else unforkable.push(skill);
  }
  return { forkable, unforkable };
}

/** The lifecycle target a fork of `skill` starts from; throws when the skill has no forkable folder. */
function forkTargetForSkill(skill: Pick<InstalledSkill, "name" | "deployments">): LifecycleTarget {
  const deployment = forkableDeployment(skill);
  if (!deployment) throw new Error(`${skill.name} has no Global Universal folder to fork.`);
  return lifecycleTargetForDeployment(deployment);
}

/**
 * `targets` minus the owner a fork replaces. Forking an edited skill turns
 * its Global Universal owner into the fork; every other owner (a project
 * copy, a per-harness copy) still needs its normal update.
 */
export function excludeForkedOwner(
  skill: Pick<InstalledSkill, "deployments">,
  targets: LifecycleTarget[],
): LifecycleTarget[] {
  const forkedOwnerId = forkableDeployment(skill)?.owner_id;
  return targets.filter((target) => !target.owner_id || target.owner_id !== forkedOwnerId);
}

/** Thrown when the fork was made but pulling upstream onto it failed: the edits are safe, only the update is missing. */
export class ForkPullError extends Error {
  readonly reason: string;

  constructor(cause: unknown, pluginFailures: string[] = []) {
    const reason = cause instanceof Error ? cause.message : String(cause);
    super(
      `The fork was made and your edits are kept, but pulling upstream failed: ${reason}. Use Pull latest to retry.${pluginFailures.length > 0 ? ` Plugin updates failed: ${pluginFailures.join("; ")}` : ""}`,
    );
    this.name = "ForkPullError";
    this.reason = reason;
  }
}

/**
 * Forks the skill at `target`, then pulls upstream on the new fork so the
 * user's edits and the update are merged. The pull goes to the fork's own
 * deployment id: the owner id the skill had before the fork no longer exists.
 * A failed fork changes nothing and rethrows; a failed pull after a good fork
 * throws `ForkPullError`.
 */
async function forkThenPull(
  target: LifecycleTarget,
  fork: (target: LifecycleTarget) => Promise<ForkRecord>,
  pullFork: (target: LifecycleTarget) => Promise<PullResult>,
): Promise<PullResult> {
  const record = await fork(target);
  try {
    return await pullFork({ deployment_id: record.deployment_id ?? target.deployment_id });
  } catch (error) {
    throw new ForkPullError(error);
  }
}

/**
 * "Fork and update" for one edited skill: fork the Global Universal copy and
 * pull upstream onto it, then run the normal update for every other owner
 * (project or per-harness copies), which the fork does not touch.
 */
export async function forkEditedAndUpdate(
  skill: Pick<InstalledSkill, "name" | "deployments" | "update_owner_ids" | "update_owners">,
  deps: {
    fork: (target: LifecycleTarget) => Promise<ForkRecord>;
    pullFork: (target: LifecycleTarget) => Promise<PullResult>;
    updateOwner: (
      target: LifecycleTarget,
    ) => Promise<{ success: boolean; error?: string | null; alreadyCurrent?: boolean }>;
    /** Runs the skill's plugin installs after the copies, when none of those failed. */
    updatePluginInstall?: PluginInstallUpdater;
  },
  options: { updateOthers: boolean } = { updateOthers: true },
): Promise<{
  pull: PullResult;
  others: SkillOwnerUpdateSummary;
  plugins: PluginUpdateSummary | null;
}> {
  let pull: PullResult;
  try {
    pull = await forkThenPull(forkTargetForSkill(skill), deps.fork, deps.pullFork);
  } catch (error) {
    if (error instanceof ForkPullError && options.updateOthers && deps.updatePluginInstall) {
      const plugins = await updatePluginTargets(
        skillPluginUpdateTargets(skill),
        deps.updatePluginInstall,
      );
      throw new ForkPullError(
        error.reason,
        plugins.failures.map((failure) => failure.message),
      );
    }
    throw error;
  }
  // react-doctor-disable-next-line react-doctor/server-sequential-independent-await -- a failed fork must leave the other copies untouched, and both steps write ~/.agents/.skill-lock.json
  const others = await updateOwnerTargets(
    options.updateOthers ? excludeForkedOwner(skill, skillUpdateOwnerTargets(skill)) : [],
    deps.updateOwner,
  );
  const pluginTargets =
    options.updateOthers && deps.updatePluginInstall && others.failures.length === 0
      ? skillPluginUpdateTargets(skill)
      : [];
  const plugins =
    deps.updatePluginInstall && pluginTargets.length > 0
      ? await updatePluginTargets(pluginTargets, deps.updatePluginInstall)
      : null;
  return { pull, others, plugins };
}

/**
 * Builds the toast for a finished `pull_fork_upstream` call. With a draft, the
 * skill did not change: its files wait in the editor, and `message` says when
 * the editor could not open. `message` alone is "Already up to date".
 */
export function pullUpstreamToast(skillName: string, result: PullResult): Omit<Toast, "id"> {
  const files = result.conflicts.join(", ");
  if (result.draft) {
    return {
      type: "warning",
      title: "Not updated: your edits overlap upstream's",
      message: [
        result.message,
        `Copy a prompt for your agent, or resolve ${files} in ${result.message ? result.draft.folder : "your editor"} and choose Pull latest again.`,
      ]
        .filter(Boolean)
        .join(" "),
      ...forkConflictHandOver([skillName]),
    };
  }
  if (result.conflicts.length > 0) {
    return {
      type: "warning",
      title: "Updated, but check the files both sides changed",
      message: files,
    };
  }
  if (result.message) {
    return { type: "info", title: result.message };
  }
  const updatedCount = result.merged.length + result.added.length + result.removed.length;
  return { type: "success", title: `Updated ${updatedCount} files` };
}

/** Short toast line naming the skills whose pull waits in a draft, or `undefined` when none does. */
export function conflictedSkillsNote(skillNames: string[]): string | undefined {
  if (skillNames.length === 0) return undefined;
  return `Not updated, because your edits overlap upstream's: ${skillNames.join(", ")}. Copy a prompt for your agent, or resolve the drafts in your editor and update again`;
}

/**
 * Run each owner update, then - when `updatePluginInstall` is given and every owner update
 * succeeded - each plugin install update, and return every failure for the UI.
 */
export async function updateSkillOwners(
  skill: Pick<InstalledSkill, "update_owner_ids" | "update_owners"> &
    Partial<Pick<InstalledSkill, "deployments">>,
  updateOwner: (
    target: LifecycleTarget,
  ) => Promise<{ success: boolean; error?: string | null; alreadyCurrent?: boolean }>,
  updatePluginInstall?: PluginInstallUpdater,
): Promise<SkillOwnerUpdateSummary> {
  const owners = await updateOwnerTargets(skillUpdateOwnerTargets(skill), updateOwner);
  const pluginTargets = updatePluginInstall ? skillPluginUpdateTargets(skill) : [];
  if (!updatePluginInstall || pluginTargets.length === 0 || owners.failures.length > 0) {
    return owners;
  }
  const plugins = await updatePluginTargets(pluginTargets, updatePluginInstall);
  return {
    attempted: owners.attempted + plugins.attempted,
    succeeded: owners.succeeded + plugins.succeeded,
    failures: plugins.failures,
    alreadyCurrent: (owners.alreadyCurrent ?? 0) + plugins.alreadyCurrent,
  };
}

/** Run an update for each plugin install in turn and return every failure. */
export async function updatePluginTargets(
  targets: PluginUpdateTarget[],
  updatePluginInstall: PluginInstallUpdater,
  shouldStop?: () => boolean | Promise<boolean>,
): Promise<PluginUpdateSummary> {
  const failures: PluginUpdateFailure[] = [];
  const notRun: PluginUpdateTarget[] = [];
  let succeeded = 0;
  let alreadyCurrent = 0;
  for (const target of targets) {
    // react-doctor-disable-next-line react-doctor/async-await-in-loop -- the stop check sits between sequential plugin updates
    if (await shouldStop?.()) {
      notRun.push(target);
      continue;
    }
    try {
      // Plugin updates are sequential because each takes the backend write lease.
      // react-doctor-disable-next-line react-doctor/async-await-in-loop -- concurrent plugin updates are refused by the backend write lease
      const result = await updatePluginInstall(target);
      if (pluginUpdateSucceeded(result)) {
        succeeded += 1;
        if (result.outcome === "up_to_date") alreadyCurrent += 1;
      } else {
        failures.push({
          ownerId: pluginOwnerIdFor(target),
          target,
          skipped: true,
          message: pluginNotUpdatedMessage(result),
        });
      }
    } catch (error) {
      failures.push({
        ownerId: pluginOwnerIdFor(target),
        target,
        message: error instanceof Error ? error.message : "Update failed without an error message.",
      });
    }
  }
  return { attempted: targets.length, succeeded, failures, alreadyCurrent, notRun };
}

/** Run an update for each owner target in turn and return every failure. */
async function updateOwnerTargets(
  targets: LifecycleTarget[],
  updateOwner: (
    target: LifecycleTarget,
  ) => Promise<{ success: boolean; error?: string | null; alreadyCurrent?: boolean }>,
): Promise<SkillOwnerUpdateSummary> {
  const failures: SkillOwnerUpdateFailure[] = [];
  let succeeded = 0;
  let alreadyCurrent = 0;
  for (const target of targets) {
    const ownerId = target.owner_id;
    if (!ownerId) continue;
    try {
      // Owner updates are sequential because the CLIs share lock files.
      // react-doctor-disable-next-line react-doctor/async-await-in-loop -- concurrent owner CLIs can race on the same ledger and are rejected by the backend mutation lock
      const result = await updateOwner(target);
      if (result.success) {
        succeeded += 1;
        if (result.alreadyCurrent) alreadyCurrent += 1;
      } else {
        failures.push({
          ownerId,
          message: result.error ?? "Update command failed without an error message.",
        });
      }
    } catch (error) {
      failures.push({
        ownerId,
        message: error instanceof Error ? error.message : "Update failed without an error message.",
      });
    }
  }
  return { attempted: targets.length, succeeded, failures, alreadyCurrent };
}

/**
 * The toast for a finished skill update, the same words wherever an update
 * result shows: all copies updated, some of them, or none.
 */
export function skillUpdateToast(
  skillName: string,
  summary: SkillOwnerUpdateSummary,
): Omit<Toast, "id"> {
  const failureMessage = summary.failures.map((failure) => failure.message).join("; ");
  if (summary.failures.length === 0) {
    if (summary.attempted > 0 && summary.alreadyCurrent === summary.attempted) {
      return { type: "info", title: `${skillName} is already up to date` };
    }
    return { type: "success", title: `Updated ${skillName}` };
  }
  if (summary.succeeded === 0) {
    return { type: "error", title: `Could not update ${skillName}`, message: failureMessage };
  }
  return {
    type: "warning",
    title: `Updated ${summary.succeeded} of ${summary.attempted} copies of ${skillName}`,
    message: failureMessage,
  };
}

/**
 * Whether `npx skills remove` deletes whatever sits at this folder's path. Of the
 * first-class agents, skills CLI 1.13.1 clears only Claude Code's `skills` folder: the others
 * read `.agents/skills`, and in their own folders it deletes only a link to the removed copy.
 * The folder is judged by agent and its parent folder's name, so a moved config home still
 * matches. The CLI also clears folders of agents that are not first-class: a project's
 * `agent/skills` and `data/skills`, and Eve's subagent folders. The backend refuses a removal
 * that would delete a real folder there (`refuse_unbacked_cli_deletions`).
 */
function skillsCliRemovesFolderAt(deployment: Deployment): boolean {
  if (deployment.plugin || basename(parentDirectory(deployment.path)) !== "skills") return false;
  return agentIdFromDeploymentLabel(deployment.agent) === "claude-code";
}

/** Describe the managed deployment group and linked locations removed by one exact target. */
export function skillRemovalPreview(
  skill: SkillLifecycleView,
  selection: SkillLifecycleScopeSelection,
): SkillRemovalPreview {
  const target = lifecycleTargetForSkill(skill, selection.scope, selection.projectPath);
  const managedDeployments = skill.deployments.filter(
    (deployment) =>
      (target.owner_id
        ? deployment.owner_id === target.owner_id
        : deployment.id === target.deployment_id) &&
      deployment.scope !== "parked" &&
      deployment.backing.kind !== "linked-to",
  );
  const linkedDeployments = managedDeployments.flatMap((folder) => linksRemovedWith(skill, folder));
  const otherLinks: Deployment[] = [];
  const removed = new Set([...managedDeployments, ...linkedDeployments]);
  let staying = deploymentsInScope(skill, selection.scope, selection.projectPath).filter(
    (deployment) => !removed.has(deployment),
  );
  if (managedDeployments.some((deployment) => deployment.owner_kind === "skills-sh")) {
    const cleaned = staying.filter(skillsCliRemovesFolderAt);
    const managedRealPaths = new Set(managedDeployments.map(realPath));
    const sameFolder = (deployment: Deployment) =>
      !deployment.is_symlink &&
      deployment.shared_via_whole_dir_link &&
      managedRealPaths.has(realPath(deployment));
    const lost = cleaned.filter((deployment) => !deployment.is_symlink && !sameFolder(deployment));
    if (lost.length > 0) {
      const paths = lost.map((copy) => homeRelativePath(copy.path)).join(", ");
      throw new Error(
        `Removing would also delete the separate ${lost.length === 1 ? "copy" : "copies"} at ${paths}, and Undo could not bring ${lost.length === 1 ? "it" : "them"} back. Delete or move ${lost.length === 1 ? "that copy" : "those copies"} first.`,
      );
    }
    // A link to a folder elsewhere is deleted too; only the link goes, so nothing is lost.
    // A link reached through a whole-folder link can still point at the removed folder.
    const symlinks = cleaned.filter((deployment) => deployment.is_symlink);
    const pointsAtRemoved = (deployment: Deployment) =>
      managedRealPaths.has(deployment.symlink_target ?? realPath(deployment));
    linkedDeployments.push(...symlinks.filter(pointsAtRemoved));
    otherLinks.push(...symlinks.filter((deployment) => !pointsAtRemoved(deployment)));
    const handled = new Set(symlinks);
    staying = staying.filter((deployment) => !handled.has(deployment));
  }
  return {
    target,
    managedDeployments,
    linkedDeployments,
    otherLinks,
    staying: staying.filter((deployment) => !deployment.shared_via_whole_dir_link),
  };
}

/** Preview one selected copy. A copy the backend does not remove has no Remove. */
export function skillDeploymentRemovalAvailability(
  skill: SkillLifecycleView,
  deployment: Deployment,
): SkillRemovalAvailability {
  if (!isRemovableCopy(deployment)) {
    return {
      available: false,
      reason: `Skill Studio does not delete this copy. Use Reveal in Finder and delete ${deployment.path} yourself.`,
    };
  }
  const linkedDeployments = linksRemovedWith(skill, deployment);
  const removed = new Set([deployment, ...linkedDeployments]);
  return {
    available: true,
    preview: {
      target: lifecycleTargetForDeployment(deployment),
      managedDeployments: [deployment],
      linkedDeployments,
      otherLinks: [],
      staying: deploymentsInScope(
        skill,
        deployment.scope === "project" ? "project" : "global",
        deployment.project_path,
      ).filter((other) => !removed.has(other) && !other.shared_via_whole_dir_link),
    },
  };
}

/** Describe the owner group and verified links that the target removes. */
export function skillRemovalDescription(preview: SkillRemovalPreview): string {
  const folderCount = preview.managedDeployments.length;
  const linkCount = preview.linkedDeployments.length;
  const removes = `This removes ${folderCount} folder${folderCount === 1 ? "" : "s"} and ${linkCount} link${linkCount === 1 ? "" : "s"} to ${folderCount === 1 ? "it" : "them"}.`;
  const stays =
    preview.staying.length > 0
      ? `The separate ${preview.staying.length === 1 ? "copy" : "copies"} at ${preview.staying.map((copy) => homeRelativePath(copy.path)).join(", ")} stay${preview.staying.length === 1 ? "s" : ""}.`
      : "Separate copies elsewhere stay.";
  const otherLinks = preview.otherLinks
    .map((link) => {
      const deleted = `It also deletes the link at ${homeRelativePath(link.path)}.`;
      return link.symlink_target && !link.symlink_is_broken
        ? `${deleted} The folder it points to, ${homeRelativePath(link.symlink_target)}, stays.`
        : deleted;
    })
    .join(" ");
  return [removes, otherLinks, stays, "You can undo this."].filter(Boolean).join(" ");
}

type ParkView = SkillLifecycleView & Partial<Pick<InstalledSkill, "parked" | "health">>;

/**
 * The skill's Global Universal folder: the live copy, or its parked copy once the
 * whole skill is parked. None when a parked copy is left behind beside a live
 * copy: the Locations card is where to act.
 */
function parkableDeployment(skill: ParkView): Deployment | undefined {
  if (leftBehindPairs(skill).length > 0) return undefined;
  if (skill.parked) {
    return skill.deployments.find(
      (deployment) =>
        deployment.scope === "parked" &&
        deployment.parked_origin?.kind === "universal" &&
        deployment.parked_origin.scope === "global",
    );
  }
  return skill.deployments.find(
    (deployment) =>
      deployment.scope === "global" &&
      deployment.destination === "universal" &&
      deployment.backing.kind === "canonical" &&
      !deployment.plugin,
  );
}

/**
 * Whether a row or the selection bar has something to move: for Park the Global
 * Universal folder, for Unpark any parked copy.
 */
export function skillCanPark(skill: ParkView): boolean {
  return skill.parked
    ? parkEveryAgentPlan(skill).targets.length > 0
    : parkableDeployment(skill) !== undefined;
}

/** The park verb a skill offers, or `null` when it has no folder `ops::park` can move. */
export function skillParkVerb(
  skill: SkillLifecycleView & Pick<InstalledSkill, "parked">,
): "Park" | "Unpark" | null {
  if (!skillCanPark(skill)) return null;
  return skill.parked ? "Unpark" : "Park";
}

/**
 * Mirrors `refuse_unparkable` in the core: the Universal folder may be a link
 * (a dev checkout), agent folders may not. A moved-aside copy is already off
 * and keeps its own restore action.
 */
function corePark(deployment: Deployment): boolean {
  return (
    deployment.scope !== "parked" &&
    deployment.disabled_by !== "studio-moved" &&
    !deployment.plugin &&
    deployment.backing.kind !== "linked-to" &&
    !deployment.symlink_is_broken &&
    (!deployment.is_symlink || deployment.destination === "universal")
  );
}

/** A copy an agent still loads: not parked, not moved aside, not turned off in the agent. */
export function isLiveCopy(deployment: Deployment): boolean {
  return deployment.scope !== "parked" && deployment.disabled_by === null;
}

interface ParkEveryAgentPlan {
  targets: LifecycleTarget[];
  /** Project folders in `targets`. Moving one shows as deleted files when git tracks it. */
  projectFolders: Deployment[];
}

/**
 * What the skill page's "Park for every agent" / "Turn on for every agent"
 * moves: each live folder the core can park, or each parked copy once the
 * whole skill is parked. Links are left out because the core moves or keeps
 * them by where they really point, which only a rescan shows. No targets when
 * a parked copy sits beside a live one; the Locations card resolves that first.
 */
export function parkEveryAgentPlan(skill: ParkView): ParkEveryAgentPlan {
  if (leftBehindPairs(skill).length > 0) return { targets: [], projectFolders: [] };
  if (skill.parked) {
    const parked = skill.deployments.filter((deployment) => deployment.scope === "parked");
    return {
      targets: parked.map((deployment) => ({ deployment_id: deployment.id })),
      projectFolders: [],
    };
  }
  const folders = skill.deployments.filter(corePark);
  return {
    targets: folders.map((deployment) => ({ deployment_id: deployment.id })),
    projectFolders: folders.filter((deployment) => deployment.scope === "project"),
  };
}

/**
 * What a row's or the selection bar's Park or Unpark moves. Park takes the Global Universal
 * folder; Unpark turns the skill on, so it brings back every parked copy.
 */
export function lifecycleTargetsForPark(skill: ParkView): LifecycleTarget[] {
  return skill.parked ? parkEveryAgentPlan(skill).targets : [lifecycleTargetForPark(skill)];
}

/** The Global Universal folder park/unpark may move. Project and Per harness stay independent. */
export function lifecycleTargetForPark(skill: ParkView): LifecycleTarget {
  const canonical = parkableDeployment(skill);
  if (!canonical) {
    throw new Error(
      `${skill.name} has no Global Universal folder to park. Project and per-agent copies stay separate.`,
    );
  }
  return { deployment_id: canonical.id };
}
