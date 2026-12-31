//! `usage` with `compare: true`: how each agent uses each skill, and what
//! to do about it. One row per skill that is not parked, unused ones
//! included, so a skill one agent uses and another ignores stands out.
//!
//! The advice never says Park for a skill that is new, that another skill
//! points to, or that an agent shows cut short: no uses then says nothing
//! about whether the skill is wanted.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::skill_facts::{
    own_skill_facts, skill_mentions, AgentReadInputs, SkillFacts, UsageState,
};
use crate::agent::skill_lists::ListedAs;
use crate::agent::usage::{UsageAnswer, UsageBy, UsageRequest, UsageRow, UsageWindow};
use crate::identity::{AgentId, RootScope};
use crate::listing_visibility::{ListingEntry, ListingEvidence, ListingReport, ListingState};
use crate::skill_uses::SkillTriggerCounts;

/// A skill younger than this has had no fair chance of use.
pub const NEW_SKILL_DAYS: u32 = 30;

/// Uses that make a pattern, for advice that rests on how a skill is used.
const PATTERN_USES: u32 = 3;

/// What to do about a skill.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UsageAdvice {
    /// An agent's list cuts its description, and that agent never uses it.
    MakeVisible,
    /// One agent reads it in full and never uses it; others use it.
    TurnOff,
    /// Every use was typed by the person.
    ManualOnly,
    /// Nothing uses or needs it.
    Park,
    /// Too new, or the history cannot say.
    NotEnoughEvidence,
    /// Used, or another skill points to it.
    Keep,
}

/// The comparison for one skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillCompare {
    /// What to do.
    pub advice: UsageAdvice,
    /// The agent the advice is about, when it is about one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice_agent: Option<String>,
    /// Why, in one sentence.
    #[schemars(extend("x-untrusted" = true))]
    pub why: String,
    /// Each agent with history that reads or used it.
    pub agents: BTreeMap<String, AgentCompare>,
    /// Days since its folder or install record appeared on this computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_here: Option<u32>,
    /// Skills whose text reads it, runs it or points to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub linked_from: Vec<String>,
}

/// One agent's side of the comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentCompare {
    /// Uses in the window.
    pub uses: u32,
    /// Uses the person typed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub asked: u32,
    /// Uses the agent chose. The rest of `uses` are file reads, which do
    /// not say who started them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chose: u32,
    /// How its skill list shows the skill now, when Skill Studio can tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed_as: Option<ListedAs>,
    /// Description characters it shows, when shortened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown_chars: Option<u64>,
    /// Characters in the whole description, when shortened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_chars: Option<u64>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl AgentCompare {
    fn cut(&self) -> bool {
        matches!(
            self.listed_as,
            Some(ListedAs::Shortened | ListedAs::NameOnly | ListedAs::LeftOut)
        )
    }
}

/// What the host reads beside [`AgentReadInputs`].
#[derive(Clone, Copy)]
pub struct CompareEvidence<'a> {
    /// Uses per skill, then agent, by how each started.
    pub triggers: &'a BTreeMap<String, BTreeMap<String, SkillTriggerCounts>>,
    /// Each agent's skill list.
    pub listing: Option<&'a ListingReport>,
    /// Ask for age lazily. Overview needs only its first few candidates.
    pub days_here: &'a dyn Fn(&[crate::dto::DeploymentDto]) -> Option<u32>,
    /// Shared scan, links and lists were read. Each skill checks its own readers.
    pub complete: bool,
}

/// Builds the answer: the rows with something to do first, then the rest,
/// most used first in each group.
pub fn build_usage_compare(
    inputs: &AgentReadInputs<'_>,
    evidence: CompareEvidence<'_>,
    request: &UsageRequest,
    window: UsageWindow,
    partial: bool,
    notes: Vec<String>,
) -> UsageAnswer {
    let mut rows = Vec::new();
    let mut advice: BTreeMap<UsageAdvice, usize> = BTreeMap::new();
    let mut not_used = 0;
    for facts in own_skill_facts(inputs)
        .iter()
        .filter(|f| !f.parked)
        .filter(|f| request.skill.as_ref().is_none_or(|s| s == f.name()))
    {
        let compare = compare_skill(inputs, &evidence, facts);
        let used_by = |agent: &AgentId| {
            compare
                .agents
                .get(agent.as_str())
                .is_some_and(|a| a.uses > 0)
        };
        if request.agent.as_ref().is_some_and(|a| !used_by(a))
            || request.not_used_by.as_ref().is_some_and(used_by)
        {
            continue;
        }
        *advice.entry(compare.advice).or_default() += 1;
        if facts.usage == UsageState::Unused {
            not_used += 1;
        }
        rows.push(UsageRow {
            skill: Some(facts.name().to_owned()),
            agent: None,
            project: None,
            uses: facts.uses,
            skills: None,
            agents: BTreeMap::new(),
            triggers: BTreeMap::new(),
            unused: false,
            last_used: None,
            compare: Some(compare),
        });
    }
    rows.sort_by(|a, b| {
        let key = |row: &UsageRow| row.compare.as_ref().map(|c| c.advice);
        key(a)
            .cmp(&key(b))
            .then_with(|| b.uses.cmp(&a.uses))
            .then_with(|| a.skill.cmp(&b.skill))
    });
    UsageAnswer {
        window,
        uses: rows.iter().map(|row| row.uses).sum(),
        used: rows.iter().filter(|row| row.uses > 0).count(),
        not_used,
        by: UsageBy::Skill,
        advice,
        rows,
        sessions: Vec::new(),
        observations: Vec::new(),
        partial,
        notes,
    }
}

