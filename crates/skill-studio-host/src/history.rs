//! [`HistoryOpener`]/[`HistoryStore`] adapters: a no-op placeholder and a
//! real SQLite-backed store byte-compatible with the desktop's
//! `events.sqlite3` and its `backups/<event-id>/manifest.json` layout
//! (`apps/desktop/src-tauri/src/skills/event_store.rs`), so a user
//! upgrading from the shipped app keeps every existing event restorable.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use skill_studio_core::backup_retention::{
    expired_event_backups, BackupRetentionEntry, BackupRetentionScope, BACKUP_EXPIRED_PAYLOAD_KEY,
};
use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::events::{
    BackupDate, BackupEntry, BackupManifest, EventDraft, EventFilter, EventRecord, EventStatus,
    RowGroup,
};
use skill_studio_core::fsops::{Root, StageFile, LINK_MODE};
use skill_studio_core::identity::{AgentId, EventId, Fingerprint, SkillName};
use skill_studio_core::journal::MAX_BACKUP_BYTES;
use skill_studio_core::ports::{
    ExclusiveGuard, FileKind, HeldRestoreClaim, HistoryAccess, HistoryOpener, HistoryStore, ScopeFs,
};
use skill_studio_core::scope::NormalizedScope;

/// A `HistoryOpener` with no store behind it.
///
/// Read-only operations such as a scan never open history, so this is
/// enough for them today. A mutation that asks for
/// [`HistoryAccess::ReadWrite`] fails with [`ErrorCode::Unsupported`];
/// [`SqliteHistoryOpener`] is the real event log.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoHistoryOpener;

impl HistoryOpener for NoHistoryOpener {
    fn open(
        &self,
        _scope: &NormalizedScope,
        access: HistoryAccess,
    ) -> Result<Option<Box<dyn HistoryStore>>, CoreError> {
        match access {
            HistoryAccess::ReadIfExists | HistoryAccess::Inspect => Ok(None),
            HistoryAccess::ReadWrite => Err(CoreError::new(
                ErrorCode::Unsupported,
                "this host build has no history store; mutations are not available yet",
            )),
        }
    }
}

/// A history-free runtime that still protects its lease folder's data format.
#[derive(Debug, Clone)]
pub struct GuardedNoHistoryOpener {
    folder: PathBuf,
}

impl GuardedNoHistoryOpener {
    /// Binds read-lease protection to the history folder.
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }
}

impl HistoryOpener for GuardedNoHistoryOpener {
    fn guard_data_folder(&self) -> Result<Box<dyn Send>, CoreError> {
        crate::data_folder_version::guard_read_data_folder(&self.folder)
            .map(|guard| Box::new(guard) as Box<dyn Send>)
            .map_err(|message| CoreError::new(ErrorCode::Io, message))
    }

    fn open(
        &self,
        scope: &NormalizedScope,
        access: HistoryAccess,
    ) -> Result<Option<Box<dyn HistoryStore>>, CoreError> {
        NoHistoryOpener.open(scope, access)
    }
}

/// Keeps a row out that succeeded and has
/// [`skill_studio_core::events::ROLLED_BACK_PAYLOAD_KEY`].
const CHANGED_SOMETHING: &str = "CASE WHEN status = 'done' AND json_valid(payload) \
     THEN json_extract(payload, '$.rolled_back') IS NOT 1 ELSE 1 END";

/// Schema for the history database used by desktop, CLI and MCP writers.
const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS events (
    id          TEXT PRIMARY KEY,
    ts          TEXT NOT NULL,
    kind        TEXT NOT NULL,
    skill       TEXT NOT NULL,
    harness     TEXT,
    scope       TEXT,
    project_path TEXT,
    payload     TEXT NOT NULL,
    inverse     TEXT,
    backup_dir  TEXT,
    status      TEXT NOT NULL,
    reverted_by TEXT REFERENCES events(id),
    restorable  INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_events_skill ON events(skill, ts DESC);
CREATE INDEX IF NOT EXISTS idx_events_ts ON events(ts);
CREATE INDEX IF NOT EXISTS idx_events_reverted_by ON events(reverted_by)
    WHERE reverted_by IS NOT NULL;

CREATE TABLE IF NOT EXISTS backup_targets (
    event_id TEXT PRIMARY KEY,
    target TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS expired_backups (
    event_id TEXT PRIMARY KEY,
    backup_dir TEXT NOT NULL,
    target TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS imported_link_roots (
    source    TEXT NOT NULL,
    root_path TEXT NOT NULL,
    PRIMARY KEY (source, root_path)
);
CREATE TABLE IF NOT EXISTS materialized_roots (
    root_path   TEXT PRIMARY KEY,
    harness     TEXT NOT NULL,
    shared_root TEXT NOT NULL,
    created_by  TEXT REFERENCES events(id)
);
CREATE TABLE IF NOT EXISTS materialized_disabled (
    root_path   TEXT NOT NULL REFERENCES materialized_roots(root_path),
    skill       TEXT NOT NULL,
    PRIMARY KEY (root_path, skill)
);
";

/// A history connection holds its data-folder version lease until the last query finishes.
pub struct GuardedHistoryConnection {
    conn: Connection,
    guard: crate::DataFolderGuard,
}

impl std::ops::Deref for GuardedHistoryConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl std::ops::DerefMut for GuardedHistoryConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

impl GuardedHistoryConnection {
    /// Opens history for a writer. A desktop writer also keeps its backup folder
    /// compatible while its connection and journal are in use.
    pub fn open(db_path: &Path, app_data: Option<&Path>) -> Result<Self, CoreError> {
        let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
        let guard = if let Some(app_data) = app_data {
            crate::lock_data_folders(&[parent, app_data])
        } else {
            crate::lock_data_folders(&[parent])
        }
        .map_err(|message| CoreError::new(ErrorCode::Io, message))?;
        let mut conn = Connection::open(db_path).map_err(|err| sql_err(err).at(db_path))?;
        // Switching to WAL can itself need the writer lock. Install the timeout first.
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(sql_err)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(sql_err)?;
        // Old desktop databases can contain restore claims that precede their event rows.
        conn.pragma_update(None, "foreign_keys", "OFF")
            .map_err(sql_err)?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(sql_err)?;
        conn.execute_batch(SCHEMA_SQL).map_err(sql_err)?;
        if !has_current_event_columns(&conn).map_err(sql_err)? {
            // Two writers can open the old database together. Re-read each column
            // while holding SQLite's write transaction before attempting ALTER.
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            for (name, ddl) in [
                (
                    "restorable",
                    "ALTER TABLE events ADD COLUMN restorable INTEGER NOT NULL DEFAULT 1",
                ),
                (
                    "backup_dir",
                    "ALTER TABLE events ADD COLUMN backup_dir TEXT",
                ),
            ] {
                let exists: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('events') WHERE name = ?1)",
                        [name],
                        |row| row.get(0),
                    )
                    .map_err(sql_err)?;
                if !exists {
                    tx.execute_batch(ddl).map_err(sql_err)?;
                }
            }
            tx.commit().map_err(sql_err)?;
        }
        Ok(Self { conn, guard })
    }

    /// One-time import of the desktop's pre-migration event log
    /// (`<app_data>/events.sqlite3`, from before the desktop and core shared
    /// one history file) into the database this store already has open.
    /// Skips rows whose id already exists (so a second run imports nothing
    /// new), runs as one transaction, and renames the legacy file to
    /// `events.sqlite3.migrated` only once every row has copied over -
    /// leaving it in place (for the next launch to retry) if anything
    /// failed. A missing file is a no-op. Errors leave the source in place for retry.
    pub fn import_legacy_events(&self, app_data: &Path) -> Result<usize, String> {
        let legacy_path = app_data.join("events.sqlite3");
        if !legacy_path.exists() {
            return Ok(0);
        }
        if let Some(current) = self.conn.path() {
            if Path::new(current) == legacy_path {
                // The connection this store already holds *is* the legacy
                // file (no shared history database configured) - nothing to
                // import from itself.
                return Ok(0);
            }
        }
        // Opening the legacy file first applies any pending schema
        // migrations (e.g. the `restorable`/`backup_dir` ALTER TABLEs) to it,
        // so the ATTACHed copy below has the same columns as the live table.
        // A corrupt legacy file fails here, before anything is attached or
        // touched, and is reported without blocking startup.
        drop(Self::open(&legacy_path, None).map_err(|error| error.to_string())?);
        let legacy_str = legacy_path.to_str().ok_or_else(|| {
            format!(
                "Non-UTF-8 legacy event store path: {}",
                legacy_path.display()
            )
        })?;
        self.conn
            .execute("ATTACH DATABASE ?1 AS legacy", params![legacy_str])
            .map_err(|e| format!("Failed to attach legacy event store: {e}"))?;
        let import_result = (|| -> Result<usize, String> {
            self.conn
                .execute_batch("BEGIN IMMEDIATE")
                .map_err(|e| format!("Failed to begin legacy import transaction: {e}"))?;
            let imported = self
                .conn
                .execute(
                    "INSERT OR IGNORE INTO events
                        (id, ts, kind, skill, harness, scope, project_path, payload,
                         inverse, backup_dir, status, reverted_by, restorable)
                     SELECT id, ts, kind, skill, harness, scope, project_path, payload,
                            inverse, backup_dir, status, reverted_by, restorable
                     FROM legacy.events",
                    [],
                )
                .map_err(|e| format!("Failed to import legacy events: {e}"))?;
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO materialized_roots
                        (root_path, harness, shared_root, created_by)
                     SELECT root_path, harness, shared_root, created_by
                     FROM legacy.materialized_roots",
                    [],
                )
                .map_err(|e| format!("Failed to import legacy converted-folder records: {e}"))?;
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO materialized_disabled (root_path, skill)
                     SELECT root_path, skill FROM legacy.materialized_disabled",
                    [],
                )
                .map_err(|e| format!("Failed to import legacy converted-folder switches: {e}"))?;
            self.conn
                .execute_batch("COMMIT")
                .map_err(|e| format!("Failed to commit legacy import transaction: {e}"))?;
            Ok(imported)
        })();
        if import_result.is_err() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
        let _ = self.conn.execute_batch("DETACH DATABASE legacy");
        let imported = import_result?;
        let migrated_path = app_data.join("events.sqlite3.migrated");
        fs::rename(&legacy_path, &migrated_path)
            .map_err(|e| format!("Failed to rename legacy event store: {e}"))?;
        // Best-effort: WAL/SHM sidecars only exist if the legacy connection
        // was left open mid-checkpoint. Their absence is not an error.
        for ext in ["-wal", "-shm"] {
            let mut sidecar = legacy_path.clone().into_os_string();
            sidecar.push(ext);
            let sidecar = PathBuf::from(sidecar);
            if sidecar.exists() {
                let mut migrated_sidecar = migrated_path.clone().into_os_string();
                migrated_sidecar.push(ext);
                let _ = fs::rename(&sidecar, PathBuf::from(migrated_sidecar));
            }
        }
        Ok(imported)
    }
}

fn has_current_event_columns(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT COUNT(*) = 2 FROM pragma_table_info('events') WHERE name IN ('restorable', 'backup_dir')", [], |row| row.get(0))
}

/// The most recent completed park for each visible destination. An absent or
/// busy database contributes no timestamps; a newer data folder is refused.
pub fn park_event_times(
    db_path: &Path,
    paths: &[&str],
) -> Result<BTreeMap<String, String>, String> {
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
    let _guard = crate::guard_read_data_folder(parent)?;
    let read = || -> rusqlite::Result<BTreeMap<String, String>> {
        let db = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(std::time::Duration::from_millis(50))?;
        let mut query = db.prepare(
            "SELECT json_extract(payload, '$.to'), MAX(ts) FROM events
             WHERE kind = 'park' AND status = 'done'
             AND json_extract(payload, '$.to') IN (SELECT value FROM json_each(?1))
             GROUP BY json_extract(payload, '$.to')",
        )?;
        let paths = serde_json::json!(paths).to_string();
        let rows = query.query_map([paths], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    };
    Ok(read().unwrap_or_default())
}

/// Opens the `SQLite` event log at a fixed path.
///
/// [`HistoryAccess::ReadIfExists`] never creates `db_path`; it returns
/// `None` when the file is absent. [`HistoryAccess::ReadWrite`] creates the
/// parent directory and the schema on first use.
#[derive(Debug, Clone)]
pub struct SqliteHistoryOpener {
    db_path: PathBuf,
    original_desktop: Option<PathBuf>,
    backup_roots: Vec<PathBuf>,
    original_app: Option<PathBuf>,
}

impl SqliteHistoryOpener {
    /// Builds an opener bound to `db_path`.
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        SqliteHistoryOpener {
            db_path: db_path.into(),
            original_desktop: None,
            backup_roots: Vec::new(),
            original_app: None,
        }
    }

    /// Desktop Activity only. The previous default database has the shared
    /// schema, unlike the original desktop database. Project each row with
    /// its own store, without changing the active store's lookups.
    pub fn previous_activity<T>(
        &self,
        current: Option<&Path>,
        skill: Option<&SkillName>,
        limit: u32,
        mut project: impl FnMut(&dyn HistoryStore, EventRecord) -> Result<T, CoreError>,
    ) -> Result<Vec<T>, CoreError> {
        use std::os::unix::fs::MetadataExt as _;

        let previous = match fs::metadata(&self.db_path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(CoreError::io(&self.db_path, error)),
        };
        if let Some(path) = current {
            let active = fs::metadata(path).map_err(|e| CoreError::io(path, e))?;
            if (previous.dev(), previous.ino()) == (active.dev(), active.ino()) {
                return Ok(Vec::new());
            }
        }
        let folder = self.db_path.parent().unwrap_or(Path::new("."));
        let guard = crate::guard_read_data_folder(folder)
            .map_err(|message| CoreError::new(ErrorCode::Io, message))?;
        let store = SqliteHistoryStore::open_read_only(&self.db_path, guard, &[])?;
        // Exclude duplicates before LIMIT, even when the authoritative
        // version is outside the current page or has a different skill.
        let mut sql = String::from("SELECT e.* FROM main.events e WHERE 1");
        let _active_guard;
        if let Some(path) = current {
            _active_guard = store.attach_read_only(path, "ATTACH DATABASE ?1 AS active")?;
            sql.push_str(" AND NOT EXISTS (SELECT 1 FROM active.events a WHERE a.id=e.id)");
        }
        if skill.is_some() {
            sql.push_str(" AND e.skill=?2");
        }
        sql.push_str(" ORDER BY e.ts DESC, e.rowid DESC LIMIT ?1");
        let mut stmt = store.conn.prepare(&sql).map_err(sql_err)?;
        let rows = if let Some(name) = skill {
            stmt.query_map(params![limit, name.0], row_from)
        } else {
            stmt.query_map([limit], row_from)
        }
        .map_err(sql_err)?;
        rows.map(|row| project(&store, row.map_err(sql_err)?))
            .collect()
    }

    /// Runs retention under the caller's existing write lease. This lets
    /// a legacy desktop writer share the same sweep without a second lease.
    pub fn retain_backups(
        &self,
        guard: &ExclusiveGuard,
        now: DateTime<Utc>,
        scope: BackupRetentionScope,
    ) -> Result<(), CoreError> {
        SqliteHistoryStore::open_with_backup_roots(&self.db_path, &self.backup_roots)?
            .retain_backups(guard, now, scope)
    }

    /// Lists old desktop Activity before import, or locates old backups for a live restore.
    #[must_use]
    pub fn with_desktop_backups_for(
        self,
        operation: skill_studio_core::ops::Operation,
        platform_data: Option<PathBuf>,
    ) -> Self {
        self.with_desktop_app_data(
            operation,
            platform_data.map(|root| crate::usage_report::desktop_app_data_path(&root)),
        )
    }

    /// [`Self::with_desktop_backups_for`] with the desktop's app-data folder
    /// given directly, as the desktop app knows it.
    #[must_use]
    pub fn with_desktop_app_data(
        mut self,
        operation: skill_studio_core::ops::Operation,
        directory: Option<PathBuf>,
    ) -> Self {
        match operation {
            skill_studio_core::ops::Operation::ListEvents => self.original_desktop = directory,
            skill_studio_core::ops::Operation::RestoreEvent => {
                self.original_desktop.clone_from(&directory);
                self.original_app = directory;
            }
            _ => {}
        }
        self
    }

    /// Adds host-owned legacy backup folders. Never derive these from an
    /// event row; the desktop supplies its app-data folder directly.
    #[must_use]
    pub fn with_backup_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.backup_roots = roots;
        self
    }
}

