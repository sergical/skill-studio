// ============================================================================
// Skill Studio - Application State Store
// Toasts, the shell's route state, and the user-added project list
// ============================================================================

import type { ReviewGroup } from "../hooks/useUsageReview";
import { create } from "zustand";
import {
  defaultSharedInstallAgents,
  defaultSkillListFilter,
  isProjectPattern,
  isProjectScope,
} from "@skill-studio/lib";
import type { SkillListFilter, HarnessReport, HarnessesChoice } from "@skill-studio/lib";
import { ALL_ACTIVITY, USAGE_WINDOWS } from "@skill-studio/lib";
import type { ActivityFilter, UsageWindow } from "@skill-studio/lib";
import type { Toast, TrackedProjects, SkillSnapshot, SkillHistory } from "@skill-studio/lib";
import type {
  ListingReport,
  UsageAnswer,
  EvalScore,
  SessionActionReport,
  SkillSessionsReport,
  SkillSessionsRequest,
  ListingRequest,
  PackActionReport,
  PackExportReport,
  PackExportRequest,
  PackReport,
  AddSkillResult,
  PastedSkillCheck,
  PastedSkillDraft,
} from "@skill-studio/lib";
import { BUSY_MESSAGE, UPDATE_ALL_BUSY_MESSAGE } from "../lib/skill-busy-message";
import { addToast } from "../lib/toast";
import {
  checkPastedSkill,
  checkSkillUpdatesNow,
  createPastedSkill,
  getAddMethodDefaults,
  openListingSetting,
  packAdd,
  packExport,
  packList,
  saveListingSetting,
  skillListing,
  skillUsageCompare,
  sessionActions,
  skillEvalScores,
  skillSessions,
  packRemove,
  packRestore,
  packSwitchSource,
  packUpdate,
} from "../lib/skill-api";
import { invokeErrorMessage } from "../lib/skill-command-error";
import { EMPTY_NAV_HISTORY, recordNavigation, stepBack, stepForward } from "../lib/nav-history";
import type {
  DefaultDeploymentPaths,
  NavHistory,
  NavStep,
  PinnedDeployment,
} from "../lib/nav-history";
import {
  loadStoredTheme,
  resolveTheme,
  stampTheme,
  systemPrefersDark,
  THEME_STORAGE_KEY,
  watchSystemTheme,
} from "../lib/theme";
import type { ResolvedTheme, Theme } from "../lib/theme";
import { skillCommands } from "./skillCommands";
import type { SkillCommands } from "./skillCommands";
import { actsAfterScan, isRunningAct, unfinishedActs } from "./row-acts";
import type { REMOVING, RowActs } from "./row-acts";

// ============================================================================
// Route State
// ============================================================================

/**
 * Which view the shell's `<main>` shows. `home` is what needs doing across
 * every own skill; `skills` is the unified, filterable skill list - scope
 * (global/project/parked), harness, source, and issue all live in the
 * store's `skillListFilter`, not on this view, so places (the sidebar) stay
 * distinct from filters (the list) and opening a skill and coming back
 * never loses them; `activity` is the 30-day invocation history (day
 * heatmap, per-skill and per-project breakdowns); `skill` is the full-page
 * view of one installed skill, opened from any other view.
 */
export type ActiveView =
  | { kind: "home" }
  | { kind: "skills"; review?: ReviewGroup }
  | { kind: "plugins" }
  | { kind: "packs" }
  | { kind: "listing"; harness?: string; scope?: string }
  | { kind: "sessions"; harness?: string }
  | { kind: "activity" }
  | { kind: "learn" }
  | { kind: "settings" }
  | {
      kind: "skill";
      name: string;
      deploymentPath?: string;
      from: ActiveView;
      /** Opens a dialog as soon as the page mounts - "compare" opens `SkillCompareDialog`. Cleared once the dialog opens, so re-entering the page doesn't reopen it. */
      intent?: "compare";
    };

// ============================================================================
// State Interface
// ============================================================================

export interface HarnessDetectionState {
  report: HarnessReport | null;
  choice: HarnessesChoice | null;
  error: string | null;
  saving: boolean;
}

