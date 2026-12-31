//! The `skills` read: a filtered list of own skills, one row each, sorted
//! by uses or name.
//!
//! Without a `status` filter the list holds the skills agents can have:
//! own skills that are not parked. `status: "parked"` lists parked skills
//! and `status: "missing"` lists lock entries whose folder is gone.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::skill_facts::{
    flagged_plugin_facts, matching_skill_facts, own_skill_facts, AgentReadInputs, DueReview,
    SkillFacts, SkillStatus, UsageState,
};
use crate::agent::where_label::ProjectNames;
use crate::dto::{CopyStatus, DeploymentDto};
use crate::identity::{AgentId, SkillName};
use crate::ops_invocation::InvocationMode;
use crate::skill_uses::UsageObservation;
use crate::view::ViewList;

/// How `skills` sorts its rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillsSort {
    /// Most uses first, then by name.
    #[default]
    Uses,
    /// By name.
    Name,
}

/// A mode filter: how an agent loads the skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModeFilter {
    /// Only when the person asks for it.
    Manual,
    /// The agent may load it on its own.
    Auto,
}

/// What `count_by` counts rows by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillsCountBy {
    /// Mismatches per agent that reads the skill as manual.
    Manual,
    /// Mismatches per agent that reads the skill as automatic.
    Auto,
    /// Skills per source.
    Source,
}

/// The input of `skills`: filters, sort, paging and detail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SkillsRequest {
    /// Match name or description, ignoring case.
    pub query: Option<String>,
    /// Unused for 1–30 days by agents with readable history.
    pub unused: Option<u32>,
    /// Loaded by this agent, e.g. `codex`.
    pub agent: Option<AgentId>,
    /// owner/repo or `manual`.
    pub source: Option<String>,
    /// With a copy in this place: `global` (the shared folder), `global/codex`, `project:app`.
    pub r#where: Option<String>,
    /// Keep skills with this status.
    pub status: Option<SkillStatus>,
    /// Mode for `agent`, or any agent if omitted.
    pub mode: Option<ModeFilter>,
    /// Only name, manual and auto, in name order. Includes inactive copies. No list filters.
    pub mismatches: bool,
    /// Compare copies of these skill names. [] checks all. No list filters.
    pub conflicts: Option<Vec<SkillName>>,
    /// Adds `page.counts`. `manual` and `auto` need `mismatches` or `mode_mismatch`.
    pub count_by: Option<SkillsCountBy>,
    /// `uses` (default) or `name`.
    pub sort: Option<SkillsSort>,
    /// Max rows. Use 0 for counts only.
    pub limit: Option<usize>,
    /// Pass `page.next` with the same filters.
    pub cursor: Option<String>,
    /// Row fields to keep; empty keeps every field.
    pub fields: Vec<String>,
    /// `full` adds `where` and `description`.
    pub detail: AnswerDetail,
}

impl SkillsRequest {
    /// The paging part of the input.
    pub fn view(&self) -> crate::view::ViewRequest {
        crate::view::ViewRequest {
            limit: self.limit,
            cursor: self.cursor.clone(),
            fields: self.fields.clone(),
            count_by: self.count_by.map(|field| match field {
                SkillsCountBy::Manual => "manual".to_owned(),
                SkillsCountBy::Auto => "auto".to_owned(),
                SkillsCountBy::Source => "source".to_owned(),
            }),
        }
    }

    /// The question without its paging, which a cursor is bound to.
    #[must_use]
    pub fn cursor_seed(&self) -> Self {
        SkillsRequest {
            limit: None,
            cursor: None,
            fields: Vec::new(),
            ..self.clone()
        }
    }
}

