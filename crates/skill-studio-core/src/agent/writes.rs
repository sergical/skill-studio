//! The schema 2 writes that apply at once, and `undo`
//! (docs/spec-agent-surface.md, rules 5 and 6).
//!
//! Every write answers with one [`WriteAnswer`]: what changed, what was
//! already so, the item that failed and the items not tried when a batch
//! stopped part way, and `undo`: one handle that reverses everything the
//! call changed.
//!
//! An undo handle is the history ids of the changes the call made, oldest
//! first, joined by commas. A handle of one change is that change's id, the
//! same `undo` the `history` and `skill` reads show. `undo` reverses the
//! changes newest first: a park by turning the copy back on, a turn-on by
//! parking the copy again, and every other change through its recorded
//! undo (`ops::restore_event`).

use std::collections::BTreeSet;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::where_label::ProjectNames;
use crate::dto::{
    DeploymentDto, Inventory, ParkRequest, RestoreRequest, ScanRequest, UnparkRequest,
};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventKind, EventRecord, EventStatus};
use crate::identity::{DeploymentId, EventId, RootKind, SkillName};
use crate::ops::{self, MAX_BATCH_ITEMS};
use crate::ports::{HistoryAccess, OpContext, Runtime};

/// Most changes one undo handle names.
pub const MAX_UNDO_CHANGES: usize = 2 * MAX_BATCH_ITEMS;

/// Input of `park` and `unpark`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsWriteRequest {
    /// Skill names, or copy refs from `skill`, up to 100. Every one is
    /// checked before anything changes.
    pub skills: Vec<String>,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
}

/// Input of `undo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UndoRequest {
    /// The `undo` of a write's answer, or of a change in `history`.
    pub handle: String,
    /// Undo even when the files changed since; the current files are kept
    /// in the history first.
    #[serde(default)]
    pub force: bool,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
}

/// The answer of every schema 2 write.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WriteAnswer {
    /// What this call changed, in order.
    pub changed: Vec<Change>,
    /// How many changed, when `changed` was cut to fit the size limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_total: Option<usize>,
    /// Items that were already as asked; nothing was written for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<Unchanged>,
    /// For `fix`: problems it could not fix, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Left>,
    /// The item that failed after the call checked every item. The items
    /// before it changed; `undo` reverses them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failed>,
    /// Items not tried after the failure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub not_tried: Vec<String>,
    /// Things to tell the person, such as a moved folder that git tracks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub warnings: Vec<String>,
    /// Pass to `undo` to reverse everything this call changed. Absent when
    /// it changed nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
    /// Some of the disk or history could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read, or what was cut.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for WriteAnswer {
    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// One thing a write changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Where the copy was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub from: Option<String>,
    /// Where the copy is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub to: Option<String>,
    /// Where the change was, when it did not move a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: Option<String>,
    /// For `undo`: the change it reversed (`park`, `split`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub undid: Option<String>,
    /// For `set_mode`: the mode the skill has now, `manual` or `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// For `turn_off`: the agents that still read the skill.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_by: Vec<String>,
    /// For `fix`: what was wrong and is now fixed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed: Option<String>,
    /// For `set_review`: the review date now, or `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

/// A problem `fix` found and could not fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Left {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// What is wrong and why Skill Studio did not change it. It can quote
    /// names and paths.
    #[schemars(extend("x-untrusted" = true))]
    pub why: String,
}

/// An item that was already as asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unchanged {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Why nothing was written: `already parked`, `already undone`, ...
    pub why: String,
}

/// The item that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Failed {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Stable code, the same as an error's.
    #[schemars(with = "String")]
    pub code: ErrorCode,
    /// What went wrong. It can quote names and paths.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
}

/// The note a write's answer carries when its rows were cut.
pub const CUT_ROWS_NOTE: &str =
    "Some rows were cut to fit the size limit. history lists every change; detail: \"full\" shows more.";

/// The note an undo's answer carries when some of what it reversed cannot
/// be redone.
pub const NO_REDO_NOTE: &str =
    "Some of these changes cannot be redone: their undo recorded no way back. `undo` covers the rest.";

/// Room kept for `untrusted` and the cut note when fitting rows.
const RESERVE_BYTES: usize = 512;

