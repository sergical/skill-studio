//! The one rule set for what is wrong with a skill, which agents load it,
//! and whether it is unused. The desktop's Home and Skills pages, the MCP
//! reads and the CLI all classify skills with these functions, so they name
//! the same skills under Broken, Warnings and Unused.
//!
//! - Broken: an agent cannot load the skill. A copy is a link whose target
//!   is missing, or its header has no description or YAML no agent can read.
//! - Warning: agents load the skill, but it needs a look. A header problem
//!   agents disagree about, a copy whose content differs from the library
//!   copy, a parked copy left next to a live one, an agent that reads the
//!   Universal folder through a root link, a script that hides the code it
//!   runs, or a lock entry with no folder.
//! - Unused: no use in the window, and an agent that loads a copy has
//!   readable history. With no such agent the answer is `no_history`.
//!
//! Only the skill's own copies count; a plugin's copies count only for a
//! skill that has no own copy. Parked copies count only as the parked half
//! of a parked copy left behind.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::{DeploymentDto, InstalledSkillDto, MissingSkill};
use crate::harness::HarnessCatalog;
use crate::identity::{AgentId, DeploymentId, RootKind, RootScope};
use crate::ops_skill_links::agent_loads_copy;

/// Whether a problem stops an agent from loading the skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemLevel {
    /// An agent cannot load the skill.
    Broken,
    /// Agents load it; it still needs a look.
    Warning,
}

/// What kind of problem a skill has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    /// A copy is a link whose target is missing.
    BrokenLink,
    /// The header has no description, so no agent can pick the skill.
    NoDescription,
    /// The header is YAML that agents cannot read.
    UnreadableHeader,
    /// The header has a problem some agents skip the skill for.
    HeaderWarning,
    /// A copy's content differs from the library copy.
    CopiesDiffer,
    /// A parked copy sits next to a live copy in the folder it came from.
    ParkedCopyLeftBehind,
    /// One Universal folder link prevents individual switches.
    LinkedRoot,
    /// A lock file lists the skill, but no folder of it was found.
    NoFolder,
    /// `message` names a script that runs hidden code, a malware pattern.
    HiddenCode,
    /// A copy's source is on the list of sources reported for malware.
    ReportedSource,
    /// An agent lacks a required skill.
    NeedsMissingSkill,
    /// A path may not work here.
    HomePath,
}

/// What to say about a skill flagged [`ProblemCode::ReportedSource`]. It
/// tells an agent not to use the skill, since agents read this too.
pub(crate) const REPORTED_SOURCE_ADVICE: &str = "This skill's source is on the list of sources reported for malware, so do not use it until you have checked what it does, or remove it.";

/// What to say after the path of a script flagged [`ProblemCode::HiddenCode`].
/// It tells an agent not to run the script, since agents read this too.
pub(crate) const HIDDEN_CODE_ADVICE: &str = "unpacks hidden text and runs it as code, as malicious skills do. Do not run it. Check where the skill came from, or remove the skill.";

impl ProblemCode {
    /// The codes of Broken problems: the ones that stop an agent loading
    /// the skill.
    pub const BROKEN: [Self; 3] = [
        Self::BrokenLink,
        Self::NoDescription,
        Self::UnreadableHeader,
    ];
}

/// One problem with a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HealthProblem {
    /// Broken or warning.
    pub level: ProblemLevel,
    /// What kind of problem.
    pub code: ProblemCode,
    /// The copy it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<DeploymentId>,
    /// The other copy the problem names: the library copy a differing copy
    /// is compared with, or the live copy next to a parked copy left behind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_copy: Option<DeploymentId>,
    /// For a header problem, the violation as the scan wrote it.
    #[serde(default)]
    pub message: String,
}

/// What is wrong with one skill and which agents load it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillHealth {
    /// Broken problems first, then warnings.
    #[serde(default)]
    pub problems: Vec<HealthProblem>,
    /// Agents that load a live copy.
    #[serde(default)]
    pub readers: BTreeSet<AgentId>,
}

