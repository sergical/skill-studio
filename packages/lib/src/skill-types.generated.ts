// ============================================================================
// GENERATED FILE - do not edit by hand.
// Produced by `npm run types:generate` (apps/desktop/scripts/generate-types.mjs)
// from the Rust wire types in apps/desktop/src-tauri/src/skills/*.rs, via the
// `schema` binary and json-schema-to-typescript. Re-run that command after
// changing a #[derive(JsonSchema)] struct or enum; `npm run check` fails if
// this file drifts from the Rust source of truth.
// ============================================================================

/**
 * Absolute path of a tracked project directory.
 *
 * Invariant: the path is canonical inside a [`crate::scope::NormalizedScope`].
 * Wire values are the lexical path the caller gave.
 */
export type ProjectRef = string;
/**
 * What one harness shows the model for one skill.
 */
export type ListingState =
  | "described"
  | "truncated"
  | "name_and_path"
  | "name_only"
  | "omitted"
  | "hidden";
/**
 * How an agent's list shows one skill.
 */
export type ListedAs = "full" | "name_and_path" | "hidden" | "shortened" | "name_only" | "left_out";
/**
 * A finding about one skill across sessions.
 */
export type SkillSessionFlag =
  | "listed_never_used"
  | "used_while_name_only"
  | "possibly_missed"
  | "not_described_now"
  | "not_reachable";
/**
 * History event id (ULID string).
 *
 * Invariant: lexical order equals creation order inside one store.
 */
export type EventId = string;
/**
 * Lexical skill name: the directory name that holds `SKILL.md`.
 *
 * Invariant: two deployments with the same `SkillName` are the same skill,
 * even when their bytes differ. A symlink alias with another name is another
 * skill.
 */
export type SkillName = string;
/**
 * The three invocation-control states a skill's frontmatter can express.
 */
export type InvocationPolicy = "both" | "user-only" | "model-only";
/**
 * Opaque deployment id.
 */
export type DeploymentId = string;
/**
 * Which mechanism `Deployment.disabled` came from - see
 * `skill_harness_disable`. Most are an agent's own setting;
 * `StudioMoved` is the universal fallback that renames the deployment's
 * directory aside into a `.skill-studio-disabled/` holding directory in its
 * skills root, for harnesses with no native switch.
 */
export type DisabledBy =
  | ("codex-config" | "opencode-permission" | "studio-moved")
  | "claude-link-removed"
  | "claude-skill-overrides"
  | "claude-plugin-disabled"
  | "pi-settings"
  | "grok-config";
/**
 * Which CLI a forked skill was originally managed by.
 */
export type OriginTool = "dotagents" | "skills-sh";
/**
 * Kebab-case harness identifier, for example `claude-code` or `opencode`.
 *
 * Legacy spellings are normalized at input boundaries.
 */
export type AgentIdentity = string;
/**
 * What the reader knows independently of whether any skill was used.
 * A missing source is common for agents that are not installed. Only
 * gaps in an existing source make another reader's zero inconclusive.
 */
export type HistoryStatus = "no_files" | "indexing" | "skipped_records" | "unreadable" | "disabled";
/**
 * Which `OpenCode` config format is present.
 */
export type OpencodeConfigKind = "json" | "jsonc";
export type BackgroundWorker = "scan" | "invocations" | "update_check";
/**
 * Desktop wire enum, including historical install destinations.
 */
export type AgentId =
  | "claude-code"
  | "codex"
  | "opencode"
  | "pi"
  | "grok-build"
  | "cline"
  | "windsurf"
  | "roo-code"
  | "amp"
  | "zed"
  | "void"
  | "aider"
  | "pear-ai"
  | "continue"
  | "copilot"
  | "supermaven"
  | "tabnine"
  | "sourcegraph"
  | "replit"
  | "bolt"
  | "v0"
  | "lovable"
  | "devin"
  | "goose"
  | "aide"
  | "trae"
  | "melty"
  | "cody-ai"
  | "blackbox"
  | "codeium"
  | "qodo"
  | "coderabbit"
  | "codium"
  | "sourcery"
  | "amazon-q"
  | "gemini-code"
  | "jetbrains-ai"
  | "xcode-ai"
  | "pieces"
  | "mintlify"
  | "swimm"
  | "sweep";
export type ParsedSkillSourceKind = "github" | "git" | "local";
/**
 * How `add_skill` installed a skill.
 */
export type AddMethod = "dotagents" | "skills-sh" | "copy";
/**
 * Where a skill is installed relative to harness folders. Universal owns
 * `.agents/skills`; Per harness owns an independent copy in one harness dir
 * and never writes `.agents/skills`.
 */
export type SkillDestination = "universal" | "per-harness";
/**
 * Scope for skill installation
 */
export type InstallScope = "global" | "project";
/**
 * Which deterministic fix to propose.
 */
export type FrontmatterRepairKind =
  | "colon-scalar"
  | "name-mismatch"
  | "name-format"
  | "invocation-conflict";
/**
 * Which side of the invocation conflict survives.
 */
export type InvocationConflictChoice = "user-only" | "model-only";
export type FrontmatterRepairApplyMode = "apply-fix" | "fix-installed-copy" | "fork-and-fix";
/**
 * Whether the files an event touched still hold the bytes it recorded.
 */
export type DriftState = "unchecked" | "clean" | "drifted";
/**
 * Where a root lives.
 */
export type RootScope =
  | {
      scope: "global";
    }
  | {
      scope: "project";
      project: ProjectRef;
    };
/**
 * How a skill use started.
 */
export type SkillTrigger = "user" | "agent" | "file_read";
/**
 * Where a [`ProjectFolder`] came from - decides which action the row offers.
 */
export type ProjectFolderSource = "discovered" | "added";
/**
 * One repair `fix_skill` applied.
 */
export type FixApplied = {
  kind: "frontmatter_repair";
  /**
   * Opaque deployment id.
   */
  deployment_id: string;
  /**
   * History event id (ULID string).
   *
   * Invariant: lexical order equals creation order inside one store.
   */
  event_id: string;
};
/**
 * What a session that is already open does after a skill is turned off or on.
 */
export type OpenSessions =
  | {
      state: "updated";
    }
  | {
      state: "terminal_updated";
    }
  | {
      state: "command";
      /**
       * Such as `/reload`.
       */
      command: string;
    }
  | {
      state: "restart";
    };

/**
 * The newest saved comparison of a skill on one model.
 */
export interface EvalScore {
  /**
   * Model that ran the cases.
   */
  model: string;
  /**
   * Mean score with the skill, 0 to 1.
   */
  with_skill: number;
  /**
   * Mean score without it.
   */
  without_skill: number;
  /**
   * Number of cases.
   */
  cases: number;
  /**
   * Day it ran, UTC.
   */
  ran_on: string;
  /**
   * SKILL.md is still the text that was compared.
   */
  same_text: boolean;
}
/**
 * Local PR and push attempts and the files covered by this read.
 */
export interface SessionActionReport {
  /**
   * Forms of local evidence recognized.
   */
  coverage: string;
  /**
   * File modification window in days.
   */
  history_days: number;
  /**
   * Present only when filtering by call time.
   */
  window?: SessionActionWindow | null;
  /**
   * Maximum sessions selected per agent.
   */
  limit_per_agent: number;
  /**
   * Selected sessions, including those with no attempts.
   */
  sessions_read: {
    [k: string]: number;
  };
  /**
   * Confirmed changes.
   */
  confirmed: number;
  /**
   * Attempts known to have failed.
   */
  failed: number;
  /**
   * Attempts without a conclusive result.
   */
  unknown: number;
  /**
   * Confirmed changes preceded by each skill in the sessions read.
   */
  confirmed_by_skill: {
    [k: string]: number;
  };
  pushes: SessionPushCounts;
  /**
   * Actions by agent, newest session first, in file order within each session.
   */
  attempts: SessionActionAttempt[];
}
/**
 * Coverage of an optional rolling window, independent of file selection.
 */
export interface SessionActionWindow {
  /**
   * Number of 24-hour periods ending now.
   */
  days: number;
  /**
   * Distinct attempts excluded because the call time was missing or invalid.
   */
  undated: number;
}
/**
 * Push counts have their own denominator.
 */
export interface SessionPushCounts {
  /**
   * Confirmed changes.
   */
  confirmed: number;
  /**
   * Attempts known to have failed.
   */
  failed: number;
  /**
   * Attempts without a conclusive result.
   */
  unknown: number;
  /**
   * Confirmed changes preceded by each skill in the sessions read.
   */
  confirmed_by_skill: {
    [k: string]: number;
  };
  /**
   * Pushes that changed nothing.
   */
  unchanged: number;
}
/**
 * One action in a local transcript.
 */
export interface SessionActionAttempt {
  /**
   * Agent that made the call.
   */
  harness: string;
  /**
   * One-based position among this agent's sessions, newest file first.
   */
  session: number;
  /**
   * What the agent attempted.
   */
  action: "pr_create" | "push";
  /**
   * Evidence from this call only.
   */
  status: "confirmed" | "unchanged" | "failed" | "unknown";
  /**
   * First uses in file order, stopping at the call, not its result.
   */
  skills_before: string[];
}
/**
 * Flat list of declarations. Trust and enable settings are not evaluated.
 */
export interface ExtrasReport {
  /**
   * Declarations in stable harness, scope, path, kind, and name order.
   */
  entries: ExtraEntry[];
}
/**
 * One declaration, or one file that could not be read.
 */
export interface ExtraEntry {
  /**
   * Agent wire name.
   */
  harness: string;
  /**
   * `global` or `project`.
   */
  scope: string;
  /**
   * Project root for a project declaration.
   */
  project: string | null;
  /**
   * `hook`, `mcp_server`, `instruction`, or `config` for an unreadable file.
   */
  kind: string;
  /**
   * Event, server, or instruction filename. Absent on unreadable files.
   */
  name: string | null;
  /**
   * File that declares this item.
   */
  path: string;
  /**
   * Handler count for hooks. One for other declarations, zero for unreadable files.
   */
  count: number;
  /**
   * `found` or `unreadable`. Parser errors are never exposed.
   */
  status: string;
}
/**
 * Every harness listing for the global scope and the requested project.
 */
export interface ListingReport {
  /**
   * Rows in scope, then harness, order.
   */
  listings: HarnessListing[];
}
/**
 * One harness listing in one scope.
 */
export interface HarnessListing {
  /**
   * How this listing was produced.
   */
  evidence: "discovery" | "preview";
  /**
   * Rendered base prompt skills section, including markup and file locations.
   */
  base_prompt_skills?: string | null;
  /**
   * Harness id.
   */
  harness: string;
  /**
   * Project sessions include global skills.
   */
  scope:
    | {
        scope: "global";
      }
    | {
        scope: "project";
        project: ProjectRef;
      };
  /**
   * Budget when this report computed one for the client.
   */
  budget: number | null;
  /**
   * `characters` or `tokens` (UTF-8 bytes divided by four).
   */
  budget_unit: string;
  /**
   * Full preview size in `budget_unit`, or an estimate from discovered metadata for discovery rows.
   */
  full_size: number;
  /**
   * How the budget was resolved.
   */
  budget_source: string;
  /**
   * Context window in tokens, when known.
   */
  context_window_tokens: number | null;
  /**
   * The most characters of one description the agent lists: Claude Code's
   * skillListingMaxDescChars in this scope, or Codex's fixed cap.
   */
  description_char_limit?: number | null;
  /**
   * The layer controlling the Claude Code per-skill cap, independent of its total budget.
   */
  description_limit_setting?: ListingSetting | null;
  /**
   * Configured model, independent of the model in the last recorded session.
   */
  configured_model?: ConfiguredListingModel | null;
  /**
   * Where the context window came from.
   */
  context_source: string;
  /**
   * True when no model or context size was found.
   */
  uses_default_context_window: boolean;
  /**
   * What Skill Studio infers instead of reading.
   */
  notes: string[];
  /**
   * The setting that controls the budget.
   */
  setting: ListingSetting | null;
  /**
   * The session that supplied `observed` states.
   */
  observed_session: ObservedSession | null;
  /**
   * The costs that decide which tier the listing is in, when the
   * harness has tiers (Codex).
   */
  thresholds: ListingThresholds | null;
  /**
   * Entries in listing order; hidden entries last.
   */
  entries: ListingEntry[];
}
/**
 * The setting that controls the budget, and how to change it.
 */
export interface ListingSetting {
  /**
   * Setting key.
   */
  key: string;
  /**
   * Current value, when set.
   */
  current: string | null;
  /**
   * File to edit.
   */
  file: string;
  /**
   * chezmoi source file when chezmoi manages `file`: edit this one, or
   * chezmoi reverts the change.
   */
  chezmoi_source: string | null;
  /**
   * The text to put in `file` for the requested budget.
   */
  snippet: string;
  /**
   * Revision needed for an in-app edit. Absent for managed, linked and read-only settings.
   */
  edit_revision?: string | null;
}
/**
 * Model selection from the winning config layer.
 */