/// The `skills` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillsAnswer {
    /// Skills that match, before paging.
    pub count: usize,
    /// How many of them were used in the window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<usize>,
    /// Differing pairs across all matching skills before paging.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pairs: Option<usize>,
    /// Days `uses` counts over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_days: Option<u32>,
    /// The rows.
    pub skills: Vec<SkillRow>,
    /// Skipped history for `review_due`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<UsageObservation>,
    /// Some of the disk or history could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for SkillsAnswer {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/skills", &["/name"]),
        ViewList::new("/observations", &["/path", "/reason"]),
    ];

    fn lists(&self) -> &'static [ViewList<'static>] {
        const CONFLICTS: &[ViewList<'static>] =
            &[ViewList::new("/skills", &["/name"]).with_nested("/paths", &["/path", "/version"])];
        if self.pairs.is_some() {
            CONFLICTS
        } else if self.observations.is_empty() {
            &Self::LISTS[..1]
        } else {
            Self::LISTS
        }
    }

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// One skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillRow {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Agents that require an explicit request.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub manual: BTreeSet<AgentId>,
    /// Agents that can load it automatically.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub auto: BTreeSet<AgentId>,
    /// Only for a comparison of conflicting copies.
    #[serde(flatten)]
    pub conflict: Option<CopyConflict>,
    /// The regular list also reports usage and status.
    #[serde(flatten)]
    pub details: Option<SkillDetails>,
}

/// Every copy involved in a conflict appears once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CopyConflict {
    /// Differing pairs for this skill.
    pub pairs: usize,
    /// Folders to compare.
    pub paths: Vec<VersionPath>,
}

/// A folder grouped by content within one skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VersionPath {
    /// Copies with the same number have identical content.
    pub version: usize,
    /// Skill folder.
    #[schemars(extend("x-untrusted" = true))]
    pub path: String,
}

/// The fields gathered for the regular skill list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillDetails {
    /// Uses in the window.
    pub uses: u32,
    /// Agents that load it.
    pub agents: Vec<String>,
    /// owner/repo, or `manual`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub source: Option<String>,
    /// Its statuses; empty when all is well.
    pub status: Vec<SkillStatus>,
    /// Copies that are not parked.
    pub copies: usize,
    /// Only for the `review_due` filter.
    #[serde(flatten)]
    pub review: Option<DueReview>,
    /// `old_copy`, `changed_copy`, `duplicate`: only the old, changed or extra copies.
    /// Otherwise, with `detail: "full"`, every copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: Vec<String>,
    /// `detail: "full"`: the description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub description: Option<String>,
}

/// Compare the same versions as the CLI without repeating each path for every pair.
pub fn conflicting_copies(
    report: &crate::dto::ConflictReport,
    scope: &crate::scope::NormalizedScope,
) -> SkillsAnswer {
    let skills = crate::answers::conflict_versions(report)
        .into_iter()
        .map(|group| {
            let mut paths = Vec::new();
            for (index, copies) in group.versions.into_iter().enumerate() {
                paths.extend(copies.into_iter().map(|path| VersionPath {
                    version: index + 1,
                    path: scope.display_path(path),
                }));
            }
            SkillRow {
                name: group.name.to_owned(),
                manual: BTreeSet::new(),
                auto: BTreeSet::new(),
                conflict: Some(CopyConflict {
                    pairs: group.pairs,
                    paths,
                }),
                details: None,
            }
        })
        .collect::<Vec<_>>();
    let partial = report.completeness == crate::dto::Completeness::Partial;
    SkillsAnswer {
        count: skills.len(),
        used: None,
        pairs: Some(report.conflicts.len()),
        window_days: None,
        skills,
        observations: Vec::new(),
        partial,
        notes: if partial {
            vec!["Some folders could not be read. Other copies may differ.".into()]
        } else {
            Vec::new()
        },
    }
}

