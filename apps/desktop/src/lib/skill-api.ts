// ============================================================================
// Skill Studio - skill-api
// Tauri IPC communication for skills.sh integration
// ============================================================================

import { invoke } from "@tauri-apps/api/core";
import type { InvokeArgs } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  invokeErrorMessage,
  normalizeCommandError,
  SkillCommandError,
} from "./skill-command-error";
import { recordIpcCall } from "./perf-marks";
import { syncWebviewTelemetry, withIpcSpan } from "./webview-telemetry";
import { isUpdateAllRunning, plainBusyMessage } from "./skill-busy-message";
import type {
  AddMethodDefaults,
  AddSkillOperationEvent,
  AddSkillRequest,
  CreatePastedSkillRequest,
  PastedSkillCheck,
  PastedSkillDraft,
  AddSkillResult,
  AddSkillsRequest,
  AgentId,
  AppVersion,
  BulkTargetResult,
  DiscoverySourceSetting,
  EditorChoices,
  ServedCatalog,
  FixSkillOutcome,
  ForkRecord,
  FrontmatterRepairApplyMode,
  FrontmatterRepairKind,
  FrontmatterRepairPreview,
  InvocationConflictChoice,
  ListingReport,
  ListingRequest,
  UsageAnswer,
  SkillSessionsReport,
  EvalScore,
  SessionActionReport,
  SkillSessionsRequest,
  LocalEditsDto,
  ExpectedFolder,
  PackActionReport,
  PackAddRequest,
  PackExportReport,
  PackExportRequest,
  PackRemoveRequest,
  PackRestoreRequest,
  PackSwitchSourceRequest,
  PackReport,
  PackUpdateRequest,
  ParkCheck,
  ParkOutcome,
  GithubSkillListing,
  InstalledSkill,
  HarnessReport,
  HarnessesChoice,
  LifecycleTarget,
  InvocationPolicy,
  InvocationTarget,
  PaginatedSkillsResponse,
  ProjectFolder,
  PullResult,
  RequirementCheck,
  RemoveOutcome,
  SkillDetails,
  InstallCount,
  InstallCountKey,
  SkillEvent,
  SkillSnapshot,
  BackgroundStatus,
  SplitCopy,
  SplitOutcome,
  AgentOffCheck,
  AgentOffOutcome,
  AgentOnOutcome,
  RestoreOutcome,
  TrackedProjects,
  UnparkOutcome,
  UpdateAllOutcome,
  UpdateAllProgress,
  UpdateOutcome,
  UpdateStatus,
} from "@skill-studio/lib";

let ipcCallSeq = 0;

/** Every wrapper below routes through this instead of calling `invoke` directly, so every IPC
 * round trip gets one "ipc:<command>" `performance` measure - the overlay's source, and visible in
 * devtools' Performance panel too. The mark name carries a counter so concurrent calls to the same
 * command don't clobber each other's mark.
 *
 * Tauri rejects a failed command with the Rust `Result::Err` string directly, not an `Error` - a
 * catch site's `err instanceof Error ? err.message : "Unknown error"` would discard it. Wrapping
 * a non-`Error` rejection here, once, means every existing catch site across the app shows the
 * real backend text without a per-site edit.
 *
 * While WebView telemetry is on, each call is also an `ipc` span whose `sentry-trace` header the
 * Rust command root continues. */
function callCommand<T>(command: string, args?: InvokeArgs): Promise<T> {
  const startMark = `ipc:${command}:${ipcCallSeq++}`;
  performance.mark(startMark);
  const finish = (resolved: boolean) => {
    const measure = performance.measure(`ipc:${command}`, startMark);
    recordIpcCall(command, measure.duration, resolved);
    performance.clearMarks(startMark);
    performance.clearMeasures(`ipc:${command}`);
  };
  return withIpcSpan(command, (headers) =>
    invoke<T>(command, args, headers ? { headers } : undefined),
  ).then(
    (result) => {
      finish(true);
      return result;
    },
    (cause: unknown) => {
      finish(false);
      const error = normalizeCommandError(cause);
      // The batch's own refusal is not caused by the batch, so it never gets the Update all wording.
      error.message = plainBusyMessage(
        error.message,
        command !== "update_all_skills" && isUpdateAllRunning(),
      );
      throw error;
    },
  );
}

export async function previewSkillFrontmatterRepair(
  target: LifecycleTarget,
  kind: FrontmatterRepairKind = "colon-scalar",
  choice: InvocationConflictChoice | null = null,
): Promise<FrontmatterRepairPreview> {
  return callCommand("preview_skill_frontmatter_repair", { target, kind, choice });
}

export async function applySkillFrontmatterRepair(
  target: LifecycleTarget,
  preview: FrontmatterRepairPreview,
  mode: FrontmatterRepairApplyMode,
): Promise<void> {
  return callCommand("apply_skill_frontmatter_repair", {
    request: {
      target,
      proposal_id: preview.proposal_id,
      expected_content_fingerprint: preview.expected_content_fingerprint,
      mode,
      kind: preview.kind,
      choice: preview.choice,
    },
  });
}

/** Runs the same doctor invariants the CLI's `fix` subcommand and the MCP
 * server's `fix` tool run, for one skill by name, so all three surfaces
 * leave the same disk state. A conflict is never merged: `outcome.conflicts`
 * names both paths for the caller to open side by side. */
export async function fixSkill(skill: string): Promise<FixSkillOutcome> {
  return callCommand("fix_skill", { skill });
}

