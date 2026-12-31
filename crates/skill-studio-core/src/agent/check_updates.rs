//! The `check_updates` read: asks each skill's source for a newer version
//! (`gh` for GitHub sources, local Claude plugin releases offline), from
//! [`crate::ops::outdated`]'s per-skill verdicts, and each git pack's source
//! for installed skills it changed, from `pack_list`'s remote check. Lists
//! the skills and packs with an update, locked skills missing from disk,
//! and how many could not be checked and why.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::ProjectNames;
use crate::dto::{CopyStatus, ScanRequest, ScanRoot};
use crate::identity::SkillName;
use crate::pack::{PackKind, PackReport, RemoteState};
use crate::pack_original::PackOriginal;
use crate::skill_update_check::{Currency, OutdatedRecord};
use crate::view::{ViewList, ViewRequest};

/// The verdict is the only grouping on the skill report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillCount {
    /// Number of skills in each update state.
    Currency,
}

/// Input of `check_updates`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CheckUpdatesRequest {
    /// Skill names, [] for all. Use detail: "full" for long lists. Each page rechecks sources.
    pub skills: Option<Vec<SkillName>>,
    /// Only skills from this owner/repo, plugin@marketplace or manual.
    pub source: Option<String>,
    /// Only global library skills.
    pub root: Option<ScanRoot>,
    /// Only agent copies with this status.
    pub copy_status: Option<CopyStatus>,
    /// Count skill statuses in page.counts.
    pub count_by: Option<SkillCount>,
    /// Check only this pack source, or "*" for all packs.
    pub pack: Option<String>,
    /// With pack, only this project.
    pub project_path: Option<PathBuf>,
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
    /// Any skill filter requests individual verdicts, even an empty name list.
    pub fn skill_scan(&self) -> Option<ScanRequest> {
        if self.skills.is_none()
            && self.source.is_none()
            && self.root.is_none()
            && self.copy_status.is_none()
            && self.count_by.is_none()
        {
            return None;
        }
        Some(ScanRequest {
            skills: self.skills.clone().unwrap_or_default(),
            source: self.source.clone(),
            root: self.root,
            copy_status: self.copy_status,
            ..ScanRequest::default()
        })
    }

    /// The paging part of the input.
    pub fn view(&self) -> ViewRequest {
        ViewRequest {
            limit: self.limit,
            cursor: self.cursor.clone(),
            fields: self.fields.clone(),
            count_by: self
                .count_by
                .map(|SkillCount::Currency| "currency".to_owned()),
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
struct SkillChecks {
    /// Skills with a source to check.
    pub checked: usize,
    /// Skills without a checkable source.
    pub not_tracked: usize,
    /// Skills whose check could not run; `detail: "full"` lists why.
    pub unknown: usize,
    /// Skills with a newer version at their source.
    pub updates: Vec<UpdateRow>,
}

/// The `check_updates` answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckUpdatesAnswer {
    #[serde(flatten)]
    summary: Option<SkillChecks>,
    /// With skill filters, one verdict per matching name.
    #[serde(skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<SkillVersion>>,
    /// Number of matching packs in a pack-only check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    /// Packs with updates, or every match when asked for a pack.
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

const SKILLS: ViewList<'static> = ViewList::new("/skills", &["/name"]);
const PACKS: ViewList<'static> = ViewList::new("/packs", &["/source", "/kind", "/pin"])
    .with_nested("/skills", &["/name", "/where"]);

impl AnswerPayload for CheckUpdatesAnswer {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/updates", &["/name"]),
        PACKS,
        ViewList::new("/missing", &[]),
        ViewList::new("/not_checked", &["/name"]),
    ];

    fn lists(&self) -> &'static [ViewList<'static>] {
        if self.skills.is_some() {
            &[SKILLS]
        } else if self.summary.is_some() {
            Self::LISTS
        } else {
            &[PACKS]
        }
    }

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// The individual report includes skills without updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
struct SkillVersion {
    #[serde(flatten)]
    version: UpdateRow,
    currency: Currency,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    why: Option<String>,
}

/// Versions compared for one skill.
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

impl UpdateRow {
    fn new(name: &str, record: &OutdatedRecord, full: bool) -> Self {
        Self {
            name: name.to_owned(),
            latest_at: record.latest_commit_at.clone(),
            installed: full.then(|| record.installed_commit.clone()).flatten(),
            latest: full.then(|| record.latest_commit.clone()).flatten(),
        }
    }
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
    #[serde(flatten)]
    comparison: Option<PackComparison>,
}

/// A targeted pack check includes current and unavailable sources too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
struct PackComparison {
    kind: PackKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pin: Option<String>,
    #[schemars(extend("x-untrusted" = true))]
    remote: RemoteState,
    #[schemars(extend("x-untrusted" = true))]
    new_upstream: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    subagents_not_installed: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    original: Option<PackOriginal>,
    /// Full detail, one result per copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    skills: Vec<PackVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
struct PackVersion {
    name: String,
    r#where: String,
    behind: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    invocation_change: Option<String>,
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

/// Keep all verdicts, including current, untracked and missing skills.
pub fn build_skill_versions(
    records: &BTreeMap<String, OutdatedRecord>,
    detail: AnswerDetail,
) -> CheckUpdatesAnswer {
    let full = detail == AnswerDetail::Full;
    let skills = records
        .iter()
        .map(|(name, record)| SkillVersion {
            version: UpdateRow::new(name, record, full),
            currency: record.currency,
            why: full.then(|| record.error.clone()).flatten(),
        })
        .collect();
    CheckUpdatesAnswer {
        skills: Some(skills),
        ..CheckUpdatesAnswer::default()
    }
}

/// Builds the `check_updates` answer from the per-skill verdicts.
pub fn build_check_updates(
    records: &BTreeMap<String, OutdatedRecord>,
    detail: AnswerDetail,
) -> CheckUpdatesAnswer {
    let full = detail == AnswerDetail::Full;
    let mut answer = CheckUpdatesAnswer::default();
    let mut skills = SkillChecks::default();
    for (name, record) in records {
        match record.currency {
            Currency::UpToDate => skills.checked += 1,
            Currency::UpdateAvailable => {
                skills.checked += 1;
                skills.updates.push(UpdateRow::new(name, record, full));
            }
            Currency::NotTracked => skills.not_tracked += 1,
            Currency::Unknown => {
                skills.unknown += 1;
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
    answer.summary = Some(skills);
    answer
}

/// The overview shows only updates to installed skills. A pack check
/// includes unchanged packs and skills left out during installation.
pub fn add_pack_updates(
    answer: &mut CheckUpdatesAnswer,
    report: &PackReport,
    request: &CheckUpdatesRequest,
    names: &ProjectNames,
) {
    let full = request.detail == AnswerDetail::Full;
    let targeted = request.pack.is_some();
    answer.count = targeted.then_some(report.packs.len());
    for pack in &report.packs {
        if let RemoteState::Failed { reason } = &pack.remote {
            answer.packs_unknown += 1;
            if full && !targeted {
                answer.not_checked.push(NotChecked {
                    name: pack.source.clone(),
                    why: Some(reason.clone()),
                });
            }
        }
        if !targeted
            && (!matches!(pack.remote, RemoteState::Checked { .. }) || pack.behind_count == 0)
        {
            continue;
        }
        let comparison = targeted.then(|| PackComparison {
            kind: pack.kind,
            pin: pack.ref_pin.clone(),
            remote: pack.remote.clone(),
            new_upstream: pack.new_upstream.clone(),
            subagents_not_installed: pack.subagents_not_installed.clone(),
            original: pack.original.clone(),
            skills: if full {
                pack.skills
                    .iter()
                    .map(|skill| PackVersion {
                        name: skill.name.clone(),
                        r#where: names.scope_label(&skill.scope),
                        behind: skill.behind,
                        invocation_change: skill.invocation_change.clone(),
                    })
                    .collect()
            } else {
                vec![]
            },
        });
        answer.packs.push(PackUpdateRow {
            source: pack.source.clone(),
            behind: pack.behind_count,
            invocation_changes: pack
                .skills
                .iter()
                .filter_map(|skill| {
                    let change = skill.invocation_change.as_ref()?;
                    let place = names.scope_label(&skill.scope);
                    Some(format!("{:.64} ({place}): {change}", skill.name))
                })
                .collect(),
            comparison,
        });
    }
}
