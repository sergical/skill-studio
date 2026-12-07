//! Undo of a park or an unpark: the copy moves back the other way.
//!
//! A park or unpark keeps no backup, so its undo is the opposite move, run
//! through `ops::unpark` or `ops::park`. `ops::restore_event` sends these
//! rows here, so the CLI, the desktop and MCP undo them the same way.
//!
//! Whether a move was undone is derived, not stored: a later finished
//! opposite move that took the copy from where this one left it spends it.

use std::path::{Path, PathBuf};

use crate::dto::{
    DeploymentDto, Inventory, ParkRequest, RestoreCapability, RestoreOutcome, RestoreRequest,
    ScanRequest, UnparkRequest,
};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventFilter, EventKind, EventRecord, EventStatus};
use crate::identity::{EventId, RootKind};
use crate::ports::{HistoryAccess, HistoryStore, OpContext, Runtime};

/// Payload key of a `park` row a turn-off wrote for one agent's copy,
/// naming the turn-off's split row. That park has no undo of its own: the
/// split row's undo reverses the whole turn-off, and undoing the park alone
/// would give the skill back to that agent and leave the folder split.
pub(crate) const PART_OF_TURN_OFF: &str = "agent_off_split";

/// What moving a copy back did.
pub enum MoveBack {
    /// The copy moved.
    Moved {
        /// The copy as it was before it moved back.
        copy: Box<DeploymentDto>,
        /// The park or unpark that moved it back.
        event: EventId,
        /// Where the copy is now.
        path: PathBuf,
    },
    /// The copy is already where the change took it from.
    AlreadyBack,
}

fn is_move(row: &EventRecord) -> bool {
    matches!(row.kind(), Some(EventKind::Park | EventKind::Unpark))
}

fn path_of(row: &EventRecord, key: &str) -> Option<PathBuf> {
    row.payload
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
}

/// Whether `newer`, a change recorded after the park or unpark `row`, took
/// the copy back from where `row` left it.
fn spends(row: &EventRecord, newer: &EventRecord) -> bool {
    let opposite = match row.kind() {
        Some(EventKind::Park) => EventKind::Unpark,
        Some(EventKind::Unpark) => EventKind::Park,
        _ => return false,
    };
    newer.kind() == Some(opposite)
        && newer.status == EventStatus::Done
        && newer.skill == row.skill
        && path_of(newer, "from").is_some()
        && path_of(newer, "from") == path_of(row, "to")
}

/// The later change that spent `row`, read from the skill's changes newer
/// than `row`.
fn spent_by(store: &dyn HistoryStore, row: &EventRecord) -> Result<Option<EventId>, CoreError> {
    let mut after = None;
    let mut spender = None;
    loop {
        let page = store.list(&EventFilter {
            skill: Some(row.skill.clone()),
            limit: 200,
            after: after.clone(),
        })?;
        let full = page.len() == 200;
        // Newest first: the last match before `row` is the move that spent it.
        for newer in page {
            if newer.id.0 <= row.id.0 {
                return Ok(spender);
            }
            if spends(row, &newer) {
                spender = Some(newer.id.clone());
            }
            after = Some(newer.id);
        }
        if !full {
            return Ok(spender);
        }
    }
}

/// Whether the park or unpark `row` can be undone, given the change that
/// spent it, if any. `None` for every other row.
fn move_capability(row: &EventRecord, spent: Option<EventId>) -> RestoreCapability {
    if row.payload.get(PART_OF_TURN_OFF).is_some() {
        return RestoreCapability::NoInverse;
    }
    if let Some(by) = &row.reverted_by {
        return RestoreCapability::Reverted { by: by.clone() };
    }
    if row.status != EventStatus::Done {
        return RestoreCapability::NotCompleted {
            status: row.status.as_str().to_owned(),
        };
    }
    if path_of(row, "to").is_none() {
        return RestoreCapability::NoInverse;
    }
    match spent {
        Some(by) => RestoreCapability::Reverted { by },
        None => RestoreCapability::Yes,
    }
}

/// Whether `row` can be undone now. Park and unpark rows are checked
/// against the skill's later changes; every other row answers
/// [`EventRecord::restore_capability`].
pub fn undo_capability(
    store: &dyn HistoryStore,
    row: &EventRecord,
) -> Result<RestoreCapability, CoreError> {
    if !is_move(row) {
        return Ok(row.restore_capability());
    }
    Ok(move_capability(row, spent_by(store, row)?))
}