pub(super) fn compare_skill(
    inputs: &AgentReadInputs<'_>,
    evidence: &CompareEvidence<'_>,
    facts: &SkillFacts<'_>,
) -> SkillCompare {
    let used = facts.row.map(|row| &row.agents);
    let names: BTreeSet<&str> = facts
        .readers
        .iter()
        .map(AgentId::as_str)
        .filter(|agent| inputs.has_complete_history(agent))
        .chain(used.into_iter().flatten().map(|(agent, _)| agent.as_str()))
        .collect();
    let agents: BTreeMap<String, AgentCompare> = names
        .into_iter()
        .map(|agent| (agent.to_owned(), agent_compare(evidence, facts, agent)))
        .collect();
    let mut compare = SkillCompare {
        advice: UsageAdvice::Keep,
        advice_agent: None,
        why: String::new(),
        agents,
        days_here: (evidence.days_here)(&facts.skill.deployments),
        linked_from: skill_mentions(inputs.links, facts.name())
            .1
            .into_iter()
            .map(str::to_owned)
            .collect(),
    };
    advise(&mut compare, facts, inputs, evidence);
    compare
}

fn agent_compare(
    evidence: &CompareEvidence<'_>,
    facts: &SkillFacts<'_>,
    agent: &str,
) -> AgentCompare {
    let triggers = evidence
        .triggers
        .get(facts.name())
        .and_then(|by_agent| by_agent.get(agent));
    let entry = listing_entry(evidence.listing, facts, agent);
    let cut = entry.filter(|e| e.state == ListingState::Truncated);
    AgentCompare {
        uses: facts
            .row
            .and_then(|row| row.agents.get(agent))
            .copied()
            .unwrap_or(0),
        asked: triggers.map_or(0, |t| t.user),
        chose: triggers.map_or(0, |t| t.agent),
        listed_as: entry.and_then(|e| ListedAs::of(e.state)),
        shown_chars: cut.map(|e| e.shown_description_chars),
        full_chars: cut.map(|e| e.full_description_chars),
    }
}

/// The skill's entry in the agent's home list. Only a list Skill Studio
/// can predict counts.
fn listing_entry<'a>(
    listing: Option<&'a ListingReport>,
    facts: &SkillFacts<'_>,
    agent: &str,
) -> Option<&'a ListingEntry> {
    listing?
        .listings
        .iter()
        .filter(|row| {
            row.evidence == ListingEvidence::Preview
                && row.scope == RootScope::Global
                && row.harness.as_str() == agent
        })
        .flat_map(|row| &row.entries)
        .find(|entry| {
            entry.path.as_ref().is_some_and(|path| {
                facts
                    .live
                    .iter()
                    .any(|c| c.path == *path || c.resolved_path.as_ref() == Some(path))
            })
        })
}

/// The first agent whose home list cuts the skill, one with no history
/// included: it may not have had a fair chance to use it.
fn cut_by<'a>(listing: Option<&'a ListingReport>, facts: &SkillFacts<'_>) -> Option<&'a str> {
    listing?
        .listings
        .iter()
        .map(|row| row.harness.as_str())
        .find(|agent| {
            listing_entry(listing, facts, agent).is_some_and(|entry| {
                !matches!(ListedAs::of(entry.state), None | Some(ListedAs::Full))
            })
        })
}

