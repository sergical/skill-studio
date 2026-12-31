//! Undo of one file repair from the Mac app's previous history folder.
use super::{restore_event_body, Operation};
use crate::dto::{RestoreCapability, RestoreOutcome, RestoreRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{
    parse_restore_backup_inverse, EventFilter, EventKind, EventRecord, EventStatus,
};
use crate::identity::EventId;
use crate::ports::{acquire_exclusive, HistoryAccess, HistoryStore, OpContext, Runtime};

const NEWER: &str = "This skill has a newer change.";
const READ_ONLY: &str = "This older change is read-only.";

/// Activity and the writer ask the same question, independent of the page
/// size or skill filter. An unfinished attempt to undo this very repair is
/// recoverable by the next request, even while its claim is still held.
pub fn previous_repair_refusal(
    previous: &dyn HistoryStore,
    current: Option<&dyn HistoryStore>,
    row: &EventRecord,
) -> Result<Option<&'static str>, CoreError> {
    if row.kind() != Some(EventKind::RepairSkillFrontmatter) || row.status != EventStatus::Done {
        return Ok(Some(READ_ONLY));
    }
    let Some(inverse) = &row.inverse else {
        return Ok(Some(READ_ONLY));
    };
    if !matches!(
        parse_restore_backup_inverse(inverse),
        Some((_, Some(_), Some(_)))
    ) || inverse["op"] != "restore_backup"
        || !inverse.as_object().is_some_and(|obj| {
            obj.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "op" | "path"
                        | "pre_fingerprint"
                        | "post_fingerprint"
                        | "physical_repair_file"
                        | "undo_linked_parents"
                        | "repair_file_parent"
                )
            })
        })
        || row.backup_dir.as_deref() != Some(format!("backups/{}", row.id.0).as_str())
    {
        return Ok(Some(READ_ONLY));
    }
    let unfinished = |attempt: &EventRecord| {
        attempt.kind() == Some(EventKind::Restore)
            && attempt.status != EventStatus::Done
            && attempt.payload["target_event"] == row.id.0
    };
    match row.restore_capability() {
        RestoreCapability::Yes => {}
        RestoreCapability::Reverted { by }
            if row.restorable
                && !row.changed_nothing()
                && previous.get(&by)?.as_ref().is_none_or(unfinished) => {}
        RestoreCapability::Reverted { .. } => return Ok(Some("Already undone.")),
        RestoreCapability::BackupExpired { .. } => {
            return Ok(Some(crate::backup_retention::BACKUP_EXPIRED_REASON))
        }
        _ => return Ok(Some(READ_ONLY)),
    }
    let mut filter = EventFilter {
        skill: Some(row.skill.clone()),
        limit: 1,
        after: None,
    };
    let Some(current) = current else {
        return Ok(Some("Could not check the current history."));
    };
    if current
        .list(&filter)?
        .first()
        .is_some_and(|latest| latest.ts >= row.ts)
    {
        return Ok(Some(NEWER));
    }
    // Use the store's own order for timestamps that tie. Page past retries
    // without ever skipping a different change of the same skill.
    filter.limit = 8;
    loop {
        let rows = previous.list(&filter)?;
        if rows.is_empty() {
            return Ok(Some(READ_ONLY));
        }
        for newer in rows {
            if newer.id == row.id {
                return Ok(None);
            }
            if !unfinished(&newer) {
                return Ok(Some(NEWER));
            }
            filter.after = Some(newer.id);
        }
    }
}

/// The desktop holds both data folder guards in host order. Take the
/// active lease first, then the previous lease in the normal Undo body.
/// Never dispatch a move or accept a forced write across histories.
pub fn restore_previous_repair(
    previous: &Runtime,
    current: &Runtime,
    ctx: &OpContext,
    req: &RestoreRequest,
) -> Result<RestoreOutcome, CoreError> {
    previous.run(Operation::RestoreEvent, ctx, || {
        if req.force {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "An older repair cannot replace a later edit.",
            ));
        }
        let _active = acquire_exclusive(current.ports.leases.as_ref(), &current.scope)?;
        restore_event_body(previous, ctx, req, Some(current))
    })
}

pub(super) fn check_previous(
    current: &Runtime,
    previous: &dyn HistoryStore,
    id: &EventId,
) -> Result<(), CoreError> {
    let active = current
        .ports
        .history
        .open(&current.scope, HistoryAccess::ReadIfExists)?
        .ok_or_else(|| CoreError::new(ErrorCode::Io, "Could not check the current history."))?;
    if active.get(id)?.is_some() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Activity changed. Refresh and try again.",
        ));
    }
    if crate::journal::scope_journal_has_pending(
        &current.scope.home.lexical,
        current.ports.fs.clone(),
    )? {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Restart Skill Studio to finish recovery before restoring this repair.",
        ));
    }
    let row = previous
        .get(id)?
        .ok_or_else(|| CoreError::missing_event(&id.0))?;
    if let Some(reason) = previous_repair_refusal(previous, Some(active.as_ref()), &row)? {
        return Err(CoreError::new(ErrorCode::Unsupported, reason));
    }
    Ok(())
}

/// Recovery can prove that the earlier exchange landed. Compare against
/// those exact bytes again during backup and exchange, without enabling force.
pub(super) fn published_retry(
    store: &dyn HistoryStore,
    target: &EventRecord,
) -> Result<bool, CoreError> {
    let Some(id) = target.payload["restore_retry"].as_str() else {
        return Ok(false);
    };
    Ok(store.get(&EventId(id.to_owned()))?.is_some_and(|attempt| {
        attempt.kind() == Some(EventKind::Restore)
            && attempt.status == EventStatus::Interrupted
            && attempt.payload["target_event"] == target.id.0
            && attempt.payload["repair_published"] == true
    }))
}