/** Opens a conflict's two differing paths side by side in the user's chosen
 * editor. Writes nothing to either path. */
export async function openConflictPaths(paths: string[]): Promise<void> {
  return callCommand("open_conflict_paths", { paths });
}

// ============================================================================
// Search API
// ============================================================================

/**
 * Search for skills on skills.sh. The v1 search endpoint has no pagination -
 * it returns up to `limit` results in one shot.
 */
export async function searchSkills(
  query: string,
  limit?: number,
): Promise<PaginatedSkillsResponse> {
  return callCommand("search_skills", { query, limit });
}

/**
 * Get popular skills (sorted by install count), `page` 0-indexed.
 */
export async function getPopularSkills(
  page?: number,
  perPage?: number,
): Promise<PaginatedSkillsResponse> {
  return callCommand("get_popular_skills", { page, perPage });
}

/**
 * Get skill details, including the skill's SKILL.md/AGENTS.md body, from
 * skills.sh. `skillId` is the catalog's `owner/repo/slug` or `domain/slug` id.
 */
export async function getSkillDetails(skillId: string): Promise<SkillDetails> {
  return callCommand("get_skill_details", { skillId });
}

/**
 * skills.sh install counts for installed skills-sh skills. The backend caches
 * them for 24 h and fetches the misses at a throttled pace, so a long `keys`
 * list is safe; `installs` is null when the count is unknown or offline.
 */
export async function getInstallCounts(keys: InstallCountKey[]): Promise<InstallCount[]> {
  return callCommand("get_install_counts", { keys });
}

// ============================================================================
// Installed Skills API
// ============================================================================

/**
 * Get all installed skills, merged from a directory scan of the four
 * first-class agents (Claude Code, Codex, OpenCode, pi) and the lock file,
 * over the tracked project list already saved in
 * `~/.agents/skill-studio.json` - the same list `getTrackedProjects` reads.
 */
export async function getInstalledSkills(): Promise<InstalledSkill[]> {
  return callCommand("get_installed_skills");
}

/**
 * The saved project list from `~/.agents/skill-studio.json`'s `projects`
 * key - the same list the CLI and the MCP server scan against.
 */
export async function getTrackedProjects(): Promise<TrackedProjects> {
  return callCommand("get_tracked_projects");
}

/**
 * Add project paths the caller cares about (e.g. one the user just opened)
 * to the saved list, un-excluding any of them that were previously stopped.
 * Returns the updated list, already persisted; listen for `onSkillSnapshot`
 * to see the rebuilt skill scan that follows.
 */
export async function registerSkillProjects(paths: string[]): Promise<TrackedProjects> {
  return callCommand("register_skill_projects", { paths });
}

/**
 * Move a project path (e.g. one the user "Stop tracking"-ed) from added to
 * excluded in the saved list, so future scans skip it even if discovery
 * would otherwise find it again. Returns the updated list, already
 * persisted; listen for `onSkillSnapshot` to see the rebuilt skill scan
 * that follows.
 */
export async function unregisterSkillProject(path: string): Promise<TrackedProjects> {
  return callCommand("unregister_skill_project", { path });
}

/**
 * Remove a folder the user added by hand from the saved list, recording no
 * exclusion - unlike `unregisterSkillProject`, discovery can offer the
 * folder again later. Returns the updated list, already persisted; listen
 * for `onSkillSnapshot` to see the rebuilt skill scan that follows.
 */
export async function removeSkillProject(path: string): Promise<TrackedProjects> {
  return callCommand("remove_skill_project", { path });
}

/**
 * The saved per-harness discovery switches, in display order - see the
 * Settings "Project folders" card.
 */
export async function getDiscoverySources(): Promise<DiscoverySourceSetting[]> {
  return callCommand("get_discovery_sources");
}

/**
 * Switch one discovery harness's history search on or off. Returns the
 * updated switches, already persisted; listen for `onSkillSnapshot` to see
 * the rebuilt skill scan that follows.
 */
export async function setDiscoverySource(
  harness: string,
  enabled: boolean,
): Promise<DiscoverySourceSetting[]> {
  return callCommand("set_discovery_source", { harness, enabled });
}

// ============================================================================
// First-run harness detection (unit 3.2)
// ============================================================================

/**
 * Detects, per first-class harness, whether it exists on this machine -
 * executable, version, install method, configured, used. Runs off the UI
 * thread (`spawn_blocking`, see `harness_first_run.rs`).
 */
export async function detectHarnesses(): Promise<HarnessReport> {
  return callCommand("detect_harnesses");
}

/**
 * What Skill Studio needs on this Mac (Node.js, Git, the GitHub CLI,
 * network access), each with how to fix it. Runs off the UI thread.
 */
export async function checkRequirements(): Promise<RequirementCheck[]> {
  return callCommand("check_requirements");
}

/**
 * The first-run screen's saved choice, or `null` when the screen has never
 * been completed - the signal to show it on this launch.
 */
export async function getHarnessesChoice(): Promise<HarnessesChoice | null> {
  return callCommand("get_harnesses_choice");
}

export async function setHarnessEnabled(id: string, enabled: boolean): Promise<HarnessesChoice> {
  return callCommand("set_harness_enabled", { id, enabled });
}

export function listServedSkills(url: string): Promise<ServedCatalog> {
  return callCommand("list_served_skills", { url });
}