/** The agents the app shows: the saved choice, else every detected agent; `undefined` before either is known. */
export function shownAgentIds(detection: HarnessDetectionState): string[] | undefined {
  return (
    detection.choice?.kept ??
    detection.report?.harnesses.flatMap((h) => (h.state === "not_found" ? [] : [h.id]))
  );
}

export type PackIntent =
  | { kind: "restore"; project: string }
  | { kind: "update"; source: string | null; target?: string }
  | { kind: "remove"; source: string; target?: string }
  | { kind: "add"; source: string; skills: string[]; refPin: string | null }
  | { kind: "move"; source: string; to: string };

/** `shown` is `shownAgentIds`. Pack add installs for the same agents
 * the Add Skill sheet ticks by default; with no agents, `npx skills` writes
 * only `.agents/skills`, which Claude Code does not read. */
async function packActionCall(
  intent: PackIntent,
  dryRun: boolean,
  shown: readonly string[] | undefined,
): Promise<PackActionReport> {
  switch (intent.kind) {
    case "restore": {
      const defaults = await getAddMethodDefaults(intent.project);
      return packRestore({
        project_path: intent.project,
        agents: defaultSharedInstallAgents(defaults.installed_harnesses, shown),
        dry_run: dryRun,
      });
    }
    case "update":
      return packUpdate({
        source: intent.target ?? intent.source,
        all: intent.source === null,
        skills: [],
        overwrite_edits: false,
        allow_reported_source: false,
        project_path: null,
        dry_run: dryRun,
      });
    case "remove":
      return packRemove({
        source: intent.target ?? intent.source,
        project_path: null,
        dry_run: dryRun,
      });
    case "move":
      return packSwitchSource({
        source: `skills.sh:${intent.source}`,
        to: intent.to,
        skills: [],
        project_path: null,
        dry_run: dryRun,
      });
    case "add": {
      const defaults = await getAddMethodDefaults(null);
      return packAdd({
        source: intent.source,
        skills: intent.skills,
        ref_pin: intent.refPin,
        harnesses: defaultSharedInstallAgents(defaults.installed_harnesses, shown),
        project_path: null,
        dry_run: dryRun,
      });
    }
  }
}

function withCommandMessage<T>(call: Promise<T>): Promise<T> {
  return call.catch((err) => {
    throw new Error(invokeErrorMessage(err));
  });
}

interface ReportRead<T> {
  data?: T;
  error?: string;
  refreshing: boolean;
}

interface UsageEvidence {
  history?: SkillHistory;
  reviewKey?: string | null;
}

// If a new request arrives during a comparison, the queued read must use the
// latest inputs. The running read keeps its own evidence until it finishes.
let nextUsageEvidence: UsageEvidence | undefined;

// Listing and Sessions both scan skills. Keep at most one of their reads in flight.
let reportReadQueue = Promise.resolve();
let listingGeneration = 0;
/** Reports asked for while their read ran: the skills may have changed after that read began. */
const reportsAskedAgain = new Set<string>();

/** `again` asks for the report anew once this read is done, when someone asked while it ran. */
function refreshReport<T>(
  id: string,
  previous: ReportRead<T> | undefined,
  read: () => Promise<T>,
  publish: (entry: ReportRead<T>) => void,
  again: () => void,
): void {
  if (previous?.refreshing) {
    reportsAskedAgain.add(id);
    return;
  }
  publish({ data: previous?.data, refreshing: true });
  const readOnce = async () => {
    // On launch the inventory scan can still hold the shared scope lease.
    for (const retryDelay of [500, 1500, 3000, 0]) {
      try {
        publish({ data: await read(), refreshing: false });
        return;
      } catch (error) {
        const message = invokeErrorMessage(error);
        if (!retryDelay || (message !== BUSY_MESSAGE && message !== UPDATE_ALL_BUSY_MESSAGE)) {
          publish({ data: previous?.data, error: message, refreshing: false });
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, retryDelay));
      }
    }
  };
  reportReadQueue = reportReadQueue.then(readOnce).then(() => {
    if (reportsAskedAgain.delete(id)) again();
  });
}

