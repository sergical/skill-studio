// ============================================================================
// Skills Module - skill_dto
// Serialized shapes sent to the frontend over Tauri IPC: skills.sh API
// responses, installed-skill records, and installation request/response
// types. Lock file structs live in lock_file.rs, agent identifiers in
// agents.rs, SKILL.md frontmatter in frontmatter.rs, and source provenance
// in provenance.rs.
// ============================================================================

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use skill_studio_core::dto::{AgentSetting, SkillException};
use skill_studio_host::telemetry::CommandFailure;

use crate::timing_log::CommandError;

use super::frontmatter::InvocationPolicy;
use super::github_skill_listing::GithubSkillEntry;
use super::skill_deployment::{BackingRelationship, DeploymentMutability, SkillDestination};
use super::skill_fork_registry::{AddMethod, OriginTool};
use super::skill_ownership::LifecycleOwnerKind;
use super::SourceKind;

/// Which mechanism `Deployment.disabled` came from - see
/// `skill_harness_disable`. Most are an agent's own setting;
/// `StudioMoved` is the universal fallback that renames the deployment's
/// directory aside into a `.skill-studio-disabled/` holding directory in its
/// skills root, for harnesses with no native switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DisabledBy {
    CodexConfig,
    OpencodePermission,
    /// An older build's Claude Code off switch: it removed the per-skill link.
    /// The switch now writes `skillOverrides` instead.
    ClaudeLinkRemoved,
    StudioMoved,
    /// Claude Code `settings.json` `skillOverrides["<name>"]` set to `"off"`.
    ClaudeSkillOverrides,
    /// Claude Code `settings.json` `enabledPlugins["<plugin>@<marketplace>"]`
    /// set to `false`.
    ClaudePluginDisabled,
    /// pi `settings.json` `skills` exclusion.
    PiSettings,
    /// Grok Build `config.toml` `[skills] disabled`.
    GrokConfig,
}

// ============================================================================
// Skills.sh API Types
// ============================================================================

/// Search result from skills.sh API
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillSearchResult {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub installs: u32,
    pub top_source: Option<String>,
    pub author: Option<String>,
    pub tags: Option<Vec<String>>,
}

/// Paginated response to return to frontend
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PaginatedSkillsResponse {
    pub skills: Vec<SkillSearchResult>,
    pub has_more: bool,
}

/// skills.sh v1 skill details, including the skill's markdown body.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillDetails {
    pub id: String,
    pub source: String,
    pub slug: String,
    pub installs: u32,
    pub hash: String,
    /// SKILL.md (or AGENTS.md fallback) contents, when the payload has one.
    pub skill_md: Option<String>,
}

/// One installed skills.sh skill to look up: the lock file's `source`
/// (`owner/repo`) and the skill's name (its slug under that source).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InstallCountKey {
    pub source: String,
    pub name: String,
}

/// The skills.sh install count for one `InstallCountKey`; `installs` is
/// `None` when the lookup failed or the skill is unknown to skills.sh.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InstallCount {
    pub source: String,
    pub name: String,
    pub installs: Option<u32>,
}

// ============================================================================
// Event Store Types
// ============================================================================

/// One row of the event log, projected for the Activity view's History
/// section - see `event_store::EventRow` and `event_commands::list_skill_events`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillEventDto {
    /// Whether files covered by an invocation Undo have changed since the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<skill_studio_core::dto::DriftState>,
    /// The install method when it changes the action shown in Activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Undo pinned this skill to the saved revision after its upstream folder changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_commit: Option<String>,
    pub id: String,
    pub ts: String,
    pub kind: String,
    pub skill: String,
    pub harness: Option<String>,
    pub scope: Option<String>,
    pub project_path: Option<String>,
    pub status: String,
    /// True when this event has an inverse, hasn't already been undone, and
    /// its status is one a restore makes sense for.
    pub restorable: bool,
    /// False when force restore could cross an independent Copy boundary.
    pub force_restorable: bool,
    /// Why Undo is unavailable when a completed backup has expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_unavailable_reason: Option<String>,
    pub reverted_by: Option<String>,
    /// Absolute path to this event's backup directory, for a "Reveal in
    /// Finder" action - `None` when the event backed up nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
}

