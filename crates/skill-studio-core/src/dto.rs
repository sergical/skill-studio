//! Data transfer types shared by every surface.
//!
//! Every type here derives `serde` and `JsonSchema`. TypeScript types and MCP
//! tool schemas are generated from these definitions; nothing is hand-written
//! on the other side.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::frontmatter::SkillFrontmatter;
use crate::harness::DisabledBy;
use crate::identity::{
    AgentId, BackingRelationship, DeploymentId, DeploymentMutability, EventId, Fingerprint,
    LifecycleOwnerKind, OwnerId, ProposalId, RootRef, RootScope, SkillDestination, SkillName,
    SourceKind,
};

/// How serious an issue is.
///
/// Invariant: `Error` blocks a mutation on the deployment; `Warning` does
/// not; `Off` is informational (the deployment is intentionally disabled).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Informational.
    Off,
    /// Should be fixed.
    Warning,
    /// Must be fixed before the deployment can be changed.
    Error,
}

/// Structured issue kind. New kinds may be added; names never change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    /// A symlink whose target is missing.
    BrokenLink,
    /// A link Skill Studio could not read.
    UnreadableLink,
    /// A spec rule is violated (message says which).
    SpecViolation,
    /// Frontmatter that a repair proposal can fix.
    RepairableFrontmatter,
    /// Two deployments of one name have different bytes.
    Drift,
    /// The same name is installed twice in one scope.
    Duplicate,
    /// The deployment is parked.
    Parked,
    /// The deployment is disabled for a reader.
    Disabled,
    /// A root could not be read inside the budget.
    RootUnreadable,
    /// A parked copy sits next to a live copy in the folder it came from.
    ParkedCopyLeftBehind,
    /// An agent reads the whole Universal folder through one root link.
    LinkedRoot,
    /// A lock file lists the skill, but no folder of it was found.
    NoFolder,
    /// A script in the skill unpacks hidden text and runs it as code.
    HiddenCode,
    /// The skill's source is on the list of sources reported for malware.
    ReportedSource,
    /// The skill's text reads or runs a skill an agent cannot reach.
    NeedsMissingSkill,
    /// An instruction uses a path that may not work in this home.
    HomePath,
}

/// What the user can do about an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "action")]
pub enum NextAction {
    /// Repair the SKILL.md header: MCP `fix`, CLI `preview-repair`.
    PreviewRepair {
        /// Target.
        deployment_id: DeploymentId,
    },
    /// Remove or relink the broken link.
    RepairLink {
        /// Target.
        deployment_id: DeploymentId,
    },
    /// Restore the parked or disabled deployment.
    Restore {
        /// Target.
        deployment_id: DeploymentId,
    },
    /// Scan again when the root is readable, or with no scan budget.
    Rescan,
    /// No automatic action exists.
    None,
}

/// One diagnosed problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Issue {
    /// Kind.
    pub kind: IssueKind,
    /// Severity.
    pub severity: Severity,
    /// Skill the issue belongs to.
    pub skill: SkillName,
    /// Deployment the issue belongs to, when it is deployment-specific.
    pub deployment_id: Option<DeploymentId>,
    /// Message for a person.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
    /// Suggested action.
    pub next_action: NextAction,
}

/// Whether a scan saw everything it was asked to see.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    /// Every root was read.
    #[default]
    Complete,
    /// Some roots were skipped; see `observations`.
    Partial,
}

/// Something worth telling the caller that is not an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Observation {
    /// Root the observation is about, when there is one.
    pub root: Option<RootRef>,
    /// Message for a person.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
}

/// How long one phase took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Timing {
    /// Phase name.
    pub phase: String,
    /// Elapsed milliseconds.
    pub elapsed_ms: u64,
}

/// Where a plugin-cache deployment came from, per the agent-plugins.org
/// manifest convention (`<cache>/<marketplace>/<plugin>/<version>/skills/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(extend("x-untrusted" = true))]
pub struct PluginSourceDto {
    /// Marketplace directory name.
    pub marketplace: String,
    /// Plugin directory name.
    pub plugin: String,
    /// Version directory name, when the layout has one.
    pub version: Option<String>,
    /// Claude Code's `enabledPlugins["<plugin>@<marketplace>"]` state:
    /// `Some(false)` when the harness has the plugin switched off,
    /// `Some(true)` when switched on, `None` when the harness records
    /// nothing for it (including every non-Claude-Code harness).
    pub enabled: Option<bool>,
}

/// A skill that a copy's text needs and an agent cannot reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MissingSkill {
    /// The skill the text names.
    pub name: String,
    /// The file in the copy's folder that names it, and its 1-based line.
    pub file: String,
    /// See `file`.
    pub line: u32,
    /// True when the line runs the skill with the Skill tool, false when it
    /// reads one of the skill's files by path.
    pub runs: bool,
    /// The agents that read this copy and cannot reach the skill.
    pub agents: Vec<AgentId>,
}

/// One installed copy or link of a skill.
///
/// Invariant: `harness` is an [`AgentId`] or `None` for the universal and
/// parked roots; it is never a display string. `plugin` is `Some` exactly
/// when `root.kind` is [`crate::identity::RootKind::PluginCache`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeploymentDto {
    /// Opaque id.
    pub id: DeploymentId,
    /// Root the deployment lives in.
    pub root: RootRef,
    /// Harness that owns the root, when it is a harness root.
    pub harness: Option<AgentId>,
    /// Absolute lexical path of the skill directory.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
    /// Universal or per-harness.
    pub destination: SkillDestination,
    /// How the bytes are backed.
    pub backing: BackingRelationship,
    /// Whether writes are allowed.
    pub mutability: DeploymentMutability,
    /// Link target, when the deployment is a symlink.
    #[schemars(extend("x-untrusted" = true))]
    pub link_target: Option<PathBuf>,
    /// True when the skills root itself is a link into the universal root.
    pub shared_via_whole_dir_link: bool,
    /// True when the deployment's own directory entry is a symlink.
    pub is_symlink: bool,
    /// Canonicalized directory the deployment resolves to, when that is
    /// meaningfully different from `path`. Distinct from `link_target`:
    /// `link_target` is the symlink's own target, while `resolved_path` is
    /// `None` for an ordinary directory that canonicalizes to itself or for
    /// a symlink whose target does not resolve.
    #[schemars(extend("x-untrusted" = true))]
    pub resolved_path: Option<PathBuf>,
    /// True when the deployment is a symlink whose target does not resolve.
    pub symlink_is_broken: bool,
    /// Error reading the symlink target, when one occurred.
    #[schemars(extend("x-untrusted" = true))]
    pub symlink_error: Option<String>,
    /// Which ledger owns the lifecycle.
    pub owner_kind: LifecycleOwnerKind,
    /// Owner id, when a ledger owns it.
    pub owner_id: Option<OwnerId>,
    /// Content fingerprint over the directory tree.
    pub content_fingerprint: Option<Fingerprint>,
    /// Why the deployment is off, when it is.
    pub disabled_by: Option<DisabledBy>,
    /// Agents other than the folder's own that read it and have this copy off.
    /// A plugin copy names its own agent here.
    pub disabled_readers: Vec<AgentId>,
    /// The agents' settings that turn this copy off where it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_settings: Vec<AgentSetting>,
    /// Spec violations, verbatim messages.
    #[schemars(extend("x-untrusted" = true))]
    pub spec_violations: Vec<String>,
    /// Plugin provenance for a plugin-cache deployment.
    pub plugin: Option<PluginSourceDto>,
    /// Parsed `SKILL.md` frontmatter, when the file parsed.
    pub frontmatter: Option<SkillFrontmatter>,
    /// Every top-level frontmatter key, stringified.
    #[schemars(extend("x-untrusted" = true))]
    pub frontmatter_fields: std::collections::BTreeMap<String, String>,
    /// True when the SKILL.md matches the getsentry/skillet spec pattern.
    pub has_spec: bool,
    /// Total bytes read while walking the skill folder.
    pub folder_bytes: u64,
    /// Total files counted while walking the skill folder.
    pub file_count: u32,
    /// Token count of the whole `SKILL.md` file.
    pub skill_md_tokens: u32,
    /// Token count of just `"{name}: {description}"` - the prompt cost the
    /// model actually pays per turn, as opposed to `skill_md_tokens` which
    /// counts the whole file.
    pub description_tokens: u32,
    /// sha256 over the sorted (relative path, bytes) pairs of the skill
    /// folder. Distinct from `content_fingerprint`: a different, whole-folder
    /// scheme kept for parity with the desktop's `SkillCandidate`.
    pub content_hash: String,
    /// RFC3339 of the newest file mtime in the skill folder.
    pub modified_at: Option<DateTime<Utc>>,
    /// True when the folder walk hit the file-count or byte cap and stopped
    /// early - `folder_bytes`/`file_count`/`content_hash` are partial.
    pub folder_truncated: bool,
    /// The first script in the folder that unpacks hidden text and runs it
    /// as code, relative to the folder. `None` means no such script was
    /// found, not that the skill is safe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_code: Option<String>,
    /// True when a lock entry for this skill, in the place this copy is in,
    /// names a source on the list of sources reported for malware.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reported_source: bool,
    /// Scan evidence for skill health. Only the resulting warning goes
    /// on the wire, through the existing untrusted message field.
    #[serde(skip)]
    pub missing_skills: Vec<MissingSkill>,
    /// References in SKILL.md, without the paths supplied by its author.
    #[serde(skip)]
    pub home_paths: Vec<crate::skill_links::HomePath>,
    /// True when the skill's directory sits inside a git working tree (a
    /// `.git` file or directory on some ancestor). Distinguishes a
    /// version-controlled directory from a genuinely unmanaged one - see
    /// [`SourceKind::InRepo`].
    pub in_git_repo: bool,
    /// True when this deployment was found inside a root's
    /// `.skill-studio-disabled/` holding directory. Maps to `disabled_by ==
    /// Some(DisabledBy::StudioMoved)`.
    pub studio_disabled: bool,
    /// Provenance classification, per `apps/desktop`'s
    /// `provenance::classify_source_kind`.
    pub source_kind: SourceKind,
    /// For a parked copy, the root it came from and returns to: the scope
    /// (with the project path) and `Universal` or the agent's own root.
    /// `None` for a copy that is not parked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked_origin: Option<RootRef>,
    /// For a parked copy, the owner type it had before Park, read from the
    /// slot's origin marker. Provenance only: `owner_kind` still says what
    /// manages the parked copy now. `None` for a copy that is not parked or
    /// was parked before the marker recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked_owner_kind: Option<LifecycleOwnerKind>,
    /// For an agent copy, how it compares with the library copy
    /// (`.agents/skills`) in the same scope. `None` for the library copy,
    /// a plugin or parked copy, a broken link, or an agent copy with no
    /// library copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_status: Option<CopyStatus>,
}

