//! Undo of a park, an unpark, or an agent's own switch: the opposite change.
//!
//! A park or unpark keeps no backup, so its undo is the opposite move, run
//! through `ops::unpark` or `ops::park`. `ops::restore_event` sends these
//! rows here, so the CLI, the desktop and MCP undo them the same way.
//!
//! Whether a move was undone is derived, not stored: a later finished
//! opposite move that took the copy from where this one left it spends it.

use std::path::{Path, PathBuf};

use crate::dto::{
    AgentSwitched, DeploymentDto, Inventory, OpenSessions, ParkRequest, RestoreCapability,
    RestoreOutcome, RestoreRequest, ScanRequest, UnparkRequest,
};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventFilter, EventKind, EventRecord, EventStatus};
use crate::identity::{EventId, RootKind, SkillName};
use crate::ops_agent_switch::{is_switch, reverses};
use crate::ports::{
    BatchSession, HistoryAccess, HistoryStore, MutationSession, OpContext, Runtime, SharedSession,
};

/// Payload key of a `park` row a turn-off wrote for one agent's copy,
/// naming the turn-off's split row. That park has no undo of its own: the
/// split row's undo reverses the whole turn-off, and undoing the park alone
/// would give the skill back to that agent and leave the folder split.
pub(crate) const PART_OF_TURN_OFF: &str = "agent_off_split";

/// Why a turn-off's park row cannot be undone on its own, shown in desktop
/// Activity when the row is focused.
pub const TURN_OFF_PARK_UNDO_REASON: &str =
    "Part of a turn-off; undo the turn-off entry to restore the shared skill.";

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
        /// Set when the folder belongs to one agent.
        switched: Option<AgentSwitched>,
    },
    /// The agent's own setting was set back.
    Switched {
        /// The change that set it back.
        event: EventId,
        /// The settings file.
        path: PathBuf,
        /// What that did for the agent.
        switched: Option<AgentSwitched>,
    },
    /// The change is already reversed.
    AlreadyBack,
}

/// Whether undoing `row` runs the opposite change instead of restoring files.
pub(crate) fn is_move(row: &EventRecord) -> bool {
    matches!(row.kind(), Some(EventKind::Park | EventKind::Unpark)) || is_switch(row)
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
    if newer.status != EventStatus::Done {
        return false;
    }
    if is_switch(row) {
        return reverses(row, newer);
    }
    opposite_move(row, newer)
}

