//! The `usage` read: uses by skill, agent or project in a window, and with
//! `sessions: true` the recent sessions with the skills each used. The
//! host counts the uses (`skill_studio_host::agent_reads::usage_answer`);
//! this module shapes the answer.
//!
//! As in the CLI, a skill counts once per session. Including zero counts
//! distinguishes unused skills from those with insufficient history.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::usage_compare::{SkillCompare, UsageAdvice};
use crate::identity::AgentId;
use crate::ops::{OpStatus, Outcome};
use crate::skill_sessions::actions;
use crate::skill_uses::UsageObservation;
use crate::view::{ViewList, ViewRequest};

/// What `usage` groups uses by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageBy {
    /// One row per skill.
    #[default]
    Skill,
    /// One row per agent.
    Agent,
    /// One row per project the sessions ran in.
    Project,
}

/// Input of `usage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct UsageRequest {
    /// Days back from now, 1 to 30. Default 30 for usage. Omit for all calls in selected files with actions.
    pub days: Option<u32>,
    /// Local PR attempts and skills loaded before them, with separate push counts.
    /// Accepts days, an in-scope project, paging and detail. Sessions are numbered newest first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub actions: bool,
    /// Start of the window, RFC 3339 or a date. Replaces `days`.
    pub since: Option<String>,
    /// End of the window, not included. Default now.
    pub until: Option<String>,
    /// Only uses by this agent (`claude-code`, `codex`, ...).
    pub agent: Option<AgentId>,
    /// Only uses in this project folder.
    pub project: Option<std::path::PathBuf>,
    /// Only this skill.
    pub skill: Option<String>,
    /// `skill` (default), `agent` or `project`.
    pub by: UsageBy,
    /// Include skills with zero uses. Only `unused: true` confirms non-use.
    pub include_zero: bool,
    /// Compare agents: each skill's uses per agent, how its list shows the
    /// skill, and advice. Includes unused skills.
    pub compare: bool,
    /// With `compare` and this agent (`claude-code`, `codex`, ...): skills it
    /// did not use.
    pub not_used_by: Option<AgentId>,
    /// Also list the recent sessions with the skills each used and the
    /// skills it may have missed.
    pub sessions: bool,
    /// Rows to return; `0` returns only the totals.
    pub limit: Option<usize>,
    /// Continue the rows with the `next` of their `page`.
    pub cursor: Option<String>,
    /// Row fields to keep; empty keeps every field.
    pub fields: Vec<String>,
    /// `full` allows 32 KB and adds history gaps and triggers to regular usage counts.
    pub detail: AnswerDetail,
}

impl UsageRequest {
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
        UsageRequest {
            limit: None,
            cursor: None,
            fields: Vec::new(),
            ..self.clone()
        }
    }
}

/// The window the uses were counted over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageWindow {
    /// Days back from now, when the window is rolling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
    /// Start, RFC 3339.
    pub since: String,
    /// End, RFC 3339, when one was given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

/// Skills used before local PR and push attempts.
#[derive(Default, Serialize, JsonSchema)]
pub struct UsageActions {
    /// The same attempts and counts as `sessions --actions`.
    #[serde(flatten)]
    pub report: actions::Report,
    /// Another change was in progress.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Why the read was partial.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for UsageActions {
    const LISTS: &'static [ViewList<'static>] = actions::Report::LISTS;

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// The `usage` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageAnswer {
    /// The window.
    pub window: UsageWindow,
    /// Uses in the window.
    pub uses: u32,
    /// Skills used in the window.
    pub used: usize,
    /// Skills with no use in the window; `skills {unused}` lists them.
    pub not_used: usize,
    /// What `rows` groups by.
    pub by: UsageBy,
    /// With `compare`: skills per advice.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub advice: BTreeMap<UsageAdvice, usize>,
    /// Most uses first; with `compare`, rows to act on first.
    pub rows: Vec<UsageRow>,
    /// With `sessions: true`: sessions in the window by `at`, newest
    /// first, each with skills it loaded where supported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<UsageSession>,
    /// Full detail, files or roots skipped while counting.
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

impl Outcome for UsageAnswer {
    const LISTS: &'static [ViewList<'static>] = &[ViewList::new("/rows", &["/skill"])];

    fn status(&self) -> OpStatus {
        if self.partial {
            OpStatus::Partial
        } else {
            OpStatus::Ok
        }
    }
}