impl WriteAnswer {
    /// Sets `undo` from the history ids this call wrote, oldest first.
    fn with_undo(mut self, ids: &[EventId]) -> Self {
        self.undo = undo_handle(ids);
        self
    }

    /// The answer, or the failure as the call's error when no item
    /// finished: a call that did nothing reads as a failed call, not as a
    /// success. The message keeps what the failed item says it did.
    pub(crate) fn finish(self, ids: &[EventId], detail: AnswerDetail) -> Result<Self, CoreError> {
        if self.changed.is_empty() {
            if let Some(failed) = &self.failed {
                return Err(CoreError::new(
                    failed.code,
                    format!("{}: {}", failed.skill, failed.message),
                ));
            }
        }
        Ok(self.with_undo(ids).fit(detail))
    }

    /// Cuts `unchanged`, then `left`, then `changed`, then `warnings` and `not_tried`,
    /// from the end until the answer fits `detail`. The outcome, `failed`,
    /// `undo` and the count of changes always stay.
    fn fit(mut self, detail: AnswerDetail) -> Self {
        let budget = detail.budget_bytes().saturating_sub(RESERVE_BYTES);
        let size = |answer: &Self| serde_json::to_string(answer).map_or(0, |text| text.len());
        if size(&self) <= budget {
            return self;
        }
        let total = self.changed.len();
        while size(&self) > budget && !self.unchanged.is_empty() {
            self.unchanged.pop();
        }
        while size(&self) > budget && !self.left.is_empty() {
            self.left.pop();
        }
        while size(&self) > budget && !self.changed.is_empty() {
            self.changed.pop();
            self.changed_total = Some(total);
        }
        while size(&self) > budget && !self.warnings.is_empty() {
            self.warnings.pop();
        }
        while size(&self) > budget && !self.not_tried.is_empty() {
            self.not_tried.pop();
        }
        self.notes.push(CUT_ROWS_NOTE.to_owned());
        self
    }
}

/// The handle that undoes `ids`, oldest first; `None` for no change.
pub fn undo_handle(ids: &[EventId]) -> Option<String> {
    (!ids.is_empty()).then(|| {
        ids.iter()
            .map(|id| id.0.as_str())
            .collect::<Vec<_>>()
            .join(",")
    })
}

/// The history ids an undo handle names, oldest first.
pub fn parse_undo_handle(handle: &str) -> Result<Vec<EventId>, CoreError> {
    let invalid = || {
        CoreError::new(
            ErrorCode::InvalidRequest,
            "This is not an undo handle. Pass the undo of a write's answer, or of a change in history.",
        )
    };
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for part in handle.split(',').map(str::trim) {
        if part.len() != 26 || !part.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(invalid());
        }
        if seen.insert(part) {
            ids.push(EventId(part.to_owned()));
        }
    }
    if ids.len() > MAX_UNDO_CHANGES {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!("An undo handle names at most {MAX_UNDO_CHANGES} changes."),
        ));
    }
    Ok(ids)
}

pub(crate) fn find_copy<'a>(
    inventory: &'a Inventory,
    id: &DeploymentId,
) -> Option<&'a DeploymentDto> {
    inventory
        .skills
        .iter()
        .flat_map(|skill| &skill.deployments)
        .find(|copy| copy.id == *id)
}

/// `parked`, or `parked/<agent>` for a copy parked from an agent's own folder.
pub(crate) fn parked_label(from: &DeploymentDto) -> String {
    match &from.root.kind {
        RootKind::Harness(agent) | RootKind::Legacy(agent) => format!("parked/{agent}"),
        _ => "parked".to_owned(),
    }
}

