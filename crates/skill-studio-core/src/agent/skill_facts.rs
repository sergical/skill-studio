//! Per-skill facts that the `overview`, `skills` and `skill` reads share,
//! derived from one scan, so the three answers agree with each other and
//! with the desktop's Home and Skills pages.
//!
//! The rules follow the desktop's, which own the words:
//!
//! - Own skills only: a skill whose only copies are in a plugin cache is
//!   the plugin's (`ownSkillsView`).
//! - Broken: an agent cannot load the skill: a copy is a broken link, or
//!   its header has no description or YAML no agent can read
//!   (`specViolationSeverity` in `packages/lib/src/skill-health.ts`).
//! - Warnings: copies whose content differs from the library copy, header
//!   problems agents disagree about, or a lock entry with no folder.
//! - Unused: an agent that reads a copy has readable history and the skill
//!   has no use in the window; with no such agent the answer is
//!   `no_history`, never unused (`skillUsageIn30Days` in
//!   `packages/lib/src/home-summary.ts`).

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::copy_ref::copy_ref;
use crate::dto::{CopyStatus, DeploymentDto, InstalledSkillDto, Inventory};
use crate::error::FixCall;
use crate::harness::HarnessCatalog;
use crate::identity::{AgentId, DeploymentId, RootKind, RootScope};
use crate::library::{LibraryReport, LibraryRow};
use crate::ops_invocation::{InvocationDeployment, InvocationMode};
use crate::ops_skill_links::{agent_loads_copy, NamedSkillLink};
use crate::skill_links::LinkStrength;

/// Everything the agent reads are built from: one scan and what the host
/// read around it.
#[derive(Debug, Clone, Copy)]
pub struct AgentReadInputs<'a> {
    /// Whether this read is over a writable live scope.
    pub live_scope: bool,
    /// The scan.
    pub inventory: &'a Inventory,
    /// Library rows over the same scan with `all: true`: uses in the
    /// window, uses by agent, modes and source per skill.
    pub library: &'a LibraryReport,
    /// Invocation modes of agents that can load each particular copy.
    pub copy_modes: &'a BTreeMap<DeploymentId, Vec<InvocationDeployment>>,
    /// Agents with any counted use in the last 30 days: the agents whose
    /// history is readable.
    pub agents_with_history: &'a BTreeSet<String>,
    /// Links between skills over the same scan.
    pub links: &'a [NamedSkillLink],
    /// Skills past their review date.
    pub review_due: &'a BTreeSet<String>,
    /// Agent facts, for which agents load each copy.
    pub catalog: &'a HarnessCatalog,
    /// Days the uses count over.
    pub window_days: u32,
}

/// A status a skill can have; the `skills` tool filters on it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SkillStatus {
    /// An agent cannot load it.
    Broken,
    /// Agents load it, but something needs a look.
    Warning,
    /// An agent copy missed the library's last update. Local only:
    /// `check_updates` asks each source.
    Update,
    /// An agent can read two distinct copies in one project or globally.
    Duplicate,
    /// Parked for every agent.
    Parked,
    /// Turned off for at least one agent.
    TurnedOff,
    /// An agent copy is older than the library copy.
    OldCopy,
    /// An agent copy has its own changes.
    ChangedCopy,
    /// One agent reads it manual and another automatic.
    ModeMismatch,
    /// Past its review date.
    ReviewDue,
    /// A lock file lists it, but its folder is missing.
    Missing,
}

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
}

/// One problem with a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillProblem {
    /// Broken or warning.
    pub level: ProblemLevel,
    /// What kind of problem.
    pub code: ProblemCode,
    /// What is wrong, in a few words. Can quote the header.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
    /// The copy it is about, by ref.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy: Option<String>,
    /// The call that repairs it, when Skill Studio can.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<FixCall>,
}