/** Cache key for a listing scope and optional budget comparison. */
export function listingReportKey(request: ListingRequest): string {
  return JSON.stringify([
    request.project_path,
    request.claude_budget_fraction,
    request.claude_context_window_tokens,
    request.codex_max_context_tokens,
    request.claude_transcript,
    request.codex_transcript,
  ]);
}

/** Cache key for a session scope and sample size. */
export function sessionsReportKey(request: SkillSessionsRequest): string {
  return JSON.stringify([request.project_path, request.sessions]);
}

interface AppState extends SkillCommands {
  harnessDetection: HarnessDetectionState;
  setHarnessDetection: (update: Partial<HarnessDetectionState>) => void;
  // === Toast Notifications ===
  // Toasts render via sonner (see App.tsx's `<Toaster />`); this action is
  // kept on the store so every existing call site
  // (`useAppStore((state) => state.addToast)`) stayed untouched.
  addToast: (toast: Omit<Toast, "id">) => string;
  /** Goes up when the Telemetry setting is saved, so Settings and the usage counts notice agree. */
  telemetryRevision: number;
  telemetryChanged: () => void;

  // === Shell Route State ===
  activeView: ActiveView;
  setActiveView: (view: ActiveView) => void;
  /**
   * Opens the skill page for `name` over the current view. Opening a skill
   * from an existing skill page reuses that page's `from`, so the back
   * button never lands on another skill page.
   */
  openSkill: (
    name: string,
    deploymentPath?: string,
    intent?: "compare",
    origin?: Extract<ActiveView, { kind: "listing" }>,
  ) => void;
  /** Returns to the view the current skill page was opened from. */
  closeSkill: () => void;
  /** The skill whose page `closeSkill` just returned from - lets the list that reappears
   * (Home or Skills) restore keyboard focus to that row instead of resetting to the first one. */
  lastClosedSkillName: string | null;
  /** Clears the current skill view's `intent`, once its one-shot dialog has opened. */
  clearSkillIntent: () => void;

  // === Back/Forward History ===
  // Recorded by `setActiveView`, `openSkill`, and `closeSkill` only - the user-driven moves.
  // `clearSkillIntent` and the view state a page syncs from the snapshot never add entries.
  navHistory: NavHistory;
  /** Names of the skills in the latest snapshot, or null before one loads. A history entry for a
   * skill not in this set is skipped; with null every entry counts as present. */
  knownSkillNames: ReadonlySet<string> | null;
  /** Default deployment path per skill in the latest snapshot; lets history treat "no path" and
   * the default copy's path as one page. */
  defaultDeploymentPaths: DefaultDeploymentPaths | null;
  /** The copy the open skill page settled on when it opened with no requested path. History
   * dedupe prefers it over the snapshot default, so both agree on which SKILL.md the page shows. */
  pinnedDeployment: PinnedDeployment;
  setPinnedDeployment: (pinned: PinnedDeployment) => void;
  setKnownSkillNames: (
    names: ReadonlySet<string> | null,
    defaultPaths?: DefaultDeploymentPaths | null,
  ) => void;
  /** Set by the skill page while it can hold unsaved edits. Called with the step to run: returns
   * true when it took over (it shows the discard dialog and runs `proceed` on confirm). */
  leaveGuard: ((proceed: () => void) => boolean) | null;
  setLeaveGuard: (guard: ((proceed: () => void) => boolean) | null) => void;
  goBack: () => void;
  goForward: () => void;

