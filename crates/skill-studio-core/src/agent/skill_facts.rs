//! Per-skill facts that the `overview`, `skills` and `skill` reads share,
//! derived from one scan, so the three answers agree with each other and
//! with the desktop's Home and Skills pages.
//!
//! Broken, Warnings, which agents read a skill and the one rule for
//! "unused" come from [`crate::skill_health`], the rule set the desktop
//! reads too. This module adds what only the agent reads need: copy refs,
//! repair calls, duplicates, modes and the other statuses.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::copy_ref::copy_ref;
use crate::dto::{CopyStatus, DeploymentDto, InstalledSkillDto, Inventory};
use crate::error::FixCall;
use crate::harness::{HarnessCatalog, HarnessFacts};
use crate::identity::{AgentId, DeploymentId, RootKind, RootScope};
use crate::library::{LibraryReport, LibraryRow};
use crate::ops_invocation::{InvocationDeployment, InvocationMode};
use crate::ops_skill_links::{agent_loads_copy, NamedSkillLink};
use crate::skill_health::{
    counted_copies, is_own_copy, linked_root_problems, live_copies, skill_health, HealthProblem,
};
pub use crate::skill_health::{
    readers_of_copies, skill_usage_state, ProblemCode, ProblemLevel, UsageState,
};
use crate::skill_links::LinkStrength;

/// Evidence for a skill past its saved review date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DueReview {
    /// Saved date, strictly before today in UTC.
    pub review_date: chrono::NaiveDate,
    /// Distinct sessions across agents in the requested window.
    pub sessions: usize,
}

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
    /// Source diagnostics, keyed by canonical agent ID.
    pub history_status: &'a BTreeMap<String, crate::skill_health::HistoryStatus>,
    /// Agents with a skill use in the last 30 days, including removed skills.
    pub agents_with_history: &'a BTreeSet<String>,
    /// Links between skills over the same scan.
    pub links: &'a [NamedSkillLink],
    /// Skills past their review date.
    pub review_due: &'a BTreeMap<String, DueReview>,
    /// Agent facts, for which agents load each copy.
    pub catalog: &'a HarnessCatalog,
    /// Days the uses count over.
    pub window_days: u32,
}

impl AgentReadInputs<'_> {
    pub(super) fn has_complete_history(&self, agent: &str) -> bool {
        self.agents_with_history.contains(agent)
            && !self
                .history_status
                .get(agent)
                .is_some_and(|status| status.is_gap())
    }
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
    /// An agent copy missed the library's last update.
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

/// Return the extra locations in each agent's view. A global copy and a
/// project copy can overlap, while copies in two different projects cannot.
/// Two links to the same physical folder are one copy. Prefer keeping a
/// global shared copy when several locations provide the same skill.
pub(crate) fn duplicate_copies<'a>(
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

/// What parking the `extra` copies of `skill` would do beyond taking a
/// duplicate away, as far as the copies themselves show. Empty when no agent
/// would notice.
pub(crate) fn extra_copy_blockers(
    skill: &InstalledSkillDto,
    extra: &[&DeploymentDto],
    catalog: &HarnessCatalog,
) -> Vec<&'static str> {
    fn place(copy: &DeploymentDto) -> &Path {
        copy.resolved_path.as_ref().unwrap_or(&copy.path)
    }
    let live = live_copies(skill);
    let parked: BTreeSet<_> = extra.iter().map(|copy| place(copy)).collect();
    let (gone, kept): (Vec<&DeploymentDto>, Vec<&DeploymentDto>) =
        live.iter().partition(|copy| parked.contains(&place(copy)));
    let in_same_place = |gone: &DeploymentDto, copy: &DeploymentDto| {
        copy.root.scope == RootScope::Global || copy.root.scope == gone.root.scope
    };
    let keeps_a_copy = |gone: &DeploymentDto, agent: &HarnessFacts| {
        kept.iter()
            .any(|copy| in_same_place(gone, copy) && agent_loads_copy(copy, agent))
    };
    let only_copy = gone.iter().any(|copy| {
        catalog
            .facts
            .iter()
            .any(|agent| agent_loads_copy(copy, agent) && !keeps_a_copy(copy, agent))
    });
    // An extra copy with its own text is more than a duplicate. One that only
    // missed the library's last update is not.
    let is_old = |copy: &DeploymentDto| copy.copy_status == Some(CopyStatus::Stale);
    let edited = |copy: &&DeploymentDto| {
        !is_old(copy)
            && kept.iter().any(|other| {
                in_same_place(copy, other)
                    && !is_old(other)
                    && other.content_hash != copy.content_hash
            })
    };
    [
        extra
            .iter()
            .any(|copy| copy.in_git_repo)
            .then_some("in_git_repo"),
        extra.iter().any(edited).then_some("content_differs"),
        only_copy.then_some("only_copy_for_an_agent"),
        extra
            .iter()
            .any(|copy| crate::ops::refuse_unparkable(copy).is_err())
            .then_some("cannot_be_parked"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Facts for every own skill in the scan, in scan (name) order.
pub fn own_skill_facts<'a>(inputs: &AgentReadInputs<'a>) -> Vec<SkillFacts<'a>> {
    matching_skill_facts(inputs, |skill| skill.deployments.iter().any(is_own_copy))
}