/// One skill with all of its deployments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstalledSkillDto {
    /// Upstream owner/repo from the owning ledger, plugin@marketplace for a
    /// plugin skill, or manual.
    #[schemars(extend("x-untrusted" = true))]
    pub source: String,
    /// Name.
    pub name: SkillName,
    /// Description from the first readable deployment.
    #[schemars(extend("x-untrusted" = true))]
    pub description: Option<String>,
    /// Deployments in scan order.
    pub deployments: Vec<DeploymentDto>,
    /// Where an agent has the global copy otherwise than everywhere else, or
    /// where that is not known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SkillException>,
}

impl DeploymentDto {
    /// Whether `remove` takes this copy.
    pub fn removable(&self) -> bool {
        crate::ops_remove::check_removable(self).is_ok()
    }
}

impl InstalledSkillDto {
    /// The copies a removal by name can mean. A shared copy stands for its
    /// scope: a separate copy in an agent's own folder then needs its id.
    pub fn remove_candidates(&self) -> Vec<&DeploymentDto> {
        let shared = |copy: &DeploymentDto| copy.root.kind == crate::identity::RootKind::Universal;
        let removable: Vec<_> = self.deployments.iter().filter(|d| d.removable()).collect();
        let scopes: Vec<_> = removable
            .iter()
            .filter(|copy| shared(copy))
            .map(|copy| &copy.root.scope)
            .collect();
        removable
            .iter()
            .copied()
            .filter(|copy| shared(copy) || !scopes.contains(&&copy.root.scope))
            .collect()
    }

    /// Why [`Self::remove_candidates`] is empty: what stands in the way of the
    /// first copy.
    pub fn remove_refusal(&self) -> crate::error::CoreError {
        let code = crate::error::ErrorCode::InvalidRequest;
        let refused = self
            .deployments
            .iter()
            .find_map(|copy| crate::ops_remove::check_removable(copy).err());
        match refused {
            Some(mut refused) => {
                refused.code = code;
                refused
            }
            None => {
                let message = format!("{} has no folder to remove.", self.name.0);
                crate::error::CoreError::new(code, message)
            }
        }
    }

    /// Live folders eligible for Park. When requested, a name with no live
    /// candidate can resolve to its parked copy so a retry can acknowledge it.
    pub fn park_candidates(&self, include_already_parked: bool) -> Vec<&DeploymentDto> {
        let live: Vec<_> = self
            .deployments
            .iter()
            .filter(|d| crate::ops::refuse_unparkable(d).is_ok())
            .collect();
        if include_already_parked && live.is_empty() {
            self.deployments
                .iter()
                .filter(|d| d.root.kind == crate::identity::RootKind::Parked)
                .collect()
        } else {
            live
        }
    }
}

/// Result of `scan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Inventory {
    /// Ledger entries whose skill folder is absent from disk.
    #[serde(default)]
    pub lock_only: Vec<LockOnlySkill>,
    /// Skills sorted by name.
    pub skills: Vec<InstalledSkillDto>,
    /// Projects that were covered, sorted by canonical path.
    #[schemars(extend("x-untrusted" = true))]
    pub projects: Vec<PathBuf>,
    /// Whether every root was read.
    pub completeness: Completeness,
    /// Notes about skipped roots and other facts.
    pub observations: Vec<Observation>,
    /// Every path prefix this run could not read: a whole root (a budget
    /// overrun before the root was reached, or a `read_dir` error on the
    /// root itself), or a single skill directory whose `SKILL.md` was
    /// unreadable within an otherwise-readable root - the set a caller
    /// merging this result into a previous one must scope a carried-over
    /// deployment to.
    #[serde(default)]
    #[schemars(extend("x-untrusted" = true))]
    pub unread_roots: Vec<PathBuf>,
    /// Phase timings.
    pub timings: Vec<Timing>,
}

/// Starts the observation about a settings file that could not be read.
pub(crate) const UNREAD_SETTINGS: &str = "Could not read the settings in ";

impl Inventory {
    /// What this scan could not read, for a person: each settings file by its
    /// name, and one note for the skill folders.
    pub fn unread_notes(&self) -> Vec<String> {
        let said = self.observations.iter().map(|each| &each.message);
        let settings = said.filter(|message| message.starts_with(UNREAD_SETTINGS));
        let mut notes: Vec<_> = settings.cloned().collect();
        let has_all_roots = !notes.is_empty() && notes.len() == self.unread_roots.len();
        if self.completeness == Completeness::Partial && !has_all_roots {
            notes.push("Some skill folders could not be read.".to_owned());
        }
        notes
    }

    /// A missing match is conclusive only when the scan could read every requested root.
    pub fn missing_target(&self, target: impl std::fmt::Display) -> crate::CoreError {
        match self.completeness {
            Completeness::Complete => crate::CoreError::new(
                crate::ErrorCode::NotFound,
                format!("The scan found no {target}."),
            ),
            Completeness::Partial => crate::CoreError::new(
                crate::ErrorCode::Incomplete,
                format!("The scan skipped some items and could not find {target}."),
            ),
        }
    }