impl HistoryOpener for SqliteHistoryOpener {
    fn guard_read_data_folder(&self) -> Result<Box<dyn Send>, CoreError> {
        let parent = self.db_path.parent().unwrap_or_else(|| Path::new("."));
        crate::data_folder_version::guard_read_data_folder(parent)
            .map(|guard| Box::new(guard) as Box<dyn Send>)
            .map_err(|message| CoreError::new(ErrorCode::Io, message))
    }

    fn guard_data_folder(&self) -> Result<Box<dyn Send>, CoreError> {
        let parent = self.db_path.parent().unwrap_or_else(|| Path::new("."));
        crate::lock_data_folders(&[parent])
            .map(|guard| Box::new(guard) as Box<dyn Send>)
            .map_err(|message| CoreError::new(ErrorCode::Io, message))
    }

    fn open(
        &self,
        _scope: &NormalizedScope,
        access: HistoryAccess,
    ) -> Result<Option<Box<dyn HistoryStore>>, CoreError> {
        match access {
            HistoryAccess::ReadIfExists => {
                let parent = self.db_path.parent().unwrap_or_else(|| Path::new("."));
                let folder_guard = crate::data_folder_version::guard_read_data_folder(parent)
                    .map_err(|message| CoreError::new(ErrorCode::Io, message))?;
                let latest_for_undo = self.original_app.is_some();
                let original = self
                    .original_desktop
                    .as_ref()
                    .map(|dir| dir.join("events.sqlite3"))
                    .filter(|path| path != &self.db_path)
                    .map(|path| match fs::metadata(&path) {
                        Ok(_) => Ok(Some(path)),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                        Err(error) if latest_for_undo => Err(CoreError::io(&path, error)),
                        Err(_) => Ok(None),
                    })
                    .transpose()?
                    .flatten();
                if self
                    .db_path
                    .try_exists()
                    .map_err(|e| CoreError::io(&self.db_path, e))?
                {
                    let mut store = SqliteHistoryStore::open_read_only(
                        &self.db_path,
                        folder_guard,
                        &self.backup_roots,
                    )?;
                    if let Some(path) = original {
                        // A failed legacy import must leave shared Activity available.
                        let attached = store.attach_original_activity(&path);
                        if latest_for_undo {
                            attached.map_err(|e| {
                                CoreError::new(
                                    ErrorCode::Io,
                                    format!("Cannot determine the latest Activity change: {e}"),
                                )
                                .at(&path)
                            })?;
                            store.original_app.clone_from(&self.original_app);
                        }
                    }
                    return Ok(Some(Box::new(store)));
                }
                let Some(path) = original else {
                    return Ok(None);
                };
                let guard = crate::guard_read_data_folder(path.parent().unwrap_or(Path::new(".")))
                    .map_err(|e| CoreError::new(ErrorCode::Io, e))?;

                let mut store =
                    SqliteHistoryStore::open_read_only(&path, guard, &self.backup_roots)?;
                store.original_only = true;
                Ok(Some(Box::new(store)))
            }
            HistoryAccess::Inspect => {
                let parent = self.db_path.parent().unwrap_or_else(|| Path::new("."));
                let version = crate::data_folder_version::read_version(
                    &crate::data_folder_version::RealFs,
                    parent,
                )
                .map_err(|error| CoreError::new(ErrorCode::Io, error.to_string()))?;
                crate::data_folder_version::check_compatible(version, crate::CURRENT_DATA_VERSION)
                    .map_err(|error| {
                        CoreError::new(
                            ErrorCode::Io,
                            crate::data_folder_version::newer_data_folder_message(error),
                        )
                    })?;
                if !self.db_path.exists() {
                    return Ok(None);
                }
                let mut wal = self.db_path.as_os_str().to_os_string();
                wal.push("-wal");
                if fs::symlink_metadata(&wal).is_ok() {
                    return Err(CoreError::new(
                        ErrorCode::Io,
                        "history busy, skipped: WAL exists",
                    ));
                }
                let mut uri = url::Url::from_file_path(&self.db_path)
                    .map_err(|()| CoreError::new(ErrorCode::Io, "history path must be absolute"))?;
                uri.set_query(Some("immutable=1"));
                let conn = Connection::open_with_flags(
                    uri.as_str(),
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_URI,
                )
                .map_err(sql_err)?;
                let root = self
                    .db_path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf();
                Ok(Some(Box::new(SqliteHistoryStore {
                    conn,
                    backups_root: root.join("backups"),
                    fs: Arc::new(crate::RealFs::new()),
                    backup_roots: std::iter::once(root.join("backups"))
                        .chain(self.backup_roots.iter().cloned())
                        .collect(),
                    root,
                    original_app: None,
                    original_backup: None,
                    original_activity: None,
                    original_only: false,
                    command: None,
                    _folder_guard: None,
                })))
            }
            HistoryAccess::ReadWrite => {
                let mut store =
                    SqliteHistoryStore::open_with_backup_roots(&self.db_path, &self.backup_roots)?;
                store.original_app.clone_from(&self.original_app);
                Ok(Some(Box::new(store)))
            }
        }
    }
}

/// The real event log: `SQLite` via `rusqlite`, plus byte backups on disk
/// under `<db_path's directory>/backups/<event-id>/`.
pub struct SqliteHistoryStore {
    conn: Connection,
    /// `db_path`'s parent directory; `backup_dir` values (e.g.
    /// `backups/<event-id>`) are relative to this.
    root: PathBuf,
    backups_root: PathBuf,
    fs: Arc<dyn ScopeFs>,
    backup_roots: Vec<PathBuf>,
    original_app: Option<PathBuf>,
    // An original backup is readable for this restore. Retention owns only backup_roots.
    original_backup: Option<(PathBuf, crate::DataFolderGuard)>,
    _folder_guard: Option<crate::DataFolderGuard>,
    original_activity: Option<crate::DataFolderGuard>,
    original_only: bool,
    /// The command the rows recorded through this store belong to.
    command: Option<EventId>,
}

impl SqliteHistoryStore {
    fn open_read_only(
        db_path: &Path,
        folder_guard: crate::DataFolderGuard,
        legacy_roots: &[PathBuf],
    ) -> Result<Self, CoreError> {
        let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
        // A read-only reader of a WAL database creates `-wal` and `-shm`
        // and cannot remove them, so a read would change the data folder.
        // A read-write connection with `query_only` keeps SQLite's locking
        // against a writer and, as the last connection, removes both on
        // close. A `-wal` that was already there holds changes of a writer
        // that is still open or was killed: closing must not checkpoint it
        // into the database. An empty `-wal` holds no changes: another
        // reader made it, and the last one to close removes it. Without
        // write access, read read-only.
        let mut wal = db_path.as_os_str().to_os_string();
        wal.push("-wal");
        let keep_wal = fs::symlink_metadata(&wal).is_ok_and(|meta| meta.len() > 0);
        let conn = Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )
        .and_then(|conn| conn.pragma_update(None, "query_only", true).map(|()| conn))
        .and_then(|conn| {
            if keep_wal {
                conn.set_db_config(
                    rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                    true,
                )?;
            }
            Ok(conn)
        })
        .or_else(|_| {
            Connection::open_with_flags(
                db_path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
            )
        })
        .map_err(sql_err)?;
        Ok(Self {
            conn,
            root: parent.to_path_buf(),
            backups_root: parent.join("backups"),
            fs: Arc::new(crate::RealFs::new()),
            backup_roots: std::iter::once(parent.join("backups"))
                .chain(legacy_roots.iter().cloned())
                .collect(),
            original_app: None,
            original_backup: None,
            original_activity: None,
            original_only: false,
            command: None,
            _folder_guard: Some(folder_guard),
        })
    }

    fn attach_read_only(
        &self,
        path: &Path,
        sql: &str,
    ) -> Result<crate::DataFolderGuard, CoreError> {
        let guard = crate::guard_read_data_folder(path.parent().unwrap_or(Path::new(".")))
            .map_err(|e| CoreError::new(ErrorCode::Io, e))?;
        let mut uri = url::Url::from_file_path(path)
            .map_err(|()| CoreError::new(ErrorCode::Io, "history path must be absolute"))?;
        uri.set_query(Some("mode=ro"));
        self.conn.execute(sql, [uri.as_str()]).map_err(sql_err)?;
        Ok(guard)
    }

    fn attach_original_activity(&mut self, path: &Path) -> Result<(), CoreError> {
        self.original_activity =
            Some(self.attach_read_only(path, "ATTACH DATABASE ?1 AS original")?);
        Ok(())
    }

    /// Apply each database's time index and page limit before combining results.
    fn list_original_and_shared(&self, filter: &EventFilter) -> rusqlite::Result<Vec<EventRecord>> {
        let cursor = if let Some(after) = &filter.after {
            let key = |schema: &str| {
                self.conn
                    .query_row(
                        &format!("SELECT ts, rowid FROM {schema}.events WHERE id=?1"),
                        [&after.0],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                    )
                    .optional()
            };
            if let Some((ts, id)) = key("main")? {
                Some((ts, !self.original_only, id))
            } else if self.original_only {
                return Ok(Vec::new());
            } else if let Some((ts, id)) = key("original")? {
                Some((ts, false, id))
            } else {
                return Ok(Vec::new());
            }
        } else {
            None
        };
        let mut rows = Vec::new();
        let mut shared_cutoff: Option<String> = None;
        let sources: &[(&str, bool)] = if self.original_only {
            &[("main", false)]
        } else {
            &[("main", true), ("original", false)]
        };
        for &(schema, shared) in sources {
            // Early desktop versions indexed (skill, ts) alone. Seek to each skill
            // and take its newest candidates before applying the global page limit.
            let per_skill = filter.skill.is_none() && self.conn.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_schema WHERE name='idx_events_skill')
                    AND NOT EXISTS(SELECT 1 FROM {schema}.sqlite_schema WHERE name='idx_events_ts')"), [], |r| r.get::<_,bool>(0))?;
            let mut sql = if per_skill {
                format!("WITH RECURSIVE names(skill) AS (
                    SELECT min(skill) FROM {schema}.events UNION ALL
                    SELECT (SELECT min(skill) FROM {schema}.events WHERE skill>names.skill)
                    FROM names WHERE skill IS NOT NULL)
                    SELECT page.rowid AS position, page.* FROM names CROSS JOIN {schema}.events page
                    WHERE page.rowid IN (SELECT e.rowid FROM {schema}.events e WHERE e.skill=names.skill")
            } else {
                format!("SELECT e.rowid AS position, e.* FROM {schema}.events e WHERE 1")
            };
            let mut args = Vec::<rusqlite::types::Value>::new();
            if !shared && !self.original_only {
                sql.push_str(" AND NOT EXISTS(SELECT 1 FROM main.events s WHERE s.id=e.id)");
                // Shared rows come first on a tie, so older original rows cannot enter a full shared page.
                if let Some(ts) = shared_cutoff.take() {
                    sql.push_str(" AND e.ts>?");
                    args.push(ts.into());
                }
            }
            if filter.changes_only {
                sql.push_str(" AND ");
                sql.push_str(CHANGED_SOMETHING);
            }
            if let Some(skill) = &filter.skill {
                sql.push_str(" AND e.skill=?");
                args.push(skill.0.clone().into());
            }
            if let Some((ts, cursor_shared, rowid)) = &cursor {
                args.push(ts.clone().into());
                if shared == *cursor_shared {
                    sql.push_str(" AND (e.ts,e.rowid)<(?,?)");
                    args.push((*rowid).into());
                } else if shared {
                    sql.push_str(" AND e.ts<?");
                } else {
                    sql.push_str(" AND e.ts<=?");
                }
            }
            sql.push_str(" ORDER BY e.ts DESC, e.rowid DESC LIMIT ?");
            args.push(i64::from(filter.limit).into());
            if per_skill {
                sql.push_str(") ORDER BY page.ts DESC, page.rowid DESC LIMIT ?");
                args.push(i64::from(filter.limit).into());
            }
            let mut stmt = self.conn.prepare(&sql)?;
            let page = stmt.query_map(rusqlite::params_from_iter(args), |r| {
                Ok((
                    (
                        r.get::<_, String>("ts")?,
                        shared,
                        r.get::<_, i64>("position")?,
                    ),
                    if shared {
                        row_from(r)?
                    } else {
                        original_row(r)?
                    },
                ))
            })?;
            for row in page {
                rows.push(row?);
            }
            if shared && rows.len() == filter.limit as usize {
                shared_cutoff = rows.last().map(|((ts, _, _), _)| ts.clone());
            }
        }
        rows.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        Ok(rows
            .into_iter()
            .take(filter.limit as usize)
            .map(|(_, row)| row)
            .collect())
    }

    #[cfg(test)]
    fn open(db_path: &Path) -> Result<Self, CoreError> {
        Self::open_with_backup_roots(db_path, &[])
    }

    fn open_with_backup_roots(db_path: &Path, legacy_roots: &[PathBuf]) -> Result<Self, CoreError> {
        let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
        let GuardedHistoryConnection {
            conn,
            guard: folder_guard,
        } = GuardedHistoryConnection::open(db_path, None)?;
        Ok(SqliteHistoryStore {
            conn,
            root: parent.to_path_buf(),
            backups_root: parent.join("backups"),
            fs: Arc::new(crate::RealFs::new()),
            backup_roots: std::iter::once(parent.join("backups"))
                .chain(legacy_roots.iter().cloned())
                .collect(),
            original_app: None,
            original_backup: None,
            original_activity: None,
            original_only: false,
            command: None,
            _folder_guard: Some(folder_guard),
        })
    }

    fn backup_dir_for(&self, id: &EventId) -> PathBuf {
        self.backups_root.join(&id.0)
    }

    /// Merges `patch`'s top-level keys into the JSON object stored in
    /// `column` for event `id`. A missing or non-object value is left as-is.
    fn patch_json_column(
        &mut self,
        column: JsonColumn,
        id: &EventId,
        patch: &serde_json::Value,
    ) -> Result<(), CoreError> {
        let Some(patch_obj) = patch.as_object() else {
            return Ok(());
        };
        let (select, update) = match column {
            JsonColumn::Payload => (
                "SELECT payload FROM events WHERE id = ?1",
                "UPDATE events SET payload = ?1 WHERE id = ?2",
            ),
            JsonColumn::Inverse => (
                "SELECT inverse FROM events WHERE id = ?1",
                "UPDATE events SET inverse = ?1 WHERE id = ?2",
            ),
        };
        let transaction = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql_err)?;
        let stored: Option<String> = transaction
            .query_row(select, params![id.0], |row| row.get(0))
            .map_err(sql_err)?;
        let Some(stored) = stored else {
            return Ok(());
        };
        let mut value: serde_json::Value =
            serde_json::from_str(&stored).unwrap_or(serde_json::Value::Null);
        let Some(obj) = value.as_object_mut() else {
            return Ok(());
        };
        for (key, patch_value) in patch_obj {
            obj.insert(key.clone(), patch_value.clone());
        }
        let updated = serde_json::to_string(&value).map_err(json_err)?;
        transaction
            .execute(update, params![updated, id.0])
            .map_err(sql_err)?;
        transaction.commit().map_err(sql_err)
    }
    fn managed_backup_dir(&self, id: &EventId, backup_dir: &str) -> Result<PathBuf, CoreError> {
        let mut components = Path::new(&id.0).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
        {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "backup ID must name one folder",
            ));
        }
        let requested = Path::new(backup_dir);
        let relative = PathBuf::from("backups").join(&id.0);
        let directory = if requested == relative {
            let mut found = None;
            for root in &self.backup_roots {
                let candidate = root.join(&id.0);
                match fs::symlink_metadata(&candidate) {
                    Ok(_) => {
                        found = Some(candidate);
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(CoreError::io(candidate, error)),
                }
            }
            found.unwrap_or_else(|| self.backup_dir_for(id))
        } else if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            return Err(
                CoreError::new(ErrorCode::InvalidRequest, "invalid managed backup path")
                    .at(requested),
            );
        };
        let parent = directory.parent().ok_or_else(|| {
            CoreError::new(ErrorCode::InvalidRequest, "backup folder has no parent")
        })?;
        let canonical_parent =
            canonical_ancestor_path(parent).map_err(|error| CoreError::io(parent, error))?;
        let owned_parent = self
            .backup_roots
            .iter()
            .map(|root| canonical_ancestor_path(root).map_err(|error| CoreError::io(root, error)))
            .collect::<Result<Vec<_>, _>>()?;
        if !owned_parent.contains(&canonical_parent)
            || directory.file_name() != Some(std::ffi::OsStr::new(&id.0))
        {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "backup folder is outside the history store",
            )
            .at(directory));
        }
        Ok(directory)
    }

    fn backup_directory(&self, backup_dir: &str) -> Result<PathBuf, CoreError> {
        let id = Path::new(backup_dir)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| CoreError::new(ErrorCode::InvalidRequest, "invalid backup folder"))?;
        let directory = self.managed_backup_dir(&EventId(id.to_owned()), backup_dir)?;
        let directory = match (&self.original_app, &self.original_backup) {
            (Some(app), Some((relative, _))) if Path::new(backup_dir) == relative => {
                app.join(relative)
            }
            _ => directory,
        };
        let facts = self
            .fs
            .symlink_metadata(&directory)
            .map_err(|error| CoreError::io(&directory, error))?;
        if facts.kind != FileKind::Dir {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "a backup folder must be a directory",
            )
            .at(&directory));
        }
        Ok(directory)
    }

    fn backup_entry_path(&self, backup_dir: &str, relative: &str) -> Result<PathBuf, CoreError> {
        if relative.is_empty()
            || Path::new(relative)
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "a backup entry must stay inside its folder",
            ));
        }
        let directory = self.backup_directory(backup_dir)?;
        let root = Root::open(self.fs.as_ref(), directory)
            .map_err(|error| CoreError::new(ErrorCode::InvalidRequest, error.to_string()))?;
        root.confine(Path::new(relative))
            .map_err(|error| CoreError::new(ErrorCode::InvalidRequest, error.to_string()))
    }

    fn collect_expired_backups(&mut self, guard: &ExclusiveGuard) -> Result<(), CoreError> {
        let pending = {
            let mut statement = self
                .conn
                .prepare(
                    "SELECT event_id,backup_dir,target FROM expired_backups ORDER BY rowid ASC",
                )
                .map_err(sql_err)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        EventId(row.get(0)?),
                        row.get::<_, String>(1)?,
                        PathBuf::from(row.get::<_, String>(2)?),
                    ))
                })
                .map_err(sql_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
        };
        for (id, backup_dir, target) in pending {
            if !target_is_leased(guard, &target)? {
                continue;
            }
            let directory = self.managed_backup_dir(&id, &backup_dir)?;
            remove_backup_tree(self.fs.as_ref(), &directory)?;
            if let Some(parent) = directory.parent() {
                self.fs
                    .fsops_fsync_dir(parent)
                    .map_err(|error| CoreError::io(parent, error))?;
            }
            self.conn
                .execute(
                    "DELETE FROM expired_backups WHERE event_id=?1",
                    params![id.0],
                )
                .map_err(sql_err)?;
        }
        Ok(())
    }
}