// ============================================================================
// Installed Skill Types
// ============================================================================
// InstalledSkillEntry and SkillLockFile (the raw lock-file shapes) live in
// lock_file.rs, next to the code that reads and writes them.

/// A plugin that shipped a skill, per the agent-plugins.org convention
/// (Claude Code / Codex plugin caches, or any directory with a `plugin.json`
/// manifest and a `skills/` subdirectory).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginInfo {
    pub name: String,
    pub version: Option<String>,
    /// Which agent's plugin system this came from, e.g. "Claude Code", "Codex".
    pub harness: String,
    /// Marketplace directory name.
    pub marketplace: String,
    /// `"<plugin>@<marketplace>"`, the id the harness's plugin CLI expects.
    pub id: String,
}

/// Where a skill is deployed on disk for a specific agent
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Deployment {
    #[serde(skip)]
    pub reported_source: bool,
    /// Stable id (`dep:v1/...`) for exact mutations. Empty only on
    /// lock-file-only records that have no on-disk path.
    #[serde(default)]
    pub id: String,
    /// Universal (`.agents/skills`) or Per harness. Compatibility still
    /// serializes the scanner label `shared` on `agent`.
    #[serde(default = "default_destination")]
    pub destination: SkillDestination,
    #[serde(default = "default_owner_kind")]
    pub owner_kind: LifecycleOwnerKind,
    /// `owner:v1/...` when a matching ledger owns this deployment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
    #[serde(default)]
    pub mutability: DeploymentMutability,
    #[serde(default = "default_backing")]
    pub backing: BackingRelationship,
    /// Display name of the agent (e.g. "Claude Code"). Universal roots
    /// still use the compatibility label `shared`.
    pub agent: String,
    pub scope: String, // "global" | "project" | "plugin"
    pub path: String,
    pub is_symlink: bool,
    /// Set when this deployment is a skill shipped by a plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginInfo>,
    /// Canonicalized symlink target, when `is_symlink` and the target resolves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symlink_target: Option<String>,
    /// True when `is_symlink` but the target doesn't exist.
    #[serde(default)]
    pub symlink_is_broken: bool,
    /// Set when `is_symlink` and resolving the target failed for a reason
    /// other than "doesn't exist" (permission denied, symlink loop, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symlink_error: Option<String>,
    /// The project directory this deployment belongs to, for project-scoped
    /// deployments. `None` for global and plugin deployments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// The repository `project_path` is a git worktree of. Lists and counts
    /// name it; a write goes to `project_path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_repo: Option<String>,
    /// Canonical path of this deployment's directory when it differs from
    /// `path` - set when any ancestor is a symlink (e.g. a `.claude/skills`
    /// root linked to `.agents/skills`), so the frontend can tell "same
    /// folder through a linked root" from a separate copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    /// This deployment's own sha256 content hash, empty when unreadable
    /// (e.g. a broken symlink). Lets the UI point at which specific copies
    /// of a duplicated skill differ, not just the skill as a whole.
    #[serde(default)]
    pub content_hash: String,
    /// True when this specific deployment is disabled for its harness (as
    /// opposed to parked, which removes the skill from every harness at
    /// once) - see `skill_harness_disable`.
    #[serde(default)]
    pub disabled: bool,
    /// Which mechanism `disabled` came from, `None` when not disabled.
    #[serde(default)]
    pub disabled_by: Option<DisabledBy>,
    /// Ids of the other agents that read this folder and have the skill off
    /// (`"grok-build"` for a copy in Claude Code's folder), and `"claude-code"`
    /// for a global shared copy it has no link to. The folder's own agent is
    /// in `disabled_by`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_readers: Vec<String>,
    /// As in the core's `DeploymentDto`: the agent settings that turn this
    /// copy off where it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_settings: Vec<AgentSetting>,
    /// Codex's own `agents/openai.yaml` `policy.allow_implicit_invocation`
    /// value, read straight off disk - note-only, doesn't affect
    /// `InstalledSkill.invocation` (that's driven by SKILL.md frontmatter).
    #[serde(default)]
    pub codex_implicit_invocation: Option<bool>,
    /// True when this deployment's skills root is itself a symlink resolving
    /// into the shared `.agents/skills` folder (e.g. `~/.claude/skills ->
    /// ../.agents/skills`) - a whole-dir link, not a per-skill one. Per-skill
    /// disable is impossible here without first converting the root to
    /// per-skill links - see `skill_studio_core::ops_materialize`.
    #[serde(default)]
    pub shared_via_whole_dir_link: bool,
    /// Violations of the agentskills.io SKILL.md spec found for this
    /// specific deployment's SKILL.md - as opposed to
    /// `InstalledSkill.spec_violations`, which is the deduped union across
    /// every deployment of the same name. Lets the UI blame the one copy
    /// that's actually broken instead of every deployment sharing the name.
    #[serde(default)]
    pub spec_violations: Vec<String>,
    /// Which invocation channels this deployment's own SKILL.md allows - see
    /// `frontmatter::invocation_policy`. Defaults to `Both`, same as
    /// `InstalledSkill.invocation`, for deployments serialized before this
    /// field existed (fixtures, cached snapshots).
    #[serde(default = "default_invocation")]
    pub invocation: InvocationPolicy,
    /// For a parked copy (`scope == "parked"`): the folder it was parked
    /// from, so Unpark can say where it returns to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked_origin: Option<ParkedOrigin>,
}