export interface ConfiguredListingModel {
  /**
   * Model id or alias, as written.
   */
  name: string;
  /**
   * Settings layer that supplied the value.
   */
  file: string;
}
/**
 * The session the observed states come from.
 */
export interface ObservedSession {
  /**
   * Transcript file.
   */
  transcript: string;
  /**
   * Time of the listing, as recorded.
   */
  at: string | null;
  /**
   * Model id that answered in that session.
   */
  model: string | null;
  /**
   * Entries in that listing.
   */
  listed: number;
  /**
   * Entries with a description.
   */
  described: number;
}
/**
 * The listing costs, in the listing's `budget_unit`.
 */
export interface ListingThresholds {
  /**
   * The tier the budget puts the listing in.
   */
  tier: "all_described" | "descriptions_shortened" | "names_only" | "descriptions_off";
  /**
   * Cost with nothing cut to fit the budget.
   */
  full_cost: number;
  /**
   * Cost with names and paths only.
   */
  names_only_cost: number;
  /**
   * Cost of the skill roots table that short paths need; included in
   * both costs above.
   */
  roots_table_cost: number;
  /**
   * Average cost of one more name-and-path line.
   */
  average_line_cost: number;
  /**
   * Average description characters each listed skill keeps.
   */
  average_description_chars: number;
  /**
   * The highest budget the setting accepts.
   */
  cap: number | null;
  /**
   * The tier and the distance to the next one, in plain words.
   */
  summary: string;
}
/**
 * One skill in one harness listing.
 */
export interface ListingEntry {
  /**
   * Name as the harness lists it. Claude Code prefixes plugin skills.
   */
  name: string;
  /**
   * Deployment folder. Null for entries known only from a session.
   */
  path: string | null;
  /**
   * Plugin identified by the scanner. Other entries come from a skill folder or session.
   */
  plugin?: string | null;
  /**
   * Model listing state for a preview. For discovery, describes the scanned entry only.
   */
  state: "described" | "truncated" | "name_and_path" | "name_only" | "omitted" | "hidden";
  /**
   * Why a hidden skill is hidden.
   */
  hidden_reason: string | null;
  /**
   * Exact text for scanned Claude Code and Codex skills with a description.
   */
  description_preview?: ListingDescription | null;
  /**
   * Description characters in the preview, or in the discovered metadata for discovery rows.
   */
  shown_description_chars: number;
  /**
   * Description characters before any cut.
   */
  full_description_chars: number;
  /**
   * Claude Code's usage score: uses times a 7-day half-life decay, at least 10%.
   */
  usage_score: number | null;
  /**
   * State in the last recorded session, when one was found.
   */
  observed: ListingState | null;
  /**
   * False for entries Skill Studio does not scan, such as bundled skills.
   */
  scanned: boolean;
  /**
   * Description characters in the last recorded session, when one was
   * found and the harness records them (Codex).
   */
  observed_description_chars: number | null;
  /**
   * Set when another agent's invocation setting disagrees with this one,
   * such as a skill Claude Code keeps manual-only that Codex still lists.
   * Holds the skill name.
   */
  invocation_mismatch: string | null;
}
/**
 * Wording from the local skill after the harness applies its listing limits.
 */
export interface ListingDescription {
  /**
   * The description in the estimated listing.
   */
  shown: string;
  /**
   * Original text beyond the cutoff.
   */
  remainder: string;
}
/**
 * Input for `listing`.
 */
export interface ListingRequest {
  /**
   * Also report this project. It must be in the runtime scope.
   */
  project_path: string | null;
  /**
   * Predict Claude Code at this `skillListingBudgetFraction` (0 to 1).
   */
  claude_budget_fraction: number | null;
  /**
   * Predict Claude Code with this context window in tokens.
   */
  claude_context_window_tokens: number | null;
  /**
   * Predict Codex at this `skills.max_context_tokens` (capped at 10000).
   */
  codex_max_context_tokens: number | null;
  /**
   * Compare Claude Code with this session transcript instead of the newest one.
   */
  claude_transcript: string | null;
  /**
   * Compare Codex with this session rollout (`.codex/sessions/** /rollout-*.jsonl`)
   * instead of the newest one. Its listing also decides which plugins
   * Codex loaded and the alias order.
   */
  codex_transcript: string | null;
}
/**
 * The `usage` answer.
 */
export interface UsageAnswer {
  window: UsageWindow;
  /**
   * Uses in the window.
   */
  uses: number;
  /**
   * Skills used in the window.
   */
  used: number;
  /**
   * Skills with no use in the window; `skills {unused}` lists them.
   */
  not_used: number;
  /**
   * What `rows` groups by.
   */
  by: "skill" | "agent" | "project";
  /**
   * With `compare`: skills per advice.
   */
  advice?: {
    [k: string]: number;
  };
  /**
   * Most uses first; with `compare`, rows to act on first.
   */
  rows: UsageRow[];
  /**
   * With `sessions: true`: sessions in the window by `at`, newest
   * first, each with skills it loaded where supported.
   */
  sessions?: UsageSession[];
  /**
   * Full detail, files or roots skipped while counting.
   */
  observations?: UsageObservation[];
  /**
   * Some of the disk or history could not be read.
   */
  partial?: boolean;
  /**
   * What could not be read.
   */
  notes?: string[];
}
/**
 * The window.
 */
export interface UsageWindow {
  /**
   * Days back from now, when the window is rolling.
   */
  days?: number | null;
  /**
   * Start, RFC 3339.
   */
  since: string;
  /**
   * End, RFC 3339, when one was given.
   */
  until?: string | null;
}
/**
 * One skill, agent or project.
 */
export interface UsageRow {
  /**
   * Skill name, by skill.
   */
  skill?: string | null;
  /**
   * Agent id, by agent.
   */
  agent?: string | null;
  /**
   * `project:<name>`, or the folder for a project outside the scope,
   * by project.
   */
  project?: string | null;
  /**
   * Uses in the window.
   */
  uses: number;
  /**
   * By agent or project: skills used.
   */
  skills?: number | null;
  /**
   * By skill: uses per agent.
   */
  agents?: {
    [k: string]: number;
  };
  /**
   * Nonzero counts by trigger in this window.
   */
  triggers?: {
    [k: string]: number;
  };
  /**
   * Only when the skill's readers have enough history to confirm non-use.
   */
  unused?: boolean;
  /**
   * By skill: the last use in the last 30 days, RFC 3339.
   */
  last_used?: string | null;
  /**
   * With `compare`: each agent's side and the advice.
   */
  compare?: SkillCompare | null;
}
/**
 * The comparison for one skill.
 */
export interface SkillCompare {
  /**
   * What to do.
   */
  advice: "make_visible" | "turn_off" | "manual_only" | "park" | "not_enough_evidence" | "keep";
  /**
   * The agent the advice is about, when it is about one.
   */
  advice_agent?: string | null;
  /**
   * Why, in one sentence.
   */
  why: string;
  /**
   * Each agent with history that reads or used it.
   */
  agents: {
    [k: string]: AgentCompare;
  };
  /**
   * Days since its folder or install record appeared on this computer.
   */
  days_here?: number | null;
  /**
   * Skills whose text reads it, runs it or points to it.
   */
  linked_from?: string[];
}
/**
 * One agent's side of the comparison.
 */
export interface AgentCompare {
  /**
   * Uses in the window.
   */
  uses: number;
  /**
   * Uses the person typed.
   */
  asked?: number;
  /**
   * Uses the agent chose. The rest of `uses` are file reads, which do
   * not say who started them.
   */
  chose?: number;
  /**
   * How its skill list shows the skill now, when Skill Studio can tell.
   */
  listed_as?: ListedAs | null;
  /**
   * Description characters it shows, when shortened.
   */
  shown_chars?: number | null;
  /**
   * Characters in the whole description, when shortened.
   */
  full_chars?: number | null;
}
/**
 * One recent session.
 */
export interface UsageSession {
  /**
   * Agent id.
   */
  agent: string;
  /**
   * Start (`OpenCode`: last update), RFC 3339.
   */
  at?: string | null;
  /**
   * The project it ran in.
   */
  project?: string | null;
  /**
   * Skills it loaded.
   */
  used?: string[];
  /**
   * Skills its first prompt suggests it needed but did not use (a guess).
   */
  missed?: string[];
}
/**
 * History that was unavailable or skipped. A path may identify a root or a file.
 */
export interface UsageObservation {
  /**
   * Root or transcript that could not be fully read.
   */
  path: string;
  /**
   * Why history was unavailable.
   */
  reason: string;
}
/**
 * Every agent's sessions.
 */
export interface SkillSessionsReport {
  /**
   * Skills with findings first, then by agent and name.
   */
  skills: SkillSessionRollup[];
  /**
   * Sessions, by agent, newest first.
   */
  sessions: SessionSummary[];
  /**
   * Agents in catalog order.
   */
  agents: AgentSessions[];
  /**
   * Days of history read.
   */
  history_days: number;
}
/**
 * One skill across the sessions read.
 */
export interface SkillSessionRollup {
  /**
   * Agent id.
   */
  harness: string;
  /**
   * Name as the agent lists it.
   */
  name: string;
  /**
   * Installed folder, when Skill Studio scans it.
   */
  path: string | null;
  /**
   * Sessions that listed it with its full description.
   */
  described: number;
  /**
   * Sessions that listed it with a shortened description.
   */
  truncated: number;
  /**
   * Sessions that listed it by name only.
   */
  name_only: number;
  /**
   * Sessions that listed it by name and path, which is all that agent version shows of any skill.
   */
  name_and_path: number;
  /**
   * Sessions with a listing that did not list it.
   */
  not_listed: number;
  /**
   * Sessions that used it.
   */
  used: number;
  /**
   * Sessions that used it while it was listed by name only.
   */
  used_name_only: number;
  /**
   * Sessions that used it while it was not listed.
   */
  used_not_listed: number;
  /**
   * Sessions that may have missed it (a guess).
   */
  missed: number;
  /**
   * The current listing prediction. Null when the agent does not read it
   * or Skill Studio does not scan it.
   */
  now: ListingState | null;
  /**
   * Why it is not described now, in plain words.
   */
  reach: string | null;
  /**
   * Findings, most important first.
   */
  flags: SkillSessionFlag[];
}
/**
 * One recorded session.
 */
export interface SessionSummary {
  /**
   * Selected agent within the client, when recorded.
   */
  agent_name?: string | null;
  /**
   * Agent id.
   */
  harness: string;
  /**
   * The agent's session id.
   */
  id: string | null;
  /**
   * Transcript file.
   */
  transcript: string;
  /**
   * Working folder.
   */
  project_path: string | null;
  /**
   * Start time, as recorded.
   */
  at: string | null;
  /**
   * Model id.
   */
  model: string | null;
  /**
   * Start of the first user prompt.
   */
  prompt: string | null;
  /**
   * False when the session recorded no listing.
   */
  listing_recorded: boolean;
  /**
   * Entries in the listing.
   */
  listed: number;
  /**
   * Entries with a full or shortened description.
   */
  described: number;
  /**
   * Entries with a name only.
   */
  name_only: number;
  /**
   * Entries by name and path, which is all that agent version shows of any skill.
   */
  name_and_path: number;
  /**
   * Every listing entry, in listing order, as recorded.
   */
  entries: SessionListedSkill[];
  /**
   * Skills used, one row per skill.
   */
  used: SessionSkillUse[];
  /**
   * Possible misses. A guess, not a fact.
   */
  missed: MissedSkill[];
}
/**
 * One entry in a session's listing.
 */
export interface SessionListedSkill {
  /**
   * Client skill ID (`OpenCode`) or file location (pi), exactly as saved.
   */
  locator?: string | null;
  /**
   * Index into this agent's captured descriptions when the session contained wording.
   */
  description_index?: number | null;
  /**
   * Name as the session recorded it.
   */
  skill: string;
  /**
   * How the session listed it.
   */
  listed_as: "described" | "truncated" | "name_only" | "name_and_path" | "not_listed" | "unknown";
}
/**
 * One skill a session used.
 */
export interface SessionSkillUse {
  /**
   * Skill name, as the listing shows it when the listing has it.
   */
  skill: string;
  /**
   * How this session listed the skill.
   */
  listed_as: "described" | "truncated" | "name_only" | "name_and_path" | "not_listed" | "unknown";
  /**
   * How the first use started.
   */
  trigger: "user" | "agent" | "file_read";
}
/**
 * A skill the session may have needed but did not use. A guess.
 */
export interface MissedSkill {
  /**
   * Skill name.
   */
  skill: string;
  /**
   * How this session listed the skill.
   */
  listed_as: "described" | "truncated" | "name_only" | "name_and_path" | "not_listed" | "unknown";
  /**
   * Match score of the first prompt against the description (BM25).
   */
  score: number;
  /**
   * Prompt words, stemmed, that matched the description, best first.
   */
  words: string[];
}
/**
 * One agent's sessions and per-skill rollup.
 */