/** Which agents have the Skill Studio MCP server, by agent id. */
export interface McpConnectionsReport {
  /** Those whose user-level config declares it. */
  connected: string[];
  /** Those of them where only the terminal command has it, not the app. */
  terminal_only: string[];
  /** Those that get it through an install dialog in their app, so they need no CLI on PATH. */
  opens_app: string[];
}

export async function getMcpConnections(): Promise<McpConnectionsReport> {
  return callCommand("get_mcp_connections");
}

/** Adds the Skill Studio MCP server through the agent's own `mcp add`, or changes only the command of an entry that is there. */
export async function connectMcp(harness: string): Promise<void> {
  await callCommand("connect_mcp", { harness });
}

/**
 * Saves the first-run screen's choice so the next launch skips it, along
 * with the same screen's telemetry switch. When `telemetryTouched` is false,
 * the backend keeps any newer saved choice under its write lock.
 */
export async function saveHarnessesChoice(
  choice: HarnessesChoice,
  telemetryEnabled: boolean,
  telemetryTouched: boolean,
): Promise<void> {
  await callCommand("save_harnesses_choice", {
    choice,
    telemetryEnabled,
    telemetryTouched,
  });
  await syncWebviewTelemetry();
}

/**
 * Every project folder discovery found or the user added by hand, labelled
 * by source, for the Settings "Project folders" card. A harness-history
 * scan runs on every call, so this is not cheap - callers should refetch on
 * a meaningful change, not on every render.
 */
export async function listProjectFolders(): Promise<ProjectFolder[]> {
  return callCommand("list_project_folders");
}

/**
 * One-shot migration of the desktop's old localStorage project lists into
 * the saved `~/.agents/skill-studio.json` list: `added` is registered,
 * `excluded` is un-registered. Callers should clear the localStorage
 * entries only after this resolves.
 */
export async function importTrackedProjects(
  added: string[],
  excluded: string[],
): Promise<TrackedProjects> {
  return callCommand("import_tracked_projects", { added, excluded });
}

/**
 * Remove one deployment through `skill_studio_core::ops::remove` (unit
 * 3.9b): quarantines a Copy/Fork folder (see `quarantine_path`) or shells
 * out for Dotagents/SkillsSh. Rejects on failure.
 */
export async function removeSkill(target: LifecycleTarget): Promise<RemoveOutcome> {
  return callCommand("remove_skill", { target });
}

/**
 * `removeSkill` for many targets in one call, with one `npx skills remove` per scope and one list
 * refresh. One result per target, in order: `error` is `null` when it was removed, and `event_id`
 * is the Activity event an Undo reverses.
 */
export async function removeSkills(targets: LifecycleTarget[]): Promise<BulkTargetResult[]> {
  return callCommand("remove_skills", { targets });
}

type DesktopUpdateOutcome = (UpdateOutcome & { already_current?: boolean }) | { updated: string[] };

/**
 * Update one lifecycle owner. `approvedFolders` are the folders the edit check before this update
 * reported (`recordCheckedFolders`): the backend refuses a folder that is not among them or that
 * changed since. A changed pin counts as an update even when the files match.
 */
export async function updateSkill(
  target: LifecycleTarget,
  approvedFolders: ExpectedFolder[],
  allowReportedSource = false,
): Promise<{ success: true; outcome: DesktopUpdateOutcome; alreadyCurrent: boolean }> {
  const outcome = await callCommand<DesktopUpdateOutcome>("update_skill", {
    target,
    approvedFolders,
    allowReportedSource,
  });
  return {
    success: true,
    outcome,
    alreadyCurrent:
      "updated" in outcome
        ? outcome.updated.length === 0
        : (outcome.already_current ?? outcome.tree_hash_before === outcome.tree_hash_after),
  };
}

/**
 * Update every given owner in one backend call
 * (`skill_studio_core::ops::update_all`, one `spawn_blocking` task for the
 * whole batch) - one IPC round trip for the whole batch instead of one
 * `updateSkill` call per owner. The Skills selection's Update uses this
 * for every non-fork owner target; forks still pull upstream one at a time
 * through `pullForkUpstream`, since that CLI call has no batched form.
 */
async function updateAllSkills(
  targets: LifecycleTarget[],
  approvedFolders: ExpectedFolder[],
  batchId?: string,
): Promise<UpdateAllOutcome> {
  return callCommand("update_all_skills", { targets, approvedFolders, batchId });
}

/** Asks the "Update all" batch named `batchId` to stop after the skill it is on, even before it starts. */
export async function cancelUpdateAll(batchId: string): Promise<void> {
  return callCommand("cancel_update_all", { batchId });
}

/** Event name each finished "Update all" target is reported on. */
const UPDATE_ALL_PROGRESS_EVENT = "skills://update-all-progress";

/**
 * `updateAllSkills` that reports each finished target (updated or refused)
 * to `onProgress` while the batch runs. `approvedFolders` as for `updateSkill`.
 */
export async function updateAllSkillsWithProgress(
  targets: LifecycleTarget[],
  approvedFolders: ExpectedFolder[],
  onProgress: (progress: UpdateAllProgress) => void,
  batchId?: string,
): Promise<UpdateAllOutcome> {
  const unlisten = await listen<UpdateAllProgress>(UPDATE_ALL_PROGRESS_EVENT, (event) => {
    onProgress(event.payload);
  });
  try {
    return await updateAllSkills(targets, approvedFolders, batchId);
  } finally {
    unlisten();
  }
}

/**
 * Read up to 2 MiB of an installed skill's SKILL.md straight off disk.
 */