/// The configured policies cover parked and disabled copies too. They
/// need neither a usage window nor a scan of the user's sessions.
pub fn configured_mismatches(report: crate::answers::InvocationMismatches) -> SkillsAnswer {
    let skills = report
        .skills
        .into_iter()
        .map(|row| SkillRow {
            name: row.skill,
            manual: row.manual,
            auto: row.auto,
            conflict: None,
            details: None,
        })
        .collect::<Vec<_>>();
    SkillsAnswer {
        count: skills.len(),
        used: None,
        window_days: None,
        pairs: None,
        skills,
        observations: Vec::new(),
        partial: report.completeness == crate::dto::Completeness::Partial,
        notes: Vec::new(),
    }
}

/// Builds the `skills` answer: filter, sort, then one row per skill.
pub fn build_skills_list(
    inputs: &AgentReadInputs<'_>,
    request: &SkillsRequest,
    partial: bool,
    notes: Vec<String>,
) -> SkillsAnswer {
    let names = ProjectNames::for_inventory(inputs.inventory);
    // Review dates follow installed names, including skills only a plugin supplies.
    let due = (request.status == Some(SkillStatus::ReviewDue)).then_some(inputs.review_due);
    let mut facts = if let Some(reviews) = due {
        matching_skill_facts(inputs, |skill| reviews.contains_key(&skill.name.0))
    } else {
        own_skill_facts(inputs)
    };
    if request.status == Some(SkillStatus::Warning) {
        facts.extend(flagged_plugin_facts(inputs));
    }
    let query = request.query.as_deref().map(str::to_lowercase);
    let uses = |facts: &SkillFacts<'_>| {
        request.agent.as_ref().map_or(facts.uses, |agent| {
            facts
                .row
                .and_then(|row| row.agents.get(agent.as_str()))
                .copied()
                .unwrap_or(0)
        })
    };
    let mut skills: Vec<SkillRow> = facts
        .iter()
        .filter(|f| match request.status {
            Some(status) => f.statuses.contains(&status),
            None => !f.parked,
        })
        .filter(|f| {
            query.as_ref().is_none_or(|query| {
                f.name().to_lowercase().contains(query)
                    || f.skill
                        .description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(query))
            })
        })
        .filter(|f| {
            request.unused.is_none()
                || request
                    .agent
                    .as_ref()
                    .map_or(f.usage == UsageState::Unused, |agent| {
                        uses(f) == 0 && inputs.has_complete_history(agent.as_str())
                    })
        })
        .filter(|f| {
            request
                .agent
                .as_ref()
                .is_none_or(|agent| f.readers.contains(agent))
        })
        .filter(|f| {
            request
                .source
                .as_ref()
                .is_none_or(|source| skill_source(f).as_deref() == Some(source.as_str()))
        })
        .filter(|f| {
            request
                .r#where
                .as_ref()
                .is_none_or(|place| f.live.iter().any(|copy| names.copy_label(copy) == *place))
        })
        .filter(|f| {
            request
                .mode
                .is_none_or(|mode| reads_in_mode(f, mode, request.agent.as_ref()))
        })
        .map(|f| {
            let review = due.and_then(|reviews| reviews.get(f.name())).copied();
            skill_row(f, &names, request, uses(f), review)
        })
        .collect();
    if matches!(
        request.status,
        Some(SkillStatus::Missing | SkillStatus::Warning)
    ) && request.agent.is_none()
        && request.unused.is_none()
        && request.mode.is_none()
        && request.r#where.is_none()
    {
        let shown: BTreeSet<String> = skills.iter().map(|row| row.name.clone()).collect();
        skills.extend(
            inputs
                .inventory
                .lock_only
                .iter()
                .filter(|entry| !shown.contains(&entry.name.0))
                .filter(|entry| {
                    query
                        .as_ref()
                        .is_none_or(|q| entry.name.0.to_lowercase().contains(q))
                })
                .filter(|entry| request.source.as_ref().is_none_or(|s| *s == entry.source))
                .map(|entry| SkillRow {
                    name: entry.name.0.clone(),
                    manual: BTreeSet::new(),
                    auto: BTreeSet::new(),
                    conflict: None,
                    details: Some(SkillDetails {
                        uses: inputs
                            .library
                            .rows
                            .iter()
                            .find(|row| row.name == entry.name.0)
                            .map_or(0, |row| row.uses),
                        agents: Vec::new(),
                        source: Some(entry.source.clone()),
                        status: vec![SkillStatus::Missing, SkillStatus::Warning],
                        copies: 0,
                        review: None,
                        r#where: Vec::new(),
                        description: None,
                    }),
                }),
        );
    }
    match request.sort.unwrap_or_default() {
        SkillsSort::Name => skills.sort_by(|a, b| a.name.cmp(&b.name)),
        SkillsSort::Uses => {
            let uses = |row: &SkillRow| row.details.as_ref().map(|d| d.uses);
            skills.sort_by(|a, b| uses(b).cmp(&uses(a)).then_with(|| a.name.cmp(&b.name)));
        }
    }
    SkillsAnswer {
        count: skills.len(),
        used: Some(
            skills
                .iter()
                .filter(|row| row.details.as_ref().is_some_and(|d| d.uses > 0))
                .count(),
        ),
        window_days: Some(inputs.window_days),
        pairs: None,
        skills,
        observations: Vec::new(),
        partial,
        notes,
    }
}