export interface AgentSessions {
  /**
   * Distinct description strings read from this agent's saved listings, in first-seen order.
   */
  captured_descriptions?: string[];
  /**
   * Agent id.
   */
  harness: string;
  /**
   * Session evidence supported by this reader.
   */
  records: "listing_and_uses" | "uses_only" | "saved_guidance";
  /**
   * A description of reader coverage.
   */
  note: string;
  /**
   * The agent's skills documentation.
   */
  doc: string | null;
  /**
   * Sessions read.
   */
  sessions_read: number;
  /**
   * Sessions that recorded a listing.
   */
  sessions_with_listing: number;
  /**
   * Sessions that used a skill.
   */
  sessions_with_use: number;
  /**
   * Sessions with a possible miss.
   */
  sessions_with_miss: number;
}
/**
 * Input for `skill_sessions`.
 */
export interface SkillSessionsRequest {
  /**
   * Only sessions recorded in this project, and its skills. It must be in
   * the runtime scope.
   */
  project_path: string | null;
  /**
   * Newest sessions to read per agent, at most 500. Default 100.
   */
  sessions: number | null;
}
/**
 * Empty input. The runtime scope selects the home and projects.
 */
export interface ExtrasRequest {}
/**
 * A named skill and its optional review date. No date clears the saved date.
 */
export interface ReviewRequest {
  /**
   * Installed skill name.
   */
  skill: string;
  /**
   * Calendar date in YYYY-MM-DD form.
   */
  date: string | null;
}
/**
 * Saved review date after a set or clear.
 */
export interface ReviewOutcome {
  /**
   * Activity event for this change. Omitted when the date was already set or clear.
   */
  event_id?: EventId | null;
  /**
   * Installed skill name.
   */
  skill: string;
  /**
   * None after clear.
   */
  review_date: string | null;
}
/**
 * Due skills with usage completeness facts.
 */
export interface ReviewDueReport {
  /**
   * Skills sorted by name.
   */
  rows: ReviewRow[];
  /**
   * Counts may miss sessions.
   */
  partial: boolean;
  /**
   * All usage observations.
   */
  observations: ReviewObservation[];
}
/**
 * One skill past its review date.
 */
export interface ReviewRow {
  /**
   * Skill name.
   */
  skill: string;
  /**
   * Saved date in YYYY-MM-DD form.
   */
  review_date: string;
  /**
   * Distinct sessions in the last 30 days, the `usage` default window.
   */
  sessions: number;
}
/**
 * History that could not be counted.
 */
export interface ReviewObservation {
  /**
   * Skipped file or root.
   */
  path: string;
  /**
   * Why this history is unavailable.
   */
  reason: string;
}
/**
 * Check a scope or set invocation for one skill.
 */
export interface InvocationRequest {
  /**
   * The name of the folder that holds `SKILL.md`; required for writes.
   */
  skill: SkillName | null;
  /**
   * Absent checks only. A policy writes all copies of the named skill.
   */
  policy: InvocationPolicy | null;
  /**
   * Desktop edits one exact copy.
   */
  deployment_id: DeploymentId | null;
}
/**
 * Scope invocation report and undo event ids.
 */
export interface InvocationReport {
  /**
   * Checked skills.
   */
  skills: SkillInvocationReport[];
  /**
   * Changes that can be undone through `restore_event`.
   */
  event_ids: EventId[];
}
/**
 * Invocation agreement across a skill's copies.
 */
export interface SkillInvocationReport {
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * Per-harness modes.
   */
  deployments: InvocationDeployment[];
  /**
   * One harness reads this skill as auto and another as manual; `unsupported` does not count.
   */
  mismatch: boolean;
}
/**
 * One harness reading an installed copy.
 */
export interface InvocationDeployment {
  /**
   * Opaque deployment id.
   */
  deployment_id: string;
  /**
   * Harness that reads this copy.
   */
  harness: string;
  /**
   * Copy directory.
   */
  path: string;
  /**
   * Mode this harness reads.
   */
  mode: "manual" | "auto" | "unsupported";
}
/**
 * Everything the frontend needs about installed skills, discovered
 * projects, and invocation history, built together in one background pass.
 */
export interface SkillSnapshot {
  /**
   * Process-local publication order. Zero is reserved for snapshots read
   * from older serialized data that predates revisions.
   */
  revision: number;
  /**
   * The `revision` that last read or edited the skills. An activity refresh
   * keeps it, so a report about the skills is not read again for a use.
   */
  skills_revision: number;
  skills: InstalledSkill[];
  /**
   * The projects to show: each folder of `project_folders`, a git worktree as
   * its repository, once.
   */
  projects: string[];
  /**
   * Every project folder the scan read, each worktree as its own: the
   * choices for a change that is saved in the chosen folder.
   */
  project_folders: string[];
  /**
   * The repository of each of `project_folders` that is a git worktree.
   */
  project_repos?: {
    [k: string]: string;
  };
  invocations: SkillInvocationStats[];
  /**
   * Agents with retained usage records, including uses of skills since removed.
   */
  agents_with_history?: string[] | null;
  /**
   * Per-agent history conditions, independent of the installed skill counts.
   */
  history_status?: {
    [k: string]: HistoryStatus;
  };
  heatmap: InvocationHeatmap;
  scanned_at: string;
  update_check: UpdateCheckSummary;
  /**
   * Which `OpenCode` config format is present, if any - `None` when
   * `OpenCode` isn't configured, `Some(Jsonc)` when Skill Studio can only
   * read (not write) its per-skill disables. See
   * `skill_studio_core::opencode_config::detect_config_kind`.
   */
  opencode_config_kind: OpencodeConfigKind | null;
  /**
   * True when the core scan's read budget was exceeded before every root
   * could be reached - `skills`/`projects` may be missing entries from
   * the roots named in `scan_observations`. See `core_scan_installed_skills`.
   */
  scan_partial: boolean;
  /**
   * Human-readable notes about roots the scan could not reach, each
   * prefixed by a display of the root it is about.
   */
  scan_observations: string[];
  /**
   * Path prefixes this run could not read: whole roots, or single skill
   * directories whose SKILL.md was unreadable. `rebuild_snapshot_now`
   * folds a partial scan's carried-over deployments against them, and the
   * partial-scan banner counts them as locations.
   */
  unread_roots: string[];
  /**
   * The folders macOS keeps this app out of (`Desktop`, `Documents`,
   * `Downloads`) that hold one of `unread_roots` or a tracked pattern such
   * as `~/Documents/*`. The user can allow each one in System Settings.
   * See `blocked_privacy_folders`.
   */
  blocked_folders: string[];
}
/**
 * Installed skill with parsed data
 */
export interface InstalledSkill {
  name: string;
  source: string;
  source_type: string;
  source_url: string | null;
  skill_path: string | null;
  installed_at: string;
  updated_at: string | null;
  has_update: boolean;
  /**
   * Exact lifecycle owners whose persisted update state is newer than the
   * installed commit. Aggregate update badges derive from this list.
   */
  update_owner_ids: string[];
  /**
   * Update metadata keyed by the exact lifecycle owner. New clients use
   * this instead of pairing an action with aggregate commit metadata.
   */
  update_owners: OwnerUpdateInfo[];
  /**
   * The upstream commit `has_update` compares against, from the same
   * `skill_update_check` state - for the detail header's "Update
   * available · abc1234 · 3d ago" line. `None` unless `has_update`.
   */
  update_commit: string | null;
  /**
   * The committer date of `update_commit`, for the same line.
   */
  update_commit_at: string | null;
  /**
   * How this skill was installed - see `skill_studio_core::identity::SourceKind`.
   */
  source_kind: "dotagents" | "plugin" | "skills-sh" | "in-repo" | "manual" | "fork";
  /**
   * Every place this skill was found deployed on disk, one entry per
   * agent/scope. Empty when the skill is known only from the lock file.
   */
  deployments: Deployment[];
  /**
   * Where an agent has the global copy otherwise than everywhere else, or
   * where that is not known. See `InstalledSkillDto::exceptions`.
   */
  exceptions?: SkillException[];
  /**
   * True when the skill directory ships behavior specs/evals
   * (a spec.md file or an evals/ directory), the getsentry/skillet pattern.
   */
  has_spec: boolean;
  /**
   * The `description` field from SKILL.md frontmatter, when present.
   */
  description: string | null;
  /**
   * Violations of the agentskills.io SKILL.md spec found for this skill.
   * Empty means the skill is spec-compliant.
   */
  spec_violations: string[];
  /**
   * Token count of SKILL.md's text (`cl100k_base`), from the first deployment.
   */
  skill_md_tokens: number;
  /**
   * Token count of just `"{name}: {description}"`, from the first
   * deployment - the prompt cost the model actually pays per turn.
   */
  description_tokens: number;
  /**
   * Total size in bytes of the skill folder, from the first deployment.
   */
  folder_bytes: number;
  /**
   * Number of files in the skill folder, from the first deployment.
   */
  file_count: number;
  /**
   * sha256 over the sorted (relative path, bytes) pairs of the skill
   * folder, from the first deployment.
   */
  content_hash: string;
  /**
   * Every distinct `content_hash` seen across this skill's deployments,
   * so the UI can flag duplicates whose content has diverged.
   */
  content_hashes: string[];
  /**
   * RFC3339 timestamp of the newest file mtime in the skill folder, from
   * the first deployment.
   */
  modified_at?: string | null;
  /**
   * Every top-level SKILL.md frontmatter key, stringified, from the first
   * deployment.
   */
  frontmatter_fields: {
    [k: string]: string;
  };
  /**
   * True when the folder walk for the first deployment hit the
   * 2,000-file / 64 MiB cap and stopped early.
   */
  folder_truncated: boolean;
  /**
   * Set when `source_kind` is `Fork` - see `skill_fork_registry`.
   */
  fork: ForkInfo | null;
  /**
   * True when this skill is parked (disabled globally) - see
   * `skill_park`. Parked skills are excluded from coverage/dashboard
   * totals and shown in their own sidebar group instead.
   */
  parked: boolean;
  /**
   * RFC3339 timestamp of when this skill was parked, set only when `parked`.
   */
  parked_at: string | null;
  /**
   * The three invocation-control states a skill's frontmatter can express.
   */
  invocation: "both" | "user-only" | "model-only";
  health: SkillHealth;
}
/**
 * Persisted update state for one exact lifecycle owner.
 */
export interface OwnerUpdateInfo {
  /**
   * Why this update needs approval before even checking for edits.
   */
  reported_source?: string | null;
  owner_id: string;
  latest_commit: string | null;
  latest_commit_at: string | null;
  /**
   * For a `plugin:<plugin>@<marketplace>` owner: the install's scope
   * (`user`, `project`, `local`, `managed`) from Claude Code's
   * `installed_plugins.json`. `None` for every other owner.
   */
  plugin_scope?: string | null;
  /**
   * For a project or local plugin install: the project it belongs to.
   */
  plugin_project_path?: string | null;
}
/**
 * Where a skill is deployed on disk for a specific agent
 */
