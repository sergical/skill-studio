// ============================================================================
// skill-row-state - The single highest-ranked thing a row needs to say about
// a skill, and `whereFacts`, the disk-location/harness-reach model every
// row renders.
// ============================================================================

import {
  AGENT_MATRIX_LABELS,
  deploymentDisplayName,
  ATTENTION_LABEL,
  ATTENTION_ORDER,
  attentionCategoryOf,
  copiesThatDiffer,
  describeSpecViolations,
  headerProblemMessages,
  hiddenCodeScripts,
  missingSkillMessages,
  homePathWarning,
  reportedSourceWarning,
  isUnquotedColonYaml,
} from "@skill-studio/lib";
import type {
  AgentId,
  AttentionCategory,
  AttentionFilter,
  Deployment,
  HealthIssueKind,
  InstalledSkill,
  SkillAttention,
} from "@skill-studio/lib";
import { buildScopeGroups, skillRollup } from "../SkillDetail/skill-location-status";
import { harnessIdFromLabel } from "../ui/HarnessIcon";

export type RowLevel = "error" | "warning" | "info" | "muted";
/** Which ladder rung produced the state; picks the glyph in SkillRowCells. `"issue"` is a Home
 * dashboard issue standing in for a group's severity - the shared Skills list never produces it. */
type RowKind = "violation" | "rollup" | "update" | "parked" | "issue";

/** Short row-glyph label per `HealthIssueKind` - `HEALTH_ISSUE_KIND_LABEL`'s phrases read as
 * "N skills that fail to load", too long for a row's tooltip title. */
const ISSUE_ROW_LABEL = {
  "spec-violation": "Spec violation",
  "spec-warning": "Spec warning",
  "broken-symlink": "Broken link",
  "parked-but-reinstalled": "Parked copy left behind",
  duplicate: "Copies differ",
  "linked-root": "Linked root",
  "lock-only": "Lock entry only",
  "hidden-code": "Hidden code",
  "reported-source": "Reported source",
  "missing-skill": "Missing skill",
  "home-path": "Check path",
} as const satisfies Record<HealthIssueKind, string>;

export interface RowState {
  kind: RowKind;
  level: RowLevel;
  label: string;
  detail: string | null;
  /** The row's one fix, named on its Fix button and run by `useSkillListAct`. */
  action: string | null;
}

/** "Parked · Aug 25, 2026" / "Parked" — copied from InstalledSkillHeader's chip. */
function parkedChipLabel(parkedAt: string | null | undefined): string {
  if (!parkedAt) return "Parked";
  const date = new Date(parkedAt);
  if (Number.isNaN(date.getTime())) return "Parked";
  return `Parked · ${date.toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" })}`;
}

/** The one thing this row most needs to say, in ladder order: a script that hides its code or a
 * source reported for malware (the two problems about safety), then blocking spec
 * violation, then an unquoted colon in the YAML (most agents still load it, Fix quotes it),
 * then the folder rollup, then an update or parked.
 * `null` when the skill is unremarkable. */