/// Parks each skill (by name or copy ref) for every agent.
pub fn park(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SkillsWriteRequest,
) -> Result<WriteAnswer, CoreError> {
    let batch = ops::park_targets(rt, ctx, &req.skills)?;
    let names = ProjectNames::for_inventory(&batch.inventory);
    let mut answer = WriteAnswer::default();
    let mut ids = Vec::new();
    let mut warnings: Vec<(String, Vec<&str>)> = Vec::new();
    for ((skill, id), outcome) in batch.targets.iter().zip(batch.items) {
        let copy = find_copy(&batch.inventory, id);
        for warning in outcome.warnings {
            match warnings.iter_mut().find(|(text, _)| *text == warning) {
                Some((_, skills)) => skills.push(&skill.0),
                None => warnings.push((warning, vec![&skill.0])),
            }
        }
        match outcome.event_id {
            Some(event) => {
                ids.push(event);
                answer.changed.push(Change {
                    skill: skill.0.clone(),
                    from: copy.map(|copy| names.copy_label(copy)),
                    to: copy.map(parked_label),
                    ..Change::default()
                });
            }
            None => answer.unchanged.push(Unchanged {
                skill: skill.0.clone(),
                why: "already parked".to_owned(),
            }),
        }
    }
    answer.warnings = warnings
        .into_iter()
        .map(|(text, skills)| format!("{}: {text}", skills.join(", ")))
        .collect();
    answer.failed = batch.failure.map(failed);
    answer.not_tried = batch.not_tried.into_iter().map(|name| name.0).collect();
    answer.finish(&ids, req.detail)
}

/// Turns each parked skill (by name or a parked copy's ref) back on for
/// every agent.
pub fn unpark(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SkillsWriteRequest,
) -> Result<WriteAnswer, CoreError> {
    let batch = ops::unpark_targets(rt, ctx, &req.skills)?;
    let names = ProjectNames::for_inventory(&batch.inventory);
    let mut answer = WriteAnswer::default();
    let mut ids = Vec::new();
    for ((skill, id), outcome) in batch.targets.iter().zip(batch.items) {
        let copy = find_copy(&batch.inventory, id);
        ids.push(outcome.event_id);
        answer.changed.push(Change {
            skill: skill.0.clone(),
            from: copy.map(|copy| names.copy_label(copy)),
            to: copy
                .and_then(|copy| copy.parked_origin.as_ref())
                .map(|origin| names.root_label(origin)),
            ..Change::default()
        });
    }
    answer.failed = batch.failure.map(failed);
    answer.not_tried = batch.not_tried.into_iter().map(|name| name.0).collect();
    answer.finish(&ids, req.detail)
}

fn failed(failure: crate::dto::BatchFailure) -> Failed {
    Failed {
        skill: failure.skill.0,
        code: failure.error.code,
        message: failure.error.message,
    }
}

/// How one recorded change is reversed.
enum Reverse {
    /// A later change already moved the copy back.
    Done,
    /// Turn the copy parked at `parked` back on.
    Unpark { parked: std::path::PathBuf },
    /// Park the copy turned on at `live` again.
    Park { live: std::path::PathBuf },
    /// Apply the change's recorded undo.
    Restore,
}

/// Checks that `row` can be reversed, before anything changes. `later`
/// holds the skill's changes recorded after it.
fn reverse_of(row: &EventRecord, later: &[EventRecord]) -> Result<Reverse, CoreError> {
    let path = |key: &str| {
        row.payload
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(std::path::PathBuf::from)
    };
    let refused = |why: &str| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("The {} of {} cannot be undone: {why}", row.kind, row.skill),
        )
    };
    match row.kind() {
        Some(kind @ (EventKind::Park | EventKind::Unpark)) => {
            if row.status != EventStatus::Done {
                return Err(refused("it did not finish."));
            }
            let to = path("to").ok_or_else(|| refused("its history row names no folder."))?;
            // An old handle must not move a copy that a newer change put
            // in the same place: the change it names is spent once a later
            // opposite move took the copy from where it left it.
            let opposite = if kind == EventKind::Park {
                EventKind::Unpark
            } else {
                EventKind::Park
            };
            if row.reverted_by.is_some()
                || later.iter().any(|newer| {
                    newer.kind() == Some(opposite)
                        && newer.status == EventStatus::Done
                        && path_of(newer, "from").as_deref() == Some(to.as_path())
                })
            {
                return Ok(Reverse::Done);
            }
            Ok(if kind == EventKind::Park {
                Reverse::Unpark { parked: to }
            } else {
                Reverse::Park { live: to }
            })
        }
        _ => match row.restore_capability() {
            crate::dto::RestoreCapability::Yes | crate::dto::RestoreCapability::Reverted { .. } => {
                Ok(Reverse::Restore)
            }
            crate::dto::RestoreCapability::BackupExpired { .. } => Err(CoreError::new(
                ErrorCode::BackupExpired,
                crate::backup_retention::BACKUP_EXPIRED_REASON,
            )),
            crate::dto::RestoreCapability::NotCompleted { status } => {
                Err(refused(&format!("it did not finish ({status}).")))
            }
            crate::dto::RestoreCapability::NoInverse
            | crate::dto::RestoreCapability::UnknownKind => {
                Err(refused("this build has no undo for it."))
            }
        },
    }
}

