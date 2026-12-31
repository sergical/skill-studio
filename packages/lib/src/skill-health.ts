// ============================================================================
// Skill Studio - skill-health
// Home's and the Skills page's issue rows, built from `skill.health`: the
// problems the core rules (`crates/skill-studio-core/src/skill_health.rs`)
// found while scanning. The MCP and CLI reads use the same rules, so every
// surface names the same skills under Broken and Warnings. Nothing here
// decides whether something is wrong; it only words and groups it.
// ============================================================================

import { agentIdFromDeploymentLabel, isUnresolvedDeployment } from "./skill-coverage";
import {
  editableDeployments,
  isPluginOnly,
  ownDeployments,
  ownSkillsView,
} from "./skill-plugin-partition";
import { homeRelativePath } from "./skill-path-format";
import { describeSpecViolations, isUnquotedColonYaml } from "./skill-violation-text";
import type { Deployment, InstalledSkill } from "./skill-types";
import { HARNESS_CATALOG } from "./skill-types.generated";
import type { HealthProblem } from "./skill-types.generated";

/**
 * Kind of health issue a `HealthIssue` reports. `update-available` is not an
 * issue - see `skill-updates.ts`'s `skillsWithUpdates` - and neither is
 * `never-invoked` (noise, not a problem) or `missing-from-agents` (a
 * coverage gap, not something broken).
 */
export type HealthIssueKind =
  | "duplicate"
  | "broken-symlink"
  | "linked-root"
  | "parked-but-reinstalled"
  | "spec-violation"
  | "spec-warning"
  | "lock-only"
  | "hidden-code"
  | "reported-source"
  | "missing-skill"
  | "home-path";

/** One flagged condition for one skill, with a short human-readable reason. */
export interface HealthIssue {
  kind: HealthIssueKind;
  /** Broken: an agent cannot load the skill. From the core rule, never from `kind`. */
  level: HealthProblem["level"];
  skill: InstalledSkill;
  detail: string;
  /** The core problems this row stands for. */
  problems: HealthProblem[];
  /**
   * For `"linked-root"` only: the harness's agent id (e.g. `"claude-code"`,
   * what the backend commands key on, never the display label) and the
   * shared-folder root path it reads through. A `"linked-root"` issue isn't
   * really about one skill, it's about a harness/root pair, so `skill` above
   * is just a representative one for the row's harness marks and "Open"
   * action.
   */
  harness?: string;
  harnessLabel?: string;
  root?: string;
  /** For `"parked-but-reinstalled"` only: the two copies at one origin the fixes act on. */
  live?: Deployment;
  parked?: Deployment;
}

/**
 * Stable display order for issue kinds, shared by the dashboard's grouped
 * summary and the Skills list's issue filter.
 */
export const HEALTH_ISSUE_KIND_ORDER: HealthIssueKind[] = [
  // The two kinds about safety, so nothing outranks them.
  "hidden-code",
  "reported-source",
  "parked-but-reinstalled",
  // A root link outranks the per-skill issues below it: it is one structural
  // fault that blocks per-skill control for a whole harness, and Home only
  // previews the first few rows before collapsing the rest.
  "linked-root",
  "duplicate",
  "broken-symlink",
  "spec-violation",
  "spec-warning",
  "missing-skill",
  "home-path",
  "lock-only",
];

/**
 * The level each kind always has under the core rules, for the Learn page's
 * lists. A row's own level is `HealthIssue.level`.
 */
export const HEALTH_ISSUE_SEVERITY = {
  // The live copy still loads; the parked one is drift to resolve, not breakage.
  "parked-but-reinstalled": "warning",
  duplicate: "warning",
  "broken-symlink": "error",
  "linked-root": "warning",
  "spec-violation": "error",
  "spec-warning": "warning",
  "lock-only": "warning",
  // Agents load the skill; the script needs a person to look at it.
  "hidden-code": "warning",
  "reported-source": "warning",
  // Agents load the skill; a step of it has nothing to read or run.
  "missing-skill": "warning",
  "home-path": "warning",
} as const satisfies Record<HealthIssueKind, "error" | "warning">;