export async function readInstalledSkillMd(path: string): Promise<string> {
  return callCommand("read_installed_skill_md", { path });
}

/**
 * Overwrites an installed skill's `SKILL.md` only when its current content
 * matches `expectedContent`. Audit proposal Apply and the inline editor use
 * this compare-and-swap so a save made elsewhere can't be silently clobbered.
 */
export async function writeInstalledSkillMdIfUnchanged(
  path: string,
  expectedContent: string,
  content: string,
): Promise<void> {
  return callCommand("write_installed_skill_md_if_unchanged", { path, expectedContent, content });
}

/**
 * Reveal a skill's folder in Finder, or open it in the user's default editor.
 */
export async function openSkillPath(path: string, mode: "reveal" | "editor"): Promise<void> {
  return callCommand("open_skill_path", { path, mode });
}

/** The editor card's state: installed/saved apps, the `$EDITOR` row, and the current choice. */
export async function getEditorChoices(): Promise<EditorChoices> {
  return callCommand("get_editor_choices");
}

/** `null` restores the system default. A value that isn't usable is refused. */
export async function setPreferredEditor(value: string | null): Promise<void> {
  return callCommand("set_preferred_editor", { appName: value });
}

/** Reads the telemetry switch (crash reports, timings, WebView errors and screen timings) from the registry. */
export async function getTelemetryEnabled(): Promise<boolean> {
  return callCommand("get_telemetry_enabled");
}

/** Whether to tell this person that telemetry now includes usage counts. */
export async function usageNoticeDue(): Promise<boolean> {
  return callCommand("usage_notice_due");
}

/** Remembers that this person has seen the notice about usage counts. */
export async function saveUsageNoticeShown(): Promise<void> {
  return callCommand("save_usage_notice_shown");
}

/** Whether this build can deliver a message from Settings. */
export async function feedbackAvailable(): Promise<boolean> {
  return callCommand("feedback_available");
}

/** Send just the message the person wrote, without changing telemetry. */
export async function sendFeedback(message: string): Promise<string> {
  return callCommand("send_feedback", { message });
}

/** The saved telemetry choice, or `null` when the user has not chosen yet. */
export async function getSavedTelemetryChoice(): Promise<boolean | null> {
  return callCommand("get_saved_telemetry_choice");
}

/** Saves the telemetry switch; takes effect without a restart - see the Rust `telemetry_commands`. */
export async function setTelemetryEnabled(enabled: boolean): Promise<boolean> {
  const saved = await callCommand<boolean>("set_telemetry_enabled", { enabled });
  await syncWebviewTelemetry();
  return saved;
}

// ============================================================================
// Fork / Pull upstream / Un-fork API
// ============================================================================

/**
 * Detach a dotagents- or skills.sh-managed skill from its ledger so local
 * edits survive `sync`/`update`. The target must resolve to the Universal
 * deployment or its Claude Code link. Refused for a manual/plugin skill or a
 * dotagents wildcard entry.
 */
export async function forkSkill(target: LifecycleTarget): Promise<ForkRecord> {
  return callCommand("fork_skill", { target });
}

/**
 * Diff a forked skill's snapshot against its current on-disk copy and a
 * freshly fetched upstream copy, merging line by line; an overlap waits in a draft
 * into any file both sides changed and opening it in the editor, then
 * advance the snapshot to the new upstream commit.
 */
export async function pullForkUpstream(
  target: LifecycleTarget,
  allowReportedSource = false,
): Promise<PullResult> {
  return callCommand("pull_fork_upstream", { target, allowReportedSource });
}

/**
 * Discard a forked skill's local edits and reinstall it from its recorded
 * origin. Callers should confirm with the user first - this runs immediately.
 */
export async function unforkSkill(target: LifecycleTarget): Promise<void> {
  return callCommand("unfork_skill", { target });
}

// ============================================================================
// Add Skill API
// ============================================================================

/**
 * Submit the Add-skill sheet: installs `request.source` via `request.method`,
 * applying the Claude Code shared-folder symlink rule for `dotagents`/`copy`.
 * Kept for Skill Store / repair callers; the Add-skill sheet uses operations.
 */
export async function addSkill(request: AddSkillRequest): Promise<AddSkillResult> {
  return callCommand("add_skill", { request });
}

/** Build the SKILL.md a pasted draft becomes and validate it. Writes nothing. */
export async function checkPastedSkill(draft: PastedSkillDraft): Promise<PastedSkillCheck> {
  return callCommand("check_pasted_skill", { draft });
}

/** Write a pasted draft as a new Global Universal skill. Refuses an existing skill folder. */
export async function createPastedSkill(
  request: CreatePastedSkillRequest,
): Promise<AddSkillResult> {
  return callCommand("create_pasted_skill", { request });
}

/** Event name every background Add Skill status is emitted on. */
const ADD_SKILL_OPERATION_EVENT = "skills://add-skill-operation";

/**
 * Schedule a single-skill add. Returns the queued event before `npx` or
 * network work. Generate `operationId` and subscribe before calling.
 */
export async function startAddSkillOperation(
  operationId: string,
  request: AddSkillRequest,
): Promise<AddSkillOperationEvent> {
  return callCommand("start_add_skill_operation", { operationId, request });
}

/**
 * Schedule a batch add. Returns the queued event immediately.
 */
export async function startAddSkillsOperation(
  operationId: string,
  request: AddSkillsRequest,
): Promise<AddSkillOperationEvent> {
  return callCommand("start_add_skills_operation", { operationId, request });
}

