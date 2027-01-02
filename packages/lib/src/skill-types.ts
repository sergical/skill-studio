// ============================================================================
// Skill Studio - skill-types
// Re-exports the generated wire types (skill-types.generated.ts, produced
// from the Rust `#[derive(JsonSchema)]` DTOs by `npm run types:generate` -
// see that script and `docs/spec-core-primitives.md` section 10's PR 3 row)
// plus the UI-only types and helpers that have no Rust counterpart.
//
// `ParsedSkillSource` is exported from skill-source-parse.ts.
// ============================================================================

export type {
  BackgroundStatus,
  BackgroundTaskStatus,
  BackgroundWorker,
  AgentId,
  SkillDestination,
  AddMethod,
  InstallScope,
  ParsedSkillSourceKind,
  OriginTool,
  FrontmatterRepairApplyMode,
  FrontmatterRepairKind,
  InvocationConflictChoice,
  OpencodeConfigKind,
  DisabledBy,
  AddMethodDefaults,
  AddSkillOutcome,
  AddSkillResult,
  AddSkillRequest,
  AddSkillsRequest,
  CreatePastedSkillRequest,
  PastedSkillCheck,
  PastedSkillDraft,
  GithubSkillEntry,
  AgentTarget,
  ForkRecord,
  FixSkillOutcome,
  FixApplied,
  ConflictSummary,
  UnrepairedIssue,
  FrontmatterRepairPreview,
  GithubSkillListing,
  HarnessReport,
  HarnessDetection,
  RequirementCheck,
  HarnessesChoice,
  InstallPreferences,
  InvocationHeatmap,
  HarnessListing,
  ListingEntry,
  ListingReport,
  ListingRequest,
  ListingState,
  AgentSessions,
  MissedSkill,
  SessionSkillUse,
  SessionSummary,
  SkillSessionFlag,
  SkillSessionRollup,
  AgentCompare,
  SkillCompare,
  UsageAnswer,
  SkillSessionsReport,
  SessionActionReport,
  EvalScore,
  SkillSessionsRequest,
  PackMember,
  Pack,
  PackActionReport,
  PackAddRequest,
  PackExportReport,
  PackExportRequest,
  PackExportSkill,
  PackListRequest,
  PackRemoveRequest,
  PackRestoreRequest,
  PackReport,
  PackSkill,
  PackStep,
  PackSwitchSourceRequest,
  PackUpdateRequest,
  RootScope,
  PaginatedSkillsResponse,
  SkillSearchResult,
  PullResult,
  RemoveOutcome,
  SplitCopy,
  SplitOutcome,
  AgentOffCheck,
  AgentOffOutcome,
  AgentOnOutcome,
  AgentSetting,
  SkillException,
  AgentSwitched,
  RestoreOutcome,
  OpenSessions,
  AgentOffRefusal,
  SkillDetails,
  InstallCount,
  InstallCountKey,
  SkillEventDto,
  SkillEventDto as SkillEvent,
  SkillInvocation,
  SkillSnapshot,
  SkillInvocationStats,
  SkillTrigger,
  SkillUseHour,
  InstalledSkill,
  Deployment,
  PluginInfo,
  ForkInfo,
  OwnerUpdateInfo,
  UpdateCheckSummary,
  UpstreamAhead,
  LifecycleTarget,
  TrackedProjects,
  DiscoverySourceSetting,
  ProjectFolder,
  ProjectFolderSource,
  CommandHealth,
  UpdateOutcome,
  UpdateAllOutcome,
  UpdateAllItem,
  DoctorReport,
  DoctorViolation,
  BulkTargetResult,
  ParkOutcome,
  UnparkOutcome,
  LocalEditsDto,
  ExpectedFolder,
  ParkCheck,
  InvocationTarget,
} from "./skill-types.generated";

import type {
  Deployment,
  InstalledSkill,
  RequirementCheck,
  SkillSearchResult,
} from "./skill-types.generated";

