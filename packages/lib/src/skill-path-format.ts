// ============================================================================
// Skill Studio - skill-path-format
// Two ways of shortening an absolute path for display: `homeRelativePath`
// swaps a leading home directory for "~", `shortProjectPath` keeps only the
// last two segments. Moved out of SkillListFilterBar.tsx so SkillLocationsCard
// can share the same logic.
// ============================================================================

import type { Deployment } from "./skill-types";

/** `/Users/x/...` or `/home/x/...` -> `/Users/x` or `/home/x`, `null` for anything else. */
function guessHomeDir(path: string): string | null {
  const match = /^(\/(?:Users|home)\/[^/]+)/.exec(path);
  return match ? match[1] : null;
}

/**
 * `/Users/x/src/a` -> `~/src/a`. `home` overrides the guessed home directory
 * (useful for tests, or once the real home dir is known); without it, the
 * home directory is guessed from the path's own `/Users/<user>` or
 * `/home/<user>` prefix. Paths outside any home directory are returned as-is.
 */
export function homeRelativePath(path: string, home?: string): string {
  const base = home ?? guessHomeDir(path);
  if (!base || !path.startsWith(base)) return path;
  return `~${path.slice(base.length)}`;
}

/** True for a `*`-suffixed `TrackedProjects.added` entry, e.g. `~/src/*` - mirrors
 * `tracked_projects::is_pattern`. A trailing slash is allowed. Used to keep a pattern out of
 * install-target pickers, which only make sense for a single concrete folder. */
export function isProjectPattern(path: string): boolean {
  const trimmed = path.endsWith("/") ? path.slice(0, -1) : path;
  return (trimmed.split("/").pop() ?? trimmed) === "*";
}

/** A shortened "~/…/last-two-segments" form of `path`, e.g. for a project menu's secondary line. */
export function shortProjectPath(path: string): string {
  const segments = path.split("/").filter(Boolean);
  return `~/${segments.slice(-2).join("/")}`;
}

/** A path's last segment, e.g. for showing a project without its full path. */
export function basename(path: string): string {
  return path.split("/").pop() ?? path;
}

type CopyPlace = Pick<Deployment, "project_path" | "project_repo">;

/** The project a copy counts as: its repository when its folder is a git worktree. */
export function copyProject(copy: CopyPlace) {
  return copy.project_repo ?? copy.project_path;
}

/** Whether a copy is in `project`. A repository has the copies in its worktrees too; a worktree
 * that the user added by hand has its own. */
export function isCopyInProject(copy: CopyPlace, project: string): boolean {
  return copy.project_path === project || copy.project_repo === project;
}

/** Names a copy's project where its folder matters too: "storefront", or
 * "storefront, worktree t3-1a317df9" for a copy in a worktree. */
export function copyProjectName(copy: CopyPlace): string | undefined {
  if (!copy.project_path) return undefined;
  const folder = basename(copy.project_path);
  if (!copy.project_repo) return folder;
  const repo = basename(copy.project_repo);
  // Codex gives each worktree the repository's own name, in a folder of its own.
  const worktree = folder === repo ? basename(parentDirectory(copy.project_path)) : folder;
  return `${repo}, worktree ${worktree}`;
}

/** `folders` for a change that is saved in the chosen folder: every one by name, then the
 * worktrees, those of one repository together. */
export function worktreesLast(folders: readonly string[], repos: Record<string, string> = {}) {
  const repoOf = (folder: string) => repos[folder] ?? "";
  return [...folders].sort(
    (a, b) => repoOf(a).localeCompare(repoOf(b)) || basename(a).localeCompare(basename(b)),
  );
}

/**
 * Everything before a path's last segment. Used wherever a deployment's
 * skills root has to be derived from the skill directory it points at.
 */
export function parentDirectory(path: string): string {
  const idx = path.lastIndexOf("/");
  return idx > 0 ? path.slice(0, idx) : path;
}
