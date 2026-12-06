// ============================================================================
// Skills Module - event_store
// Append-only log of every mutating operation Skill Studio performs
// (install/remove/park/harness-disable/etc.), plus the byte backups those
// mutations displace. Every mutating command follows the same five phases:
// allocate an id, back up anything about to be destroyed, record a
// `pending` row, perform the mutation, then `finish` the row `done` or
// `failed`. A crash leaves a `pending` row that `reconcile_at_startup`
// flips to `interrupted` on the next launch, so nothing silently vanishes.
//
// Restore semantics: each restorable event's `inverse` JSON is a tagged
// `InverseOp` carrying `pre_fingerprint` (the state the destination had
// *before* the original mutation - what restoring should bring back) and
// `post_fingerprint` (the state the mutation *left behind* - what the
// filesystem should still look like right before a restore runs). The
// drift guard in `restore` compares the destination's live fingerprint
// against `post_fingerprint`; a mismatch means something touched the path
// since the event, and restore refuses unless `force`. Restore is itself a
// mutation: before applying the inverse it backs up whatever currently sits
// at the destination (drifted or not) under its own event id and inserts a
// `restore` event with its own `RestoreBackup` inverse. Most restore events
// can themselves be restored. A caller can mark one non-restorable when
// recreating bytes cannot recreate the matching ownership metadata.
// ============================================================================

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use skill_studio_core::events::EventStatus as CoreEventStatus;
use skill_studio_host::{
    open_confined_child, write_confined_file, ConfinedDir, GuardedHistoryConnection,
};

use super::undo_files::{canonical_undo_parent, UndoPath};

const UNDO_LINKED_PARENTS: &str = "undo_linked_parents";

#[cfg(test)]
type HistoryObserver = Box<dyn Fn(&str) + Send>;

/// Owns the event store connection plus the app data dir its backups live
/// under (`<app_data>/backups/<event-id>/`).
///
/// `journal` is `skill-studio-core`'s reference [`Journal`] implementation
/// (unit 1.2), rooted at `<app_data>/journal`: this struct is the host
/// implementation of that port, in place of a separate desktop-only
/// concept - see the `impl Journal for EventStore` below, which delegates
/// every method straight to `self.journal` rather than reimplementing
/// plan/step/backup storage on `SQLite`. `FsJournal` already gets the
/// manifest-before-plan durability order right and is exercised by
/// `skill-studio-core`'s own journal tests; a second, SQLite-backed
/// implementation here would only duplicate that logic, untested. Nothing
/// here reroutes the five-phase `events` table write path above through it
/// yet - that adoption is a later slice (see
/// `docs/flows.md`) - but `lib.rs`'s startup
/// reconciliation now calls `skill_studio_core::journal::reconcile`
/// against this store directly.
pub struct EventStore {
    pub conn: GuardedHistoryConnection,
    pub app_data: PathBuf,
    journal: skill_studio_core::journal::FsJournal,
    #[cfg(test)]
    pub(crate) observe_history: Option<HistoryObserver>,
}

impl EventStore {
    /// Opens `<app_data>/events.sqlite3`, creating `app_data` if needed.
    /// Kept for tests and anything that has never had a shared history
    /// database to migrate onto; the real app calls [`Self::open_with_db`]
    /// so its backups still live under `app_data` while the connection
    /// itself points at the core's shared history file.
    pub fn open(app_data: &Path) -> Result<Self, String> {
        Self::open_with_db(app_data, &app_data.join("events.sqlite3"))
    }

    /// Opens `db_path` as the event log, while still rooting backups and the
    /// journal under `app_data` - the split that lets the desktop keep its
    /// own backup/journal directories after its event *table* moved onto the
    /// core's shared `<data_root>/history/events.sqlite3` (`core_runtime::
    /// history_db_path`), so Activity and Undo see every core `ops` mutation
    /// alongside the desktop's own.
    pub fn open_with_db(app_data: &Path, db_path: &Path) -> Result<Self, String> {
        let conn = GuardedHistoryConnection::open(db_path, Some(app_data))
            .map_err(|error| error.to_string())?;
        let journal = skill_studio_core::journal::FsJournal::new(
            app_data.join("journal"),
            std::sync::Arc::new(skill_studio_host::RealFs::new()),
        );
        Ok(Self {
            conn,
            app_data: app_data.to_path_buf(),
            journal,
            #[cfg(test)]
            observe_history: None,
        })
    }

    /// Import the pre-shared desktop database into the current history.
    pub fn import_legacy_events(&self) -> Result<usize, String> {
        self.conn.import_legacy_events(&self.app_data)
    }

