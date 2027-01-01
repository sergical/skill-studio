// ============================================================================
// Skill Studio - mock-tauri
// Installs a `mockIPC` handler that answers every `invoke` the desktop
// frontend makes from an in-memory `SkillSnapshot`, so the app runs in a
// plain browser tab with no Tauri runtime behind it. Generalized from the
// single-skill mock `packages/marketing/capture/main.tsx` used to hand-roll:
// every handler here acts on whichever skill/deployment the payload names.
// ============================================================================

import type { InvokeArgs } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { z } from "zod";
import {
  agentIdFromDeploymentLabel,
  agentDisplayName,
  deploymentMatchesHarness,
  deploymentLabelFromAgentId,
  HARNESS_CATALOG,
  INSTALL_HARNESSES,
  isProjectPattern,
  isUnquotedColonYaml,
} from "@skill-studio/lib";
import type {
  AddSkillOperationEvent,
  AgentId,
  AgentOffOutcome,
  RestoreOutcome,
  AgentOnOutcome,
  AgentOffRefusal,
  BackgroundStatus,
  BulkTargetResult,
  Deployment,
  DisabledBy,
  DiscoverySourceSetting,
  FixSkillOutcome,
  HarnessesChoice,
  InstalledSkill,
  OpenSessions,
  PastedSkillCheck,
  ProjectFolder,
  RemoveOutcome,
  SkillEvent,
  SkillException,
  SkillSnapshot,
  SplitCopy,
  SplitOutcome,
  TrackedProjects,
  UpdateAllItem,
} from "@skill-studio/lib";
import type { EditorChoices, EditorOption } from "@skill-studio/lib";
import {
  deployment,
  fallbackSkillContent,
  HARNESS_HOME,
  HARNESS_PROJECT,
  harnessSkillContent,
  skill,
} from "./skill-fixture";
import { withScannedHealth } from "./scanned-health";
import { mockListingReport } from "./mock-listing";
import { mockRequirements } from "./mock-requirements";
import { updateTargetRefusal } from "./scanned-deployment";
import { mockUsageCompare } from "./mock-usage-compare";
import { mockSessionActions, mockSkillSessionsReport } from "./mock-sessions";
import { mockPackAdd, mockPackRestore, mockPackChange, mockPackReport } from "./mock-packs";
import { SPLIT_UPDATE_NOTE } from "../../components/SkillDetail/skill-split-model";

/** Mirrors the core's `split_target_root` with default `CODEX_HOME` and OpenCode config root. */
function splitCopyPath(harness: string, skillName: string, projectPath: string | null): string {
  const global = projectPath === null;
  const root =
    harness === "opencode"
      ? global
        ? ".config/opencode/skills"
        : ".opencode/skills"
      : harness === "pi"
        ? global
          ? ".pi/agent/skills"
          : ".pi/skills"
        : `.${harness.replace(/-code$|-build$/, "")}/skills`;
  return `${projectPath ?? HARNESS_HOME}/${root}/${skillName}`;
}

/** Mirrors `ops_agent_off::join_labels`: "Codex", "Codex and Claude Code", "A, B and C". */
function joinLabels(labels: string[]): string {
  if (labels.length < 2) return labels.join("");
  return `${labels.slice(0, -1).join(", ")} and ${labels[labels.length - 1]}`;
}

/** Mirrors `frontmatter_repair::propose_colon_scalar_repair` for the case the fixture has: the one
 * top-level `name` or `description` whose plain value holds `: `. A description becomes a block
 * scalar, a name is quoted. `null` when no single such line exists. */
