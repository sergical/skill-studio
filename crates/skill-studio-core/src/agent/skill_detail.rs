//! The `skill` read: one skill in full. Its description and source, uses
//! by agent, each copy (`ref`, `where`, link or real copy, which agents
//! read it and in which mode, its status), its problems with a `fix` call
//! when Skill Studio can repair them, the skills it mentions and that
//! mention it, its review date, and its last 3 changes.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::copy_ref::{copy_ref, looks_like_copy_ref, resolve_copy};
use crate::agent::skill_facts::{
    one_skill_facts, skill_dependents, skill_mentions, AgentReadInputs, SkillProblem, SkillStatus,
    UsageState,
};
use crate::agent::skills_list::skill_source;
use crate::agent::where_label::ProjectNames;
use crate::dto::{
    AgentSetting, CopyStatus, DeploymentDto, DriftState, EventDto, InstalledSkillDto,
    RestoreCapability, SkillException,
};
use crate::error::{CoreError, FixCall};
use crate::identity::{BackingRelationship, DeploymentId, RootKind};
use crate::ops_invocation::InvocationMode;
use crate::skill_evals::EvalScore;
use crate::view::ViewList;

/// Changes listed per skill.
pub const RECENT_CHANGES: usize = 3;

/// Input of `skill`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillRequest {
    /// Skill name, or the `ref` or full id of one of its copies.
    pub name: String,
    /// `full` adds each copy's full id and path and raises the size limit
    /// from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Copies to return. Without it, copies until the answer is 4 KB.
    pub limit: Option<usize>,
    /// Continue the copies with the `next` of the `page`.
    pub cursor: Option<String>,
}

impl SkillRequest {
    /// The paging part of the input.
    pub fn view(&self) -> crate::view::ViewRequest {
        crate::view::ViewRequest {
            limit: self.limit,
            cursor: self.cursor.clone(),
            ..crate::view::ViewRequest::default()
        }
    }
}

/// The `skill` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillAnswer {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// The description from its header.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub description: Option<String>,
    /// owner/repo, plugin@marketplace, or `manual`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub source: Option<String>,
    /// Its statuses; empty when all is well.
    pub status: Vec<SkillStatus>,
    /// Days `uses` counts over.
    pub window_days: u32,
    /// Uses in the window.
    pub uses: u32,
    /// Uses by agent.
    pub uses_by_agent: BTreeMap<String, u32>,
    /// Used, unused, or no readable history.
    pub usage: UsageState,
    /// Every copy, parked and plugin copies included.
    pub copies: Vec<SkillCopy>,
    /// Where an agent has the global copy otherwise than everywhere else, or
    /// where that is not known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SkillException>,
    /// What is wrong, broken first.
    pub problems: Vec<SkillProblem>,
    /// Skills it links to.
    #[schemars(extend("x-untrusted" = true))]
    pub mentions: Vec<String>,
    /// Known callers that need or run this skill, by name across all copies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub dependents: Vec<String>,
    /// Other skills that only mention or list it.
    #[schemars(extend("x-untrusted" = true))]
    pub mentioned_by: Vec<String>,
    /// The saved review date, YYYY-MM-DD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_date: Option<String>,
    /// Saved eval scores, the newest per model: how agents did on the
    /// skill's own test cases with and without it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evals: Vec<EvalScore>,
    /// The last changes, newest first, each with its undo handle.
    pub changes: Vec<SkillChange>,
    /// Some of the disk or history could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for SkillAnswer {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/copies", &["/ref"]),
        ViewList::new("/exceptions", &["/agent", "/project"]),
        ViewList::new("/problems", &["/code", "/copy", "/message"]),
        ViewList::new("/dependents", &[]),
        ViewList::new("/mentions", &[]),
        ViewList::new("/mentioned_by", &[]),
        ViewList::new("/evals", &["/model"]),
        ViewList::new("/changes", &["/at", "/kind"]),
    ];

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// Link, real copy, or a link whose target is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CopyKind {
    /// A link to another copy.
    Link,
    /// A real folder.
    Copy,
    /// A link whose target is missing.
    BrokenLink,
}