/// Identifies the opposite move even when it stopped before moving the copy.
pub(crate) fn opposite_move(row: &EventRecord, newer: &EventRecord) -> bool {
    let opposite = match row.kind() {
        Some(EventKind::Park) => EventKind::Unpark,
        Some(EventKind::Unpark) => EventKind::Park,
        _ => return false,
    };
    newer.kind() == Some(opposite)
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

/// Result of matching one older history row against a park that may belong
/// to a turn-off.
enum TurnOffSplitMatch {
    /// Keep scanning older rows.
    Continue,
    /// A park, unpark, or spent split already settled this folder; stop.
    Settled,
    /// The older split that parked this copy.
    Split(EventId),
}

fn turn_off_split_match(row: &EventRecord, to: &Path, older: &EventRecord) -> TurnOffSplitMatch {
    if older.skill != row.skill || older.id.0 >= row.id.0 {
        return TurnOffSplitMatch::Continue;
    }
    match older.kind() {
        Some(EventKind::Park) if path_of(older, "to").as_deref() == Some(to) => {
            TurnOffSplitMatch::Settled
        }
        Some(EventKind::Unpark) if path_of(older, "from").as_deref() == Some(to) => {
            TurnOffSplitMatch::Settled
        }
        Some(EventKind::Split)
            if older
                .payload
                .pointer("/agent_off/parked_to")
                .and_then(serde_json::Value::as_str)
                .map(PathBuf::from)
                .as_deref()
                == Some(to) =>
        {
            if older.reverted_by.as_ref().is_none_or(|by| by.0 > row.id.0) {
                TurnOffSplitMatch::Split(older.id.clone())
            } else {
                TurnOffSplitMatch::Settled
            }
        }
        _ => TurnOffSplitMatch::Continue,
    }
}

fn turn_off_split_in(
    store: &dyn HistoryStore,
    row: &EventRecord,
    older_in_slice: Option<&[EventRecord]>,
) -> Result<Option<EventId>, CoreError> {
    if row.kind() != Some(EventKind::Park) {
        return Ok(None);
    }
    if let Some(split_id) = row
        .payload
        .get(PART_OF_TURN_OFF)
        .and_then(serde_json::Value::as_str)
    {
        return Ok(Some(EventId(split_id.to_owned())));
    }
    let Some(to) = path_of(row, "to") else {
        return Ok(None);
    };
    let mut cursor = row.id.clone();
    if let Some(tail) = older_in_slice {
        for older in tail {
            match turn_off_split_match(row, &to, older) {
                TurnOffSplitMatch::Continue => {}
                TurnOffSplitMatch::Settled => return Ok(None),
                TurnOffSplitMatch::Split(id) => return Ok(Some(id)),
            }
            cursor = older.id.clone();
        }
    }
    loop {
        let page = store.list(&EventFilter {
            skill: Some(row.skill.clone()),
            limit: 50,
            after: Some(cursor.clone()),
        })?;
        let full = page.len() == 50;
        let Some(last_id) = page.last().map(|older| older.id.clone()) else {
            return Ok(None);
        };
        for older in page {
            match turn_off_split_match(row, &to, &older) {
                TurnOffSplitMatch::Continue => {}
                TurnOffSplitMatch::Settled => return Ok(None),
                TurnOffSplitMatch::Split(id) => return Ok(Some(id)),
            }
        }
        if !full || last_id == cursor {
            return Ok(None);
        }
        cursor = last_id;
    }
}

/// If `row` is a turn-off's `park` row (marked directly or matched against an
/// older `split` row written by an earlier release), returns that `split` row's
/// id.
pub fn turn_off_split_id(
    store: &dyn HistoryStore,
    row: &EventRecord,
) -> Result<Option<EventId>, CoreError> {
    turn_off_split_in(store, row, None)
}

/// Whether the park or unpark `row` can be undone, given the change that
/// spent it, if any, and whether it belongs to a turn-off.
fn move_capability(
    row: &EventRecord,
    spent: Option<EventId>,
    part_of_turn_off: bool,
) -> RestoreCapability {
    if part_of_turn_off {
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
    if !is_switch(row) && path_of(row, "to").is_none() {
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
    let part_of_turn_off = turn_off_split_in(store, row, None)?.is_some();
    Ok(move_capability(
        row,
        spent_by(store, row)?,
        part_of_turn_off,
    ))
}

/// [`undo_capability`] for each of `rows`, newest first as the store lists
/// them. When `from_newest`, the list starts at the newest change, so every
/// change newer than a row is above it and no further read is needed.
pub fn undo_capabilities(
    fs: &dyn crate::ports::ScopeFs,
    store: &dyn HistoryStore,
    rows: &[EventRecord],
    from_newest: bool,
) -> Result<Vec<RestoreCapability>, CoreError> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            if !is_move(row) {
                let capability = row.restore_capability();
                // Older failed adds did not record whether cleanup left anything.
                // If we cannot read the backup, keep the recovery option available.
                if capability == RestoreCapability::Yes
                    && matches!(
                        crate::ops_install::stopped_add_inverse(fs, store, row),
                        Ok(crate::ops_install::StoppedAdd::Empty)
                    )
                {
                    return Ok(RestoreCapability::NoInverse);
                }
                return Ok(capability);
            }
            let part_of_turn_off =
                turn_off_split_in(store, row, from_newest.then_some(&rows[index + 1..]))?.is_some();
            let spent = if from_newest {
                rows[..index]
                    .iter()
                    .rev()
                    .find(|newer| spends(row, newer))
                    .map(|newer| newer.id.clone())
            } else {
                spent_by(store, row)?
            };
            Ok(move_capability(row, spent, part_of_turn_off))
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

pub(crate) fn find_by_path<'a>(
    inventory: &'a Inventory,
    name: &SkillName,
    path: &Path,
    parked: bool,
) -> Option<&'a DeploymentDto> {
    inventory
        .skills
        .iter()
        .filter(|skill| &skill.name == name)
        .flat_map(|skill| &skill.deployments)
        .find(|copy| copy.path == path && (copy.root.kind == RootKind::Parked) == parked)
}

/// What moving a copy to or from the folder `kind` did for the one agent
/// that owns the folder; `None` for a folder of no single agent.
fn switched_by_move(
    kind: &RootKind,
    on: bool,
    open_sessions: Option<OpenSessions>,
) -> Option<AgentSwitched> {
    let (RootKind::Harness(agent) | RootKind::Legacy(agent)) = kind else {
        return None;
    };
    Some(AgentSwitched {
        agent: agent.clone(),
        plugin: None,
        on,
        open_sessions: open_sessions?,
        exceptions: Vec::new(),
    })
}

/// Switches and file restores acquire their own lease. Only share a lease
/// when every row is a folder move, including rows already undone.
pub(crate) fn move_batch<'a>(
    rows: impl IntoIterator<Item = &'a EventRecord>,
) -> Option<BatchSession> {
    let mut skills = Vec::new();
    for row in rows {
        if !matches!(row.kind(), Some(EventKind::Park | EventKind::Unpark)) {
            return None;
        }
        skills.push(row.skill.clone());
    }
    (skills.len() > 1).then(|| BatchSession::for_skills(skills))
}

/// Moves the copy that the park or unpark `row` moved back where it came
/// from. The caller checked [`undo_capability`] first.
pub fn move_back(rt: &Runtime, ctx: &OpContext, row: &EventRecord) -> Result<MoveBack, CoreError> {
    move_back_in(rt, ctx, row, None)
}