export function rowState(skill: InstalledSkill): RowState | null {
  const unsafe = safetyRowState(skill);
  if (unsafe) return unsafe;
  const blocking = headerProblemMessages(skill, "broken");
  if (blocking.length > 0) {
    return {
      kind: "violation",
      level: "error",
      label: "Blocking spec violation",
      detail: describeSpecViolations(blocking),
      action: "Fix",
    };
  }
  const colonYaml = headerProblemMessages(skill, "warning").filter(isUnquotedColonYaml);
  if (colonYaml.length > 0) {
    return {
      kind: "violation",
      level: "warning",
      label: ISSUE_ROW_LABEL["spec-warning"],
      detail: describeSpecViolations(colonYaml),
      action: "Fix",
    };
  }

  const rollup = skillRollup(skill, buildScopeGroups(skill));
  const [head, second] = rollup.tip.split("\n");
  // The tooltip's first line introduces a list ("1 broken link inside:"); the row shows it as a phrase.
  const first = head.replace(/( inside)?:$/, "");
  if (rollup.level === "error") {
    return {
      kind: "rollup",
      level: "error",
      label: first,
      detail: second ?? null,
      // Every error fix lives on the skill's page, which the row click already opens.
      action: null,
    };
  }
  if (rollup.level === "warning") {
    const hasDrift = copiesThatDiffer(skill).drifting.length > 0;
    return {
      kind: "rollup",
      level: "warning",
      label: first,
      detail: second ?? null,
      action: hasDrift ? "Compare" : null,
    };
  }

  const missing = missingSkillMessages(skill);
  if (missing.length > 0) {
    return {
      kind: "violation",
      level: "warning",
      label: ISSUE_ROW_LABEL["missing-skill"],
      detail:
        missing.length === 1 ? missing[0] : `Needs ${missing.length} skills that are not installed`,
      // The fix is to install the skill it names, or to change the line: both are on its page.
      action: null,
    };
  }

  const pathWarning = homePathWarning(skill);
  if (pathWarning) {
    return {
      kind: "violation",
      level: "warning",
      label: ISSUE_ROW_LABEL["home-path"],
      detail: pathWarning,
      action: null,
    };
  }

  const update = updateRowState(skill);
  if (update) return update;
  if (skill.parked) {
    return {
      kind: "parked",
      level: "muted",
      label: parkedChipLabel(skill.parked_at),
      detail: null,
      action: "Unpark",
    };
  }
  return null;
}

/** "Global · Claude Code: Broken link." -> "Claude Code"; "Global: SKILL.md: ..." -> "SKILL.md: ...".
 * The scope prefix repeats the row's Where column, so the note keeps only the agent, or the
 * condition itself when no single agent owns it. */
function detailWithoutScope(detail: string): string {
  const split = detail.indexOf(": ");
  if (split === -1) return detail;
  const where = detail.slice(0, split).split(" · ");
  const scopeParts = where[0] === "Project" ? 2 : 1;
  if (where[0] !== "Global" && where[0] !== "Project") return detail;
  const agent = where.slice(scopeParts).join(" · ");
  return agent || detail.slice(split + 2);
}

/** The Skills row's note: only what the group header, the Where column and the fix button do
 * not already say. A spec violation shows its reason, a folder issue its count and the agent it
 * hits, an update nothing (the group and the button say it), a parked skill the day it parked. */
export function rowNote(state: RowState | null): string | undefined {
  if (!state) return undefined;
  switch (state.kind) {
    case "violation":
      return state.detail ?? state.label;
    case "rollup":
      return state.detail ? `${state.label} · ${detailWithoutScope(state.detail)}` : state.label;
    case "update":
      return undefined;
    case "parked": {
      const day = state.label.replace(/^Parked( · )?/, "");
      return day ? `Since ${day}` : undefined;
    }
    case "issue":
      return state.label;
  }
}

/** The safety rung on its own, so the Updates group shows it too: an update must not be the
 * only thing the row offers for a skill that may be malicious. */
export function safetyRowState(skill: InstalledSkill): RowState | null {
  const [hidden] = hiddenCodeScripts(skill);
  if (hidden) {
    return {
      kind: "violation",
      level: "warning",
      label: ISSUE_ROW_LABEL["hidden-code"],
      detail: `Do not run ${hidden.script}: it hides its code`,
      // What to do depends on where the skill came from, which its page shows.
      action: null,
    };
  }
  if (!reportedSourceWarning(skill)) return null;
  return {
    kind: "violation",
    level: "warning",
    label: ISSUE_ROW_LABEL["reported-source"],
    detail: "Source reported for malware",
    action: null,
  };
}

/** The "Update available" rung on its own, so the Updates group can show it without running the
 * rest of `rowState`'s ladder (a spec violation or rollup issue would otherwise outrank it). */