    fn bind_backup(&self, id: &str) -> Result<UndoPath, String> {
        if Path::new(id).file_name() != Some(OsStr::new(id)) {
            return Err("Invalid backup event ID".into());
        }
        let app_data = self.app_data.canonicalize().map_err(|e| e.to_string())?;
        let path = app_data.join("backups").join(id);
        UndoPath::bind(&path).map_err(|e| format!("Could not bind backup {}: {e}", path.display()))
    }

    /// Copies each existing entry into its event backup, preserving its literal
    /// symlinks and recording the original path and fingerprint in the manifest.
    pub fn backup_paths(&self, id: &str, paths: &[PathBuf]) -> Result<BackupManifest, String> {
        Self::write_backup(id, paths, &self.bind_backup(id)?, |path, dir, name| {
            let parent = path.parent().ok_or("Backup path has no parent")?;
            let name_on_disk = path.file_name().ok_or("Backup path has no file name")?;
            let physical = parent
                .canonicalize()
                .map_err(|e| e.to_string())?
                .join(name_on_disk);
            UndoPath::bind(&physical)
                .and_then(|source| source.backup_to(dir, name))
                .map_err(|e| format!("Failed to back up {}: {e}", path.display()))
        })
    }

    fn write_backup(
        id: &str,
        paths: &[PathBuf],
        backup: &UndoPath,
        copy: impl Fn(&Path, &ConfinedDir, &str) -> Result<(), String>,
    ) -> Result<BackupManifest, String> {
        let root = backup
            .parent(true)
            .map_err(|e| format!("Failed to open backups: {e}"))?;
        root.create_dir(id)
            .map_err(|e| format!("Failed to create backup {id}: {e}"))?;
        let dir = open_confined_child(&root, id.as_ref())
            .map_err(|e| format!("Failed to open backup {id}: {e}"))?;
        let mut manifest = BackupManifest::default();
        for (i, path) in paths.iter().enumerate() {
            let fingerprint = fingerprint_path(path);
            let relative_path = if fingerprint == "absent" {
                String::new()
            } else {
                let basename = path.file_name().map_or_else(
                    || format!("path-{i}"),
                    |name| name.to_string_lossy().into_owned(),
                );
                let relative = format!("{i}-{basename}");
                copy(path, &dir, &relative)?;
                relative
            };
            manifest.entries.insert(
                path.to_string_lossy().into_owned(),
                BackupEntry {
                    relative_path,
                    fingerprint,
                },
            );
        }
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| format!("Failed to serialize backup manifest: {e}"))?;
        write_confined_file(&dir, OsStr::new("manifest.json"), &json)
            .map_err(|e| format!("Failed to write backup {id} manifest: {e}"))?;
        Ok(manifest)
    }

    /// Inserts a `pending` row for `id`.
    pub fn record(&self, id: &str, draft: &EventDraft) -> Result<(), String> {
        #[cfg(test)]
        if let Some(observe) = &self.observe_history {
            observe("record");
        }
        let ts = Utc::now().to_rfc3339();
        let payload_json = serde_json::to_string(&draft.payload)
            .map_err(|e| format!("Failed to serialize payload: {e}"))?;
        let mut inverse_value = draft.inverse.clone();
        if let Some(json) = &mut inverse_value {
            if let Ok(inverse) = serde_json::from_value::<InverseOp>(json.clone()) {
                let parents: BTreeMap<_, _> = inverse
                    .touched_paths()
                    .into_iter()
                    .filter_map(|path| {
                        let parent = path.parent()?;
                        let physical = canonical_undo_parent(parent).ok()?;
                        (physical != parent).then_some((path, physical))
                    })
                    .collect();
                if let Some(object) = json.as_object_mut() {
                    object.remove(UNDO_LINKED_PARENTS);
                    if !parents.is_empty() {
                        object.insert(
                            UNDO_LINKED_PARENTS.to_string(),
                            serde_json::to_value(parents)
                                .map_err(|e| format!("Failed to record Undo link parents: {e}"))?,
                        );
                    }
                }
            }
        }
        let inverse_json = inverse_value
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| format!("Failed to serialize inverse: {e}"))?;
        let harness = draft
            .harness
            .as_deref()
            .map(skill_studio_core::identity::AgentId::parse_harness)
            .transpose()
            .map_err(|error| error.to_string())?
            .map(|id| id.to_string());
        self.conn
            .execute(
                "INSERT INTO events
                    (id, ts, kind, skill, harness, scope, project_path, payload, inverse, backup_dir, status, reverted_by, restorable)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', NULL, ?11)",
                params![
                    id,
                    ts,
                    draft.kind,
                    draft.skill,
                    harness,
                    draft.scope,
                    draft.project_path,
                    payload_json,
                    inverse_json,
                    draft.backup_dir,
                    draft.restorable,
                ],
            )
            .map_err(|e| format!("Failed to insert event {id}: {e}"))?;
        Ok(())
    }

    /// Settles `id` as `done` or `failed` under the shared row lifecycle in
    /// `skill_studio_core::events::EventStatus::settle`.
    pub fn finish(&self, id: &str, status: EventStatus) -> Result<(), String> {
        #[cfg(test)]
        if let Some(observe) = &self.observe_history {
            observe("finish");
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("Failed to start finishing event {id}: {e}"))?;
        let current: String = tx
            .query_row(
                "SELECT status FROM events WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("Failed to read event {id}: {e}"))?
            .ok_or_else(|| format!("No event {id} to finish"))?;
        let settled = CoreEventStatus::parse(&current)
            .ok_or_else(|| format!("Event {id} has unknown status {current}"))?
            .settle(status.into())
            .map_err(|e| format!("Event {id}: {}", e.message))?;
        tx.execute(
            "UPDATE events SET status = ?1 WHERE id = ?2",
            params![settled.as_str(), id],
        )
        .map_err(|e| format!("Failed to update event {id}: {e}"))?;
        tx.commit()
            .map_err(|e| format!("Failed to finish event {id}: {e}"))
    }

    /// Runs the shared retention policy before the writer releases its lease.
    /// Cleanup errors leave durable expiry records for the startup retry.
    pub fn retain_backups(&self, guard: &skill_studio_core::ports::ExclusiveGuard) {
        let Some(db_path) = self.conn.path() else {
            return;
        };
        let opener = skill_studio_host::SqliteHistoryOpener::new(db_path)
            .with_backup_roots(vec![self.app_data.join("backups")]);
        if let Err(error) = opener.retain_backups(
            guard,
            chrono::Utc::now(),
            skill_studio_core::backup_retention::BackupRetentionScope::All,
        ) {
            eprintln!("[backup_retention] cleanup deferred: {error}");
        }
        if let Err(error) =
            skill_studio_core::journal::trim_backups(self, guard, chrono::Utc::now())
        {
            eprintln!("[backup_retention] plan cleanup deferred: {error}");
        }
    }

    /// Looks up one event row by id.
    pub fn get(&self, id: &str) -> Result<Option<EventRow>, String> {
        self.get_event(id)
    }

    fn get_event(&self, id: &str) -> Result<Option<EventRow>, String> {
        #[cfg(test)]
        if let Some(observe) = &self.observe_history {
            observe("read");
        }
        self.conn
            .query_row("SELECT * FROM events WHERE id = ?1", params![id], row_from)
            .optional()
            .map_err(|e| format!("Failed to query event {id}: {e}"))
    }

    /// Interrupted deterministic frontmatter repairs that startup can finish
    /// from their backend-generated, fingerprint-bound intent. Both the
    /// desktop's `apply_skill_frontmatter_repair` and the core's
    /// `ops::fix_skill` write `kind = 'repair_skill_frontmatter'`, but only
    /// the desktop's payload carries `proposed_content_fingerprint` - the
    /// core's `fix_skill` payload shape is not something this recovery loop
    /// (desktop-only, driven by `lib.rs`) knows how to parse, so a core row
    /// here would fail rather than recover.
    pub fn interrupted_frontmatter_repair_events(&self) -> Result<Vec<EventRow>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT * FROM events
                 WHERE status = 'interrupted' AND kind = 'repair_skill_frontmatter'
                   AND json_extract(payload, '$.proposed_content_fingerprint') IS NOT NULL
                 ORDER BY rowid ASC",
            )
            .map_err(|e| format!("Failed to prepare frontmatter repair recovery query: {e}"))?;
        let rows = stmt
            .query_map([], row_from)
            .map_err(|e| format!("Failed to query interrupted frontmatter repairs: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to read interrupted frontmatter repair: {e}"))
    }

    /// Settles each pending event once. A confirmed repair can finish; other
    /// operations stay interrupted, and a repair that never reached its file
    /// records that it has nothing to undo.
    pub fn reconcile_at_startup(
        &self,
        settle: impl Fn(&EventRow) -> Result<skill_studio_core::events::PendingRepair, String>,
    ) -> Result<Vec<EventRow>, String> {
        let mut statement = self
            .conn
            .prepare("SELECT * FROM events WHERE status = 'pending'")
            .map_err(|e| format!("Failed to prepare pending query: {e}"))?;
        let mut rows = statement
            .query_map([], row_from)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|e| format!("Failed to read pending events: {e}"))?;
        for row in &mut rows {
            let settled = settle(row)?;
            if settled == skill_studio_core::events::PendingRepair::NeverApplied {
                row.payload[skill_studio_core::events::ROLLED_BACK_PAYLOAD_KEY] = true.into();
                self.patch_event_payload(&row.id, &row.payload)?;
            }
            let status = if settled == skill_studio_core::events::PendingRepair::Completed {
                "done"
            } else {
                "interrupted"
            };
            self.conn
                .execute(
                    "UPDATE events SET status = ?1 WHERE id = ?2",
                    params![status, row.id],
                )
                .map_err(|e| format!("Failed to settle event {}: {e}", row.id))?;
            status.clone_into(&mut row.status);
        }
        Ok(rows)
    }

    /// Replaces an already-recorded event payload. Independent copy records
    /// intent first, then fills fingerprints, Copy ownership, and any
    /// whole-root conversion id once those values exist.
    pub(crate) fn patch_event_payload(&self, id: &str, payload: &Value) -> Result<(), String> {
        let json = serde_json::to_string(payload)
            .map_err(|e| format!("Failed to serialize payload for {id}: {e}"))?;
        self.conn
            .execute(
                "UPDATE events SET payload = ?1 WHERE id = ?2",
                params![json, id],
            )
            .map_err(|e| format!("Failed to patch payload for {id}: {e}"))?;
        Ok(())
    }

    /// Patches an already-recorded event's `inverse.post_fingerprint` once
    /// the state its mutation left behind is known, for multi-step
    /// mutations (record pending, mutate, then learn the post-fingerprint).
    pub(crate) fn patch_inverse_post_fingerprint(
        &self,
        id: &str,
        post_fp: &str,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(observe) = &self.observe_history {
            observe("patch");
        }
        let row = self
            .get_event(id)?
            .ok_or_else(|| format!("Event {id} vanished before its inverse could be patched"))?;
        let mut inverse = row
            .inverse
            .ok_or_else(|| format!("Event {id} has no inverse to patch"))?;
        if let Some(obj) = inverse.as_object_mut() {
            obj.insert(
                "post_fingerprint".to_string(),
                Value::String(post_fp.to_string()),
            );
        }
        let json = serde_json::to_string(&inverse)
            .map_err(|e| format!("Failed to serialize patched inverse: {e}"))?;
        self.conn
            .execute(
                "UPDATE events SET inverse = ?1 WHERE id = ?2",
                params![json, id],
            )
            .map_err(|e| format!("Failed to patch inverse for {id}: {e}"))?;
        Ok(())
    }

    /// Records `root` as a harness skills dir that Skill Studio converted
    /// to per-skill links mirroring `shared_root` (see the spec's
    /// `explode_shared_dir`). Idempotent: re-registering updates the row.
    pub fn register_materialized_root(
        &self,
        root: &Path,
        harness: &str,
        shared_root: &Path,
        created_by: &str,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO materialized_roots (root_path, harness, shared_root, created_by)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(root_path) DO UPDATE SET
                    harness = excluded.harness,
                    shared_root = excluded.shared_root,
                    created_by = excluded.created_by",
                params![
                    root.to_string_lossy(),
                    harness,
                    shared_root.to_string_lossy(),
                    created_by,
                ],
            )
            .map_err(|e| format!("Failed to register converted folder link: {e}"))?;
        Ok(())
    }

    pub fn materialized_root(&self, root: &Path) -> Result<Option<MaterializedRoot>, String> {
        self.conn
            .query_row(
                "SELECT root_path, harness, shared_root, created_by FROM materialized_roots WHERE root_path = ?1",
                params![root.to_string_lossy()],
                |row| {
                    Ok(MaterializedRoot {
                        root_path: row.get(0)?,
                        harness: row.get(1)?,
                        shared_root: row.get(2)?,
                        created_by: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|e| format!("Failed to query converted folder link: {e}"))
    }

    pub fn set_materialized_disabled(
        &self,
        root: &Path,
        skill: &str,
        disabled: bool,
    ) -> Result<(), String> {
        if disabled {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO materialized_disabled (root_path, skill) VALUES (?1, ?2)",
                    params![root.to_string_lossy(), skill],
                )
                .map_err(|e| format!("Failed to disable {skill}: {e}"))?;
        } else {
            self.conn
                .execute(
                    "DELETE FROM materialized_disabled WHERE root_path = ?1 AND skill = ?2",
                    params![root.to_string_lossy(), skill],
                )
                .map_err(|e| format!("Failed to re-enable {skill}: {e}"))?;
        }
        Ok(())
    }

    pub fn materialized_disabled(&self, root: &Path) -> Result<Vec<String>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT skill FROM materialized_disabled WHERE root_path = ?1")
            .map_err(|e| format!("Failed to prepare disabled query: {e}"))?;
        let mapped = stmt
            .query_map(params![root.to_string_lossy()], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|e| format!("Failed to query disabled skills: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to read disabled row: {e}"))?;
        Ok(mapped)
    }
}