pub(crate) fn move_back_in_batch(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
    batch: Option<&mut BatchSession>,
) -> Result<MoveBack, CoreError> {
    let Some(batch) = batch else {
        return move_back(rt, ctx, row);
    };
    let session = batch.for_skill(rt, ctx, Some(row.skill.clone()))?;
    move_back_in(rt, ctx, row, Some(session))
}

fn move_back_in(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
    session: Option<&mut MutationSession>,
) -> Result<MoveBack, CoreError> {
    if is_switch(row) {
        return Ok(
            match crate::ops_agent_switch::reverse(rt, ctx, row, session)? {
                Some((event, path, switched)) => MoveBack::Switched {
                    event,
                    path,
                    switched: Some(switched),
                },
                None => MoveBack::AlreadyBack,
            },
        );
    }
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
    let scanned;
    let inventory = if let Some(session) = &session {
        &session.fresh
    } else {
        scanned = scan_skill(rt, ctx, row)?;
        &scanned
    };
    let Some(copy) = find_by_path(inventory, &row.skill, &to, parked).cloned() else {
        let back = path_of(row, "from")
            .is_some_and(|from| find_by_path(inventory, &row.skill, &from, !parked).is_some());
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
        let outcome = match session {
            Some(session) => {
                crate::ops::unpark_in_batch(rt, ctx, SharedSession::Ready(session), deployment_id)
            }
            None => crate::ops::unpark(rt, ctx, &UnparkRequest { deployment_id }),
        }?;
        Some((
            outcome.event_id,
            outcome.restored_path,
            outcome.open_sessions,
        ))
    } else {
        let outcome = match session {
            Some(session) => crate::ops::park_in_batch(
                rt,
                ctx,
                SharedSession::Ready(session),
                deployment_id,
                false,
            ),
            None => crate::ops::park(rt, ctx, &ParkRequest { deployment_id }),
        }?;
        outcome
            .event_id
            .map(|event| (event, outcome.parked_path, outcome.open_sessions))
    };
    Ok(match moved {
        Some((event, path, open_sessions)) => {
            let folder = if parked {
                copy.parked_origin.as_ref()
            } else {
                Some(&copy.root)
            };
            MoveBack::Moved {
                switched: folder
                    .and_then(|folder| switched_by_move(&folder.kind, parked, open_sessions)),
                copy: Box::new(copy),
                event,
                path,
            }
        }
        None => MoveBack::AlreadyBack,
    })
}

/// `restore_event` for a park or unpark row; `None` for every other row.
pub(crate) fn restore_move(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RestoreRequest,
    session: Option<&mut MutationSession>,
) -> Result<Option<RestoreOutcome>, CoreError> {
    let row = {
        // Recheck each row against the changes the preceding moves wrote.
        let read;
        let store = if let Some(held) = &session {
            held.store.as_ref()
        } else {
            // Let restore_event_body open for writing and report any failure.
            let Ok(Some(store)) = rt
                .ports
                .history
                .open(&rt.scope, HistoryAccess::ReadIfExists)
            else {
                return Ok(None);
            };
            read = store;
            read.as_ref()
        };
        let Some(row) = store.get(&req.event_id)? else {
            return Ok(None);
        };
        if !is_move(&row) {
            return Ok(None);
        }
        match undo_capability(store, &row)? {
            RestoreCapability::Reverted { by } => {
                return Ok(Some(RestoreOutcome {
                    pinned_commit: None,
                    already_restored: true,
                    restore_event_id: by,
                    reverted_event_id: row.id,
                    restored_paths: Vec::new(),
                    also_reverted: Vec::new(),
                    agent_switch: None,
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
                if let Some(split_id) = turn_off_split_in(store, &row, None)? {
                    return Err(CoreError::new(
                        ErrorCode::Unsupported,
                        format!(
                            "Event {} (park) is part of turn-off {}. Restore {} to undo the full turn-off.",
                            row.id.0, split_id.0, split_id.0
                        ),
                    ));
                }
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
    match move_back_in(rt, ctx, &row, session)? {
        MoveBack::Moved {
            event,
            path,
            switched,
            ..
        }
        | MoveBack::Switched {
            event,
            path,
            switched,
        } => Ok(Some(RestoreOutcome {
            pinned_commit: None,
            already_restored: false,
            restore_event_id: event,
            reverted_event_id: row.id.clone(),
            restored_paths: vec![path],
            also_reverted: Vec::new(),
            agent_switch: switched,
        })),
        // No recorded move put it back (a hand move, or a quit before the
        // move's row finished), so the receipt names the change itself.
        MoveBack::AlreadyBack => Ok(Some(RestoreOutcome {
            pinned_commit: None,
            already_restored: true,
            restore_event_id: row.id.clone(),
            reverted_event_id: row.id,
            restored_paths: Vec::new(),
            also_reverted: Vec::new(),
            agent_switch: None,
        })),
    }
}