fn target_is_leased(guard: &ExclusiveGuard, target: &Path) -> Result<bool, CoreError> {
    let canonical =
        canonical_ancestor_path(target).map_err(|error| CoreError::io(target, error))?;
    Ok(guard
        .keys()
        .iter()
        .any(|key| canonical.starts_with(&key.canonical_root)))
}

fn remove_backup_tree(fs: &dyn ScopeFs, path: &Path) -> Result<(), CoreError> {
    let facts = match fs.symlink_metadata(path) {
        Ok(facts) => facts,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(CoreError::io(path, error)),
    };
    if facts.kind == FileKind::Dir {
        let mut entries = fs
            .read_dir(path)
            .map_err(|error| CoreError::io(path, error))?;
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        for entry in entries {
            remove_backup_tree(fs, &path.join(entry.name))?;
        }
        fs.fsops_remove_dir(path)
            .map_err(|error| CoreError::io(path, error))
    } else {
        fs.fsops_remove_file(path)
            .map_err(|error| CoreError::io(path, error))
    }
}

fn canonical_ancestor_path(path: &Path) -> std::io::Result<PathBuf> {
    let mut ancestor = path;
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(ancestor) {
            Ok(mut canonical) => {
                for component in missing.iter().rev() {
                    canonical.push(component);
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let leaf = ancestor.file_name().ok_or(error)?;
                missing.push(leaf);
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| std::io::Error::other("path has no existing parent"))?;
            }
            Err(error) => return Err(error),
        }
    }
}

#[derive(Clone, Copy)]
enum JsonColumn {
    Payload,
    Inverse,
}

/// Adds `post_fingerprint` to an event's `inverse` JSON, inside the same
/// transaction as the status change so a crash never leaves a `done` row
/// whose inverse lacks it.
fn set_post_fingerprint(
    conn: &rusqlite::Connection,
    id: &EventId,
    fingerprint: &Fingerprint,
) -> Result<(), CoreError> {
    let inverse_str: Option<String> = conn
        .query_row(
            "SELECT inverse FROM events WHERE id = ?1",
            params![id.0],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?
        .flatten();
    let Some(inverse_str) = inverse_str else {
        return Ok(());
    };
    let mut value: serde_json::Value =
        serde_json::from_str(&inverse_str).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "post_fingerprint".to_string(),
            serde_json::Value::String(fingerprint.bare_hex().to_string()),
        );
        let updated = serde_json::to_string(&value).map_err(json_err)?;
        conn.execute(
            "UPDATE events SET inverse = ?1 WHERE id = ?2",
            params![updated, id.0],
        )
        .map_err(sql_err)?;
    }
    Ok(())
}

