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
use crate::identity::AgentId;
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
    /// Keep skills with this status.
    pub status: Option<SkillStatus>,
    /// Mode for `agent`, or any agent if omitted.
    pub mode: Option<ModeFilter>,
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
            count_by: None,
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
    /// Days `uses` counts over.
    pub window_days: u32,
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
        if self.observations.is_empty() {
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
    /// `detail: "full"`: where each copy is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: Vec<String>,
    /// `detail: "full"`: the description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub description: Option<String>,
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
                .mode
                .is_none_or(|mode| reads_in_mode(f, mode, request.agent.as_ref()))
        })
        .map(|f| {
            let review = due.and_then(|reviews| reviews.get(f.name())).copied();
            skill_row(f, &names, request.detail, uses(f), review)
        })
        .collect();
    if matches!(
        request.status,
        Some(SkillStatus::Missing | SkillStatus::Warning)
    ) && request.agent.is_none()
        && request.unused.is_none()
        && request.mode.is_none()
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
        );
    }
    match request.sort.unwrap_or_default() {
        SkillsSort::Name => skills.sort_by(|a, b| a.name.cmp(&b.name)),
        SkillsSort::Uses => {
            skills.sort_by(|a, b| b.uses.cmp(&a.uses).then_with(|| a.name.cmp(&b.name)));
        }
    }
    SkillsAnswer {
        count: skills.len(),
        window_days: inputs.window_days,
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

fn skill_row(
    facts: &SkillFacts<'_>,
    names: &ProjectNames,
    detail: AnswerDetail,
    uses: u32,
    review: Option<DueReview>,
) -> SkillRow {
    let full = detail == AnswerDetail::Full;
    SkillRow {
        name: facts.name().to_owned(),
        uses,
        agents: facts.readers.iter().map(ToString::to_string).collect(),
        source: skill_source(facts),
        status: facts.statuses.iter().copied().collect(),
        copies: facts.live.len(),
        review,
        r#where: if full {
            facts.live.iter().map(|c| names.copy_label(c)).collect()
        } else {
            Vec::new()
        },
        description: facts.skill.description.clone().filter(|_| full),
    }
}