/** Catch-up read after subscribe or remount. */
export async function getAddSkillOperation(operationId: string): Promise<AddSkillOperationEvent> {
  return callCommand("get_add_skill_operation", { operationId });
}

/** Request cancel. The worker still reports completed if mutation finished. */
export async function cancelAddSkillOperation(
  operationId: string,
): Promise<AddSkillOperationEvent> {
  return callCommand("cancel_add_skill_operation", { operationId });
}

/**
 * Trust this operation's repository identity and retry the same request.
 * Rejects a mismatched or replayed confirmation.
 */
export async function confirmAddSkillTrust(
  operationId: string,
  retryOperationId: string,
  identity: string,
): Promise<AddSkillOperationEvent> {
  return callCommand("confirm_add_skill_trust", { operationId, retryOperationId, identity });
}

/** Subscribe to background Add Skill status events. */
export function onAddSkillOperation(
  cb: (event: AddSkillOperationEvent) => void,
): Promise<() => void> {
  return listen<AddSkillOperationEvent>(ADD_SKILL_OPERATION_EVENT, (event) => {
    cb(event.payload);
  });
}

/**
 * Which skill folders a GitHub repo (or `path` within it) contains, so the
 * Add-skill sheet can install one skill or offer a picker. Results are
 * cached per repo and ref in the backend; `refresh` bypasses that cache.
 */
export async function listGithubSkills(
  repo: string,
  path?: string,
  gitRef?: string,
  refresh?: boolean,
): Promise<GithubSkillListing> {
  return callCommand("list_github_skills", { repo, path, gitRef, refresh });
}

/**
 * Whether dotagents can run, whether skills.sh has been used before, and
 * which first-class agents are installed - fetched when an install form opens
 * and again when its scope changes. `projectPath` picks the scope whose
 * `.claude/skills` link `claude_reads_shared_folder` describes; `null` is global.
 */
export async function getAddMethodDefaults(
  projectPath: string | null = null,
): Promise<AddMethodDefaults> {
  return callCommand("get_add_method_defaults", { projectPath });
}

// ============================================================================
// Park / Per-harness disable / Invocation policy API
// ============================================================================

/**
 * Every installed pack: one source that ships skills. `remote` asks each git
 * source for its newest commit, so the report can say which skills are behind
 * and which upstream skills are not installed.
 */
export async function packList(remote: boolean): Promise<PackReport> {
  return callCommand("pack_list", { request: { project_path: null, remote } });
}

/**
 * Which skills each agent lists for the model with a description, with a name
 * only, or not at all. Overrides predict the listing at another budget. Reads only.
 */
export async function skillListing(request: ListingRequest): Promise<ListingReport> {
  return callCommand("skill_listing", { request });
}

export function saveListingSetting(
  key: string,
  projectPath: string | null,
  value: string | null,
  revision: string,
): Promise<void> {
  return callCommand("save_listing_setting", { key, projectPath, value, revision });
}

export async function openListingSetting(key: string, projectPath: string | null): Promise<void> {
  return callCommand("open_listing_setting", { key, projectPath });
}

/** How each agent uses each skill over 30 days, with advice. Reads only. */
export async function skillUsageCompare(): Promise<UsageAnswer> {
  return callCommand("skill_usage_compare");
}

/**
 * For each agent's recent sessions: which skills were listed with a
 * description, by name only, or not at all, which were used, and which were
 * possibly missed. Reads only.
 */
export async function skillSessions(request: SkillSessionsRequest): Promise<SkillSessionsReport> {
  return callCommand("skill_sessions", { request });
}

/** Saved eval scores of a skill, the newest per model. `path` is the copy on screen. */
export function skillEvalScores(name: string, path: string): Promise<EvalScore[]> {
  return callCommand("skill_eval_scores", { name, path });
}

export function sessionActions(
  harness: string,
  request: SkillSessionsRequest,
): Promise<SessionActionReport> {
  return callCommand("session_actions", { harness, request });
}

/**
 * Plan (`dry_run`) or run `npx skills add` for skills of one git pack, through
 * the same core operation as `skill-studio pack add`.
 */
export async function packAdd(request: PackAddRequest): Promise<PackActionReport> {
  return callCommand("pack_add", { request });
}

/**
 * Plan (`dry_run`) or run the update of one pack or of every pack. Plugin and
 * npm packs and skills with local edits come back as skipped steps with a reason.
 */
export async function packRestore(request: PackRestoreRequest): Promise<PackActionReport> {
  return callCommand("pack_restore", { request });
}

export async function packUpdate(request: PackUpdateRequest): Promise<PackActionReport> {
  return callCommand("pack_update", { request });
}

/**
 * Plan (`dry_run`) or run the removal of one pack through its owner tool.
 * Skills with local edits come back as skipped steps.
 */
export async function packRemove(request: PackRemoveRequest): Promise<PackActionReport> {
  return callCommand("pack_remove", { request });
}

/**
 * Plan (`dry_run`) or run the move of one skills.sh pack to another git
 * source, usually the user's fork. The old source becomes the pack's original.
 */
export async function packSwitchSource(
  request: PackSwitchSourceRequest,
): Promise<PackActionReport> {
  return callCommand("pack_switch_source", { request });
}

/**
 * Plan (`dry_run`) or write a new pack folder from installed skills:
 * `skills/<name>/` for each and a README with the install lines. The folder
 * must be new or empty; nothing else is written.
 */
export async function packExport(request: PackExportRequest): Promise<PackExportReport> {
  return callCommand("pack_export", { request });
}