export interface Deployment {
  /**
   * Stable id (`dep:v1/...`) for exact mutations. Empty only on
   * lock-file-only records that have no on-disk path.
   */
  id: string;
  /**
   * Universal (`.agents/skills`) or Per harness. Compatibility still
   * serializes the scanner label `shared` on `agent`.
   */
  destination: "universal" | "per-harness";
  /**
   * The owner allowed to change a deployment. Read-only kinds use `None`.
   */
  owner_kind:
    | "skills-sh"
    | "dotagents"
    | "copy"
    | "fork"
    | "plugin"
    | "in-repo"
    | "manual"
    | "wildcard-dotagents"
    | "ambiguous";
  /**
   * `owner:v1/...` when a matching ledger owns this deployment.
   */
  owner_id?: string | null;
  /**
   * Whether Skill Studio may mutate this deployment through an owner adapter.
   */
  mutability: "mutable" | "read-only";
  /**
   * How this deployment relates to a Universal folder of the same skill.
   */
  backing:
    | {
        kind: "canonical";
      }
    | {
        kind: "linked-to";
        deployment_id: string;
      }
    | {
        kind: "independent";
      };
  /**
   * Display name of the agent (e.g. "Claude Code"). Universal roots
   * still use the compatibility label `shared`.
   */
  agent: string;
  scope: string;
  path: string;
  is_symlink: boolean;
  /**
   * Set when this deployment is a skill shipped by a plugin.
   */
  plugin?: PluginInfo | null;
  /**
   * Canonicalized symlink target, when `is_symlink` and the target resolves.
   */
  symlink_target?: string | null;
  /**
   * True when `is_symlink` but the target doesn't exist.
   */
  symlink_is_broken: boolean;
  /**
   * Set when `is_symlink` and resolving the target failed for a reason
   * other than "doesn't exist" (permission denied, symlink loop, etc.).
   */
  symlink_error?: string | null;
  /**
   * The project directory this deployment belongs to, for project-scoped
   * deployments. `None` for global and plugin deployments.
   */
  project_path?: string | null;
  /**
   * The repository `project_path` is a git worktree of. Lists and counts
   * name it; a write goes to `project_path`.
   */
  project_repo?: string | null;
  /**
   * Canonical path of this deployment's directory when it differs from
   * `path` - set when any ancestor is a symlink (e.g. a `.claude/skills`
   * root linked to `.agents/skills`), so the frontend can tell "same
   * folder through a linked root" from a separate copy.
   */
  resolved_path?: string | null;
  /**
   * This deployment's own sha256 content hash, empty when unreadable
   * (e.g. a broken symlink). Lets the UI point at which specific copies
   * of a duplicated skill differ, not just the skill as a whole.
   */
  content_hash: string;
  /**
   * True when this specific deployment is disabled for its harness (as
   * opposed to parked, which removes the skill from every harness at
   * once) - see `skill_harness_disable`.
   */
  disabled: boolean;
  /**
   * Which mechanism `disabled` came from, `None` when not disabled.
   */
  disabled_by: DisabledBy | null;
  /**
   * Ids of the other agents that read this folder and have the skill off
   * (`"grok-build"` for a copy in Claude Code's folder), and `"claude-code"`
   * for a global shared copy it has no link to. The folder's own agent is
   * in `disabled_by`.
   */
  disabled_readers?: string[];
  /**
   * As in the core's `DeploymentDto`: the agent settings that turn this
   * copy off where it is.
   */
  agent_settings?: AgentSetting[];
  /**
   * Codex's own `agents/openai.yaml` `policy.allow_implicit_invocation`
   * value, read straight off disk - note-only, doesn't affect
   * `InstalledSkill.invocation` (that's driven by SKILL.md frontmatter).
   */
  codex_implicit_invocation: boolean | null;
  /**
   * True when this deployment's skills root is itself a symlink resolving
   * into the shared `.agents/skills` folder (e.g. `~/.claude/skills ->
   * ../.agents/skills`) - a whole-dir link, not a per-skill one. Per-skill
   * disable is impossible here without first converting the root to
   * per-skill links - see `skill_studio_core::ops_materialize`.
   */
  shared_via_whole_dir_link: boolean;
  /**
   * Violations of the agentskills.io SKILL.md spec found for this
   * specific deployment's SKILL.md - as opposed to
   * `InstalledSkill.spec_violations`, which is the deduped union across
   * every deployment of the same name. Lets the UI blame the one copy
   * that's actually broken instead of every deployment sharing the name.
   */
  spec_violations: string[];
  /**
   * The three invocation-control states a skill's frontmatter can express.
   */
  invocation: "both" | "user-only" | "model-only";
  /**
   * For a parked copy (`scope == "parked"`): the folder it was parked
   * from, so Unpark can say where it returns to.
   */
  parked_origin?: ParkedOrigin | null;
}
/**
 * A plugin that shipped a skill, per the agent-plugins.org convention
 * (Claude Code / Codex plugin caches, or any directory with a `plugin.json`
 * manifest and a `skills/` subdirectory).
 */
export interface PluginInfo {
  name: string;
  version: string | null;
  /**
   * Which agent's plugin system this came from, e.g. "Claude Code", "Codex".
   */
  harness: string;
  /**
   * Marketplace directory name.
   */
  marketplace: string;
  /**
   * `"<plugin>@<marketplace>"`, the id the harness's plugin CLI expects.
   */
  id: string;
}
/**
 * One agent's setting that turns a copy off where the copy is.
 */
export interface AgentSetting {
  /**
   * The agent it is for.
   */
  agent: string;
  /**
   * The settings file that decides.
   */
  file: string;
  /**
   * The project of the copy, when the file is not for every project.
   */
  project?: string | null;
}
/**
 * Where a parked copy came from.
 */
export interface ParkedOrigin {
  /**
   * `"universal"` for the shared `.agents/skills` folder, or the agent id
   * (`"codex"`) whose own skills folder held the copy.
   */
  kind: string;
  /**
   * `"global"` | `"project"`.
   */
  scope: string;
  /**
   * The project directory, for a project copy.
   */
  project_path?: string | null;
}
/**
 * Where an agent's settings have a skill otherwise than a change of it says,
 * or, in a scan, otherwise than everywhere else.
 */
export interface SkillException {
  /**
   * The agent.
   */
  agent: string;
  /**
   * The project it is about; none for everywhere, or for the home.
   */
  project?: string | null;
  /**
   * Whether it is about the home folder and every project in it.
   */
  in_home?: boolean;
  /**
   * Which of the agent's own agents it is about, such as `plan` of
   * `OpenCode`; empty for all of them.
   */
  own_agents?: string[];
  /**
   * Whether it loads the skill there; with `own_copy`, only that no setting
   * turns that copy off. None with `unread`: it is not known.
   */
  on?: boolean | null;
  /**
   * It is about the project's own copy, which a change of the global one
   * leaves as it is. Whether the agent loads that copy is not known.
   */
  own_copy?: boolean;
  /**
   * The settings file that decides; none when no rule does.
   */
  file?: string | null;
  /**
   * The file could not be read, so a rule in it is not counted.
   */
  unread?: boolean;
  /**
   * It is about the agent's app, which still loads the skill: `file` turns
   * it off in the terminal only. With no file, only the app reads the
   * folder the skill is in.
   */
  app?: boolean;
}
/**
 * Fork provenance shown on a forked skill's detail header - see
 * `skill_fork_registry::ForkRecord`, which this is a read-only projection
 * of for the frontend.
 */
export interface ForkInfo {
  origin_tool: OriginTool;
  origin_source: string;
  repo: string;
  base_commit: string;
  forked_at: string;
  /**
   * It follows a repo but no installer put it there, so Un-fork keeps the text.
   */
  linked?: boolean;
}
/**
 * What is wrong with the skill and which agents load it, by the core
 * rules every surface shares (`skill_studio_core::skill_health`).
 */
export interface SkillHealth {
  /**
   * Broken problems first, then warnings.
   */
  problems: HealthProblem[];
  /**
   * Agents that load a live copy.
   */
  readers: AgentIdentity[];
}
/**
 * One problem with a skill.
 */
export interface HealthProblem {
  /**
   * Broken or warning.
   */
  level: "broken" | "warning";
  /**
   * What kind of problem.
   */
  code:
    | "broken_link"
    | "no_description"
    | "unreadable_header"
    | "header_warning"
    | "copies_differ"
    | "parked_copy_left_behind"
    | "linked_root"
    | "no_folder"
    | "hidden_code"
    | "reported_source"
    | "needs_missing_skill"
    | "home_path";
  /**
   * The copy it is about.
   */
  copy?: DeploymentId | null;
  /**
   * The other copy the problem names: the library copy a differing copy
   * is compared with, or the live copy next to a parked copy left behind.
   */
  other_copy?: DeploymentId | null;
  /**
   * For a header problem, the violation as the scan wrote it.
   */
  message: string;
}
/**
 * Per-skill use summary sent to the frontend.
 */
export interface SkillInvocationStats {
  /**
   * The skill's name.
   */
  skill: string;
  /**
   * Counted uses in the last 24 hours.
   */
  last_24_hours: number;
  /**
   * Counted uses in the last 7 days.
   */
  last_7_days: number;
  /**
   * Counted uses in the last 14 days.
   */
  last_14_days: number;
  /**
   * Counted uses in the last 30 days: every use in the history.
   */
  last_30_days: number;
  /**
   * The most recent use's timestamp in the last 30 days, RFC 3339.
   */
  last_used: string | null;
  /**
   * Use counts by full project path, over the last 30 days only. A git
   * worktree counts as its repository.
   */
  by_project_30_days: {
    [k: string]: number;
  };
  /**
   * Per-day use counts, "YYYY-MM-DD" (UTC), over the last 30 days.
   */
  by_day: {
    [k: string]: number;
  };
  /**
   * Use counts by harness id, over the last 30 days only.
   */
  by_harness_30_days: {
    [k: string]: number;
  };
  by_trigger_30_days: SkillTriggerCounts;
  /**
   * Hourly use buckets, grouped by (hour, harness, trigger, project),
   * over the last 30 days.
   */
  by_hour: SkillUseHour[];
}
/**
 * Use counts by trigger, over the last 30 days only.
 */
export interface SkillTriggerCounts {
  /**
   * Uses the user typed.
   */
  user: number;
  /**
   * Uses the model called as a tool.
   */
  agent: number;
  /**
   * Uses the model triggered by reading `SKILL.md` directly.
   */
  file_read: number;
}
/**
 * One hour's worth of uses for one (harness, trigger, project) combination,
 * for the Activity page's hourly heatmap and day details.
 */
export interface SkillUseHour {
  /**
   * Whole hours since the Unix epoch, UTC.
   */
  hour: number;
  /**
   * Which harness recorded these uses.
   */
  harness: string;
  /**
   * How these uses started.
   */
  trigger: "user" | "agent" | "file_read";
  /**
   * The project directory these uses happened in, if recorded; for a git
   * worktree, its repository.
   */
  project_path: string | null;
  /**
   * Counted uses in this hour for this (harness, trigger, project).
   */
  count: number;
}
/**
 * Per-day use counts for the heatmap (date "YYYY-MM-DD" -> count), over
 * the last 30 days.
 */
export interface InvocationHeatmap {
  /**
   * Counted uses per day.
   */
  days: {
    [k: string]: number;
  };
}
/**
 * The latest background update-check result - see `skill_update_check`.
 */
export interface UpdateCheckSummary {
  checked_at: string | null;
  gh_status: string;
  message: string | null;
  updates_available: number;
  upstream_ahead: UpstreamAhead[];
}
/**
 * A source repo that is a fork whose original repo has commits the fork
 * does not. Shown as a note in the skill detail header; no file changes.
 */
export interface UpstreamAhead {
  /**
   * The fork the skill is installed from, `owner/repo`.
   */
  repo: string;
  /**
   * The original repo, `owner/repo`.
   */
  upstream_repo: string;
  /**
   * Commits the original has that the fork does not.
   */
  behind_by: number;
  /**
   * GitHub page listing those commits.
   */
  compare_url: string;
  /**
   * Lifecycle owner ids of every installed skill from this repo, sorted.
   * The frontend matches a skill's deployments against these, because a
   * dotagents-only install has no lock-file `source` to compare.
   */
  owner_ids: string[];
}
export interface BackgroundStatus {
  revision: number;
  tasks: BackgroundTaskStatus[];
}
export interface BackgroundTaskStatus {
  worker: BackgroundWorker;
  running: boolean;
  last_started_at: string | null;
  last_finished_at: string | null;
  last_error: string | null;
}
/**
 * Agent target with paths resolved
 */
export interface AgentTarget {
  id: AgentId;
  name: string;
  project_path: string;
  global_path: string;
}
/**
 * What the Add Skill sheet needs before it can pick sensible defaults.
 */
export interface AddMethodDefaults {
  /**
   * Whether `npx` (what every dotagents command shells out to) resolves
   * on `PATH` - dotagents can't run at all without it.
   */
  dotagents_installed: boolean;
  /**
   * Whether the skills.sh global lock file exists - skills.sh has been used
   * to install at least one skill on this machine before.
   */
  has_skill_lock: boolean;
  /**
   * Every first-class agent whose own config directory exists on this
   * machine, in `AgentId`'s declaration order - see `harness_config_dirs`.
   */
  installed_harnesses: AgentId[];
  /**
   * Whether the install scope's `.claude/skills` is a symlink that resolves
   * to the same scope's `.agents/skills` - true when Claude Code already
   * reads the shared folder on its own, false when it's a real directory,
   * a link to any other folder, or doesn't exist yet.
   */
  claude_reads_shared_folder: boolean;
}
/**
 * Paginated response to return to frontend
 */
export interface PaginatedSkillsResponse {
  skills: SkillSearchResult[];
  has_more: boolean;
}
/**
 * Search result from skills.sh API
 */
export interface SkillSearchResult {
  id: string;
  name: string;
  description: string | null;
  installs: number;
  top_source: string | null;
  author: string | null;
  tags: string[] | null;
}
/**
 * skills.sh v1 skill details, including the skill's markdown body.
 */
export interface SkillDetails {
  id: string;
  source: string;
  slug: string;
  installs: number;
  hash: string;
  /**
   * SKILL.md (or AGENTS.md fallback) contents, when the payload has one.
   */
  skill_md: string | null;
}
/**
 * One installed skills.sh skill to look up: the lock file's `source`
 * (`owner/repo`) and the skill's name (its slug under that source).
 */
export interface InstallCountKey {
  source: string;
  name: string;
}
/**
 * The skills.sh install count for one `InstallCountKey`; `installs` is
 * `None` when the lookup failed or the skill is unknown to skills.sh.
 */
export interface InstallCount {
  source: string;
  name: string;
  installs: number | null;
}
/**
 * `add_skill`'s request - see `AddSkillSheet`.
 */