/// `EventStore` is the host implementation of `skill-studio-core`'s
/// `Journal` port; every method just forwards to the `FsJournal` it already
/// owns (see the doc comment on the struct for why) and never touches
/// `self.conn` - the `rusqlite::Connection` this struct also owns is
/// untouched by this impl, which is why `Journal`'s `Send`-only bound (no
/// `Sync`) costs this struct nothing despite `Connection` itself being
/// `!Sync`.
impl skill_studio_core::ports::Journal for EventStore {
    fn begin(
        &self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        plan: &skill_studio_core::ports::PlanRecord,
    ) -> Result<(), skill_studio_core::error::CoreError> {
        skill_studio_core::ports::Journal::begin(&self.journal, guard, plan)
    }

    fn record_step(
        &self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::PlanId,
        step: skill_studio_core::ports::PlanStep,
    ) -> Result<(), skill_studio_core::error::CoreError> {
        skill_studio_core::ports::Journal::record_step(&self.journal, guard, id, step)
    }

    fn record_recovery_failure(
        &self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::PlanId,
        error: &str,
    ) -> Result<(), skill_studio_core::error::CoreError> {
        skill_studio_core::ports::Journal::record_recovery_failure(&self.journal, guard, id, error)
    }

    fn finish(
        &self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::PlanId,
        status: skill_studio_core::ports::PlanStatus,
    ) -> Result<(), skill_studio_core::error::CoreError> {
        skill_studio_core::ports::Journal::finish(&self.journal, guard, id, status)
    }