/**
 * Park one real copy: the Universal folder or an agent's own folder, global
 * or in a project. The folder moves under `~/.agents/skills-parked/`, keyed by
 * where it came from, and Unpark returns it there. Refused for a plugin copy,
 * a link, or a copy that is already parked.
 */
export async function parkSkill(target: LifecycleTarget): Promise<ParkOutcome> {
  return callCommand("park_skill", { target });
}

/**
 * Whether git tracks the copy `target` names, so a confirm can warn that
 * parking or removing it shows as deleted files in the repository. Read-only;
 * never a reason to refuse.
 */
export async function parkCheck(target: LifecycleTarget): Promise<ParkCheck> {
  return callCommand("park_check", { target });
}

/**
 * Reverse `parkSkill` for the selected parked copy: it returns to the folder
 * it was parked from, and is refused when a copy already sits there.
 */
export async function unparkSkill(target: LifecycleTarget): Promise<UnparkOutcome> {
  return callCommand("unpark_skill", { target });
}

/**
 * Delete one copy for good (a quarantine backup keeps it undoable from
 * Activity): the parked copy for "Keep live", the live copy for "Keep parked".
 * `keep` is the copy that stays: the core checks it is still there before it
 * deletes. Refused for a plugin copy, a link, or a live copy an installer owns.
 */
export async function discardSkillCopy(
  target: LifecycleTarget,
  keep: LifecycleTarget,
): Promise<void> {
  return callCommand("discard_skill_copy", { target, keep });
}

/**
 * Stop dotagents from installing a parked skill again: runs `dotagents remove -y`
 * for the scope and keeps the parked copy. For a skill parked before Park knew
 * about dotagents, whose `agents.toml` still lists it.
 */
export async function unlistParkedDotagents(target: LifecycleTarget): Promise<void> {
  return callCommand("unlist_parked_dotagents", { target });
}

/**
 * `parkSkill` for many targets in one call. One result per target, in order:
 * `error` is `null` when it parked, so one refused folder never hides the rest.
 */
export async function parkSkills(targets: LifecycleTarget[]): Promise<BulkTargetResult[]> {
  return callCommand("park_skills", { targets });
}

/**
 * Whether an update of each target would replace edits, in the order sent.
 * `checked: false` means Update refuses the target itself. Each verdict lists the folders an update replaces,
 * which Update takes back.
 */
export async function skillLocalEdits(
  targets: LifecycleTarget[],
  allowedOwners?: string[],
): Promise<LocalEditsDto[]> {
  return callCommand("skill_local_edits", { targets, allowedOwners });
}

/** `unparkSkill` for many targets in one call; results as in `parkSkills`. */
export async function unparkSkills(targets: LifecycleTarget[]): Promise<BulkTargetResult[]> {
  return callCommand("unpark_skills", { targets });
}

/**
 * Split one Universal deployment into a real copy per chosen harness, then
 * remove the Universal folder and every per-skill link into it. Harnesses not
 * in `harnesses` lose the skill. Refused for a whole-folder link or a name
 * clash before anything is written; Activity holds the undo.
 */
export async function splitSkill(
  target: LifecycleTarget,
  harnesses: AgentId[],
): Promise<SplitOutcome> {
  return callCommand("split_skill", { target, harnesses });
}

/**
 * The folders `splitSkill` would write for `harnesses` in one scope, with
 * `CODEX_HOME` and the OpenCode config root already applied. Reads no files.
 */
export async function splitSkillTargets(
  skillName: string,
  projectPath: string | null,
  harnesses: AgentId[],
): Promise<SplitCopy[]> {
  return callCommand("split_skill_targets", { skillName, projectPath, harnesses });
}

/**
 * Turn the skill off for one agent that reads the copy `target` names: in the
 * agent's own settings, or by a park of the one copy it reads when that copy is
 * in its own folder and its app ignores the setting. One Activity event holds the
 * undo.
 */
export async function turnOffForAgent(
  target: LifecycleTarget,
  agent: AgentId,
  projectPath?: string,
): Promise<AgentOffOutcome> {
  return callCommand("turn_off_for_agent", { target, agent, projectPath });
}

/** Take out the line in the agent's own settings that turned the skill off. */
export async function turnOnForAgent(
  target: LifecycleTarget,
  agent: AgentId,
  projectPath?: string,
): Promise<AgentOnOutcome> {
  return callCommand("turn_on_for_agent", { target, agent, projectPath });
}

/**
 * What the confirm shows before `turnOffForAgent`: the reason it would
 * refuse (with whether "Off everywhere" is the way out), and the git warning.
 * Writes nothing.
 */
export async function turnOffCheck(
  target: LifecycleTarget,
  agent: AgentId,
  turnOn = false,
  projectPath?: string,
): Promise<AgentOffCheck> {
  return callCommand("turn_off_check", { target, agent, projectPath, turnOn });
}

/**
 * Restore a deployment the old (unit-4.4-removed) move-aside disable left
 * under `.skill-studio-disabled/` - the scanner still reports those rows as
 * `disabled_by: "studio-moved"`. Refused for a target that was not moved
 * aside by Skill Studio.
 */
export async function restoreMovedDeployment(target: LifecycleTarget): Promise<void> {
  return callCommand("restore_moved_deployment", { target });
}

/**
 * Rewrite `disable-model-invocation`/`user-invocable` for many SKILL.md files in one call, with one snapshot
 * reconcile at the end. One result per target, in order; a failing target
 * does not stop the others.
 */