export interface AddSkillRequest {
  source: ParsedSkillSource;
  method: AddMethod;
  destination: SkillDestination;
  agents: AgentId[];
  scope: InstallScope;
  project_path: string | null;
  /**
   * Link or copy into each chosen harness folder that is not the shared
   * folder. Ignored when the choice writes one folder only.
   */
  link_mode: "link" | "copy";
}
/**
 * A parsed "Source" field from the add-skill sheet - see
 * `src/lib/skill-source-parse.ts`'s `parseSkillSource`, which produces this
 * exact shape on the frontend. `#[serde(rename_all = "camelCase")]` so the
 * two sides agree on field names without either translating the other.
 */
export interface ParsedSkillSource {
  kind: ParsedSkillSourceKind;
  repo: string | null;
  path: string | null;
  ref: string | null;
  skillName: string | null;
  url: string | null;
  localPath: string | null;
}
/**
 * `add_skills`' request: one source, and the skill folders picked out of it
 * by the Add-skill sheet's picker (see `github_skill_listing`). Every other
 * field means exactly what it does on `AddSkillRequest`.
 */
export interface AddSkillsRequest {
  source: ParsedSkillSource;
  skills: GithubSkillEntry[];
  method: AddMethod;
  destination: SkillDestination;
  agents: AgentId[];
  scope: InstallScope;
  project_path: string | null;
  /**
   * Link or copy into each chosen harness folder that is not the shared
   * folder. Ignored when the choice writes one folder only.
   */
  link_mode: "link" | "copy";
}
/**
 * One skill folder inside a repo: `path` is repo-relative and `""` for a
 * `SKILL.md` at the repo root.
 */
export interface GithubSkillEntry {
  name: string;
  path: string;
}
/**
 * One skill's outcome in an `add_skills` batch. A failure never stops the
 * rest of the batch, so exactly one of `result`/`error` is set per entry.
 */
export interface AddSkillOutcome {
  name: string;
  result: AddSkillResult | null;
  error: string | null;
}
/**
 * `add_skill`'s result.
 */
export interface AddSkillResult {
  name: string;
  already_installed?: boolean;
  tool: string;
  command: string;
  deployments_created: string[];
  /**
   * Set when the install itself succeeded but a link or copy step had a
   * problem - the skill is on disk and usable. The sheet shows this as a
   * warning toast rather than treating the whole request as failed.
   */
  warning: string | null;
}
/**
 * What the user pasted. `name` and `description` fill the frontmatter only
 * when `text` has none of its own.
 */
export interface PastedSkillDraft {
  text: string;
  name: string;
  description: string;
}
/**
 * The SKILL.md a draft becomes, and what the validator says about it.
 */
export interface PastedSkillCheck {
  /**
   * `false` when the pasted text has no `---` frontmatter, so the sheet
   * asks for a name and a description.
   */
  has_frontmatter: boolean;
  name: string | null;
  description: string | null;
  /**
   * `validate_skill`'s violations, the same strings a scanned skill shows.
   */
  problems: string[];
  /**
   * `false` when the file has no usable folder name, no description, or
   * frontmatter that does not parse.
   */
  can_save: boolean;
}
/**
 * `create_pasted_skill`'s request: the draft plus the agents the sheet
 * would tick for a Global Universal install (`defaultSharedInstallAgents`).
 */
export interface CreatePastedSkillRequest {
  draft: PastedSkillDraft;
  agents: AgentId[];
  /**
   * Link or copy into each chosen harness folder that is not the shared
   * folder. Ignored when the choice writes one folder only.
   */
  link_mode: "link" | "copy";
}
/**
 * `list_github_skills`'s result. `commit` is the tree's own sha, which the
 * copy install pins to; `truncated` is GitHub's own flag for a tree too
 * large to return in one response.
 */
export interface GithubSkillListing {
  repo: string;
  git_ref: string;
  commit: string | null;
  skills: GithubSkillEntry[];
  truncated: boolean;
}
/**
 * One forked skill's provenance, enough to reinstall it from its origin
 * (`unfork_skill`) or to fetch its upstream at a specific commit
 * (`pull_fork_upstream`).
 */
export interface ForkRecord {
  /**
   * Global Universal deployment detached by this fork. Empty only for a
   * legacy record, which callers must resolve by its exact local path.
   */
  deployment_id?: string;
  /**
   * The global shared folder that contains local edits.
   */
  skill_dir?: string;
  /**
   * RFC 3339 creation time.
   */
  forked_at: string;
  /**
   * Which CLI a forked skill was originally managed by.
   */
  origin_tool: "dotagents" | "skills-sh";
  /**
   * The exact source string the owning CLI would reinstall from -
   * `agents.lock`'s `source` for dotagents, the lock file's `source` for
   * skills.sh.
   */
  origin_source: string;
  /**
   * Git source, or a GitHub slug for desktop-created records.
   */
  repo: string;
  /**
   * Skill folder relative to the Git repository root.
   */
  path: string;
  /**
   * The `ref` dotagents had declared for this skill, if any. `None` for
   * skills.sh forks and unpinned dotagents forks.
   */
  declared_ref: string | null;
  /**
   * The commit the local copy was last synced from - the "base"
   * `pull_fork_upstream` diffs against to tell an edited file from an
   * untouched one, merging line by line where both sides
   * changed.
   */
  base_commit: string;
  /**
   * When Pull last moved `base_commit`. An update check made before then
   * compared an older version.
   */
  pulled_at?: string | null;
  /**
   * True for a skill that no installer manages and that follows this repo.
   * `origin_tool` then only says which kind of pack lists it, and Un-fork
   * stops following instead of reinstalling.
   */
  linked?: boolean;
}
/**
 * What changed when the saved fork, local edits and upstream were compared.
 */
export interface PullResult {
  /**
   * Undo event. A pull at the current base writes no event.
   */
  event_id?: EventId | null;
  /**
   * Previous upstream revision.
   */
  from_commit: string;
  /**
   * Newly checked upstream revision.
   */
  to_commit: string;
  /**
   * Files that received an upstream edit.
   */
  merged: string[];
  /**
   * Relative files to resolve: in `draft` when it is set, otherwise files
   * both sides changed that Pull could not fully merge, such as an image or
   * one where `keep_mine` chose the local lines.
   */
  conflicts: string[];
  /**
   * Files introduced upstream.
   */
  added: string[];
  /**
   * Unedited files removed upstream.
   */
  removed: string[];
  /**
   * Count of files whose local and upstream contents agree.
   */
  unchanged: number;
  /**
   * Set when edits overlap. The skill is unchanged until the draft is
   * resolved and pulled again.
   */
  draft?: PullDraft | null;
  /**
   * Set when the skill changed and chezmoi keeps it: the commands that bring
   * the update into its source, and the templates to edit by hand.
   */
  dotfiles_steps?: string | null;
  /**
   * An already-current result, what `keep_mine` did, or a desktop editor error.
   */
  message: string | null;
}
/**
 * The three versions to resolve a pull from.
 */
export interface PullDraft {
  /**
   * The merged skill. Resolve the conflict markers in this folder.
   */
  folder: string;
  /**
   * Upstream as this fork last took it.
   */
  old_upstream: string;
  /**
   * Upstream now.
   */
  new_upstream: string;
  /**
   * Instructions for the agent or person who resolves the draft.
   */
  how_to_resolve: string;
}
export interface FrontmatterRepairPreview {
  deployment_id: string;
  path: string;
  scope: string;
  reason: string;
  kind: FrontmatterRepairKind;
  /**
   * Set once the user picked a side of an invocation conflict.
   */
  choice: InvocationConflictChoice | null;
  expected_content_fingerprint: string;
  proposal_id: string;
  original_content: string;
  proposed_content: string;
  allowed_apply_modes: FrontmatterRepairApplyMode[];
}
/**
 * One row of the event log, projected for the Activity view's History
 * section - see `event_store::EventRow` and `event_commands::list_skill_events`.
 */
export interface SkillEventDto {
  /**
   * Whether files covered by an invocation Undo have changed since the action.
   */
  drift?: DriftState | null;
  /**
   * The install method when it changes the action shown in Activity.
   */
  method?: string | null;
  /**
   * Undo pinned this skill to the saved revision after its upstream folder changed.
   */
  pinned_commit?: string | null;
  id: string;
  ts: string;
  kind: string;
  skill: string;
  harness: string | null;
  scope: string | null;
  project_path: string | null;
  status: string;
  /**
   * True when this event has an inverse, hasn't already been undone, and
   * its status is one a restore makes sense for.
   */
  restorable: boolean;
  /**
   * False when force restore could cross an independent Copy boundary.
   */
  force_restorable: boolean;
  /**
   * Why Undo is unavailable when a completed backup has expired.
   */
  restore_unavailable_reason?: string | null;
  reverted_by: string | null;
  /**
   * Absolute path to this event's backup directory, for a "Reveal in
   * Finder" action - `None` when the event backed up nothing.
   */
  backup_path?: string | null;
}
/**
 * One skill in a pack record: `name` is its directory name, `path` is the
 * deployment directory it was bundled from.
 */
export interface PackMember {
  name: string;
  path: string;
}
/**
 * Input for `pack_list`.
 */
export interface PackListRequest {
  /**
   * Only this tracked project. Absent: the home and every tracked project.
   */
  project_path: string | null;
  /**
   * Ask each git source for its newest commit and skills. Off by default:
   * without it the call reads local files only.
   */
  remote: boolean;
}
/**
 * Result of `pack_list` and `pack_show`.
 */
export interface PackReport {
  /**
   * Packs by kind, source, and pin.
   */
  packs: Pack[];
  /**
   * One line for a person or agent.
   */
  summary: string;
}
/**
 * One source that ships installed skills.
 */
export interface Pack {
  /**
   * `owner/repo`, git URL, npm package, or `plugin@marketplace`.
   */
  source: string;
  /**
   * The tool that installed it.
   */
  kind: "skills_sh" | "npm" | "dotagents" | "plugin";
  /**
   * Git URL the remote check uses.
   */
  git_url: string | null;
  /**
   * Branch, tag, commit, or plugin version the install is pinned to.
   */
  ref_pin: string | null;
  /**
   * A shell command a teammate can use to install this pack. Included in pack details.
   */
  install_command?: string | null;
  /**
   * Commands the owning agent runs to update this pack. Skill Studio does not run them.
   */
  update_commands: string[];
  /**
   * Scopes with at least one skill of this pack.
   */
  scopes: RootScope[];
  /**
   * Installed skills, by scope and name.
   */
  skills: PackSkill[];
  /**
   * Upstream skills that are not installed. Empty without a remote check.
   */
  new_upstream: string[];
  /**
   * Subagents upstream ships that `npx skills` does not install, for a
   * skills.sh pack after a remote check. dotagents `[[subagents]]` installs them.
   */
  subagents_not_installed?: string[];
  /**
   * Skills with local edits.
   */
  edited_count: number;
  /**
   * Skills behind upstream.
   */
  behind_count: number;
  /**
   * Remote check result.
   */
  remote:
    | {
        state: "not_checked";
      }
    | {
        state: "no_git_source";
      }
    | {
        state: "pinned_to_commit";
      }
    | {
        state: "checked";
        /**
         * Upstream commit the check compared against.
         */
        commit: string;
      }
    | {
        state: "failed";
        /**
         * Git's own message.
         */
        reason: string;
      };
  /**
   * The source this pack's skills moved away from with
   * `pack_switch_source`, such as the repo the pack's source is a fork
   * of, and how the pack compares with it. Absent for a pack that never
   * moved.
   */
  original: PackOriginal | null;
  /**
   * One line for a person or agent.
   */
  summary: string;
}
/**
 * One installed skill of a pack, at one scope.
 */
export interface PackSkill {
  /**
   * Skill name.
   */
  name: string;
  /**
   * Declared dotagents plugin that supplied this copy, if any.
   */
  plugin_name?: string | null;
  /**
   * Where a root lives.
   */
  scope:
    | {
        scope: "global";
      }
    | {
        scope: "project";
        project: ProjectRef;
      };
  /**
   * Installed folder, when one is on disk.
   */
  path: string | null;
  /**
   * Agents that load this skill at this scope.
   */
  agents: string[];
  /**
   * The folder differs from the hash its lock recorded. Absent: no hash to compare.
   */
  edited: boolean | null;
  /**
   * Upstream has a different version, or the pack is pinned to a commit
   * that is not the installed one. Absent: no remote check, or no answer.
   */
  behind: boolean | null;
  /**
   * How the source changed automatic invocation in SKILL.md.
   */
  invocation_change?: string | null;
  /**
   * This local skill follows the pack through a three-way Pull.
   */
  forked?: boolean;
}
/**
 * The source a pack moved away from, and how the pack compares with it.
 */