export function updateRowState(skill: InstalledSkill): RowState | null {
  if (skill.update_owner_ids.length === 0) return null;
  return {
    kind: "update",
    level: "info",
    label: "Update available",
    detail: null,
    action: "Update",
  };
}

type DiskLocationKind = "global" | "project";

/** One deployment's fact sheet, for a `DiskLocation`'s or `HarnessReach`'s
 * per-deployment line. `scope`/`resolvedPath` back a linked entry's
 * "→ target" line and a Globe-vs-project icon. */
interface LocationEntry {
  harness: AgentId | "shared";
  label: string;
  path: string;
  how: How;
  readOnly: boolean;
  disabled: boolean;
  scope: DiskLocationKind;
  resolvedPath: string | null;
}

/** How one deployment reaches the skill: the Universal folder's own copy, a
 * symlink into it, an own copy elsewhere, or a symlink that no longer
 * resolves. */
type How = "universal" | "linked" | "own" | "broken";

/** One place a skill lives on disk - the Universal folder's global scope, or
 * a project root - and every deployment installed there. */
export interface DiskLocation {
  kind: DiskLocationKind;
  name: string;
  path: string;
  entries: LocationEntry[];
}

/** One first-class harness, whether it reaches the skill at all, and how
 * (worst deployment wins), for the Harnesses group. */
export interface HarnessReach {
  harness: AgentId;
  label: string;
  reached: boolean;
  how: How | null;
  disabled: boolean;
  entries: LocationEntry[];
  /** The agent whose folder this one reads the skill from, when it has no copy of its own. */
  viaFolderOf?: string;
}

interface WhereFacts {
  locations: DiskLocation[];
  harnesses: HarnessReach[];
}

/** One harness `whereFacts` can render, in the order the Harnesses group
 * draws it. */
export interface HarnessListEntry {
  label: string;
  harness: AgentId;
}

/** `AGENT_MATRIX_LABELS`'s six first-class agents, in order - `whereFacts`'
 * default list. */
export const DEFAULT_HARNESS_LIST: HarnessListEntry[] = AGENT_MATRIX_LABELS.flatMap((label) => {
  const harness = harnessIdFromLabel(label);
  return harness && harness !== "shared" ? [{ label, harness }] : [];
});

/** `shared` sorts first, then `harnessList` order - the Universal folder is
 * the source every harness reaches through, so it leads a location's or
 * harness list's entries. */
function harnessRank(harness: AgentId | "shared", harnessList: HarnessListEntry[]): number {
  if (harness === "shared") return -1;
  return harnessList.findIndex((entry) => entry.harness === harness);
}

/** Resolves a deployment's `agent` display label to a harness id: the six
 * first-class labels `harnessIdFromLabel` knows, or a label match against
 * the harness list itself. */
function resolveHarness(
  agentLabel: string,
  harnessList: HarnessListEntry[],
): AgentId | "shared" | null {
  return (
    harnessIdFromLabel(agentLabel) ??
    harnessList.find((entry) => entry.label === agentLabel)?.harness ??
    null
  );
}

/** How one deployment reaches the skill: a dangling symlink is "broken"
 * first, else the Universal folder's own copy (or the shared root itself) is
 * "universal", else a symlink into it is "linked", else it's its own
 * independent copy. */