/// Where a parked copy came from.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ParkedOrigin {
    /// `"universal"` for the shared `.agents/skills` folder, or the agent id
    /// (`"codex"`) whose own skills folder held the copy.
    pub kind: String,
    /// `"global"` | `"project"`.
    pub scope: String,
    /// The project directory, for a project copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
}

impl Default for Deployment {
    fn default() -> Self {
        Self {
            id: String::new(),
            reported_source: false,
            destination: default_destination(),
            owner_kind: default_owner_kind(),
            owner_id: None,
            mutability: DeploymentMutability::default(),
            backing: default_backing(),
            agent: String::new(),
            scope: String::new(),
            path: String::new(),
            is_symlink: false,
            plugin: None,
            symlink_target: None,
            resolved_path: None,
            symlink_is_broken: false,
            symlink_error: None,
            project_path: None,
            project_repo: None,
            content_hash: String::new(),
            disabled: false,
            disabled_by: None,
            disabled_readers: Vec::new(),
            agent_settings: Vec::new(),
            codex_implicit_invocation: None,
            shared_via_whole_dir_link: false,
            spec_violations: Vec::new(),
            invocation: default_invocation(),
            parked_origin: None,
        }
    }
}

/// Fork provenance shown on a forked skill's detail header - see
/// `skill_fork_registry::ForkRecord`, which this is a read-only projection
/// of for the frontend.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForkInfo {
    pub origin_tool: OriginTool,
    pub origin_source: String,
    pub repo: String,
    pub base_commit: String,
    pub forked_at: String,
    /// It follows a repo but no installer put it there, so Un-fork keeps the text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked: bool,
}