export interface PackOriginal {
  /**
   * The source the pack's skills came from before they moved to the
   * pack's own source.
   */
  source: string;
  /**
   * `checked` only when the remote check read both the pack's own source
   * and the original; otherwise the state of the read that did not happen
   * or failed, and the two lists are empty.
   */
  remote:
    | {
        state: "not_checked";
      }
    | {
        state: "no_git_source";
      }
    | {
        state: "pinned_to_commit";
      }
    | {
        state: "checked";
        /**
         * Upstream commit the check compared against.
         */
        commit: string;
      }
    | {
        state: "failed";
        /**
         * Git's own message.
         */
        reason: string;
      };
  /**
   * Installed skills whose folder in the original differs from the
   * folder in the pack's own source: one of the two changed it.
   */
  differs: string[];
  /**
   * Skills of the original that the pack's own source does not have.
   */
  not_in_source: string[];
}
/**
 * Restore the project copy of a pack without changing global installations.
 */
export interface PackRestoreRequest {
  /**
   * A project in the runtime scope.
   */
  project_path: string;
  /**
   * Agent folders to link (`claude-code`, `codex`, ...). Empty selects the shared folder used by Universal agents.
   */
  agents: AgentIdentity[];
  /**
   * Preview without writing to the selected project or recording an event.
   */
  dry_run: boolean;
}
/**
 * Input for `pack_add`.
 */
export interface PackAddRequest {
  /**
   * Git source as `npx skills add` takes it: `owner/repo` or a git URL.
   */
  source: string;
  /**
   * Skills to install. Empty: every skill of the pack that is not
   * installed yet, which needs git access to list them.
   */
  skills: string[];
  /**
   * Branch, tag, or commit to pin the pack to.
   */
  ref_pin: string | null;
  /**
   * Agents to link, in the `skills` CLI's `--agent` spelling. Every skill
   * also gets the shared `.agents/skills` copy that update and remove use.
   * Empty: the shared copy only.
   */
  harnesses: AgentIdentity[];
  /**
   * Install into this tracked project. Absent: the home.
   */
  project_path: string | null;
  /**
   * Return the plan and change nothing.
   */
  dry_run: boolean;
}
/**
 * Input for `pack_update`. Give `source`, `skills` or both, or `all` alone.
 */
export interface PackUpdateRequest {
  /**
   * Pack source as `pack_list` reports it.
   */
  source: string | null;
  /**
   * Update every installed pack.
   */
  all: boolean;
  /**
   * Only these skills, by name. Without `source`, from any pack.
   */
  skills: string[];
  /**
   * Only this tracked project. Absent: the home and every tracked project.
   */
  project_path: string | null;
  /**
   * Return the plan and change nothing.
   */
  dry_run: boolean;
  /**
   * Also update skills with local edits, which the new files replace.
   * Undo puts the edits back.
   */
  overwrite_edits: boolean;
  /**
   * Also update skills from a source reported for malware. Set only after
   * the person saw the `reported_source` error and asked to update anyway.
   */
  allow_reported_source: boolean;
}
/**
 * Input for `pack_remove`.
 */
export interface PackRemoveRequest {
  /**
   * Pack source as `pack_list` reports it.
   */
  source: string;
  /**
   * Only this tracked project. Absent: the home and every tracked project.
   */
  project_path: string | null;
  /**
   * Return the plan and change nothing.
   */
  dry_run: boolean;
}
/**
 * Input for `pack_switch_source`.
 */
export interface PackSwitchSourceRequest {
  /**
   * Source shown in the installed pack list.
   */
  source: string;
  /**
   * Git source to install the skills from instead, usually your fork of
   * the pack: `owner/repo` or a git URL, with `#ref` to pin a branch or tag.
   */
  to: string;
  /**
   * Only these skills of the pack. Empty: every skill of the pack.
   */
  skills: string[];
  /**
   * Only this tracked project. Absent: the home and every tracked project.
   */
  project_path: string | null;
  /**
   * Return the plan and change nothing.
   */
  dry_run: boolean;
}
/**
 * Result of `pack_add`, `pack_update`, and `pack_remove`.
 */
export interface PackActionReport {
  /**
   * The call changed nothing.
   */
  dry_run: boolean;
  /**
   * One step per skill.
   */
  steps: PackStep[];
  /**
   * Skills left out of `steps` because their source has nothing newer.
   */
  up_to_date?: number;
  /**
   * One line for a person or agent.
   */
  summary: string;
}
/**
 * One skill in a pack action.
 */
export interface PackStep {
  /**
   * Pack source.
   */
  source: string;
  /**
   * Skill name.
   */
  skill: string;
  /**
   * Where a root lives.
   */
  scope:
    | {
        scope: "global";
      }
    | {
        scope: "project";
        project: ProjectRef;
      };
  /**
   * The agent whose own folder holds the skill's only copy. Absent for
   * the shared copy.
   */
  agent?: AgentIdentity | null;
  /**
   * What the step does.
   */
  action: "install" | "update" | "remove" | "pull_upstream" | "switch_source";
  /**
   * How this planned update changes automatic invocation in SKILL.md.
   */
  invocation_change?: string | null;
  /**
   * Where the step is.
   */
  state:
    | {
        state: "planned";
      }
    | {
        state: "done";
        /**
         * History event id (ULID string).
         *
         * Invariant: lexical order equals creation order inside one store.
         */
        event_id: string;
      }
    | {
        state: "skipped";
        /**
         * Why, in one sentence.
         */
        reason: string;
      }
    | {
        state: "failed";
        /**
         * Stable code of the failure.
         */
        code:
          | "invalid_request"
          | "not_found"
          | "internal"
          | "invalid_scope"
          | "ambiguous_target"
          | "unsupported"
          | "backup_expired"
          | "execution_failed"
          | "io"
          | "scope_busy"
          | "stale_proposal"
          | "drift_conflict"
          | "ownership_changed"
          | "already_reverted"
          | "recovery_pending"
          | "incomplete"
          | "cancelled"
          | "reported_source"
          | "registry_unreachable";
        /**
         * The per-skill op's message, with any child process output.
         */
        reason: string;
      };
  /**
   * Relative paths to resolve in a skipped fork's draft, or that both
   * sides changed and a finished pull could not merge.
   */
  conflicts?: string[];
  /**
   * The change that an update recorded and that left this skill as it was.
   */
  unchanged_by?: EventId | null;
}
/**
 * Input for `pack_export`.
 */
export interface PackExportRequest {
  /**
   * Absolute folder to create the pack in. It must not exist yet, or be
   * an empty folder.
   */
  dir: string;
  /**
   * Installed skills to put in the pack.
   */
  skills: string[];
  /**
   * Where the pack will live, as `owner/repo` or a git URL, for the
   * README's install lines. Absent: the lines say `<owner>/<repo>`.
   */
  source: string | null;
  /**
   * Take each skill's copy from this project, as the other pack ops
   * take `project_path`. Absent: the home.
   */
  project_path: string | null;
  /**
   * Return the plan and write nothing.
   */
  dry_run: boolean;
}
/**
 * Result of `pack_export`.
 */
export interface PackExportReport {
  /**
   * The call wrote nothing.
   */
  dry_run: boolean;
  /**
   * The pack folder.
   */
  dir: string;
  /**
   * One entry per skill, in request order.
   */
  skills: PackExportSkill[];
  /**
   * Every file written, or to write on a dry run, relative to `dir`.
   */
  files: string[];
  /**
   * The command that installs every skill of the pack once it is pushed.
   */
  install_command: string;
  /**
   * One line for a person or agent.
   */
  summary: string;
}
/**
 * One skill in the pack.
 */
export interface PackExportSkill {
  /**
   * Skill name, and its folder under `skills/`.
   */
  skill: string;
  /**
   * The installed copy its files come from.
   */
  from: string;
  /**
   * How many files it holds.
   */
  files: number;
}
/**
 * One recorded skill use from a harness's own session history.
 */
export interface SkillInvocation {
  /**
   * The skill's name, as recorded by the harness (may carry a
   * `prefix:base` plugin qualifier).
   */
  skill: string;
  /**
   * Which harness recorded this use - an [`AgentId`](crate::identity::AgentId)
   * wire name, e.g. [`AgentId::CLAUDE_CODE`](crate::identity::AgentId::CLAUDE_CODE).
   */
  harness: string;
  /**
   * How the use started.
   */
  trigger: "user" | "agent" | "file_read";
  /**
   * When the use happened.
   */
  at: string;
  /**
   * The project directory the use happened in, if the harness recorded one.
   */
  project_path: string | null;
  /**
   * The harness's own session id, used to dedupe file reads. Not every
   * harness records one.
   */
  session?: string | null;
  /**
   * Session identity for CLI/MCP usage; desktop counts use the native session.
   */
  use_session?: string | null;
}
/**
 * Update or remove one deployment, or every deployment of one owner.
 */
export interface LifecycleTarget {
  deployment_id?: string | null;
  owner_id?: string | null;
}
/**
 * Folders added or excluded from project discovery, as recorded under the
 * `projects` key of `~/.agents/skill-studio.json`.
 */
export interface TrackedProjects {
  /**
   * Folders discovery should cover even when it would not find them on
   * its own.
   */
  added: string[];
  /**
   * Folders discovery should skip even when it would otherwise find
   * them.
   */
  excluded: string[];
}
/**
 * One discovery harness's on/off switch, as Settings shows it. `enabled:
 * false` means project discovery no longer reads that harness's own project
 * history (Codex's `config.toml`, Claude Code's transcripts, ...) when
 * looking for folders to add.
 */
export interface DiscoverySourceSetting {
  harness: string;
  enabled: boolean;
}
/**
 * One row of the Settings "Project folders" card.
 */
export interface ProjectFolder {
  /**
   * The path as the caller or the file gave it, same as
   * `SkillSnapshot::projects` - deployments' `project_path` compares
   * against this exact string.
   */
  path: string;
  source: ProjectFolderSource;
  /**
   * True when the path no longer exists on disk - shown as "Folder not
   * found" instead of being dropped, since a folder the user added by
   * hand shouldn't disappear from the list without a trace.
   */
  missing: boolean;
  /**
   * How many git worktrees of this folder the row stands for.
   */
  worktrees: number;
  /**
   * `None` for a plain folder; for a `*`-suffixed pattern, how many of
   * its currently matching folders are in the resolved set. A pattern
   * gets one row of its own instead of one row per matched folder.
   */
  matches: number | null;
}
/**
 * One command's health over the rollup window (see [`crate::health::health_rollup`]):
 * how often it ran, how often it failed, and how long it took.
 */
export interface CommandHealth {
  /**
   * The command name, as recorded in `timing.jsonl`.
   */
  command: string;
  /**
   * Calls within the window.
   */
  count: number;
  /**
   * Calls within the window whose outcome was `"error"`.
   */
  failures: number;
  /**
   * Median elapsed milliseconds, nearest-rank.
   */
  p50_ms: number;
  /**
   * 95th-percentile elapsed milliseconds, nearest-rank.
   */
  p95_ms: number;
  /**
   * The most recent failing call's error text, if any failed.
   */
  last_error: string | null;
}
/**
 * The method and harnesses the last successful install saved, or the
 * environment default when nothing has been saved yet.
 */
export interface InstallPreferences {
  /**
   * The saved or defaulted method.
   */
  method: "copy" | "dotagents" | "skills_sh";
  /**
   * The saved or defaulted harnesses.
   */
  harnesses: AgentIdentity[];
  /**
   * `false` when `method`/`harnesses` are an environment default rather
   * than a saved preference (no install has completed on this scope
   * yet).
   */
  saved: boolean;
}
/**
 * Result of the `harnesses` operation: one detection row per first-class
 * harness.
 */
export interface HarnessReport {
  /**
   * Rows, one per [`builtin_adapters`] harness, in that order.
   */
  harnesses: HarnessDetection[];
}
/**
 * Runtime detection facts for one harness: proven, not guessed.
 */
export interface HarnessDetection {
  /**
   * Kebab-case harness identifier, for example `claude-code` or `opencode`.
   *
   * Legacy spellings are normalized at input boundaries.
   */
  id: string;
  /**
   * Display name shown to a person.
   */
  display_name: string;
  /**
   * Derived state.
   */
  state: "not_found" | "data_only" | "installed" | "configured" | "used";
  /**
   * Resolved executable path, when found on `PATH`.
   */
  executable: string | null;
  /**
   * False for an executable found only in a fallback directory.
   */
  executable_on_path: boolean | null;
  version: DetectedString;
  install_method: DetectedString1;
  /**
   * The vendor config file exists under the home root.
   */
  configured: boolean;
  /**
   * A session or transcript record exists under the home root.
   */
  used: boolean;
}
/**
 * Version, proven by `<bin> --version`.
 */
export interface DetectedString {
  /**
   * The value, when proven.
   */
  value: string | null;
  evidence: Evidence;
}
/**
 * Where the value came from, or why it is `Unknown`.
 */
export interface Evidence {
  /**
   * URL or document reference.
   */
  source: string;
  /**
   * Confidence level.
   */
  confidence: "verified-from-docs" | "inferred" | "unknown";
}
/**
 * Install method from vendor metadata, or inferred from the executable path.
 */
export interface DetectedString1 {
  /**
   * The value, when proven.
   */
  value: string | null;
  evidence: Evidence;
}
/**
 * The first-run screen's saved choice, round-tripped through the registry.
 * Kept small and documented per unit 3.2's issue: unit 4.4 reads `kept` to
 * decide which harnesses the rest of the app still shows.
 */