    /// [`Self::missing_target`] for a skill name, with the name the user most
    /// likely meant. Needs a scan of every skill; after a scan for some names,
    /// use [`crate::missing_skill::missing_skill`].
    pub fn missing_skill(&self, name: &str) -> crate::CoreError {
        let mut error = self.missing_target(format_args!("skill named {name}"));
        if let Some(closest) = self.closest_skill(name) {
            error.message = format!("{} Did you mean {closest}?", error.message);
        }
        error
    }

    /// The installed skill that `name` most likely means.
    pub fn closest_skill(&self, name: &str) -> Option<&str> {
        closest_name(self.skills.iter().map(|skill| skill.name.0.as_str()), name)
    }
}

/// The one of `names` that differs from `wanted` by the fewest typos. `None`
/// when more than a third of the letters differ: that is another word.
pub(crate) fn closest_name<'a>(
    names: impl Iterator<Item = &'a str>,
    wanted: &str,
) -> Option<&'a str> {
    let wanted = wanted.trim().to_lowercase();
    names
        .map(|known| (typos(&wanted, &known.to_lowercase()), known))
        .filter(|(typos, known)| typos * 3 <= known.chars().count().max(3))
        .min()
        .map(|(_, known)| known)
}

/// Letters to add, drop, replace or swap with their neighbor to turn `a`
/// into `b`.
fn typos(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut before: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let replaced = last[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = replaced.min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            row.push(best);
        }
        before = std::mem::replace(&mut last, row);
    }
    last[b.len()]
}

/// Request for `scan`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ScanRequest {
    /// Restrict to this owner/repo, plugin@marketplace, or manual.
    pub source: Option<String>,
    /// Restrict to the global shared library folder.
    pub root: Option<ScanRoot>,
    /// Restrict to these skills, by the name of the folder that holds
    /// `SKILL.md`; empty means all.
    pub skills: Vec<SkillName>,
    /// Keep only the agent copies with this copy status.
    pub copy_status: Option<CopyStatus>,
    /// Include per-phase timings.
    pub timings: bool,
}

/// Result of `diagnose`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Diagnosis {
    /// The inventory the issues were derived from.
    pub inventory: Inventory,
    /// Issues sorted by severity, then skill, then kind.
    pub issues: Vec<Issue>,
}

/// One skill and what is wrong with it.
pub type SkillIssues<'a> = (&'a str, Vec<&'a Issue>);

/// The skills with problems, each in one group: a skill from a reported
/// source first, then those with the most problems.
#[derive(Debug, Default)]
pub struct SkillsByProblem<'a> {
    /// A script hides the code it runs.
    pub malicious: Vec<SkillIssues<'a>>,
    /// Agents cannot load the skill.
    pub broken: Vec<SkillIssues<'a>>,
    /// The skill loads, with something to check.
    pub to_look_at: Vec<SkillIssues<'a>>,
    /// Issues that need no action.
    pub notes: usize,
}

impl<'a> SkillsByProblem<'a> {
    /// Every broken skill, with those that may also be malicious first.
    pub fn all_broken(&self) -> Vec<&'a str> {
        let malicious = self.malicious.iter().filter(|s| is_broken(&s.1));
        malicious.chain(&self.broken).map(|s| s.0).collect()
    }
}

fn is_broken(issues: &[&Issue]) -> bool {
    issues.iter().any(|issue| issue.severity == Severity::Error)
}

impl Diagnosis {
    /// Groups the issues by skill. A folder that was not read belongs to no
    /// skill, so its issue is left out.
    pub fn skills_by_problem(&self) -> SkillsByProblem<'_> {
        let mut found = SkillsByProblem::default();
        let mut by_skill: BTreeMap<&str, Vec<&Issue>> = BTreeMap::new();
        for issue in &self.issues {
            if issue.severity == Severity::Off {
                found.notes += 1;
            } else if issue.kind != IssueKind::RootUnreadable {
                by_skill.entry(&issue.skill.0).or_default().push(issue);
            }
        }
        for (name, issues) in by_skill {
            let group = if issues.iter().any(|i| i.kind == IssueKind::HiddenCode) {
                &mut found.malicious
            } else if is_broken(&issues) {
                &mut found.broken
            } else {
                &mut found.to_look_at
            };
            group.push((name, issues));
        }
        for group in [
            &mut found.malicious,
            &mut found.broken,
            &mut found.to_look_at,
        ] {
            // A reported source first: only the first rows are shown.
            group.sort_by_key(|(name, issues)| {
                let reported = issues.iter().any(|i| i.kind == IssueKind::ReportedSource);
                (!reported, std::cmp::Reverse(issues.len()), *name)
            });
        }
        found
    }

    /// Every skill that was checked, with those a lock file lists and no
    /// folder holds.
    pub fn checked(&self) -> BTreeSet<&SkillName> {
        let installed = self.inventory.skills.iter().map(|skill| &skill.name);
        let listed = self.inventory.lock_only.iter().map(|entry| &entry.name);
        installed.chain(listed).collect()
    }
}

/// Request for `capabilities`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CapabilitiesRequest {
    /// Restrict to these harnesses; empty means all. A name without a
    /// catalog row is `invalid_request`.
    pub harnesses: Vec<AgentId>,
    /// Also probe the machine (config presence, runner binary).
    pub observe: bool,
    /// Executables to look up on `PATH` (`npx`, `dotagents`, `gh`). Needs
    /// the `ToolLookup` port; without it a non-empty list is `unsupported`.
    pub tools: Vec<String>,
}

/// Request for `harnesses`. Empty today; kept as a struct rather than `()`
/// so a future per-harness filter matches `CapabilitiesRequest`'s shape
/// without a wire break.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct HarnessesRequest {}

/// Request for `sweep_quarantine`. Empty: the op only ever sweeps the
/// global root (see `ops::sweep_quarantine`'s own doc), so there is nothing
/// for a caller to choose yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SweepQuarantineRequest {}

/// Ways a frontmatter repair may be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RepairApplyMode {
    /// Rewrite the file in place.
    ApplyFix,
    /// Rewrite the installed copy that a ledger owns.
    FixInstalledCopy,
    /// Fork first, then rewrite the fork.
    ForkAndFix,
}

/// A proposed frontmatter repair.
///
/// Invariant: `apply_frontmatter_repair` refuses the proposal when the file
/// no longer matches `expected_fingerprint` or the owner changed. The repair
/// is deterministic: apply recomputes the proposal from the bytes on disk
/// and compares `proposal_id`, so the caller's `proposed_content` is shown,
/// never written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FrontmatterRepairPreview {
    /// Proposal id.
    pub proposal_id: ProposalId,
    /// Target deployment.
    pub deployment_id: DeploymentId,
    /// Absolute path of `SKILL.md`.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
    /// Scope of the deployment's root.
    pub scope: RootScope,
    /// Why the repair is proposed, for a person (the spec rule that fails).
    #[schemars(extend("x-untrusted" = true))]
    pub reason: String,
    /// Owner at preview time.
    pub owner_id: Option<OwnerId>,
    /// Owner kind at preview time.
    pub owner_kind: LifecycleOwnerKind,
    /// Fingerprint of the current `SKILL.md` bytes.
    pub expected_fingerprint: Fingerprint,
    /// Fingerprint of the proposed bytes.
    pub proposed_fingerprint: Fingerprint,
    /// Current `SKILL.md` text, for a side-by-side view.
    #[schemars(extend("x-untrusted" = true))]
    pub original_content: String,
    /// Proposed `SKILL.md` text, for a side-by-side view.
    #[schemars(extend("x-untrusted" = true))]
    pub proposed_content: String,
    /// Unified diff for a person.
    #[schemars(extend("x-untrusted" = true))]
    pub diff: String,
    /// Modes the caller may choose from.
    pub allowed_apply_modes: Vec<RepairApplyMode>,
    /// Warning shown for [`RepairApplyMode::FixInstalledCopy`]: the next
    /// managed update overwrites the fix.
    #[schemars(extend("x-untrusted" = true))]
    pub managed_update_warning: Option<String>,
}