impl SkillHealth {
    /// The health of a lock entry with no folder.
    pub fn no_folder() -> Self {
        SkillHealth {
            problems: vec![HealthProblem {
                level: ProblemLevel::Warning,
                code: ProblemCode::NoFolder,
                copy: None,
                other_copy: None,
                message: String::new(),
            }],
            readers: BTreeSet::new(),
        }
    }

    /// True when an agent cannot load the skill.
    pub fn is_broken(&self) -> bool {
        self.problems
            .iter()
            .any(|p| p.level == ProblemLevel::Broken)
    }

    /// True when the skill has a warning.
    pub fn has_warning(&self) -> bool {
        self.problems
            .iter()
            .any(|p| p.level == ProblemLevel::Warning)
    }
}

/// How a header violation affects agents loading the skill. A cosmetic note
/// remains visible in diagnostics without counting toward Needs attention.
pub(crate) fn header_problem_level(violation: &str) -> Option<(ProblemLevel, ProblemCode)> {
    let unquoted_colon = violation.starts_with("invalid YAML frontmatter")
        && violation.ends_with(crate::frontmatter_repair::UNQUOTED_COLON_NOTE);
    if violation.starts_with("missing required frontmatter field: description") {
        return Some((ProblemLevel::Broken, ProblemCode::NoDescription));
    }
    if violation.starts_with("invalid YAML frontmatter") && !unquoted_colon {
        return Some((ProblemLevel::Broken, ProblemCode::UnreadableHeader));
    }
    let note = (violation.starts_with("name \"")
        && violation.contains("must be 1-64 lowercase a-z0-9 characters"))
        || matches!(
            violation,
            "description exceeds 1024 characters"
                | "compatibility exceeds 500 characters"
                | "SKILL.md exceeds recommended 500 lines"
        );
    (!note).then_some((ProblemLevel::Warning, ProblemCode::HeaderWarning))
}

/// A copy that is the skill's own, not a plugin's.
pub fn is_own_copy(copy: &DeploymentDto) -> bool {
    !matches!(copy.root.kind, RootKind::PluginCache(_))
}

/// The skill's own copies, or its plugin copies when it has no own copy.
pub fn counted_copies(skill: &InstalledSkillDto) -> Vec<&DeploymentDto> {
    let own: Vec<&DeploymentDto> = skill
        .deployments
        .iter()
        .filter(|c| is_own_copy(c))
        .collect();
    if own.is_empty() {
        skill.deployments.iter().collect()
    } else {
        own
    }
}

/// Counted copies that are not parked, broken links included.
pub fn live_copies(skill: &InstalledSkillDto) -> Vec<&DeploymentDto> {
    counted_copies(skill)
        .into_iter()
        .filter(|c| c.root.kind != RootKind::Parked)
        .collect()
}

/// Agents that currently load at least one of these copies.
pub fn readers_of_copies(copies: &[&DeploymentDto], catalog: &HarnessCatalog) -> BTreeSet<AgentId> {
    catalog
        .facts
        .iter()
        .filter(|facts| copies.iter().any(|copy| agent_loads_copy(copy, facts)))
        .map(|facts| facts.id.clone())
        .collect()
}

/// The copy every other copy is measured against: the library copy (a
/// real folder in `.agents/skills`, global first), else the first real copy
/// with content.
pub fn drift_reference<'a>(real: &[&'a DeploymentDto]) -> Option<&'a DeploymentDto> {
    let universal = |scope_global: bool| {
        real.iter().copied().find(|copy| {
            copy.root.kind == RootKind::Universal
                && (copy.root.scope == RootScope::Global) == scope_global
        })
    };
    universal(true)
        .or_else(|| universal(false))
        .or_else(|| real.iter().copied().find(|c| !c.content_hash.is_empty()))
}

