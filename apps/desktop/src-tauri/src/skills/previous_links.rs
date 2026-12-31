//! Bring live folder choices across the Mac history switch once. Older
//! Activity and its backups stay where they were recorded.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rusqlite::params;
use skill_studio_core::identity::{AgentId, RootKind, UNIVERSAL_ROOT_RELATIVE};
use skill_studio_core::ports::{HistoryAccess, HistoryOpener};
use skill_studio_host::SqliteHistoryOpener;

use super::core_runtime::{
    build_runtime_for_projects_at, build_runtime_write_at_with_search_dirs, history_db_path,
};
use super::event_commands::previous_root;
use super::event_store::EventStore;
use super::write_lease::WriteLease;

pub(crate) fn import(
    store: &mut EventStore,
    data: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(home) = dirs::home_dir() else {
        return Ok(());
    };
    let Some(previous) = previous_root(&home, data) else {
        return Ok(());
    };
    let path = history_db_path(&previous);
    let source = path.to_string_lossy();
    if !path.try_exists()? {
        return Ok(());
    }
    let old = path.metadata()?;
    let active = history_db_path(data).metadata()?;
    if (old.dev(), old.ino()) == (active.dev(), active.ino()) {
        return Ok(());
    }

    // The active connection already guards its folder. As in older Activity
    // Undo, guard both formats before taking the active then previous leases.
    // Every writer holds the home lease, including project writes.
    let opener = SqliteHistoryOpener::new(&path);
    let _folder = opener.guard_read_data_folder()?;
    let mut rt = build_runtime_for_projects_at(&home, data, Vec::new(), &[])?;
    let Some(old) = opener.open(&rt.scope, HistoryAccess::ReadIfExists)? else {
        return Ok(());
    };
    // Offline projects can return on a later start. Avoid taking write leases
    // or discovering projects until an unclaimed folder is available.
    let mut pending = Vec::new();
    {
        let mut imported = store
            .conn
            .prepare("SELECT 1 FROM imported_link_roots WHERE source = ?1 AND root_path = ?2")?;
        for record in old.converted_roots()? {
            if !imported.exists(params![source, record.root.to_string_lossy()])?
                && record.root.symlink_metadata().is_ok_and(|m| m.is_dir())
            {
                pending.push(record);
            }
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    let _active = WriteLease::for_data_root(data).try_acquire(&home)?;
    let _previous = WriteLease::for_data_root(&previous).try_acquire(&home)?;

    // Do not scan the user's session history at launch for global settings.
    let global = home.join(UNIVERSAL_ROOT_RELATIVE);
    if pending.iter().any(|record| record.shared_root != global) {
        rt = build_runtime_write_at_with_search_dirs(&home, data, Vec::new())?;
    }
    let folders = skill_studio_core::ops::skills_folders(&rt);

    // Claim and copy in the same transaction. An empty off list or a removed
    // conversion after this point is a new choice, even across restarts.
    let tx = store.conn.transaction()?;
    for candidate in pending {
        // Re-read under the leases in case the previous history changed.
        let Some(record) = old.converted_root(&candidate.root)? else {
            continue;
        };
        let Ok(agent) = AgentId::parse(&record.harness) else {
            continue;
        };
        // Never let an older row choose a write destination or link across
        // projects. Conversion stores the canonical shared folder.
        let Some((scope, _, root)) = folders.iter().find(|(_, kind, path)| {
            path == &record.root
                && matches!(kind, RootKind::Harness(id) | RootKind::Legacy(id) if id == &agent)
        }) else {
            continue;
        };
        let base = scope.project().unwrap_or(&home);
        let shared = base.join(UNIVERSAL_ROOT_RELATIVE);
        if shared.canonicalize().as_ref().ok() != Some(&record.shared_root)
            || !root.symlink_metadata().is_ok_and(|meta| meta.is_dir())
            || !root
                .canonicalize()
                .is_ok_and(|path| rt.scope.contains(&path))
        {
            continue;
        }

        let key = root.to_string_lossy();
        if tx.execute(
            "INSERT OR IGNORE INTO imported_link_roots (source, root_path) VALUES (?1, ?2)",
            params![source, key],
        )? == 0
        {
            continue;
        }

        // The conversion event belongs to the previous history. An existing
        // active root owns all of its switches, even when none are off.
        if tx.execute(
            "INSERT INTO materialized_roots (root_path, harness, shared_root)
             VALUES (?1, ?2, ?3) ON CONFLICT(root_path) DO NOTHING",
            params![key, agent.as_str(), record.shared_root.to_string_lossy()],
        )? == 0
        {
            continue;
        }
        for skill in old.converted_skills_off(root)? {
            tx.execute(
                "INSERT INTO materialized_disabled (root_path, skill) VALUES (?1, ?2)",
                params![key, skill],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}
