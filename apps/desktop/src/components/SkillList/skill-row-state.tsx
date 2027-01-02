// ============================================================================
// skill-row-state - The single highest-ranked thing a row needs to say about
// a skill, and `whereFacts`, the disk-location/harness-reach model every
// row renders.
// ============================================================================

import {
  AGENT_LABELS,
  ATTENTION_LABEL,
  ATTENTION_ORDER,
  ATTENTION_ROW_LABEL,
  attentionCategoryOf,
  issueBrief,
  isUnquotedColonYaml,
} from "@skill-studio/lib";
import type {
  AgentId,
  AttentionCategory,
  Deployment,
  HealthIssue,
  InstalledSkill,
  SkillAttention,
} from "@skill-studio/lib";
import { harnessIdFromLabel } from "../ui/HarnessIcon";

/** What a row says about its skill: why it is in its group, and the one button that helps. */
export interface RowState {
  kind: AttentionCategory | "parked";
  /** The state in words, for a screen reader: "Warning". */
  label: string;
  /** The row's reason, short enough for its column; `null` when the group's name says it all. */
  note: string | null;
  /** The reason under a fold line that says the problem: what tells this row from the next. */
  foldNote: string | null;
  /** What the reason leaves out, one line each, for its tooltip. */
  more: string[];
  /** The row's one button, run by `useSkillListAct`. */
  action: string | null;
}

/** The button of a row whose fix is on the skill's page. */
export const OPEN_ACTION = "Open";

/** What the row's button does about `issue`: the repair itself where one exists, else the page
 * that explains it. `null` for a parked copy left behind: `RowFixButton` offers its choice. */
function issueAction(issue: HealthIssue): string | null {
  if (issue.problems.some(({ message }) => isUnquotedColonYaml(message))) return "Fix";
  if (issue.kind === "duplicate") return "Compare";
  return issue.kind === "parked-but-reinstalled" ? null : OPEN_ACTION;
}

/** "Aug 25, 2026", or `null` when the day is not known. */
function parkedSince(parkedAt: string | null | undefined): string | null {
  const date = new Date(parkedAt ?? Number.NaN);
  if (Number.isNaN(date.getTime())) return null;
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" });
}

/** The state of `skill`, from its entry in `attentionBySkill`, so a row, its group and Home name
 * the same problem. `null` when the skill needs nothing. */
export function rowState(
  skill: InstalledSkill,
  attention: SkillAttention | undefined,
): RowState | null {
  if (attention?.issue) {
    const { what, text, which, more } = issueBrief(attention.issue);
    return {
      kind: attention.category,
      label: ATTENTION_ROW_LABEL[attention.category],
      note: what,
      foldNote: which ?? what,
      // The lines on two copies name both places, so `text` would say one of them twice.
      more: [
        ...(attention.issue.kind === "duplicate" ? [] : [text]),
        ...more.map((line) => line.text),
      ],
      action: issueAction(attention.issue),
    };
  }
  if (attention) {
    const label = ATTENTION_ROW_LABEL.update;
    return { kind: "update", label, note: null, foldNote: null, more: [], action: "Update" };
  }
  if (!skill.parked) return null;
  return {
    kind: "parked",
    label: "Parked",
    note: parkedSince(skill.parked_at),
    foldNote: null,
    more: [],
    action: "Unpark",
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

/** `AGENT_LABELS`'s first-class agents, in order - `whereFacts`'
 * default list. */
export const DEFAULT_HARNESS_LIST: HarnessListEntry[] = AGENT_LABELS.flatMap((label) => {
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

/** Resolves a deployment's `agent` display label to a harness id: the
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
    label: harness === "shared" ? "Universal folder" : d.agent,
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
 * `harnessList` defaults to `DEFAULT_HARNESS_LIST`. */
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
      label,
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

/** Each state group's name in the command palette and the Skills table. The rest of the skills
 * are not called healthy: some are read by no agent. */
export const ROW_GROUP_LABEL = {
  ...ATTENTION_LABEL,
  healthy: "All other skills",
  parked: "Parked",
} satisfies Record<RowGroup, string>;

/** Which group a row sorts into: its one attention category, then a quiet "parked" fact, else
 * healthy. `attention` is the skill's entry from `attentionBySkill`. */
export function rowGroup(skill: InstalledSkill, attention: SkillAttention | undefined): RowGroup {
  return attentionCategoryOf(attention) ?? (skill.parked ? "parked" : "healthy");
}