export async function setSkillsInvocation(
  targets: InvocationTarget[],
  policy: InvocationPolicy,
): Promise<BulkTargetResult[]> {
  return callCommand("set_skills_invocation", { targets, policy });
}

/**
 * Enable or disable a Claude Code plugin (`claude plugin enable|disable
 * <id> -s user`), which moves every skill the plugin ships together.
 * Refused for any other harness.
 */
export async function setPluginEnabled(
  pluginId: string,
  harness: string,
  enabled: boolean,
): Promise<void> {
  return callCommand("set_plugin_enabled", { pluginId, harness, enabled });
}

/** What `claude plugin update --json` reported for one install. */
export interface PluginUpdateResult {
  marketplace_refreshed?: boolean;
  /** The CLI's `updateOutcome`: `updated`, `up_to_date`, or another value such as `skipped`. */
  outcome: string;
  /** The CLI's own message or reason for the outcome, when it gave one. */
  message: string | null;
}

/**
 * Update one install of a Claude Code plugin (`claude plugin update <id> -s
 * <scope>`); `scope` and `projectPath` are the install's own. Claude Code
 * applies it to new sessions only. Refused for any other harness. Resolves to the
 * CLI's `updateOutcome` and message: only `updated` and `up_to_date` mean the
 * plugin is current.
 */
export async function updatePlugin(
  pluginId: string,
  harness: string,
  scope: string,
  projectPath: string | null,
  skipMarketplaceRefresh = false,
): Promise<PluginUpdateResult> {
  const request = { pluginId, harness, scope, projectPath };
  if (skipMarketplaceRefresh) Object.assign(request, { skipMarketplaceRefresh: true });
  return callCommand("update_plugin", request);
}

/**
 * Uninstall a Claude Code plugin (`claude plugin uninstall <id> -s user -y`),
 * removing every skill it ships. Refused for any other harness.
 */
export async function uninstallPlugin(pluginId: string, harness: string): Promise<void> {
  return callCommand("uninstall_plugin", { pluginId, harness });
}

// ============================================================================
// Event Store API
// ============================================================================

/**
 * Lists events newest-first, for the Activity view's History section.
 * Defaults to the last 200 events across every skill.
 */
export async function listSkillEvents(
  limit?: number,
  skill?: string,
): Promise<{
  events: SkillEvent[];
  older_folder: string | null;
  older_unreadable: boolean;
}> {
  return callCommand("list_skill_events", { limit, skill });
}

export async function revealSkillBackup(eventId: string): Promise<void> {
  return callCommand("reveal_skill_backup", { eventId });
}

/**
 * Undoes one event. Refused with a drift-guard message naming the drifted
 * path unless `force` is set, in which case the current (drifted) content is
 * itself backed up and restorable before the inverse is applied.
 */
export async function restoreSkillEvent(eventId: string, force: boolean): Promise<RestoreOutcome> {
  return callCommand("restore_skill_event", { eventId, force });
}

/**
 * Undoes many park, unpark or remove events in one call, for a toast's Undo. One result
 * per event, in order: `error` is `null` when it was undone.
 */
export async function restoreSkillEvents(eventIds: string[]): Promise<BulkTargetResult[]> {
  return callCommand("restore_skill_events", { eventIds });
}

/**
 * Converts a harness's whole-dir link to the shared skills root into a real
 * directory of per-skill links, as an explicit, named action - the
 * Locations card's Convert dialog and Home's linked-root repair card. Recorded
 * in Activity and can be undone from there.
 */
export async function materializeHarnessRoot(
  target: LifecycleTarget,
  harness: string,
  root: string,
): Promise<void> {
  return callCommand("materialize_harness_root", { target, harness, root });
}

/** Converts a whole harness root and disables the selected deployment under one durable intent. */
export async function materializeHarnessRootThenDisable(
  target: LifecycleTarget,
  harness: string,
  root: string,
): Promise<void> {
  return callCommand("materialize_harness_root_then_disable", { target, harness, root });
}

/** Replaces one healthy Universal-backed deployment link with a local Copy directory. */
export async function makeSkillIndependentCopy(target: LifecycleTarget): Promise<void> {
  return callCommand("make_skill_independent_copy", { target });
}

/**
 * SkillPage's "Repair this location" entry point for a broken deployment
 * symlink: `"remove"` deletes the dangling link, `"relink"` repoints it at
 * `target` (a healthy deployment path of the same skill). Both are validated
 * against the current snapshot on the Rust side.
 */
export async function repairSkillLink(
  path: string,
  action: "remove" | "relink",
  target?: string,
): Promise<void> {
  return callCommand("repair_skill_link", { path, action, target });
}

// ============================================================================
// Background Refresh API
// ============================================================================

const backgroundTasks = ["listen_for_status", "read_status", "read_counts"] as const;
type BackgroundTask = (typeof backgroundTasks)[number];

function pendingFailureKey(task: BackgroundTask): string {
  return "skill-studio.pending-background-error." + task;
}

const delivering = new Map<BackgroundTask, string>();

async function deliverBackgroundFailure(task: BackgroundTask, message: string): Promise<void> {
  if (delivering.get(task) === message) return;
  delivering.set(task, message);
  try {
    await callCommand<void>("record_webview_background_failure", { task, message });
    const key = pendingFailureKey(task);
    if (localStorage.getItem(key) === message) localStorage.removeItem(key);
  } catch {
    // A later successful native call or a fresh launch can retry the saved entry.
  } finally {
    if (delivering.get(task) === message) delivering.delete(task);
  }
}

