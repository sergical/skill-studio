//! Undo of verified backups from the Mac app's previous history folder.
use super::{restore_event_body, Operation};
use crate::dto::{RestoreCapability, RestoreOutcome, RestoreRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{
    parse_restore_backup_inverse, EventFilter, EventKind, EventRecord, EventStatus,
};
use crate::identity::{EventId, Fingerprint, RootScope, SkillName};
use crate::ports::{acquire_exclusive, HistoryAccess, HistoryStore, OpContext, Runtime};
use std::collections::{HashMap, HashSet};

const NEWER: &str = "This skill has a newer change.";
const READ_ONLY: &str = "This older change is read-only.";

// A Redo uses the backup of the Restore it reverses. If that Restore was
// retried, its backup belongs to the first, interrupted attempt.
fn owns_backup(store: &dyn HistoryStore, row: &EventRecord) -> Result<bool, CoreError> {
    let Some(id) = row
        .backup_dir
        .as_deref()
        .and_then(|p| p.strip_prefix("backups/"))
    else {
        return Ok(false);
    };
    if id == row.id.0 {
        return Ok(true);
    }
    Ok(row.kind() == Some(EventKind::Restore)
        && store.get(&EventId(id.into()))?.is_some_and(|first| {
            first.kind() == Some(EventKind::Restore)
                && first.status != EventStatus::Done
                && first.payload["target_event"] == row.payload["target_event"]
                && first.backup_dir == row.backup_dir
        }))
}

// A removal and its reversals exchange a folder and an empty slot. Only
// accept known skill locations, link targets and individually guarded rows.
// A whole config, installer, conversion or fork needs its own live owner.
fn folder_inverse(rt: &Runtime, origin: &EventRecord, row: &EventRecord) -> bool {
    let Some(inverse) = &row.inverse else {
        return false;
    };
    let Some((path, pre, post)) = parse_restore_backup_inverse(inverse) else {
        return false;
    };
    let name = &row.skill.0;
    if origin.kind() != Some(EventKind::Remove)
        || origin.status != EventStatus::Done
        || origin.skill != row.skill
        || origin.project_path.is_some()
        || origin.payload["from"] != inverse["path"]
        || inverse["op"] != "restore_backup"
        || path.file_name().and_then(|s| s.to_str()) != Some(name)
        || pre.is_some() == post.is_some()
        || !inverse["pre_fingerprint"].is_string()
        || !inverse["post_fingerprint"].is_string()
        || !inverse.as_object().is_some_and(|obj| {
            obj.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "op" | "path"
                        | "pre_fingerprint"
                        | "post_fingerprint"
                        | "links"
                        | "remove_links"
                        | "secondary_post"
                        | "lock_row_undo"
                        | "registry_undo"
                )
            })
        })
    {
        return false;
    }
    let home = &rt.scope.home.lexical;
    let targets = crate::skills_cli_agents::cli_removal_targets(home, &RootScope::Global, name)
        .into_iter()
        .chain(crate::skills_cli_agents::cli_unlink_targets(
            home,
            &RootScope::Global,
            name,
        ))
        .chain(
            super::skills_folders(rt)
                .into_iter()
                .filter(|(scope, _, _)| *scope == RootScope::Global)
                .map(|(_, _, root)| root.join(name)),
        )
        .collect::<HashSet<_>>();
    let links = crate::events::parse_restore_links(inverse);
    let remove = crate::events::parse_restore_remove_links(inverse);
    let copies = crate::events::parse_restore_secondary_post(inverse);
    let count = |key: &str| {
        inverse
            .get(key)
            .map_or(Some(0), |v| v.as_array().map(Vec::len))
    };
    let distinct: HashSet<_> = std::iter::once(&path)
        .chain(copies.iter().map(|(p, _)| p))
        .chain(links.iter().chain(&remove).map(|(p, _)| p))
        .collect();
    if distinct.len() != 1 + copies.len() + links.len() + remove.len()
        || !targets.contains(&path)
        || (pre.is_some() && !remove.is_empty())
        || (post.is_some() && !links.is_empty())
        || count("links") != Some(links.len())
        || count("remove_links") != Some(remove.len())
        || count("secondary_post") != Some(copies.len())
        || links.iter().chain(&remove).any(|(link, to)| {
            !targets.contains(link)
                || link
                    .parent()
                    .is_none_or(|dir| crate::fsops::join_lexical(dir, to) != path)
        })
        || copies.iter().any(|(p, fingerprint)| {
            !targets.contains(p)
                || (fingerprint == "absent") != pre.is_some()
                || fingerprint == crate::events::UNREADABLE_FINGERPRINT
        })
    {
        return false;
    }
    // The same saved entry must move in the same direction as the folder.
    let restoring = pre.is_some();
    match origin.payload["owner_kind"].as_str() {
        Some("skills_sh") => {
            let Ok(locks) = crate::lock_file::LockRowUndo::from_inverse(inverse) else {
                return false;
            };
            let [lock] = locks.as_slice() else {
                return false;
            };
            inverse.get("registry_undo").is_none()
                && lock.path == crate::lock_file::global_lock_file_path(&rt.scope)
                && lock.skill == *name
                && lock.previous.is_some() == restoring
                && lock.expected.is_some() != restoring
        }
        Some("copy") => {
            let edit = &inverse["registry_undo"][0];
            let (saved, empty) = if restoring {
                ("previous", "expected")
            } else {
                ("expected", "previous")
            };
            inverse.get("lock_row_undo").is_none()
                && count("registry_undo") == Some(1)
                && edit["root"] == serde_json::json!(home)
                && edit["key"] == "copies"
                && edit["id"].is_string()
                && edit["id"] == origin.payload["deployment_id"]
                && edit.get(empty).is_some_and(serde_json::Value::is_null)
                && edit[saved]["path"] == inverse["path"]
        }
        _ => false,
    }
}