    fn all(
        &self,
    ) -> Result<Vec<skill_studio_core::ports::PlanRecord>, skill_studio_core::error::CoreError>
    {
        skill_studio_core::ports::Journal::all(&self.journal)
    }

    fn pending(
        &self,
    ) -> Result<Vec<skill_studio_core::ports::PlanRecord>, skill_studio_core::error::CoreError>
    {
        skill_studio_core::ports::Journal::pending(&self.journal)
    }

    fn remove_backup(
        &self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::PlanId,
        relative: &str,
    ) -> Result<(), skill_studio_core::error::CoreError> {
        skill_studio_core::ports::Journal::remove_backup(&self.journal, guard, id, relative)
    }

    fn write_backup(
        &self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::PlanId,
        relative: &str,
        bytes: &[u8],
    ) -> Result<(), skill_studio_core::error::CoreError> {
        skill_studio_core::ports::Journal::write_backup(&self.journal, guard, id, relative, bytes)
    }

    fn read_backup(
        &self,
        id: &skill_studio_core::identity::PlanId,
        relative: &str,
    ) -> Result<Vec<u8>, skill_studio_core::error::CoreError> {
        skill_studio_core::ports::Journal::read_backup(&self.journal, id, relative)
    }
}

fn row_from(row: &rusqlite::Row) -> rusqlite::Result<EventRow> {
    let payload_str: String = row.get("payload")?;
    let inverse_str: Option<String> = row.get("inverse")?;
    Ok(EventRow {
        id: row.get("id")?,
        ts: row.get("ts")?,
        kind: row.get("kind")?,
        skill: row.get("skill")?,
        harness: row.get("harness")?,
        scope: row.get("scope")?,
        project_path: row.get("project_path")?,
        payload: serde_json::from_str(&payload_str).unwrap_or(Value::Null),
        inverse: inverse_str.map(|s| serde_json::from_str(&s).unwrap_or(Value::Null)),
        backup_dir: row.get("backup_dir")?,
        status: row.get("status")?,
        reverted_by: row.get("reverted_by")?,
        restorable: row.get("restorable")?,
    })
}