/// [`undo_capability`] for each of `rows`, newest first as the store lists
/// them. When `from_newest`, the list starts at the newest change, so every
/// change newer than a row is above it and no further read is needed.
pub fn undo_capabilities(
    store: &dyn HistoryStore,
    rows: &[EventRecord],
    from_newest: bool,
) -> Result<Vec<RestoreCapability>, CoreError> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            if !is_move(row) {
                return Ok(row.restore_capability());
            }
            let spent = if from_newest {
                rows[..index]
                    .iter()
                    .rev()
                    .find(|newer| spends(row, newer))
                    .map(|newer| newer.id.clone())
            } else {
                spent_by(store, row)?
            };
            Ok(move_capability(row, spent))
        })
        .collect()
}

fn scan_skill(rt: &Runtime, ctx: &OpContext, row: &EventRecord) -> Result<Inventory, CoreError> {
    crate::ops::scan(
        rt,
        ctx,
        &ScanRequest {
            skills: vec![row.skill.clone()],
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

/// Moves the copy that the park or unpark `row` moved back where it came
/// from. The caller checked [`undo_capability`] first.
pub fn move_back(rt: &Runtime, ctx: &OpContext, row: &EventRecord) -> Result<MoveBack, CoreError> {
    let parked = row.kind() == Some(EventKind::Park);
    let to = path_of(row, "to").ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "The {} of {} cannot be undone: its history row names no folder.",
                row.kind, row.skill
            ),
        )
    })?;
    let inventory = scan_skill(rt, ctx, row)?;
    let Some(copy) = find_by_path(&inventory, &to, parked) else {
        let back = path_of(row, "from")
            .is_some_and(|from| find_by_path(&inventory, &from, !parked).is_some());
        return if back {
            Ok(MoveBack::AlreadyBack)
        } else {
            Err(CoreError::new(
                ErrorCode::NotFound,
                format!(
                    "The copy of {} that this change {} is not there any more.",
                    row.skill,
                    if parked { "parked" } else { "turned on" }
                ),
            ))
        };
    };
    let deployment_id = copy.id.clone();
    let moved = if parked {
        let outcome = crate::ops::unpark(rt, ctx, &UnparkRequest { deployment_id })?;
        Some((outcome.event_id, outcome.restored_path))
    } else {
        let outcome = crate::ops::park(rt, ctx, &ParkRequest { deployment_id })?;
        outcome.event_id.map(|event| (event, outcome.parked_path))
    };
    Ok(match moved {
        Some((event, path)) => MoveBack::Moved {
            copy: Box::new(copy.clone()),
            event,
            path,
        },
        None => MoveBack::AlreadyBack,
    })
}

/// `restore_event` for a park or unpark row; `None` for every other row.
pub(crate) fn restore_move(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RestoreRequest,
) -> Result<Option<RestoreOutcome>, CoreError> {
    let row = {
        // A store this read-only open cannot read goes on to
        // `restore_event_body`, which opens it for writing and reports why.
        let Ok(Some(store)) = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadIfExists)
        else {
            return Ok(None);
        };
        let Some(row) = store.get(&req.event_id)? else {
            return Ok(None);
        };
        if !is_move(&row) {
            return Ok(None);
        }
        match undo_capability(store.as_ref(), &row)? {
            RestoreCapability::Reverted { by } => {
                return Ok(Some(RestoreOutcome {
                    pinned_commit: None,
                    already_restored: true,
                    restore_event_id: by,
                    reverted_event_id: row.id,
                    restored_paths: Vec::new(),
                }))
            }
            RestoreCapability::NotCompleted { status } => {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "event {} did not complete (status: {status}); it moved nothing to undo",
                        row.id.0
                    ),
                ))
            }
            RestoreCapability::NoInverse | RestoreCapability::UnknownKind => {
                let way_back = if row.kind() == Some(EventKind::Park) {
                    "unpark"
                } else {
                    "park"
                };
                return Err(CoreError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "Event {} ({}) records no folder to move back. Use {way_back} instead.",
                        row.id.0, row.kind
                    ),
                ));
            }
            _ => row,
        }
    };
    match move_back(rt, ctx, &row)? {
        MoveBack::Moved { event, path, .. } => Ok(Some(RestoreOutcome {
            pinned_commit: None,
            already_restored: false,
            restore_event_id: event,
            reverted_event_id: row.id.clone(),
            restored_paths: vec![path],
        })),
        // No recorded move put it back (a hand move, or a quit before the
        // move's row finished), so the receipt names the change itself.
        MoveBack::AlreadyBack => Ok(Some(RestoreOutcome {
            pinned_commit: None,
            already_restored: true,
            restore_event_id: row.id.clone(),
            reverted_event_id: row.id,
            restored_paths: Vec::new(),
        })),
    }
}