/// The state of one copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CopyState {
    /// Parked: no agent reads it.
    Parked,
    /// Turned off for at least one agent.
    TurnedOff,
    /// Older than the library copy.
    Old,
    /// Has its own changes.
    Changed,
    /// Its content differs from the library copy.
    Differs,
}

/// One copy of the skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillCopy {
    /// Short handle for this copy.
    pub r#ref: String,
    /// Where it is.
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: String,
    /// Link, real copy, or broken link.
    pub kind: CopyKind,
    /// Agents that load this copy, and the mode each reads the skill in
    /// (`null` when the control is unsupported or unreadable).
    pub agents: BTreeMap<String, Option<InvocationMode>>,
    /// Its states; empty when all is well.
    pub status: Vec<CopyState>,
    /// The agents' settings that turn it off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off_by: Vec<AgentSetting>,
    /// `detail: "full"`: the full id, which every input also accepts.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub id: Option<DeploymentId>,
    /// `detail: "full"`: the folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub path: Option<String>,
}

/// One past change to the skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillChange {
    /// When it happened.
    pub at: DateTime<Utc>,
    /// What it was (`park`, `remove`, `install`, ...).
    #[schemars(extend("x-untrusted" = true))]
    pub kind: String,
    /// The agent it was for, when it was for one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Absent when it finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Pass to `undo` to reverse it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub undo: Option<String>,
    /// The files changed after it, so `undo` refuses.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited_since: bool,
}

/// The skill `input` names: a skill name, or the ref or full id of one of
/// its copies. `Ok(None)` when only a lock entry has that name.
pub fn find_skill<'a>(
    inputs: &AgentReadInputs<'a>,
    input: &str,
) -> Result<Option<&'a InstalledSkillDto>, CoreError> {
    let input = input.trim();
    if let Some(skill) = inputs.inventory.skills.iter().find(|s| s.name.0 == input) {
        return Ok(Some(skill));
    }
    if looks_like_copy_ref(input) || input.starts_with(DeploymentId::PREFIX) {
        return resolve_copy(inputs.inventory, input).map(|(skill, _)| Some(skill));
    }
    if inputs.inventory.lock_only.iter().any(|e| e.name.0 == input) {
        return Ok(None);
    }
    let query = inputs.inventory.closest_skill(input).unwrap_or(input);
    Err(inputs.inventory.missing_skill(input).with_fix(FixCall::new(
        "skills",
        serde_json::json!({ "query": query }),
    )))
}

/// History and saved review date for this skill.
#[derive(Clone, Copy)]
pub struct SkillDetailRecords<'a> {
    /// Up to three recent changes.
    pub events: &'a [EventDto],
    /// Saved review date, including future dates.
    pub review_date: Option<NaiveDate>,
    /// Newest saved eval score per model.
    pub evals: &'a [EvalScore],
}

