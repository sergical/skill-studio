//! The `skill_lists` read: what each agent's skill list holds. An agent
//! shows the model a list of its skills within a budget; past the budget it
//! shortens descriptions, lists names only, or leaves skills out. This
//! answer gives each agent's budget and counts, and the skills it cuts.
//!
//! Built from the `listing` estimate
//! ([`crate::listing_visibility::listing`]) for the home, the list every
//! session starts from.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::identity::{AgentId, RootScope};
use crate::listing_visibility::{ListingReport, ListingState, ListingTier};
use crate::view::{ViewList, ViewRequest};

/// Input of `skill_lists`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SkillListsRequest {
    /// Only this agent's list (`claude-code`, `codex`, ...).
    pub agent: Option<AgentId>,
    /// Skill rows to return; `0` returns only the counts.
    pub limit: Option<usize>,
    /// Continue the skill rows with the `next` of their `page`.
    pub cursor: Option<String>,
    /// Row fields to keep; empty keeps every field.
    pub fields: Vec<String>,
    /// `full` lists every skill, including hidden ones, up to 32 KB per page.
    pub detail: AnswerDetail,
}

impl SkillListsRequest {
    /// The paging part of the input.
    pub fn view(&self) -> ViewRequest {
        ViewRequest {
            limit: self.limit,
            cursor: self.cursor.clone(),
            fields: self.fields.clone(),
            count_by: None,
        }
    }

    /// The question without its paging, which a cursor is bound to.
    #[must_use]
    pub fn cursor_seed(&self) -> Self {
        SkillListsRequest {
            limit: None,
            cursor: None,
            fields: Vec::new(),
            ..self.clone()
        }
    }
}

/// How an agent's list shows one skill.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ListedAs {
    /// Name and whole description.
    Full,
    /// Name and path: all this agent shows of any skill, at any budget.
    NameAndPath,
    /// Excluded independently of the listing budget.
    Hidden,
    /// Name and a shortened description.
    Shortened,
    /// Name only.
    NameOnly,
    /// Not listed: the budget ran out.
    LeftOut,
}

impl ListedAs {
    pub(crate) fn of(state: ListingState) -> Self {
        match state {
            ListingState::Described => Self::Full,
            ListingState::Truncated => Self::Shortened,
            ListingState::NameAndPath => Self::NameAndPath,
            ListingState::NameOnly => Self::NameOnly,
            ListingState::Omitted => Self::LeftOut,
            ListingState::Hidden => Self::Hidden,
        }
    }

    pub(crate) fn cut(self) -> bool {
        matches!(self, Self::Shortened | Self::NameOnly | Self::LeftOut)
    }
}

/// The `skill_lists` answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillListsAnswer {
    /// One row per agent: its budget and how many skills each way.
    pub agents: Vec<AgentSkillList>,
    /// Budget cuts first per agent. Full detail also includes hidden and uncut skills.
    pub skills: Vec<ListedSkill>,
    /// Some of the disk or history could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read, or what the estimate assumed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for SkillListsAnswer {
    const LISTS: &'static [ViewList<'static>] =
        &[ViewList::new("/skills", &["/agent", "/name", "/path"])];

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// One agent's skill list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSkillList {
    /// Agent id.
    pub agent: String,
    /// The list's budget, when the agent has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<u64>,
    /// `characters` or `tokens`.
    pub unit: String,
    /// What the list would cost with nothing cut to fit the budget.
    pub size: u64,
    /// Codex's form for the whole list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<ListingTier>,
    /// Skills listed with their whole description.
    pub full: usize,
    /// Skills listed with a shortened description.
    pub shortened: usize,
    /// Skills listed by name and path, which is all this agent shows of any skill.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub name_and_path: usize,
    /// Skills listed by name only.
    pub name_only: usize,
    /// Skills left out because the budget ran out.
    pub left_out: usize,
    /// Skills not listed on purpose: manual-only, turned off or parked.
    pub hidden: usize,
    /// `detail: "full"`: the tier and the distance to the next one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl AgentSkillList {
    /// Skills shortened, listed by name only or left out.
    pub fn cut(&self) -> usize {
        self.shortened + self.name_only + self.left_out
    }
}