/// A fresh, sortable-by-time event id. No DB access.
pub fn allocate_id() -> String {
    ulid::Ulid::generate().to_string()
}

/// Content fingerprint for drift detection and backup verification:
/// `"absent"` when nothing exists at `path` (checked via `symlink_metadata`
/// so a broken symlink still fingerprints as present), a SHA-256 of the
/// literal target string for a symlink, of the bytes for a file, and of the
/// sorted `(name, entry-fingerprint)` pairs for a directory (so a rename
/// inside a directory changes its fingerprint even if total bytes match).
pub fn fingerprint_path(path: &Path) -> String {
    fingerprint_path_checked(path)
        .ok()
        .flatten()
        .unwrap_or_else(|| "absent".to_string())
}

pub fn fingerprint_path_checked(path: &Path) -> std::io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(_) => hash_entry(path).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn hash_entry(path: &Path) -> std::io::Result<String> {
    skill_studio_host::hash_entry(path)
}

/// Manifest written alongside a backup: original absolute path -> where its
/// bytes live inside the backup dir, plus its fingerprint at backup time.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct BackupManifest {
    pub entries: std::collections::BTreeMap<String, BackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupEntry {
    /// Path relative to the backup dir; empty when the original was absent.
    pub relative_path: String,
    pub fingerprint: String,
}