/// The skill's source: owner/repo from the install ledgers, or `manual`.
pub fn skill_source(facts: &SkillFacts<'_>) -> Option<String> {
    facts
        .row
        .and_then(|row| row.source.clone())
        .or_else(|| (!facts.skill.source.is_empty()).then(|| facts.skill.source.clone()))
}

fn reads_in_mode(facts: &SkillFacts<'_>, mode: ModeFilter, agent: Option<&AgentId>) -> bool {
    let wanted = match mode {
        ModeFilter::Manual => InvocationMode::Manual,
        ModeFilter::Auto => InvocationMode::Auto,
    };
    facts
        .modes
        .iter()
        .any(|read| read.mode == wanted && agent.is_none_or(|a| *a == read.harness))
}

/// The copies a row places: the ones its status filter is about, so the
/// agent can act on them, or every copy with `detail: "full"`.
fn row_copies<'a>(facts: &SkillFacts<'a>, request: &SkillsRequest) -> Vec<&'a DeploymentDto> {
    let with_status = |status| {
        facts
            .live
            .iter()
            .copied()
            .filter(|copy| copy.copy_status == Some(status))
            .collect()
    };
    match request.status {
        Some(SkillStatus::OldCopy) => with_status(CopyStatus::Stale),
        Some(SkillStatus::ChangedCopy) => with_status(CopyStatus::Differs),
        Some(SkillStatus::Duplicate) => facts.duplicates.clone(),
        _ if request.detail == AnswerDetail::Full => facts.live.clone(),
        _ => Vec::new(),
    }
}

fn skill_row(
    facts: &SkillFacts<'_>,
    names: &ProjectNames,
    request: &SkillsRequest,
    uses: u32,
    review: Option<DueReview>,
) -> SkillRow {
    let full = request.detail == AnswerDetail::Full;
    let agents = |mode| {
        if request.status != Some(SkillStatus::ModeMismatch) {
            return BTreeSet::new();
        }
        facts
            .modes
            .iter()
            .filter(|r| r.mode == mode)
            .map(|r| r.harness.clone())
            .collect()
    };
    SkillRow {
        name: facts.name().to_owned(),
        manual: agents(InvocationMode::Manual),
        auto: agents(InvocationMode::Auto),
        conflict: None,
        details: Some(SkillDetails {
            uses,
            agents: facts.readers.iter().map(ToString::to_string).collect(),
            source: skill_source(facts),
            status: facts.statuses.iter().copied().collect(),
            copies: facts.live.len(),
            review,
            r#where: row_copies(facts, request)
                .into_iter()
                .map(|copy| names.copy_label(copy))
                .collect(),
            description: facts.skill.description.clone().filter(|_| full),
        }),
    }
}
