//! The schema 2 `update`: updates skills, a pack, or everything with a
//! newer version, through the tool that installed each skill
//! ([`crate::pack_action`]), and answers the shared [`WriteAnswer`].

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::AnswerDetail;
use crate::agent::where_label::ProjectNames;
use crate::agent::writes::{Change, Failed, SkippedSkills, WriteAnswer};
use crate::error::CoreError;
use crate::identity::RootScope;
use crate::ops::Outcome;
use crate::pack_action::{
    pack_update_bounded, PackStep, PackStepState, PackUpdateRequest, ALREADY_UP_TO_DATE,
    FORK_UP_TO_DATE,
};
use crate::ports::{OpContext, Runtime};

/// Input of `update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateSkillsRequest {
    /// Skill names. With `pack`, only these skills of the pack.
    #[serde(default)]
    pub skills: Vec<String>,
    /// The source of one pack, as `packs` shows it.
    #[serde(default)]
    pub pack: Option<String>,
    /// Update every skill that has a newer version instead.
    #[serde(default)]
    pub all: bool,
    /// Also update skills with local edits, which the new files replace.
    /// `undo` puts the edits back.
    #[serde(default)]
    pub overwrite_edits: bool,
    /// Also update skills from a source reported for malware. Set only after
    /// the person saw the `reported_source` error and asked to update anyway.
    #[serde(default)]
    pub allow_reported_source: bool,
    /// `full` names every skipped skill, and raises the answer's size limit
    /// from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
}

/// Skills a default answer names for one reason.
const NAMED_PER_REASON: usize = 5;

/// Updates the named skills, one pack, or every skill with a newer version.
/// Plans its own dry run: `crate::dry_run` reaches no source, so it could not
/// tell which skills have a newer version or local edits.
pub fn update(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateSkillsRequest,
) -> Result<WriteAnswer, CoreError> {
    let report = pack_update_bounded(
        rt,
        ctx,
        &PackUpdateRequest {
            source: req.pack.clone(),
            all: req.all,
            skills: req.skills.clone(),
            project_path: None,
            dry_run: req.dry_run,
            overwrite_edits: req.overwrite_edits,
            allow_reported_source: req.allow_reported_source,
        },
    )?;
    let projects: Vec<_> = report
        .steps
        .iter()
        .filter_map(|step| match &step.scope {
            RootScope::Project(project) => Some(project.0.clone()),
            RootScope::Global => None,
        })
        .collect();
    let names = ProjectNames::for_paths(&projects);
    let place = |step: &PackStep| match &step.scope {
        RootScope::Global => "global".to_owned(),
        RootScope::Project(project) => format!("project:{}", names.project_label(&project.0)),
    };
    let mut answer = WriteAnswer {
        dry_run: req.dry_run,
        did_change: report.changed(),
        ..WriteAnswer::default()
    };
    let shown = match req.detail {
        AnswerDetail::Default => NAMED_PER_REASON,
        AnswerDetail::Full => usize::MAX,
    };
    let mut ids = Vec::new();
    let mut up_to_date = report.up_to_date;
    let mut skipped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for step in &report.steps {
        let place = place(step);
        let event = match &step.state {
            PackStepState::Done { event_id } => Some(event_id),
            _ => step.unchanged_by.as_ref().or(step.failed_after.as_ref()),
        };
        // One `dotagents install` records one change for all its skills.
        ids.extend(event.filter(|id| !ids.contains(*id)).cloned());
        if let Some(change) = &step.invocation_change {
            answer
                .warnings
                .push(format!("{:.64} ({place}): {change}", step.skill));
        }
        if !step.conflicts.is_empty() {
            let files = step.conflicts.join(", ");
            let skill = &step.skill;
            answer.warnings.push(if matches!(step.state, PackStepState::Skipped { .. }) {
                format!("Resolve the conflicts in {skill} ({place}): {files}. `pull_upstream` gives the draft to edit.")
            } else {
                format!("Check {files} in {skill} ({place}): both sides changed it and it could not be merged.")
            });
        }
        match &step.state {
            PackStepState::Planned | PackStepState::Done { .. } => answer.changed.push(Change {
                skill: step.skill.clone(),
                r#where: Some(place),
                ..Change::default()
            }),
            PackStepState::Skipped { reason }
                if [ALREADY_UP_TO_DATE, FORK_UP_TO_DATE].contains(&reason.as_str()) =>
            {
                up_to_date += 1;
            }
            PackStepState::Failed { code, reason } if answer.failed.is_none() => {
                answer.failed = Some(Failed {
                    skill: step.skill.clone(),
                    code: *code,
                    message: reason.clone(),
                });
            }
            PackStepState::Skipped { reason } => {
                skipped
                    .entry(reason.clone())
                    .or_default()
                    .insert(step.skill.clone());
            }
            PackStepState::Failed { code, reason } => {
                skipped
                    .entry(format!("failed ({}): {reason}", code.as_str()))
                    .or_default()
                    .insert(step.skill.clone());
            }
        }
    }
    answer.up_to_date = (up_to_date > 0).then_some(up_to_date);
    let replaced: BTreeSet<&str> = report
        .steps
        .iter()
        .filter(|step| step.failed_after.is_some())
        .map(|step| step.skill.as_str())
        .collect();
    if !replaced.is_empty() {
        let names: Vec<&str> = replaced.iter().copied().take(shown).collect();
        let more = match replaced.len() - names.len() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        answer.warnings.push(format!(
            "The update of {}{more} failed after it had replaced files. `undo` puts them back.",
            names.join(", ")
        ));
    }
    if !report.moved_pins.is_empty() {
        answer.warnings.push(report.moved_pins.clone());
    }
    if report.others_refreshed > 0 {
        let verb = if req.dry_run { "can" } else { "may" };
        answer.warnings.push(format!(
            "dotagents updates all its skills at once, so {} more {verb} change too.",
            report.others_refreshed
        ));
    }
    answer.skipped = skipped
        .into_iter()
        .map(|(why, skills)| {
            let total = skills.len();
            SkippedSkills {
                why,
                total,
                skills: skills.into_iter().take(shown).collect(),
            }
        })
        .collect();
    answer
        .skipped
        .sort_by_key(|group| std::cmp::Reverse(group.total));
    answer.finish(rt, ctx, &ids, req.detail)
}