function quoteColonScalar(content: string): string | null {
  const lines = content.split("\n");
  const end = lines.indexOf("---", 1);
  if (lines[0] !== "---" || end === -1) return null;
  const candidates = lines.slice(1, end).flatMap((line, offset) => {
    const match = /^(name|description): (.*)$/.exec(line);
    const value = match?.[2] ?? "";
    const plain = !/^['"|>[{]/.test(value) && !value.endsWith(":") && !value.includes(" #");
    return match && value.includes(": ") && plain
      ? [{ index: offset + 1, key: match[1], value }]
      : [];
  });
  if (candidates.length !== 1) return null;
  const [{ index, key, value }] = candidates;
  lines[index] =
    key === "description" ? `description: |-\n  ${value}` : `name: '${value.replace(/'/g, "''")}'`;
  return lines.join("\n");
}

/** One native confirm (`ask`) the app showed, and the answer the harness gave it. */
interface AskedDialog {
  title: string | null;
  message: string;
  answer: boolean;
}

/** What the harness exposes on `window.__harness` for an agent driving the app. */
interface HarnessControl {
  setHistory(events: SkillEvent[]): void;
  snapshot(): SkillSnapshot;
  /** Bumps `revision` and emits `skills://snapshot`, exactly like a real background rebuild. */
  publish(next: SkillSnapshot): Promise<void>;
  /** Publishes new activity over the same skills, like the refresh after a transcript write. */
  publishActivity(activity: Pick<SkillSnapshot, "invocations">): Promise<void>;
  /** How many times the app has read the agents' skill lists and compared how they use skills. */
  homeReads(): { listing: number; compare: number };
  /** Publishes `snapshot` with one skill replaced by `transform`'s result. */
  updateSkill(name: string, transform: (skill: InstalledSkill) => InstalledSkill): Promise<void>;
  /** Replaces the background status and emits `skills://background-status`, like a worker starting or finishing. */
  publishBackgroundStatus(next: BackgroundStatus): Promise<void>;
  /** Every native confirm the app showed, oldest first. */
  asked(): AskedDialog[];
  /** Answers the next native confirm with `answer`; every other one gets OK. */
  answerNextAsk(answer: boolean): void;
  /** Replaces a SKILL.md on "disk", like an edit made outside the app. */
  writeSkillMd(path: string, content: string): void;
  /** The SKILL.md on "disk" at `path`, as the app reads it. */
  readSkillMd(path: string): string;
  /** Holds every later answer `ms` long, like `?latency=<ms>`, without slowing the app's start. */
  setLatency(ms: number): void;
  /** How many update commands Update all has started, each a `npx skills` or `dotagents` call. */
  updateCommandsStarted(): number;
  /** Feedback reports Settings submitted, including a delivery that the harness refused. */
  feedbackSends(): string[];
  /** Keeps each feedback send running until `releaseFeedbackSends`, so a test can act mid-send. */
  holdFeedbackSends(): void;
  releaseFeedbackSends(): void;
  catalogRequests(): number;
  setCatalogOnline(online: boolean): void;
  /** Keeps each update or remove command running until `releaseUpdateCommands`, so a test can act mid-command. */
  holdUpdateCommands(): void;
  releaseUpdateCommands(): void;
  /** Makes a fork's pulls wait in a draft until it is resolved. */
  holdPull(skill: string, held: boolean): void;
  /** Makes a fork's pull say that chezmoi still has the old version. */
  keepInChezmoi(skill: string): void;
  /** Makes every removal of the skill fail with `reason`, as a folder the CLI cannot delete does.
   * With `partly`, the links to the folder are gone by then, and Undo can bring them back. */
  refuseRemoval(skill: string, reason: string, partly?: boolean): void;
}

declare global {
  interface Window {
    __harness?: HarnessControl;
  }
}

/** The `AddSkillRequest`/`AddSkillsRequest` fields the harness's `add_skill` family of handlers
 * actually reads - narrower than the real DTOs so `z.parse` doesn't have to reproduce every
 * field the Add Skill sheet sends. */
const addRequestSchema = z
  .object({
    scope: z.enum(["global", "project"]),
    project_path: z.string().nullable().optional(),
    method: z.enum(["dotagents", "skills-sh", "copy"]),
    source: z
      .object({
        kind: z.enum(["github", "git", "local"]),
        skillName: z.string().nullable(),
        repo: z.string().nullable(),
        url: z.string().nullable(),
      })
      .passthrough(),
    skills: z.array(z.object({ name: z.string() }).passthrough()).optional(),
  })
  .passthrough();
type AddRequestLike = z.infer<typeof addRequestSchema>;

const pastedDraftSchema = z.object({
  text: z.string(),
  name: z.string(),
  description: z.string(),
});

/** Mirrors `skill_create::check_draft` for the two problems the Paste tab acts on: the frontmatter
 * fence wins, else the Name and Description fields fill it. */
function checkPastedDraft(draft: z.infer<typeof pastedDraftSchema>): PastedSkillCheck {
  const text = draft.text.replace(/\r\n/g, "\n").replace(/^[\n \t]+/, "");
  const fence = /^---\n([\s\S]*?)\n---(\n|$)/.exec(text);
  const field = (key: "name" | "description") =>
    (fence
      ? new RegExp(`^${key}:[ \t]*(.+)$`, "m").exec(fence[1])?.[1].trim()
      : draft[key].trim()) || null;
  const name = field("name");
  const description = field("description");
  const problems = [
    ...(name ? [] : ["missing required frontmatter field: name"]),
    ...(description ? [] : ["missing required frontmatter field: description"]),
  ];
  return {
    has_frontmatter: fence !== null,
    name,
    description,
    problems,
    can_save: !problems.length,
  };
}

const SOURCE_KIND_BY_METHOD = {
  dotagents: "dotagents",
  "skills-sh": "skills-sh",
  copy: "manual",
} as const satisfies Record<AddRequestLike["method"], InstalledSkill["source_kind"]>;

const OWNER_KIND_BY_METHOD = {
  dotagents: "dotagents",
  "skills-sh": "skills-sh",
  copy: "copy",
} as const satisfies Record<AddRequestLike["method"], Deployment["owner_kind"]>;

type ObjectInvokeArgs = Exclude<InvokeArgs, number[] | ArrayBuffer | Uint8Array>;

function isObjectInvokeArgs(payload: InvokeArgs | undefined): payload is ObjectInvokeArgs {
  return (
    payload !== undefined &&
    !Array.isArray(payload) &&
    !(payload instanceof ArrayBuffer) &&
    !(payload instanceof Uint8Array)
  );
}

/** Seeded into `trackedProjects.added` below: a folder added by hand that no longer exists, so the
 * Settings "Project folders" card always has a "Folder not found" row to show. */
const ARCHIVED_CLIENT_PROJECT = `${HARNESS_HOME}/src/archived-client`;

/** The six discovery harnesses, in the display order `discovery_harnesses()` yields on the Rust
 * side - see `crates/skill-studio-host/src/discovery.rs`'s `HISTORY_SOURCES`. */
const DISCOVERY_HARNESSES = HARNESS_CATALOG.flatMap((row) =>
  row.projectDiscovery ? [row.id] : [],
);

interface Gate {
  promise: Promise<void>;
  release: () => void;
}

/** Work that awaits `promise` stays running until the test calls `release`. */
function closedGate(): Gate {
  let release = () => {};
  const promise = new Promise<void>((resolve) => {
    release = resolve;
  });
  return { promise, release };
}

/** Installs the mock Tauri IPC layer and returns the control the harness (or the marketing
 * capture page) drives it with. */
export function installMockTauri(
  initial: SkillSnapshot,
  setup: {
    agents?: string[];
    claudeFraction?: number;
    githubSkills?: ReadonlyMap<string, ReadonlyMap<string, string>>;
  } = {},
): HarnessControl {
  let currentSnapshot = withScannedHealth(initial);
  const originalPackSources = new Map<string, string>();
  let configuredTokens: string | null = null;
  // Mirrors the event store: newest first, as `list_skill_events` returns it. An event Activity
  // can undo keeps its own inverse, as the core's journal does: the copies it wrote, the copies
  // it took away, and each SKILL.md it wrote with the text that was there before. Restoring it
  // reverses those and leaves later changes to the skill alone.
  const events: SkillEvent[] = [];
  interface EventInverse {
    /** The skill as it was, put back whole when the event removed it. */
    skill: InstalledSkill;
    written: Set<string>;
    addedExceptions: Set<SkillException>;
    droppedExceptions: SkillException[];
    takenAway: Deployment[];
    /** Each SKILL.md the event wrote or moved, with its text before and right after. */
    files: Map<string, { before: string | undefined; after: string | undefined }>;
  }
  const inverses = new Map<string, EventInverse>();

  /** Records how to undo the event that turned `before` into `after` (`null`: removed). */
  function rememberInverse(
    eventId: string,
    before: InstalledSkill,
    after: InstalledSkill | null,
    files = new Map<string, string | undefined>(),
  ): void {
    const added = (from: SkillException[] = [], to: SkillException[] = []) => {
      const old = new Set(from);
      return to.filter((by) => !old.has(by));
    };
    const kept = new Set(after?.deployments);
    const was = new Set(before.deployments);
    inverses.set(eventId, {
      skill: before,
      written: new Set(after?.deployments.flatMap((d) => (was.has(d) ? [] : [d.id]))),
      addedExceptions: new Set(added(before.exceptions, after?.exceptions)),
      droppedExceptions: added(after?.exceptions, before.exceptions),
      takenAway: before.deployments.filter((d) => !kept.has(d)),
      files: new Map(
        [...files].map(([path, text]) => [
          path,
          { before: text, after: harnessSkillContent.get(path) },
        ]),
      ),
    });
  }

  /** `item` with `inverse` applied: what the event wrote goes, what it took away comes back. */
  function applyInverse(item: InstalledSkill, inverse: EventInverse): InstalledSkill {
    if (inverse.skill.source_kind === "fork" && item.source_kind !== "fork") {
      item = { ...item, source_kind: "fork", fork: inverse.skill.fork };
    }
    const deployments = [
      ...item.deployments.filter((d) => !inverse.written.has(d.id)),
      ...inverse.takenAway,
    ];
    const allParked = deployments.every((d) => d.scope === "parked");
    return {
      ...item,
      deployments,
      exceptions: [
        ...(item.exceptions ?? []).filter((by) => !inverse.addedExceptions.has(by)),
        ...inverse.droppedExceptions,
      ],
      spec_violations: [...new Set(deployments.flatMap((d) => d.spec_violations))],
      description: inverse.skill.description,
      has_spec: inverse.skill.has_spec,
      parked: allParked,
      parked_at: allParked ? item.parked_at : null,
    };
  }
  // What each parked folder was before it moved, keyed by the parked deployment's id, so unpark
  // puts back the same folder and the links that pointed at it.
  const parkedFrom = new Map<string, Deployment[]>();
  const askedDialogs: AskedDialog[] = [];
  const askAnswers: boolean[] = [];
  // `?usage-notice` starts as someone who turned telemetry on before it included usage counts.
  let usageNoticeDue = new URLSearchParams(location.search).has("usage-notice");
  let telemetryEnabled = usageNoticeDue;
  let feedbackFailOnceUsed = false;
  const feedbackSends: string[] = [];
  // `null` until the welcome screen or Settings saves a choice. The welcome
  // switch stays on only while this is absent.
  let savedTelemetryChoice: boolean | null = null;
  let automaticUpdates = true;
  let updateChecked = false;
  const addOperations = new Map<string, AddSkillOperationEvent>();
  const pausedForTrust = new Map<string, { request: AddRequestLike; batch: boolean }>();
  // Mirrors `trusted_dotagents_sources`: every repository a fixture skill came from was trusted
  // when it was added.
  const trustedSources = new Set<string>();
  for (const item of initial.skills) trustedSources.add(item.source.toLowerCase());
  // Mirrors the backend's `~/.agents/skill-studio.json` `projects` key - the register/unregister/
  // import handlers below mutate it with the same track/untrack rules as `TrackedProjects` in
  // `crates/skill-studio-core`, and `get_tracked_projects` reads it back.
  let trackedProjects: TrackedProjects = { added: [ARCHIVED_CLIENT_PROJECT], excluded: [] };
  const discoverySources = new Map<string, boolean>(
    DISCOVERY_HARNESSES.map((harness) => [harness, setup.agents?.includes(harness) ?? true]),
  );
  // Mirrors `preferred_editor` in `~/.agents/skill-studio.json` - an app name, a `.app` path,
  // or "$EDITOR", or `null` for the system default. See `skill_editor::EditorChoices`.
  let editorPreference: string | null = null;
  const mcpConnections = new Set<string>();
  // Mirrors the `harnesses` key of `~/.agents/skill-studio.json`: the welcome screen saves it,
  // and Settings' agent switches change it.
  const detectedAgents = (): AgentId[] =>
    HARNESS_CATALOG.flatMap(({ id }) => (discoverySources.get(id) ? [id] : []));
  // `?returning=1` starts as a returning user who kept every detected agent, so the app opens
  // on Home without the first-run screen.
  let harnessesChoice: HarnessesChoice | null = new URLSearchParams(location.search).has(
    "returning",
  )
    ? { kept: detectedAgents(), search_project_folders: true, saved_at: new Date().toISOString() }
    : null;
  const KNOWN_EDITOR_APPS: EditorOption[] = [
    { app_name: "Grok Build", label: "Grok Build" },
    { app_name: "Visual Studio Code", label: "Visual Studio Code" },
    { app_name: "IntelliJ IDEA Ultimate Edition", label: "IntelliJ IDEA Ultimate Edition" },
  ];

  function editorChoices(): EditorChoices {
    const apps = [...KNOWN_EDITOR_APPS];
    if (
      editorPreference?.endsWith(".app") &&
      !apps.some((app) => app.app_name === editorPreference)
    ) {
      const fileName = editorPreference.split("/").pop() ?? editorPreference;
      apps.push({ app_name: editorPreference, label: fileName.replace(/\.app$/, "") });
    }
    return {
      automatic_label: "Automatic (Grok Build)",
      apps,
      terminal: { app_name: "$EDITOR", label: "nvim" },
      selected: editorPreference,
    };
  }

  function snapshotTrackedProjects(): TrackedProjects {
    return { added: [...trackedProjects.added], excluded: [...trackedProjects.excluded] };
  }

  /** Appends each path to `added` if not already there; removes it from `excluded`. */
  function trackProjects(paths: string[]): void {
    const excludedSet = new Set(trackedProjects.excluded);
    paths.forEach((path) => excludedSet.delete(path));
    trackedProjects = {
      added: [...new Set([...trackedProjects.added, ...paths])],
      excluded: [...excludedSet],
    };
  }

  /** Removes the path from `added`; appends it to `excluded` if not already there. */
  function untrackProject(path: string): void {
    trackedProjects = {
      added: trackedProjects.added.filter((p) => p !== path),
      excluded: [...new Set([...trackedProjects.excluded, path])],
    };
  }

  /** Removes the path from `added` only, recording no exclusion - mirrors `TrackedProjects::forget`. */
  function forgetProject(path: string): void {
    trackedProjects = {
      ...trackedProjects,
      added: trackedProjects.added.filter((p) => p !== path),
    };
  }

  function discoverySourceSettings(): DiscoverySourceSetting[] {
    return DISCOVERY_HARNESSES.map((harness) => ({
      harness,
      enabled: discoverySources.get(harness) ?? false,
    }));
  }

  /** Expands a leading `~` against the harness's home, mirroring `tracked_projects`'s own
   * expansion, so a pattern's parent can be compared against snapshot project paths. */
  function expandMockHome(path: string): string {
    if (path === "~") return HARNESS_HOME;
    if (path.startsWith("~/")) return `${HARNESS_HOME}${path.slice(1)}`;
    return path;
  }

  /** The folder a `*` pattern's children live in. */
  function patternParent(pattern: string): string {
    const withoutStar = pattern.slice(0, -1).replace(/\/$/, "") || "/";
    return expandMockHome(withoutStar);
  }

  /** Mirrors `skill_project_folders::project_folders`: the fixture snapshot's projects, labelled
   * `discovered` unless the user added them by hand, one row per `*` pattern in `added` instead of
   * one row per folder it matches (a matched child is hidden unless it's also a plain added
   * entry), followed by any plain added folder missing from the snapshot's project list (not
   * found on disk). */
  function projectFolders(): ProjectFolder[] {
    const addedSet = new Set(trackedProjects.added);
    const patterns = trackedProjects.added.filter(isProjectPattern);
    const plainAddedSet = new Set(trackedProjects.added.filter((path) => !isProjectPattern(path)));
    const patternEntries = patterns.map((pattern) => ({ pattern, parent: patternParent(pattern) }));
    const patternParents = new Set(patternEntries.map((entry) => entry.parent));

    const rows: ProjectFolder[] = [];
    for (const path of currentSnapshot.projects) {
      const parent = path.slice(0, path.lastIndexOf("/"));
      if (patternParents.has(parent) && !plainAddedSet.has(path)) continue;
      rows.push({
        path,
        source: addedSet.has(path) ? "added" : "discovered",
        missing: false,
        matches: null,
      });
    }
    for (const { pattern, parent } of patternEntries) {
      const matches = currentSnapshot.projects.filter(
        (path) => path.slice(0, path.lastIndexOf("/")) === parent,
      ).length;
      rows.push({ path: pattern, source: "added", missing: false, matches });
    }

    const listedPaths = new Set(rows.map((row) => row.path));
    for (const path of plainAddedSet) {
      if (!listedPaths.has(path))
        rows.push({ path, source: "added", missing: true, matches: null });
    }
    return rows;
  }

  let currentBackgroundStatus: BackgroundStatus = { revision: 0, tasks: [] };

  async function publishBackgroundStatus(next: BackgroundStatus): Promise<void> {
    currentBackgroundStatus = next;
    await emit("skills://background-status", currentBackgroundStatus);
  }

  const homeReads = { listing: 0, compare: 0 };

  async function publishActivity(activity: Pick<SkillSnapshot, "invocations">): Promise<void> {
    currentSnapshot = {
      ...currentSnapshot,
      ...activity,
      revision: currentSnapshot.revision + 1,
      scanned_at: new Date().toISOString(),
    };
    await emit("skills://snapshot", currentSnapshot);
  }

  async function publish(next: SkillSnapshot): Promise<void> {
    const revision = currentSnapshot.revision + 1;
    currentSnapshot = {
      ...withScannedHealth(next),
      revision,
      skills_revision: revision,
      scanned_at: new Date().toISOString(),
    };
    await emit("skills://snapshot", currentSnapshot);
  }

  function recordEvent(
    kind: string,
    skillName: string,
    restorable: boolean,
    harness: AgentId | null = null,
  ): SkillEvent {
    const event: SkillEvent = {
      id: `evt:v1/harness/${events.length + 1}`,
      ts: new Date().toISOString(),
      kind,
      skill: skillName,
      harness,
      scope: "global",
      project_path: null,
      status: "done",
      restorable,
      // As the desktop backend reports it for every kind the harness records.
      force_restorable: restorable,
      reverted_by: null,
    };
    events.unshift(event);
    return event;
  }

  /** Mirrors the core's park: each target folder moves under `~/.agents/skills-parked/` (a project
   * copy under `projects/<project-key>/`, so global and project copies never share a slot), and the
   * links that pointed at it go with it. The skill is parked once no live copy is left. */
  function parkCopies(item: InstalledSkill, targetIds: Set<string>): InstalledSkill {
    const parkedAt = new Date().toISOString();
    const moved = item.deployments.filter((entry) => targetIds.has(entry.id));
    const kept = item.deployments.filter(
      (entry) =>
        !targetIds.has(entry.id) &&
        !(entry.backing.kind === "linked-to" && targetIds.has(entry.backing.deployment_id)),
    );
    const parked = moved.map((entry) => {
      const agent = agentIdFromDeploymentLabel(entry.agent);
      const kind = agent === "shared" ? "universal" : (agent ?? entry.agent);
      const slot = entry.project_path
        ? `projects/${entry.project_path.replace(/[^A-Za-z0-9_-]/g, "-")}/${kind}`
        : kind;
      const copy = deployment({
        agent: "parked",
        scope: "parked",
        path: `${HARNESS_HOME}/.agents/skills-parked/${slot}/${item.name}`,
        parked_origin: { kind, scope: entry.scope, project_path: entry.project_path ?? null },
      });
      moveSkillMd(entry.path, copy.path);
      parkedFrom.set(
        copy.id,
        item.deployments.filter(
          (each) =>
            each.id === entry.id ||
            (each.backing.kind === "linked-to" && each.backing.deployment_id === entry.id),
        ),
      );
      return copy;
    });
    const deployments = [...kept, ...parked];
    const allParked = deployments.every((entry) => entry.scope === "parked");
    return { ...item, deployments, parked: allParked, parked_at: allParked ? parkedAt : null };
  }

  /** Reverses `parkCopies`. A target may name the parked folder or the folder it was before. A
   * fixture skill parked before the harness started returns to the Universal folder it came from. */
  function unparkCopies(item: InstalledSkill, targetIds: Set<string>): InstalledSkill {
    const deployments = item.deployments.flatMap((entry) => {
      if (entry.scope !== "parked") return [entry];
      const before = parkedFrom.get(entry.id);
      const named = targetIds.has(entry.id) || before?.some((each) => targetIds.has(each.id));
      if (!named) return [entry];
      parkedFrom.delete(entry.id);
      const back = before ?? [
        deployment({
          agent: "shared",
          scope: "global",
          path: `${HARNESS_HOME}/.agents/skills/${item.name}`,
        }),
      ];
      const folder = back.find((each) => each.backing.kind !== "linked-to");
      if (folder) moveSkillMd(entry.path, folder.path);
      return back;
    });
    return { ...item, deployments, parked: false, parked_at: null };
  }

  /** Moves the SKILL.md the harness holds for the folder at `from` to the folder at `to`, as a
   * folder move takes its files with it. */
  function moveSkillMd(from: string, to: string): void {
    const content = harnessSkillContent.get(`${from}/SKILL.md`);
    if (content === undefined) return;
    harnessSkillContent.delete(`${from}/SKILL.md`);
    harnessSkillContent.set(`${to}/SKILL.md`, content);
  }

  function findCopy(deploymentId: string) {
    for (const item of currentSnapshot.skills) {
      const copy = item.deployments.find((d) => d.id === deploymentId);
      if (copy) return { item, copy };
    }
    throw new Error(`harness: no deployment ${deploymentId}`);
  }

  /** Mirrors `ops_agent_off::readers`: in catalog order, each agent that reads the shared folder
   * or links into it at `shared`'s scope, unless it has a real copy of its own there. */
  function sharedReaders(item: InstalledSkill, shared: Deployment): AgentId[] {
    const reachesByLink = (d: Deployment) => d.is_symlink || d.shared_via_whole_dir_link;
    return INSTALL_HARNESSES.flatMap((row) => {
      const own = item.deployments.filter(
        (d) =>
          d.scope === shared.scope &&
          (d.project_path ?? null) === (shared.project_path ?? null) &&
          !d.plugin &&
          agentIdFromDeploymentLabel(d.agent) === row.id,
      );
      if (own.some((d) => !reachesByLink(d))) return [];
      return row.readsSharedFolder || own.some(reachesByLink) ? [row.id] : [];
    });
  }

  /** Whether `copy` is in a folder `agent` reads: its own, another agent's, or the shared one. */
  function readsCopy(item: InstalledSkill, copy: Deployment, agent: AgentId): boolean {
    return copy.agent === "shared"
      ? sharedReaders(item, copy).includes(agent)
      : deploymentMatchesHarness(copy, deploymentLabelFromAgentId(agent));
  }

  /** Whether a turn-off parks `copy`: a real copy in `agent`'s own folder, for an agent with no
   * switch for it, or the only copy Grok Build reads, whose app ignores its switch. */
  function parksOwnCopy(item: InstalledSkill, copy: Deployment, agent: AgentId): boolean {
    if (copy.destination !== "per-harness" || copy.is_symlink) return false;
    const owner = agentIdFromDeploymentLabel(copy.agent);
    const label = deploymentLabelFromAgentId(agent);
    const read = item.deployments.filter(
      (d) => d.scope !== "parked" && deploymentMatchesHarness(d, label),
    );
    const isOnlyGrokCopy = agent === "grok-build" && owner === agent && read.length === 1;
    return isOnlyGrokCopy || !agentSwitch(copy, agent);
  }

  /** Mirrors `agent_writes::refuse_shared_park`: other agents that read `agent`'s folder too. */
  function ownCopyRefusal(copy: Deployment, agent: AgentId): AgentOffRefusal | null {
    const others = HARNESS_CATALOG.flatMap((row) =>
      row.readsFoldersOf.some((folder) => folder === agent) ? [row.label] : [],
    );
    if (others.length === 0) return null;
    return {
      reason: `${others.join(", ")} also read the copy at ${copy.path}, so changing it for ${deploymentLabelFromAgentId(agent)} alone would change it for them too.`,
      off_everywhere: true,
    };
  }

  /** Mirrors the refusals of `ops_agent_off::plan` the fixture can reach: a copy dotagents
   * manages, an agent that does not read the shared folder, an agent that also reads another
   * agent's folder the split would leave a copy in, and a parked copy from that agent already
   * there. */
  function turnOffRefusal(
    item: InstalledSkill,
    shared: Deployment,
    agent: AgentId,
  ): AgentOffRefusal | null {
    const label = deploymentLabelFromAgentId(agent);
    if (shared.owner_kind === "dotagents") {
      return {
        reason: `dotagents manages this skill, and \`dotagents install\` would undo a change for ${label} only. Turn it off for every agent instead.`,
        off_everywhere: true,
      };
    }
    const readers = new Set(sharedReaders(item, shared));
    if (!readers.has(agent)) {
      return {
        reason: `${label} does not read the shared folder here, so there is nothing to turn off for it`,
        off_everywhere: false,
      };
    }
    const realCopyPaths = new Set(item.deployments.flatMap((d) => (d.is_symlink ? [] : [d.path])));
    const alsoReads = (
      HARNESS_CATALOG.find((row) => row.id === agent)?.readsFoldersOf ?? []
    ).filter(
      (other) =>
        readers.has(other) ||
        realCopyPaths.has(splitCopyPath(other, item.name, shared.project_path ?? null)),
    );
    if (alsoReads.length > 0) {
      const folders = alsoReads.map(deploymentLabelFromAgentId);
      return {
        reason: `${label} also reads the ${joinLabels(folders)} ${folders.length === 1 ? "folder" : "folders"}, so it would still load ${item.name}. Turn it off for every agent instead.`,
        off_everywhere: true,
      };
    }
    const alreadyParked = item.deployments.some(
      (d) =>
        d.parked_origin?.kind === agent &&
        d.parked_origin.scope === shared.scope &&
        (d.parked_origin.project_path ?? null) === (shared.project_path ?? null),
    );
    if (alreadyParked) {
      return {
        reason: `a parked copy of this skill from ${label} already exists; turn it on or delete it first`,
        off_everywhere: false,
      };
    }
    return null;
  }

  /** The plugin whose copy a switch event changed, by event id. */
  const switchedPlugins = new Map<string, string>();

  /** Mirrors `ops_agent_switch`: the settings file of an agent with a switch of its own. */
  const AGENT_SWITCH_FILES = new Map<AgentId, { file: string; disabledBy: DisabledBy }>([
    ["codex", { file: `${HARNESS_HOME}/.codex/config.toml`, disabledBy: "codex-config" }],
    [
      "claude-code",
      { file: `${HARNESS_HOME}/.claude/settings.json`, disabledBy: "claude-skill-overrides" },
    ],
    [
      "opencode",
      {
        file: `${HARNESS_HOME}/.config/opencode/opencode.json`,
        disabledBy: "opencode-permission",
      },
    ],
    ["pi", { file: `${HARNESS_HOME}/.pi/agent/settings.json`, disabledBy: "pi-settings" }],
    ["grok-build", { file: `${HARNESS_HOME}/.grok/config.toml`, disabledBy: "grok-config" }],
  ]);

  /** Mirrors `open_sessions` in the core's `harness.rs`, with Codex's shared server running. */
  function openSessionsAfter(change: "setting" | "folder", agent: AgentId): OpenSessions {
    if (agent === "pi") return { state: "command", command: "/reload" };
    if (agent === "codex" && change === "setting") return { state: "terminal_updated" };
    if (agent !== "grok-build") return { state: "updated" };
    return { state: change === "setting" ? "restart" : "terminal_updated" };
  }

  /** As the core's Undo: `agent` is the one agent whose skill the undo turned off or on. */
  function restoreOutcome(
    event: SkillEvent,
    restoreId: string,
    agent: AgentId | null,
    already = false,
  ): RestoreOutcome {
    const change = event.kind.startsWith("agent_switch") ? "setting" : "folder";
    return {
      already_restored: already,
      restore_event_id: restoreId,
      reverted_event_id: event.id,
      restored_paths: [],
      agent_switch: agent && {
        agent,
        plugin: switchedPlugins.get(event.id),
        on: event.kind !== "agent_switch_on" && event.kind !== "unpark",
        open_sessions: openSessionsAfter(change, agent),
        exceptions: currentSnapshot.skills
          .find((skill) => skill.name === event.skill)
          ?.exceptions?.filter((by) => by.agent === agent),
      },
    };
  }

  /** The one agent whose own folder a live or parked copy is from, if any. */
  function ownerOfCopy(copy: Deployment | undefined): AgentId | null {
    const agent = copy?.parked_origin?.kind ?? agentIdFromDeploymentLabel(copy?.agent ?? "");
    return agentIdSchema.safeParse(agent).data ?? null;
  }

  /** As the core's park and unpark: absent when no single agent owns the folder the copy is from. */
  function openSessionsAfterMove(item: InstalledSkill, id: string | null | undefined) {
    const agent = ownerOfCopy(item.deployments.find((d) => d.id === id));
    return agent ? openSessionsAfter("folder", agent) : undefined;
  }

  function switchCopy(id: string | null | undefined, project: string | null | undefined) {
    const { item, copy } = findCopy(id ?? "");
    return { item, copy: project ? { ...copy, project_path: project } : copy };
  }

  /** The agent's switch for `copy`, or nothing: only Codex can address a plugin skill. */
  function agentSwitch(copy: Deployment, agent: AgentId) {
    if (copy.plugin && agentIdFromDeploymentLabel(copy.agent) !== agent) return undefined;
    const own = AGENT_SWITCH_FILES.get(agent);
    if (copy.project_path && own && !copy.plugin) {
      const path = new Map([
        ["claude-code", ".claude/settings.local.json"],
        ["pi", ".pi/settings.json"],
        ["opencode", "opencode.json"],
      ]).get(agent);
      if (path) return { ...own, file: `${copy.project_path}/${path}` };
    }
    return (copy.scope === "global" && !copy.plugin) || agent === "codex"
      ? AGENT_SWITCH_FILES.get(agent)
      : undefined;
  }

  /** Mirrors `harness_switch::still_in_app`: the Grok Build app ignores the settings `file`. */
  function appStillLoads(agent: AgentId, file: string): SkillException[] {
    return agent === "grok-build" ? [{ agent, app: true, on: true, file }] : [];
  }

  /** Sets the agent's switch for the skill on its own folder, and as a reader of the others. A
   * plugin's copy has a switch of its own. */
  async function setAgentSwitch(
    item: InstalledSkill,
    copy: Deployment,
    agent: AgentId,
    off: boolean,
  ) {
    const found = agentSwitch(copy, agent);
    if (!found) throw new Error(`harness: ${agent} has no switch`);
    const project = copy.scope === "global" ? copy.project_path : null;
    const next: InstalledSkill = { ...item };
    if (project) {
      const rest = (item.exceptions ?? []).filter(
        (e) => e.agent !== agent || e.project !== project,
      );
      const globalOff = copy.disabled || copy.disabled_readers?.includes(agent) === true;
      next.exceptions =
        off === globalOff ? rest : [...rest, { agent, project, file: found.file, on: !off }];
    } else if (agent === "grok-build") {
      const rest = (item.exceptions ?? []).filter((e) => !e.app);
      next.exceptions = off ? [...rest, ...appStillLoads(agent, found.file)] : rest;
    } else {
      next.deployments = item.deployments.map((d) => {
        const covered = copy.plugin
          ? d.id === copy.id
          : !d.plugin && d.project_path === copy.project_path && readsCopy(item, d, agent);
        if (!covered) return d;
        const config = [
          ...(d.agent_settings ?? []).filter((each) => each.agent !== agent),
          ...(off ? [{ agent, file: found.file, project: copy.project_path ?? null }] : []),
        ];
        if (agentIdFromDeploymentLabel(d.agent) === agent) {
          return {
            ...d,
            disabled: off,
            disabled_by: off ? found.disabledBy : null,
            agent_settings: config,
          };
        }
        const others = (d.disabled_readers ?? []).filter((each) => each !== agent);
        return {
          ...d,
          disabled_readers: off ? [...others, agent] : others,
          agent_settings: config,
        };
      });
    }
    await updateSkill(item.name, () => next);
    const event = recordEvent(off ? "agent_switch_off" : "agent_switch_on", item.name, true, agent);
    if (copy.plugin) switchedPlugins.set(event.id, copy.plugin.name);
    rememberInverse(event.id, item, next);
    return { event, file: found.file };
  }

  /** Mirrors the core's `split`: a real copy of the shared folder for each agent in `harnesses`,
   * in the folder that agent reads, recorded as a Skill Studio copy; the shared folder moves to
   * quarantine and every link to it goes. A folder already there that is not one of those links
   * refuses the split. Returns each SKILL.md it wrote with the text that was there before. */
  function splitShared(item: InstalledSkill, shared: Deployment, harnesses: string[]) {
    const copies: SplitCopy[] = harnesses.map((harness) => ({
      harness,
      path: splitCopyPath(harness, item.name, shared.project_path ?? null),
    }));
    const links = item.deployments.filter(
      (d) => d.backing.kind === "linked-to" && d.backing.deployment_id === shared.id,
    );
    const linkIds = new Set(links.map((d) => d.id));
    const byPath = new Map(item.deployments.map((d) => [d.path, d]));
    for (const copy of copies) {
      const there = byPath.get(copy.path);
      if (there && !linkIds.has(there.id)) {
        throw new Error(
          `${copy.path} already exists and is not a link to this Universal skill; move or remove it first`,
        );
      }
    }
    const kept = item.deployments.filter((d) => d.id !== shared.id && !linkIds.has(d.id));
    const content = skillMdOnDisk(`${shared.path}/SKILL.md`);
    const files = new Map<string, string | undefined>();
    const written = copies.map((copy) => {
      const path = `${copy.path}/SKILL.md`;
      files.set(path, harnessSkillContent.get(path));
      harnessSkillContent.set(path, content);
      return deployment({
        agent: deploymentLabelFromAgentId(copy.harness),
        scope: shared.scope,
        path: copy.path,
        project_path: shared.project_path,
        owner_kind: "copy",
        content_hash: shared.content_hash,
      });
    });
    return {
      next: { ...item, deployments: [...kept, ...written] },
      files,
      copies,
      removedLinks: links.map((d) => d.path),
      quarantinePath: `${shared.path.slice(0, shared.path.lastIndexOf("/"))}/.skill-studio-quarantine/${item.name}-${events.length + 1}`,
    };
  }

  /** The SKILL.md text the app reads at `path`: the harness's copy, else the fixture fallback. */
  function skillMdOnDisk(path: string): string {
    const name = path.split("/").filter(Boolean).pop() ?? "skill";
    return harnessSkillContent.get(path) ?? fallbackSkillContent(name);
  }

  /** SKILL.md paths written through `writeSkillMd`: edits made outside the app, so local edits. */
  const editedOutsideApp = new Set<string>();
  const lifecycleTarget = z.object({
    deployment_id: z.string().nullish(),
    owner_id: z.string().nullish(),
  });
  const agentIdSchema = z.enum(HARNESS_CATALOG.map((row) => row.id));
  const expectedFolders = z.array(z.object({ path: z.string(), tree_hash: z.string() }));

  /** The copy an update of `target` replaces, as `resolve_lifecycle_target` picks it: the named
   * copy, or for an owner its canonical copy before any other. */
  /** The backend takes a fork only by its folder (skill_fork.rs, `fork_target`). */
  const forkTarget = z.object({
    deployment_id: z.string({ error: "Select one global shared skill folder" }),
    owner_id: z.null().optional(),
  });

  /** Forks whose pull waits in a draft. */
  const heldPulls = new Set<string>();
  const chezmoiSkills = new Set<string>();

  function updateCopy(target: z.infer<typeof lifecycleTarget>, name: string) {
    const copies = currentSnapshot.skills.find((s) => s.name === name)?.deployments ?? [];
    if (target.deployment_id) return copies.find((d) => d.id === target.deployment_id);
    const owned = copies.filter((d) => d.owner_id === target.owner_id);
    return owned.find((d) => d.backing.kind === "canonical") ?? owned[0];
  }

  /** `path`'s folder as the edit check reports it; its SKILL.md stands in for the tree hash. */
  function checkedFolder(path: string) {
    return { path, tree_hash: skillMdOnDisk(`${path}/SKILL.md`) };
  }

  /**
   * The folders an update of `copy` replaces, as the core's `update_replaced_folders` names them:
   * its own and, for skills.sh, each independent agent copy.
   */
  function replacedFolders(name: string, copy: Deployment): string[] {
    const inScope = (other: Deployment) =>
      other.scope === copy.scope && (other.project_path ?? null) === (copy.project_path ?? null);
    const folders = [copy.path];
    if (copy.owner_kind !== "skills-sh") return folders;
    for (const skill of currentSnapshot.skills) {
      for (const other of skill.deployments) {
        if (other === copy || !inScope(other) || other.is_symlink || other.plugin) continue;
        const agentCopy = skill.name === name && other.destination === "per-harness";
        if (agentCopy) folders.push(other.path);
      }
    }
    return [...new Set(folders)];
  }

  /**
   * Why Update leaves `copy` alone, or null: the caller's edit check did not report a folder the
   * update replaces, or one changed since (core `refuse_changed_folders`).
   */
  function changedSinceChecked(
    name: string,
    copy: Deployment,
    approved: z.infer<typeof expectedFolders>,
  ): string | null {
    const hashWhenChecked = new Map(approved.map((folder) => [folder.path, folder.tree_hash]));
    for (const path of replacedFolders(name, copy)) {
      const seen = hashWhenChecked.get(path);
      if (seen === undefined) {
        return `${name} was left as it is: ${path} was not checked before the update was confirmed`;
      }
      if (seen !== checkedFolder(path).tree_hash) {
        return `${name} was left as it is: ${path} changed after the update was confirmed`;
      }
    }
    return null;
  }

  /** Applies the transform to one skill in the current snapshot, without publishing it. */
  function replaceSkillInMemory(
    name: string,
    transform: (item: InstalledSkill) => InstalledSkill,
  ): void {
    currentSnapshot = {
      ...currentSnapshot,
      skills: currentSnapshot.skills.map((item) => (item.name === name ? transform(item) : item)),
    };
  }

  function updateSkill(
    name: string,
    transform: (item: InstalledSkill) => InstalledSkill,
  ): Promise<void> {
    replaceSkillInMemory(name, transform);
    return publish(currentSnapshot);
  }

  /** The copies each park or unpark left in their new place, by event id. */
  const movedCopies = new Map<string, Set<string>>();

  /** Mirrors the core's park and unpark rows (`ops_undo_move`): each can be undone by the opposite
   * move, until a later opposite move takes the same copies back. Changes the snapshot in memory;
   * the caller publishes it once. */
  function moveCopiesInMemory(name: string, park: boolean, ids: Set<string>): SkillEvent {
    const copiesOf = () =>
      currentSnapshot.skills.find((item) => item.name === name)?.deployments ?? [];
    const before = new Set(copiesOf().map((d) => d.id));
    replaceSkillInMemory(name, (item) => (park ? parkCopies : unparkCopies)(item, ids));
    const event = recordEvent(park ? "park" : "unpark", name, true);
    event.force_restorable = false;
    for (const earlier of events) {
      if (earlier.skill !== name || earlier.kind !== (park ? "unpark" : "park")) continue;
      if (
        earlier.reverted_by ||
        ![...(movedCopies.get(earlier.id) ?? [])].some((id) => ids.has(id))
      )
        continue;
      earlier.restorable = false;
      earlier.reverted_by = event.id;
    }
    const landed = new Set<string>();
    // A link follows its folder, so only the folder is a copy that Undo moves.
    for (const copy of copiesOf()) {
      if (!before.has(copy.id) && copy.backing.kind !== "linked-to") landed.add(copy.id);
    }
    movedCopies.set(event.id, landed);
    return event;
  }

  async function moveCopies(name: string, park: boolean, ids: Set<string>): Promise<SkillEvent> {
    const event = moveCopiesInMemory(name, park, ids);
    await publish(currentSnapshot);
    return event;
  }

  /** The skill whose copy a park or unpark names. As the core, refuses an id that no copy has: a
   * move gives the copy a new id. */
  function copyToMove(
    target: { deployment_id?: string | null; owner_id?: string | null },
    park: boolean,
  ): InstalledSkill {
    const id = target.deployment_id;
    const item = id
      ? currentSnapshot.skills.find((each) =>
          each.deployments.some((d) => d.id === id && (d.scope === "parked") !== park),
        )
      : currentSnapshot.skills.find((each) => each.name === skillNameForTarget(target));
    if (!item) throw new Error(`The scan found no copy with ID ${id ?? target.owner_id}.`);
    return item;
  }

  const refusedRemovals = new Map<string, { reason: string; partly: boolean }>();
  /** The removals of one call, oldest first, by each one's event id: Undo of any undoes them all. */
  const removalBatches = new Map<string, SkillEvent[]>();

  /** Takes the copy `target` names, and the links to it, out of the snapshot in memory; the caller
   * publishes it once. Every other copy of the skill stays. `error` is set when the copy stays too
   * and only its links went. */
  function removeInMemory(target: z.infer<typeof lifecycleTarget>) {
    const name = skillNameForTarget(target);
    const refusal = refusedRemovals.get(name);
    if (refusal && !refusal.partly) throw new Error(refusal.reason);
    const before = currentSnapshot.skills.find((s) => s.name === name);
    const copy = updateCopy(target, name);
    if (!before || !copy) throw new Error(`The scan found no copy for ${JSON.stringify(target)}.`);
    const deployments = before.deployments.filter(
      (d) =>
        (d !== copy || refusal !== undefined) &&
        !(d.backing.kind === "linked-to" && d.backing.deployment_id === copy.id),
    );
    const after = deployments.length > 0 ? { ...before, deployments } : null;
    currentSnapshot = {
      ...currentSnapshot,
      skills: currentSnapshot.skills.flatMap((s) => (s.name === name ? (after ?? []) : s)),
    };
    const event = recordEvent("remove", name, true);
    if (refusal) event.status = "failed";
    rememberInverse(event.id, before, after);
    return { event, name, copy, error: refusal?.reason ?? null };
  }

  /** Mirrors `ops::remove_batch`: one result per target, in the order they were sent. */
  function removeEachInMemory(targets: z.infer<typeof lifecycleTarget>[]): BulkTargetResult[] {
    const batch: SkillEvent[] = [];
    return targets.map((target) => {
      try {
        const { event, error } = removeInMemory(target);
        batch.push(event);
        removalBatches.set(event.id, batch);
        return { error, event_id: event.id };
      } catch (error) {
        return { error: error instanceof Error ? error.message : String(error), event_id: null };
      }
    });
  }

  /** Puts back what `event` took out, in memory; the caller publishes it once. */
  function restoreInMemory(event: SkillEvent): SkillEvent {
    const inverse = inverses.get(event.id);
    if (inverse) {
      const isThere = currentSnapshot.skills.some((each) => each.name === event.skill);
      currentSnapshot = {
        ...currentSnapshot,
        skills: isThere
          ? currentSnapshot.skills.map((each) =>
              each.name === event.skill ? applyInverse(each, inverse) : each,
            )
          : [...currentSnapshot.skills, inverse.skill],
      };
    }
    const restore = recordEvent("restore", event.skill, false);
    event.restorable = false;
    event.force_restorable = false;
    event.reverted_by = restore.id;
    return restore;
  }

  /** One target's result in a batch, with the event its move wrote. */
  function moveResult(move: () => SkillEvent): BulkTargetResult {
    try {
      return { error: null, event_id: move().id };
    } catch (error) {
      return { error: error instanceof Error ? error.message : String(error), event_id: null };
    }
  }

  /** Resolves a `LifecycleTarget`-shaped payload (`deployment_id` or `owner_id`) to the skill it
   * names - every deployment/owner id this fixture mints ends in `/<name>`. */
  function skillNameForTarget(target: {
    deployment_id?: string | null;
    owner_id?: string | null;
  }): string {
    if (target.deployment_id) {
      const found = currentSnapshot.skills.find((item) =>
        item.deployments.some((d) => d.id === target.deployment_id),
      );
      if (found) return found.name;
    }
    const key = target.deployment_id ?? target.owner_id ?? "";
    const name = key.split("/").pop();
    if (!name) throw new Error(`harness: target names no skill: ${JSON.stringify(target)}`);
    return name;
  }

  /** Mirrors `normalize_dotagents_source_identity`: an add from a GitHub or git repository the
   * user has not trusted pauses until they confirm it, for every method. Local folders are never
   * gated. */
  function untrustedIdentity(request: AddRequestLike): string | null {
    const { kind, repo, url } = request.source;
    const raw = kind === "github" ? repo : kind === "git" ? url?.trim().replace(/\/+$/, "") : null;
    const identity = raw
      ?.trim()
      .replace(/\.git$/, "")
      .toLowerCase();
    return identity && !trustedSources.has(identity) ? identity : null;
  }

  async function emitOperation(event: AddSkillOperationEvent): Promise<AddSkillOperationEvent> {
    addOperations.set(event.operation_id, event);
    await emit("skills://add-skill-operation", event);
    return event;
  }

  /** Adds every skill the request names: a batch, each listed skill; a single add, the one its
   * source names. */
  async function addSkills(request: AddRequestLike) {
    const names = request.skills?.map((entry) => entry.name) ?? [
      request.source.skillName ?? request.source.repo?.split("/").pop() ?? "added-skill",
    ];
    const descriptions = setup.githubSkills?.get(request.source.repo ?? "");
    const added = names.map((skillName) =>
      buildAddedSkill(
        request,
        skillName,
        descriptions?.get(skillName) ?? "A skill added through the harness fixture.",
      ),
    );
    await publish({ ...currentSnapshot, skills: [...currentSnapshot.skills, ...added] });
    return added.map((each) => ({
      name: each.name,
      tool: "dotagents",
      command: `dotagents add ${request.source.repo ?? each.name}`,
      deployments_created: each.deployments.map((entry) => entry.path),
      warning: null,
    }));
  }

  async function completeAdd(
    operationId: string,
    request: AddRequestLike,
    batch: boolean,
    retryOf?: string,
  ): Promise<AddSkillOperationEvent> {
    // The app fails each skill of a GitHub add on its own. When none installs, the event is
    // `failed` and the reasons are only in `outcomes`. Here each folder already holds a copy.
    if (request.skills && request.source.repo === "taken-example/skills") {
      const failed: AddSkillOperationEvent = {
        operation_id: operationId,
        sequence: 1,
        phase: "failed",
        message: "Add skill failed",
        outcomes: request.skills.map((entry) => ({
          name: entry.name,
          result: null,
          error: `a different copy already exists at this destination; install does not overwrite one (~/.agents/skills/${entry.name})`,
        })),
      };
      if (retryOf) failed.retry_of = retryOf;
      return emitOperation(failed);
    }
    const results = await addSkills(request);
    const completed: AddSkillOperationEvent = {
      operation_id: operationId,
      sequence: 1,
      phase: "completed",
      message: `Added ${results[0].name}`,
      ...(batch
        ? { outcomes: results.map((each) => ({ name: each.name, result: each, error: null })) }
        : { result: results[0] }),
    };
    if (retryOf) completed.retry_of = retryOf;
    return emitOperation(completed);
  }

  /** The folders a park target names: its deployment, or every folder of the skill for an owner
   * target, which names the skill and not one folder. */
  function targetIdsOf(item: InstalledSkill, deploymentId: string | null | undefined): Set<string> {
    if (deploymentId) return new Set([deploymentId]);
    const ids = new Set<string>();
    for (const entry of item.deployments) {
      if (entry.backing.kind !== "linked-to") ids.add(entry.id);
    }
    return ids;
  }

  function buildAddedSkill(
    request: AddRequestLike,
    name: string,
    description: string,
  ): InstalledSkill {
    const isProject = request.scope === "project";
    const project = isProject ? (request.project_path ?? HARNESS_PROJECT) : null;
    const base = project
      ? `${project}/.agents/skills/${name}`
      : `${HARNESS_HOME}/.agents/skills/${name}`;
    const deployments: Deployment[] = [
      deployment({
        agent: "shared",
        scope: isProject ? "project" : "global",
        project_path: project ?? undefined,
        path: base,
        owner_kind: OWNER_KIND_BY_METHOD[request.method],
        content_hash: `${name}-v1`,
      }),
      deployment({
        agent: "Claude Code",
        scope: isProject ? "project" : "global",
        project_path: project ?? undefined,
        path: project
          ? `${project}/.claude/skills/${name}`
          : `${HARNESS_HOME}/.claude/skills/${name}`,
        is_symlink: true,
        symlink_target: base,
        resolved_path: base,
        owner_kind: OWNER_KIND_BY_METHOD[request.method],
        content_hash: `${name}-v1`,
      }),
    ];
    harnessSkillContent.set(
      `${base}/SKILL.md`,
      `---\nname: ${name}\ndescription: ${description}\n---\n\n# ${name}\n\n${description}\n`,
    );
    return skill({
      name,
      source: request.source.repo ?? request.source.url ?? "manual",
      source_kind: SOURCE_KIND_BY_METHOD[request.method],
      description,
      installed_at: new Date().toISOString(),
      updated_at: new Date().toISOString(),
      modified_at: new Date().toISOString(),
      deployments,
    });
  }

  mockWindows("main");
  // `?latency=<ms>` holds every answer that long, so busy states show as they do with real disk work.
  let latency = Number(new URLSearchParams(location.search).get("latency") ?? 0);
  /** "Update all" batches asked to stop; like the real op, a stop sent before its batch starts still applies. */
  const stoppedBatches = new Set<string>();
  let updateCommandsStarted = 0;
  let catalogRequests = 0;
  let catalogOnline = true;
  let commandGate: Gate | null = null;
  let feedbackGate: Gate | null = null;
  mockIPC(
    async (command, rawPayload) => {
      // A Stop lands at once, so it takes effect after the step the batch is on.
      if (latency > 0 && command !== "cancel_update_all")
        await new Promise((resolve) => setTimeout(resolve, latency));
      const payload = isObjectInvokeArgs(rawPayload) ? rawPayload : {};
      switch (command) {
        case "check_skill_updates_now":
          currentSnapshot = {
            ...currentSnapshot,
            update_check: { ...currentSnapshot.update_check, checked_at: new Date().toISOString() },
          };
          return currentSnapshot.update_check;
        case "list_served_skills": {
          catalogRequests++;
          if (!catalogOnline) throw new Error("Connection refused");
          const url = new URL(String(payload.url));
          if (url.pathname === "/unsupported") return { status: "unsupported" };
          const skills =
            url.pathname === "/empty"
              ? []
              : ["served-check", "served-notes"].map((name) => ({
                  name,
                  description: `Description of ${name}`,
                  uri: `catalog://fixture/${name}/SKILL.md`,
                }));
          return { status: "listed", skills };
        }
        case "record_webview_background_failure":
          return;
        case "get_background_status":
          return currentBackgroundStatus;
        // `?fullscreen=1` shows the layout of a window in macOS full screen.
        case "plugin:window|is_fullscreen":
          return new URLSearchParams(location.search).has("fullscreen");
        case "get_skill_snapshot":
          if (new URLSearchParams(location.search).has("await-scan")) return null;
          return currentSnapshot;
        case "get_installed_skills":
          return currentSnapshot.skills;
        case "request_skill_rescan":
          await publish(currentSnapshot);
          return undefined;
        case "rescan_skills_now":
          await publish(currentSnapshot);
          return currentSnapshot;
        case "get_tracked_projects":
          return snapshotTrackedProjects();
        case "register_skill_projects": {
          const typed = z.array(z.string()).parse(payload.paths);
          for (const path of typed) {
            const segments = path.split("/");
            const strayStar = segments.some(
              (segment, i) =>
                segment.includes("*") && !(i === segments.length - 1 && segment === "*"),
            );
            if (strayStar) {
              throw new Error("Only the last part of a path can be *, as in ~/src/*.");
            }
          }
          // A pattern is saved exactly as typed; a plain path is expanded, matching the backend's
          // `entry_to_save`.
          const paths = typed.map((path) => (isProjectPattern(path) ? path : expandMockHome(path)));
          trackProjects(paths);
          return snapshotTrackedProjects();
        }
        case "unregister_skill_project": {
          const path = z.string().parse(payload.path);
          untrackProject(path);
          return snapshotTrackedProjects();
        }
        case "import_tracked_projects": {
          const added = z.array(z.string()).parse(payload.added);
          const excluded = z.array(z.string()).parse(payload.excluded);
          trackProjects(added);
          excluded.forEach((path) => untrackProject(path));
          return snapshotTrackedProjects();
        }
        case "remove_skill_project": {
          const path = z.string().parse(payload.path);
          forgetProject(path);
          return snapshotTrackedProjects();
        }
        case "get_discovery_sources":
          return discoverySourceSettings();
        case "set_discovery_source": {
          const harness = z.string().parse(payload.harness);
          const enabled = z.boolean().parse(payload.enabled);
          if (!discoverySources.has(harness)) {
            throw new Error(`Unknown discovery source: ${harness}`);
          }
          discoverySources.set(harness, enabled);
          return discoverySourceSettings();
        }
        case "list_project_folders":
          return projectFolders();
        case "detect_harnesses":
          return {
            harnesses: HARNESS_CATALOG.map(({ id }) => ({
              id,
              display_name: deploymentLabelFromAgentId(id),
              state: discoverySources.get(id) ? "configured" : "not_found",
              executable: null,
              executable_on_path: null,
              version: { value: null, evidence: { source: "mock", confidence: "unknown" } },
              install_method: { value: null, evidence: { source: "mock", confidence: "unknown" } },
              configured: discoverySources.get(id) ?? false,
              used: false,
            })),
          };
        case "check_requirements":
          return mockRequirements(location.search);
        case "get_harnesses_choice":
          return harnessesChoice;
        case "set_harness_enabled": {
          const { id, enabled } = z.object({ id: z.string(), enabled: z.boolean() }).parse(payload);
          const kept = (harnessesChoice?.kept ?? detectedAgents()).filter((other) => other !== id);
          harnessesChoice = {
            search_project_folders: true,
            ...harnessesChoice,
            kept: enabled ? [...kept, id] : kept,
            saved_at: new Date().toISOString(),
          };
          return harnessesChoice;
        }
        case "save_harnesses_choice": {
          const parsed = z
            .object({
              choice: z.custom<HarnessesChoice>(),
              telemetryEnabled: z.boolean().optional(),
              telemetryTouched: z.boolean().optional(),
            })
            .parse(payload);
          harnessesChoice = parsed.choice;
          if (parsed.telemetryTouched === false) {
            if (savedTelemetryChoice === null && parsed.telemetryEnabled !== undefined) {
              telemetryEnabled = parsed.telemetryEnabled;
              savedTelemetryChoice = parsed.telemetryEnabled;
            } else if (savedTelemetryChoice !== null) {
              telemetryEnabled = savedTelemetryChoice;
            }
          } else if (parsed.telemetryEnabled !== undefined) {
            telemetryEnabled = parsed.telemetryEnabled;
            savedTelemetryChoice = parsed.telemetryEnabled;
          }
          return undefined;
        }
        case "get_mcp_connections":
          return { connected: [...mcpConnections], terminal_only: [], opens_app: ["grok-build"] };
        case "connect_mcp":
          mcpConnections.add(z.string().parse(payload.harness));
          return undefined;
        case "open_listing_setting":
        case "open_skill_path":
        case "reveal_skill_backup":
          return undefined;
        case "unfork_skill": {
          const name = skillNameForTarget(forkTarget.parse(payload.target));
          const prior = currentSnapshot.skills.find((skill) => skill.name === name);
          if (!prior) throw new Error("The fork is missing");
          const next: InstalledSkill = {
            ...prior,
            fork: null,
            source_kind: prior.fork?.origin_tool === "dotagents" ? "dotagents" : "skills-sh",
          };
          const event = recordEvent("install", name, true);
          event.method = "unfork";
          rememberInverse(event.id, prior, next);
          await updateSkill(name, () => next);
          return undefined;
        }
        case "app_version":
          return {
            version: "0.1.0",
            commit: "dev",
            notes: "### Added\n\n- The dev harness mock for `app_version`.",
          };
        case "check_for_update":
          updateChecked = true;
          return { status: "up-to-date" };
        case "get_update_status":
          return { status: updateChecked ? "up-to-date" : "not-checked" };
        case "install_update":
          return undefined;
        case "get_editor_choices":
          return editorChoices();
        case "set_preferred_editor":
          editorPreference = z
            .string()
            .nullable()
            .parse(payload.appName ?? null);
          return undefined;
        case "set_automatic_updates":
          automaticUpdates = z.boolean().parse(payload.enabled);
          return { enabled: automaticUpdates, environmentDisabled: false };
        case "get_automatic_updates":
          return { enabled: automaticUpdates, environmentDisabled: false };
        case "get_saved_telemetry_choice":
          return savedTelemetryChoice;
        case "get_telemetry_enabled":
          return telemetryEnabled;
        case "set_telemetry_enabled":
          telemetryEnabled = z.boolean().parse(payload.enabled);
          savedTelemetryChoice = telemetryEnabled;
          usageNoticeDue = false;
          return telemetryEnabled;
        case "usage_notice_due":
          return usageNoticeDue;
        case "save_usage_notice_shown":
          usageNoticeDue = false;
          return undefined;
        case "record_usage_active":
          return undefined;
        case "feedback_available":
          return true;
        case "send_feedback": {
          const message = z.string().parse(payload.message);
          feedbackSends.push(message);
          if (feedbackGate) await feedbackGate.promise;
          if (message.startsWith("fail once:") && !feedbackFailOnceUsed) {
            feedbackFailOnceUsed = true;
            throw new Error("Feedback could not be delivered. Try again.");
          }
          return "feedback-mock-id";
        }
        case "get_webview_telemetry":
          return false;
        case "send_webview_envelope":
          return 0;

        case "read_installed_skill_md":
          return skillMdOnDisk(String(payload.path));
        case "write_installed_skill_md_if_unchanged": {
          const { path, expectedContent, content } = z
            .object({ path: z.string(), expectedContent: z.string(), content: z.string() })
            .parse(payload);
          // The same compare-and-swap refusal `skill_md_write.rs` returns.
          if (skillMdOnDisk(path) !== expectedContent) {
            throw new Error(
              "SKILL.md changed on disk since it was loaded. Reload the file and run the audit again.",
            );
          }
          harnessSkillContent.set(path, content);
          return undefined;
        }

        case "preview_skill_frontmatter_repair":
          return {
            deployment_id: "mock-deployment",
            path: "/mock/SKILL.md",
            scope: "global",
            reason: "Frontmatter is missing the required `name` field.",
            expected_content_fingerprint: "mock-fingerprint",
            proposal_id: "mock-proposal",
            original_content: "---\ndescription: mock\n---\n",
            proposed_content: "---\nname: mock-skill\ndescription: mock\n---\n",
            allowed_apply_modes: ["apply-fix"],
          };
        case "apply_skill_frontmatter_repair":
          return undefined;
        case "fix_skill": {
          // Mirrors `ops::fix_skill`: it quotes an unquoted colon in a copy Skill Studio may
          // write (a manual copy, a copy or a fork), one Activity event per file, then lists only
          // what is still wrong: each spec violation left, and each link to a missing target.
          const name = z.string().parse(payload.skill ?? "");
          const item = currentSnapshot.skills.find((each) => each.name === name);
          const outcome: FixSkillOutcome = {
            skill: name,
            applied: [],
            unrepaired: [],
            conflicts: [],
          };
          if (!item) return outcome;
          const repairs: {
            before: Deployment;
            after: Deployment;
            path: string;
            previous: string | undefined;
          }[] = [];
          const deployments = item.deployments.map((copy) => {
            const writable = ["manual", "copy", "fork"].includes(copy.owner_kind);
            if (!writable || !copy.spec_violations.some(isUnquotedColonYaml)) return copy;
            const path = `${copy.path}/SKILL.md`;
            const repaired = quoteColonScalar(skillMdOnDisk(path));
            if (repaired === null) return copy;
            const after = {
              ...copy,
              spec_violations: copy.spec_violations.filter((v) => !isUnquotedColonYaml(v)),
            };
            repairs.push({ before: copy, after, path, previous: harnessSkillContent.get(path) });
            harnessSkillContent.set(path, repaired);
            return after;
          });
          if (repairs.length > 0) {
            // The rescan after the write reads the header the parser could not read before.
            const left = [...new Set(deployments.flatMap((d) => d.spec_violations))];
            const next = {
              ...item,
              deployments,
              spec_violations: left,
              description: item.frontmatter_fields.description ?? item.description,
              has_spec: left.length === 0,
            };
            for (const { before, after, path, previous } of repairs) {
              const event = recordEvent("repair_skill_frontmatter", name, true);
              rememberInverse(
                event.id,
                { ...item, deployments: [before] },
                { ...next, deployments: [after] },
                new Map([[path, previous]]),
              );
              outcome.applied.push({
                kind: "frontmatter_repair",
                deployment_id: before.id,
                event_id: event.id,
              });
            }
            await updateSkill(name, () => next);
          }
          for (const copy of deployments) {
            for (const message of copy.spec_violations) {
              outcome.unrepaired.push({ path: copy.path, message, kind: "frontmatter" });
            }
            if (copy.symlink_is_broken) {
              outcome.unrepaired.push({
                path: copy.path,
                message: `${copy.path} links to a missing target`,
                kind: "link",
              });
            }
          }
          return outcome;
        }
        case "open_conflict_paths":
          return undefined;

        case "list_skill_events": {
          const { limit, skill: only } = z
            .object({ limit: z.number().nullish(), skill: z.string().nullish() })
            .parse(payload);
          const older = new URLSearchParams(location.search).get("older-history");
          return {
            events: events.filter((event) => !only || event.skill === only).slice(0, limit ?? 200),
            older_folder:
              older === null ? null : `${HARNESS_HOME}/.local/share/skill-studio/history`,
            older_unreadable: older === "unreadable",
          };
        }
        case "get_add_method_defaults":
          return {
            dotagents_installed: true,
            has_skill_lock: true,
            installed_harnesses: detectedAgents(),
            claude_reads_shared_folder: false,
          };
        case "list_github_skills": {
          // `getsentry/skills` holds `sentry-triage`, already installed in the
          // fixture, beside two that are not.
          const repo = String(payload.repo);
          // The app rejects with this JSON text, which `normalizeCommandError` reads.
          if (repo === "reported-example/skills")
            return Promise.reject(
              JSON.stringify({
                code: "reported_source",
                message:
                  "This source is on the list of sources reported for malware, so nothing was installed.",
              }),
            );
          // Like the app, a path lists only the skills in that folder.
          const folder = z.object({ path: z.string().nullish() }).parse(payload).path;
          const listed = (name: string, path: string) =>
            !folder || `${path}/`.startsWith(`${folder}/`) ? [{ name, path }] : [];
          const catalog = setup.githubSkills?.get(repo);
          if (catalog || repo === "getsentry/skills") {
            const names = catalog
              ? [...catalog.keys()]
              : ["sentry-triage", "sentry-setup", "sentry-review"];
            return {
              repo,
              git_ref: "main",
              commit: "fixture",
              skills: names.flatMap((name) => listed(name, `skills/${name}`)),
              truncated: false,
            };
          }
          return {
            repo: "anthropics/skills",
            git_ref: "main",
            commit: "fixture",
            skills: listed("frontend-design", "frontend-design"),
            truncated: false,
          };
        }
        case "update_plugin": {
          // Clears this install's update from every skill the plugin ships, as the next scan does.
          const request = z
            .object({
              pluginId: z.string(),
              scope: z.string(),
              projectPath: z.string().nullish(),
            })
            .parse(payload);
          const ownerId = `plugin:${request.pluginId}`;
          const isThisInstall = (owner: InstalledSkill["update_owners"][number]) =>
            owner.owner_id === ownerId &&
            (owner.plugin_scope ?? "user") === request.scope &&
            (owner.plugin_project_path ?? null) === (request.projectPath ?? null);
          await publish({
            ...currentSnapshot,
            skills: currentSnapshot.skills.map((item) => {
              if (!item.update_owners.some(isThisInstall)) return item;
              const owners = item.update_owners.filter((owner) => !isThisInstall(owner));
              return {
                ...item,
                has_update: owners.length > 0,
                update_owner_ids: [...new Set(owners.map((owner) => owner.owner_id))],
                update_owners: owners,
              };
            }),
          });
          return { outcome: "updated", message: null };
        }
        case "set_plugin_enabled":
        case "uninstall_plugin":
          return undefined;
        case "search_skills":
        case "get_popular_skills":
          return { has_more: false, skills: [] };
        case "get_skill_details":
          return {
            id: z.string().parse(payload.skillId ?? ""),
            slug: "",
            source: "",
            hash: "",
            installs: 0,
            skill_md: null,
          };
        case "get_install_counts":
          return [];

        case "skill_listing": {
          homeReads.listing += 1;
          const request = z
            .object({
              claude_budget_fraction: z.number().nullish(),
              codex_max_context_tokens: z.number().nullish(),
            })
            .parse(payload.request);
          return mockListingReport(
            currentSnapshot,
            {
              ...request,
              claude_budget_fraction: request.claude_budget_fraction ?? setup.claudeFraction,
            },
            configuredTokens,
            setup.agents,
            new URLSearchParams(location.search).has("codex-describes"),
          );
        }
        case "save_listing_setting": {
          const { value } = z
            .object({ key: z.literal("skills.max_context_tokens"), value: z.string().nullable() })
            .parse(payload);
          configuredTokens = value;
          return;
        }
        case "skill_usage_compare":
          homeReads.compare += 1;
          return mockUsageCompare(
            currentSnapshot,
            new URLSearchParams(location.search).get("persona") === "unused-pile",
          );
        case "skill_eval_scores":
          return payload.name === "commit"
            ? [
                {
                  model: "opus",
                  with_skill: 1,
                  without_skill: 0.2,
                  cases: 3,
                  ran_on: "2026-12-17",
                  same_text: true,
                },
                {
                  model: "claude-fable-5-2",
                  with_skill: 0.933,
                  without_skill: 0.267,
                  cases: 3,
                  ran_on: "2026-12-02",
                  same_text: false,
                },
              ]
            : [];
        case "session_actions": {
          const { sessions } = z.object({ sessions: z.number() }).parse(payload.request);
          return mockSessionActions(z.string().parse(payload.harness), sessions);
        }
        case "skill_sessions":
          return mockSkillSessionsReport(currentSnapshot);
        case "pack_list": {
          const { remote } = z.object({ remote: z.boolean() }).parse(payload.request);
          const report = mockPackReport(currentSnapshot, remote);
          for (const pack of report.packs) {
            const original = originalPackSources.get(pack.source);
            if (original) {
              pack.original = {
                source: original,
                remote: pack.remote,
                differs: remote && original === "vitest-dev/vitest" ? ["test-flake-hunt"] : [],
                not_in_source: remote && original === "vitest-dev/vitest" ? ["upstream-only"] : [],
              };
            }
          }
          return report;
        }
        case "pack_restore": {
          const request = z
            .object({ project_path: z.string(), dry_run: z.boolean() })
            .parse(payload.request);
          const { report, next } = mockPackRestore(
            currentSnapshot,
            request.project_path,
            request.dry_run,
          );
          if (!request.dry_run) await publish(next);
          return report;
        }
        case "pack_add": {
          const request = z
            .object({
              source: z.string(),
              skills: z.array(z.string()),
              harnesses: z.array(z.string()),
              dry_run: z.boolean(),
            })
            .parse(payload.request);
          const { report, next } = mockPackAdd(
            currentSnapshot,
            request.source,
            request.skills,
            request.harnesses,
            request.dry_run,
          );
          if (!request.dry_run) await publish(next);
          return report;
        }
        case "pack_switch_source": {
          const { source, to, dry_run } = z
            .object({
              source: z.string(),
              to: z.string().min(1),
              dry_run: z.boolean(),
            })
            .parse(payload.request);
          const { report, next } = mockPackChange(
            currentSnapshot,
            { action: "switch_source", to },
            source,
            dry_run,
          );
          if (report.steps.some((step) => step.state.state === "done")) {
            const shown = source.replace(/^skills\.sh:/, "");
            const original = originalPackSources.get(shown) ?? shown;
            originalPackSources.delete(shown);
            if (to !== original) originalPackSources.set(to, original);
            await publish(next);
          }
          return report;
        }
        case "pack_export": {
          // Mirrors the core's report shape and texts (pack_export.rs); it
          // writes nothing, as the harness has no disk.
          const request = z
            .object({
              dir: z.string(),
              skills: z.array(z.string()),
              source: z.string().nullish(),
              project_path: z.string().nullish(),
              dry_run: z.boolean(),
            })
            .parse(payload.request);
          // The core takes each copy from the request's project, else the home.
          const project = request.project_path ?? null;
          const missing = request.skills.find((name) =>
            currentSnapshot.skills.some(
              (skill) =>
                skill.name === name &&
                !skill.deployments.some((d) =>
                  project === null ? d.scope === "global" : d.project_path === project,
                ),
            ),
          );
          if (missing) throw new Error(`${missing} has no copy in this scope`);
          const unknown = request.skills.find(
            (name) => !currentSnapshot.skills.some((skill) => skill.name === name),
          );
          if (unknown) throw new Error(`no installed skill is named ${unknown}`);
          const source = request.source ?? "'<owner>/<repo>'";
          const verb = request.dry_run ? "Would write" : "Wrote";
          const count = request.skills.length;
          return {
            dry_run: request.dry_run,
            dir: request.dir,
            skills: request.skills.map((name) => ({
              skill: name,
              from: `${HARNESS_HOME}/.agents/skills/${name}`,
              files: 1,
            })),
            files: [...request.skills.map((name) => `skills/${name}/SKILL.md`), "README.md"],
            install_command: `npx skills add ${source}${request.skills.map((name) => ` --skill ${name}`).join("")}`,
            summary: `${verb} ${count} skill${count === 1 ? "" : "s"} and a README to ${request.dir}.`,
          };
        }
        case "pack_update":
        case "pack_remove": {
          const request = z
            .object({ source: z.string().nullish(), dry_run: z.boolean() })
            .parse(payload.request);
          const { report, next } = mockPackChange(
            currentSnapshot,
            { action: command === "pack_update" ? "update" : "remove" },
            request.source ?? null,
            request.dry_run,
          );
          if (!request.dry_run) await publish(next);
          return report;
        }
        case "park_skill": {
          const { deployment_id, owner_id } = z
            .object({ deployment_id: z.string().nullish(), owner_id: z.string().nullish() })
            .parse(payload.target);
          const item = copyToMove({ deployment_id, owner_id }, true);
          const open_sessions = openSessionsAfterMove(item, deployment_id);
          const event = await moveCopies(item.name, true, targetIdsOf(item, deployment_id));
          return { event_id: event.id, open_sessions };
        }
        case "park_check":
          return { git_tracked: false };
        case "discard_skill_copy": {
          const { deployment_id, owner_id } = z
            .object({ deployment_id: z.string().nullish(), owner_id: z.string().nullish() })
            .parse(payload.target);
          const name = skillNameForTarget({ deployment_id, owner_id });
          await updateSkill(name, (item) => ({
            ...item,
            deployments: item.deployments.filter((d) => d.id !== deployment_id),
          }));
          return undefined;
        }
        case "unlist_parked_dotagents": {
          const { deployment_id, owner_id } = z
            .object({ deployment_id: z.string().nullish(), owner_id: z.string().nullish() })
            .parse(payload.target);
          const name = skillNameForTarget({ deployment_id, owner_id });
          await updateSkill(name, (item) => ({
            ...item,
            deployments: item.deployments.map((d) =>
              d.id === deployment_id ? { ...d, owner_kind: "manual" } : d,
            ),
          }));
          return undefined;
        }
        case "unpark_skill": {
          const { deployment_id, owner_id } = z
            .object({ deployment_id: z.string().nullish(), owner_id: z.string().nullish() })
            .parse(payload.target);
          const item = copyToMove({ deployment_id, owner_id }, false);
          const open_sessions = openSessionsAfterMove(item, deployment_id);
          const event = await moveCopies(item.name, false, targetIdsOf(item, deployment_id));
          return { event_id: event.id, open_sessions };
        }

        case "split_skill_targets": {
          const { skillName, projectPath, harnesses } = z
            .object({
              skillName: z.string(),
              projectPath: z.string().nullish(),
              harnesses: z.array(z.string()),
            })
            .parse(payload);
          return harnesses.map((harness) => ({
            harness,
            path: splitCopyPath(harness, skillName, projectPath ?? null),
          }));
        }
        case "split_skill": {
          const { deployment_id } = z.object({ deployment_id: z.string() }).parse(payload.target);
          const harnesses = z.array(z.string()).parse(payload.harnesses);
          const { item, copy: shared } = findCopy(deployment_id);
          const split = splitShared(item, shared, harnesses);
          await updateSkill(item.name, () => split.next);
          const event = recordEvent("split", item.name, true);
          rememberInverse(event.id, item, split.next, split.files);
          return {
            event_id: event.id,
            deployment_id,
            skill: item.name,
            copies: split.copies,
            removed_links: split.removedLinks,
            quarantine_path: split.quarantinePath,
            update_note: SPLIT_UPDATE_NOTE,
          } satisfies SplitOutcome;
        }

        case "turn_off_check": {
          const { deployment_id } = lifecycleTarget.parse(payload.target);
          const agent = agentIdSchema.parse(payload.agent);
          const { item, copy: shared } = switchCopy(
            deployment_id,
            z.string().nullish().parse(payload.projectPath),
          );
          const own = agentSwitch(shared, agent);
          const park = parksOwnCopy(item, shared, agent);
          if (own && !park && readsCopy(item, shared, agent)) {
            return {
              exceptions: appStillLoads(agent, own.file),
              refusal: null,
              way: "setting",
              settings_file: own.file,
              git_tracked: Boolean(shared.project_path && agent === "pi"),
              project: shared.project_path ?? null,
            };
          }
          if (shared.project_path)
            throw new Error(`${agentDisplayName(agent)} has no setting for one repo.`);
          return {
            refusal: park ? ownCopyRefusal(shared, agent) : turnOffRefusal(item, shared, agent),
            way: park ? "park" : "split",
            settings_file: null,
            git_tracked: false,
            project: shared.project_path ?? null,
          };
        }
        case "turn_off_for_agent": {
          // Mirrors `ops_agent_off::turn_off_for_agent`: the agent's own switch, or, for an agent
          // with none, split the shared folder into one copy
          // per agent that read it, then park `agent`'s copy. The split's row is the one Activity
          // shows and undoes; the park adds a row of its own.
          const { deployment_id } = lifecycleTarget.parse(payload.target);
          const agent = agentIdSchema.parse(payload.agent);
          const { item, copy: shared } = switchCopy(
            deployment_id,
            z.string().nullish().parse(payload.projectPath),
          );
          const park = parksOwnCopy(item, shared, agent);
          if (agentSwitch(shared, agent) && !park && readsCopy(item, shared, agent)) {
            const { event, file } = await setAgentSwitch(item, shared, agent, true);
            return {
              event_id: event.id,
              deployment_id: shared.id,
              skill: item.name,
              agent,
              settings_file: file,
              copies: [],
              parked_path: null,
              update_note: null,
              open_sessions: openSessionsAfter("setting", agent),
              exceptions: appStillLoads(agent, file),
            } satisfies AgentOffOutcome;
          }
          if (park) {
            const refusedPark = ownCopyRefusal(shared, agent);
            if (refusedPark) throw new Error(refusedPark.reason);
            const event = await moveCopies(item.name, true, new Set([shared.id]));
            event.harness = agent;
            const [parkedId] = movedCopies.get(event.id) ?? [];
            const parkedCopy = currentSnapshot.skills
              .find((each) => each.name === item.name)
              ?.deployments.find((d) => d.id === parkedId);
            return {
              event_id: event.id,
              deployment_id: shared.id,
              skill: item.name,
              agent,
              copies: [],
              settings_file: null,
              parked_path: parkedCopy?.path ?? null,
              update_note: null,
              open_sessions: openSessionsAfter("folder", agent),
            } satisfies AgentOffOutcome;
          }
          const refused = turnOffRefusal(item, shared, agent);
          if (refused) throw new Error(refused.reason);
          const split = splitShared(item, shared, sharedReaders(item, shared));
          const agentCopy = split.next.deployments.find(
            (d) => d.path === splitCopyPath(agent, item.name, shared.project_path ?? null),
          );
          if (!agentCopy) throw new Error(`harness: the split wrote no ${agent} copy`);
          const next = parkCopies(split.next, new Set([agentCopy.id]));
          const beforePark = new Set(split.next.deployments);
          const parked = next.deployments.find((d) => !beforePark.has(d));
          if (!parked) throw new Error(`harness: the ${agent} copy was not parked`);
          await updateSkill(item.name, () => next);
          // The core refuses when a parked copy is already there, so undo removes this one.
          split.files.set(`${parked.path}/SKILL.md`, undefined);
          const event = recordEvent("split", item.name, true, agent);
          rememberInverse(event.id, item, next, split.files);
          recordEvent("park", item.name, false, agent);
          return {
            event_id: event.id,
            deployment_id: shared.id,
            skill: item.name,
            agent,
            copies: split.copies,
            settings_file: null,
            parked_path: parked.path,
            update_note: SPLIT_UPDATE_NOTE,
            open_sessions: openSessionsAfter("folder", agent),
          } satisfies AgentOffOutcome;
        }
        case "turn_on_for_agent": {
          const { deployment_id } = lifecycleTarget.parse(payload.target);
          const agent = agentIdSchema.parse(payload.agent);
          const { item, copy } = switchCopy(
            deployment_id,
            z.string().nullish().parse(payload.projectPath),
          );
          const { event, file } = await setAgentSwitch(item, copy, agent, false);
          return {
            event_id: event.id,
            skill: item.name,
            agent,
            settings_file: file,
            restored_path: null,
            open_sessions: openSessionsAfter("setting", agent),
          } satisfies AgentOnOutcome;
        }

        case "restore_moved_deployment": {
          const { deployment_id, owner_id } = z
            .object({ deployment_id: z.string().nullish(), owner_id: z.string().nullish() })
            .parse(payload.target);
          const name = skillNameForTarget({ deployment_id, owner_id });
          await updateSkill(name, (item) => ({
            ...item,
            deployments: item.deployments.map((entry) =>
              entry.id === deployment_id ? { ...entry, disabled: false, disabled_by: null } : entry,
            ),
          }));
          return undefined;
        }
        case "set_skills_invocation": {
          const targets = z
            .array(z.object({ name: z.string(), path: z.string() }))
            .parse(payload.targets);
          const policy =
            payload.policy === "user-only" || payload.policy === "model-only"
              ? payload.policy
              : "both";
          for (const target of targets) {
            // react-doctor-disable-next-line react-doctor/async-await-in-loop -- each update publishes the snapshot the next one reads
            await updateSkill(target.name, (item) => ({
              ...item,
              invocation: policy,
              deployments: item.deployments.map((entry) =>
                entry.path === target.path.replace(/\/SKILL\.md$/, "") || entry.path === target.path
                  ? { ...entry, invocation: policy }
                  : entry,
              ),
            }));
          }
          return targets.map(() => ({ error: null, event_id: null }));
        }
        case "skill_local_edits": {
          return z
            .array(lifecycleTarget)
            .parse(payload.targets)
            .map((target) => {
              const name = skillNameForTarget(target);
              const copy = updateCopy(target, name);
              if (!copy) return { edited: false, checked: false, folders: [] };
              const folders = replacedFolders(name, copy);
              const edited = folders.filter((path) => editedOutsideApp.has(`${path}/SKILL.md`));
              return {
                edited: edited.length > 0,
                checked: true,
                folders: folders.map(checkedFolder),
              };
            });
        }
        case "park_skills":
        case "unpark_skills": {
          const parked = command === "park_skills";
          const targets = z
            .array(
              z.object({ deployment_id: z.string().nullish(), owner_id: z.string().nullish() }),
            )
            .parse(payload.targets);
          // The core answers a batch with one refreshed list, so the harness publishes once. A
          // publish per target rebuilds the whole 1,500-copy snapshot each time and blocks the page.
          const results = targets.map((target) =>
            moveResult(() => {
              const item = copyToMove(target, parked);
              return moveCopiesInMemory(item.name, parked, targetIdsOf(item, target.deployment_id));
            }),
          );
          if (results.some((result) => result.error === null)) await publish(currentSnapshot);
          return results;
        }
        case "restore_skill_events": {
          const results = z
            .array(z.string())
            .parse(payload.eventIds)
            .map((id) =>
              moveResult(() => {
                const event = events.find((each) => each.id === id);
                if (!event?.restorable) throw new Error(`harness: event ${id} cannot be restored`);
                if (event.kind === "remove") {
                  const batch = removalBatches.get(id) ?? [event];
                  for (const each of [...batch].reverse()) {
                    if (each.restorable) restoreInMemory(each);
                  }
                  return event;
                }
                return moveCopiesInMemory(
                  event.skill,
                  event.kind === "unpark",
                  movedCopies.get(id) ?? new Set(),
                );
              }),
            );
          if (results.some((result) => result.error === null)) await publish(currentSnapshot);
          return results;
        }
        case "make_skill_independent_copy":
        case "materialize_harness_root":
        case "materialize_harness_root_then_disable": {
          return undefined;
        }

        case "remove_skills": {
          const targets = z.array(lifecycleTarget).parse(payload.targets);
          if (commandGate) await commandGate.promise;
          const results = removeEachInMemory(targets);
          if (results.some((result) => result.event_id !== null)) await publish(currentSnapshot);
          return results;
        }
        case "remove_skill": {
          const target = lifecycleTarget.parse(payload.target);
          if (commandGate) await commandGate.promise;
          const { event, name, copy, error } = removeInMemory(target);
          await publish(currentSnapshot);
          if (error) throw new Error(error);
          return {
            event_id: event.id,
            deployment_id: copy.id,
            skill: name,
            tree_hash_before: "mock-tree-hash",
            quarantine_path: null,
          } satisfies RemoveOutcome;
        }
        case "update_skill": {
          const target = lifecycleTarget.parse(payload.target);
          const approved = expectedFolders.parse(payload.approvedFolders);
          const name = skillNameForTarget(target);
          const deployment = updateCopy(target, name);
          if (!deployment) {
            throw new Error(`Update refused: no copy of ${name} matches ${JSON.stringify(target)}`);
          }
          const owner = currentSnapshot.skills
            .find((skill) => skill.name === name)
            ?.update_owners.find((update) => update.owner_id === deployment.owner_id);
          if (owner?.reported_source && payload.allowReportedSource !== true) {
            throw new Error(owner.reported_source);
          }
          const changed = changedSinceChecked(name, deployment, approved);
          if (changed) throw new Error(changed);
          await updateSkill(name, (item) => ({
            ...item,
            has_update: false,
            update_owner_ids: [],
            update_owners: [],
            update_commit: null,
            update_commit_at: null,
          }));
          return {
            event_id: `fixture-update-${name}`,
            skill: name,
            deployment_path: deployment.path,
            tree_hash_before: "fixture-before",
            tree_hash_after: "fixture-after",
          };
        }
        case "update_all_skills": {
          const targets = z.array(lifecycleTarget).parse(payload.targets);
          const approved = expectedFolders.parse(payload.approvedFolders);
          const batchId = z.string().nullish().parse(payload.batchId);
          const skillsByName = new Map(currentSnapshot.skills.map((s) => [s.name, s]));
          // One run per target owner, as the real updater resolves each target to its owner's
          // copy (`resolve_lifecycle_target`): a target that names no copy is refused, and so is
          // one the desktop would not resolve (`updateTargetRefusal`) or a copy whose owner kind
          // has no updater, before any command starts (commands.rs `build_update_request`). The copy's own owner kind picks the package manager, since
          // one skill can be installed by skills.sh in one scope and dotagents in another.
          interface UpdateRun {
            name: string;
            ownerId: string | null;
            method: string | undefined;
            scope: string;
            path: string;
            copy: Deployment;
          }
          const items: UpdateAllItem[] = [];
          const errors: Record<string, string> = {};
          const runs: UpdateRun[] = [];
          let finished = 0;
          const progress = (skillName: string) =>
            emit("skills://update-all-progress", {
              done: ++finished,
              total: targets.length,
              skill_name: skillName,
            });
          for (const target of targets) {
            const name = skillNameForTarget(target);
            const skillItem = skillsByName.get(name);
            const copy = skillItem && updateCopy(target, name);
            const method = copy?.owner_kind;
            let refusal: NonNullable<UpdateAllItem["error"]>;
            if (copy) {
              const targetError = updateTargetRefusal(copy, name, target.owner_id);
              const changed = changedSinceChecked(name, copy, approved);
              if (targetError) {
                refusal = targetError;
              } else if (changed) {
                refusal = { code: "stale_proposal", message: changed, path: null };
              } else if (method === "skills-sh" || method === "dotagents") {
                runs.push({
                  name,
                  ownerId: target.owner_id ?? copy.owner_id ?? null,
                  method,
                  scope: copy.project_path ?? "global",
                  path: copy.path,
                  copy,
                });
                continue;
              } else {
                refusal = {
                  code: "unsupported",
                  message: "Update is not available for this deployment owner",
                  path: null,
                };
              }
            } else {
              refusal = {
                code: "not_found",
                message: `Update refused: no copy of ${name} matches ${JSON.stringify(target)}`,
                path: null,
              };
            }
            errors[name] = refusal.message;
            items.push({ skill: name, outcome: null, target_path: copy?.path, error: refusal });
            // react-doctor-disable-next-line react-doctor/async-await-in-loop -- refusals report in target order, as the real op does
            await progress(name);
          }
          // One installer call per consecutive run in the same scope.
          const commandFrom = (start: number, done: ReadonlySet<UpdateRun>): UpdateRun[] => {
            const first = runs[start];
            const fits = (run: UpdateRun) =>
              !done.has(run) && run.method === first.method && run.scope === first.scope;
            if (first.method !== "skills-sh" && first.method !== "dotagents") return [first];
            const command = [first];
            for (const next of runs.slice(start + 1)) {
              if (!fits(next)) break;
              command.push(next);
            }
            return command;
          };
          const notRun: string[] = [];
          const done = new Set<UpdateRun>();
          for (const [index, run] of runs.entries()) {
            if (done.has(run)) continue;
            if (batchId && stoppedBatches.has(batchId)) {
              notRun.push(run.name);
              continue;
            }
            // Checked again right before the command, as the core does: a copy that changed
            // since is left out of the installer call.
            const planned = commandFrom(index, done);
            const refused = planned.flatMap((run) => {
              const why = changedSinceChecked(run.name, run.copy, approved);
              return why ? [{ run, why }] : [];
            });
            for (const { run: left, why } of refused) {
              done.add(left);
              errors[left.name] = why;
              items.push({
                skill: left.name,
                target_path: left.path,
                outcome: null,
                error: { code: "stale_proposal", message: why, path: null },
              });
              // react-doctor-disable-next-line react-doctor/async-await-in-loop -- refusals report in order, as the real op does
              await progress(left.name);
            }
            const command = planned.filter((member) => !done.has(member));
            if (command.length === 0) continue;
            updateCommandsStarted += 1;
            // Each command takes one answer's latency, so a running batch stays on screen.
            // react-doctor-disable-next-line react-doctor/async-await-in-loop -- fixture runs each command in turn, mirroring the real op's loop
            if (latency > 0) await new Promise((resolve) => setTimeout(resolve, latency));
            // react-doctor-disable-next-line react-doctor/async-await-in-loop -- as above
            if (commandGate) await commandGate.promise;
            for (const updated of command) {
              done.add(updated);
              // Clears only this owner's badge, as `clear_update_flag` does.
              // react-doctor-disable-next-line react-doctor/async-await-in-loop -- as above
              await updateSkill(updated.name, (item) => {
                const owners = item.update_owner_ids.filter((id) => id !== updated.ownerId);
                return {
                  ...item,
                  has_update: owners.length > 0,
                  update_owner_ids: owners,
                  update_owners: item.update_owners.filter(
                    (owner) => owner.owner_id !== updated.ownerId,
                  ),
                  update_commit: owners.length > 0 ? item.update_commit : null,
                  update_commit_at: owners.length > 0 ? item.update_commit_at : null,
                };
              });
              items.push({
                skill: updated.name,
                outcome: {
                  event_id: `fixture-update-${updated.name}-${updated.scope}`,
                  skill: updated.name,
                  deployment_path: updated.path,
                  tree_hash_before: "fixture-before",
                  tree_hash_after: "fixture-after",
                },
              });
              // react-doctor-disable-next-line react-doctor/async-await-in-loop -- as above
              await progress(updated.name);
            }
          }
          return { items, errors, not_run: notRun };
        }

        case "cancel_update_all":
          stoppedBatches.add(z.string().parse(payload.batchId));
          return null;

        case "fork_skill": {
          const target = z
            .object({ deployment_id: z.string().nullish(), owner_id: z.string().nullish() })
            .parse(payload.target);
          const name = skillNameForTarget(target);
          const skillItem = currentSnapshot.skills.find((s) => s.name === name);
          return {
            forked_at: new Date().toISOString(),
            origin_tool: "dotagents",
            origin_source: skillItem?.source ?? "manual",
            repo: skillItem?.source ?? "manual",
            path: skillItem?.deployments[0]?.path ?? `${HARNESS_HOME}/.agents/skills/${name}`,
            base_commit: "fixture",
          };
        }
        case "pull_fork_upstream": {
          const name = skillNameForTarget(forkTarget.parse(payload.target));
          const item = currentSnapshot.skills.find((skill) => skill.name === name);
          const outdated = (item?.update_owner_ids.length ?? 0) > 0;
          const pull = { added: [], removed: [], merged: [], conflicts: [], unchanged: 0 };
          const commits = { from_commit: "fixture", to_commit: "fixture-next", message: null };
          if (outdated && heldPulls.has(name)) {
            const folder = `${HARNESS_HOME}/forks/${name}`;
            return {
              ...pull,
              ...commits,
              conflicts: ["SKILL.md"],
              draft: {
                folder: `${folder}/draft/merged`,
                old_upstream: `${folder}/base`,
                new_upstream: `${folder}/draft/upstream`,
                how_to_resolve: "Edit only the draft, then pull again.",
              },
            };
          }
          if (outdated) {
            await updateSkill(name, (skill) => ({
              ...skill,
              has_update: false,
              update_owner_ids: [],
              update_owners: [],
              update_commit: null,
              update_commit_at: null,
            }));
            const source = `${HARNESS_HOME}/.local/share/chezmoi/dot_agents/skills/${name}`;
            const steps = `chezmoi keeps this skill in ${source}. Run:\n  chezmoi add ${HARNESS_HOME}/.agents/skills/${name}/SKILL.md`;
            const dotfiles_steps = chezmoiSkills.has(name) ? steps : null;
            return { ...pull, ...commits, merged: ["SKILL.md"], dotfiles_steps };
          }
          return {
            added: [],
            removed: [],
            merged: [],
            conflicts: [],
            unchanged: 0,
            from_commit: "fixture",
            to_commit: "fixture",
            message: "Already up to date",
          };
        }
        case "add_skill": {
          const request = addRequestSchema.parse(payload.request);
          return (await addSkills(request))[0];
        }
        case "check_pasted_skill":
          return checkPastedDraft(pastedDraftSchema.parse(payload.draft));
        case "create_pasted_skill": {
          const draft = pastedDraftSchema.parse(
            z.object({ draft: z.unknown() }).parse(payload.request).draft,
          );
          const check = checkPastedDraft(draft);
          if (!check.can_save || !check.name || !check.description) {
            throw new Error(`Cannot save this skill: ${check.problems[0]}`);
          }
          const name = check.name;
          if (currentSnapshot.skills.some((item) => item.name === name)) {
            throw new Error(
              "a copy already exists at this destination; install does not overwrite one",
            );
          }
          const added = buildAddedSkill(
            {
              scope: "global",
              method: "copy",
              source: { kind: "local", skillName: name, repo: null, url: null },
            },
            name,
            check.description,
          );
          const text = draft.text.trim();
          harnessSkillContent.set(
            `${HARNESS_HOME}/.agents/skills/${name}/SKILL.md`,
            check.has_frontmatter
              ? `${text}\n`
              : `---\nname: ${name}\ndescription: ${check.description}\n---\n\n${text}\n`,
          );
          await publish({ ...currentSnapshot, skills: [...currentSnapshot.skills, added] });
          return {
            name,
            tool: "copy",
            command: "ops::install (copy)",
            deployments_created: added.deployments.map((entry) => entry.path),
            warning: null,
          };
        }
        case "start_add_skill_operation":
        case "start_add_skills_operation": {
          const request = addRequestSchema.parse(payload.request);
          const operationId = z.string().parse(payload.operationId);
          const identity = untrustedIdentity(request);
          if (identity) {
            pausedForTrust.set(operationId, {
              request,
              batch: command === "start_add_skills_operation",
            });
            return emitOperation({
              operation_id: operationId,
              sequence: 1,
              phase: "needs-trust",
              message:
                "This repository is not trusted. Confirm Trust repository and retry to install it.",
              untrusted_source: { identity },
            });
          }
          return completeAdd(operationId, request, command === "start_add_skills_operation");
        }
        case "get_add_skill_operation": {
          const operationId = z.string().parse(payload.operationId);
          const operation = addOperations.get(operationId);
          if (!operation) throw new Error(`harness: unknown add-skill operation ${operationId}`);
          return operation;
        }
        case "cancel_add_skill_operation": {
          const operationId = z.string().parse(payload.operationId);
          const operation = addOperations.get(operationId);
          if (!operation) throw new Error(`harness: unknown add-skill operation ${operationId}`);
          if (!pausedForTrust.delete(operationId)) return operation;
          return emitOperation({
            operation_id: operationId,
            sequence: operation.sequence + 1,
            phase: "cancelled",
            message: "Cancelled",
          });
        }
        case "confirm_add_skill_trust": {
          const { operationId, retryOperationId, identity } = z
            .object({ operationId: z.string(), retryOperationId: z.string(), identity: z.string() })
            .parse(payload);
          const paused = pausedForTrust.get(operationId);
          if (!paused)
            throw new Error(`harness: operation ${operationId} is not waiting for trust`);
          if (identity !== untrustedIdentity(paused.request)) {
            throw new Error(
              `harness: ${identity} is not the source operation ${operationId} needs`,
            );
          }
          pausedForTrust.delete(operationId);
          trustedSources.add(identity);
          return completeAdd(retryOperationId, paused.request, paused.batch, operationId);
        }

        case "repair_skill_link": {
          const { path, target } = z
            .object({
              path: z.string(),
              action: z.enum(["remove", "relink"]),
              target: z.string().nullish(),
            })
            .parse(payload);
          const name = path.split("/skills/").pop() ?? "";
          await updateSkill(name, (item) => {
            const content = target ? harnessSkillContent.get(`${target}/SKILL.md`) : undefined;
            if (target && content) harnessSkillContent.set(`${path}/SKILL.md`, content);
            return {
              ...item,
              deployments: item.deployments.map((entry) =>
                entry.path === path
                  ? {
                      ...entry,
                      symlink_is_broken: false,
                      symlink_target: target ?? entry.symlink_target,
                      resolved_path: target ?? entry.resolved_path,
                    }
                  : entry,
              ),
            };
          });
          return undefined;
        }
        case "restore_skill_event": {
          const eventId = z.string().parse(payload.eventId);
          const event = events.find((each) => each.id === eventId);
          if (event?.reverted_by) {
            const receipt = events.find((each) => each.id === event.reverted_by);
            if (receipt?.kind === "restore" && receipt.status === "done" && !receipt.reverted_by)
              return restoreOutcome(event, receipt.id, null, true);
          }
          if (!event?.restorable) throw new Error(`harness: event ${eventId} cannot be restored`);
          if (event.kind === "park" || event.kind === "unpark") {
            const ids = movedCopies.get(event.id) ?? new Set();
            const item = currentSnapshot.skills.find((each) => each.name === event.skill);
            const moved = item?.deployments.filter((copy) => ids.has(copy.id)) ?? [];
            const owner = moved.length === 1 ? ownerOfCopy(moved[0]) : null;
            const move = await moveCopies(event.skill, event.kind === "unpark", ids);
            return restoreOutcome(event, move.id, owner);
          }
          const force = z.boolean().nullish().parse(payload.force) ?? false;
          const inverse = inverses.get(eventId);
          // As the core's restore: a file edited since the event is not overwritten without force.
          for (const [path, { after }] of inverse?.files ?? []) {
            if (!force && harnessSkillContent.get(path) !== after) {
              throw JSON.stringify({
                code: "drift_conflict",
                force_restorable: true,
                message: `${path}: the file changed since this event; pass force to restore anyway`,
              });
            }
          }
          for (const [path, { before }] of inverse?.files ?? []) {
            if (before === undefined) harnessSkillContent.delete(path);
            else harnessSkillContent.set(path, before);
          }
          const restore = restoreInMemory(event);
          await publish(currentSnapshot);
          const ofOneAgent = event.kind.startsWith("agent_switch") || event.kind === "split";
          const agent = ofOneAgent ? agentIdSchema.nullable().parse(event.harness) : null;
          return restoreOutcome(event, restore.id, agent);
        }

        case "plugin:path|home_dir":
        case "plugin:path|resolve_directory":
          return HARNESS_HOME;
        case "plugin:dialog|message": {
          // `ask()` sends `buttons` and treats the label it gets back as the answer: the OK label
          // means yes, any other label means no.
          const { message, title, buttons } = z
            .object({
              message: z.string(),
              title: z.string().nullish(),
              buttons: z
                .union([
                  z
                    .object({ OkCancelCustom: z.tuple([z.string(), z.string()]) })
                    .transform((custom) => custom.OkCancelCustom),
                  z.literal("YesNo").transform((): [string, string] => ["Yes", "No"]),
                ])
                .nullish(),
            })
            .parse(payload);
          const [ok, cancel] = buttons ?? ["Yes", "No"];
          const answer = askAnswers.shift() ?? true;
          askedDialogs.push({ title: title ?? null, message, answer });
          return answer ? ok : cancel;
        }
        case "plugin:dialog|save":
          return `${HARNESS_HOME}/my-skills`;
        case "plugin:dialog|open": {
          if (
            z
              .object({
                options: z.object({
                  directory: z.literal(true),
                  title: z.literal("Restore project packs"),
                }),
              })
              .safeParse(payload).success
          ) {
            return HARNESS_HOME + "/work/teammate";
          }
          const parsedFilters = z
            .object({ filters: z.array(z.object({ extensions: z.array(z.string()) })).optional() })
            .safeParse(payload);
          const wantsApp =
            parsedFilters.success &&
            (parsedFilters.data.filters ?? []).some((filter) => filter.extensions.includes("app"));
          return wantsApp ? "/Applications/Zed Preview.app" : null;
        }
        case "plugin:opener|open_url":
        case "plugin:opener|open_path":
        case "plugin:shell|open":
          return undefined;
        case "data_folder_status":
          // The harness never runs a real data folder migration, so it is
          // always clear - App.tsx's first-run gate must never block here.
          return null;
        // `?kept-save` starts as if a crash had kept an editor save aside.
        case "kept_editor_saves":
          return new URLSearchParams(location.search).has("kept-save")
            ? [
                {
                  kept: `${HARNESS_HOME}/.agents/skills/.skill-studio-recovery-find-bugs-01JFX3`,
                  original: `${HARNESS_HOME}/.agents/skills/find-bugs/SKILL.md`,
                },
              ]
            : [];

        default:
          // eslint-disable-next-line no-console
          console.warn("[harness] unhandled invoke", command, payload);
          throw new Error(`harness: unhandled command ${command}`);
      }
    },
    { shouldMockEvents: true },
  );

  return {
    setHistory: (rows) => {
      events.splice(0, events.length, ...rows);
    },
    snapshot: () => currentSnapshot,
    publish,
    updateSkill,
    keepInChezmoi: (skill) => {
      chezmoiSkills.add(skill);
    },
    holdPull: (skill, held) => {
      if (held) heldPulls.add(skill);
      else heldPulls.delete(skill);
    },
    refuseRemoval: (skill, reason, partly = false) => {
      refusedRemovals.set(skill, { reason, partly });
    },
    publishBackgroundStatus,
    publishActivity,
    homeReads: () => ({ ...homeReads }),
    asked: () => [...askedDialogs],
    answerNextAsk: (answer) => {
      askAnswers.push(answer);
    },
    readSkillMd: (path) => skillMdOnDisk(path),
    writeSkillMd: (path, content) => {
      harnessSkillContent.set(path, content);
      editedOutsideApp.add(path);
    },
    setLatency: (ms) => {
      latency = ms;
    },
    updateCommandsStarted: () => updateCommandsStarted,
    feedbackSends: () => [...feedbackSends],
    catalogRequests: () => catalogRequests,
    setCatalogOnline: (online) => {
      catalogOnline = online;
    },
    holdFeedbackSends: () => {
      feedbackGate = closedGate();
    },
    releaseFeedbackSends: () => {
      feedbackGate?.release();
      feedbackGate = null;
    },
    holdUpdateCommands: () => {
      commandGate = closedGate();
    },
    releaseUpdateCommands: () => {
      commandGate?.release();
      commandGate = null;
    },
  };
}