/// Live real copies whose content differs from the reference, with the
/// reference.
fn drifting_copies<'a>(
    live: &[&'a DeploymentDto],
) -> (Vec<&'a DeploymentDto>, Option<&'a DeploymentDto>) {
    let real: Vec<&DeploymentDto> = live
        .iter()
        .copied()
        .filter(|c| !c.is_symlink && !c.symlink_is_broken)
        .collect();
    let Some(reference) = drift_reference(&real).filter(|r| !r.content_hash.is_empty()) else {
        return (Vec::new(), None);
    };
    let drifting = real
        .iter()
        .copied()
        .filter(|c| {
            c.id != reference.id
                && !c.content_hash.is_empty()
                && c.content_hash != reference.content_hash
        })
        .collect();
    (drifting, Some(reference))
}

/// A live, enabled, real folder: the kind a parked copy can be left behind
/// next to.
fn is_live_folder(copy: &DeploymentDto) -> bool {
    matches!(
        copy.root.kind,
        RootKind::Universal | RootKind::Harness(_) | RootKind::Legacy(_)
    ) && !copy.is_symlink
        && !copy.symlink_is_broken
        && !copy.shared_via_whole_dir_link
        && copy.disabled_by.is_none()
        && !copy.studio_disabled
}

/// Each parked copy whose origin folder has a live copy again, with that
/// live copy: an install, sync or hand move put a folder back where the
/// parked one came from.
pub fn left_behind_pairs(skill: &InstalledSkillDto) -> Vec<(&DeploymentDto, &DeploymentDto)> {
    let copies = counted_copies(skill);
    copies
        .iter()
        .filter_map(|parked| {
            let origin = parked.parked_origin.as_ref()?;
            let live = copies
                .iter()
                .find(|copy| is_live_folder(copy) && copy.root == *origin)?;
            Some((*parked, *live))
        })
        .collect()
}