/// Forward-mutation data for a not-yet-written event row.
#[derive(Debug, Clone)]
pub struct EventDraft {
    pub kind: String,
    pub skill: String,
    pub harness: Option<String>,
    pub scope: Option<String>,
    pub project_path: Option<String>,
    pub payload: Value,
    pub inverse: Option<Value>,
    /// Relative to `app_data`, e.g. `"backups/<id>"`.
    pub backup_dir: Option<String>,
    pub restorable: bool,
}

#[derive(Clone, Copy)]
pub enum EventStatus {
    Done,
    Failed,
}

impl From<EventStatus> for CoreEventStatus {
    fn from(status: EventStatus) -> Self {
        match status {
            EventStatus::Done => CoreEventStatus::Done,
            EventStatus::Failed => CoreEventStatus::Failed,
        }
    }
}

/// One row of the `events` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRow {
    pub id: String,
    pub ts: String,
    pub kind: String,
    pub skill: String,
    pub harness: Option<String>,
    pub scope: Option<String>,
    pub project_path: Option<String>,
    pub payload: Value,
    pub inverse: Option<Value>,
    pub backup_dir: Option<String>,
    pub status: String,
    pub reverted_by: Option<String>,
    pub restorable: bool,
}

/// How to undo one event. `pre_fingerprint` is the destination's
/// fingerprint before the forward mutation ran (what restoring recreates);
/// `post_fingerprint` is the fingerprint the mutation left behind (what the
/// drift guard checks the live filesystem against before restoring). It is
/// `Option` because it's only known once the forward mutation completes -
/// `record` writes it as `None` and the caller patches it in after phase 4
/// with `patch_inverse_post_fingerprint`. The core's `restore_event` reads
/// these shapes when it undoes a row the desktop wrote.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum InverseOp {
    /// Undo of a deleted symlink: recreate `link` pointing at `target`.
    RecreateSymlink {
        link: PathBuf,
        target: PathBuf,
        pre_fingerprint: String,
        post_fingerprint: Option<String>,
    },
    /// Undo of a created symlink (`pre_fingerprint` is `"absent"`): remove
    /// `link`, but only if it is still a symlink.
    RemoveSymlink {
        link: PathBuf,
        pre_fingerprint: String,
        post_fingerprint: Option<String>,
    },
    /// Undo of a rename: move `from` back to `to`.
    MoveBack {
        from: PathBuf,
        to: PathBuf,
        pre_fingerprint: String,
        post_fingerprint: Option<String>,
    },
    /// Undo of any mutation that backed up the destination first: copy its
    /// bytes back out of the original event's backup dir.
    RestoreBackup {
        path: PathBuf,
        pre_fingerprint: String,
        post_fingerprint: Option<String>,
    },
    /// The inverse that pre-release desktop builds wrote for
    /// `distribute_from_shared`: `shared_dir` came from the event's backup,
    /// `copies` were the real folders it made, and `symlinks` the links it
    /// removed. No released build undoes it; the shape stays so old rows
    /// still parse and list in Activity.
    UndistributeFromShared {
        shared_dir: PathBuf,
        copies: Vec<PathBuf>,
        copy_fingerprints: Vec<String>,
        symlinks: Vec<(PathBuf, PathBuf)>,
        pre_fingerprint: String,
        post_fingerprint: Option<String>,
    },
}

impl InverseOp {
    fn destination(&self) -> &Path {
        match self {
            InverseOp::RecreateSymlink { link, .. } | InverseOp::RemoveSymlink { link, .. } => link,
            InverseOp::MoveBack { to, .. } => to,
            InverseOp::RestoreBackup { path, .. } => path,
            InverseOp::UndistributeFromShared { shared_dir, .. } => shared_dir,
        }
    }

    fn touched_paths(&self) -> Vec<&Path> {
        let mut paths = vec![self.destination()];
        match self {
            Self::MoveBack { from, .. } => paths.push(from),
            Self::UndistributeFromShared {
                copies, symlinks, ..
            } => {
                paths.extend(copies.iter().map(PathBuf::as_path));
                paths.extend(symlinks.iter().map(|(link, _)| link.as_path()));
            }
            _ => {}
        }
        paths
    }
}