fn settle_event_status(
    conn: &rusqlite::Connection,
    id: &EventId,
    to: EventStatus,
) -> Result<EventStatus, CoreError> {
    let current: Option<String> = conn
        .query_row(
            "SELECT status FROM events WHERE id = ?1",
            params![id.0],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    let Some(current) = current else {
        return Err(CoreError::new(
            ErrorCode::Internal,
            format!(
                "Activity event {} disappeared before it could be finished",
                id.0
            ),
        ));
    };
    let current = EventStatus::parse(&current).ok_or_else(|| {
        CoreError::new(
            ErrorCode::Io,
            format!("event {} has unknown status {current}", id.0),
        )
    })?;
    let status = current.settle(to)?;
    conn.execute(
        "UPDATE events SET status = ?1 WHERE id = ?2",
        params![status.as_str(), id.0],
    )
    .map_err(sql_err)?;
    Ok(status)
}

thread_local! {
    static FAIL_CONVERTED_SKILL_OFF: Cell<bool> = const { Cell::new(false) };
}

/// Makes the next converted-skill off-mark write fail, then clears itself.
/// For tests that check the write stays in the same commit as finishing Undo.
#[doc(hidden)]
pub struct FailConvertedSkillOff {
    previous: bool,
}

impl Drop for FailConvertedSkillOff {
    fn drop(&mut self) {
        FAIL_CONVERTED_SKILL_OFF.with(|slot| slot.set(self.previous));
    }
}

#[doc(hidden)]
pub fn fail_next_converted_skill_off() -> FailConvertedSkillOff {
    FailConvertedSkillOff {
        previous: FAIL_CONVERTED_SKILL_OFF.with(|slot| slot.replace(true)),
    }
}

fn set_converted_skill_off_sql(
    conn: &rusqlite::Connection,
    root: &Path,
    skill: &str,
    off: bool,
) -> Result<(), CoreError> {
    if FAIL_CONVERTED_SKILL_OFF.with(|slot| slot.replace(false)) {
        return Err(CoreError::new(
            ErrorCode::Internal,
            "injected converted-skill off-mark failure",
        ));
    }
    let sql = if off {
        "INSERT OR IGNORE INTO materialized_disabled (root_path, skill) VALUES (?1, ?2)"
    } else {
        "DELETE FROM materialized_disabled WHERE root_path = ?1 AND skill = ?2"
    };
    conn.execute(sql, params![root.to_string_lossy(), skill])
        .map_err(sql_err)?;
    Ok(())
}

fn retain_finished_target(
    store: &mut SqliteHistoryStore,
    guard: &ExclusiveGuard,
    id: &EventId,
    status: EventStatus,
) {
    if status == EventStatus::Done {
        if let Err(error) = store.retain_backups(
            guard,
            Utc::now(),
            BackupRetentionScope::TargetOf(id.clone()),
        ) {
            eprintln!("[backup_retention] cleanup deferred: {error}");
        }
    }
}

const DOCTOR_RETENTION_SQL: &str =
    "SELECT rowid, ts, payload, inverse FROM events WHERE rowid > ?1 ORDER BY rowid LIMIT 256";
const DOCTOR_PENDING_SQL: &str = "SELECT rowid, substr(id, 1, 256), substr(kind, 1, 256) FROM events WHERE rowid > ?1 AND status IN ('pending', 'interrupted') ORDER BY rowid LIMIT 256";

impl HistoryStore for SqliteHistoryStore {
    fn doctor_pending(&self, after: i64) -> Result<Vec<(i64, String, String)>, CoreError> {
        let mut stmt = self.conn.prepare(DOCTOR_PENDING_SQL).map_err(sql_err)?;
        let rows = stmt
            .query_map([after], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    }
    fn doctor_retention(
        &self,
        after: i64,
    ) -> Result<Vec<skill_studio_core::ports::DoctorHistoryRow>, CoreError> {
        let mut stmt = self.conn.prepare(DOCTOR_RETENTION_SQL).map_err(sql_err)?;
        let rows = stmt
            .query_map([after], |row| {
                let ts: String = row.get(1)?;
                let payload: String = row.get(2)?;
                let inverse: Option<String> = row.get(3)?;
                Ok((row.get(0)?, ts, payload, inverse))
            })
            .map_err(sql_err)?;
        rows.map(|row| {
            let (rowid, ts, payload, inverse) = row.map_err(sql_err)?;
            Ok(skill_studio_core::ports::DoctorHistoryRow {
                rowid,
                ts: DateTime::parse_from_rfc3339(&ts)
                    .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?
                    .with_timezone(&Utc),
                payload: serde_json::from_str(&payload).map_err(json_err)?,
                inverse: inverse
                    .map(|s| serde_json::from_str(&s))
                    .transpose()
                    .map_err(json_err)?,
            })
        })
        .collect()
    }

    fn list(&self, filter: &EventFilter) -> Result<Vec<EventRecord>, CoreError> {
        if self.original_only {
            return self.list_original_and_shared(filter).map_err(sql_err);
        }
        if self.original_activity.is_some() {
            match self.list_original_and_shared(filter) {
                Ok(rows) => return Ok(rows),
                Err(error) if self.original_app.is_some() => {
                    return Err(CoreError::new(
                        ErrorCode::Io,
                        format!("Cannot determine the latest Activity change: {error}"),
                    ));
                }
                Err(_) => {}
            }
        }
        let mut clauses = Vec::new();
        if filter.skill.is_some() {
            clauses.push("skill = ?");
        }
        if filter.changes_only {
            clauses.push(CHANGED_SOMETHING);
        }
        if filter.after.is_some() {
            clauses.push("(ts, rowid) < (SELECT ts, rowid FROM events WHERE id = ?)");
        }
        let mut sql = String::from("SELECT * FROM events");
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        // `ts DESC` first, `rowid DESC` only as a tiebreaker: legacy rows the
        // desktop's `EventStore::import_legacy_events` imports get appended
        // at the end of the table (highest `rowid`) regardless of their
        // original `ts`, so `rowid` alone would sort an old imported row
        // above events written just now. The `after` cursor uses the same
        // `(ts, rowid)` key, or a page boundary would skip imported rows.
        sql.push_str(" ORDER BY ts DESC, rowid DESC LIMIT ?");

        let mut owned_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(skill) = &filter.skill {
            owned_params.push(Box::new(skill.0.clone()));
        }
        if let Some(after) = &filter.after {
            owned_params.push(Box::new(after.0.clone()));
        }
        owned_params.push(Box::new(i64::from(filter.limit)));
        let bound: Vec<&dyn rusqlite::ToSql> = owned_params
            .iter()
            .map(std::convert::AsRef::as_ref)
            .collect();

        let mut stmt = self.conn.prepare(&sql).map_err(sql_err)?;
        let rows = stmt
            .query_map(bound.as_slice(), row_from)
            .map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    }

    fn group(&self, group: RowGroup, id: &EventId) -> Result<Vec<EventRecord>, CoreError> {
        // The old desktop store never recorded a group.
        if self.original_only {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT * FROM events WHERE id > ?1 AND json_valid(payload)
                 AND json_extract(payload, '$.' || ?2) = ?1 ORDER BY ts DESC, rowid DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([id.0.as_str(), group.key()], row_from)
            .map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    }

    fn get(&self, id: &EventId) -> Result<Option<EventRecord>, CoreError> {
        let shared = self
            .conn
            .query_row(
                "SELECT * FROM events WHERE id=?1",
                [&id.0],
                if self.original_only {
                    original_row
                } else {
                    row_from
                },
            )
            .optional()
            .map_err(sql_err)?;
        if shared.is_some() {
            return Ok(shared);
        }
        if self.original_activity.is_some() {
            return Ok(self
                .conn
                .query_row(
                    "SELECT * FROM original.events WHERE id=?1",
                    [&id.0],
                    original_row,
                )
                .optional()
                .unwrap_or(None));
        }
        // Mutation sessions use the shared database. An ID visible only in
        // pre-import Activity must never select an older shared operation.
        if let Some(dir) = &self.original_app {
            let db = dir.join("events.sqlite3");
            if db.is_file()
                && Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .and_then(|db| {
                        db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM events WHERE id=?1)",
                            [&id.0],
                            |r| r.get::<_, bool>(0),
                        )
                    })
                    .unwrap_or(false)
            {
                return Err(CoreError::new(
                    ErrorCode::Unsupported,
                    "Open Skill Studio to import this desktop Activity before undoing it.",
                ));
            }
        }
        Ok(None)
    }

    fn backup_paths(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        paths: &[PathBuf],
    ) -> Result<BackupManifest, CoreError> {
        let mut total: u64 = 0;
        let mut largest = (0, Path::new(""));
        for path in paths {
            let size = backup_size(self.fs.as_ref(), path).map_err(|e| CoreError::io(path, e))?;
            total = total.saturating_add(size);
            if size > largest.0 {
                largest = (size, path);
            }
        }
        if total > MAX_BACKUP_BYTES {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "Backup exceeds the 64 MiB limit. The largest item is {}. Nothing changed.",
                    largest.1.display()
                ),
            ));
        }
        self.managed_backup_dir(id, &format!("backups/{}", id.0))?;
        ensure_backup_directory(self.fs.as_ref(), &self.backups_root)
            .map_err(|error| CoreError::io(&self.backups_root, error))?;
        let root = Root::open(self.fs.as_ref(), self.backups_root.clone())
            .map_err(|error| CoreError::new(ErrorCode::InvalidRequest, error.to_string()))?;
        let dir = root
            .confine(Path::new(&id.0))
            .map_err(|error| CoreError::io(&self.backups_root, std::io::Error::other(error)))?;
        let writer = root.writer();
        create_backup_folder(writer, &dir).map_err(|error| CoreError::io(&dir, error))?;
        // A copy keeps its file's own mode, and the original can be readable to
        // all behind a private folder. Agent configs can hold tokens.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|error| CoreError::io(&dir, error))?;

        // Every path gets a core `BackupEntry`, present or not: `fingerprint`
        // is `None` exactly when the original was absent at backup time,
        // which a later drift check reads as "this must still be absent"
        // rather than as a hash mismatch. The on-disk `manifest.json` mirrors
        // this with the desktop's literal `"absent"` string - see
        // `DesktopBackupManifest` - so a restore reads the real
        // desktop-compatible record either way.
        let mut entries = Vec::new();
        let mut on_disk = DesktopBackupManifest::default();
        for (i, path) in paths.iter().enumerate() {
            let key = path.to_string_lossy().into_owned();
            if fs::symlink_metadata(path).is_err() {
                on_disk.entries.insert(
                    key,
                    DesktopBackupEntry {
                        relative_path: String::new(),
                        fingerprint: "absent".to_string(),
                    },
                );
                entries.push(BackupEntry {
                    original: path.clone(),
                    relative: String::new(),
                    fingerprint: None,
                    is_dir: false,
                });
                continue;
            }
            let basename = path
                .file_name()
                .map_or_else(|| format!("path-{i}"), |n| n.to_string_lossy().into_owned());
            let relative_path = format!("{i}-{basename}");
            copy_recursive(writer, path, &dir.join(&relative_path))
                .map_err(|e| CoreError::io(path, e))?;
            let stored = dir.join(&relative_path);
            let is_dir = fs::symlink_metadata(&stored)
                .map_err(|e| CoreError::io(&stored, e))?
                .is_dir();
            let hex = hash_entry(&stored).map_err(|e| CoreError::io(&stored, e))?;
            on_disk.entries.insert(
                key,
                DesktopBackupEntry {
                    relative_path: relative_path.clone(),
                    fingerprint: hex.clone(),
                },
            );
            let fingerprint = Fingerprint::parse(&hex).map_err(|_| {
                CoreError::new(
                    ErrorCode::Internal,
                    "Activity could not fingerprint the backup entry",
                )
                .at(path)
            })?;
            entries.push(BackupEntry {
                original: path.clone(),
                relative: relative_path,
                fingerprint: Some(fingerprint),
                is_dir,
            });
        }

        let manifest_path = dir.join("manifest.json");
        let bytes = serde_json::to_vec_pretty(&on_disk).map_err(json_err)?;
        writer
            .fsops_write_out_new_file(&manifest_path, &bytes, None)
            .map_err(|error| CoreError::io(&manifest_path, error))?;
        writer
            .fsops_write_out_dir(&dir)
            .map_err(|error| CoreError::io(&dir, error))?;
        // The one full flush, which makes every write above durable. It must
        // stay after them and before anything refers to this backup: the row
        // below, the caller's event row and its first change to user files.
        // The whole backup is on the drive that holds `backups_root`, because
        // every folder in it was created here.
        writer
            .fsops_fsync_dir(&self.backups_root)
            .map_err(|error| CoreError::io(&self.backups_root, error))?;
        if let Some(target) = paths.first() {
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO backup_targets (event_id, target) VALUES (?1, ?2)",
                    params![id.0, target.to_string_lossy()],
                )
                .map_err(sql_err)?;
        }
        Ok(BackupManifest {
            event_id: id.clone(),
            backup_dir: format!("backups/{}", id.0),
            entries,
        })
    }

    fn set_command(&mut self, command: EventId) {
        self.command = Some(command);
    }

    fn record(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        draft: &EventDraft,
    ) -> Result<(), CoreError> {
        let ts = Utc::now().to_rfc3339();
        let mut payload = draft.payload.clone();
        if let (Some(command), Some(payload)) = (&self.command, payload.as_object_mut()) {
            payload.insert(RowGroup::Command.key().to_owned(), command.0.clone().into());
        }
        let payload_json = serde_json::to_string(&payload).map_err(json_err)?;
        let inverse_json = draft
            .inverse
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(json_err)?;
        let project_path = draft
            .project_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        self.conn
            .execute(
                "INSERT INTO events
                    (id, ts, kind, skill, harness, scope, project_path, payload, inverse, backup_dir, status, reverted_by, restorable)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', NULL, 1)",
                params![
                    id.0,
                    ts,
                    draft.kind.as_str(),
                    draft.skill.0,
                    draft.harness.as_ref().map(skill_studio_core::identity::AgentId::as_str),
                    draft.scope,
                    project_path,
                    payload_json,
                    inverse_json,
                    draft.backup_dir,
                ],
            )
            .map_err(sql_err)?;
        Ok(())
    }

    fn forget_pending(&mut self, _guard: &ExclusiveGuard, id: &EventId) -> Result<(), CoreError> {
        let deleted = self
            .conn
            .execute(
                "DELETE FROM events WHERE id = ?1 AND status = 'pending'",
                params![id.0],
            )
            .map_err(sql_err)?;
        if deleted != 1 {
            return Err(CoreError::new(
                ErrorCode::Internal,
                "Activity could not drop a row that is not still pending",
            ));
        }
        Ok(())
    }

    fn finish(
        &mut self,
        guard: &ExclusiveGuard,
        id: &EventId,
        status: EventStatus,
        post_fingerprint: Option<Fingerprint>,
    ) -> Result<(), CoreError> {
        let tx = self.conn.transaction().map_err(sql_err)?;
        let status = settle_event_status(&tx, id, status)?;
        if let Some(fingerprint) = post_fingerprint {
            set_post_fingerprint(&tx, id, &fingerprint)?;
        }
        tx.commit().map_err(sql_err)?;
        retain_finished_target(self, guard, id, status);
        Ok(())
    }

    fn finish_conversion_undo(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        conversion: &EventId,
        root: &Path,
        before_commit: &dyn Fn() -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let tx = self.conn.transaction().map_err(sql_err)?;
        let removed = tx
            .execute(
                "DELETE FROM materialized_roots WHERE root_path = ?1 AND created_by = ?2
               AND NOT EXISTS (SELECT 1 FROM materialized_disabled WHERE root_path = ?1)",
                params![root.to_string_lossy(), conversion.0],
            )
            .map_err(sql_err)?;
        if removed != 1 {
            return Err(
                CoreError::restore_conflict("The converted folder settings changed.").at(root),
            );
        }
        settle_event_status(&tx, id, EventStatus::Done)?;
        before_commit()?;
        tx.commit().map_err(sql_err)
    }

    fn finish_setting_converted_skill_off(
        &mut self,
        guard: &ExclusiveGuard,
        id: &EventId,
        root: &Path,
        skill: &str,
        off: bool,
        before_commit: &dyn Fn() -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let tx = self.conn.transaction().map_err(sql_err)?;
        let status = settle_event_status(&tx, id, EventStatus::Done)?;
        set_converted_skill_off_sql(&tx, root, skill, off)?;
        before_commit()?;
        tx.commit().map_err(sql_err)?;
        retain_finished_target(self, guard, id, status);
        Ok(())
    }

    fn retain_backups(
        &mut self,
        guard: &ExclusiveGuard,
        now: DateTime<Utc>,
        scope: BackupRetentionScope,
    ) -> Result<(), CoreError> {
        let entries = {
            let mut statement = self.conn.prepare(
                "SELECT e.id,e.ts,e.kind,e.skill,NULL AS harness,e.scope,e.project_path,e.payload,e.inverse,e.backup_dir,e.status,e.reverted_by,e.restorable,t.target AS backup_target \
                 FROM events e LEFT JOIN backup_targets t ON t.event_id=e.id \
                 ORDER BY e.ts DESC,e.rowid DESC"
            ).map_err(sql_err)?;
            let rows = statement
                .query_map([], |row| {
                    Ok(BackupRetentionEntry {
                        event: row_from(row)?,
                        target: row
                            .get::<_, Option<String>>("backup_target")?
                            .map(PathBuf::from),
                    })
                })
                .map_err(sql_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
        };
        for id in expired_event_backups(&entries, now, &scope) {
            let Some(entry) = entries.iter().find(|entry| entry.event.id == id) else {
                continue;
            };
            let Some(target) = entry.target() else {
                continue;
            };
            if !target_is_leased(guard, &target)? {
                continue;
            }
            let Some(backup_dir) = entry.event.backup_dir.as_deref() else {
                continue;
            };
            let managed = self.managed_backup_dir(&id, backup_dir)?;
            match fs::symlink_metadata(&managed) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(CoreError::io(&managed, error)),
            }
            let transaction = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            let stored: String = transaction
                .query_row(
                    "SELECT payload FROM events WHERE id=?1",
                    params![id.0],
                    |row| row.get(0),
                )
                .map_err(sql_err)?;
            let mut payload: serde_json::Value = serde_json::from_str(&stored).map_err(json_err)?;
            if !payload.is_object() {
                payload = serde_json::json!({"original_payload": payload});
            }
            payload[BACKUP_EXPIRED_PAYLOAD_KEY] = serde_json::Value::Bool(true);
            let changed = transaction.execute(
                "UPDATE events SET backup_dir=NULL,restorable=0,payload=?1 WHERE id=?2 AND backup_dir=?3 AND status IN ('done','failed')",
                params![serde_json::to_string(&payload).map_err(json_err)?,id.0,backup_dir],
            ).map_err(sql_err)?;
            if changed > 0 {
                transaction.execute("INSERT OR REPLACE INTO expired_backups (event_id,backup_dir,target) VALUES (?1,?2,?3)",params![id.0,managed.to_string_lossy(),target.to_string_lossy()]).map_err(sql_err)?;
            }
            transaction.commit().map_err(sql_err)?;
            self.fs
                .fsops_fsync_dir(&self.root)
                .map_err(|error| CoreError::io(&self.root, error))?;
        }
        self.collect_expired_backups(guard)
    }

    fn patch_payload(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        patch: serde_json::Value,
    ) -> Result<(), CoreError> {
        self.patch_json_column(JsonColumn::Payload, id, &patch)
    }

    fn patch_inverse(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        patch: serde_json::Value,
    ) -> Result<(), CoreError> {
        self.patch_json_column(JsonColumn::Inverse, id, &patch)
    }

    fn interrupted_of_kinds(
        &self,
        kinds: &[skill_studio_core::events::EventKind],
    ) -> Result<Vec<EventRecord>, CoreError> {
        // One pass over the table for every kind; these rows are rare.
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM events WHERE status = 'interrupted' ORDER BY rowid ASC")
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], row_from)
            .map_err(sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_err)?;
        Ok(rows
            .into_iter()
            .filter(|row| row.kind().is_some_and(|kind| kinds.contains(&kind)))
            .collect())
    }

    fn active_of_kind(
        &self,
        kind: skill_studio_core::events::EventKind,
    ) -> Result<Vec<EventRecord>, CoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT * FROM events WHERE kind = ?1 AND reverted_by IS NULL
                   AND status IN ('pending', 'done', 'interrupted') ORDER BY rowid DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([kind.as_str()], row_from)
            .map_err(sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_err)?;
        Ok(rows)
    }

    fn converted_root(
        &self,
        root: &Path,
    ) -> Result<Option<skill_studio_core::ports::ConvertedRoot>, CoreError> {
        self.conn
            .query_row(
                "SELECT harness, shared_root, created_by FROM materialized_roots WHERE root_path = ?1",
                params![root.to_string_lossy()],
                |row| {
                    Ok(skill_studio_core::ports::ConvertedRoot {
                        root: root.to_path_buf(),
                        harness: saved_agent(row, 0)?,
                        shared_root: PathBuf::from(row.get::<_, String>(1)?),
                        created_by: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(sql_err)
    }

    fn converted_roots(&self) -> Result<Vec<skill_studio_core::ports::ConvertedRoot>, CoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT root_path, harness, shared_root, created_by FROM materialized_roots
                 ORDER BY root_path",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(skill_studio_core::ports::ConvertedRoot {
                    root: PathBuf::from(row.get::<_, String>(0)?),
                    harness: saved_agent(row, 1)?,
                    shared_root: PathBuf::from(row.get::<_, String>(2)?),
                    created_by: row.get(3)?,
                })
            })
            .map_err(sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_err)?;
        Ok(rows)
    }

    fn register_converted_root(
        &mut self,
        _guard: &ExclusiveGuard,
        record: &skill_studio_core::ports::ConvertedRoot,
    ) -> Result<(), CoreError> {
        self.conn
            .execute(
                "INSERT INTO materialized_roots (root_path, harness, shared_root, created_by)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(root_path) DO UPDATE SET harness = excluded.harness,
                    shared_root = excluded.shared_root, created_by = excluded.created_by",
                params![
                    record.root.to_string_lossy(),
                    record.harness,
                    record.shared_root.to_string_lossy(),
                    record.created_by,
                ],
            )
            .map_err(sql_err)?;
        Ok(())
    }

    fn unregister_converted_root(
        &mut self,
        _guard: &ExclusiveGuard,
        root: &Path,
    ) -> Result<(), CoreError> {
        let tx = self.conn.transaction().map_err(sql_err)?;
        tx.execute(
            "DELETE FROM materialized_disabled WHERE root_path = ?1",
            params![root.to_string_lossy()],
        )
        .map_err(sql_err)?;
        tx.execute(
            "DELETE FROM materialized_roots WHERE root_path = ?1",
            params![root.to_string_lossy()],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)
    }

    fn set_converted_skill_off(
        &mut self,
        _guard: &ExclusiveGuard,
        root: &Path,
        skill: &str,
        off: bool,
    ) -> Result<(), CoreError> {
        set_converted_skill_off_sql(&self.conn, root, skill, off)
    }

    fn converted_skills_off(&self, root: &Path) -> Result<Vec<String>, CoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT skill FROM materialized_disabled WHERE root_path = ?1 ORDER BY skill")
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![root.to_string_lossy()], |row| row.get(0))
            .map_err(sql_err)?
            .collect::<Result<Vec<String>, _>>()
            .map_err(sql_err)?;
        Ok(rows)
    }

    fn claim_revert(
        &mut self,
        _guard: &ExclusiveGuard,
        target: &EventId,
        by: &EventId,
    ) -> Result<bool, CoreError> {
        let changed = self
            .conn
            .execute(
                "UPDATE events SET reverted_by = ?1 WHERE id = ?2 AND reverted_by IS NULL",
                params![by.0, target.0],
            )
            .map_err(sql_err)?;
        Ok(changed > 0)
    }

    fn release_revert(
        &mut self,
        _guard: &ExclusiveGuard,
        target: &EventId,
        restore: &EventId,
    ) -> Result<bool, CoreError> {
        let changed = self
            .conn
            .execute(
                "UPDATE events SET reverted_by = NULL WHERE id = ?1 AND reverted_by = ?2",
                params![target.0, restore.0],
            )
            .map_err(sql_err)?;
        Ok(changed > 0)
    }

    fn pending(&self) -> Result<Vec<EventRecord>, CoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM events WHERE status = 'pending' ORDER BY rowid ASC")
            .map_err(sql_err)?;
        let rows = stmt.query_map([], row_from).map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    }

    fn held_restore_claims(&self) -> Result<Vec<HeldRestoreClaim>, CoreError> {
        let mut stmt = self
            .conn
            .prepare(
                // Reads `idx_events_reverted_by`, so it visits only marked
                // rows. An `ORDER BY t.rowid` would make SQLite scan the
                // whole table instead.
                "SELECT t.reverted_by, t.id, t.kind FROM events t \
                 LEFT JOIN events r ON r.id = t.reverted_by \
                 WHERE t.reverted_by IS NOT NULL \
                   AND (r.id IS NULL OR (r.kind = 'restore' AND r.status <> 'done'))",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(HeldRestoreClaim {
                    restore: EventId(row.get(0)?),
                    target: EventId(row.get(1)?),
                    target_kind: row.get(2)?,
                })
            })
            .map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    }

    fn bind_original_backup(&mut self, event: &EventRecord) -> Result<bool, CoreError> {
        let (Some(app), Some(stored)) = (&self.original_app, event.backup_dir.as_deref()) else {
            return Ok(false);
        };
        let relative = Path::new("backups").join(&event.id.0);
        if Path::new(stored) != relative {
            return Ok(false);
        }
        let shared = self.managed_backup_dir(&event.id, stored)?;
        match fs::symlink_metadata(&shared) {
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(CoreError::io(shared, error)),
        }
        let original = app.join(&relative);
        match fs::symlink_metadata(&original) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(CoreError::io(original, error)),
        }
        let guard = crate::data_folder_version::guard_read_data_folder(app)
            .map_err(|message| CoreError::new(ErrorCode::Io, message).at(app))?;
        let backups = app.join("backups");
        match fs::symlink_metadata(&backups) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "The desktop backup root must be a directory",
                )
                .at(backups))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(CoreError::io(backups, error)),
        }
        self.original_backup = Some((relative, guard));
        Ok(true)
    }

    fn read_manifest(&self, backup_dir: &str) -> Result<BackupManifest, CoreError> {
        let dir = self.backup_directory(backup_dir)?;
        let manifest_path = dir.join("manifest.json");
        let facts = self
            .fs
            .symlink_metadata(&manifest_path)
            .map_err(|error| CoreError::io(&manifest_path, error))?;
        if facts.kind != FileKind::File {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "a backup manifest must be a regular file",
            )
            .at(&manifest_path));
        }
        let on_disk = read_manifest(&dir)?;
        let entries = on_disk
            .entries
            .into_iter()
            .map(|(original, entry)| {
                let fingerprint =
                    if entry.fingerprint == "absent" {
                        None
                    } else {
                        Some(Fingerprint::parse(&entry.fingerprint).unwrap_or_else(|_| {
                            Fingerprint::of_bytes(entry.fingerprint.as_bytes())
                        }))
                    };
                // Read from the copy itself, not stored in `manifest.json`
                // (see `BackupEntry::is_dir`'s own doc): an absent entry's
                // `relative_path` is empty and never resolves under `dir`,
                // so it falls through to `false` the same as any other
                // path `symlink_metadata` cannot see.
                let is_dir = if entry.relative_path.is_empty() {
                    false
                } else {
                    let path = self.backup_entry_path(backup_dir, &entry.relative_path)?;
                    self.fs
                        .symlink_metadata(&path)
                        .map_err(|error| CoreError::io(&path, error))?
                        .kind
                        == FileKind::Dir
                };
                Ok(BackupEntry {
                    original: PathBuf::from(original),
                    relative: entry.relative_path,
                    fingerprint,
                    is_dir,
                })
            })
            .collect::<Result<Vec<_>, CoreError>>()?;

        Ok(BackupManifest {
            // The event id is not recoverable from the manifest alone; the
            // caller already has it (it is the id that named `backup_dir`).
            event_id: EventId(String::new()),
            backup_dir: backup_dir.to_string(),
            entries,
        })
    }

    fn read_backup_bytes(&self, backup_dir: &str, relative: &str) -> Result<Vec<u8>, CoreError> {
        let path = self.backup_entry_path(backup_dir, relative)?;
        let facts = self
            .fs
            .symlink_metadata(&path)
            .map_err(|error| CoreError::io(&path, error))?;
        if facts.kind != FileKind::File {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                "a file backup must be a regular file",
            )
            .at(path));
        }
        self.fs
            .read_capped(&path, u64::MAX)
            .map_err(|error| CoreError::io(&path, error))
    }

    fn read_backup_files(
        &self,
        backup_dir: &str,
        relative: &str,
    ) -> Result<Vec<StageFile>, CoreError> {
        let root = self.backup_entry_path(backup_dir, relative)?;
        let facts = self
            .fs
            .symlink_metadata(&root)
            .map_err(|error| CoreError::io(&root, error))?;
        if facts.kind != FileKind::Dir {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                "a directory backup must be a directory",
            )
            .at(root));
        }
        let mut out = Vec::new();
        read_backup_files_into(&root, &root, &mut out)?;
        Ok(out)
    }

    fn backup_dates(&self, backup_dir: &str, relative: &str) -> Result<Vec<BackupDate>, CoreError> {
        let root = self.backup_entry_path(backup_dir, relative)?;
        let mut out = Vec::new();
        backup_dates_into(self.fs.as_ref(), &root, Path::new(""), &mut out)
            .map_err(|error| CoreError::io(&root, error))?;
        Ok(out)
    }
}