impl AnswerPayload for UsageAnswer {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/rows", &["/skill", "/agent", "/project"]),
        ViewList::new("/sessions", &["/agent", "/at", "/project"]),
        ViewList::new("/observations", &["/path", "/reason"]),
    ];

    fn lists(&self) -> &'static [ViewList<'static>] {
        // Keep the sessions' share of the page when there are no gaps.
        let lists = <Self as AnswerPayload>::LISTS;
        if self.observations.is_empty() {
            &lists[..2]
        } else {
            lists
        }
    }

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// One skill, agent or project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageRow {
    /// Skill name, by skill.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub skill: Option<String>,
    /// Agent id, by agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// `project:<name>`, or the folder for a project outside the scope,
    /// by project.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub project: Option<String>,
    /// Uses in the window.
    pub uses: u32,
    /// By agent or project: skills used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<usize>,
    /// By skill: uses per agent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, u32>,
    /// Nonzero counts by trigger in this window.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub triggers: BTreeMap<String, u32>,
    /// Only when the skill's readers have enough history to confirm non-use.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unused: bool,
    /// By skill: the last use in the last 30 days, RFC 3339.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<String>,
    /// With `compare`: each agent's side and the advice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compare: Option<SkillCompare>,
}

/// One recent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageSession {
    /// Agent id.
    pub agent: String,
    /// Start (`OpenCode`: last update), RFC 3339.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// The project it ran in.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub project: Option<String>,
    /// Skills it loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub used: Vec<String>,
    /// Skills its first prompt suggests it needed but did not use (a guess).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub missed: Vec<String>,
}

/// One skill's uses in the window, as the host counted them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageTally {
    /// Skill name.
    pub skill: String,
    /// Uses.
    pub uses: u32,
    /// Last use in the last 30 days.
    pub last_used: Option<String>,
    /// Uses per agent.
    pub agents: BTreeMap<String, u32>,
    /// Uses per project label.
    pub projects: BTreeMap<String, u32>,
    /// Uses by trigger, when requested.
    pub triggers: BTreeMap<String, u32>,
    /// History confirms the skill was unused.
    pub unused: bool,
}

/// Builds the `usage` answer from per-skill tallies. `not_used` counts the
/// skills with no use in the window that an agent with retained history
/// reads.
pub fn build_usage(
    window: UsageWindow,
    tallies: &[UsageTally],
    request: &UsageRequest,
    sessions: Vec<UsageSession>,
    partial: bool,
    notes: Vec<String>,
) -> UsageAnswer {
    let used: Vec<&UsageTally> = tallies.iter().filter(|t| t.uses > 0).collect();
    let mut rows: Vec<UsageRow> = match request.by {
        UsageBy::Skill => tallies
            .iter()
            .filter(|t| t.uses > 0 || request.include_zero)
            .map(|t| UsageRow {
                skill: Some(t.skill.clone()),
                agent: None,
                project: None,
                uses: t.uses,
                skills: None,
                agents: t.agents.clone(),
                triggers: t.triggers.clone(),
                unused: t.unused,
                last_used: t.last_used.clone(),
                compare: None,
            })
            .collect(),
        UsageBy::Agent => group(&used, |t| &t.agents, |key, row| row.agent = Some(key)),
        UsageBy::Project => group(&used, |t| &t.projects, |key, row| row.project = Some(key)),
    };
    rows.sort_by(|a, b| {
        b.uses
            .cmp(&a.uses)
            .then_with(|| (&a.skill, &a.agent, &a.project).cmp(&(&b.skill, &b.agent, &b.project)))
    });
    UsageAnswer {
        window,
        uses: used.iter().map(|t| t.uses).sum(),
        used: used.len(),
        not_used: tallies.iter().filter(|t| t.unused).count(),
        by: request.by,
        advice: BTreeMap::new(),
        rows,
        sessions,
        observations: Vec::new(),
        partial,
        notes,
    }
}

fn group(
    used: &[&UsageTally],
    counts: impl Fn(&UsageTally) -> &BTreeMap<String, u32>,
    key: impl Fn(String, &mut UsageRow),
) -> Vec<UsageRow> {
    let mut groups: BTreeMap<&str, (u32, BTreeSet<&str>)> = BTreeMap::new();
    for tally in used {
        for (name, uses) in counts(tally) {
            let group = groups.entry(name.as_str()).or_default();
            group.0 += uses;
            group.1.insert(tally.skill.as_str());
        }
    }
    groups
        .into_iter()
        .map(|(name, (uses, skills))| {
            let mut row = UsageRow {
                skill: None,
                agent: None,
                project: None,
                uses,
                skills: Some(skills.len()),
                agents: BTreeMap::new(),
                triggers: BTreeMap::new(),
                unused: false,
                last_used: None,
                compare: None,
            };
            key(name.to_owned(), &mut row);
            row
        })
        .collect()
}