/// Request for `preview_frontmatter_repair`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepairPreviewRequest {
    /// Target deployment.
    pub deployment_id: DeploymentId,
}

/// Request for `apply_frontmatter_repair`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepairApplyRequest {
    /// The preview to apply, unchanged.
    pub preview: FrontmatterRepairPreview,
    /// Chosen mode; must be in `preview.allowed_apply_modes`.
    pub mode: RepairApplyMode,
}

/// Result of `apply_frontmatter_repair`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum RepairOutcome {
    /// The file was rewritten and an event recorded.
    Applied {
        /// History event.
        event_id: EventId,
        /// Deployment written (the fork for `ForkAndFix`).
        deployment_id: DeploymentId,
    },
    /// The file already had the proposed bytes; nothing was written.
    AlreadyApplied {
        /// Deployment inspected.
        deployment_id: DeploymentId,
    },
}

/// Request for `fix_skill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FixSkillRequest {
    /// Skill to run the doctor checks and repairs for.
    pub skill: SkillName,
    /// Only this copy's header is repaired; every copy's when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_id: Option<DeploymentId>,
}

/// One repair `fix_skill` applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FixApplied {
    /// A frontmatter repair was written, the same write
    /// `apply_frontmatter_repair` performs.
    FrontmatterRepair {
        /// Deployment written.
        deployment_id: DeploymentId,
        /// History event.
        event_id: EventId,
    },
}

impl FixApplied {
    pub(crate) fn event_id(&self) -> &EventId {
        match self {
            Self::FrontmatterRepair { event_id, .. } => event_id,
        }
    }
}

/// Stable category for [`UnrepairedIssue`] so a caller can branch on
/// structure instead of matching a substring of `message`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnrepairedIssueKind {
    /// A dangling or unreadable symlink the detail page's own repair card
    /// knows how to fix.
    Link,
    /// A frontmatter field or value `fix_skill` could not repair.
    Frontmatter,
    /// Anything else (registry/lockfile drift, quarantine cap, and so on).
    Other,
}

/// One issue `fix_skill` found but could not repair, named with its path so
/// the caller can show it rather than a generic toast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnrepairedIssue {
    /// Path of the offending file or folder, when the issue names one.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
    /// Message for a person.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
    /// Stable category a caller can branch on instead of `message`.
    pub kind: UnrepairedIssueKind,
}

/// One pair of differing copies: never merged, named for the caller to open
/// side by side in the user's editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConflictSummary {
    /// Skill the conflict belongs to.
    pub skill: SkillName,
    /// One-line summary for a person.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
    /// First copy's path.
    #[schemars(extend("x-untrusted" = true))]
    pub path_a: PathBuf,
    /// Second copy's path.
    #[schemars(extend("x-untrusted" = true))]
    pub path_b: PathBuf,
}

/// Result of `fix_skill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FixSkillOutcome {
    /// Skill the fix ran for.
    pub skill: SkillName,
    /// Repairs written.
    pub applied: Vec<FixApplied>,
    /// Issues named but not repaired, with their paths.
    pub unrepaired: Vec<UnrepairedIssue>,
    /// Conflicts found; the app opens both paths in the user's editor.
    pub conflicts: Vec<ConflictSummary>,
}

/// Request for `diagnose_conflict`: a conflict is a relationship
/// between two deployments of one skill, found by scanning the whole
/// inventory rather than named one deployment at a time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DiagnoseConflictRequest {
    /// Only these skills, by the name of the folder that holds `SKILL.md`;
    /// empty means all.
    pub skills: Vec<SkillName>,
}

/// Result of `diagnose_conflict`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConflictReport {
    /// Every conflict found. Read-only: nothing is written.
    pub conflicts: Vec<ConflictSummary>,
    /// Whether every folder was read. A skill in a folder that was not read
    /// has no row.
    pub completeness: Completeness,
}

/// Request for `doctor`. A doctor pass always runs over the whole scope the
/// running `Runtime` already knows, not one skill at a time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DoctorRequest {
    /// Leave out `requirements`, which runs tools and reaches npm and
    /// GitHub. The desktop's startup pass sets it: the first-run screen
    /// checks requirements on its own.
    pub skip_requirements: bool,
}

/// One violation of a [`crate::doctor::DoctorInvariant`] found by `doctor`,
/// projected from `crate::doctor::DoctorViolation` into a serializable
/// shape: `skill` folds into `detail`'s message text rather than a
/// separate field, since every existing violation message already names
/// the skill when it has one (see each `doctor::check_*` function).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DoctorViolation {
    /// Error for broken state, warning for a retained entry or external link,
    /// off for a folder doctor did not check.
    #[serde(default = "doctor_error_severity")]
    pub severity: Severity,
    /// Which invariant is violated.
    pub invariant: crate::doctor::DoctorInvariant,
    /// Path of the offending entry, when the invariant names one.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
    /// Message for a person.
    #[schemars(extend("x-untrusted" = true))]
    pub detail: String,
}

fn doctor_error_severity() -> Severity {
    Severity::Error
}

/// Result of `doctor`: one pass over every lifecycle invariant in
/// `docs/flows.md`, over the
/// whole scope (every root `scan` knows, every registry and lockfile
/// entry, the quarantine dirs, the journal), independent of any single
/// command's own rollback logic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DoctorReport {
    /// What Skill Studio needs on this Mac (Node.js, Git, the GitHub CLI,
    /// network access), each with how to fix it. Empty for a fixture scope.
    #[serde(default)]
    pub requirements: Vec<crate::requirements::RequirementCheck>,
    /// Estimated skill listing cost per harness and session scope.
    #[serde(default)]
    pub listing_cost: Vec<crate::listing_cost::ListingCost>,
    /// Every violation found; empty means a healthy scope.
    pub violations: Vec<DoctorViolation>,
    /// Skills the pass examined for invariants 1-4 (link, registry,
    /// lockfile, two-states); invariants 5 (quarantine) and 6 (journal)
    /// check one directory and one journal each regardless of skill count,
    /// so this does not add them in.
    pub checked: u32,
}

/// Whether a history event can be restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "restorable")]
pub enum RestoreCapability {
    /// Restore is available.
    Yes,
    /// Already reverted by the named event.
    Reverted {
        /// The restore event.
        by: EventId,
    },
    /// Retention has expired the event's backup.
    BackupExpired {
        /// A previous restore, if the event had already been undone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reverted_by: Option<EventId>,
    },
    /// The row has no inverse.
    NoInverse,
    /// The row's kind is not known to this version of the core.
    UnknownKind,
    /// `pending`, or `failed`/`interrupted` without a `restore_backup`
    /// inverse and a `backup_dir`: the row's inverse never moved what it
    /// describes, or there is no backup for a drift-checked restore to
    /// apply, so applying it would act on live state the row does not own.
    NotCompleted {
        /// The row's status, so a caller can explain the refusal.
        status: String,
    },
}

/// Whether the files an event touched still hold the bytes it recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DriftState {
    /// `list_events` did not compare fingerprints (the row has no inverse,
    /// or the caller did not ask).
    Unchecked,
    /// Live fingerprints match the recorded post-mutation fingerprints.
    Clean,
    /// At least one path changed since the event; restore needs `force`.
    Drifted,
}

/// History row projected for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventDto {
    /// Id.
    pub id: EventId,
    /// Time.
    pub ts: DateTime<Utc>,
    /// Kind, verbatim from the row.
    pub kind: String,
    /// Skill.
    pub skill: SkillName,
    /// Harness, when harness-scoped.
    pub harness: Option<AgentId>,
    /// `global` or `project`.
    pub scope: Option<String>,
    /// Project path, when project-scoped.
    #[schemars(extend("x-untrusted" = true))]
    pub project_path: Option<PathBuf>,
    /// `pending`, `done`, `failed`, or `interrupted`.
    pub status: String,
    /// Whether restore is possible.
    pub restore: RestoreCapability,
    /// Whether the touched files still match the recorded fingerprints.
    pub drift: DriftState,
    /// Relative backup directory, when bytes were preserved.
    #[schemars(extend("x-untrusted" = true))]
    pub backup_dir: Option<String>,
}