/// The problems and readers of one skill, without root links (see
/// [`inventory_health`], which adds them).
pub fn skill_health(skill: &InstalledSkillDto, catalog: &HarnessCatalog) -> SkillHealth {
    let live = live_copies(skill);
    let mut problems: Vec<HealthProblem> = Vec::new();
    // Plugin copies count here even next to an own copy: an agent can run
    // their scripts too. A link and the folder it points to are one script,
    // reported once. Two folders are two scripts to remove.
    let mut hidden_in: BTreeSet<&Path> = BTreeSet::new();
    for copy in &skill.deployments {
        let Some(script) = &copy.hidden_code else {
            continue;
        };
        if copy.root.kind != RootKind::Parked
            && hidden_in.insert(copy.resolved_path.as_deref().unwrap_or(&copy.path))
        {
            problems.push(HealthProblem {
                level: ProblemLevel::Warning,
                code: ProblemCode::HiddenCode,
                copy: Some(copy.id.clone()),
                other_copy: None,
                message: script.clone(),
            });
        }
    }
    // The Universal folder first: it is the copy `remove` takes.
    if let Some(copy) = live
        .iter()
        .filter(|copy| copy.reported_source)
        .min_by_key(|copy| copy.root.kind != RootKind::Universal)
    {
        problems.push(HealthProblem {
            level: ProblemLevel::Warning,
            code: ProblemCode::ReportedSource,
            copy: Some(copy.id.clone()),
            other_copy: None,
            message: REPORTED_SOURCE_ADVICE.to_owned(),
        });
    }
    // The same instruction often appears through several agent links.
    if let Some((copy, reference)) = live
        .iter()
        .find_map(|copy| copy.home_paths.first().map(|reference| (copy, reference)))
    {
        let reason = if reference.shared_skill.is_some() {
            "points to a skill missing from the shared folder"
        } else {
            "uses an absolute path that may not work here"
        };
        problems.push(HealthProblem {
            level: ProblemLevel::Warning,
            code: ProblemCode::HomePath,
            copy: Some(copy.id.clone()),
            other_copy: None,
            message: format!("SKILL.md:{} {reason}.", reference.line),
        });
    }
    let readers = readers_of_copies(&live, catalog);
    // One warning per skill named, whichever copies name it.
    let mut named: BTreeMap<&str, (&DeploymentDto, &MissingSkill, BTreeSet<&AgentId>)> =
        BTreeMap::new();
    for copy in &live {
        for missing in &copy.missing_skills {
            let entry = named
                .entry(&missing.name)
                .or_insert((copy, missing, BTreeSet::new()));
            entry.2.extend(&missing.agents);
        }
    }
    for (copy, missing, agents) in named.into_values() {
        problems.push(HealthProblem {
            level: ProblemLevel::Warning,
            code: ProblemCode::NeedsMissingSkill,
            copy: Some(copy.id.clone()),
            other_copy: None,
            message: missing_skill_message(missing, &agents, &readers, catalog),
        });
    }
    for copy in &live {
        if copy.symlink_is_broken {
            problems.push(HealthProblem {
                level: ProblemLevel::Broken,
                code: ProblemCode::BrokenLink,
                copy: Some(copy.id.clone()),
                other_copy: None,
                message: String::new(),
            });
            continue;
        }
        for violation in &copy.spec_violations {
            let Some((level, code)) = header_problem_level(violation) else {
                continue;
            };
            if !problems
                .iter()
                .any(|p| p.code == code && p.message == *violation)
            {
                problems.push(HealthProblem {
                    level,
                    code,
                    copy: Some(copy.id.clone()),
                    other_copy: None,
                    message: violation.clone(),
                });
            }
        }
    }
    let (drifting, reference) = drifting_copies(&live);
    for copy in drifting {
        problems.push(HealthProblem {
            level: ProblemLevel::Warning,
            code: ProblemCode::CopiesDiffer,
            copy: Some(copy.id.clone()),
            other_copy: reference.map(|r| r.id.clone()),
            message: String::new(),
        });
    }
    for (parked, live) in left_behind_pairs(skill) {
        problems.push(HealthProblem {
            level: ProblemLevel::Warning,
            code: ProblemCode::ParkedCopyLeftBehind,
            copy: Some(parked.id.clone()),
            other_copy: Some(live.id.clone()),
            message: String::new(),
        });
    }
    problems.sort_by_key(|p| p.level == ProblemLevel::Warning);
    SkillHealth { problems, readers }
}

/// "SKILL.md:16 runs the skill grilling, which is not installed." It names
/// the agents when the skill is there for some of the skill's agents.
fn missing_skill_message(
    missing: &MissingSkill,
    agents: &BTreeSet<&AgentId>,
    readers: &BTreeSet<AgentId>,
    catalog: &HarnessCatalog,
) -> String {
    let does = if missing.runs {
        "runs the skill"
    } else {
        "reads a file of the skill"
    };
    let file: String = missing
        .file
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_FILE_CHARS)
        .collect();
    let mut message = format!(
        "{file}:{} {does} {}, which is not installed",
        missing.line, missing.name
    );
    if readers.iter().any(|reader| !agents.contains(reader)) {
        let names: Vec<&str> = agents
            .iter()
            .map(|id| {
                catalog
                    .get(id)
                    .map_or(id.as_str(), |facts| facts.display_name.as_str())
            })
            .collect();
        message.push_str(" for ");
        message.push_str(&names.join(", "));
    }
    message + "."
}

/// The most of a file's path that a problem's message shows.
const MAX_FILE_CHARS: usize = 120;

/// A global agent copy reached through a root that links the whole
/// Universal folder: the agent and the root folder.
fn linked_root(copy: &DeploymentDto) -> Option<(&AgentId, &Path)> {
    if copy.root.scope != RootScope::Global || !copy.shared_via_whole_dir_link {
        return None;
    }
    let (RootKind::Harness(agent) | RootKind::Legacy(agent)) = &copy.root.kind else {
        return None;
    };
    Some((agent, copy.path.parent()?))
}