/** Singular/plural copy for one issue kind, for chip and row labels. */
export const HEALTH_ISSUE_KIND_LABEL = {
  "parked-but-reinstalled": {
    singular: "parked copy left behind",
    plural: "parked copies left behind",
  },
  duplicate: { singular: "skill differs between copies", plural: "skills differ between copies" },
  "broken-symlink": { singular: "broken link", plural: "broken links" },
  "linked-root": {
    singular: "agent reads the Universal folder through a root link",
    plural: "agents read the Universal folder through a root link",
  },
  "spec-violation": {
    singular: "skill with no description an agent can read",
    plural: "skills with no description an agent can read",
  },
  "spec-warning": {
    singular: "skill that loads differently per agent",
    plural: "skills that load differently per agent",
  },
  "lock-only": { singular: "skill only in the lock file", plural: "skills only in the lock file" },
  "hidden-code": {
    singular: "skill with a script that hides its code",
    plural: "skills with a script that hides its code",
  },
  "reported-source": {
    singular: "skill from a source reported for malware",
    plural: "skills from a source reported for malware",
  },
  "home-path": {
    singular: "skill with a path that may not work here",
    plural: "skills with paths that may not work here",
  },
  "missing-skill": {
    singular: "skill that needs a skill that is not installed",
    plural: "skills that need a skill that is not installed",
  },
} as const satisfies Record<HealthIssueKind, { singular: string; plural: string }>;

/** The first-class agents: the harness chip list in `SkillListFilterBar`. */
export const FIRST_CLASS_AGENTS = [
  "Claude Code",
  "Codex",
  "OpenCode",
  "pi",
  "Cursor",
  "Grok Build",
] as const;

/** The labels of the agents that read the folder of the agent labelled `agent`, or the shared one. */
export function agentsCoveredByDeployment(agent: string): readonly string[] {
  const owner = agentIdFromDeploymentLabel(agent);
  return HARNESS_CATALOG.filter((row) =>
    owner === "shared"
      ? row.readsSharedFolder
      : row.id === owner || row.readsFoldersOf.some((id) => id === owner),
  ).map((row) => row.label);
}

/**
 * "Global" or the project directory basename, plus the deployment's agent
 * (already a display label, e.g. "Claude Code" or "shared"), so two copies
 * at the same scope but different agents get distinct labels, e.g.
 * "Global · Claude Code", "Global · Universal folder", "webvitals.com · Universal folder".
 */
export function deploymentLabel(deployment: Deployment): string {
  const scope =
    deployment.scope === "project" && deployment.project_path
      ? (deployment.project_path.split("/").filter(Boolean).pop() ?? "Global")
      : "Global";
  const agent = deployment.agent === "shared" ? "Universal folder" : deployment.agent;
  return `${scope} · ${agent}`;
}

/** What reading a skill's health needs: its copies and the scan's health. */
type HealthView = Pick<InstalledSkill, "deployments"> & Partial<Pick<InstalledSkill, "health">>;

function copyById(skill: HealthView, id: string | null | undefined): Deployment | undefined {
  return id ? skill.deployments.find((deployment) => deployment.id === id) : undefined;
}

function problemsWith(skill: HealthView, codes: readonly HealthProblem["code"][]) {
  return (skill.health?.problems ?? []).filter((problem) => codes.includes(problem.code));
}

const HEADER_CODES = ["no_description", "unreadable_header", "header_warning"] as const;

/** Header lines of `skill` the core rule counts at `level`. */
export function headerProblemMessages(
  skill: InstalledSkill,
  level: HealthProblem["level"],
): string[] {
  return problemsWith(skill, HEADER_CODES)
    .filter((problem) => problem.level === level)
    .map((problem) => problem.message);
}

export type SpecViolationSeverity = "error" | "warning" | "note";

/**
 * How badly a `spec_violations` entry (from `frontmatter::validate_skill`, Rust side) hurts the
 * skill, from what Claude Code, Codex, OpenCode, and pi actually do
 * (docs/malformed-skill-frontmatter-impact.md). An error leaves no agent able to pick the skill on
 * its own: no description, or YAML the agents cannot read (Codex, OpenCode, and pi skip it; Claude
 * Code loads it without a description). A warning means agents disagree but most load it with its
 * description: an unquoted `: ` in a value (only pi skips it), a missing name (only OpenCode skips
 * it), another name, or conflicting settings. A note loads everywhere unchanged. An unrecognised
 * string is a warning, so a new Rust message is never silently ignored.
 *
 * For pages that grade each header line, notes included: the skill page and a catalog preview,
 * which has no scan. Broken and Warnings counts read `skill.health` instead; a parity test pins
 * this grading to the core rule (`header_problem_level`).
 */
export function specViolationSeverity(violation: string): SpecViolationSeverity {
  if (
    violation.startsWith("missing required frontmatter field: description") ||
    (violation.startsWith("invalid YAML frontmatter") && !isUnquotedColonYaml(violation))
  ) {
    return "error";
  }
  if (
    (violation.startsWith('name "') &&
      violation.includes("must be 1-64 lowercase a-z0-9 characters")) ||
    violation === "description exceeds 1024 characters" ||
    violation === "compatibility exceeds 500 characters" ||
    violation === "SKILL.md exceeds recommended 500 lines"
  ) {
    return "note";
  }
  return "warning";
}