/// Recursion for [`SqliteHistoryStore::read_backup_files`]: walks `dir`
/// (under `root`) and appends every regular file with its path relative to
/// `root`, its bytes, and its permission bits (the backup is an `fs::copy`,
/// which keeps them). A symlink is read as its target, never followed.
fn read_backup_files_into(
    root: &Path,
    dir: &Path,
    out: &mut Vec<StageFile>,
) -> Result<(), CoreError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| CoreError::io(dir, e))?
        .collect::<Result<_, _>>()
        .map_err(|e| CoreError::io(dir, e))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| CoreError::io(&path, e))?;
        let file_type = meta.file_type();
        if file_type.is_dir() {
            read_backup_files_into(root, &path, out)?;
        } else if file_type.is_symlink() {
            let target = fs::read_link(&path).map_err(|e| CoreError::io(&path, e))?;
            out.push(StageFile {
                relative: path.strip_prefix(root).unwrap_or(&path).to_path_buf(),
                bytes: target.into_os_string().into_vec(),
                mode: Some(LINK_MODE),
            });
        } else {
            let bytes = fs::read(&path).map_err(|e| CoreError::io(&path, e))?;
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            out.push(StageFile {
                relative,
                bytes,
                mode: Some(meta.permissions().mode() & 0o777),
            });
        }
    }
    Ok(())
}

/// The dates of the backed-up folder at `root`/`relative` and of what is in
/// it, by path in `root`. Without a folder's permissions, a restore could open
/// a private folder to others, so an entry it cannot read is an error.
fn backup_dates_into(
    fs: &dyn ScopeFs,
    root: &Path,
    relative: &Path,
    out: &mut Vec<BackupDate>,
) -> std::io::Result<()> {
    let path = root.join(relative);
    let facts = fs.symlink_metadata(&path)?;
    if facts.kind == FileKind::Dir {
        for entry in fs.read_dir(&path)? {
            backup_dates_into(fs, root, &relative.join(&entry.name), out)?;
        }
    }
    if let FileKind::Dir | FileKind::File = facts.kind {
        out.push(BackupDate {
            relative: relative.to_path_buf(),
            dir_mode: facts.mode.filter(|_| facts.kind == FileKind::Dir),
            modified: facts.modified,
        });
    }
    Ok(())
}

/// On-disk `manifest.json` shape, byte-for-byte the desktop's
/// `event_store::BackupManifest`/`BackupEntry`
/// (`apps/desktop/src-tauri/src/skills/event_store.rs`): keyed by the
/// original absolute path as a lossy string, so a backup directory written
/// by either implementation reads back in the other. `fingerprint` is a
/// plain string here (not the core's typed `Fingerprint`) because the
/// desktop writes the literal `"absent"` for a path that did not exist,
/// which the typed form cannot hold.
#[derive(Debug, Default, Serialize, Deserialize)]
struct DesktopBackupManifest {
    entries: std::collections::BTreeMap<String, DesktopBackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DesktopBackupEntry {
    /// Path relative to the backup dir; empty when the original was absent.
    relative_path: String,
    fingerprint: String,
}

/// Reads and parses `<dir>/manifest.json`, in the desktop-compatible shape.
fn read_manifest(dir: &Path) -> Result<DesktopBackupManifest, CoreError> {
    let manifest_path = dir.join("manifest.json");
    let bytes = fs::read(&manifest_path).map_err(|e| CoreError::io(&manifest_path, e))?;
    serde_json::from_slice(&bytes).map_err(json_err)
}

fn original_row(row: &rusqlite::Row) -> rusqlite::Result<EventRecord> {
    let mut event = row_from(row)?;
    event.restorable = false;
    event.inverse = None;
    Ok(event)
}

fn row_from(row: &rusqlite::Row) -> rusqlite::Result<EventRecord> {
    let id: String = row.get("id")?;
    let ts: String = row.get("ts")?;
    let kind: String = row.get("kind")?;
    let skill: String = row.get("skill")?;
    let harness: Option<String> = row.get("harness")?;
    let scope: Option<String> = row.get("scope")?;
    let project_path: Option<String> = row.get("project_path")?;
    let payload_str: String = row.get("payload")?;
    let inverse_str: Option<String> = row.get("inverse")?;
    let backup_dir: Option<String> = match row.get("backup_dir") {
        Err(rusqlite::Error::InvalidColumnName(_)) => None,
        other => other?,
    };
    let status: String = row.get("status")?;
    let reverted_by: Option<String> = row.get("reverted_by")?;
    let restorable: bool = match row.get("restorable") {
        Err(rusqlite::Error::InvalidColumnName(_)) => true,
        other => other?,
    };

    let ts = DateTime::parse_from_rfc3339(&ts)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let status = EventStatus::parse(&status).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::<dyn std::error::Error + Send + Sync>::from(format!(
                "unknown event status `{status}`"
            )),
        )
    })?;
    let harness = harness
        .map(|h| AgentId::parse_harness(&h))
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::<dyn std::error::Error + Send + Sync>::from(e.to_string()),
            )
        })?;
    let payload = serde_json::from_str(&payload_str).unwrap_or(serde_json::Value::Null);
    let inverse = inverse_str.map(|s| serde_json::from_str(&s).unwrap_or(serde_json::Value::Null));

    Ok(EventRecord {
        id: EventId(id),
        ts,
        kind,
        skill: SkillName(skill),
        harness,
        scope,
        project_path: project_path.map(PathBuf::from),
        payload,
        inverse,
        backup_dir,
        status,
        reverted_by: reverted_by.map(EventId),
        restorable,
    })
}

/// The id of the agent that `column` names.
fn saved_agent(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<String> {
    let saved: String = row.get(column)?;
    Ok(AgentId::current(&saved).to_owned())
}

// Taken by value so both convert directly as `.map_err(sql_err)` /
// `.map_err(json_err)` function pointers at every call site instead of a
// closure that reborrows; that is the only reason the error isn't consumed.
#[allow(clippy::needless_pass_by_value)]
fn sql_err(e: rusqlite::Error) -> CoreError {
    CoreError::new(ErrorCode::Io, format!("sqlite error: {e}"))
}

#[allow(clippy::needless_pass_by_value)]
fn json_err(e: serde_json::Error) -> CoreError {
    CoreError::new(ErrorCode::Io, format!("json error: {e}"))
}

/// Test seam: re-files the event `id` in the `events.sqlite3` under `data_dir`
/// as an imported legacy row, with id `imported_id`, timestamp `ts`, and a
/// `rowid` above every existing row, the way the desktop's
/// `import_legacy_events` appends older events.
#[doc(hidden)]
pub fn reimport_event_as_legacy(
    data_dir: &Path,
    id: &EventId,
    imported_id: &str,
    ts: &str,
) -> rusqlite::Result<()> {
    let folder = data_dir.join(".history");
    let _guard =
        crate::lock_data_folders(&[&folder]).map_err(rusqlite::Error::InvalidParameterName)?;
    let db = Connection::open(folder.join("events.sqlite3"))?;
    db.execute(
        "INSERT INTO events
            (id, ts, kind, skill, harness, scope, project_path, payload, inverse, backup_dir, status, reverted_by, restorable)
         SELECT ?2, ?3, kind, skill, harness, scope, project_path, payload, inverse, backup_dir, status, reverted_by, restorable
         FROM events WHERE id = ?1",
        params![id.0, imported_id, ts],
    )?;
    db.execute("DELETE FROM events WHERE id = ?1", params![id.0])?;
    Ok(())
}

/// Content hash for an existing path: matches the desktop's
/// `fingerprint_path`/`hash_entry` byte for byte (same tag bytes, same
/// length framing), so the two implementations compute identical hex for
/// identical filesystem content. Callers only reach this for a path that
/// exists; an absent path is handled separately (see `backup_paths`).
pub fn hash_entry(path: &Path) -> std::io::Result<String> {
    skill_studio_core::events::fingerprint_path(&crate::RealFs::new(), path)
        .map_err(std::io::Error::other)?
        .map(|fingerprint| fingerprint.bare_hex().to_owned())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "backup source is missing")
        })
}