/// Installed skill with parsed data
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InstalledSkill {
    pub name: String,
    pub source: String,
    pub source_type: String,
    pub source_url: Option<String>,
    pub skill_path: Option<String>,
    pub installed_at: String,
    pub updated_at: Option<String>,
    pub has_update: bool,
    /// Exact lifecycle owners whose persisted update state is newer than the
    /// installed commit. Aggregate update badges derive from this list.
    #[serde(default)]
    pub update_owner_ids: Vec<String>,
    /// Update metadata keyed by the exact lifecycle owner. New clients use
    /// this instead of pairing an action with aggregate commit metadata.
    #[serde(default)]
    pub update_owners: Vec<OwnerUpdateInfo>,
    /// The upstream commit `has_update` compares against, from the same
    /// `skill_update_check` state - for the detail header's "Update
    /// available · abc1234 · 3d ago" line. `None` unless `has_update`.
    #[serde(default)]
    pub update_commit: Option<String>,
    /// The committer date of `update_commit`, for the same line.
    #[serde(default)]
    pub update_commit_at: Option<String>,
    /// How this skill was installed - see `skill_studio_core::identity::SourceKind`.
    pub source_kind: SourceKind,
    /// Every place this skill was found deployed on disk, one entry per
    /// agent/scope. Empty when the skill is known only from the lock file.
    #[serde(default)]
    pub deployments: Vec<Deployment>,
    /// Where an agent has the global copy otherwise than everywhere else, or
    /// where that is not known. See `InstalledSkillDto::exceptions`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SkillException>,
    /// True when the skill directory ships behavior specs/evals
    /// (a spec.md file or an evals/ directory), the getsentry/skillet pattern.
    #[serde(default)]
    pub has_spec: bool,
    /// The `description` field from SKILL.md frontmatter, when present.
    #[serde(default)]
    pub description: Option<String>,
    /// Violations of the agentskills.io SKILL.md spec found for this skill.
    /// Empty means the skill is spec-compliant.
    #[serde(default)]
    pub spec_violations: Vec<String>,
    /// Token count of SKILL.md's text (`cl100k_base`), from the first deployment.
    #[serde(default)]
    pub skill_md_tokens: u32,
    /// Token count of just `"{name}: {description}"`, from the first
    /// deployment - the prompt cost the model actually pays per turn.
    #[serde(default)]
    pub description_tokens: u32,
    /// Total size in bytes of the skill folder, from the first deployment.
    #[serde(default)]
    pub folder_bytes: u64,
    /// Number of files in the skill folder, from the first deployment.
    #[serde(default)]
    pub file_count: u32,
    /// sha256 over the sorted (relative path, bytes) pairs of the skill
    /// folder, from the first deployment.
    #[serde(default)]
    pub content_hash: String,
    /// Every distinct `content_hash` seen across this skill's deployments,
    /// so the UI can flag duplicates whose content has diverged.
    #[serde(default)]
    pub content_hashes: Vec<String>,
    /// RFC3339 timestamp of the newest file mtime in the skill folder, from
    /// the first deployment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    /// Every top-level SKILL.md frontmatter key, stringified, from the first
    /// deployment.
    #[serde(default)]
    pub frontmatter_fields: BTreeMap<String, String>,
    /// True when the folder walk for the first deployment hit the
    /// 2,000-file / 64 MiB cap and stopped early.
    #[serde(default)]
    pub folder_truncated: bool,
    /// Set when `source_kind` is `Fork` - see `skill_fork_registry`.
    #[serde(default)]
    pub fork: Option<ForkInfo>,
    /// True when this skill is parked (disabled globally) - see
    /// `skill_park`. Parked skills are excluded from coverage/dashboard
    /// totals and shown in their own sidebar group instead.
    #[serde(default)]
    pub parked: bool,
    /// RFC3339 timestamp of when this skill was parked, set only when `parked`.
    #[serde(default)]
    pub parked_at: Option<String>,
    /// Which invocation channels this skill allows - see
    /// `frontmatter::invocation_policy`.
    #[serde(default = "default_invocation")]
    pub invocation: InvocationPolicy,
    /// What is wrong with the skill and which agents load it, by the core
    /// rules every surface shares (`skill_studio_core::skill_health`).
    #[serde(default)]
    pub health: skill_studio_core::skill_health::SkillHealth,
}

fn default_invocation() -> InvocationPolicy {
    InvocationPolicy::Both
}

fn default_destination() -> SkillDestination {
    SkillDestination::PerHarness
}

fn default_owner_kind() -> LifecycleOwnerKind {
    LifecycleOwnerKind::Manual
}

fn default_backing() -> BackingRelationship {
    BackingRelationship::Independent
}

/// Persisted update state for one exact lifecycle owner.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
pub struct OwnerUpdateInfo {
    /// Why this update needs approval before even checking for edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_source: Option<String>,
    pub owner_id: String,
    #[serde(default)]
    pub latest_commit: Option<String>,
    #[serde(default)]
    pub latest_commit_at: Option<String>,
    /// For a `plugin:<plugin>@<marketplace>` owner: the install's scope
    /// (`user`, `project`, `local`, `managed`) from Claude Code's
    /// `installed_plugins.json`. `None` for every other owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_scope: Option<String>,
    /// For a project or local plugin install: the project it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_project_path: Option<String>,
}

// ============================================================================
// Add-skill Types
// ============================================================================

/// A parsed "Source" field from the add-skill sheet - see
/// `src/lib/skill-source-parse.ts`'s `parseSkillSource`, which produces this
/// exact shape on the frontend. `#[serde(rename_all = "camelCase")]` so the
/// two sides agree on field names without either translating the other.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParsedSkillSource {
    pub kind: ParsedSkillSourceKind,
    pub repo: Option<String>,
    pub path: Option<String>,
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    pub skill_name: Option<String>,
    pub url: Option<String>,
    pub local_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ParsedSkillSourceKind {
    Github,
    Git,
    Local,
}