  // === Skills List Filter ===
  // The Skills view's filter bar state, lifted into the store so it survives
  // opening a skill and coming back, and so the sidebar's search input and
  // Home's deep links can drive it directly - see Sidebar.tsx and
  // HomeView.tsx.
  skillListFilter: SkillListFilter;
  setSkillListFilter: (patch: Partial<SkillListFilter>) => void;
  /** Starts from the default filter, so no earlier `attention`/`usage`/`issue` survives. */
  replaceSkillListFilter: (patch: Partial<SkillListFilter>) => void;
  resetSkillListFilter: () => void;
  /** Bumped by the `/` shortcut and the palette's Filter skills action so the filter bar's search input can focus itself. */
  skillSearchFocusRequest: number;
  requestSkillSearchFocus: () => void;
  /** Whether the Skills view shows the coverage matrix instead of the table. */
  showCoverage: boolean;
  setShowCoverage: (show: boolean) => void;
  // === Project Scope Selection ===
  // Directories the user has pointed at (via a folder picker), for
  // project-scoped skill installs. Mirrors the `added` list backend commands
  // (register/unregister/import) already persisted to
  // `~/.agents/skill-studio.json` - set from their result, never written to
  // directly. Excludes `*` patterns - not a folder itself, so not a valid
  // install target; the folders it matches already come through
  // `snapshot.projects`.
  userAddedProjects: string[];
  // Directories the user explicitly removed from the Sidebar ("Stop
  // tracking"), including ones the backend discovers on its own (Codex
  // config, Claude Code transcripts). Mirrors that same file's `excluded`
  // list, so they don't reappear just because discovery still finds them.
  excludedProjects: string[];
  /** Replaces both lists at once with a backend command's result - the one way this state changes. */
  setTrackedProjects: (projects: TrackedProjects) => void;

  // === Usage Window ===
  // The invocation window ("24h" .. "30d") shown in the dashboard's top
  // skills list and the Activity page's "By skill" table. Shared so
  // switching it in one place is reflected in the other.
  usageWindow: UsageWindow;
  setUsageWindow: (window: UsageWindow) => void;

  // === Activity Page ===
  // Kept here so opening a skill from the Activity page and coming back
  // keeps the filters and the open day. Session-only: a harness saved from
  // an earlier run may have been turned off in Settings since.
  activityFilter: ActivityFilter;
  setActivityFilter: (filter: ActivityFilter) => void;
  /** Local "YYYY-MM-DD" day whose details the Activity page shows, or null for the overview. */
  activityDay: string | null;
  setActivityDay: (dayKey: string | null) => void;

  // === Theme ===
  theme: Theme;
  /** What's actually painted right now - resolves "system" against the OS, and follows it live. */
  resolvedTheme: ResolvedTheme;
  setTheme: (theme: Theme) => void;

  checkSkillUpdates: () => Promise<SkillSnapshot["update_check"]>;

  // === Packs ===
  /** Every installed pack, from the core's `pack_list`. `remote` asks each git source what is new. */
  listPacks: (remote: boolean) => Promise<PackReport>;
  /** Plans (`dryRun`) or runs one pack action through the core. Rejects with the command's message. */
  runPackAction: (intent: PackIntent, dryRun: boolean) => Promise<PackActionReport>;
  /** Plans (`dryRun`) or writes a new pack folder from installed skills. Rejects with the command's message. */
  exportPack: (request: PackExportRequest) => Promise<PackExportReport>;

  // === Paste a new skill ===
  /** Builds and validates the SKILL.md a pasted draft becomes. Writes nothing. */
  checkPastedSkill: (draft: PastedSkillDraft) => Promise<PastedSkillCheck>;
  /** Writes the draft as a new Global skill for the agents the Add Skill sheet ticks by default.
   * Rejects with the command's message, for example when the skill folder already exists. */
  createPastedSkill: (draft: PastedSkillDraft) => Promise<AddSkillResult>;

  // === Model listing ===
  /** Per-skill listing state for each agent, from the core's `listing`. Reads only. */
  listingReports: Record<string, ReportRead<ListingReport>>;
  openListingSetting: typeof openListingSetting;
  saveListingSetting: typeof saveListingSetting;
  readListing: (request: ListingRequest) => Promise<ListingReport>;
  refreshListing: (request: ListingRequest) => void;
  /** Per-session listing states and uses, rolled up per skill. Reads only. */
  sessionsReports: Record<string, ReportRead<SkillSessionsReport>>;
  /** Saved eval scores of a skill, the newest per model. Reads only. */
  readEvalScores: (name: string, path: string) => Promise<EvalScore[]>;
  readSessionActions: (
    harness: string,
    request: SkillSessionsRequest,
  ) => Promise<SessionActionReport>;
  readSkillSessions: (request: SkillSessionsRequest) => Promise<SkillSessionsReport>;
  refreshSkillSessions: (request: SkillSessionsRequest) => void;