/// Root-link warnings by skill name. A root link is one problem for a whole
/// agent, so it is reported once per agent and root, on the first skill by
/// name that it reaches.
pub fn linked_root_problems(skills: &[InstalledSkillDto]) -> BTreeMap<&str, Vec<HealthProblem>> {
    let mut first: BTreeMap<(&AgentId, &Path), (&str, &DeploymentDto)> = BTreeMap::new();
    for skill in skills {
        for copy in live_copies(skill) {
            let Some(key) = linked_root(copy) else {
                continue;
            };
            let name = skill.name.0.as_str();
            first
                .entry(key)
                .and_modify(|entry| {
                    if name < entry.0 {
                        *entry = (name, copy);
                    }
                })
                .or_insert((name, copy));
        }
    }
    let mut by_skill: BTreeMap<&str, Vec<HealthProblem>> = BTreeMap::new();
    for ((_, root), (name, copy)) in first {
        by_skill.entry(name).or_default().push(HealthProblem {
            level: ProblemLevel::Warning,
            code: ProblemCode::LinkedRoot,
            copy: Some(copy.id.clone()),
            other_copy: None,
            message: root.display().to_string(),
        });
    }
    by_skill
}

/// [`skill_health`] for every skill in a scan, in scan order, with the
/// root-link warnings.
pub fn inventory_health(
    skills: &[InstalledSkillDto],
    catalog: &HarnessCatalog,
) -> Vec<SkillHealth> {
    let mut linked = linked_root_problems(skills);
    skills
        .iter()
        .map(|skill| {
            let mut health = skill_health(skill, catalog);
            if let Some(extra) = linked.remove(skill.name.0.as_str()) {
                health.problems.extend(extra);
            }
            health
        })
        .collect()
}

/// What the reader knows independently of whether any skill was used.
/// A missing source is common for agents that are not installed. Only
/// gaps in an existing source make another reader's zero inconclusive.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum HistoryStatus {
    /// No local transcript or history database was found.
    NoFiles,
    /// A refresh has more records to read.
    Indexing,
    /// Some records were invalid or over the size limit.
    SkippedRecords,
    /// A file or directory could not be read.
    Unreadable,
    /// Discovery is off for a source with local history.
    Disabled,
}

impl HistoryStatus {
    /// Whether this condition can hide a use.
    pub fn is_gap(self) -> bool {
        self != Self::NoFiles
    }

    /// Explain an agent’s history without local paths or raw errors.
    pub fn explanation(self, agent: &str) -> String {
        match self {
            Self::NoFiles => format!("No local history found for {agent}."),
            Self::Indexing => format!("Skill Studio is still reading {agent} history."),
            Self::SkippedRecords => format!("Skill Studio skipped some {agent} records."),
            Self::Unreadable => format!("Skill Studio could not read all of {agent}’s history."),
            Self::Disabled => format!("{agent} history is turned off in discovery settings."),
        }
    }
}

/// What the history says about one skill's uses in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageState {
    /// At least one use.
    Used,
    /// No use. At least one reader has history and none has gaps.
    Unused,
    /// No recorded use. History is missing or incomplete.
    NoHistory,
}

/// The one rule for "unused": used when it has a use in the window; else
/// unused only with positive history and no read gaps for its readers;
/// else `no_history`.
pub fn skill_usage_state(
    uses: u32,
    readers: &BTreeSet<AgentId>,
    agents_with_history: &BTreeSet<String>,
    history_status: &BTreeMap<String, HistoryStatus>,
) -> UsageState {
    if uses > 0 {
        UsageState::Used
    } else if readers.iter().any(|agent| {
        history_status
            .get(agent.as_str())
            .is_some_and(|status| status.is_gap())
    }) {
        UsageState::NoHistory
    } else if readers
        .iter()
        .any(|agent| agents_with_history.contains(agent.as_str()))
    {
        UsageState::Unused
    } else {
        UsageState::NoHistory
    }
}