/// `add_skill`'s request - see `AddSkillSheet`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AddSkillRequest {
    pub source: ParsedSkillSource,
    pub method: AddMethod,
    pub destination: SkillDestination,
    pub agents: Vec<super::agents::AgentId>,
    pub scope: InstallScope,
    pub project_path: Option<String>,
    /// Link or copy into each chosen harness folder that is not the shared
    /// folder. Ignored when the choice writes one folder only.
    #[serde(default)]
    pub link_mode: skill_studio_core::dto::InstallLinkMode,
}

/// `add_skills`' request: one source, and the skill folders picked out of it
/// by the Add-skill sheet's picker (see `github_skill_listing`). Every other
/// field means exactly what it does on `AddSkillRequest`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AddSkillsRequest {
    pub source: ParsedSkillSource,
    pub skills: Vec<GithubSkillEntry>,
    pub method: AddMethod,
    pub destination: SkillDestination,
    pub agents: Vec<super::agents::AgentId>,
    pub scope: InstallScope,
    pub project_path: Option<String>,
    /// Link or copy into each chosen harness folder that is not the shared
    /// folder. Ignored when the choice writes one folder only.
    #[serde(default)]
    pub link_mode: skill_studio_core::dto::InstallLinkMode,
}

/// One skill's outcome in an `add_skills` batch. A failure never stops the
/// rest of the batch, so exactly one of `result`/`error` is set per entry.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AddSkillOutcome {
    pub name: String,
    pub result: Option<AddSkillResult>,
    pub error: Option<String>,
}

/// `add_skill`'s result.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AddSkillResult {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_installed: bool,
    pub tool: String,
    pub command: String,
    pub deployments_created: Vec<String>,
    /// Set when the install itself succeeded but a link or copy step had a
    /// problem - the skill is on disk and usable. The sheet shows this as a
    /// warning toast rather than treating the whole request as failed.
    #[serde(default)]
    pub warning: Option<String>,
}

// ============================================================================
// Installation Types
// ============================================================================

/// Scope for skill installation
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum InstallScope {
    Global,
    Project,
}

/// Update or remove one deployment, or every deployment of one owner.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LifecycleTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
}

/// Whether an update of one target would replace edits, so the UI can ask
/// first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalEditsDto {
    /// True when the update would replace edits, or files that could not be
    /// compared with their source.
    pub edited: bool,
    /// False when Update does not take this target, so nothing was compared;
    /// `edited` is then false.
    pub checked: bool,
    /// Everything the update would replace, without a final period. Set when
    /// that is more than edits to the skill itself: a dotagents update
    /// rewrites all its skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// True when no edit was found but some files could not be compared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
    /// The folders an update of this target replaces, as they are now. Update
    /// takes them back as its `approved_folders` and refuses a folder that is
    /// not among them or differs by then.
    pub folders: Vec<skill_studio_core::dto::ExpectedFolder>,
}

/// One target's outcome inside a batch command. Results come back in the
/// order the targets were sent, so the caller pairs them by index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BulkTargetResult {
    /// `None` when the target was written; otherwise why it was not.
    pub error: Option<String>,
    /// The Activity event the change wrote, which an Undo reverses. A removal
    /// that failed after it deleted something has one too.
    pub event_id: Option<String>,
    /// The telemetry code of `error`. It stays in the app.
    #[serde(skip)]
    pub failure: Option<CommandFailure>,
}

impl BulkTargetResult {
    pub(crate) fn new(result: Result<(), CommandError>, event_id: Option<String>) -> Self {
        let error = result.err();
        Self {
            failure: error.as_ref().map(|error| error.failure),
            error: error.map(String::from),
            event_id,
        }
    }

    /// Runs `apply` on every target in order. A failure is recorded on its own
    /// target and never stops the rest. `apply` answers with the event it
    /// wrote, if it reports one.
    pub(crate) fn collect<T>(
        targets: &[T],
        mut apply: impl FnMut(&T) -> Result<Option<String>, CommandError>,
    ) -> Vec<Self> {
        targets
            .iter()
            .map(|target| match apply(target) {
                Ok(event_id) => Self::new(Ok(()), event_id),
                Err(error) => Self::new(Err(error), None),
            })
            .collect()
    }
}