/// Request for `list_events`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ListEventsRequest {
    /// Restrict to one skill, by the name of the folder that holds `SKILL.md`.
    pub skill: Option<SkillName>,
    /// Maximum rows; `0` means the core default.
    pub limit: u32,
    /// Pagination cursor: return only rows older than this event. Pass the
    /// last id of the previous page. Ids are ULIDs, so "older" is "sorts
    /// before".
    pub after: Option<EventId>,
    /// Compare live fingerprints with the recorded ones and fill `drift`.
    /// Costs one read per touched path; `false` leaves `Unchecked`.
    pub check_drift: bool,
}

/// Request for `restore_event`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RestoreRequest {
    /// Event to revert.
    pub event_id: EventId,
    /// Proceed on drift; the drifted bytes are backed up first.
    #[serde(default)]
    pub force: bool,
}

/// Result of `restore_event`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RestoreOutcome {
    /// Undo pinned the restored skill because its upstream folder changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_commit: Option<String>,
    /// True when a previous call already restored this event.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_restored: bool,
    /// The completed restore, including the original receipt when this is a retry.
    pub restore_event_id: EventId,
    /// The event that was reverted.
    pub reverted_event_id: EventId,
    /// Paths put back.
    #[schemars(extend("x-untrusted" = true))]
    pub restored_paths: Vec<PathBuf>,
    /// The other changes of the same park, unpark or remove of several skills
    /// that this undo also reverted, newest first. Their paths are in
    /// `restored_paths`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_reverted: Vec<EventId>,
    /// Set when the undo turned a skill off or on for one agent. Of several
    /// agents, the one whose open sessions need the most from the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_switch: Option<AgentSwitched>,
}

/// What an undo of a turn-off or turn-on left for the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSwitched {
    /// The agent.
    pub agent: AgentId,
    /// The plugin whose copy it is. The user's own copy of the same name is
    /// not changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub plugin: Option<String>,
    /// Whether the skill is on for it now.
    pub on: bool,
    /// What the agent's sessions that are already open do now.
    pub open_sessions: OpenSessions,
    /// Where the agent's settings have the skill otherwise after this.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SkillException>,
}

/// One command's health over the rollup window (see [`crate::health::health_rollup`]):
/// how often it ran, how often it failed, and how long it took.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandHealth {
    /// The command name, as recorded in `timing.jsonl`.
    pub command: String,
    /// Calls within the window.
    pub count: u64,
    /// Calls within the window whose outcome was `"error"`.
    pub failures: u64,
    /// Median elapsed milliseconds, nearest-rank.
    pub p50_ms: u64,
    /// 95th-percentile elapsed milliseconds, nearest-rank.
    pub p95_ms: u64,
    /// The most recent failing call's error text, if any failed.
    #[schemars(extend("x-untrusted" = true))]
    pub last_error: Option<String>,
}

/// Request to park one real copy: remove its per-harness links and move its
/// directory into the parked root, in the slot for where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParkRequest {
    /// The copy to park: the Universal folder or an agent's own folder, at
    /// global or project scope. Never a link or a plugin copy.
    pub deployment_id: DeploymentId,
}

/// Skills to park after all names pass validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BatchParkRequest {
    /// Names in the order they will be parked, at most 100.
    pub skills: Vec<SkillName>,
}

/// Results in the requested order. Each newly parked copy has its own event id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BatchParkOutcome {
    /// One normal park result per skill.
    pub items: Vec<ParkOutcome>,
    /// Item that failed after validation, when a runtime error stopped the batch.
    pub failure: Option<BatchFailure>,
    /// Items skipped after the failure.
    pub not_tried: Vec<SkillName>,
}

/// Results of turning a batch of parked skills on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BatchUnparkOutcome {
    /// One normal unpark result per skill, in request order.
    pub items: Vec<UnparkOutcome>,
    /// Item that failed after validation, when a runtime error stopped the batch.
    pub failure: Option<BatchFailure>,
    /// Items skipped after the failure.
    pub not_tried: Vec<SkillName>,
}

/// The failed item and its error. Earlier items keep their normal results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BatchFailure {
    /// Name of the failed item.
    pub skill: SkillName,
    /// Reason the item failed.
    pub error: crate::error::ErrorEntry,
}

/// Request for `park_check`: what to know before a park or a remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParkCheckRequest {
    /// The copy about to be parked or removed.
    pub deployment_id: DeploymentId,
}

/// Result of `park_check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParkCheck {
    /// True when the copy sits in a git work tree and git lists a file under
    /// it, so moving or removing it shows as deleted files in that repo.
    /// False when git is missing, the folder is not in a repo, or git does
    /// not track it (untracked or ignored). `None` when the check could not
    /// run: on macOS without the command line tools, `git` is a stub that
    /// opens an install dialog, so it is not run.
    pub git_tracked: Option<bool>,
    /// The project the copy belongs to, when it is a project copy.
    #[schemars(extend("x-untrusted" = true))]
    pub project: Option<PathBuf>,
}

/// Result of `park`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParkOutcome {
    /// The event written by this request. A copy that already lives in the
    /// parked folder needs no new event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<EventId>,
    /// The requested copy was already in its parked folder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_parked: bool,
    /// The deployment that was parked.
    pub deployment_id: DeploymentId,
    /// Where the directory now lives, under the parked root.
    #[schemars(extend("x-untrusted" = true))]
    pub parked_path: PathBuf,
    /// Notes for the caller; never a reason the park failed. An adapter that
    /// ran `park_check` first puts its git warning here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub warnings: Vec<String>,
    /// What the open sessions of the agent whose folder it is do now. Absent
    /// for the Universal folder, which many agents read, and when nothing moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_sessions: Option<OpenSessions>,
}

/// Request to delete one real copy: a parked copy or a live one. Undo is in
/// Activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscardRequest {
    /// The copy to delete. Never a link or a plugin copy.
    pub deployment_id: DeploymentId,
    /// The copy that stays. Checked again under the lease: the delete is
    /// refused when this copy is gone, so the fix never deletes the last one.
    pub keep_deployment_id: DeploymentId,
}

/// Result of `discard`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscardOutcome {
    /// The `remove` event Activity can undo.
    pub event_id: EventId,
    /// The deployment that was deleted.
    pub deployment_id: DeploymentId,
}

/// Request to unpark one deployment: move its directory back to the
/// universal root and recreate any per-harness link it had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnparkRequest {
    /// The parked deployment to restore.
    pub deployment_id: DeploymentId,
}

/// Result of `unpark`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnparkOutcome {
    /// The `unpark` event.
    pub event_id: EventId,
    /// The deployment that was restored.
    pub deployment_id: DeploymentId,
    /// Where the directory now lives: the folder it was parked from.
    #[schemars(extend("x-untrusted" = true))]
    pub restored_path: PathBuf,
    /// What the open sessions of the agent whose folder it is do now. Absent
    /// for the Universal folder, which many agents read, and when the agent's
    /// own settings still turn the skill off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_sessions: Option<OpenSessions>,
}

/// Request to split one Universal deployment into per-harness copies.
///
/// Every harness in `harnesses` gets a real folder copy; every other
/// harness that read the Universal folder loses the skill, unless it has a
/// separate copy of its own or reads another harness's folder with one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SplitRequest {
    /// The Universal deployment to split.
    pub deployment_id: DeploymentId,
    /// The harnesses that keep the skill. Must not be empty.
    pub harnesses: Vec<AgentId>,
}