/** True when an agent skips the skill because of `violation` - see `specViolationSeverity`. */
export function isBlockingSpecViolation(violation: string): boolean {
  return specViolationSeverity(violation) === "error";
}

/** True when `violation` makes agents disagree about the skill without stopping any from loading it. */
export function isSpecWarning(violation: string): boolean {
  return specViolationSeverity(violation) === "warning";
}

/**
 * The copy of `skill` to open so its spec violations are visible: the first readable copy with a
 * blocking violation, else with a warning, else the first readable copy with any violation, else `undefined`. A skill
 * with any own copy (readable or not) only considers its own copies (editable first), so a plugin copy's
 * problems never pull the page onto a read-only file; a plugin-only skill (or the plugin view,
 * which narrows to plugin copies) considers its plugin copies. A broken symlink has no readable
 * SKILL.md to show, so it never wins on violations alone. With `severity: "warning"` (a spec-warning
 * issue), a copy with a warning comes first, so the page opens the copy the issue is about.
 */
export function deploymentWithSpecViolations(
  skill: InstalledSkill,
  severity?: "warning",
): Deployment | undefined {
  const own = [...editableDeployments(skill), ...ownDeployments(skill)];
  const pool = ownDeployments(skill).length > 0 ? own : skill.deployments;
  const readable = pool.filter((d) => !isUnresolvedDeployment(d));
  if (severity === "warning") {
    return (
      readable.find((d) => d.spec_violations.some(isSpecWarning)) ??
      readable.find((d) => d.spec_violations.some(isBlockingSpecViolation)) ??
      readable.find((d) => d.spec_violations.length > 0)
    );
  }
  return (
    readable.find((d) => d.spec_violations.some(isBlockingSpecViolation)) ??
    readable.find((d) => d.spec_violations.some(isSpecWarning)) ??
    readable.find((d) => d.spec_violations.length > 0)
  );
}

/** The copies the core rule finds differing from the reference copy, and that reference. */
export function copiesThatDiffer(skill: HealthView) {
  const problems = problemsWith(skill, ["copies_differ"]);
  return {
    drifting: problems.flatMap((problem) => copyById(skill, problem.copy) ?? []),
    reference: copyById(skill, problems[0]?.other_copy) ?? null,
  };
}

/** A live copy and a parked copy of one skill at the same origin. */
export interface LeftBehindPair {
  live: Deployment;
  parked: Deployment;
}

/**
 * Parked copies whose origin has a live copy again, by the core rule: an install or sync, or a
 * hand `mv`, put a folder back where the parked one came from. Each pair needs one decision:
 * keep the live copy or keep the parked one.
 */
export function leftBehindPairs(skill: HealthView): LeftBehindPair[] {
  return problemsWith(skill, ["parked_copy_left_behind"]).flatMap((problem) => {
    const parked = copyById(skill, problem.copy);
    const live = copyById(skill, problem.other_copy);
    return parked && live ? [{ live, parked }] : [];
  });
}

/** What a script flagged `hidden_code` does, after its path. */
export const HIDDEN_CODE_WHAT = "unpacks hidden text and runs it as code, as malicious skills do.";
export const HIDDEN_CODE_FIX =
  "Do not run it. Check where the skill came from, or remove the skill.";

/** The scripts of `skill` that hide the code they run, each with the copy it is in. */
export function hiddenCodeScripts(skill: HealthView): { script: string; copy: string | null }[] {
  return problemsWith(skill, ["hidden_code"]).map((problem) => ({
    script: problem.message,
    copy: problem.copy ?? null,
  }));
}

/** What to say about `skill` when a source of it is on the list of sources reported for malware,
 * and the copy that came from that source. */
export function reportedSourceWarning(
  skill: HealthView,
): { message: string; copy: Deployment | undefined } | null {
  const [problem] = problemsWith(skill, ["reported_source"]);
  return problem ? { message: problem.message, copy: copyById(skill, problem.copy) } : null;
}

/** The instruction that depends on a path specific to a home folder. */
export function homePathWarning(skill: HealthView): string | undefined {
  return problemsWith(skill, ["home_path"])[0]?.message;
}

/** One sentence per skill that `skill` reads or runs and an agent cannot reach, as the core
 * wrote it: "SKILL.md:16 runs the skill grilling, which is not installed." */
export function missingSkillMessages(skill: HealthView): string[] {
  return problemsWith(skill, ["needs_missing_skill"]).map((problem) => problem.message);
}

