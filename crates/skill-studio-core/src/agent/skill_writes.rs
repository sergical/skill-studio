//! The schema 2 writes on a whole skill: `fix`, `split` and `set_review`
//! (docs/spec-agent-surface.md, rules 4 to 6). They plan and run through
//! the same steps as `turn_off` ([`crate::agent::agent_writes`]) and answer
//! the same [`WriteAnswer`] with one undo handle.
//!
//! `split` gives every agent that reads a shared copy its own copy, so no
//! agent loses the skill; turning it off for some agents is `turn_off`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::AnswerDetail;
use crate::agent::agent_writes::{
    apply, is_shared_folder_copy, resolve_targets, skill_in, Plan, Step, StepRows, Targets,
};
use crate::agent::where_label::ProjectNames;
use crate::agent::writes::{Change, Left, WriteAnswer};
use crate::dto::{FixApplied, FixSkillRequest, ScanRequest, SplitRequest};
use crate::error::{CoreError, ErrorCode};
use crate::identity::{AgentId, DeploymentId, RootKind, SkillName};
use crate::ops::{self, MAX_BATCH_ITEMS};
use crate::ops_split;
use crate::ports::{OpContext, Runtime};

/// Input of `fix`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FixRequest {
    /// Skill names, or copy refs from `skill`, up to 100. Omit with `all`.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Fix every Broken and Warning skill instead.
    #[serde(default)]
    pub all: bool,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
}

/// Input of `split`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSkillsRequest {
    /// Skill names, or refs of shared copies from `skill`, up to 100.
    pub skills: Vec<String>,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
}

/// Input of `set_review`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetReviewRequest {
    /// Skill names, or copy refs from `skill`, up to 100.
    pub skills: Vec<String>,
    /// The review date, `YYYY-MM-DD`, or `none` to clear it.
    pub date: String,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
}

/// What `fix` says it fixed.
const FIXED_HEADER: &str = "SKILL.md header";

/// Repairs each skill, or every Broken and Warning skill, and names what
/// is left and why.
pub fn fix(rt: &Runtime, ctx: &OpContext, req: &FixRequest) -> Result<WriteAnswer, CoreError> {
    let targets = match (req.all, req.skills.is_empty()) {
        (true, true) => every_skill_with_problems(rt, ctx)?,
        (false, false) => resolve_targets(rt, ctx, &req.skills)?,
        _ => {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "Pass `skills`, or `all: true`, not both.",
            ))
        }
    };
    if targets.items.is_empty() {
        return Ok(WriteAnswer::default());
    }
    let plans = targets
        .items
        .iter()
        .map(|(skill, _)| {
            Plan::Steps(vec![(
                Step::Fix {
                    skill: skill.clone(),
                },
                Change {
                    skill: skill.0.clone(),
                    fixed: Some(FIXED_HEADER.to_owned()),
                    ..Change::default()
                },
            )])
        })
        .collect();
    apply(rt, ctx, &targets, plans, req.detail)
}

/// The skills `overview` and `skills` call Broken or Warning, at most 100.
fn every_skill_with_problems(rt: &Runtime, ctx: &OpContext) -> Result<Targets, CoreError> {
    let inventory = ops::scan(
        rt,
        ctx,
        &ScanRequest {
            timings: false,
            ..Default::default()
        },
    )?;
    let items = inventory
        .skills
        .iter()
        .filter(|skill| {
            !crate::skill_health::skill_health(skill, &rt.ports.catalog)
                .problems
                .is_empty()
        })
        .take(MAX_BATCH_ITEMS)
        .map(|skill| (skill.name.clone(), None))
        .collect();
    Ok(Targets { inventory, items })
}