/** Keep the last cause per task across restarts until the native log acknowledges it. */
export async function reportBackgroundFailure(task: BackgroundTask, cause: unknown): Promise<void> {
  if (cause instanceof SkillCommandError) return;
  const message = invokeErrorMessage(cause).slice(0, 120);
  try {
    localStorage.setItem(pendingFailureKey(task), message);
  } catch {
    // Native logging can still succeed when WebView storage is full or disabled.
    // eslint-disable-next-line no-console
    console.warn("Could not retain the background diagnostic", task, message);
  }
  await deliverBackgroundFailure(task, message);
}

export async function retryBackgroundFailures(): Promise<void> {
  await Promise.all(
    backgroundTasks.map(async (task) => {
      try {
        const message = localStorage.getItem(pendingFailureKey(task));
        if (message !== null) await deliverBackgroundFailure(task, message);
      } catch {
        // Persistent WebView storage can be disabled.
      }
    }),
  );
}

export async function getBackgroundStatus(): Promise<BackgroundStatus> {
  return callCommand("get_background_status");
}

export function onBackgroundStatus(cb: (status: BackgroundStatus) => void): Promise<() => void> {
  return listen<BackgroundStatus>("skills://background-status", (event) => cb(event.payload));
}

/**
 * Instant read of the background refresh thread's latest snapshot, or
 * `undefined` before the first snapshot has landed.
 */
export async function getSkillSnapshot(): Promise<SkillSnapshot | undefined> {
  return callCommand("get_skill_snapshot");
}

/**
 * Rebuild the snapshot and report any failure after the rebuild finishes.
 */
export async function requestSkillRescan(): Promise<void> {
  return callCommand("request_skill_rescan");
}

/** Rebuild the snapshot now and return it; use after a write that needs its own scan. */
export async function rescanSkillsNow(): Promise<SkillSnapshot> {
  return callCommand("rescan_skills_now");
}

/**
 * Subscribe to `skills://snapshot`, emitted every time the background
 * refresh thread (re)builds the snapshot. Returns an unlisten function.
 */
export function onSkillSnapshot(cb: (snapshot: SkillSnapshot) => void): Promise<() => void> {
  return listen<SkillSnapshot>("skills://snapshot", (event) => {
    cb(event.payload);
  });
}

// ============================================================================
// App Version API
// ============================================================================

/**
 * The running app's version, build commit, and the current version's
 * changelog notes, for Settings' "Version" row and "What's new" panel.
 */
export async function appVersion(): Promise<AppVersion> {
  return callCommand("app_version");
}

// ============================================================================
// In-app Update API (unit 6.2)
// ============================================================================

/**
 * Runs one check-download pass against the GitHub release manifest and
 * returns the resulting state - used by the Settings "Check for updates"
 * button. The launch check and the four-hour background loop run the same
 * pass on the Rust side and report through `onUpdateStatus` instead, since
 * nothing here is awaiting their response.
 */
export async function checkForUpdate(): Promise<UpdateStatus> {
  return callCommand("check_for_update");
}

interface AutomaticUpdates {
  enabled: boolean;
  environmentDisabled: boolean;
}

export function getAutomaticUpdates(): Promise<AutomaticUpdates> {
  return callCommand("get_automatic_updates");
}

export function setAutomaticUpdates(enabled: boolean): Promise<AutomaticUpdates> {
  return callCommand("set_automatic_updates", { enabled });
}

/** Catch-up read for the Settings "Version" card on mount or remount. */
export async function getUpdateStatus(): Promise<UpdateStatus> {
  return callCommand("get_update_status");
}

/**
 * Installs the update a previous check already downloaded and restarts the
 * app. Refused unless a download already reached `ready-to-install` - the
 * "Restart to update" button is the only caller, so this is also the only
 * path that ever installs an update.
 */
export async function installUpdate(): Promise<void> {
  return callCommand("install_update");
}

/**
 * Subscribe to `skills://update-status`, emitted on every state change from
 * the launch check, the four-hour loop, and the manual check - not just the
 * caller's own `checkForUpdate` call. Returns an unlisten function.
 */
export function onUpdateStatus(cb: (status: UpdateStatus) => void): Promise<() => void> {
  return listen<UpdateStatus>("skills://update-status", (event) => {
    cb(event.payload);
  });
}

// ============================================================================
// Data Folder Version API
// ============================================================================

/**
 * The blocking message unit 6.3's startup check set, if the app data
 * folder is newer than this build understands. `null` means the data
 * layer opened normally.
 */
export async function dataFolderStatus(): Promise<string | null> {
  return callCommand("data_folder_status");
}

/**
 * Kept files that hold a save Skill Studio moved aside during a change, so the save is not in
 * the live file. Read once at startup.
 */
export async function keptEditorSaves(): Promise<KeptSave[]> {
  return callCommand("kept_editor_saves");
}

/** Opens every kept file and the live file its save was meant for in the user's editor. */
export async function openKeptEditorSaves(): Promise<void> {
  return callCommand("open_kept_editor_saves");
}

/** A kept file that holds a save, and the live file the save was meant for. */
export interface KeptSave {
  kept: string;
  original: string;
}

/** Check installed skill sources now and publish a fresh snapshot. */
export async function checkSkillUpdatesNow(): Promise<SkillSnapshot["update_check"]> {
  return callCommand<SkillSnapshot["update_check"]>("check_skill_updates_now");
}
