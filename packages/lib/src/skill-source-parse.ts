// ============================================================================
// Skill Studio - skill-source-parse
// Parses the Add-skill sheet's free-text "Source" field into a structured
// shape the backend's `add_skill` command can act on without re-parsing.
// See `AddSkillSheet` and the Rust-side `ParsedSkillSource` it's sent as.
// ============================================================================

export interface ParsedSkillSource {
  kind: "github" | "git" | "local";
  /** "owner/repo", for kind "github". */
  repo?: string;
  /** Path within the repo to the skill's directory, for kind "github". */
  path?: string;
  /** A pinned ref (branch, tag, or commit) from a `/tree/<ref>/...` or `/blob/<ref>/...` URL. */
  ref?: string;
  /** The one skill the source names: the directory of a
   * `/blob/<ref>/<path>/SKILL.md` URL, or the name in a skills.sh URL or in
   * `owner/repo@skill`, which have no `path` because they do not say where
   * the skill is. A `/tree/` URL or a bare path can just as well be a folder of many skills,
   * so it leaves this unset and the sheet lists the repo instead. */
  skillName?: string;
  /** The clone URL, for kind "git". */
  url?: string;
  /** The filesystem path, for kind "local". */
  localPath?: string;
}

const PARSE_ERROR = "Enter owner/repo, a GitHub URL, a skills.sh URL, or a local path";
/** dotagents and the `skills` tool get only the repo from `add_skill`, so a pin would be dropped
 * and the default branch installed in its place. */
const PINNED_ERROR =
  "A version or commit after @ can't be added here. Enter owner/repo for the latest";

/** After an `@`, a version or a full commit pins the repo; any other text names a skill. The same
 * rule as `skill_in_the_source` in ops_install.rs. */
const PIN = /^(?:v?\d+(?:\.\d+)+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?|[0-9a-fA-F]{40})$/;

/**
 * Parses `input`, trimmed, into a `ParsedSkillSource`, or `{ error }` when
 * none of the accepted forms match. Accepted forms: `owner/repo`,
 * `owner/repo/<path>`, `owner/repo@<skill>` as the `skills` tool writes it,
 * a `github.com` URL (bare, `/tree/<ref>/<path>`, or
 * `/blob/<ref>/<path>/SKILL.md`), a `skills.sh/<owner>/<repo>/<skill>` URL,
 * `git:<url>` or a `https://.../*.git` URL, and an absolute or `~/` local
 * path. `owner/repo@<version or commit>` gets an error of its own.
 */
export function parseSkillSource(input: string): ParsedSkillSource | { error: string } {
  const trimmed = input.trim();
  if (!trimmed) return { error: PARSE_ERROR };

  if (trimmed.startsWith("git:")) {
    const url = trimmed.slice("git:".length).trim();
    return url ? { kind: "git", url } : { error: PARSE_ERROR };
  }
  if (/^(https?:\/\/|git@)\S+\.git$/.test(trimmed)) {
    return { kind: "git", url: trimmed };
  }
  if (trimmed.startsWith("~/") || trimmed.startsWith("/")) {
    return { kind: "local", localPath: trimmed };
  }

  // An address copied from the browser can end in the open tab or heading.
  const webAddress = trimmed.replace(
    /^(https:\/\/(?:github\.com|skills\.sh)\/[^?#]*)[?#].*$/,
    "$1",
  );
  const githubUrl = webAddress.match(
    /^https:\/\/github\.com\/([^/]+)\/([^/]+?)\/?(?:\/(tree|blob)\/([^/]+)\/(.+))?$/,
  );
  if (githubUrl) {
    const [, owner, repoName, treeOrBlob, ref, rawPath] = githubUrl;
    const repo = `${owner}/${repoName}`;
    if (!treeOrBlob) return { kind: "github", repo };

    let path = rawPath.replace(/\/+$/, "");
    if (treeOrBlob === "blob") {
      if (!path.endsWith("/SKILL.md")) return { error: PARSE_ERROR };
      path = path.slice(0, -"/SKILL.md".length);
    }
    if (!path) return { error: PARSE_ERROR };
    if (treeOrBlob === "blob") {
      const skillName = path.split("/").filter(Boolean).pop();
      return { kind: "github", repo, path, ref, skillName };
    }
    return { kind: "github", repo, path, ref };
  }

  const skillsShUrl = webAddress.match(/^https:\/\/skills\.sh\/([^/]+)\/([^/]+)\/(.+?)\/?$/);
  if (skillsShUrl) {
    const [, owner, repoName, skill] = skillsShUrl;
    // The link names the skill, not its folder, so there is no path to give.
    return { kind: "github", repo: `${owner}/${repoName}`, skillName: skill };
  }

  if (trimmed.includes("://")) return { error: PARSE_ERROR };

  const atSource = trimmed.match(/^([A-Za-z0-9._-]+\/[A-Za-z0-9._-]+)@([A-Za-z0-9._+-]+)$/);
  if (atSource) {
    const [, repo, name] = atSource;
    return PIN.test(name) ? { error: PINNED_ERROR } : { kind: "github", repo, skillName: name };
  }

  const bareRepo = trimmed.match(
    /^([A-Za-z0-9._-]+)\/([A-Za-z0-9._-]+)((?:\/[A-Za-z0-9._-]+)*)\/?$/,
  );
  if (bareRepo) {
    const [, owner, repoName, rest] = bareRepo;
    const repo = `${owner}/${repoName}`;
    const path = rest.replace(/^\//, "");
    if (!path) return { kind: "github", repo };
    return { kind: "github", repo, path };
  }

  return { error: PARSE_ERROR };
}

/**
 * Fills in this module's optional `ParsedSkillSource` fields (unset while
 * the sheet only knows a few of them) with the `null`s the Rust
 * `ParsedSkillSource` DTO always serializes - see that type's doc comment
 * in `skill-types.generated.ts` for why every field there is required.
 */
export function toWireParsedSkillSource(
  source: ParsedSkillSource,
): import("./skill-types.generated").ParsedSkillSource {
  return {
    kind: source.kind,
    repo: source.repo ?? null,
    path: source.path ?? null,
    ref: source.ref ?? null,
    skillName: source.skillName ?? null,
    url: source.url ?? null,
    localPath: source.localPath ?? null,
  };
}

/**
 * The source to reinstall `skillName` from, read from the source text an
 * installer recorded, or `null` when that text names no GitHub repo or pins a version.
 * dotagents records a branch as `owner/repo@main`, which reads as a skill
 * name here: refused, because a reinstall without it takes another branch.
 */
export function reinstallSkillSource(recorded: string, skillName: string) {
  const source = parseSkillSource(recorded);
  if ("error" in source || source.kind !== "github") return null;
  if (!source.path && source.skillName && source.skillName !== skillName) return null;
  return toWireParsedSkillSource({ ...source, path: source.path ?? skillName, skillName });
}