/// A harness skills dir Skill Studio converted to per-skill links mirroring
/// a shared root (see the spec's `explode_shared_dir` / Materialize).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterializedRoot {
    pub root_path: String,
    pub harness: String,
    pub shared_root: String,
    pub created_by: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> EventStore {
        EventStore::open(&dir.join("app_data")).expect("open store")
    }

    fn draft(
        kind: &str,
        skill: &str,
        payload: Value,
        inverse: Option<Value>,
        backup_dir: Option<String>,
    ) -> EventDraft {
        EventDraft {
            kind: kind.to_string(),
            skill: skill.to_string(),
            harness: Some("claude-code".to_string()),
            scope: Some("global".to_string()),
            project_path: None,
            payload,
            inverse,
            backup_dir,
            restorable: true,
        }
    }

    /// Given a plan recorded through `EventStore`'s `Journal` impl and left
    /// `Pending` (a simulated crash - the plan writer is dropped without
    /// `finish`), when `skill_studio_core::journal::reconcile` runs against
    /// `&store`, then the plan's row is left `Reversed`, not deleted; on
    /// failure the panic names the plan left open.
    #[test]
    fn desktop_event_store_reverses_a_pending_core_plan_at_startup_or_names_the_plan_left_open() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());

        let root_path = tmp.path().join("skills_root");
        fs::create_dir_all(&root_path).unwrap();
        fs::write(root_path.join("target.txt"), b"hi").unwrap();
        let fs_port: std::sync::Arc<dyn skill_studio_core::ports::ScopeFs> =
            std::sync::Arc::new(skill_studio_host::RealFs::new());
        let root = skill_studio_core::fsops::Root::open(fs_port.as_ref(), root_path.clone())
            .expect("open root");

        let lease_dir = tmp.path().join("lease");
        fs::create_dir_all(&lease_dir).unwrap();
        let lease = skill_studio_host::FileLease::new(lease_dir);
        let handle = skill_studio_core::ports::LeaseProvider::acquire(
            &lease,
            &[skill_studio_core::ports::LeaseKey {
                canonical_root: root_path.canonicalize().unwrap(),
            }],
            skill_studio_core::ports::LeaseMode::Exclusive,
            std::time::Duration::from_secs(5),
        )
        .expect("acquire exclusive lease");
        let guard = skill_studio_core::ports::ExclusiveGuard::from_handle(handle);

        let plan = skill_studio_core::journal::PlanWriter::begin(
            &store,
            &guard,
            skill_studio_core::identity::PlanId("01PLANDESKTOPTEST000000001".into()),
            Utc::now(),
            "desktop reconcile test",
            root_path.clone(),
            Vec::new(),
        )
        .expect("begin plan");

        skill_studio_core::fsops::link(&root, &plan, Path::new("link"), Path::new("target.txt"))
            .expect("link");

        let id = plan.id().clone();
        drop(plan); // simulated crash: never call finish

        let report = skill_studio_core::journal::reconcile(&store, &guard, fs_port.as_ref())
            .expect("reconcile");
        assert!(
            report.reversed.contains(&id),
            "plan {id:?} must be reversed by startup reconciliation; report was {report:?}"
        );

        let record = skill_studio_core::ports::Journal::all(&store)
            .expect("read plans back")
            .into_iter()
            .find(|p| p.id == id)
            .expect("the plan begun above must still exist as a row, never deleted");
        assert_eq!(
            record.status,
            skill_studio_core::ports::PlanStatus::Reversed,
            "row must be left Reversed, naming the plan otherwise left open"
        );
    }

    /// Event history: a row settles once. Startup recovery may settle an
    /// `interrupted` row, and may rerun, but a `done` row must not turn
    /// `failed` later.
    /// Fails if a second `finish` overwrites a settled status (History would
    /// show a finished install as failed) or if recovery cannot settle an
    /// interrupted row.
    #[test]
    fn an_event_settles_once_and_recovery_settles_interrupted_rows_or_names_the_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        let status_of = |id: &str| store.get(id).unwrap().unwrap().status;

        let done = allocate_id();
        store
            .record(
                &done,
                &draft("install", "alpha", serde_json::json!({}), None, None),
            )
            .unwrap();
        store.finish(&done, EventStatus::Done).unwrap();
        store
            .finish(&done, EventStatus::Done)
            .expect("a rerun recovery settles the same status again");
        let second = store.finish(&done, EventStatus::Failed);
        assert!(second.is_err(), "a settled row accepted a second finish");
        assert_eq!(status_of(&done), "done");

        let interrupted = allocate_id();
        store
            .record(
                &interrupted,
                &draft("install", "beta", serde_json::json!({}), None, None),
            )
            .unwrap();
        store
            .reconcile_at_startup(|_| Ok(skill_studio_core::events::PendingRepair::Unknown))
            .unwrap();
        assert_eq!(status_of(&interrupted), "interrupted");
        store.finish(&interrupted, EventStatus::Failed).unwrap();
        assert_eq!(status_of(&interrupted), "failed");

        assert!(store.finish("no-such-event", EventStatus::Done).is_err());
    }

    #[test]
    fn record_get_roundtrip_preserves_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());

        let id1 = allocate_id();
        store
            .record(
                &id1,
                &draft("install", "alpha", serde_json::json!({"n": 1}), None, None),
            )
            .unwrap();
        store.finish(&id1, EventStatus::Done).unwrap();

        let id2 = allocate_id();
        store
            .record(
                &id2,
                &draft("remove", "alpha", serde_json::json!({"n": 2}), None, None),
            )
            .unwrap();
        store.finish(&id2, EventStatus::Done).unwrap();

        let first = store.get(&id1).unwrap().unwrap();
        assert_eq!(first.kind, "install");
        assert_eq!(first.skill, "alpha");
        assert_eq!(first.payload, serde_json::json!({"n": 1}));
        assert_eq!(first.status, "done");
        assert_eq!(first.harness.as_deref(), Some("claude-code"));
        assert_eq!(first.scope.as_deref(), Some("global"));
        assert_eq!(store.get(&id2).unwrap().unwrap().kind, "remove");
    }

    #[test]
    fn schema_migration_defaults_existing_events_to_restorable() {
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path().join("app_data");
        fs::create_dir_all(&app_data).unwrap();
        let db_path = app_data.join("events.sqlite3");
        let connection = rusqlite::Connection::open(&db_path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE events (
                    id TEXT PRIMARY KEY, ts TEXT NOT NULL, kind TEXT NOT NULL,
                    skill TEXT NOT NULL, harness TEXT, scope TEXT, project_path TEXT,
                    payload TEXT NOT NULL, inverse TEXT, backup_dir TEXT,
                    status TEXT NOT NULL, reverted_by TEXT
                );
                INSERT INTO events VALUES
                    ('legacy', '2026-09-05T00:00:00Z', 'install', 'find-bugs', NULL,
                     NULL, NULL, '{}', NULL, NULL, 'done', NULL);",
            )
            .unwrap();
        drop(connection);

        let store = EventStore::open(&app_data).unwrap();
        assert!(store.get("legacy").unwrap().unwrap().restorable);
    }

    #[test]
    fn open_migrates_legacy_events_schema_without_backup_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path().join("app_data");
        fs::create_dir_all(&app_data).unwrap();
        let db_path = app_data.join("events.sqlite3");
        let legacy = rusqlite::Connection::open(&db_path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE events (
                    id TEXT PRIMARY KEY, ts TEXT NOT NULL, kind TEXT NOT NULL,
                    skill TEXT NOT NULL, harness TEXT, scope TEXT, project_path TEXT,
                    payload TEXT NOT NULL, inverse TEXT, status TEXT NOT NULL, reverted_by TEXT
                );
                INSERT INTO events (id, ts, kind, skill, payload, status)
                VALUES ('legacy', '2026-01-01T00:00:00Z', 'install', 'old', '{}', 'done');",
            )
            .unwrap();
        drop(legacy);

        let store = EventStore::open(&app_data).unwrap();
        let id = allocate_id();
        let backup_dir = format!("backups/{id}");
        store
            .record(
                &id,
                &draft(
                    "remove",
                    "new",
                    serde_json::json!({}),
                    None,
                    Some(backup_dir.clone()),
                ),
            )
            .unwrap();
        store.finish(&id, EventStatus::Done).unwrap();

        assert_eq!(
            store.get(&id).unwrap().unwrap().backup_dir.as_deref(),
            Some(backup_dir.as_str())
        );
        assert_eq!(store.get("legacy").unwrap().unwrap().backup_dir, None);
    }

    #[test]
    fn failed_event_keeps_status_and_backup_pending_flips_to_interrupted() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());

        let path = tmp.path().join(".agents/skills").join("gamma");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("SKILL.md"), b"gamma").unwrap();

        let failed_id = allocate_id();
        store
            .backup_paths(&failed_id, std::slice::from_ref(&path))
            .unwrap();
        store
            .record(
                &failed_id,
                &draft(
                    "remove",
                    "gamma",
                    serde_json::json!({}),
                    None,
                    Some(format!("backups/{failed_id}")),
                ),
            )
            .unwrap();
        store.finish(&failed_id, EventStatus::Failed).unwrap();

        assert_eq!(store.get(&failed_id).unwrap().unwrap().status, "failed");
        assert!(tmp
            .path()
            .join("app_data/backups")
            .join(&failed_id)
            .join("manifest.json")
            .exists());

        let pending_id = allocate_id();
        store
            .record(
                &pending_id,
                &draft("remove", "gamma", serde_json::json!({}), None, None),
            )
            .unwrap();

        let flipped = store
            .reconcile_at_startup(|_| Ok(skill_studio_core::events::PendingRepair::Unknown))
            .unwrap();
        assert_eq!(flipped.len(), 1);
        assert_eq!(flipped[0].id, pending_id);
        assert_eq!(flipped[0].status, "interrupted");
    }
}