  /** How each agent uses each skill, with advice. Reads only. */
  usageCompare:
    | (ReportRead<UsageAnswer> & { evidence?: UsageEvidence; requestedAt: number })
    | undefined;
  refreshUsageCompare: (evidence?: UsageEvidence) => void;

  // === Add-skill Sheet ===
  addSkillSheet: { open: boolean; prefill?: string };
  openAddSkillSheet: (prefill?: string) => void;
  closeAddSkillSheet: () => void;

  // === Command Palette ===
  commandPaletteOpen: boolean;
  setCommandPaletteOpen: (open: boolean) => void;

  // === Multi-select (SkillListTable -> "Create pack") ===
  // Keyed by the row's deployment directory path (`Deployment.path`), not by
  // skill name - a pack member is bundled from one specific deployment, and
  // two rows can share a name (project vs. plugin) but not a path. Cleared
  // whenever the active view or list scope changes, so a selection made in
  // Global doesn't linger into Project.
  selectedSkillPaths: Set<string>;
  toggleSkillSelection: (path: string) => void;
  clearSkillSelection: () => void;
  selectSkills: (paths: string[]) => void;

  // === Rows the user acted on ===
  // A list keeps these rows where they were until the user leaves the view, syncs, or asks for a
  // new order (filter, sort), so an action never moves rows under the cursor. `null` = the action
  // runs; a string = the past-tense verb it finished with ("Updated"). Leaving or clearing forgets
  // the finished ones; a running action stays until it settles. A removal hides its skill from
  // every view instead, from the confirm on; see `row-acts.ts`.
  rowActs: RowActs;
  /** Holds the rows that no action is running on and returns their names; a running row stays
   * with its own action, so each action settles or releases only the rows it holds. `REMOVING`
   * hides them while the action runs. */
  holdSkills: (names: readonly string[], act?: null | typeof REMOVING) => string[];
  settleSkills: (names: readonly string[], verb: string) => void;
  releaseSkills: (names: readonly string[]) => void;
  clearRowActs: () => void;
  /** A new scanned list is in, so the skills a removal took out no longer need hiding. */
  forgetRemovedSkills: () => void;
}

// ============================================================================
// Helper Functions
// ============================================================================

/** localStorage key holding the remembered usage window. */
const USAGE_WINDOW_STORAGE_KEY = "usage-window";
const USAGE_WINDOWS_SET: Set<string> = new Set(USAGE_WINDOWS.map((w) => w.id));

function loadUsageWindow(): UsageWindow {
  try {
    const stored = localStorage.getItem(USAGE_WINDOW_STORAGE_KEY);
    // SAFETY: just checked `stored` is one of the four UsageWindow literals.
    return stored && USAGE_WINDOWS_SET.has(stored) ? (stored as UsageWindow) : "30d";
  } catch {
    return "30d";
  }
}

/** Whether two Skills list scopes select the same global, parked, all, or project rows. */
function sameSkillListScope(
  left: SkillListFilter["scope"],
  right: SkillListFilter["scope"],
): boolean {
  if (isProjectScope(left)) return isProjectScope(right) && left.project === right.project;
  return left === right;
}

type StoreGet = () => AppState;
type StoreSet = (partial: Partial<AppState>) => void;

/** Runs one back/forward step. The step is computed when it runs, not when it is requested,
 * because a dirty skill page defers it until the user confirms the discard dialog. */
function navigateHistory(
  get: StoreGet,
  set: StoreSet,
  move: (
    history: NavHistory,
    current: ActiveView,
    exists: (view: ActiveView) => boolean,
    defaults?: DefaultDeploymentPaths | null,
  ) => NavStep | null,
): void {
  const plan = () => {
    const { activeView, navHistory, knownSkillNames } = get();
    const exists = (view: ActiveView) =>
      view.kind !== "skill" || knownSkillNames === null || knownSkillNames.has(view.name);
    return move(navHistory, activeView, exists, historyDefaults(get()));
  };
  // Nothing valid to go to: leave the page alone, without a discard prompt for a no-op.
  if (!plan()) return;
  const run = () => {
    const result = plan();
    if (!result) return;
    const left = get().activeView;
    set({
      activeView: result.view,
      navHistory: result.history,
      selectedSkillPaths: new Set(),
      rowActs: unfinishedActs(get().rowActs),
      // Leaving a skill page for a list restores that list's row cursor, as Escape does.
      lastClosedSkillName: left.kind === "skill" && result.view.kind !== "skill" ? left.name : null,
    });
  };
  if (get().leaveGuard?.(run)) return;
  run();
}