/// Newest-first pages shared by the rows of one Activity request.
#[derive(Default)]
pub struct PreviousHistory {
    active: Vec<(EventRecord, Vec<SkillName>)>,
    previous: Vec<(EventRecord, Vec<SkillName>)>,
}

/// Activity and the writer ask the same question, independent of the page
/// size or skill filter. An unfinished attempt to undo this very change is
/// recoverable by the next request, even while its claim is still held.
pub fn previous_history_refusal(
    rt: &Runtime,
    history: &mut PreviousHistory,
    previous: &dyn HistoryStore,
    current: Option<&dyn HistoryStore>,
    row: &EventRecord,
) -> Result<Option<&'static str>, CoreError> {
    if row.status != EventStatus::Done || !owns_backup(previous, row)? {
        return Ok(Some(READ_ONLY));
    }
    let Some(inverse) = &row.inverse else {
        return Ok(Some(READ_ONLY));
    };
    let repair = row.kind() == Some(EventKind::RepairSkillFrontmatter);
    if repair
        && (!matches!(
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
                    )
                })
            }))
    {
        return Ok(Some(READ_ONLY));
    }
    if !repair
        && !super::restore_chain_origin(previous, row)?
            .is_some_and(|origin| folder_inverse(rt, &origin, row))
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
    let Some(current) = current else {
        return Ok(Some("Could not check the current history."));
    };
    // The skill filter misses a sibling rewritten by a multi-skill update.
    // Read each page once, even when Activity asks about many older rows.
    let mut cancelled = HashMap::new();
    for (store, window, active) in [
        (current, &mut history.active, true),
        (previous, &mut history.previous, false),
    ] {
        let mut index = 0;
        loop {
            if index == window.len() {
                let rows = store.list(&EventFilter {
                    skill: None,
                    limit: 64,
                    after: window.last().map(|(r, _)| r.id.clone()),
                })?;
                if rows.is_empty() {
                    break;
                }
                for change in rows {
                    let also = super::rewritten(store, &change)?;
                    window.push((change, also));
                }
            }
            let (newer, also) = &window[index];
            index += 1;
            if active && newer.ts < row.ts {
                break;
            }
            if !active && newer.id == row.id {
                return Ok((!cancelled.is_empty()).then_some(NEWER));
            }
            if newer.skill != row.skill && !also.contains(&row.skill) {
                continue;
            }
            if active {
                return Ok(Some(NEWER));
            }
            // A completed change and its exact reversal cancel out. A
            // reversal of the reversal leaves the first change in effect.
            if let Some(by) = cancelled.remove(&newer.id) {
                if newer.reverted_by.as_ref() == Some(&by) {
                    continue;
                }
            }
            if newer.kind() == Some(EventKind::Restore) {
                if let Some(id) = newer.payload["target_event"].as_str() {
                    let id = EventId(id.to_owned());
                    if newer.status == EventStatus::Done {
                        cancelled.insert(id, newer.id.clone());
                        continue;
                    }
                    if unfinished(newer) || cancelled.contains_key(&id) {
                        continue;
                    }
                }
            }
            return Ok(Some(NEWER));
        }
    }
    Ok(Some(READ_ONLY))
}