fn ensure_backup_directory(fs: &dyn ScopeFs, path: &Path) -> std::io::Result<()> {
    match fs.symlink_metadata(path) {
        Ok(facts) if facts.kind == FileKind::Dir => return Ok(()),
        Ok(_) => return Err(std::io::Error::other("backup parent is not a directory")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if let Some(parent) = path.parent() {
        ensure_backup_directory(fs, parent)?;
    }
    fs.fsops_create_dir(path)?;
    fs.fsops_fsync_dir(path)?;
    if let Some(parent) = path.parent() {
        fs.fsops_fsync_dir(parent)?;
    }
    Ok(())
}

fn backup_size(fs: &dyn ScopeFs, path: &Path) -> std::io::Result<u64> {
    let facts = match fs.symlink_metadata(path) {
        Ok(facts) => facts,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(0)
        }
        Err(error) => return Err(error),
    };
    match facts.kind {
        FileKind::File => Ok(facts.len),
        FileKind::Dir => {
            let mut total: u64 = 0;
            for entry in fs.read_dir(path)? {
                total = total.saturating_add(backup_size(fs, &path.join(&entry.name))?);
                if total > MAX_BACKUP_BYTES {
                    break;
                }
            }
            Ok(total)
        }
        FileKind::Symlink | FileKind::Other => Ok(0),
    }
}

/// Copies `src` into `dest`, preserving regular files as bytes, directories
/// recursively, and symlinks as the literal link (never following it).
/// `fs` is the [`Root::writer`] of the root that holds `dest`. Nothing here
/// is durable until the full flush at the end of `backup_paths`, which also
/// writes out the folder that holds the outermost `dest`.
fn copy_recursive(fs: &dyn ScopeFs, src: &Path, dest: &Path) -> std::io::Result<()> {
    let facts = fs.symlink_metadata(src)?;
    match facts.kind {
        FileKind::Symlink => fs.fsops_symlink(&fs.read_link(src)?, dest)?,
        FileKind::Dir => {
            create_backup_folder(fs, dest)?;
            // Before the files, so a private folder is never open to others.
            if let Some(mode) = facts.mode {
                fs.fsops_set_dir_mode(dest, mode)?;
            }
            for entry in fs.read_dir(src)? {
                copy_recursive(fs, &src.join(&entry.name), &dest.join(&entry.name))?;
            }
            fs.fsops_write_out_dir(dest)?;
        }
        FileKind::File => {
            let bytes = fs.read_capped(src, MAX_BACKUP_BYTES)?;
            fs.fsops_write_out_new_file(dest, &bytes, Some(facts.mode.unwrap_or(0o644)))?;
        }
        FileKind::Other => return Err(std::io::Error::other("cannot back up this entry type")),
    }
    // Best effort: a volume that keeps no dates can still be backed up.
    if let (FileKind::Dir | FileKind::File, Some(modified)) = (facts.kind, facts.modified) {
        let _ = fs.fsops_set_modified(dest, modified);
    }
    Ok(())
}

/// Creates `path` unless it is a folder already. The caller writes it out.
fn create_backup_folder(fs: &dyn ScopeFs, path: &Path) -> std::io::Result<()> {
    match fs.symlink_metadata(path) {
        Ok(facts) if facts.kind == FileKind::Dir => Ok(()),
        _ => fs.fsops_create_dir(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::events::EventKind;
    use skill_studio_core::ports::{acquire_exclusive, HistoryOpener};
    use skill_studio_core::scope::RuntimeScope;

    #[test]
    fn history_connection_keeps_migration_locked_until_drop_or_allows_a_newer_writer() {
        let _serial = crate::fork_test_guard();
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("history");
        let store = SqliteHistoryStore::open(&folder.join("events.sqlite3")).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "data_folder_version::tests::competing_process_cannot_lock_during_startup_open_or_migrations_can_race"])
            .env("SKILL_STUDIO_LOCK_PROBE", &folder).output().unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        drop(store);
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "data_folder_version::tests::competing_process_cannot_lock_during_startup_open_or_migrations_can_race"])
            .env("SKILL_STUDIO_LOCK_PROBE", &folder)
            .env("SKILL_STUDIO_LOCK_AVAILABLE", "1").output().unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
    }

    #[test]
    fn cli_mutation_migration_refuses_before_lease_or_blocks_other_mutations() {
        use skill_studio_core::harness::HarnessCatalog;
        use skill_studio_core::identity::CorrelationId;
        use skill_studio_core::ports::{MutationSession, OpContext, Runtime};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join(".history");
        fs::create_dir(&history).unwrap();
        fs::write(history.join("schema_version"), b"1\n").unwrap();
        let older = SqliteHistoryStore::open(&history.join("events.sqlite3")).unwrap();
        fs::remove_file(history.join("schema_version")).unwrap();
        let leases = history.join("leases");
        let ports = crate::default_ports_with_history(
            leases.clone(),
            Arc::new(HarnessCatalog::builtin()),
            history.join("events.sqlite3"),
        );
        let rt = Runtime::new(&RuntimeScope::fixture(dir.path()), ports).unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("migration-refusal".to_owned()));
        let Err(error) = MutationSession::begin(&rt, &ctx) else {
            unreachable!("migration opened while an older desktop held history");
        };
        assert!(error
            .message
            .contains("Close the other Skill Studio process"));
        assert!(
            !leases.exists(),
            "failed startup created mutation lease files"
        );
        drop(older);
        let guard = acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope).unwrap();
        drop(guard);
        crate::lock_data_folders(&[&history]).unwrap();
    }

    /// Flow: events reads legacy display names. Expect canonical ids; failure rejects old history.
    #[test]
    fn events_read_legacy_display_names_or_fail_to_list_history() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_SQL).unwrap();
        conn.execute("INSERT INTO events (id,ts,kind,skill,harness,payload,status) VALUES ('legacy','2026-01-01T00:00:00Z','install','alpha','Claude Code','{}','done')", []).unwrap();
        let row = conn
            .query_row("SELECT * FROM events", [], row_from)
            .unwrap();
        assert_eq!(row.harness.unwrap().as_str(), "claude-code");
    }

    fn scope_for(home: &Path) -> NormalizedScope {
        let raw = RuntimeScope::fixture(home);
        NormalizedScope::normalize(&raw, &crate::fs::RealFs::new()).unwrap()
    }

    fn guard_for(dir: &Path, scope: &NormalizedScope) -> ExclusiveGuard {
        let leases = crate::lease::FileLease::new(dir.join("leases"));
        acquire_exclusive(&leases, scope).unwrap()
    }

    fn draft(
        kind: EventKind,
        skill: &str,
        payload: serde_json::Value,
        inverse: Option<serde_json::Value>,
    ) -> EventDraft {
        EventDraft {
            kind,
            skill: SkillName(skill.to_string()),
            harness: Some(AgentId::parse("claude-code").unwrap()),
            scope: Some("global".to_string()),
            project_path: None,
            payload,
            inverse,
            backup_dir: None,
        }
    }

    fn folder_bytes(root: &Path) -> std::collections::BTreeMap<PathBuf, (u64, Vec<u8>)> {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().into(),
                    (fs::metadata(&path).unwrap().len(), fs::read(path).unwrap()),
                )
            })
            .collect()
    }

    #[test]
    fn doctor_wal_without_sidecars_preserves_folder_or_creates_wal_and_shm() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("events.sqlite3");
        drop(SqliteHistoryStore::open(&path).unwrap());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
        assert!(tmp.path().join("schema_version").is_file());
        let before = folder_bytes(tmp.path());
        let store = SqliteHistoryOpener::new(&path)
            .open(&scope_for(tmp.path()), HistoryAccess::Inspect)
            .unwrap()
            .unwrap();
        assert!(store.doctor_pending(0).unwrap().is_empty());
        assert!(store.doctor_retention(0).unwrap().is_empty());
        drop(store);
        assert_eq!(folder_bytes(tmp.path()), before);
    }

    /// Flow: the desktop app is killed with changes still in `-wal`, then
    /// an agent reads history. Expectation: the read finds the change and
    /// leaves the database and `-wal` as they were, so reading history
    /// never rewrites it.
    #[test]
    fn a_history_read_after_a_killed_writer_keeps_its_wal() {
        let tmp = tempfile::tempdir().unwrap();
        let live = tmp.path().join("live");
        let killed = tmp.path().join("killed");
        fs::create_dir_all(&killed).unwrap();
        let writer = SqliteHistoryStore::open(&live.join("events.sqlite3")).unwrap();
        writer
            .conn
            .pragma_update(None, "wal_autocheckpoint", 0)
            .unwrap();
        writer.conn.execute("INSERT INTO events (id,ts,kind,skill,payload,status) VALUES ('in-wal','2026-01-01T00:00:00Z','park','alpha','{}','done')", []).unwrap();
        // A copy taken while the writer is open is what a killed writer
        // leaves behind.
        for entry in fs::read_dir(&live).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                fs::copy(&path, killed.join(path.file_name().unwrap())).unwrap();
            }
        }
        drop(writer);
        let path = killed.join("events.sqlite3");
        let bytes = |name: &str| fs::read(killed.join(name)).unwrap();
        let (db, wal) = (bytes("events.sqlite3"), bytes("events.sqlite3-wal"));
        let guard = crate::guard_read_data_folder(&killed).unwrap();
        let store = SqliteHistoryStore::open_read_only(&path, guard, &[]).unwrap();
        let found: String = store
            .conn
            .query_row("SELECT id FROM events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(found, "in-wal");
        drop(store);
        assert_eq!(bytes("events.sqlite3"), db);
        assert_eq!(bytes("events.sqlite3-wal"), wal);
    }

    /// Flow: an agent calls `history` twice in parallel on an idle home.
    /// Expectation: once both reads close, the data folder holds the same
    /// files and bytes as before, with no `-wal` or `-shm` left behind.
    #[test]
    fn overlapping_history_reads_leave_the_folder_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("events.sqlite3");
        drop(SqliteHistoryStore::open(&path).unwrap());
        let before = folder_bytes(tmp.path());
        let read = || {
            let guard = crate::guard_read_data_folder(tmp.path()).unwrap();
            let store = SqliteHistoryStore::open_read_only(&path, guard, &[]).unwrap();
            let rows: i64 = store
                .conn
                .query_row("SELECT count(*) FROM events", [], |row| row.get(0))
                .unwrap();
            assert_eq!(rows, 0);
            store
        };
        let first = read();
        let second = read();
        drop(first);
        drop(second);
        assert_eq!(folder_bytes(tmp.path()), before);
    }

    #[test]
    fn doctor_wal_with_sidecars_reports_skipped_or_writes_shared_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("events.sqlite3");
        let writer = SqliteHistoryStore::open(&path).unwrap();
        writer.conn.execute("INSERT INTO events (id,ts,kind,skill,payload,status) VALUES ('wal-only','2026-01-01T00:00:00Z','park','alpha','{}','pending')", []).unwrap();
        assert!(path.with_extension("sqlite3-wal").exists());
        assert!(path.with_extension("sqlite3-shm").exists());
        let before = folder_bytes(tmp.path());
        let result =
            SqliteHistoryOpener::new(&path).open(&scope_for(tmp.path()), HistoryAccess::Inspect);
        assert!(result
            .err()
            .unwrap()
            .to_string()
            .contains("history busy, skipped"));
        assert_eq!(folder_bytes(tmp.path()), before);
    }

    #[test]
    fn doctor_pending_pages_identifiers_and_counts_all_or_decodes_unbounded_payloads() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SqliteHistoryStore::open(&tmp.path().join("events.sqlite3")).unwrap();
        store.conn.execute_batch("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<4097) INSERT INTO events (id,ts,kind,skill,payload,inverse,status) SELECT x,'invalid','park','alpha','invalid JSON','invalid JSON',CASE WHEN x % 2 = 0 THEN 'interrupted' ELSE 'pending' END FROM n").unwrap();
        let mut after = 0;
        let mut total = 0;
        loop {
            let rows = store.doctor_pending(after).unwrap();
            assert!(rows.len() <= 256);
            if rows.is_empty() {
                break;
            }
            assert!(rows[0].0 > after);
            after = rows.last().unwrap().0;
            total += rows.len();
        }
        assert_eq!(total, 4097);
    }

    #[test]
    fn doctor_retention_uses_rowid_keyset_or_sorts_each_history_page() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SqliteHistoryStore::open(&tmp.path().join("events.sqlite3")).unwrap();
        let mut statement = store
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {DOCTOR_RETENTION_SQL}"))
            .unwrap();
        let plan: Vec<String> = statement
            .query_map([256], |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter()
                .any(|line| line.contains("INTEGER PRIMARY KEY (rowid>?)")),
            "{plan:?}"
        );
        assert!(
            plan.iter().all(|line| !line.contains("TEMP B-TREE")),
            "{plan:?}"
        );
    }

    #[derive(Clone, Copy)]
    enum RetentionProtection {
        Count,
        FailedControl,
        Recent,
        NewestUndoable,
        NewestUndoableNeedsNoBackup,
        Restore(EventStatus),
    }

    fn retention_protects_one_backup_and_expires_the_control(
        protection: RetentionProtection,
    ) -> EventRecord {
        use skill_studio_core::backup_retention::{BACKUP_RETENTION_AGE, BACKUP_RETENTION_COUNT};
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let mut store = SqliteHistoryStore::open(&tmp.path().join("events.sqlite3")).unwrap();
        let target = tmp.path().join(".agents/skills/alpha");
        fs::create_dir_all(&target).unwrap();
        let count = BACKUP_RETENTION_COUNT + 2;
        let mut ids = Vec::new();
        for index in 0..count {
            let id = EventId(format!("retention-{index:04}"));
            fs::write(target.join("SKILL.md"), format!("version {index}\n")).unwrap();
            let manifest = store
                .backup_paths(&guard, &id, std::slice::from_ref(&target))
                .unwrap();
            let fingerprint = manifest.entries[0].fingerprint.as_ref().unwrap().bare_hex();
            let mut row = draft(
                EventKind::Update,
                "alpha",
                if index == 0 {
                    serde_json::Value::Null
                } else {
                    serde_json::json!({})
                },
                Some(serde_json::json!({
                    "op":"restore_backup", "path":target, "pre_fingerprint":fingerprint, "post_fingerprint":fingerprint,
                })),
            );
            row.backup_dir = Some(manifest.backup_dir);
            store.record(&guard, &id, &row).unwrap();
            store
                .conn
                .execute(
                    "UPDATE events SET restorable = 0 WHERE id = ?1",
                    params![id.0],
                )
                .unwrap();
            if index + 1 < count {
                let status =
                    if matches!(protection, RetentionProtection::FailedControl) && index == 0 {
                        EventStatus::Failed
                    } else {
                        EventStatus::Done
                    };
                store.finish(&guard, &id, status, None).unwrap();
            }
            ids.push(id);
        }
        let now = Utc::now();
        for (index, id) in ids.iter().enumerate().take(count - 1) {
            let age = match protection {
                RetentionProtection::Recent if index > 0 => chrono::Duration::days(1),
                _ => BACKUP_RETENTION_AGE + chrono::Duration::days(1),
            };
            let timestamp = now - age + chrono::Duration::seconds(i64::try_from(index).unwrap());
            store
                .conn
                .execute(
                    "UPDATE events SET ts = ?1 WHERE id = ?2",
                    params![timestamp.to_rfc3339(), id.0],
                )
                .unwrap();
        }
        let (protected, control, expected_kept) = match protection {
            RetentionProtection::Count | RetentionProtection::FailedControl => {
                (count - BACKUP_RETENTION_COUNT, 0, BACKUP_RETENTION_COUNT)
            }
            RetentionProtection::Recent => (1, 0, count - 1),
            RetentionProtection::NewestUndoable => {
                store
                    .conn
                    .execute(
                        "UPDATE events SET restorable = 1 WHERE id = ?1",
                        params![ids[0].0],
                    )
                    .unwrap();
                (0, 1, count - 1)
            }
            RetentionProtection::NewestUndoableNeedsNoBackup => {
                store
                    .conn
                    .execute(
                        "UPDATE events SET restorable=1 WHERE id=?1",
                        params![ids[0].0],
                    )
                    .unwrap();
                let latest = EventId("latest-without-backup".into());
                store
                    .record(
                        &guard,
                        &latest,
                        &draft(
                            EventKind::Update,
                            "alpha",
                            serde_json::json!({}),
                            Some(serde_json::json!({"op":"restore_backup", "path": target})),
                        ),
                    )
                    .unwrap();
                store
                    .finish(&guard, &latest, EventStatus::Done, None)
                    .unwrap();
                (count - BACKUP_RETENTION_COUNT, 0, BACKUP_RETENTION_COUNT)
            }
            RetentionProtection::Restore(status) => {
                let holder = EventId("retention-restore-holder".into());
                store
                    .record(
                        &guard,
                        &holder,
                        &draft(
                            EventKind::Restore,
                            "alpha",
                            serde_json::json!({"target_event":ids[0].0}),
                            None,
                        ),
                    )
                    .unwrap();
                if status != EventStatus::Pending {
                    store.finish(&guard, &holder, status, None).unwrap();
                }
                (0, 1, count - 1)
            }
        };
        let live_before = fs::read(target.join("SKILL.md")).unwrap();
        store
            .finish(&guard, ids.last().unwrap(), EventStatus::Done, None)
            .unwrap();
        assert!(
            !store.backup_dir_for(&ids[control]).exists(),
            "an old unprotected backup must expire"
        );
        assert!(
            store
                .backup_dir_for(&ids[protected])
                .join("manifest.json")
                .is_file(),
            "the selected protection must keep its otherwise-expired backup"
        );
        assert_eq!(
            fs::read_dir(&store.backups_root).unwrap().count(),
            expected_kept
        );
        assert!(
            store.get(&ids[control]).unwrap().is_some(),
            "expiry keeps the history row"
        );
        assert_eq!(fs::read(target.join("SKILL.md")).unwrap(), live_before);
        store.get(&ids[control]).unwrap().unwrap()
    }

    #[test]
    fn an_old_failed_event_expires_under_the_same_limits_or_keeps_its_backup_forever() {
        let row = retention_protects_one_backup_and_expires_the_control(
            RetentionProtection::FailedControl,
        );
        assert_eq!(row.status, EventStatus::Failed);
        assert!(skill_studio_core::backup_retention::backup_is_expired(
            &row.payload
        ));
    }

    #[test]
    fn expired_legacy_payload_keeps_its_value_and_reason_or_drops_the_expiry_marker() {
        let row = retention_protects_one_backup_and_expires_the_control(RetentionProtection::Count);
        assert!(
            skill_studio_core::backup_retention::backup_is_expired(&row.payload),
            "legacy payload: {}",
            row.payload
        );
        assert_eq!(row.payload["original_payload"], serde_json::Value::Null);
    }

    #[test]
    fn expired_history_row_reports_backup_expired_or_looks_like_an_ordinary_non_undoable_row() {
        let row = retention_protects_one_backup_and_expires_the_control(RetentionProtection::Count);
        let dto = serde_json::to_value(row.to_dto()).unwrap();
        assert_eq!(dto["restore"]["restorable"], "backup_expired");
    }

    #[test]
    fn successful_write_keeps_the_newest_completed_backups_or_prunes_a_protected_count_entry() {
        retention_protects_one_backup_and_expires_the_control(RetentionProtection::Count);
    }

    #[test]
    fn successful_write_keeps_recent_backups_beyond_the_count_or_deletes_a_young_backup() {
        retention_protects_one_backup_and_expires_the_control(RetentionProtection::Recent);
    }

    #[test]
    fn successful_write_keeps_the_newest_undoable_backup_beyond_both_limits_or_loses_undo() {
        retention_protects_one_backup_and_expires_the_control(RetentionProtection::NewestUndoable);
    }

    #[test]
    fn a_newer_undoable_row_without_a_backup_does_not_pin_an_old_backup_or_keep_expired_disk_use() {
        retention_protects_one_backup_and_expires_the_control(
            RetentionProtection::NewestUndoableNeedsNoBackup,
        );
    }

    #[test]
    fn successful_write_keeps_a_pending_or_interrupted_restores_backup_or_breaks_recovery() {
        for status in [EventStatus::Pending, EventStatus::Interrupted] {
            retention_protects_one_backup_and_expires_the_control(RetentionProtection::Restore(
                status,
            ));
        }
    }

    fn retention_crash_fixture(
        directory: &Path,
    ) -> (
        SqliteHistoryStore,
        skill_studio_core::scope::NormalizedScope,
        ExclusiveGuard,
        PathBuf,
    ) {
        let scope = scope_for(directory);
        let guard = guard_for(directory, &scope);
        let mut store = SqliteHistoryStore::open(&directory.join("events.sqlite3")).unwrap();
        let target = directory.join(".agents/skills/alpha");
        fs::create_dir_all(&target).unwrap();
        for index in 0..skill_studio_core::backup_retention::BACKUP_RETENTION_COUNT + 2 {
            let id = EventId(format!("crash-{index:04}"));
            fs::write(target.join("SKILL.md"), format!("revision {index}\n")).unwrap();
            fs::write(target.join("notes.txt"), b"keep these user notes").unwrap();
            let manifest = store
                .backup_paths(&guard, &id, std::slice::from_ref(&target))
                .unwrap();
            let mut row = draft(
                EventKind::Update,
                "alpha",
                serde_json::json!({}),
                Some(serde_json::json!({"op":"restore_backup","path":target})),
            );
            row.backup_dir = Some(manifest.backup_dir);
            store.record(&guard, &id, &row).unwrap();
            store.finish(&guard, &id, EventStatus::Done, None).unwrap();
        }
        (store, scope, guard, target)
    }

    #[test]
    fn retention_crash_at_each_durable_step_preserves_files_and_recovery_or_exposes_a_partial_backup(
    ) {
        use skill_studio_core::backup_retention::{BackupRetentionScope, BACKUP_RETENTION_AGE};
        use skill_studio_core::testing::CrashFs;
        let now = Utc::now() + BACKUP_RETENTION_AGE + chrono::Duration::days(1);
        let baseline = tempfile::tempdir().unwrap();
        let (mut store, _, guard, _) = retention_crash_fixture(baseline.path());
        let counting = Arc::new(CrashFs::new(Arc::new(crate::RealFs::new()), 0));
        store.fs = counting.clone();
        store
            .retain_backups(&guard, now, BackupRetentionScope::All)
            .unwrap();
        let steps = counting.calls();
        assert!(
            steps > 0,
            "retention must use the filesystem port at durable boundaries"
        );
        for cut in 1..=steps {
            let directory = tempfile::tempdir().unwrap();
            let (mut store, scope, guard, target) = retention_crash_fixture(directory.path());
            let user_before = hash_entry(&target).unwrap();
            store.fs = Arc::new(CrashFs::new(Arc::new(crate::RealFs::new()), cut));
            let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                store.retain_backups(&guard, now, BackupRetentionScope::All)
            }));
            assert!(
                crashed.is_err(),
                "cut {cut} did not interrupt a durable step"
            );
            let expected_rows = skill_studio_core::backup_retention::BACKUP_RETENTION_COUNT + 2;
            let rows = store
                .list(&EventFilter {
                    limit: expected_rows.try_into().unwrap(),
                    ..EventFilter::default()
                })
                .unwrap();
            assert_eq!(
                rows.len(),
                expected_rows,
                "the crash check must inspect every fixture row"
            );
            for row in rows {
                if let Some(ref backup_dir) = row.backup_dir {
                    let manifest = store.read_manifest(backup_dir);
                    assert!(
                        manifest.is_ok(),
                        "cut {cut}: usable row has no manifest: {manifest:?}"
                    );
                    let manifest = manifest.unwrap();
                    for entry in manifest.entries {
                        let actual =
                            hash_entry(&store.root.join(backup_dir).join(entry.relative)).unwrap();
                        assert_eq!(
                            Some(Fingerprint::parse(&actual).unwrap()),
                            entry.fingerprint,
                            "cut {cut}: usable row points to a partial backup"
                        );
                    }
                } else {
                    assert!(skill_studio_core::backup_retention::backup_is_expired(
                        &row.payload
                    ));
                }
            }
            drop(store);
            let mut recovered =
                SqliteHistoryStore::open(&directory.path().join("events.sqlite3")).unwrap();
            skill_studio_core::events::recover_interrupted(
                &guard,
                &mut recovered,
                &crate::RealFs::new(),
                &scope,
                &crate::NoopSink,
            )
            .unwrap();
            recovered
                .retain_backups(&guard, now, BackupRetentionScope::All)
                .unwrap();
            assert_eq!(
                hash_entry(&target).unwrap(),
                user_before,
                "cut {cut}: retention changed user files"
            );
            assert_eq!(
                fs::read_dir(&recovered.backups_root).unwrap().count(),
                skill_studio_core::backup_retention::BACKUP_RETENTION_COUNT
            );
            assert_eq!(
                recovered
                    .conn
                    .query_row("SELECT count(*) FROM expired_backups", [], |row| row
                        .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }

    #[test]
    #[ignore = "creates 1,000 real update backups; weekly-checks.yml runs it"]
    fn thousand_updates_report_disk_use_before_and_after_retention_or_keep_expired_backups() {
        use skill_studio_core::backup_retention::{
            BackupRetentionScope, BACKUP_RETENTION_AGE, BACKUP_RETENTION_COUNT,
        };
        use std::os::unix::fs::MetadataExt as _;
        fn usage(root: &Path) -> (u64, u64) {
            let mut logical = 0;
            let mut allocated = 0;
            for entry in fs::read_dir(root).unwrap() {
                let entry = entry.unwrap();
                let metadata = entry.metadata().unwrap();
                if metadata.is_dir() {
                    let child = usage(&entry.path());
                    logical += child.0;
                    allocated += child.1;
                } else {
                    logical += metadata.len();
                    allocated += metadata.blocks() * 512;
                }
            }
            (logical, allocated)
        }
        let directory = tempfile::tempdir().unwrap();
        let scope = scope_for(directory.path());
        let guard = guard_for(directory.path(), &scope);
        let mut store = SqliteHistoryStore::open(&directory.path().join("events.sqlite3")).unwrap();
        let target = directory.path().join(".agents/skills/alpha");
        fs::create_dir_all(&target).unwrap();
        for index in 0..1000u64 {
            let mut bytes = vec![b'x'; 64 * 1024];
            bytes[..8].copy_from_slice(&index.to_le_bytes());
            fs::write(target.join("SKILL.md"), bytes).unwrap();
            let id = EventId(format!("update-{index:04}"));
            let manifest = store
                .backup_paths(&guard, &id, std::slice::from_ref(&target))
                .unwrap();
            let mut row = draft(
                EventKind::Update,
                "alpha",
                serde_json::json!({}),
                Some(serde_json::json!({"op":"restore_backup","path":target})),
            );
            row.backup_dir = Some(manifest.backup_dir);
            store.record(&guard, &id, &row).unwrap();
            store.finish(&guard, &id, EventStatus::Done, None).unwrap();
        }
        let before = usage(&store.backups_root);
        store
            .retain_backups(&guard, Utc::now(), BackupRetentionScope::All)
            .unwrap();
        let recent = usage(&store.backups_root);
        assert_eq!(recent, before, "all backups are younger than 30 days");
        store
            .retain_backups(
                &guard,
                Utc::now() + BACKUP_RETENTION_AGE + chrono::Duration::days(1),
                BackupRetentionScope::All,
            )
            .unwrap();
        let aged = usage(&store.backups_root);
        assert_eq!(
            fs::read_dir(&store.backups_root).unwrap().count(),
            BACKUP_RETENTION_COUNT
        );
        assert_eq!(
            store
                .conn
                .query_row("SELECT count(*) FROM events", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1000
        );
        println!("backup disk bytes: before logical={} allocated={}; recent logical={} allocated={}; aged logical={} allocated={}", before.0,before.1,recent.0,recent.1,aged.0,aged.1);
    }

    #[test]
    fn history_backup_reads_refuse_foreign_paths_or_expose_bytes_outside_the_store() {
        let directory = tempfile::tempdir().unwrap();
        let scope = scope_for(directory.path());
        let guard = guard_for(directory.path(), &scope);
        let mut store =
            SqliteHistoryStore::open(&directory.path().join("owned/events.sqlite3")).unwrap();
        let source = directory.path().join("user.txt");
        fs::write(&source, b"original user bytes").unwrap();
        let manifest = store
            .backup_paths(
                &guard,
                &EventId("safe".into()),
                std::slice::from_ref(&source),
            )
            .unwrap();
        assert_eq!(
            store
                .read_backup_bytes(&manifest.backup_dir, &manifest.entries[0].relative)
                .unwrap(),
            fs::read(&source).unwrap()
        );
        let foreign = directory.path().join("foreign");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("secret.txt"), b"foreign bytes").unwrap();
        fs::write(foreign.join("manifest.json"), b"{\"entries\":{}}").unwrap();
        for backup_dir in ["../foreign", foreign.to_str().unwrap()] {
            assert!(
                store.read_manifest(backup_dir).is_err(),
                "foreign manifest was read: {backup_dir}"
            );
            assert!(store.read_backup_bytes(backup_dir, "secret.txt").is_err());
            assert!(store.read_backup_files(backup_dir, ".").is_err());
        }
        std::os::unix::fs::symlink(
            &foreign,
            store.backup_dir_for(&EventId("safe".into())).join("escape"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            foreign.join("secret.txt"),
            store
                .backup_dir_for(&EventId("safe".into()))
                .join("leaf-link"),
        )
        .unwrap();
        for relative in [
            "../../../foreign/secret.txt",
            "escape/secret.txt",
            "leaf-link",
        ] {
            assert!(
                store
                    .read_backup_bytes(&manifest.backup_dir, relative)
                    .is_err(),
                "foreign backup bytes were read through {relative}"
            );
        }
        assert!(store
            .read_backup_files(&manifest.backup_dir, "escape")
            .is_err());
        assert_eq!(
            fs::read(foreign.join("secret.txt")).unwrap(),
            b"foreign bytes"
        );
        let manifest_path = store
            .backup_dir_for(&EventId("safe".into()))
            .join("manifest.json");
        fs::remove_file(&manifest_path).unwrap();
        std::os::unix::fs::symlink(foreign.join("manifest.json"), &manifest_path).unwrap();
        assert!(
            store.read_manifest(&manifest.backup_dir).is_err(),
            "a manifest symlink exposes a foreign manifest"
        );
    }

    #[test]
    fn history_backup_ids_refuse_traversal_or_create_a_folder_outside_the_store() {
        let directory = tempfile::tempdir().unwrap();
        let scope = scope_for(directory.path());
        let guard = guard_for(directory.path(), &scope);
        let mut store =
            SqliteHistoryStore::open(&directory.path().join("owned/events.sqlite3")).unwrap();
        let source = directory.path().join("user.txt");
        fs::write(&source, b"keep").unwrap();
        store
            .backup_paths(
                &guard,
                &EventId("safe".into()),
                std::slice::from_ref(&source),
            )
            .unwrap();
        assert!(store
            .backup_paths(
                &guard,
                &EventId("../../foreign".into()),
                std::slice::from_ref(&source)
            )
            .is_err());
        assert!(!directory.path().join("foreign").exists());
        assert_eq!(fs::read(source).unwrap(), b"keep");
    }

    #[test]
    fn history_open_indexes_timestamp_pages_and_keeps_tie_order_or_sorts_the_whole_store() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("events.sqlite3");
        let store = SqliteHistoryStore::open(&path).unwrap();
        store
            .conn
            .execute("DROP INDEX IF EXISTS idx_events_ts", [])
            .unwrap();
        let fixtures = [
            ("old", "2026-01-01T00:00:00Z"),
            ("tied-first", "2026-02-01T00:00:00Z"),
            ("tied-last", "2026-02-01T00:00:00Z"),
        ];
        for (id, ts) in fixtures {
            store.conn.execute("INSERT INTO events (id,ts,kind,skill,payload,status) VALUES (?1,?2,'install','alpha','{}','done')", params![id, ts]).unwrap();
        }
        drop(store);
        let store = SqliteHistoryStore::open(&path).unwrap();
        let plan: Vec<String> = store
            .conn
            .prepare("EXPLAIN QUERY PLAN SELECT * FROM events ORDER BY ts DESC,rowid DESC LIMIT 2")
            .unwrap()
            .query_map([], |row| row.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            plan.iter().any(|line| line.contains("idx_events_ts")),
            "timestamp index missing: {plan:?}"
        );
        assert!(
            !plan.iter().any(|line| line.contains("TEMP B-TREE")),
            "page still sorts the store: {plan:?}"
        );
        let rows = store
            .list(&EventFilter {
                skill: None,
                limit: 2,
                after: None,
                changes_only: false,
            })
            .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.id.0.as_str()).collect::<Vec<_>>(),
            fixtures
                .iter()
                .rev()
                .take(2)
                .map(|(id, _)| *id)
                .collect::<Vec<_>>()
        );
        let tail = store
            .list(&EventFilter {
                skill: None,
                limit: 2,
                after: Some(rows[1].id.clone()),
                changes_only: false,
            })
            .unwrap();
        assert_eq!(
            tail.iter().map(|row| row.id.0.as_str()).collect::<Vec<_>>(),
            vec![fixtures[0].0]
        );
    }

    std::thread_local! {
        static PATCH_WAIT: std::cell::RefCell<Option<(std::sync::mpsc::Sender<()>,std::sync::mpsc::Receiver<()>)>> = const { std::cell::RefCell::new(None) };
    }

    fn wait_for_competing_patch(_: i32) -> bool {
        PATCH_WAIT.with(|slot| match slot.borrow_mut().take() {
            Some((waiting, release)) => waiting.send(()).is_ok() && release.recv().is_ok(),
            None => false,
        })
    }

    #[test]
    fn concurrent_history_patches_keep_both_payload_and_inverse_keys_or_lose_a_committed_edit() {
        for column in [JsonColumn::Payload, JsonColumn::Inverse] {
            let tmp = tempfile::tempdir().unwrap();
            let scope = scope_for(tmp.path());
            let guard = guard_for(tmp.path(), &scope);
            let path = tmp.path().join("events.sqlite3");
            let mut store = SqliteHistoryStore::open(&path).unwrap();
            let id = EventId("patch-target".into());
            store
                .record(
                    &guard,
                    &id,
                    &draft(
                        EventKind::Install,
                        "alpha",
                        serde_json::json!({"base":true}),
                        Some(serde_json::json!({"base":true})),
                    ),
                )
                .unwrap();
            let mut first = Connection::open(&path).unwrap();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let (start_tx, start_rx) = std::sync::mpsc::channel();
            let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                store
                    .conn
                    .busy_handler(Some(wait_for_competing_patch))
                    .unwrap();
                PATCH_WAIT.with(|slot| slot.replace(Some((waiting_tx, release_rx))));
                ready_tx.send(()).unwrap();
                start_rx.recv().unwrap();
                let result = match column {
                    JsonColumn::Payload => {
                        store.patch_payload(&guard, &id, serde_json::json!({"second":true}))
                    }
                    JsonColumn::Inverse => {
                        store.patch_inverse(&guard, &id, serde_json::json!({"second":true}))
                    }
                };
                result.unwrap();
                let row = store.get(&id).unwrap().unwrap();
                match column {
                    JsonColumn::Payload => row.payload,
                    JsonColumn::Inverse => row.inverse.unwrap(),
                }
            });
            ready_rx.recv().unwrap();
            let transaction = first
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            start_tx.send(()).unwrap();
            waiting_rx.recv().unwrap();
            let sql = match column {
                JsonColumn::Payload => "UPDATE events SET payload = '{\"base\":true,\"first\":true}' WHERE id = 'patch-target'",
                JsonColumn::Inverse => "UPDATE events SET inverse = '{\"base\":true,\"first\":true}' WHERE id = 'patch-target'",
            };
            transaction.execute(sql, []).unwrap();
            transaction.commit().unwrap();
            release_tx.send(()).unwrap();
            assert_eq!(
                worker.join().unwrap(),
                serde_json::json!({"base":true,"first":true,"second":true})
            );
        }
    }

    #[test]
    fn read_if_exists_returns_none_for_a_missing_file_and_never_creates_it() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let opener = SqliteHistoryOpener::new(&db_path);

        let store = opener.open(&scope, HistoryAccess::ReadIfExists).unwrap();
        assert!(store.is_none());
        assert!(!db_path.exists());
        assert!(!tmp.path().join("history").exists());
    }

    #[test]
    fn events_read_preserves_unversioned_schema_or_migrates_history() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let folder = tmp.path().join("history");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("events.sqlite3");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(SCHEMA_SQL).unwrap();
        conn.execute_batch("DROP TABLE materialized_disabled; DROP TABLE materialized_roots;")
            .unwrap();
        drop(conn);
        let before = fs::read(&path).unwrap();
        let store = SqliteHistoryOpener::new(&path)
            .open(&scope, HistoryAccess::ReadIfExists)
            .unwrap()
            .unwrap();
        assert!(store
            .list(&EventFilter {
                skill: None,
                limit: 10,
                after: None,
                changes_only: false,
            })
            .unwrap()
            .is_empty());
        assert!(!folder.join("schema_version").exists());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        drop(store);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn read_write_creates_the_directory_and_schema() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let opener = SqliteHistoryOpener::new(&db_path);

        let store = opener.open(&scope, HistoryAccess::ReadWrite).unwrap();
        assert!(store.is_some());
        assert!(db_path.exists());

        // Reopening with ReadIfExists now finds the file the write created.
        let store = opener.open(&scope, HistoryAccess::ReadIfExists).unwrap();
        assert!(store.is_some());
    }

    #[test]
    fn record_then_list_round_trips_payload_and_inverse() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let id = EventId::from_ulid(ulid::Ulid::generate());
        let inverse =
            serde_json::json!({"op": "recreate_symlink", "pre_fingerprint": "sha256:abc"});
        store
            .record(
                &guard,
                &id,
                &draft(
                    EventKind::Install,
                    "alpha",
                    serde_json::json!({"n": 1}),
                    Some(inverse.clone()),
                ),
            )
            .unwrap();
        store.finish(&guard, &id, EventStatus::Done, None).unwrap();

        let rows = store
            .list(&EventFilter {
                skill: None,
                limit: 10,
                after: None,
                changes_only: false,
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].kind, "install");
        assert_eq!(rows[0].skill, SkillName("alpha".to_string()));
        assert_eq!(rows[0].payload, serde_json::json!({"n": 1}));
        assert_eq!(rows[0].inverse, Some(inverse));
        assert_eq!(rows[0].status, EventStatus::Done);

        let fetched = store.get(&id).unwrap().unwrap();
        assert_eq!(fetched.id, id);
    }

    #[test]
    fn claim_revert_twice_returns_false_the_second_time() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let target = EventId::from_ulid(ulid::Ulid::generate());
        store
            .record(
                &guard,
                &target,
                &draft(EventKind::Remove, "alpha", serde_json::json!({}), None),
            )
            .unwrap();
        store
            .finish(&guard, &target, EventStatus::Done, None)
            .unwrap();

        let first_restore = EventId::from_ulid(ulid::Ulid::generate());
        let second_restore = EventId::from_ulid(ulid::Ulid::generate());
        assert!(store.claim_revert(&guard, &target, &first_restore).unwrap());
        assert!(!store
            .claim_revert(&guard, &target, &second_restore)
            .unwrap());

        let row = store.get(&target).unwrap().unwrap();
        assert_eq!(row.reverted_by, Some(first_restore));
    }

    #[test]
    fn release_revert_clears_the_claim_it_holds() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let target = EventId::from_ulid(ulid::Ulid::generate());
        store
            .record(
                &guard,
                &target,
                &draft(EventKind::Remove, "alpha", serde_json::json!({}), None),
            )
            .unwrap();
        store
            .finish(&guard, &target, EventStatus::Done, None)
            .unwrap();

        let restore = EventId::from_ulid(ulid::Ulid::generate());
        assert!(store.claim_revert(&guard, &target, &restore).unwrap());
        assert!(store.release_revert(&guard, &target, &restore).unwrap());

        let row = store.get(&target).unwrap().unwrap();
        assert_eq!(row.reverted_by, None);
    }

    #[test]
    fn release_revert_returns_false_when_another_restore_holds_the_claim() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let target = EventId::from_ulid(ulid::Ulid::generate());
        store
            .record(
                &guard,
                &target,
                &draft(EventKind::Remove, "alpha", serde_json::json!({}), None),
            )
            .unwrap();
        store
            .finish(&guard, &target, EventStatus::Done, None)
            .unwrap();

        let holder = EventId::from_ulid(ulid::Ulid::generate());
        let impostor = EventId::from_ulid(ulid::Ulid::generate());
        assert!(store.claim_revert(&guard, &target, &holder).unwrap());
        assert!(!store.release_revert(&guard, &target, &impostor).unwrap());

        let row = store.get(&target).unwrap().unwrap();
        assert_eq!(row.reverted_by, Some(holder));
    }

    /// Flow: an older desktop build wrote `harness = "Claude Code"` on a
    /// conversion and on its Undo, then crashed mid-Undo, so startup left the
    /// restore row `interrupted` with its claim held. Expect the next
    /// mutation session's recovery to release the claim and succeed.
    /// Failure: recovery decodes the label as an agent id, errors, and every
    /// later Install, Update, Remove, or Park fails with it.
    #[test]
    fn recovery_releases_a_claim_that_an_old_desktop_restore_holds_or_every_mutation_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();
        store
            .conn
            .execute_batch(
                "INSERT INTO events (id, ts, kind, skill, harness, payload, status, reverted_by)
                 VALUES ('convert1', '2026-09-09T00:00:00Z', 'convert_to_shared', 'alpha',
                         'Claude Code', '{}', 'done', 'undo1');
                 INSERT INTO events (id, ts, kind, skill, harness, payload, status)
                 VALUES ('undo1', '2026-09-09T00:01:00Z', 'restore', 'alpha', 'Claude Code',
                         '{\"target_event\":\"convert1\"}', 'interrupted');",
            )
            .unwrap();

        skill_studio_core::events::recover_interrupted(
            &guard,
            &mut store,
            &crate::fs::RealFs,
            &scope,
            &crate::sink::NoopSink,
        )
        .unwrap();

        let reverted_by: Option<String> = store
            .conn
            .query_row(
                "SELECT reverted_by FROM events WHERE id = 'convert1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reverted_by, None);
    }

    #[test]
    fn a_row_with_an_unknown_kind_still_loads_and_is_not_restorable() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let store = SqliteHistoryStore::open(&db_path).unwrap();
        store
            .conn
            .execute(
                "INSERT INTO events (id, ts, kind, skill, payload, inverse, status)
                 VALUES ('future1', '2026-09-09T00:00:00Z', 'future_kind', 'x', '{}', '{}', 'done')",
                [],
            )
            .unwrap();

        let row = store.get(&EventId("future1".to_string())).unwrap().unwrap();
        assert_eq!(row.kind(), None);
        assert_eq!(
            row.restore_capability(),
            skill_studio_core::dto::RestoreCapability::UnknownKind
        );
    }

    #[test]
    fn a_manifest_written_by_the_desktops_code_path_is_read_correctly_including_an_absent_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("backups").join("evt1");
        fs::create_dir_all(&dir).unwrap();
        // Byte-for-byte what the desktop's `EventStore::backup_paths` would
        // write for two paths, one present (index 0) and one absent.
        fs::write(
            dir.join("manifest.json"),
            r#"{
  "entries": {
    "/skills/alpha": {
      "relative_path": "0-alpha",
      "fingerprint": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b85"
    },
    "/skills/gone": {
      "relative_path": "",
      "fingerprint": "absent"
    }
  }
}"#,
        )
        .unwrap();

        let manifest = read_manifest(&dir).unwrap();
        assert_eq!(manifest.entries.len(), 2);
        let present = &manifest.entries["/skills/alpha"];
        assert_eq!(present.relative_path, "0-alpha");
        assert_eq!(
            present.fingerprint,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b85"
        );
        let absent = &manifest.entries["/skills/gone"];
        assert_eq!(absent.relative_path, "");
        assert_eq!(absent.fingerprint, "absent");
    }

    #[test]
    fn a_manifest_this_adapter_writes_parses_into_the_desktops_struct_shape() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let present = tmp.path().join("skills").join("alpha");
        fs::create_dir_all(&present).unwrap();
        fs::write(present.join("SKILL.md"), b"hello").unwrap();
        let absent = tmp.path().join("skills").join("gone");

        let id = EventId::from_ulid(ulid::Ulid::generate());
        store
            .backup_paths(&guard, &id, &[present.clone(), absent.clone()])
            .unwrap();

        // Re-parse the manifest.json this adapter just wrote using a local
        // copy of the desktop's exact struct shape (field names, map keyed
        // by lossy absolute path), independent of this module's own reader.
        #[derive(Debug, Default, Deserialize)]
        struct DesktopShapeManifest {
            entries: std::collections::HashMap<String, DesktopShapeEntry>,
        }
        #[derive(Debug, Deserialize)]
        struct DesktopShapeEntry {
            relative_path: String,
            fingerprint: String,
        }

        let manifest_path = tmp
            .path()
            .join("history")
            .join("backups")
            .join(&id.0)
            .join("manifest.json");
        let bytes = fs::read(&manifest_path).unwrap();
        let parsed: DesktopShapeManifest = serde_json::from_slice(&bytes).unwrap();

        let present_key = present.to_string_lossy().into_owned();
        let absent_key = absent.to_string_lossy().into_owned();
        assert_eq!(parsed.entries[&present_key].relative_path, "0-alpha");
        assert_ne!(parsed.entries[&present_key].fingerprint, "absent");
        assert_eq!(parsed.entries[&absent_key].relative_path, "");
        assert_eq!(parsed.entries[&absent_key].fingerprint, "absent");
    }

    #[test]
    fn pending_lists_only_rows_still_pending_or_drops_them_all() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let finished = EventId::from_ulid(ulid::Ulid::generate());
        store
            .record(
                &guard,
                &finished,
                &draft(EventKind::Install, "alpha", serde_json::json!({}), None),
            )
            .unwrap();
        store
            .finish(&guard, &finished, EventStatus::Done, None)
            .unwrap();

        let still_pending = EventId::from_ulid(ulid::Ulid::generate());
        store
            .record(
                &guard,
                &still_pending,
                &draft(EventKind::Install, "beta", serde_json::json!({}), None),
            )
            .unwrap();

        let rows = store.pending().unwrap();
        assert_eq!(
            rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
            vec![still_pending],
            "pending() must list only the row still pending, not the finished one and not \
             an empty list"
        );
    }

    #[test]
    fn read_manifest_marks_an_absent_path_with_no_fingerprint_and_a_backed_up_dir_as_a_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let present_dir = tmp.path().join("skills").join("alpha");
        fs::create_dir_all(&present_dir).unwrap();
        fs::write(present_dir.join("SKILL.md"), b"hello").unwrap();
        let absent = tmp.path().join("skills").join("gone");

        let id = EventId::from_ulid(ulid::Ulid::generate());
        let written = store
            .backup_paths(&guard, &id, &[present_dir.clone(), absent.clone()])
            .unwrap();

        let manifest = store.read_manifest(&written.backup_dir).unwrap();
        let present_entry = manifest
            .entries
            .iter()
            .find(|e| e.original == present_dir)
            .expect("the backed-up directory must round-trip");
        let absent_entry = manifest
            .entries
            .iter()
            .find(|e| e.original == absent)
            .expect("the absent path must round-trip");

        assert!(
            present_entry.fingerprint.is_some(),
            "a path that existed at backup time must keep a fingerprint, or this test proves \
             nothing about reading the on-disk `\"absent\"` marker as `None`"
        );
        assert!(
            present_entry.is_dir,
            "a backed-up directory's copy is itself a directory on disk, or this test proves \
             nothing about reading that shape back as `is_dir`"
        );
        assert!(
            absent_entry.fingerprint.is_none(),
            "an absent path's on-disk `\"absent\"` marker must read back as no fingerprint, \
             not as a real one"
        );
        assert!(
            !absent_entry.is_dir,
            "an absent path has no relative copy on disk and must never read as a directory"
        );
    }

    #[test]
    fn a_backup_whose_last_full_flush_fails_is_refused_or_undo_trusts_a_copy_a_power_cut_can_lose()
    {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();
        // With this folder in place, the last flush is the only full one.
        fs::create_dir_all(&store.backups_root).unwrap();
        let skill = tmp.path().join("skills").join("alpha");
        fs::create_dir_all(skill.join("nested")).unwrap();
        fs::write(skill.join("SKILL.md"), b"top").unwrap();
        fs::write(skill.join("nested").join("more.md"), b"nested").unwrap();
        let failing = skill_studio_core::testing::FailingFs::wrap(Arc::new(crate::RealFs::new()));
        failing.fail_next_fsops_fsync_dir();
        store.fs = Arc::new(failing);

        let id = EventId::from_ulid(ulid::Ulid::generate());
        let result = store.backup_paths(&guard, &id, std::slice::from_ref(&skill));
        assert!(
            store
                .backup_dir_for(&id)
                .join("0-alpha/nested/more.md")
                .exists(),
            "the flush that failed must be the one after the copy"
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::Io);
        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM backup_targets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0, "no row may name a backup that is not durable");
    }

    #[test]
    fn backup_over_the_size_cap_is_refused_before_any_copy_or_fills_the_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let skill = tmp.path().join("skills").join("big");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), b"small").unwrap();
        fs::File::create(skill.join("blob.bin"))
            .unwrap()
            .set_len(MAX_BACKUP_BYTES + 1)
            .unwrap();

        let id = EventId::from_ulid(ulid::Ulid::generate());
        let error = store
            .backup_paths(&guard, &id, std::slice::from_ref(&skill))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(
            !store.backup_dir_for(&id).exists(),
            "a refused backup must not leave a partial copy behind"
        );
    }

    #[test]
    fn read_backup_files_walks_every_file_under_a_backed_up_dir_or_returns_none_of_them() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = scope_for(tmp.path());
        let guard = guard_for(tmp.path(), &scope);
        let db_path = tmp.path().join("history").join("events.sqlite3");
        let mut store = SqliteHistoryStore::open(&db_path).unwrap();

        let present_dir = tmp.path().join("skills").join("alpha");
        fs::create_dir_all(present_dir.join("nested")).unwrap();
        fs::write(present_dir.join("SKILL.md"), b"top").unwrap();
        fs::write(present_dir.join("nested").join("more.md"), b"nested").unwrap();

        let id = EventId::from_ulid(ulid::Ulid::generate());
        let written = store
            .backup_paths(&guard, &id, std::slice::from_ref(&present_dir))
            .unwrap();
        let entry = &written.entries[0];

        let mut files = store
            .read_backup_files(&written.backup_dir, &entry.relative)
            .unwrap();
        files.sort_by(|a, b| a.relative.cmp(&b.relative));
        let names: Vec<_> = files.iter().map(|f| f.relative.clone()).collect();
        assert_eq!(
            names,
            vec![
                PathBuf::from("SKILL.md"),
                PathBuf::from("nested").join("more.md"),
            ],
            "read_backup_files must walk every file under the backed-up directory, not return \
             none of them"
        );
        assert_eq!(
            files
                .iter()
                .find(|f| f.relative == Path::new("SKILL.md"))
                .unwrap()
                .bytes,
            b"top",
            "each entry's bytes must be the real file contents, not a placeholder"
        );
    }
}