/// What the history says about one skill's uses in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageState {
    /// At least one use.
    Used,
    /// No use, and an agent that reads it has readable history.
    Unused,
    /// No use, and no agent that reads it has readable history.
    NoHistory,
}

/// The one rule for "unused": used when it has a use in the window; else
/// unused only when an agent that reads a copy of it has readable history;
/// else `no_history`.
pub fn skill_usage_state(
    uses: u32,
    readers: &BTreeSet<AgentId>,
    agents_with_history: &BTreeSet<String>,
) -> UsageState {
    if uses > 0 {
        UsageState::Used
    } else if readers
        .iter()
        .any(|agent| agents_with_history.contains(agent.as_str()))
    {
        UsageState::Unused
    } else {
        UsageState::NoHistory
    }
}

/// How badly one header problem hurts a skill: the desktop's
/// `specViolationSeverity`, so both count the same skills as Broken.
fn header_problem_level(violation: &str) -> Option<(ProblemLevel, ProblemCode)> {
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

/// The facts about one own skill.
#[derive(Debug, Clone)]
pub struct SkillFacts<'a> {
    /// The skill as scanned.
    pub skill: &'a InstalledSkillDto,
    /// Its library row: uses, modes and source.
    pub row: Option<&'a LibraryRow>,
    /// Own copies that are not parked, broken links included.
    pub live: Vec<&'a DeploymentDto>,
    /// Supported modes of agents that read these live copies.
    pub modes: Vec<&'a InvocationDeployment>,
    /// Every own copy is parked.
    pub parked: bool,
    /// Agents that load a live copy.
    pub readers: BTreeSet<AgentId>,
    /// Broken and warning problems, broken first.
    pub problems: Vec<SkillProblem>,
    /// Live copies whose content differs from the library copy.
    pub drifting: Vec<&'a DeploymentDto>,
    /// Extra physical copies that at least one agent sees together.
    pub duplicates: Vec<&'a DeploymentDto>,
    /// Every status the skill has.
    pub statuses: BTreeSet<SkillStatus>,
    /// Uses in the window.
    pub uses: u32,
    /// Used, unused or no readable history.
    pub usage: UsageState,
}

impl SkillFacts<'_> {
    /// The skill's name.
    pub fn name(&self) -> &str {
        &self.skill.name.0
    }

    /// True when the skill is Broken.
    pub fn is_broken(&self) -> bool {
        self.statuses.contains(&SkillStatus::Broken)
    }

    /// True when an agent may load it without being asked: any mode is
    /// automatic, or no mode is known.
    pub fn model_invocable(&self) -> bool {
        self.modes.is_empty()
            || self
                .modes
                .iter()
                .any(|read| read.mode == InvocationMode::Auto)
    }
}

/// A copy that is the skill's own, not a plugin's.
fn is_own_copy(copy: &DeploymentDto) -> bool {
    !matches!(copy.root.kind, RootKind::PluginCache(_))
}

/// The copy every other copy is measured against: the library copy (a
/// real folder in `.agents/skills`, global first), else the first live real
/// copy with content. The desktop's `driftReference`.
fn drift_reference<'a>(real: &[&'a DeploymentDto]) -> Option<&'a DeploymentDto> {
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

/// Return the extra locations in each agent's view. A global copy and a
/// project copy can overlap, while copies in two different projects cannot.
/// Two links to the same physical folder are one copy. Prefer keeping a
/// global shared copy when several locations provide the same skill.
fn duplicate_copies<'a>(
    live: &[&'a DeploymentDto],
    catalog: &HarnessCatalog,
) -> Vec<&'a DeploymentDto> {
    if live.len() < 2 {
        return Vec::new();
    }
    let mut ordered = live.to_vec();
    ordered.sort_by_key(|copy| {
        (
            copy.root.scope != RootScope::Global,
            copy.root.kind != RootKind::Universal,
            copy.is_symlink,
            &copy.path,
        )
    });
    ordered
        .iter()
        .enumerate()
        .filter_map(|(index, &copy)| {
            let path = copy.resolved_path.as_ref().unwrap_or(&copy.path);
            if ordered[..index]
                .iter()
                .any(|other| other.resolved_path.as_ref().unwrap_or(&other.path) == path)
            {
                return None;
            }
            let overlaps = ordered[..index].iter().any(|other| {
                (other.root.scope == RootScope::Global || other.root.scope == copy.root.scope)
                    && catalog.facts.iter().any(|agent| {
                        agent_loads_copy(copy, agent) && agent_loads_copy(other, agent)
                    })
            });
            overlaps.then_some(copy)
        })
        .collect()
}

