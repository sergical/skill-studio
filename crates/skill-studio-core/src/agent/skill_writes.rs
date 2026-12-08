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
    apply, is_shared_folder_copy, loads_files_of, physical, resolve_targets, resolve_targets_or,
    skill_in, Plan, Step, StepRows, Targets,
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
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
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
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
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
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
}

/// What `fix` says it fixed.
const FIXED_HEADER: &str = "SKILL.md header";

/// Repairs each skill, or every Broken and Warning skill, and names what
/// is left and why.
pub fn fix(rt: &Runtime, ctx: &OpContext, req: &FixRequest) -> Result<WriteAnswer, CoreError> {
    let targets = match (req.all, req.skills.is_empty()) {
        (true, true) => every_skill_with_problems(rt, ctx)?,
        // A lock entry with no folder is named in `left`, as `all` does.
        (false, false) => resolve_targets_or(rt, ctx, &req.skills, |inventory, name| {
            inventory.lock_only.iter().any(|entry| entry.name.0 == name)
        })?,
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
        .map(|(skill, only)| {
            if skill_in(&targets.inventory, skill).is_err() {
                return Plan::Left(crate::agent::skill_facts::NO_FOLDER.to_owned());
            }
            Plan::Steps(vec![(
                Step::Fix {
                    skill: skill.clone(),
                    only: only.clone(),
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

/// The skills `overview` and `skills` call Broken or Warning, at most 100:
/// installed skills with a problem, and lock entries with no folder.
fn every_skill_with_problems(rt: &Runtime, ctx: &OpContext) -> Result<Targets, CoreError> {
    let inventory = ops::scan(
        rt,
        ctx,
        &ScanRequest {
            timings: false,
            ..Default::default()
        },
    )?;
    let linked = crate::skill_health::linked_root_problems(&inventory.skills);
    let installed = inventory.skills.iter().filter(|skill| {
        linked.contains_key(skill.name.0.as_str())
            || !crate::skill_health::skill_health(skill, &rt.ports.catalog)
                .problems
                .is_empty()
    });
    let mut items: Vec<_> = installed.map(|skill| (skill.name.clone(), None)).collect();
    for entry in &inventory.lock_only {
        if !items.iter().any(|(name, _)| *name == entry.name) {
            items.push((entry.name.clone(), None));
        }
    }
    items.truncate(MAX_BATCH_ITEMS);
    Ok(Targets {
        inventory,
        items,
        links: std::cell::OnceCell::new(),
    })
}

pub(crate) fn run_fix(
    rt: &Runtime,
    ctx: &OpContext,
    targets: &Targets,
    skill: &SkillName,
    only: Option<&DeploymentId>,
) -> Result<StepRows, CoreError> {
    let outcome = ops::fix_skill(
        rt,
        ctx,
        &FixSkillRequest {
            skill: skill.clone(),
            deployment_id: only.cloned(),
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
    // Link outside installs into split folders before planning. The write's
    // session also reconciles; this pass makes the plan's "does anyone read
    // it?" check see Claude Code after an outside install.
    crate::ops_materialize::reconcile(rt, ctx)?;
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
                .map(|copy| {
                    // A link from another place to this folder would lose its files.
                    if let Some(link) = skill.deployments.iter().find(|other| {
                        other.root.scope != copy.root.scope
                            && other.root.kind != RootKind::Parked
                            && physical(other) == physical(copy)
                    }) {
                        return Err(CoreError::new(
                            ErrorCode::Unsupported,
                            format!(
                                "{}: {} links to the copy at {}; splitting it would remove the skill there.",
                                name.0,
                                names.copy_label(link),
                                names.copy_label(copy)
                            ),
                        ));
                    }
                    // Harnesses stay empty here: `split_body` fills them from
                    // the inventory after session-start reconcile, so a Claude
                    // Code link that begin just added is not dropped.
                    let anyone_reads = crate::ops_agent_off::readers(rt, skill, copy)
                        .into_iter()
                        .any(|agent| {
                            rt.ports
                                .catalog
                                .get(&agent)
                                .is_some_and(|facts| loads_files_of(skill, copy, facts))
                        });
                    Ok(anyone_reads.then(|| {
                        (
                            Step::Split {
                                copy: copy.id.clone(),
                                agents: Vec::new(),
                            },
                            Change {
                                skill: name.0.clone(),
                                from: Some(names.copy_label(copy)),
                                ..Change::default()
                            },
                        )
                    }))
                })
                .filter_map(Result::transpose)
                .collect::<Result<_, CoreError>>()?;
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
    // A removed skill's saved date can still be cleared.
    let saved = if date.is_none() {
        crate::review::saved_names(rt)?
    } else {
        std::collections::BTreeSet::new()
    };
    let targets = resolve_targets_or(rt, ctx, &req.skills, |_, name| saved.contains(name))?;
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