/// One folder `split` wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SplitCopy {
    /// The harness that reads this copy.
    pub harness: AgentId,
    /// The copy's folder.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
}

/// Result of `split`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SplitOutcome {
    /// The `split` event.
    pub event_id: EventId,
    /// The Universal deployment that was split.
    pub deployment_id: DeploymentId,
    /// The skill's name.
    pub skill: SkillName,
    /// One entry per chosen harness.
    pub copies: Vec<SplitCopy>,
    /// Links into the Universal folder that were removed.
    #[schemars(extend("x-untrusted" = true))]
    pub removed_links: Vec<PathBuf>,
    /// Where the Universal folder was moved (quarantine), kept for undo.
    #[schemars(extend("x-untrusted" = true))]
    pub quarantine_path: PathBuf,
    /// Plain-language note: `npx skills update` updates only a Universal
    /// copy, so these copies no longer get updates from it.
    pub update_note: String,
}

/// How a copy goes off for one agent alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnOffWay {
    /// One entry in the agent's own settings; no file moves.
    Setting,
    /// The copy in the agent's own folder is parked.
    Park,
}

/// Request to turn one copy of a skill off for one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOffRequest {
    /// A live copy the agent reads, at global or project scope.
    pub deployment_id: DeploymentId,
    /// Change only this project: its own copy, or how it sees a global skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<PathBuf>,
    /// The agent that loses the skill.
    pub agent: AgentId,
}

/// One agent's setting that turns a copy off where the copy is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSetting {
    /// The agent it is for.
    pub agent: AgentId,
    /// The settings file that decides.
    #[schemars(extend("x-untrusted" = true))]
    pub file: PathBuf,
    /// The project of the copy, when the file is not for every project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub project: Option<PathBuf>,
}

/// Where an agent's settings have a skill otherwise than a change of it says,
/// or, in a scan, otherwise than everywhere else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillException {
    /// The agent.
    pub agent: AgentId,
    /// The project it is about; none for everywhere, or for the home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub project: Option<PathBuf>,
    /// Whether it is about the home folder and every project in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_home: bool,
    /// Which of the agent's own agents it is about, such as `plan` of
    /// `OpenCode`; empty for all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub own_agents: Vec<String>,
    /// Whether it loads the skill there; with `own_copy`, only that no setting
    /// turns that copy off. None with `unread`: it is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    /// It is about the project's own copy, which a change of the global one
    /// leaves as it is. Whether the agent loads that copy is not known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_copy: bool,
    /// The settings file that decides; none when no rule does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub file: Option<PathBuf>,
    /// The file could not be read, so a rule in it is not counted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// It is about the agent's app, which still loads the skill: `file` turns
    /// it off in the terminal only. With no file, only the app reads the
    /// folder the skill is in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub app: bool,
}

impl SkillException {
    /// About `agent` and no place yet.
    pub(crate) fn of(agent: &AgentId) -> Self {
        Self {
            agent: agent.clone(),
            project: None,
            in_home: false,
            own_agents: Vec::new(),
            on: None,
            own_copy: false,
            file: None,
            unread: false,
            app: false,
        }
    }

    /// Only the app of `agent` loads the skill.
    pub(crate) fn in_app(agent: &AgentId) -> Self {
        Self {
            on: Some(true),
            app: true,
            ..Self::of(agent)
        }
    }

    /// The settings `file` of `agent` could not be read, which counts in
    /// `project` when one is given.
    pub(crate) fn unread(agent: &AgentId, project: Option<&Path>, file: &Path) -> Self {
        Self {
            project: project.map(Path::to_path_buf),
            file: Some(file.to_path_buf()),
            unread: true,
            ..Self::of(agent)
        }
    }

    /// Ends the headline of a change with `exceptions`.
    pub fn headline(exceptions: &[Self]) -> &'static str {
        if exceptions.iter().all(|by| by.unread) {
            ""
        } else {
            ", but not everywhere"
        }
    }

    /// Whether the change holds nowhere, by a rule for everywhere.
    pub fn is_everywhere(&self) -> bool {
        self.project.is_none()
            && !self.in_home
            && self.own_agents.is_empty()
            && !self.unread
            && !self.app
    }

    /// The sentence about `skill`. `agent` is the agent's name for people.
    pub fn sentence(&self, skill: &str, agent: &str) -> String {
        if self.app {
            return if self.file.is_some() {
                format!("Off in the terminal. The {agent} app has no setting for this and still loads {skill}.")
            } else {
                format!("{agent} loads {skill} in the app only.")
            };
        }
        let place = self.project.as_ref();
        let place = place
            .map(|project| format!(" in {}", project.display()))
            .or_else(|| {
                let in_home = " in your home folder and the projects in it";
                self.in_home.then(|| in_home.to_owned())
            });
        let file = self.file.as_ref().map(|file| file.display());
        if let Some(file) = file.as_ref().filter(|_| self.unread) {
            let unknown = match place {
                Some(place) => format!("whether {agent} loads {skill}{place}"),
                None => format!("what {agent} does with {skill} by the rules there"),
            };
            return format!("Skill Studio could not read {file}, so it does not know {unknown}.");
        }
        if let Some(project) = self.project.as_ref().filter(|_| self.own_copy) {
            return format!(
                "{} has its own copy of {skill}, which this does not turn off for {agent}.",
                project.display()
            );
        }
        let who = match self.own_agents.as_slice() {
            [] => agent.to_owned(),
            [one] => format!("{agent}'s {one} agent"),
            [rest @ .., last] => format!("{agent}'s {} and {last} agents", rest.join(", ")),
        };
        let on = self.on == Some(true);
        let does = match (on, self.own_agents.len() > 1) {
            (true, false) => "still loads",
            (true, true) => "still load",
            (false, false) => "does not load",
            (false, true) => "do not load",
        };
        let by = file.map(|file| {
            let to = if on { "on" } else { "off" };
            let there = if place.is_some() { " there" } else { "" };
            format!(": {file} turns it {to}{there}")
        });
        let (place, by) = (place.unwrap_or_default(), by.unwrap_or_default());
        format!("{who} {does} {skill}{place}{by}.")
    }
}

// The variants go from least to most for the person to do, so the greatest of
// several covers them all.
/// What a session that is already open does after a skill is turned off or on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OpenSessions {
    /// It uses the change from its next message.
    Updated,
    /// It does so when it runs in the agent's own terminal app. A session that
    /// another app runs must be restarted there.
    TerminalUpdated,
    /// The person types `command` in it first.
    Command {
        /// Such as `/reload`.
        command: String,
    },
    /// The agent must be restarted.
    Restart,
}

/// Result of `turn_off_for_agent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOffOutcome {
    /// The event Activity can undo. `None` when the skill was already off.
    pub event_id: Option<EventId>,
    /// The copy that was turned off.
    pub deployment_id: DeploymentId,
    /// The skill's name.
    pub skill: SkillName,
    /// The agent the skill is now off for.
    pub agent: AgentId,
    /// The agent's settings file that now hides the skill. `None` when the
    /// agent has no such setting and a copy was parked instead.
    #[schemars(extend("x-untrusted" = true))]
    pub settings_file: Option<PathBuf>,
    /// Where `agent`'s copy now lives, under the parked root, if it was
    /// parked.
    #[schemars(extend("x-untrusted" = true))]
    pub parked_path: Option<PathBuf>,
    /// What the agent's sessions that are already open do now. `None` when
    /// the skill was already off.
    pub open_sessions: Option<OpenSessions>,
    /// Where the agent's settings have the skill otherwise after this.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SkillException>,
}