/// One skill in one agent's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListedSkill {
    /// Agent id.
    pub agent: String,
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Folder for a repeated name in full detail.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub path: Option<PathBuf>,
    /// How the list shows it.
    pub listed_as: ListedAs,
    /// Why this skill is hidden.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub hidden_reason: Option<String>,
    /// Manual-only in Claude Code but automatic in Codex.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invocation_mismatch: bool,
}

/// Skills one agent's list cuts, for `overview`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillListCut {
    /// Listed with a shortened description.
    #[serde(skip_serializing_if = "is_zero")]
    pub shortened: usize,
    /// Listed by name only.
    #[serde(skip_serializing_if = "is_zero")]
    pub name_only: usize,
    /// Left out.
    #[serde(skip_serializing_if = "is_zero")]
    pub left_out: usize,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Builds the `skill_lists` answer from the home's listing estimate.
pub fn build_skill_lists(
    report: &ListingReport,
    request: &SkillListsRequest,
    partial: bool,
    mut notes: Vec<String>,
) -> SkillListsAnswer {
    let mut agents = Vec::new();
    let mut skills = Vec::new();
    let full = request.detail == AnswerDetail::Full;
    for listing in report.listings.iter().filter(|l| {
        l.scope == RootScope::Global && request.agent.as_ref().is_none_or(|a| *a == l.harness)
    }) {
        let agent = listing.harness.to_string();
        let mut row = AgentSkillList {
            agent: agent.clone(),
            budget: listing.budget,
            unit: listing.budget_unit.clone(),
            size: listing.full_size,
            tier: listing.thresholds.as_ref().map(|t| t.tier),
            full: 0,
            shortened: 0,
            name_and_path: 0,
            name_only: 0,
            left_out: 0,
            hidden: 0,
            summary: full
                .then(|| listing.thresholds.as_ref().map(|t| t.summary.clone()))
                .flatten(),
        };
        let mut copies = BTreeMap::new();
        if full {
            for entry in &listing.entries {
                *copies.entry(&entry.name).or_insert(0) += 1;
            }
        }
        let mut listed: Vec<ListedSkill> = Vec::new();
        for entry in &listing.entries {
            let listed_as = ListedAs::of(entry.state);
            match listed_as {
                ListedAs::Full => row.full += 1,
                ListedAs::Hidden => row.hidden += 1,
                ListedAs::Shortened => row.shortened += 1,
                ListedAs::NameAndPath => row.name_and_path += 1,
                ListedAs::NameOnly => row.name_only += 1,
                ListedAs::LeftOut => row.left_out += 1,
            }
            if listed_as.cut() || full {
                listed.push(ListedSkill {
                    agent: agent.clone(),
                    name: entry.name.clone(),
                    path: entry
                        .path
                        .as_ref()
                        .filter(|_| copies.get(&entry.name).is_some_and(|n| *n > 1))
                        .cloned(),
                    listed_as,
                    hidden_reason: entry.hidden_reason.clone(),
                    invocation_mismatch: full && entry.invocation_mismatch.is_some(),
                });
            }
        }
        listed.sort_by(|a, b| b.listed_as.cmp(&a.listed_as).then(a.name.cmp(&b.name)));
        skills.extend(listed);
        // How each estimate was made; long, so only on request.
        for note in listing.notes.iter().filter(|_| full) {
            if !notes.contains(note) {
                notes.push(note.clone());
            }
        }
        agents.push(row);
    }
    SkillListsAnswer {
        agents,
        skills,
        partial,
        notes,
    }
}

/// Per agent, the skills its home list cuts; agents that cut none are
/// left out.
pub fn skill_list_cuts(report: &ListingReport) -> BTreeMap<String, SkillListCut> {
    build_skill_lists(report, &SkillListsRequest::default(), false, Vec::new())
        .agents
        .iter()
        .filter(|row| row.cut() > 0)
        .map(|row| {
            (
                row.agent.clone(),
                SkillListCut {
                    shortened: row.shortened,
                    name_only: row.name_only,
                    left_out: row.left_out,
                },
            )
        })
        .collect()
}