pub(super) fn matching_skill_facts<'a>(
    inputs: &AgentReadInputs<'a>,
    include: impl Fn(&InstalledSkillDto) -> bool,
) -> Vec<SkillFacts<'a>> {
    let rows: BTreeMap<&str, &LibraryRow> = inputs
        .library
        .rows
        .iter()
        .map(|row| (row.name.as_str(), row))
        .collect();
    let mut linked = linked_root_problems(&inputs.inventory.skills);
    inputs
        .inventory
        .skills
        .iter()
        .filter(|skill| include(skill))
        .map(|skill| {
            let extra = linked.remove(skill.name.0.as_str()).unwrap_or_default();
            skill_facts(
                inputs,
                skill,
                rows.get(skill.name.0.as_str()).copied(),
                extra,
            )
        })
        .collect()
}

/// Facts for skills that only plugins ship and whose script hides the code it
/// runs. A plugin's other problems are not the person's to fix, but this
/// warning is about safety, so the Warnings count and list include it.
pub fn flagged_plugin_facts<'a>(inputs: &AgentReadInputs<'a>) -> Vec<SkillFacts<'a>> {
    inputs
        .inventory
        .skills
        .iter()
        .filter(|skill| {
            !skill.deployments.iter().any(is_own_copy)
                && skill.deployments.iter().any(|c| c.hidden_code.is_some())
        })
        .map(|skill| one_skill_facts(inputs, skill))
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
    let extra = linked_root_problems(&inputs.inventory.skills)
        .remove(skill.name.0.as_str())
        .unwrap_or_default();
    skill_facts(inputs, skill, row, extra)
}

/// What a problem is, for an agent: the header violation as scanned, or a
/// sentence for the other codes.
/// What `skills`, `skill` and `fix` say about a lock entry with no folder.
pub(crate) const NO_FOLDER: &str = "A lock file lists it, but its folder is missing.";

pub(crate) fn problem_message(problem: &HealthProblem) -> String {
    match problem.code {
        ProblemCode::BrokenLink => "A link whose target is missing.".to_owned(),
        ProblemCode::CopiesDiffer => "This copy's content differs from the library copy.".to_owned(),
        ProblemCode::ParkedCopyLeftBehind => {
            "A parked copy and a live copy of the same folder both exist.".to_owned()
        }
        ProblemCode::LinkedRoot => format!(
            "The agent reads the Universal folder through a root link at {}, so its skills cannot be turned off one at a time.",
            problem.message
        ),
        ProblemCode::NoFolder => NO_FOLDER.to_owned(),
        ProblemCode::HiddenCode => format!(
            "{} {}",
            problem.message,
            crate::skill_health::HIDDEN_CODE_ADVICE
        ),
        ProblemCode::NoDescription
        | ProblemCode::UnreadableHeader
        | ProblemCode::HeaderWarning
        | ProblemCode::ReportedSource
        | ProblemCode::HomePath
        | ProblemCode::NeedsMissingSkill => {
            problem.message.clone()
        }
    }
}

fn skill_facts<'a>(
    inputs: &AgentReadInputs<'a>,
    skill: &'a InstalledSkillDto,
    row: Option<&'a LibraryRow>,
    linked_root: Vec<HealthProblem>,
) -> SkillFacts<'a> {
    let own = counted_copies(skill);
    let live = live_copies(skill);
    let parked = !own.is_empty() && live.is_empty();
    let mut health = skill_health(skill, inputs.catalog);
    health.problems.extend(linked_root);
    let readers = health.readers;

    let mut statuses = BTreeSet::new();
    let problems: Vec<SkillProblem> = health
        .problems
        .iter()
        .map(|problem| {
            let copy = problem
                .copy
                .as_ref()
                .and_then(|id| live.iter().chain(&own).find(|c| c.id == *id));
            let repairable = inputs.live_scope
                && problem
                    .message
                    .ends_with(crate::frontmatter_repair::UNQUOTED_COLON_NOTE)
                && copy.is_some_and(|copy| {
                    crate::ops::desktop_repair_apply_modes(copy)
                        .contains(&crate::dto::RepairApplyMode::ApplyFix)
                });
            SkillProblem {
                level: problem.level,
                code: problem.code,
                message: problem_message(problem),
                copy: problem.copy.as_ref().map(copy_ref),
                fix: repairable
                    .then(|| FixCall::new("fix", serde_json::json!({ "skills": [skill.name.0] }))),
            }
        })
        .collect();
    let drifting: Vec<&DeploymentDto> = health
        .problems
        .iter()
        .filter(|p| p.code == ProblemCode::CopiesDiffer)
        .filter_map(|p| {
            live.iter()
                .copied()
                .find(|c| Some(&c.id) == p.copy.as_ref())
        })
        .collect();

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
    if inputs.review_due.contains_key(&skill.name.0) {
        statuses.insert(SkillStatus::ReviewDue);
    }
    let uses = row.map_or(0, |row| row.uses);
    SkillFacts {
        skill,
        row,
        modes,
        live,
        parked,
        usage: skill_usage_state(
            uses,
            &readers,
            inputs.agents_with_history,
            inputs.history_status,
        ),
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

/// Whether another skill needs `name`. It can read that skill's files by a
/// path such as `../name/SKILL.md`, so a second copy somewhere else does not
/// stand in for the one next to it.
pub(super) fn is_needed_by_a_skill(links: &[NamedSkillLink], name: &str) -> bool {
    links
        .iter()
        .any(|link| link.to == name && link.from != name && link.strength == LinkStrength::Needs)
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