/// Facts for every own skill in the scan, in scan (name) order.
pub fn own_skill_facts<'a>(inputs: &AgentReadInputs<'a>) -> Vec<SkillFacts<'a>> {
    let rows: BTreeMap<&str, &LibraryRow> = inputs
        .library
        .rows
        .iter()
        .map(|row| (row.name.as_str(), row))
        .collect();
    inputs
        .inventory
        .skills
        .iter()
        .filter(|skill| skill.deployments.iter().any(is_own_copy))
        .map(|skill| skill_facts(inputs, skill, rows.get(skill.name.0.as_str()).copied()))
        .collect()
}

/// Facts for one skill, a plugin's included.
pub fn one_skill_facts<'a>(
    inputs: &AgentReadInputs<'a>,
    skill: &'a InstalledSkillDto,
) -> SkillFacts<'a> {
    let row = inputs
        .library
        .rows
        .iter()
        .find(|row| row.name == skill.name.0);
    skill_facts(inputs, skill, row)
}

fn skill_facts<'a>(
    inputs: &AgentReadInputs<'a>,
    skill: &'a InstalledSkillDto,
    row: Option<&'a LibraryRow>,
) -> SkillFacts<'a> {
    let mut own: Vec<&DeploymentDto> = skill
        .deployments
        .iter()
        .filter(|c| is_own_copy(c))
        .collect();
    if own.is_empty() {
        // A plugin's skill: its plugin copies are the ones agents read.
        own = skill.deployments.iter().collect();
    }
    let live: Vec<&DeploymentDto> = own
        .iter()
        .copied()
        .filter(|c| c.root.kind != RootKind::Parked)
        .collect();
    let parked = !own.is_empty() && live.is_empty();
    let readers: BTreeSet<AgentId> = inputs
        .catalog
        .facts
        .iter()
        .filter(|facts| live.iter().any(|copy| agent_loads_copy(copy, facts)))
        .map(|facts| facts.id.clone())
        .collect();

    let mut problems = Vec::new();
    let mut statuses = BTreeSet::new();
    for copy in &live {
        if copy.symlink_is_broken {
            problems.push(SkillProblem {
                level: ProblemLevel::Broken,
                code: ProblemCode::BrokenLink,
                message: "A link whose target is missing.".to_owned(),
                copy: Some(copy_ref(&copy.id)),
                fix: None,
            });
            continue;
        }
        for violation in &copy.spec_violations {
            if let Some((level, code)) = header_problem_level(violation) {
                let repairable = inputs.live_scope
                    && violation.ends_with(crate::frontmatter_repair::UNQUOTED_COLON_NOTE)
                    && crate::ops::desktop_repair_apply_modes(copy)
                        .contains(&crate::dto::RepairApplyMode::ApplyFix);
                if !problems
                    .iter()
                    .any(|p: &SkillProblem| p.code == code && p.message == *violation)
                {
                    problems.push(SkillProblem {
                        level,
                        code,
                        message: violation.clone(),
                        copy: Some(copy_ref(&copy.id)),
                        fix: repairable.then(|| {
                            FixCall::new("fix", serde_json::json!({ "skill": skill.name.0 }))
                        }),
                    });
                }
            }
        }
    }
    let real: Vec<&DeploymentDto> = live
        .iter()
        .copied()
        .filter(|c| !c.is_symlink && !c.symlink_is_broken)
        .collect();
    let drifting: Vec<&DeploymentDto> = drift_reference(&real)
        .filter(|reference| !reference.content_hash.is_empty())
        .map(|reference| {
            real.iter()
                .copied()
                .filter(|c| {
                    c.id != reference.id
                        && !c.content_hash.is_empty()
                        && c.content_hash != reference.content_hash
                })
                .collect()
        })
        .unwrap_or_default();
    for copy in &drifting {
        problems.push(SkillProblem {
            level: ProblemLevel::Warning,
            code: ProblemCode::CopiesDiffer,
            message: "This copy's content differs from the library copy.".to_owned(),
            copy: Some(copy_ref(&copy.id)),
            fix: None,
        });
    }
    problems.sort_by_key(|p| p.level == ProblemLevel::Warning);

    if problems.iter().any(|p| p.level == ProblemLevel::Broken) {
        statuses.insert(SkillStatus::Broken);
    }
    if problems.iter().any(|p| p.level == ProblemLevel::Warning) {
        statuses.insert(SkillStatus::Warning);
    }
    let duplicates = duplicate_copies(&live, inputs.catalog);
    if !duplicates.is_empty() {
        statuses.insert(SkillStatus::Duplicate);
    }
    if parked {
        statuses.insert(SkillStatus::Parked);
    }
    if live
        .iter()
        .any(|c| c.disabled_by.is_some() || !c.disabled_readers.is_empty() || c.studio_disabled)
    {
        statuses.insert(SkillStatus::TurnedOff);
    }
    for copy in &live {
        match copy.copy_status {
            Some(CopyStatus::Stale) => {
                statuses.insert(SkillStatus::OldCopy);
                statuses.insert(SkillStatus::Update);
            }
            Some(CopyStatus::Differs) => {
                statuses.insert(SkillStatus::ChangedCopy);
            }
            _ => {}
        }
    }
    let modes: Vec<_> = live
        .iter()
        .filter_map(|c| inputs.copy_modes.get(&c.id))
        .flatten()
        .filter(|read| read.mode != InvocationMode::Unsupported)
        .collect();
    if modes.iter().any(|read| read.mode == InvocationMode::Manual)
        && modes.iter().any(|read| read.mode == InvocationMode::Auto)
    {
        statuses.insert(SkillStatus::ModeMismatch);
    }
    if inputs.review_due.contains(&skill.name.0) {
        statuses.insert(SkillStatus::ReviewDue);
    }
    let uses = row.map_or(0, |row| row.uses);
    SkillFacts {
        skill,
        row,
        modes,
        live,
        parked,
        usage: skill_usage_state(uses, &readers, inputs.agents_with_history),
        readers,
        problems,
        drifting,
        duplicates,
        statuses,
        uses,
    }
}

/// Skills that need or hand off to `name` (strong links), by name: they
/// stop working when `name` goes.
pub fn skill_dependents<'a>(links: &'a [NamedSkillLink], name: &str) -> Vec<&'a str> {
    let mut names: Vec<&str> = links
        .iter()
        .filter(|link| {
            link.to == name
                && link.from != name
                && matches!(link.strength, LinkStrength::Needs | LinkStrength::HandsOff)
        })
        .map(|link| link.from.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Skills `name` links to, and skills that link to `name`, any strength.
pub fn skill_mentions<'a>(links: &'a [NamedSkillLink], name: &str) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut mentions = Vec::new();
    let mut mentioned_by = Vec::new();
    for link in links {
        if link.from == name && link.to != name {
            mentions.push(link.to.as_str());
        } else if link.to == name && link.from != name {
            mentioned_by.push(link.from.as_str());
        }
    }
    for list in [&mut mentions, &mut mentioned_by] {
        list.sort_unstable();
        list.dedup();
    }
    (mentions, mentioned_by)
}