/// Sets the advice, its agent and the reason. The first rule that holds
/// wins.
fn advise(
    compare: &mut SkillCompare,
    facts: &SkillFacts<'_>,
    inputs: &AgentReadInputs<'_>,
    evidence: &CompareEvidence<'_>,
) {
    let gaps: Vec<_> = facts
        .readers
        .iter()
        .filter_map(|agent| {
            let status = inputs.history_status.get(agent.as_str())?;
            status.is_gap().then_some((agent.as_str(), status))
        })
        .collect();
    let complete = evidence.complete && gaps.is_empty();
    let window_days = inputs.window_days;
    let name = |agent: &str| {
        inputs
            .catalog
            .facts
            .iter()
            .find(|f| f.id.as_str() == agent)
            .map_or_else(|| agent.to_owned(), |f| f.display_name.clone())
    };
    let total = facts.uses;
    let linked = !compare.linked_from.is_empty();
    // A window shorter than 30 days cannot show that a skill is unused.
    let settled = complete
        && window_days >= NEW_SKILL_DAYS
        && compare.days_here.is_some_and(|days| days >= NEW_SKILL_DAYS);
    let ignored_cut = compare
        .agents
        .iter()
        .find(|(_, a)| a.uses == 0 && a.cut())
        .map(|(agent, a)| (agent.clone(), a.clone()));

    let (advice, agent, why) = if facts.usage == UsageState::NoHistory {
        (
            UsageAdvice::NotEnoughEvidence,
            None,
            if gaps.is_empty() {
                "No skill activity recorded in 30 days for the agents that can load it.".to_owned()
            } else {
                gaps.iter()
                    .map(|(agent, status)| status.explanation(&name(agent)))
                    .collect::<Vec<_>>()
                    .join(" ")
            },
        )
    } else if let Some((agent, cut)) = ignored_cut.filter(|_| total > 0 || linked) {
        let shown = match (cut.listed_as, cut.shown_chars, cut.full_chars) {
            (Some(ListedAs::LeftOut), ..) => "leaves it out of its skill list".to_owned(),
            (Some(ListedAs::NameOnly), ..) => "lists only its name".to_owned(),
            (_, Some(shown), Some(full)) => {
                format!("shows {shown} of its {full} description characters")
            }
            _ => "shortens its description".to_owned(),
        };
        let why = format!("{} never used it, but {shown}.", name(&agent));
        (UsageAdvice::MakeVisible, Some(agent), why)
    } else if total == 0 && linked {
        let why = format!(
            "No uses, but {} points to it.",
            compare.linked_from.join(", ")
        );
        (UsageAdvice::Keep, None, why)
    } else if total == 0 {
        let why = if let Some(agent) = cut_by(evidence.listing, facts) {
            format!("No uses, but {} cuts its description short.", name(agent))
        } else if !complete {
            "Skill Studio could not check all skill folders, links or lists.".to_owned()
        } else if facts.live.iter().any(|copy| copy.in_git_repo) {
            "No uses here, but a copy is in a git project that others may share.".to_owned()
        } else if window_days < NEW_SKILL_DAYS {
            format!("No uses in {window_days} days; compare {NEW_SKILL_DAYS} days to decide.")
        } else if let Some(days) = compare.days_here.filter(|days| *days < NEW_SKILL_DAYS) {
            format!("No uses, but it is only {days} days old here.")
        } else if !settled {
            "No uses, but its age is unknown.".to_owned()
        } else {
            String::new()
        };
        if why.is_empty() {
            (
                UsageAdvice::Park,
                None,
                format!("No agent used it in {window_days} days, and no skill points to it."),
            )
        } else {
            (UsageAdvice::NotEnoughEvidence, None, why)
        }
    } else if let Some(agent) = compare
        .agents
        .iter()
        .find(|(_, a)| a.uses == 0 && a.listed_as == Some(ListedAs::Full))
        .filter(|_| settled && !linked && total >= PATTERN_USES)
        .map(|(agent, _)| agent.clone())
    {
        let why = format!(
            "{} shows it in full and never used it; other agents used it {total} times.",
            name(&agent)
        );
        (UsageAdvice::TurnOff, Some(agent), why)
    } else if !linked
        && gaps.is_empty()
        && total >= PATTERN_USES
        && facts.model_invocable()
        && compare.agents.values().map(|a| a.asked).sum::<u32>() == total
    {
        (
            UsageAdvice::ManualOnly,
            None,
            format!("You asked for it all {total} times; no agent chose it."),
        )
    } else {
        let times = if total == 1 { "once" } else { "times" };
        let count = if total == 1 {
            times.to_owned()
        } else {
            format!("{total} {times}")
        };
        (
            UsageAdvice::Keep,
            None,
            format!("Used {count} in {window_days} days."),
        )
    };
    compare.advice = advice;
    compare.advice_agent = agent;
    compare.why = why;
}