/// Builds the `skill` answer for `input`. `events` are the skill's past
/// changes, newest first; `review_date` its saved review date.
pub fn build_skill_detail(
    inputs: &AgentReadInputs<'_>,
    input: &str,
    detail: AnswerDetail,
    records: SkillDetailRecords<'_>,
    partial: bool,
    notes: Vec<String>,
) -> Result<SkillAnswer, CoreError> {
    let changes: Vec<SkillChange> = records
        .events
        .iter()
        .take(RECENT_CHANGES)
        .map(|event| SkillChange {
            at: event.ts,
            kind: event.kind.clone(),
            agent: event.harness.as_ref().map(ToString::to_string),
            status: (event.status != "done").then(|| event.status.clone()),
            undo: (event.restore == RestoreCapability::Yes).then(|| event.id.0.clone()),
            edited_since: event.drift == DriftState::Drifted,
        })
        .collect();
    let skill = find_skill(inputs, input)?;
    let name = skill.map_or(input.trim(), |s| s.name.0.as_str());
    let (mentions, mentioned_by) = skill_mentions(inputs.links, name);
    let dependents = skill_dependents(inputs.links, name);
    let mentioned_by = mentioned_by
        .into_iter()
        .filter(|source| dependents.binary_search(source).is_err())
        .map(str::to_owned)
        .collect();
    let dependents = dependents.into_iter().map(str::to_owned).collect();
    let mentions = mentions.into_iter().map(str::to_owned).collect();
    let Some(skill) = skill else {
        let entry = inputs.inventory.lock_only.iter().find(|e| e.name.0 == name);
        let row = inputs.library.rows.iter().find(|row| row.name == name);
        let uses = row.map_or(0, |row| row.uses);
        return Ok(SkillAnswer {
            name: name.to_owned(),
            description: None,
            source: entry.map(|e| e.source.clone()),
            status: vec![SkillStatus::Missing, SkillStatus::Warning],
            window_days: inputs.window_days,
            uses,
            uses_by_agent: row.map(|row| row.agents.clone()).unwrap_or_default(),
            usage: if uses > 0 {
                UsageState::Used
            } else {
                UsageState::NoHistory
            },
            copies: Vec::new(),
            exceptions: Vec::new(),
            problems: Vec::new(),
            mentions,
            dependents,
            mentioned_by,
            review_date: records.review_date.map(|d| d.to_string()),
            evals: records.evals.to_vec(),
            changes,
            partial,
            notes,
        });
    };
    let facts = one_skill_facts(inputs, skill);
    let names = ProjectNames::for_inventory(inputs.inventory);
    let full = detail == AnswerDetail::Full;
    let copies = skill
        .deployments
        .iter()
        .map(|copy| SkillCopy {
            r#ref: copy_ref(&copy.id),
            r#where: names.copy_label(copy),
            kind: copy_kind(copy),
            agents: inputs
                .catalog
                .facts
                .iter()
                .filter(|agent| crate::ops_skill_links::agent_loads_copy(copy, agent))
                .map(|agent| {
                    let mode = inputs
                        .copy_modes
                        .get(&copy.id)
                        .into_iter()
                        .flatten()
                        .find(|read| read.harness == agent.id)
                        .filter(|read| read.mode != InvocationMode::Unsupported)
                        .map(|read| read.mode.clone());
                    (agent.id.to_string(), mode)
                })
                .collect(),
            status: copy_states(copy, facts.drifting.iter().any(|d| d.id == copy.id)),
            off_by: copy.agent_settings.clone(),
            id: full.then(|| copy.id.clone()),
            path: full.then(|| copy.path.display().to_string()),
        })
        .collect();
    Ok(SkillAnswer {
        name: skill.name.0.clone(),
        description: skill.description.clone(),
        source: skill_source(&facts),
        status: facts.statuses.iter().copied().collect(),
        window_days: inputs.window_days,
        uses: facts.uses,
        uses_by_agent: facts.row.map(|row| row.agents.clone()).unwrap_or_default(),
        usage: facts.usage,
        copies,
        exceptions: skill.exceptions.clone(),
        problems: facts.problems.clone(),
        mentions,
        dependents,
        mentioned_by,
        review_date: records.review_date.map(|d| d.to_string()),
        evals: records.evals.to_vec(),
        changes,
        partial,
        notes,
    })
}

fn copy_kind(copy: &DeploymentDto) -> CopyKind {
    if copy.symlink_is_broken {
        CopyKind::BrokenLink
    } else if copy.is_symlink || copy.backing == BackingRelationship::LinkedTo {
        CopyKind::Link
    } else {
        CopyKind::Copy
    }
}

fn copy_states(copy: &DeploymentDto, differs: bool) -> Vec<CopyState> {
    let mut states = Vec::new();
    if copy.root.kind == RootKind::Parked {
        states.push(CopyState::Parked);
    }
    if copy.disabled_by.is_some() || !copy.disabled_readers.is_empty() || copy.studio_disabled {
        states.push(CopyState::TurnedOff);
    }
    match copy.copy_status {
        Some(CopyStatus::Stale) => states.push(CopyState::Old),
        Some(CopyStatus::Differs) => states.push(CopyState::Changed),
        _ => {}
    }
    if differs {
        states.push(CopyState::Differs);
    }
    states
}