/// Result of `turn_on_for_agent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOnOutcome {
    /// The event Activity can undo. `None` when the skill was already on.
    pub event_id: Option<EventId>,
    /// The skill's name.
    pub skill: SkillName,
    /// The agent the skill is now on for.
    pub agent: AgentId,
    /// The agent's settings file. `None` when a parked copy came back
    /// instead.
    #[schemars(extend("x-untrusted" = true))]
    pub settings_file: Option<PathBuf>,
    /// Where the copy parked from the agent's folder is again, when an
    /// earlier turn-off had parked it.
    #[schemars(extend("x-untrusted" = true))]
    pub restored_path: Option<PathBuf>,
    /// What the agent's sessions that are already open do now. `None` when
    /// the skill was already on, or the agent's settings still turn it off.
    pub open_sessions: Option<OpenSessions>,
    /// Where the agent's settings have the skill otherwise after this.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SkillException>,
}

/// Why `turn_off_for_agent` would write nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOffRefusal {
    /// One plain line a person can act on.
    #[schemars(extend("x-untrusted" = true))]
    pub reason: String,
    /// True when parking the copy for every agent is the way out.
    pub off_everywhere: bool,
    /// True when the skill is already off, so there is nothing to do.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_off: bool,
}

/// Result of `turn_off_check`: what to show before the user confirms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOffCheck {
    /// Set when `turn_off_for_agent` would refuse or change nothing.
    pub refusal: Option<AgentOffRefusal>,
    /// How it would turn the skill off.
    pub way: TurnOffWay,
    /// The agent's settings file the turn-off would edit.
    #[schemars(extend("x-untrusted" = true))]
    pub settings_file: Option<PathBuf>,
    /// Whether Git tracks the repo setting or folder this changes.
    /// `None` for a personal setting or when Git could not be asked.
    pub git_tracked: Option<bool>,
    /// The project the copy belongs to, when it is a project copy.
    #[schemars(extend("x-untrusted" = true))]
    pub project: Option<PathBuf>,
    /// Where the agent's settings have the skill otherwise after this.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SkillException>,
}

/// Which of the three ways `ops::install` can put a skill's bytes on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    /// Fetches or copies bytes and stages/swaps them into place directly -
    /// no external CLI.
    Copy,
    /// `npx -y @sentry/dotagents add <source>`.
    Dotagents,
    /// `npx -y skills add <source>`.
    SkillsSh,
}

/// One file `InstallMethod::Copy` stages into the new skill's folder, path
/// relative to the folder root (for example `SKILL.md` or
/// `scripts/run.sh`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstallFile {
    /// Path relative to the skill folder's own root.
    pub relative_path: PathBuf,
    /// The file's bytes.
    pub contents: Vec<u8>,
    /// The `0o777` permission bits the source file had, so a copied
    /// `scripts/run.sh` stays executable. `None` gives the process default;
    /// ignored off Unix.
    #[serde(default)]
    pub mode: Option<u32>,
}

/// Request to install one skill by [`InstallMethod::Copy`], `Dotagents`, or
/// `SkillsSh`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstallRequest {
    /// The folder name the skill will be installed under, both at
    /// `.agents/skills/<name>` and, for `Dotagents`/`SkillsSh`, the name the
    /// CLI is expected to create.
    pub skill: SkillName,
    /// Which method writes the bytes.
    pub method: InstallMethod,
    /// `Global` installs under the scope home; `Project` installs under one
    /// project.
    pub scope: RootScope,
    /// The harness set to install for, as the `skills` CLI's `--agent` list:
    /// harness ids plus the pseudo id `universal` for the shared
    /// `.agents/skills` folder alone. Empty means `universal` only. Codex,
    /// `OpenCode`, and `universal` read the shared folder; Claude
    /// Code, pi, and Grok Build get their own folder (see `link_mode`).
    #[serde(default)]
    pub harnesses: Vec<AgentId>,
    /// How each chosen harness with its own folder receives the skill. See
    /// [`InstallLinkMode`].
    #[serde(default)]
    pub link_mode: InstallLinkMode,
    /// `Universal` is the `skills` CLI's pick above. `PerHarness` (`Copy`
    /// only) gives every chosen harness a real folder in its own skills
    /// folder, Codex and `OpenCode` included, and writes no shared
    /// copy; `link_mode` is ignored.
    #[serde(default)]
    pub destination: SkillDestination,
    /// `Copy` only: the folder's files, staged then swapped into place.
    #[serde(default)]
    pub files: Vec<InstallFile>,
    /// Installer source or Copy origin. Omit for inline files.
    #[serde(default)]
    pub source: Option<String>,
    /// The source's normalized repository identity, for the trust check
    /// (`None` for a source the policy never gates, like a local path).
    #[serde(default)]
    pub trust_identity: Option<String>,
    /// Confirms the trust prompt for `trust_identity`. A first call with
    /// this `false` against an untrusted identity returns
    /// [`InstallOutcome::NeedsTrust`] instead of writing.
    #[serde(default)]
    pub trust_confirmed: bool,
    /// Installs from a source reported for malware. Set only after the
    /// person saw the `reported_source` error and asked to install anyway.
    #[serde(default)]
    pub allow_reported_source: bool,
    /// Saves this call's method and harnesses as the preference
    /// `install_preferences` returns for the next install. Defaults to
    /// `true` so a caller opts out, not in.
    #[serde(default = "default_true")]
    pub save_as_preference: bool,
}

fn default_true() -> bool {
    true
}

/// Result of `install`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum InstallOutcome {
    /// The skill was installed.
    Installed {
        /// The `install` event.
        event_id: EventId,
        /// The skill that was installed.
        skill: SkillName,
        /// Where its canonical folder now lives.
        #[schemars(extend("x-untrusted" = true))]
        deployment_path: PathBuf,
        /// Harnesses that now see the skill through a per-skill link or a
        /// whole-folder link into the shared folder.
        linked_harnesses: Vec<AgentId>,
        /// What happened for each requested harness, in request order.
        #[serde(default)]
        harness_results: Vec<InstallHarnessResult>,
    },
    /// This same install already completed and the requested copies are present.
    AlreadyInstalled {
        /// The skill already present.
        skill: SkillName,
        /// The existing installation's primary folder.
        #[schemars(extend("x-untrusted" = true))]
        deployment_path: PathBuf,
    },
    /// `trust_identity` was set, is not yet trusted, and `trust_confirmed`
    /// was `false`. Nothing was written; retry with `trust_confirmed: true`
    /// once the user confirms.
    NeedsTrust {
        /// The normalized identity that needs confirming.
        #[schemars(extend("x-untrusted" = true))]
        identity: String,
    },
}

// ---------------------------------------------------------------------------
// Install for a harness set (`skills` CLI 1.7.0 `--agent`/`--copy`).
// ---------------------------------------------------------------------------

/// How `install` puts the skill into each chosen harness that has its own
/// folder - the `skills` CLI's symlink/`--copy` choice. `install` forces
/// `Copy` when the chosen harnesses resolve to one folder or fewer, the same
/// as the CLI, and always uses `Link` for `Dotagents`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstallLinkMode {
    /// One real folder at `<scope>/.agents/skills/<name>`, and a relative
    /// symlink to it in each other chosen harness folder.
    #[default]
    Link,
    /// One real folder in each chosen harness folder. The shared folder
    /// gets one only when a harness that reads it is chosen.
    Copy,
}

/// What `install` did for one requested harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum InstallHarnessResult {
    /// The harness reads the skill from the shared folder at `path`, either
    /// directly or because its own folder is a link to the shared folder.
    ReadsShared {
        /// The requested harness (or `universal`).
        harness: AgentId,
        /// The skill folder the harness reads.
        #[schemars(extend("x-untrusted" = true))]
        path: PathBuf,
    },
    /// A relative symlink at `path` points to the shared folder's copy.
    Linked {
        /// The requested harness.
        harness: AgentId,
        /// The new link.
        #[schemars(extend("x-untrusted" = true))]
        path: PathBuf,
    },
    /// A real folder at `path`.
    Copied {
        /// The requested harness.
        harness: AgentId,
        /// The new folder.
        #[schemars(extend("x-untrusted" = true))]
        path: PathBuf,
        /// `true` when a link was asked for but the symlink failed, so the
        /// folder was copied instead.
        link_failed: bool,
    },
    /// Nothing was written for this harness.
    Skipped {
        /// The requested harness.
        harness: AgentId,
        /// Why, in one plain sentence.
        #[schemars(extend("x-untrusted" = true))]
        reason: String,
    },
}