/// The scan of `skill`, to find the copy a change moved.
fn scan_skill(rt: &Runtime, ctx: &OpContext, skill: &SkillName) -> Result<Inventory, CoreError> {
    ops::scan(
        rt,
        ctx,
        &ScanRequest {
            skills: vec![skill.clone()],
            timings: false,
            ..Default::default()
        },
    )
}

fn find_by_path<'a>(
    inventory: &'a Inventory,
    path: &Path,
    parked: bool,
) -> Option<&'a DeploymentDto> {
    inventory
        .skills
        .iter()
        .flat_map(|skill| &skill.deployments)
        .find(|copy| copy.path == path && (copy.root.kind == RootKind::Parked) == parked)
}

/// What reversing one change did.
enum Reversed {
    Changed(Box<Change>, EventId),
    Unchanged,
}

fn reverse_one(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
    how: &Reverse,
    force: bool,
    projects: &ProjectNames,
) -> Result<Reversed, CoreError> {
    let gone = |what: &str| {
        CoreError::new(
            ErrorCode::NotFound,
            format!(
                "The copy of {} that this change {what} is not there any more.",
                row.skill
            ),
        )
    };
    // A change whose copy is back where it came from was undone already.
    let already = |inventory: &Inventory, parked: bool| {
        path_of(row, "from").is_some_and(|from| find_by_path(inventory, &from, parked).is_some())
    };
    match how {
        Reverse::Done => Ok(Reversed::Unchanged),
        Reverse::Unpark { parked } => {
            let inventory = scan_skill(rt, ctx, &row.skill)?;
            let Some(copy) = find_by_path(&inventory, parked, true) else {
                return if already(&inventory, false) {
                    Ok(Reversed::Unchanged)
                } else {
                    Err(gone("parked"))
                };
            };
            let change = Change {
                skill: row.skill.0.clone(),
                from: Some(projects.copy_label(copy)),
                to: copy
                    .parked_origin
                    .as_ref()
                    .map(|origin| projects.root_label(origin)),
                undid: Some(row.kind.clone()),
                ..Change::default()
            };
            let outcome = ops::unpark(
                rt,
                ctx,
                &UnparkRequest {
                    deployment_id: copy.id.clone(),
                },
            )?;
            Ok(Reversed::Changed(Box::new(change), outcome.event_id))
        }
        Reverse::Park { live } => {
            let inventory = scan_skill(rt, ctx, &row.skill)?;
            let Some(copy) = find_by_path(&inventory, live, false) else {
                return if already(&inventory, true) {
                    Ok(Reversed::Unchanged)
                } else {
                    Err(gone("turned on"))
                };
            };
            let change = Change {
                skill: row.skill.0.clone(),
                from: Some(projects.copy_label(copy)),
                to: Some(parked_label(copy)),
                undid: Some(row.kind.clone()),
                ..Change::default()
            };
            let outcome = ops::park(
                rt,
                ctx,
                &ParkRequest {
                    deployment_id: copy.id.clone(),
                },
            )?;
            Ok(match outcome.event_id {
                Some(event) => Reversed::Changed(Box::new(change), event),
                None => Reversed::Unchanged,
            })
        }
        Reverse::Restore => {
            let outcome = ops::restore_event(
                rt,
                ctx,
                &RestoreRequest {
                    event_id: row.id.clone(),
                    force,
                },
            )?;
            if outcome.already_restored {
                return Ok(Reversed::Unchanged);
            }
            let r#where = match (&row.project_path, row.scope.as_deref()) {
                (Some(project), _) => Some(format!("project:{}", projects.project_label(project))),
                (None, Some("global")) => Some("global".to_owned()),
                _ => None,
            };
            Ok(Reversed::Changed(
                Box::new(Change {
                    skill: row.skill.0.clone(),
                    r#where,
                    // A turn-off is recorded as a split that parks the agent's copy.
                    undid: Some(if row.payload.get("agent_off").is_some() {
                        "turn_off".to_owned()
                    } else {
                        row.kind.clone()
                    }),
                    ..Change::default()
                }),
                outcome.restore_event_id,
            ))
        }
    }
}