/** Default copy per skill for history dedupe: the snapshot default, except the pinned copy for the
 * skill whose page is pinned. */
function historyDefaults(state: AppState): DefaultDeploymentPaths | null {
  const { pinnedDeployment, defaultDeploymentPaths } = state;
  if (!pinnedDeployment.skillName || !pinnedDeployment.path) return defaultDeploymentPaths;
  return new Map(defaultDeploymentPaths).set(pinnedDeployment.skillName, pinnedDeployment.path);
}

/** Cleans up the previous `watchSystemTheme` listener - re-set on every `setTheme` call, so only one is ever live. */
let systemThemeCleanup: (() => void) | null = null;

const initialTheme = loadStoredTheme();

// ============================================================================
// Store Creation
// ============================================================================

export const useAppStore = create<AppState>((set, get) => ({
  harnessDetection: { report: null, choice: null, error: null, saving: false },
  setHarnessDetection: (update) =>
    set((state) => ({ harnessDetection: { ...state.harnessDetection, ...update } })),
  addToast,
  ...skillCommands,
  telemetryRevision: 0,
  telemetryChanged: () => set((state) => ({ telemetryRevision: state.telemetryRevision + 1 })),

  activeView: { kind: "home" },
  // Leaving the list (a view change or opening a skill) ends selection mode,
  // so a later return to Skills never lands in a half-finished selection.
  setActiveView: (view) =>
    set((state) => ({
      activeView: view,
      navHistory: recordNavigation(
        state.navHistory,
        state.activeView,
        view,
        historyDefaults(state),
      ),
      selectedSkillPaths: new Set(),
      rowActs: unfinishedActs(state.rowActs),
      lastClosedSkillName: null,
    })),
  openSkill: (name, deploymentPath, intent, origin) => {
    const current = get().activeView;
    const from = origin ?? (current.kind === "skill" ? current.from : current);
    const next: ActiveView = { kind: "skill", name, deploymentPath, from, intent };
    set((state) => ({
      activeView: next,
      navHistory: recordNavigation(
        state.navHistory,
        state.activeView,
        next,
        historyDefaults(state),
      ),
      selectedSkillPaths: new Set(),
      rowActs: unfinishedActs(state.rowActs),
      // A fresh open resolves the default copy again; only back/forward keep the pin.
      pinnedDeployment: { skillName: undefined, path: undefined },
    }));
  },
  closeSkill: () => {
    const current = get().activeView;
    if (current.kind === "skill") {
      set((state) => ({
        activeView: current.from,
        navHistory: recordNavigation(
          state.navHistory,
          current,
          current.from,
          historyDefaults(state),
        ),
        rowActs: unfinishedActs(state.rowActs),
        lastClosedSkillName: current.name,
      }));
    }
  },
  lastClosedSkillName: null,
  clearSkillIntent: () => {
    const current = get().activeView;
    if (current.kind === "skill" && current.intent !== undefined) {
      set({ activeView: { ...current, intent: undefined } });
    }
  },

  navHistory: EMPTY_NAV_HISTORY,
  knownSkillNames: null,
  defaultDeploymentPaths: null,
  pinnedDeployment: { skillName: undefined, path: undefined },
  setPinnedDeployment: (pinned) => set({ pinnedDeployment: pinned }),
  setKnownSkillNames: (names, defaultPaths = null) =>
    set({ knownSkillNames: names, defaultDeploymentPaths: defaultPaths }),
  leaveGuard: null,
  setLeaveGuard: (guard) => set({ leaveGuard: guard }),
  goBack: () => navigateHistory(get, set, stepBack),
  goForward: () => navigateHistory(get, set, stepForward),

  skillListFilter: defaultSkillListFilter(),
  setSkillListFilter: (patch) =>
    set((state) => {
      const skillListFilter = { ...state.skillListFilter, ...patch };
      return sameSkillListScope(state.skillListFilter.scope, skillListFilter.scope)
        ? { skillListFilter }
        : { skillListFilter, selectedSkillPaths: new Set() };
    }),
  replaceSkillListFilter: (patch) =>
    set((state) => {
      const skillListFilter = { ...defaultSkillListFilter(), ...patch };
      return sameSkillListScope(state.skillListFilter.scope, skillListFilter.scope)
        ? { skillListFilter }
        : { skillListFilter, selectedSkillPaths: new Set() };
    }),
  resetSkillListFilter: () =>
    set((state) => {
      const skillListFilter = defaultSkillListFilter();
      return sameSkillListScope(state.skillListFilter.scope, skillListFilter.scope)
        ? { skillListFilter }
        : { skillListFilter, selectedSkillPaths: new Set() };
    }),

  skillSearchFocusRequest: 0,
  requestSkillSearchFocus: () =>
    set((state) => ({ skillSearchFocusRequest: state.skillSearchFocusRequest + 1 })),

  showCoverage: false,
  setShowCoverage: (show) => set({ showCoverage: show }),

  userAddedProjects: [],
  excludedProjects: [],

  setTrackedProjects: (projects) =>
    set({
      // A `*` pattern isn't a folder itself - the folders it matches already come through
      // `snapshot.projects`, so it would only show up as a bogus install target here.
      userAddedProjects: projects.added.filter((path) => !isProjectPattern(path)),
      excludedProjects: projects.excluded,
    }),

  usageWindow: loadUsageWindow(),
  setUsageWindow: (window) => {
    try {
      localStorage.setItem(USAGE_WINDOW_STORAGE_KEY, window);
    } catch {
      // Storage can be unavailable (quota, private mode); the window is only a convenience.
    }
    set({ usageWindow: window });
  },

  activityFilter: ALL_ACTIVITY,
  setActivityFilter: (filter) => set({ activityFilter: filter }),
  activityDay: null,
  setActivityDay: (dayKey) => set({ activityDay: dayKey }),

  theme: initialTheme,
  resolvedTheme: resolveTheme(initialTheme, systemPrefersDark()),
  setTheme: (theme) => {
    try {
      localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // Storage can be unavailable (quota, private mode); the choice is only a convenience.
    }
    systemThemeCleanup?.();
    systemThemeCleanup = null;
    const resolved = resolveTheme(theme, systemPrefersDark());
    stampTheme(resolved);
    set({ theme, resolvedTheme: resolved });
    if (theme === "system") {
      systemThemeCleanup = watchSystemTheme((prefersDark) => {
        const nowResolved: ResolvedTheme = prefersDark ? "dark" : "light";
        stampTheme(nowResolved);
        set({ resolvedTheme: nowResolved });
      });
    }
  },

  checkSkillUpdates: checkSkillUpdatesNow,

  listPacks: (remote) => withCommandMessage(packList(remote)),
  listingReports: {},
  openListingSetting: (...args) => withCommandMessage(openListingSetting(...args)),
  saveListingSetting: async (...args) => {
    await withCommandMessage(saveListingSetting(...args));
    // All project scopes inherit global client settings. A read queued before
    // Save may also have computed its result using the old configuration.
    listingGeneration++;
    set({ listingReports: {}, sessionsReports: {} });
  },
  readListing: (request) => withCommandMessage(skillListing(request)),
  refreshListing: (request) => {
    const key = listingReportKey(request);
    const generation = listingGeneration;
    refreshReport(
      `listing:${key}`,
      get().listingReports[key],
      () => get().readListing(request),
      (entry) => {
        if (generation === listingGeneration)
          set((state) => ({ listingReports: { ...state.listingReports, [key]: entry } }));
      },
      () => get().refreshListing(request),
    );
  },
  usageCompare: undefined,
  refreshUsageCompare: (evidence = nextUsageEvidence) => {
    nextUsageEvidence = evidence;
    const requestedAt = Date.now();
    refreshReport(
      "usage-compare",
      get().usageCompare,
      () => withCommandMessage(skillUsageCompare()),
      // Bind the advice to the evidence at request time, including during a retry.
      (entry) =>
        set({
          usageCompare: {
            ...entry,
            data: entry.error ? undefined : entry.data,
            evidence,
            requestedAt,
          },
        }),
      () => get().refreshUsageCompare(nextUsageEvidence),
    );
  },
  sessionsReports: {},
  readEvalScores: (name, path) => withCommandMessage(skillEvalScores(name, path)),
  readSessionActions: (harness, request) => withCommandMessage(sessionActions(harness, request)),
  readSkillSessions: (request) => withCommandMessage(skillSessions(request)),
  refreshSkillSessions: (request) => {
    const key = sessionsReportKey(request);
    const generation = listingGeneration;
    refreshReport(
      `sessions:${key}`,
      get().sessionsReports[key],
      () => get().readSkillSessions(request),
      (entry) => {
        if (generation === listingGeneration)
          set((state) => ({ sessionsReports: { ...state.sessionsReports, [key]: entry } }));
      },
      () => get().refreshSkillSessions(request),
    );
  },
  runPackAction: (intent, dryRun) =>
    withCommandMessage(packActionCall(intent, dryRun, shownAgentIds(get().harnessDetection))),
  exportPack: (request) => withCommandMessage(packExport(request)),

  checkPastedSkill: (draft) => withCommandMessage(checkPastedSkill(draft)),
  createPastedSkill: (draft) =>
    withCommandMessage(
      getAddMethodDefaults(null).then((defaults) =>
        createPastedSkill({
          draft,
          agents: defaultSharedInstallAgents(
            defaults.installed_harnesses,
            shownAgentIds(get().harnessDetection),
          ),
          link_mode: "link",
        }),
      ),
    ),

  addSkillSheet: { open: false },
  openAddSkillSheet: (prefill) => set({ addSkillSheet: { open: true, prefill } }),
  closeAddSkillSheet: () => set({ addSkillSheet: { open: false } }),

  commandPaletteOpen: false,
  setCommandPaletteOpen: (open) => set({ commandPaletteOpen: open }),

  selectedSkillPaths: new Set<string>(),
  toggleSkillSelection: (path) => {
    const next = new Set(get().selectedSkillPaths);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    set({ selectedSkillPaths: next });
  },
  clearSkillSelection: () => set({ selectedSkillPaths: new Set() }),
  selectSkills: (paths) => set({ selectedSkillPaths: new Set(paths) }),

  rowActs: new Map(),
  holdSkills: (names, act = null) => {
    const { rowActs } = get();
    const free = names.filter((name) => !isRunningAct(rowActs.get(name)));
    const next = new Map(rowActs);
    for (const name of free) next.set(name, act);
    set({ rowActs: next });
    return free;
  },
  settleSkills: (names, verb) => {
    const next = new Map(get().rowActs);
    for (const name of names) if (next.has(name)) next.set(name, verb);
    set({ rowActs: next });
  },
  releaseSkills: (names) => {
    const next = new Map(get().rowActs);
    for (const name of names) next.delete(name);
    set({ rowActs: next });
  },
  clearRowActs: () => {
    const rowActs = unfinishedActs(get().rowActs);
    if (rowActs !== get().rowActs) set({ rowActs });
  },
  forgetRemovedSkills: () => {
    const rowActs = actsAfterScan(get().rowActs);
    if (rowActs !== get().rowActs) set({ rowActs });
  },
}));

/** Enter Skills from either navigation surface, leaving Parked or a Home review. */
export function openSkills() {
  const { activeView, skillListFilter, resetSkillListFilter, setActiveView } =
    useAppStore.getState();
  const origin = activeView.kind === "skill" ? activeView.from : activeView;
  if (
    skillListFilter.scope === "parked" ||
    (skillListFilter.usage === "unused-30d" && origin.kind === "skills" && origin.review)
  )
    resetSkillListFilter();
  setActiveView({ kind: "skills" });
}

// Wires the live OS-follow listener when the stored preference is "system".
// main.tsx's pre-paint stamp already painted the initial frame, so this
// `setTheme` call re-stamps the same value (a no-op) - it exists only to
// start the listener.
useAppStore.getState().setTheme(useAppStore.getState().theme);