/// Request to take one mutable deployment off disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoveRequest {
    /// The deployment to remove. Must resolve to a universal, canonical
    /// deployment whose owner kind is mutable (`Copy`, `Fork`, `Dotagents`,
    /// or `SkillsSh`) - see [`crate::identity::LifecycleOwnerKind::is_mutable`].
    pub deployment_id: DeploymentId,
}

/// Result of `remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoveOutcome {
    /// The `remove` event.
    pub event_id: EventId,
    /// The deployment that was removed.
    pub deployment_id: DeploymentId,
    /// The skill that was removed.
    pub skill: SkillName,
    /// The removed folder's `TreeHash`, taken before the first write.
    pub tree_hash_before: String,
    /// Where the folder now lives under quarantine, for `Copy`/`Fork`
    /// (never deleted - see `docs/flows.md`'s
    /// Remove row). `None` for `Dotagents`/`SkillsSh`, whose own CLI deletes
    /// the bytes directly, the same as it does for every other build's
    /// remove today.
    #[schemars(extend("x-untrusted" = true))]
    pub quarantine_path: Option<PathBuf>,
}

/// Request for `install_preferences`: which scope's saved preference to
/// read. Defaults to the global root, so a caller that only ever installs
/// globally sends nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct InstallPreferencesRequest {
    /// `Global` reads the scope home's preference; `Project` reads one
    /// project's.
    pub scope: RootScope,
}

impl Default for InstallPreferencesRequest {
    fn default() -> Self {
        Self {
            scope: RootScope::Global,
        }
    }
}

/// The method and harnesses the last successful install saved, or the
/// environment default when nothing has been saved yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstallPreferences {
    /// The saved or defaulted method.
    pub method: InstallMethod,
    /// The saved or defaulted harnesses.
    pub harnesses: Vec<AgentId>,
    /// `false` when `method`/`harnesses` are an environment default rather
    /// than a saved preference (no install has completed on this scope
    /// yet).
    pub saved: bool,
}

/// Request to refresh one already-installed skill in place, via
/// `ops::update`. Reuses [`InstallMethod`]: `Copy` re-stages fresh `files`
/// and swaps them in, quarantining the previous tree; `Dotagents`/`SkillsSh`
/// re-run the same CLI `install` shelled out to, in place over the existing
/// destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateRequest {
    /// The already-installed skill's folder name.
    pub skill: SkillName,
    /// Which method wrote the deployment being refreshed.
    pub method: InstallMethod,
    /// `Global` updates the scope home; `Project` updates one project.
    pub scope: RootScope,
    /// `Copy` only: the fresh files to stage and swap in.
    #[serde(default)]
    pub files: Vec<InstallFile>,
    /// `Dotagents` only: must be present, but no longer reaches the CLI -
    /// the update runs `dotagents install`, which reads the source from the
    /// scope's `agents.toml` entry (see `ops_update`'s module doc).
    #[serde(default)]
    pub source: Option<String>,
    /// `Dotagents` only: an already-resolved commit for a pinned
    /// (`declared_ref`) ledger entry - the caller's own concern, not
    /// re-derived here (see `ops_update`'s module doc). The update writes it
    /// into the staged `ref`, publishing it only with changed files.
    #[serde(default)]
    pub ref_pin: Option<String>,
    /// The folders the caller looked at before confirming this update, each
    /// with its hash then. When set, every folder the update replaces must
    /// be listed and unchanged, or the update refuses with `stale_proposal`
    /// and writes nothing: the skill's own folder, a real copy of it in an
    /// agent's folder for a skills.sh copy. Only the shared folder is
    /// replaced for dotagents. Without this list the backup still guards
    /// against edits made while the installer runs.
    #[serde(default)]
    pub expected_folders: Option<Vec<ExpectedFolder>>,
    /// Updates a skill from a source reported for malware. Set only after the
    /// person saw the `reported_source` error and asked to update anyway.
    #[serde(default)]
    pub allow_reported_source: bool,
}

/// One folder an update replaces, with the tree hash it had when the caller
/// looked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExpectedFolder {
    /// The folder, as an absolute path.
    pub path: PathBuf,
    /// Its git tree SHA-1 at that time, as `git write-tree` gives for the
    /// folder without OS and install litter such as `.DS_Store`.
    pub tree_hash: String,
}

/// Result of `update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateOutcome {
    /// The `update` event.
    pub event_id: EventId,
    /// The skill that was updated.
    pub skill: SkillName,
    /// Where its canonical folder lives.
    #[schemars(extend("x-untrusted" = true))]
    pub deployment_path: PathBuf,
    /// The tree's git tree SHA before this update.
    pub tree_hash_before: String,
    /// The tree's git tree SHA after this update.
    pub tree_hash_after: String,
    /// A source or revision correction is undoable even with identical files.
    #[serde(skip)]
    pub ledger_changed: bool,
    /// The installed version was the newest, so the update wrote nothing and
    /// its event has nothing to undo.
    #[serde(skip)]
    pub wrote_nothing: bool,
}

impl UpdateOutcome {
    /// True when the update left both the files and dotagents record alone.
    pub fn unchanged(&self) -> bool {
        !self.ledger_changed && self.tree_hash_before == self.tree_hash_after
    }
}

/// One skill's result inside an `update_all` batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateAllItem {
    /// The skill this result is for.
    pub skill: SkillName,
    /// The updated copy, when this request succeeded.
    pub outcome: Option<UpdateOutcome>,
    /// Folder of the copy whose update failed, when the request identified one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub target_path: Option<String>,
    /// The specific refusal or failure for this request, including a child process's details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::error::ErrorEntry>,
}

/// Result of `update_all`: one [`UpdateAllItem`] per requested skill, in the
/// order each one finished (not the order requested), plus the message for
/// any that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateAllOutcome {
    /// One entry per skill `update_all` was asked to refresh.
    pub items: Vec<UpdateAllItem>,
    /// One message per failed skill name. Use each item’s error for failures on distinct copies.
    #[serde(default)]
    #[schemars(extend("x-untrusted" = true))]
    pub errors: std::collections::BTreeMap<String, String>,
    /// Skills never started because the batch's cancel token was set; they
    /// have no entry in `items` or `errors`.
    #[serde(default)]
    pub not_run: Vec<SkillName>,
}

/// Request wrapper for `ops::update_all` - the op itself takes a plain
/// `&[UpdateRequest]`; this only exists so an MCP tool has one schema to
/// declare instead of an array-of-objects root schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateAllRequest {
    /// One request per skill to refresh, each its own journal entry; at most 100.
    pub requests: Vec<UpdateRequest>,
}

/// A scan root filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ScanRoot {
    /// Skills directly in ~/.agents/skills.
    Library,
}

/// How an agent copy compares with the library copy in its scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CopyStatus {
    /// A link that resolves to the library copy.
    Link,
    /// A real folder with the same files as the library copy.
    Same,
    /// A real folder with other files, changed after the last install or
    /// update of the skill, or with no lock entry to compare with.
    Differs,
    /// A real folder with other files, all older than the last install or
    /// update in the lock file: the copy did not get that update.
    Stale,
}

impl CopyStatus {
    /// Every status, in the order the CLI lists them.
    pub const ALL: [Self; 4] = [Self::Link, Self::Same, Self::Differs, Self::Stale];

    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Same => "same",
            Self::Differs => "differs",
            Self::Stale => "stale",
        }
    }
}

/// A lock entry with no installed folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LockOnlySkill {
    /// Ledger key.
    pub name: SkillName,
    /// Recorded upstream, or manual for an adopted local folder.
    #[schemars(extend("x-untrusted" = true))]
    pub source: String,
    /// Scope containing the ledger.
    pub scope: RootScope,
}