function deploymentHow(d: Deployment, harness: AgentId | "shared"): How {
  if (d.is_symlink && d.resolved_path === null) return "broken";
  if (harness === "shared" || d.backing.kind === "canonical") return "universal";
  if (
    d.backing.kind === "linked-to" ||
    (d.is_symlink && /\/\.agents\/skills\//.test(d.resolved_path ?? ""))
  )
    return "linked";
  return "own";
}

function locationEntry(d: Deployment, harness: AgentId | "shared"): LocationEntry {
  return {
    harness,
    label: harness === "shared" ? "Universal folder" : deploymentDisplayName(d.agent),
    path: d.path,
    how: deploymentHow(d, harness),
    readOnly: d.mutability === "read-only",
    disabled: d.disabled,
    scope: d.scope === "project" && d.project_path ? "project" : "global",
    resolvedPath: d.resolved_path ?? null,
  };
}

/** Worst-wins ordering for a `HarnessReach`'s single `how`: a broken link is
 * worse news than a healthy one anywhere else. */
const HOW_SEVERITY = { broken: 3, linked: 2, own: 1, universal: 0 } satisfies Record<How, number>;

/** Splits a skill's deployments into the disk locations they sit in and the
 * harnesses that reach them.
 * `harnessList` defaults to `DEFAULT_HARNESS_LIST`'s six. */
export function whereFacts(
  skill: InstalledSkill,
  harnessList: HarnessListEntry[] = DEFAULT_HARNESS_LIST,
): WhereFacts {
  const globalDeployments = skill.deployments.filter((d) => d.scope !== "project");

  const locationsByKey = new Map<string, DiskLocation>();
  if (globalDeployments.length > 0) {
    locationsByKey.set("global", { kind: "global", name: "Global", path: "~", entries: [] });
  }
  for (const d of skill.deployments) {
    if (d.scope !== "project" || !d.project_path) continue;
    const key = `project:${d.project_path}`;
    if (!locationsByKey.has(key)) {
      locationsByKey.set(key, {
        kind: "project",
        name: d.project_path.split("/").filter(Boolean).pop() ?? d.project_path,
        path: d.project_path,
        entries: [],
      });
    }
  }

  for (const d of skill.deployments) {
    const harness = resolveHarness(d.agent, harnessList);
    if (!harness) continue;
    const entry = locationEntry(d, harness);
    const key = d.scope === "project" && d.project_path ? `project:${d.project_path}` : "global";
    locationsByKey.get(key)?.entries.push(entry);
  }

  const locations = [...locationsByKey.values()]
    .map((location) => ({
      ...location,
      entries: [...location.entries].sort(
        (a, b) => harnessRank(a.harness, harnessList) - harnessRank(b.harness, harnessList),
      ),
    }))
    .sort((a, b) => {
      if (a.kind === "global") return -1;
      if (b.kind === "global") return 1;
      return a.name.localeCompare(b.name);
    });

  const harnesses: HarnessReach[] = harnessList.map(({ harness, label }) => {
    // Global first, then projects - the same order the harness's own tooltip lines read.
    const entries = locations.flatMap((l) => l.entries.filter((e) => e.harness === harness));
    const reached = entries.length > 0;
    const how = reached
      ? entries.reduce<How>(
          (worst, e) => (HOW_SEVERITY[e.how] > HOW_SEVERITY[worst] ? e.how : worst),
          entries[0].how,
        )
      : null;
    return {
      harness,
      label: deploymentDisplayName(label),
      reached,
      how,
      disabled: reached && entries.every((e) => e.disabled),
      entries,
    };
  });

  return { locations, harnesses };
}

/** The list's state groups: what needs the user, most serious first, then healthy, then parked. */
export type RowGroup = AttentionCategory | "healthy" | "parked";

/** Every state group, in display order. */
export const ROW_GROUP_ORDER: readonly RowGroup[] = [...ATTENTION_ORDER, "healthy", "parked"];

/** Each state group's header label - the Skills table's and the command palette's. */
export const ROW_GROUP_LABEL = {
  ...ATTENTION_LABEL,
  healthy: "Healthy",
  parked: "Parked",
} satisfies Record<RowGroup, string>;

/** Which group a row sorts into: the attention category Home lists the skill under (the one
 * `filter` picked, else its most serious), then a quiet "parked" fact, else healthy.
 * `attention` is the skill's entry from `attentionBySkill`. */
export function rowGroup(
  skill: InstalledSkill,
  attention: SkillAttention | undefined,
  filter?: AttentionFilter,
): RowGroup {
  return attentionCategoryOf(attention, filter) ?? (skill.parked ? "parked" : "healthy");
}