/// The changes to `row`'s skill recorded after it, newest first.
fn later_changes(
    store: &dyn crate::ports::HistoryStore,
    row: &EventRecord,
) -> Result<Vec<EventRecord>, CoreError> {
    if !matches!(row.kind(), Some(EventKind::Park | EventKind::Unpark)) {
        return Ok(Vec::new());
    }
    let mut later = Vec::new();
    let mut after = None;
    loop {
        let page = store.list(&crate::events::EventFilter {
            skill: Some(row.skill.clone()),
            limit: 200,
            after: after.clone(),
        })?;
        let full = page.len() == 200;
        for event in page {
            if event.id.0 <= row.id.0 {
                return Ok(later);
            }
            after = Some(event.id.clone());
            later.push(event);
        }
        if !full {
            return Ok(later);
        }
    }
}

fn path_of(row: &EventRecord, key: &str) -> Option<std::path::PathBuf> {
    row.payload
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(std::path::PathBuf::from)
}

/// Reverses every change an undo handle names, newest first. Every change
/// is checked before any is reversed. Its own answer carries the handle
/// that redoes them.
pub fn undo(rt: &Runtime, ctx: &OpContext, req: &UndoRequest) -> Result<WriteAnswer, CoreError> {
    let ids = parse_undo_handle(&req.handle)?;
    let rows = {
        let store = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadIfExists)?
            .ok_or_else(|| {
                CoreError::new(ErrorCode::NotFound, "This home has no recorded changes.")
            })?;
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        for id in &ids {
            match store.get(id)? {
                Some(row) => match reverse_of(&row, &later_changes(store.as_ref(), &row)?) {
                    Ok(how) => rows.push((row, how)),
                    Err(error) => errors.push(error),
                },
                None => errors.push(CoreError::new(
                    ErrorCode::NotFound,
                    format!("No recorded change has the id {}.", id.0),
                )),
            }
        }
        if let Some(error) = errors.into_iter().next() {
            return Err(error);
        }
        rows
    };
    let projects = ProjectNames::for_paths(
        &rows
            .iter()
            .filter_map(|(row, _)| row.project_path.clone())
            .collect::<Vec<_>>(),
    );
    let mut answer = WriteAnswer::default();
    let mut redo = Vec::new();
    let mut remaining = rows.iter().rev();
    while let Some((row, how)) = remaining.next() {
        match reverse_one(rt, ctx, row, how, req.force, &projects) {
            Ok(Reversed::Changed(change, event)) => {
                answer.changed.push(*change);
                redo.push(event);
            }
            Ok(Reversed::Unchanged) => answer.unchanged.push(Unchanged {
                skill: row.skill.0.clone(),
                why: "already undone".to_owned(),
            }),
            Err(error) => {
                let entry = error.sanitized(&rt.scope);
                answer.failed = Some(Failed {
                    skill: row.skill.0.clone(),
                    code: entry.code,
                    message: entry.message,
                });
                answer.not_tried = remaining.map(|(row, _)| row.skill.0.clone()).collect();
                break;
            }
        }
    }
    let kept = redoable(rt, &redo)?;
    if kept.len() < redo.len() {
        answer.notes.push(NO_REDO_NOTE.to_owned());
    }
    answer.finish(&kept, req.detail)
}

/// The changes an undo wrote that `undo` can reverse in turn. Some undos,
/// such as the undo of an independent copy, record a change with no undo
/// of its own; a redo handle that named it would be refused whole.
fn redoable(rt: &Runtime, ids: &[EventId]) -> Result<Vec<EventId>, CoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let Some(store) = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)?
    else {
        return Ok(Vec::new());
    };
    let mut kept = Vec::new();
    for id in ids {
        let Some(row) = store.get(id)? else { continue };
        if reverse_of(&row, &later_changes(store.as_ref(), &row)?).is_ok() {
            kept.push(id.clone());
        }
    }
    Ok(kept)
}