/** The issue rows of one skill, one per kind (one per copy for broken links). */
function skillIssues(skill: InstalledSkill): HealthIssue[] {
  const issues: HealthIssue[] = [];
  const add = (
    kind: HealthIssueKind,
    rows: HealthProblem[],
    detail: string,
    extra: Partial<HealthIssue> = {},
  ) => {
    if (rows.length === 0) return;
    const level = rows.some((row) => row.level === "broken") ? "broken" : "warning";
    issues.push({ kind, level, skill, detail, problems: rows, ...extra });
  };

  const hidden = problemsWith(skill, ["hidden_code"]);
  add(
    "hidden-code",
    hidden,
    `${[...new Set(hidden.map((problem) => problem.message))].join(", ")} ${HIDDEN_CODE_WHAT} ${HIDDEN_CODE_FIX}`,
  );

  add(
    "reported-source",
    problemsWith(skill, ["reported_source"]),
    reportedSourceWarning(skill)?.message ?? "",
  );

  const [pair] = leftBehindPairs(skill);
  add(
    "parked-but-reinstalled",
    problemsWith(skill, ["parked_copy_left_behind"]),
    "A live copy and a parked copy of the same folder both exist",
    pair ? { ...pair } : {},
  );

  for (const problem of problemsWith(skill, ["linked_root"])) {
    const copy = copyById(skill, problem.copy);
    const harness = copy ? agentIdFromDeploymentLabel(copy.agent) : undefined;
    const agent = copy?.agent ?? "An agent";
    add(
      "linked-root",
      [problem],
      `${agent} reads the Universal folder through a root link at ${homeRelativePath(problem.message)}. Skills cannot be switched off for ${agent} one at a time until it is converted to per-skill links.`,
      { harness: harness ?? undefined, harnessLabel: copy?.agent, root: problem.message },
    );
  }

  const drifting = problemsWith(skill, ["copies_differ"]);
  const differing = drifting.flatMap((problem) => copyById(skill, problem.copy) ?? []);
  const reference = copyById(skill, drifting[0]?.other_copy);
  const count = differing.length === 1 ? "1 copy differs" : `${differing.length} copies differ`;
  add(
    "duplicate",
    drifting,
    reference
      ? `${count}: ${differing.map(deploymentLabel).join("; ")}, from ${deploymentLabel(reference)}`
      : count,
  );

  for (const problem of problemsWith(skill, ["broken_link"])) {
    const copy = copyById(skill, problem.copy);
    add(
      "broken-symlink",
      [problem],
      copy
        ? `Broken link: ${deploymentLabel(copy)} → ${copy.symlink_target ?? copy.path}`
        : "Broken link",
    );
  }

  const blocking = problemsWith(skill, ["no_description", "unreadable_header"]);
  add("spec-violation", blocking, describeSpecViolations(blocking.map((p) => p.message)));
  const warnings = problemsWith(skill, ["header_warning"]);
  add("spec-warning", warnings, describeSpecViolations(warnings.map((p) => p.message)));
  add(
    "missing-skill",
    problemsWith(skill, ["needs_missing_skill"]),
    missingSkillMessages(skill).join(" "),
  );
  const paths = problemsWith(skill, ["home_path"]);
  add("home-path", paths, paths[0]?.message ?? "");
  add(
    "lock-only",
    problemsWith(skill, ["no_folder"]),
    skill.deployments.length === 0
      ? "In the lock file but not deployed anywhere"
      : "A lock file lists it, but its folder there is missing",
  );
  return issues;
}

/**
 * Every issue the core rules found across `skills`, one row per kind and skill (one per copy for
 * broken links). Updates and coverage gaps are not issues. Sorted by `HEALTH_ISSUE_KIND_ORDER`
 * then skill name, so both the dashboard and the Skills view show a stable order.
 */
export function collectDashboardIssues(skills: InstalledSkill[]): HealthIssue[] {
  return skills.flatMap(skillIssues).sort((a, b) => {
    const orderDiff =
      HEALTH_ISSUE_KIND_ORDER.indexOf(a.kind) - HEALTH_ISSUE_KIND_ORDER.indexOf(b.kind);
    return orderDiff !== 0 ? orderDiff : a.skill.name.localeCompare(b.skill.name);
  });
}

/**
 * The issues Home, Skills and the command palette count under Broken and Warnings: every issue
 * of the user's own skills, and a script that hides its code in a plugin's skill too. A plugin's
 * other problems are not the user's to fix, but a plugin that may be malicious is theirs to remove.
 */
export function attentionIssues(skills: InstalledSkill[]): HealthIssue[] {
  const own = collectDashboardIssues(ownSkillsView(skills));
  const fromPlugins = collectDashboardIssues(skills.filter(isPluginOnly)).filter(
    (issue) => issue.kind === "hidden-code",
  );
  return [...fromPlugins, ...own];
}