pub(crate) fn run_fix(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &Targets,
    skill: &SkillName,
) -> Result<StepRows, CoreError> {
    let outcome = ops::fix_skill(
        rt,
        ctx,
        &FixSkillRequest {
            skill: skill.clone(),
        },
    )?;
    let names = ProjectNames::for_inventory(&targets.inventory);
    let copy_label = |id: &DeploymentId| {
        targets
            .inventory
            .skills
            .iter()
            .flat_map(|skill| &skill.deployments)
            .find(|copy| copy.id == *id)
            .map(|copy| names.copy_label(copy))
    };
    let mut ids = Vec::new();
    let mut changes = Vec::new();
    for applied in &outcome.applied {
        let FixApplied::FrontmatterRepair {
            deployment_id,
            event_id,
        } = applied;
        ids.push(event_id.clone());
        changes.push(Change {
            skill: skill.0.clone(),
            r#where: copy_label(deployment_id),
            fixed: Some(FIXED_HEADER.to_owned()),
            ..Change::default()
        });
    }
    let left = outcome
        .unrepaired
        .iter()
        .map(|issue| issue.message.clone())
        .chain(
            outcome
                .conflicts
                .iter()
                .map(|conflict| conflict.message.clone()),
        )
        .map(|why| Left {
            skill: skill.0.clone(),
            why,
        })
        .collect();
    Ok(StepRows {
        ids,
        changes,
        left,
        warning: None,
        already: "nothing to fix",
    })
}

/// Gives every agent that reads each skill's shared copy its own copy.
pub fn split(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SplitSkillsRequest,
) -> Result<WriteAnswer, CoreError> {
    let targets = resolve_targets(rt, ctx, &req.skills)?;
    let names = ProjectNames::for_inventory(&targets.inventory);
    let plans = targets
        .items
        .iter()
        .map(|(name, only)| {
            let skill = skill_in(&targets.inventory, name)?;
            let steps: Vec<_> = skill
                .deployments
                .iter()
                .filter(|copy| {
                    is_shared_folder_copy(copy) && only.as_ref().is_none_or(|id| *id == copy.id)
                })
                .filter_map(|copy| {
                    let agents = crate::ops_agent_off::readers(rt, skill, copy);
                    (!agents.is_empty()).then(|| {
                        (
                            Step::Split {
                                copy: copy.id.clone(),
                                agents,
                            },
                            Change {
                                skill: name.0.clone(),
                                from: Some(names.copy_label(copy)),
                                ..Change::default()
                            },
                        )
                    })
                })
                .collect();
            Ok(if steps.is_empty() {
                Plan::Unchanged("no shared copy an agent reads".to_owned())
            } else {
                Plan::Steps(steps)
            })
        })
        .collect::<Result<Vec<_>, CoreError>>()?;
    apply(rt, ctx, &targets, plans, req.detail)
}

pub(crate) fn run_split(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &Targets,
    copy: &DeploymentId,
    agents: &[AgentId],
) -> Result<StepRows, CoreError> {
    let outcome = ops_split::split(
        rt,
        ctx,
        &SplitRequest {
            deployment_id: copy.clone(),
            harnesses: agents.to_vec(),
        },
    )?;
    let names = ProjectNames::for_inventory(&targets.inventory);
    let from = targets
        .inventory
        .skills
        .iter()
        .flat_map(|skill| &skill.deployments)
        .find(|shared| shared.id == *copy);
    let changes = outcome
        .copies
        .iter()
        .map(|made| Change {
            skill: outcome.skill.0.clone(),
            from: from.map(|shared| names.copy_label(shared)),
            to: from.map(|shared| {
                let mut root = shared.root.clone();
                root.kind = RootKind::Harness(made.harness.clone());
                names.root_label(&root)
            }),
            ..Change::default()
        })
        .collect();
    Ok(StepRows {
        ids: vec![outcome.event_id],
        changes,
        left: Vec::new(),
        warning: Some(outcome.update_note),
        already: "already split",
    })
}

/// Sets or clears each skill's review date.
pub fn set_review(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SetReviewRequest,
) -> Result<WriteAnswer, CoreError> {
    let date = match req.date.trim() {
        "none" => None,
        date if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok() => {
            Some(date.to_owned())
        }
        _ => {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "Pass `date` as YYYY-MM-DD, or `none` to clear it.",
            ))
        }
    };
    let targets = resolve_targets(rt, ctx, &req.skills)?;
    let mut seen = std::collections::BTreeSet::new();
    let plans = targets
        .items
        .iter()
        .map(|(skill, _)| {
            if !seen.insert(skill.clone()) {
                return Plan::Unchanged("named twice".to_owned());
            }
            Plan::Steps(vec![(
                Step::Review {
                    skill: skill.clone(),
                    date: date.clone(),
                },
                Change {
                    skill: skill.0.clone(),
                    review: Some(date.clone().unwrap_or_else(|| "none".to_owned())),
                    ..Change::default()
                },
            )])
        })
        .collect();
    apply(rt, ctx, &targets, plans, req.detail)
}
