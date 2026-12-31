//! The `check_updates` read: asks each skill's source for a newer version
//! (`gh` for GitHub sources, local Claude plugin releases offline), from
//! [`crate::ops::outdated`]'s per-skill verdicts, and each git pack's source
//! for installed skills it changed, from `pack_list`'s remote check. Lists
//! the skills and packs with an update, locked skills missing from disk,
//! and how many could not be checked and why.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::pack::{PackReport, RemoteState};
use crate::skill_update_check::{Currency, OutdatedRecord};
use crate::view::{ViewList, ViewRequest};

/// Input of `check_updates`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CheckUpdatesRequest {
    /// Rows to return; `0` returns only the counts.
    pub limit: Option<usize>,
    /// Continue the rows with the `next` of their `page`.
    pub cursor: Option<String>,
    /// Row fields to keep; empty keeps every field.
    pub fields: Vec<String>,
    /// `full` adds the versions compared and why a skill could not be
    /// checked, and raises the size limit from 4 KB to 32 KB.
    pub detail: AnswerDetail,
}

impl CheckUpdatesRequest {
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
        CheckUpdatesRequest {
            limit: None,
            cursor: None,
            fields: Vec::new(),
            ..self.clone()
        }
    }
}

/// The `check_updates` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckUpdatesAnswer {
    /// Skills with a source to check.
    pub checked: usize,
    /// Skills without a checkable source.
    pub not_tracked: usize,
    /// Skills whose check could not run; `detail: "full"` lists why.
    pub unknown: usize,
    /// Skills with a newer version at their source.
    pub updates: Vec<UpdateRow>,
    /// Git packs whose source has newer versions of installed skills.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<PackUpdateRow>,
    /// Git packs whose source did not answer; `detail: "full"` lists why.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub packs_unknown: usize,
    /// Skills a lock file lists whose folder is missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub missing: Vec<String>,
    /// `detail: "full"`: the skills and packs that could not be checked,
    /// and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_checked: Vec<NotChecked>,
    /// Some of the disk could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for CheckUpdatesAnswer {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/updates", &["/name"]),
        ViewList::new("/packs", &["/source"]),
        ViewList::new("/missing", &[]),
        ViewList::new("/not_checked", &["/name"]),
    ];

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// One skill with an update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateRow {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// When the newest version landed, when the source says.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub latest_at: Option<String>,
    /// `detail: "full"`: the installed version.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub installed: Option<String>,
    /// `detail: "full"`: the newest version.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub latest: Option<String>,
}

/// One pack with an update at its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackUpdateRow {
    /// The pack's source, as `packs` names it.
    #[schemars(extend("x-untrusted" = true))]
    pub source: String,
    /// Installed skills with updates.
    pub behind: usize,
    /// Changes to automatic invocation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub invocation_changes: Vec<String>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// One skill or pack whose check could not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotChecked {
    /// Skill name, or a pack's source.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Why, when the lookup said.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub why: Option<String>,
}

/// Builds the `check_updates` answer from the per-skill verdicts.
pub fn build_check_updates(
    records: &BTreeMap<String, OutdatedRecord>,
    detail: AnswerDetail,
) -> CheckUpdatesAnswer {
    let full = detail == AnswerDetail::Full;
    let mut answer = CheckUpdatesAnswer {
        checked: 0,
        not_tracked: 0,
        unknown: 0,
        updates: Vec::new(),
        packs: Vec::new(),
        packs_unknown: 0,
        missing: Vec::new(),
        not_checked: Vec::new(),
        partial: false,
        notes: Vec::new(),
    };
    for (name, record) in records {
        match record.currency {
            Currency::UpToDate => answer.checked += 1,
            Currency::UpdateAvailable => {
                answer.checked += 1;
                answer.updates.push(UpdateRow {
                    name: name.clone(),
                    latest_at: record.latest_commit_at.clone(),
                    installed: full.then(|| record.installed_commit.clone()).flatten(),
                    latest: full.then(|| record.latest_commit.clone()).flatten(),
                });
            }
            Currency::NotTracked => answer.not_tracked += 1,
            Currency::Unknown => {
                answer.unknown += 1;
                if full {
                    answer.not_checked.push(NotChecked {
                        name: name.clone(),
                        why: record.error.clone(),
                    });
                }
            }
            Currency::MissingOnDisk => answer.missing.push(name.clone()),
        }
    }
    answer
}

/// Adds the git packs whose source changed installed skills, from a
/// remote `pack_list`. Skills the source has that the install lacks are no
/// update: `pack_list` cannot tell one added upstream from one the person
/// left out when installing.
pub fn add_pack_updates(
    answer: &mut CheckUpdatesAnswer,
    report: &PackReport,
    detail: AnswerDetail,
) {
    for pack in &report.packs {
        match &pack.remote {
            RemoteState::Checked { .. } => {
                if pack.behind_count > 0 {
                    answer.packs.push(PackUpdateRow {
                        source: pack.source.clone(),
                        behind: pack.behind_count,
                        invocation_changes: pack
                            .skills
                            .iter()
                            .filter_map(|skill| {
                                let change = skill.invocation_change.as_ref()?;
                                let place = match &skill.scope {
                                    crate::identity::RootScope::Global => "global".to_owned(),
                                    crate::identity::RootScope::Project(p) => {
                                        format!("project:{}", p.0.file_name()?.to_string_lossy())
                                    }
                                };
                                Some(format!("{:.64} ({place}): {change}", skill.name))
                            })
                            .collect(),
                    });
                }
            }
            RemoteState::Failed { reason } => {
                answer.packs_unknown += 1;
                if detail == AnswerDetail::Full {
                    answer.not_checked.push(NotChecked {
                        name: pack.source.clone(),
                        why: Some(reason.clone()),
                    });
                }
            }
            RemoteState::NotChecked | RemoteState::NoGitSource | RemoteState::PinnedToCommit => {}
        }
    }
}