export interface HarnessesChoice {
  /**
   * Catalog ids (`AgentId::as_str()`, e.g. `"claude-code"`) of the rows
   * the user kept on the first-run screen.
   */
  kept: string[];
  /**
   * Whether the user opted in to searching harness history (Codex
   * `config.toml` trust rows, Claude Code transcripts, ...) for project
   * folders, mirroring the per-harness discovery switch in
   * `docs/flows.md`.
   */
  search_project_folders: boolean;
  /**
   * RFC 3339 timestamp of the save, for a support report; not read by any
   * decision in the app.
   */
  saved_at: string;
}
/**
 * Result of `fix_skill`.
 */
export interface FixSkillOutcome {
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * Repairs written.
   */
  applied: FixApplied[];
  /**
   * Issues named but not repaired, with their paths.
   */
  unrepaired: UnrepairedIssue[];
  /**
   * Conflicts found; the app opens both paths in the user's editor.
   */
  conflicts: ConflictSummary[];
}
/**
 * One issue `fix_skill` found but could not repair, named with its path so
 * the caller can show it rather than a generic toast.
 */
export interface UnrepairedIssue {
  /**
   * Path of the offending file or folder, when the issue names one.
   */
  path: string;
  /**
   * Message for a person.
   */
  message: string;
  /**
   * Stable category a caller can branch on instead of `message`.
   */
  kind: "link" | "frontmatter" | "other";
}
/**
 * One pair of differing copies: never merged, named for the caller to open
 * side by side in the user's editor.
 */
export interface ConflictSummary {
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * One-line summary for a person.
   */
  message: string;
  /**
   * First copy's path.
   */
  path_a: string;
  /**
   * Second copy's path.
   */
  path_b: string;
}
/**
 * Result of `park`.
 */
export interface ParkOutcome {
  /**
   * The event written by this request. A copy that already lives in the
   * parked folder needs no new event.
   */
  event_id?: EventId | null;
  /**
   * The requested copy was already in its parked folder.
   */
  already_parked?: boolean;
  /**
   * Opaque deployment id.
   */
  deployment_id: string;
  /**
   * Where the directory now lives, under the parked root.
   */
  parked_path: string;
  /**
   * Notes for the caller; never a reason the park failed. An adapter that
   * ran `park_check` first puts its git warning here.
   */
  warnings?: string[];
  /**
   * What the open sessions of the agent whose folder it is do now. Absent
   * for the Universal folder, which many agents read, and when nothing moved.
   */
  open_sessions?: OpenSessions | null;
}
/**
 * Skills to park after all names pass validation.
 */
export interface BatchParkRequest {
  /**
   * Names in the order they will be parked, at most 100.
   */
  skills: SkillName[];
}
/**
 * Results in the requested order. Each newly parked copy has its own event id.
 */
export interface BatchParkOutcome {
  /**
   * One normal park result per skill.
   */
  items: ParkOutcome[];
  /**
   * Item that failed after validation, when a runtime error stopped the batch.
   */
  failure: BatchFailure | null;
  /**
   * Items skipped after the failure.
   */
  not_tried: SkillName[];
}
/**
 * The failed item and its error. Earlier items keep their normal results.
 */
export interface BatchFailure {
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  error: ErrorEntry;
}
/**
 * Reason the item failed.
 */
export interface ErrorEntry {
  /**
   * Current lease holder, when known. Its age is a duration in seconds and nanoseconds.
   */
  busy?: LeaseBusy | null;
  /**
   * Stable code.
   */
  code:
    | "invalid_request"
    | "not_found"
    | "internal"
    | "invalid_scope"
    | "ambiguous_target"
    | "unsupported"
    | "backup_expired"
    | "execution_failed"
    | "io"
    | "scope_busy"
    | "stale_proposal"
    | "drift_conflict"
    | "ownership_changed"
    | "already_reverted"
    | "recovery_pending"
    | "incomplete"
    | "cancelled"
    | "reported_source"
    | "registry_unreachable";
  /**
   * Human-readable message. It can quote names and paths from disk.
   */
  message: string;
  /**
   * Display path relative to the scope home, when there is one.
   */
  path: string | null;
  /**
   * Third-party text behind the error, such as child process stderr.
   */
  detail?: string | null;
}
/**
 * Who holds a lease a [`ErrorCode::ScopeBusy`] error bounced off.
 *
 * A [`LeaseProvider`](crate::ports::LeaseProvider) fills this in when it
 * finds the lease already held; a caller decides whether to retry or
 * surface the holder to a person.
 */
export interface LeaseBusy {
  /**
   * Process id of the current holder.
   */
  pid: number;
  age: Duration;
}
/**
 * How long the holder has held the lease so far.
 */
export interface Duration {
  secs: number;
  nanos: number;
}
/**
 * Results of turning a batch of parked skills on.
 */
export interface BatchUnparkOutcome {
  /**
   * One normal unpark result per skill, in request order.
   */
  items: UnparkOutcome[];
  /**
   * Item that failed after validation, when a runtime error stopped the batch.
   */
  failure: BatchFailure | null;
  /**
   * Items skipped after the failure.
   */
  not_tried: SkillName[];
}
/**
 * Result of `unpark`.
 */
export interface UnparkOutcome {
  /**
   * History event id (ULID string).
   *
   * Invariant: lexical order equals creation order inside one store.
   */
  event_id: string;
  /**
   * Opaque deployment id.
   */
  deployment_id: string;
  /**
   * Where the directory now lives: the folder it was parked from.
   */
  restored_path: string;
  /**
   * What the open sessions of the agent whose folder it is do now. Absent
   * for the Universal folder, which many agents read, and when the agent's
   * own settings still turn the skill off.
   */
  open_sessions?: OpenSessions | null;
}
/**
 * Result of `park_check`.
 */
export interface ParkCheck {
  /**
   * True when the copy sits in a git work tree and git lists a file under
   * it, so moving or removing it shows as deleted files in that repo.
   * False when git is missing, the folder is not in a repo, or git does
   * not track it (untracked or ignored). `None` when the check could not
   * run: on macOS without the command line tools, `git` is a stub that
   * opens an install dialog, so it is not run.
   */
  git_tracked: boolean | null;
  /**
   * The project the copy belongs to, when it is a project copy.
   */
  project: string | null;
}
/**
 * Result of `split`.
 */
export interface SplitOutcome {
  /**
   * History event id (ULID string).
   *
   * Invariant: lexical order equals creation order inside one store.
   */
  event_id: string;
  /**
   * Opaque deployment id.
   */
  deployment_id: string;
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * One entry per chosen harness.
   */
  copies: SplitCopy[];
  /**
   * Links into the Universal folder that were removed.
   */
  removed_links: string[];
  /**
   * Where the Universal folder was moved (quarantine), kept for undo.
   */
  quarantine_path: string;
  /**
   * Plain-language note: `npx skills update` updates only a Universal
   * copy, so these copies no longer get updates from it.
   */
  update_note: string;
}
/**
 * One folder `split` wrote.
 */
export interface SplitCopy {
  /**
   * Kebab-case harness identifier, for example `claude-code` or `opencode`.
   *
   * Legacy spellings are normalized at input boundaries.
   */
  harness: string;
  /**
   * The copy's folder.
   */
  path: string;
}
/**
 * Result of `turn_off_for_agent`.
 */
export interface AgentOffOutcome {
  /**
   * The event Activity can undo. `None` when the skill was already off.
   */
  event_id: EventId | null;
  /**
   * Opaque deployment id.
   */
  deployment_id: string;
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * Kebab-case harness identifier, for example `claude-code` or `opencode`.
   *
   * Legacy spellings are normalized at input boundaries.
   */
  agent: string;
  /**
   * The agent's settings file that now hides the skill. `None` when the
   * agent has no such setting and a copy was parked instead.
   */
  settings_file: string | null;
  /**
   * Where `agent`'s copy now lives, under the parked root, if it was
   * parked.
   */
  parked_path: string | null;
  /**
   * What the agent's sessions that are already open do now. `None` when
   * the skill was already off.
   */
  open_sessions: OpenSessions | null;
  /**
   * Where the agent's settings have the skill otherwise after this.
   */
  exceptions?: SkillException[];
}
/**
 * Result of `turn_off_check`: what to show before the user confirms.
 */
export interface AgentOffCheck {
  /**
   * Set when `turn_off_for_agent` would refuse or change nothing.
   */
  refusal: AgentOffRefusal | null;
  /**
   * How it would turn the skill off.
   */
  way: "setting" | "park";
  /**
   * The agent's settings file the turn-off would edit.
   */
  settings_file: string | null;
  /**
   * Whether Git tracks the repo setting or folder this changes.
   * `None` for a personal setting or when Git could not be asked.
   */
  git_tracked: boolean | null;
  /**
   * The project the copy belongs to, when it is a project copy.
   */
  project: string | null;
  /**
   * Where the agent's settings have the skill otherwise after this.
   */
  exceptions?: SkillException[];
}
/**
 * Why `turn_off_for_agent` would write nothing.
 */
export interface AgentOffRefusal {
  /**
   * One plain line a person can act on.
   */
  reason: string;
  /**
   * True when parking the copy for every agent is the way out.
   */
  off_everywhere: boolean;
  /**
   * True when the skill is already off, so there is nothing to do.
   */
  already_off?: boolean;
}
/**
 * Result of `turn_on_for_agent`.
 */
export interface AgentOnOutcome {
  /**
   * The event Activity can undo. `None` when the skill was already on.
   */
  event_id: EventId | null;
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * Kebab-case harness identifier, for example `claude-code` or `opencode`.
   *
   * Legacy spellings are normalized at input boundaries.
   */
  agent: string;
  /**
   * The agent's settings file. `None` when a parked copy came back
   * instead.
   */
  settings_file: string | null;
  /**
   * Where the copy parked from the agent's folder is again, when an
   * earlier turn-off had parked it.
   */
  restored_path: string | null;
  /**
   * What the agent's sessions that are already open do now. `None` when
   * the skill was already on, or the agent's settings still turn it off.
   */
  open_sessions: OpenSessions | null;
  /**
   * Where the agent's settings have the skill otherwise after this.
   */
  exceptions?: SkillException[];
}
/**
 * Result of `restore_event`.
 */
export interface RestoreOutcome {
  /**
   * Undo pinned the restored skill because its upstream folder changed.
   */
  pinned_commit?: string | null;
  /**
   * True when a previous call already restored this event.
   */
  already_restored?: boolean;
  /**
   * History event id (ULID string).
   *
   * Invariant: lexical order equals creation order inside one store.
   */
  restore_event_id: string;
  /**
   * History event id (ULID string).
   *
   * Invariant: lexical order equals creation order inside one store.
   */
  reverted_event_id: string;
  /**
   * Paths put back.
   */
  restored_paths: string[];
  /**
   * The other changes of the same park, unpark or remove of several skills
   * that this undo also reverted, newest first. Their paths are in
   * `restored_paths`.
   */
  also_reverted?: EventId[];
  /**
   * Set when the undo turned a skill off or on for one agent. Of several
   * agents, the one whose open sessions need the most from the person.
   */
  agent_switch?: AgentSwitched | null;
}
/**
 * What an undo of a turn-off or turn-on left for the agent.
 */
export interface AgentSwitched {
  /**
   * Kebab-case harness identifier, for example `claude-code` or `opencode`.
   *
   * Legacy spellings are normalized at input boundaries.
   */
  agent: string;
  /**
   * The plugin whose copy it is. The user's own copy of the same name is
   * not changed.
   */
  plugin?: string | null;
  /**
   * Whether the skill is on for it now.
   */
  on: boolean;
  /**
   * What a session that is already open does after a skill is turned off or on.
   */
  open_sessions:
    | {
        state: "updated";
      }
    | {
        state: "terminal_updated";
      }
    | {
        state: "command";
        /**
         * Such as `/reload`.
         */
        command: string;
      }
    | {
        state: "restart";
      };
  /**
   * Where the agent's settings have the skill otherwise after this.
   */
  exceptions?: SkillException[];
}
/**
 * Result of `remove`.
 */
export interface RemoveOutcome {
  /**
   * History event id (ULID string).
   *
   * Invariant: lexical order equals creation order inside one store.
   */
  event_id: string;
  /**
   * Opaque deployment id.
   */
  deployment_id: string;
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * The removed folder's `TreeHash`, taken before the first write.
   */
  tree_hash_before: string;
  /**
   * Where the folder now lives under quarantine, for `Copy`/`Fork`
   * (never deleted - see `docs/flows.md`'s
   * Remove row). `None` for `Dotagents`/`SkillsSh`, whose own CLI deletes
   * the bytes directly, the same as it does for every other build's
   * remove today.
   */
  quarantine_path: string | null;
}
/**
 * Result of `update`.
 */