/// The desktop holds both data folder guards in host order. Take the
/// active lease first, then the previous lease in the normal Undo body.
/// Never dispatch a move or accept a forced write across histories.
pub fn restore_previous_history(
    previous: &Runtime,
    current: &Runtime,
    ctx: &OpContext,
    req: &RestoreRequest,
) -> Result<RestoreOutcome, CoreError> {
    previous.run(Operation::RestoreEvent, ctx, || {
        if req.force {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "An older change cannot replace a later edit.",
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
            "Restart Skill Studio to finish recovery before restoring this change.",
        ));
    }
    let row = previous
        .get(id)?
        .ok_or_else(|| CoreError::missing_event(&id.0))?;
    if let Some(reason) = previous_history_refusal(
        current,
        &mut PreviousHistory::default(),
        previous,
        Some(active.as_ref()),
        &row,
    )? {
        return Err(CoreError::new(ErrorCode::Unsupported, reason));
    }
    Ok(())
}

/// A retry must belong to this change. Repairs also require proof that
/// the exchange landed. Folders compare each saved entry separately.
pub(super) fn published_retry(
    store: &dyn HistoryStore,
    target: &EventRecord,
) -> Result<bool, CoreError> {
    let Some(id) = target.payload["restore_retry"].as_str() else {
        return Ok(false);
    };
    Ok(store.get(&EventId(id.to_owned()))?.is_some_and(|attempt| {
        attempt.kind() == Some(EventKind::Restore)
            && matches!(
                attempt.status,
                EventStatus::Interrupted | EventStatus::Failed
            )
            && attempt.payload["target_event"] == target.id.0
            && attempt.backup_dir.as_deref() == Some(format!("backups/{id}").as_str())
            && (target.kind() != Some(EventKind::RepairSkillFrontmatter)
                || (attempt.status == EventStatus::Interrupted
                    && attempt.payload["repair_published"] == true))
    }))
}

// A manifest can contain more than the primary folder. Every write needs
// its own saved expectation, including when Redo removes an agent copy.
pub(super) fn verify_folders(
    rt: &Runtime,
    store: &dyn HistoryStore,
    row: &EventRecord,
    retry: bool,
) -> Result<(), CoreError> {
    let refused = || {
        CoreError::new(
            ErrorCode::DriftConflict,
            "The saved folders or links no longer match this change. Restore left them alone.",
        )
    };
    let inverse = row.inverse.as_ref().ok_or_else(refused)?;
    let dir = row.backup_dir.as_deref().ok_or_else(refused)?;
    let manifest = store.read_manifest(dir)?;
    let (path, pre, _) = parse_restore_backup_inverse(inverse).ok_or_else(refused)?;
    let copies = crate::events::parse_restore_secondary_post(inverse);
    let fs = rt.ports.fs.as_ref();
    let bind = |p: &std::path::Path| {
        let bound = crate::ports::confine(&rt.scope, fs, p)?;
        if bound.root().join(bound.in_root()) != p {
            return Err(refused());
        }
        Ok(())
    };
    if manifest.entries.len() != copies.len() + 1 {
        return Err(refused());
    }
    for p in std::iter::once(&path).chain(copies.iter().map(|(p, _)| p)) {
        bind(p)?;
        let entry = manifest
            .entries
            .iter()
            .find(|e| &e.original == p)
            .ok_or_else(refused)?;
        let saved = entry.fingerprint.as_ref().map(Fingerprint::bare_hex);
        if saved.is_some() != pre.is_some()
            || (&path == p && saved != pre.as_deref())
            || (saved.is_some()
                && (!entry.is_dir
                    || crate::events::fingerprint_path(
                        fs,
                        &rt.scope.history_root.join(dir).join(&entry.relative),
                    )? != entry.fingerprint))
        {
            return Err(refused());
        }
    }
    for (removing, links) in [
        (false, crate::events::parse_restore_links(inverse)),
        (true, crate::events::parse_restore_remove_links(inverse)),
    ] {
        for (link, target) in links {
            bind(&link)?;
            let live = crate::events::fingerprint_path(fs, &link)?;
            if (live.is_some() != removing && !retry)
                || live.is_some_and(|f| f != crate::events::link_fingerprint(&target))
            {
                return Err(refused());
            }
        }
    }
    Ok(())
}