// ============================================================================
// Field-derived aliases
// `#[serde(default = ...)]` on these Deployment/InstalledSkill fields makes
// schemars emit `$ref` + a sibling `default`, which json-schema-to-typescript
// dereferences and inlines rather than keeping the named Rust type - see
// generate-types.mjs's header. Deriving these with an indexed-access type
// keeps one source of truth (the generated interface) instead of retyping
// the literal unions by hand, so they can't drift from it.
// ============================================================================

/** Tool or source that owns lifecycle changes for a deployment. */
export type LifecycleOwnerKind = NonNullable<Deployment["owner_kind"]>;

/** Which invocation channels a skill or deployment allows. */
export type InvocationPolicy = NonNullable<Deployment["invocation"]>;

/**
 * How a skill made it onto disk - see `InstalledSkill.source_kind` and the
 * Rust `provenance::SourceKind`.
 */
export type SkillSourceKind = InstalledSkill["source_kind"];
/** Whether one requirement from `check_requirements` is met. */
export type RequirementState = RequirementCheck["state"];

// ============================================================================
// UI-only types
// No Rust counterpart - purely frontend state.
// ============================================================================

/**
 * Toast notification shown in the corner of the app
 */
export interface Toast {
  id: string;
  type: "success" | "error" | "info" | "warning";
  title: string;
  /** What happened and what to do next. A problem's long or raw text moves behind "Details". */
  message?: string;
  /** Text that opens on the toast's "Details" button: paths, or what a tool wrote. */
  details?: string;
  duration?: number;
  /** The toast closes on a press, or stays with `keepsToast`: the person still needs its text. */
  action?: { label: string; onClick: () => void; keepsToast?: boolean };
  /** A second button beside `action`. */
  cancel?: { label: string; onClick: () => void };
}

/** Badge label for each source_kind, shared by SkillBrowser and SkillDetailPanel. */
export const SOURCE_KIND_LABELS = {
  "skills-sh": "skills.sh",
  dotagents: "dotagents",
  plugin: "Plugin",
  "in-repo": "In repo",
  manual: "Manual",
  fork: "Fork",
} as const satisfies Record<SkillSourceKind, string>;

/**
 * Skill with combined search and installed info
 */
export interface SkillWithStatus extends SkillSearchResult {
  is_installed: boolean;
  installed_info?: InstalledSkill;
}

/**
 * Installation progress state
 */
export interface InstallProgressState {
  isInstalling: boolean;
  skillName: string;
  stage: string;
  message: string;
  percent?: number;
  error?: string;
}

/**
 * The running app's own version, build commit, and release notes for
 * Settings' "Version" row and "What's new" panel - see the Rust
 * `app_version` command.
 */
export interface AppVersion {
  version: string;
  commit: string;
  notes: string | null;
}

/** One editor offered by the Settings card - see the Rust `skill_editor`. */
export interface EditorOption {
  /** The value to save: a macOS application name, an absolute `.app` path, or `"$EDITOR"`. */
  app_name: string;
  label: string;
}

export interface ServedSkill {
  uri: string;
  name: string;
  description: string;
}
export type ServedCatalog = { status: "listed"; skills: ServedSkill[] } | { status: "unsupported" };

/** Everything the Settings "Open in editor" card shows - see the Rust `skill_editor::EditorChoices`. */
export interface EditorChoices {
  automatic_label: string;
  apps: EditorOption[];
  terminal: EditorOption | null;
  selected: string | null;
}

/**
 * Settings' "Version" card update state (unit 6.2) - see the Rust
 * `skill_update::UpdateStatus`. `"up-to-date"` means a check ran and found
 * nothing newer; `"check-failed"` means a background check could not reach
 * the update endpoint, so the channel is broken and an update was not ruled
 * out. `"error"` names the failure but is not itself an install failure: no
 * update ever installs without `installUpdate`, which the card's "Restart to
 * update" button is the only caller of.
 */
export type UpdateStatus =
  | { status: "not-checked" }
  | { status: "available"; version: string }
  | { status: "up-to-date" }
  | { status: "checking" }
  | { status: "downloading"; version: string }
  | { status: "ready-to-install"; version: string }
  | { status: "check-failed"; message: string }
  | { status: "error"; message: string };