export interface UpdateOutcome {
  /**
   * History event id (ULID string).
   *
   * Invariant: lexical order equals creation order inside one store.
   */
  event_id: string;
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * Where its canonical folder lives.
   */
  deployment_path: string;
  /**
   * The tree's git tree SHA before this update.
   */
  tree_hash_before: string;
  /**
   * The tree's git tree SHA after this update.
   */
  tree_hash_after: string;
}
/**
 * Result of `update_all`: one [`UpdateAllItem`] per requested skill, in the
 * order each one finished (not the order requested), plus the message for
 * any that failed.
 */
export interface UpdateAllOutcome {
  /**
   * One entry per skill `update_all` was asked to refresh.
   */
  items: UpdateAllItem[];
  /**
   * One message per failed skill name. Use each item’s error for failures on distinct copies.
   */
  errors: {
    [k: string]: string;
  };
  /**
   * Skills never started because the batch's cancel token was set; they
   * have no entry in `items` or `errors`.
   */
  not_run: SkillName[];
}
/**
 * One skill's result inside an `update_all` batch.
 */
export interface UpdateAllItem {
  /**
   * Lexical skill name: the directory name that holds `SKILL.md`.
   *
   * Invariant: two deployments with the same `SkillName` are the same skill,
   * even when their bytes differ. A symlink alias with another name is another
   * skill.
   */
  skill: string;
  /**
   * The updated copy, when this request succeeded.
   */
  outcome: UpdateOutcome | null;
  /**
   * Folder of the copy whose update failed, when the request identified one.
   */
  target_path?: string | null;
  /**
   * The specific refusal or failure for this request, including a child process's details.
   */
  error?: ErrorEntry1 | null;
}
/**
 * Wire form of a [`CoreError`], as carried by the result envelope.
 */
export interface ErrorEntry1 {
  /**
   * Current lease holder, when known. Its age is a duration in seconds and nanoseconds.
   */
  busy?: LeaseBusy | null;
  /**
   * Stable code.
   */
  code:
    | "invalid_request"
    | "not_found"
    | "internal"
    | "invalid_scope"
    | "ambiguous_target"
    | "unsupported"
    | "backup_expired"
    | "execution_failed"
    | "io"
    | "scope_busy"
    | "stale_proposal"
    | "drift_conflict"
    | "ownership_changed"
    | "already_reverted"
    | "recovery_pending"
    | "incomplete"
    | "cancelled"
    | "reported_source"
    | "registry_unreachable";
  /**
   * Human-readable message. It can quote names and paths from disk.
   */
  message: string;
  /**
   * Display path relative to the scope home, when there is one.
   */
  path: string | null;
  /**
   * Third-party text behind the error, such as child process stderr.
   */
  detail?: string | null;
}
/**
 * Result of `doctor`: one pass over every lifecycle invariant in
 * `docs/flows.md`, over the
 * whole scope (every root `scan` knows, every registry and lockfile
 * entry, the quarantine dirs, the journal), independent of any single
 * command's own rollback logic.
 */
export interface DoctorReport {
  /**
   * What Skill Studio needs on this Mac (Node.js, Git, the GitHub CLI,
   * network access), each with how to fix it. Empty for a fixture scope.
   */
  requirements: RequirementCheck[];
  /**
   * Estimated skill listing cost per harness and session scope.
   */
  listing_cost: ListingCost[];
  /**
   * Every violation found; empty means a healthy scope.
   */
  violations: DoctorViolation[];
  /**
   * Skills the pass examined for invariants 1-4 (link, registry,
   * lockfile, two-states); invariants 5 (quarantine) and 6 (journal)
   * check one directory and one journal each regardless of skill count,
   * so this does not add them in.
   */
  checked: number;
}
/**
 * The answer for one requirement.
 */
export interface RequirementCheck {
  /**
   * Which requirement.
   */
  id: "node" | "git" | "github_cli" | "network";
  /**
   * Its name for a person.
   */
  label: string;
  /**
   * The features that need it.
   */
  needed_for: string;
  /**
   * Whether it is met.
   */
  state: "ready" | "missing" | "too_old" | "not_signed_in" | "unreachable" | "not_checked";
  /**
   * The version found, when the tool reports one.
   */
  version?: string | null;
  /**
   * One line that says how to fix it. `None` when it is met.
   */
  fix?: string | null;
}
/**
 * Listing cost for one harness in one session scope.
 */
export interface ListingCost {
  /**
   * Kebab-case harness identifier, for example `claude-code` or `opencode`.
   *
   * Legacy spellings are normalized at input boundaries.
   */
  harness: string;
  /**
   * Where a root lives.
   */
  scope:
    | {
        scope: "global";
      }
    | {
        scope: "project";
        project: ProjectRef;
      };
  /**
   * Number of model-visible skill entries.
   */
  listed_skills: number;
  /**
   * UTF-16 characters (UTF-8 bytes for Codex), divided by four and rounded up.
   */
  estimated_tokens_chars_div_4: number;
  /**
   * Estimated tokens in the model's units when its conversion differs from four characters per token.
   */
  estimated_model_tokens?: number | null;
  /**
   * Budget in the same units as `estimated_model_tokens` (or `estimated_tokens_chars_div_4` when absent).
   * Null when the budget is unknown.
   */
  limit_tokens: number | null;
  /**
   * Budget in the legacy four-character units when the model uses a different conversion.
   */
  limit_tokens_chars_div_4?: number | null;
  /**
   * Model and catalog path, or the reason for the default context window.
   */
  context_window_source?: string | null;
  /**
   * Setting file path, default, or reason the limit is unknown.
   */
  limit_source: string;
  /**
   * Known limits on which listing entries were counted.
   */
  coverage_note?: string | null;
  /**
   * Context size used for a fractional budget.
   */
  context_window_tokens: number | null;
  /**
   * Whether a verified fallback was used instead of a session context size.
   */
  uses_default_context_window: boolean;
  /**
   * `over_limit` or `near_limit` at 80 percent, otherwise null.
   */
  warning: string | null;
  /**
   * The five largest entries, with names as a stable tie break.
   */
  top_skills: ListingSkillCost[];
}
/**
 * One skill's contribution to the listing.
 */
export interface ListingSkillCost {
  /**
   * Model-visible name.
   */
  name: string;
  /**
   * UTF-16 characters (UTF-8 bytes for Codex), divided by four and rounded up.
   */
  estimated_tokens_chars_div_4: number;
  /**
   * Estimated tokens in the model's units when its conversion differs from four characters per token.
   */
  estimated_model_tokens?: number | null;
}
/**
 * One violation of a [`crate::doctor::DoctorInvariant`] found by `doctor`,
 * projected from `crate::doctor::DoctorViolation` into a serializable
 * shape: `skill` folds into `detail`'s message text rather than a
 * separate field, since every existing violation message already names
 * the skill when it has one (see each `doctor::check_*` function).
 */
export interface DoctorViolation {
  /**
   * Error for broken state, warning for a retained entry or external link,
   * off for a folder doctor did not check.
   */
  severity: "off" | "warning" | "error";
  /**
   * Which invariant is violated.
   */
  invariant:
    | "link_resolves_in_root"
    | "registry_entry_has_folder"
    | "lockfile_entry_has_folder"
    | "no_folder_in_two_states"
    | "quarantine_within_cap"
    | "journal_has_no_open_plan";
  /**
   * Path of the offending entry, when the invariant names one.
   */
  path: string;
  /**
   * Message for a person.
   */
  detail: string;
}
/**
 * One target's outcome inside a batch command. Results come back in the
 * order the targets were sent, so the caller pairs them by index.
 */
export interface BulkTargetResult {
  /**
   * `None` when the target was written; otherwise why it was not.
   */
  error: string | null;
  /**
   * The Activity event the change wrote, which an Undo reverses. A removal
   * that failed after it deleted something has one too.
   */
  event_id: string | null;
}
/**
 * Whether an update of one target would replace edits, so the UI can ask
 * first.
 */
export interface LocalEditsDto {
  /**
   * True when the update would replace edits, or files that could not be
   * compared with their source.
   */
  edited: boolean;
  /**
   * False when Update does not take this target, so nothing was compared;
   * `edited` is then false.
   */
  checked: boolean;
  /**
   * Everything the update would replace, without a final period. Set when
   * that is more than edits to the skill itself: a dotagents update
   * rewrites all its skills.
   */
  reason?: string | null;
  /**
   * True when no edit was found but some files could not be compared.
   */
  unsure?: boolean;
  /**
   * The folders an update of this target replaces, as they are now. Update
   * takes them back as its `approved_folders` and refuses a folder that is
   * not among them or differs by then.
   */
  folders: ExpectedFolder[];
}
/**
 * One folder an update replaces, with the tree hash it had when the caller
 * looked.
 */
export interface ExpectedFolder {
  /**
   * The folder, as an absolute path.
   */
  path: string;
  /**
   * Its git tree SHA-1 at that time, as `git write-tree` gives for the
   * folder without OS and install litter such as `.DS_Store`.
   */
  tree_hash: string;
}
/**
 * One SKILL.md a batch invocation change should write.
 */
export interface InvocationTarget {
  name: string;
  path: string;
}

/** Built-in harnesses and implemented capabilities, in picker order. */
export const HARNESS_CATALOG = [
  {
    verifiedVisibility: [
      {
        revision: "2.1.327",
        exposure: "Budgeted skill descriptions",
        savedListing: "skill_listing attachment",
        sources: ["https://code.claude.com/docs/en/skills", "docs/agent-skill-conventions.md"],
      },
    ],
    mcpConnect: true,
    id: "claude-code",
    label: "Claude Code",
    folder: {
      global: "~/.claude/skills",
      project: ".claude/skills",
    },
    readsSharedFolder: false,
    readsFoldersOf: [],
    hasSkillSetting: true,
    supportsInstall: true,
    linksIntoOwnFolder: true,
    usageReader: true,
    projectDiscovery: true,
  },
  {
    verifiedVisibility: [
      {
        revision: "0.180.0",
        exposure:
          "Budgeted skill names and paths. Descriptions only before 0.176, or with features.omit_skill_descriptions = false",
        savedListing: "skills_instructions block",
        sources: [
          "https://github.com/openai/codex/tree/rust-v0.180.0/codex-rs",
          "docs/agent-skill-conventions.md",
        ],
      },
    ],
    mcpConnect: true,
    id: "codex",
    label: "Codex",
    folder: {
      global: "~/.codex/skills",
      project: ".codex/skills",
    },
    readsSharedFolder: true,
    readsFoldersOf: [],
    hasSkillSetting: true,
    supportsInstall: true,
    linksIntoOwnFolder: false,
    usageReader: true,
    projectDiscovery: true,
  },
  {
    verifiedVisibility: [
      {
        revision: "2.3.2",
        exposure: "Registered skills and skill guidance",
        savedListing: "Per-session skill guidance and instruction changes",
        sources: [
          "https://github.com/anomalyco/opencode/blob/v2.3.2/packages/core/src/session/instruction-state.ts",
        ],
      },
    ],
    mcpConnect: true,
    id: "opencode",
    label: "OpenCode",
    folder: {
      global: "~/.config/opencode/skills",
      project: ".opencode/skills",
    },
    readsSharedFolder: true,
    readsFoldersOf: ["claude-code"],
    hasSkillSetting: true,
    supportsInstall: true,
    linksIntoOwnFolder: false,
    usageReader: true,
    projectDiscovery: true,
  },
  {
    verifiedVisibility: [
      {
        revision: "1.6.0",
        exposure: "Base prompt lists model-eligible skills with descriptions and paths",
        savedListing: "Latest structured system skills section on the saved branch",
        sources: [
          "https://github.com/earendil-works/pi/blob/v1.6.0/packages/coding-agent/src/core/skills.ts",
        ],
      },
    ],
    mcpConnect: true,
    id: "pi",
    label: "pi",
    folder: {
      global: "~/.pi/agent/skills",
      project: ".pi/skills",
    },
    readsSharedFolder: true,
    readsFoldersOf: [],
    hasSkillSetting: true,
    supportsInstall: true,
    linksIntoOwnFolder: true,
    usageReader: true,
    projectDiscovery: true,
  },
  {
    verifiedVisibility: [
      {
        revision: "2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8",
        exposure: "Template-specific skill listing and inspect output",
        savedListing: "chat_history.jsonl can contain the listing",
        sources: [
          "https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-pager/docs/user-guide/08-skills.md",
          "https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-pager/docs/user-guide/17-sessions.md",
        ],
      },
      {
        revision: "2026.11.13",
        exposure: "The app: native skill picker and description-based model routing",
        savedListing: null,
        sources: ["https://docs.grok.com/build/agents-window/skills"],
      },
    ],
    mcpConnect: true,
    id: "grok-build",
    label: "Grok Build",
    folder: {
      global: "~/.grok/skills",
      project: ".grok/skills",
    },
    readsSharedFolder: true,
    readsFoldersOf: ["claude-code", "codex"],
    hasSkillSetting: true,
    supportsInstall: true,
    linksIntoOwnFolder: true,
    usageReader: true,
    projectDiscovery: true,
  },
] as const;
