// ============================================================================
// Skills Module - event_commands
// Tauri IPC surface for the event store (docs/spec-event-store.md): listing
// History rows, restoring an event, and the Locations card's per-harness
// disable entry point for shared-folder skills (`skill_materialize`).
// `EventStoreState` wraps an `Option` rather than the bare `EventStore`
// because opening the database can fail (e.g. a locked or corrupt file) and
// the app should still start - every command surfaces that as an ordinary
// `Err` instead of panicking at startup.
// ============================================================================

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::agents::AgentId;
use super::event_store::{EventRow, EventStore};
use super::skill_dto::{Deployment, LifecycleTarget, SkillEventDto};
use super::skill_materialize;
use super::skill_path_validation::validate_skill_dir_name;
use super::skill_refresh::{self, SkillRefreshState, SkillSnapshot};
use super::write_lease::{WriteLease, WriteLeaseGuard};
use tauri::Manager;

pub struct EventStoreState(
    pub std::sync::Arc<Mutex<Option<EventStore>>>,
    std::sync::Arc<std::sync::OnceLock<StartupRecoveryOutcome>>,
);

#[derive(Debug)]
pub(crate) enum StartupRecoveryOutcome {
    Completed,
    Failed(String),
}

struct RecoveryReady(std::sync::Arc<std::sync::OnceLock<StartupRecoveryOutcome>>);

impl Drop for RecoveryReady {
    fn drop(&mut self) {
        let _ = self.0.set(StartupRecoveryOutcome::Failed(
            "Startup recovery stopped before it completed.".into(),
        ));
    }
}

impl EventStoreState {
    /// Recovery owns the store until it finishes. Commands wait on the outcome
    /// before taking any lease or locking the published store.
    pub fn with_recovery(
        store: Option<EventStore>,
        recover: impl FnOnce(&EventStore) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        let state = std::sync::Arc::new(Mutex::new(None));
        let worker_state = state.clone();
        let completed = std::sync::Arc::new(std::sync::OnceLock::new());
        let worker_completed = completed.clone();
        std::thread::Builder::new()
            .name("skill-studio-recovery".into())
            .spawn(move || {
                let _ready = RecoveryReady(worker_completed.clone());
                let outcome = match store.as_ref().map_or(Ok(()), recover) {
                    Ok(()) => StartupRecoveryOutcome::Completed,
                    Err(error) => {
                        eprintln!("[event_store] startup recovery failed: {error}");
                        StartupRecoveryOutcome::Failed(error)
                    }
                };
                if let Ok(mut published_store) = worker_state.lock() {
                    *published_store = store;
                    let _ = worker_completed.set(outcome);
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self(state, completed))
    }

    pub(crate) fn recovery_ready(
        &self,
    ) -> std::sync::Arc<std::sync::OnceLock<StartupRecoveryOutcome>> {
        self.1.clone()
    }
}

fn locked_store(
    state: &EventStoreState,
) -> Result<std::sync::MutexGuard<'_, Option<EventStore>>, String> {
    let guard = state
        .0
        .lock()
        .map_err(|error| format!("event store lock poisoned: {error}"))?;
    if let Some(StartupRecoveryOutcome::Failed(error)) = state.1.get() {
        return Err(format!("Startup recovery failed: {error}"));
    }
    Ok(guard)
}

/// `backup_dir` is written by both stores as the same relative shape
/// (`"backups/<id>"`), but resolved under different roots - the desktop's
/// `app_data` and the core's `<data_root>/history` - and a row's `kind`
/// alone cannot say which side wrote it (`repair_skill_frontmatter` has
/// live writers on both sides). Probing which root actually has the
/// manifest is the only reliable way to tell; `app_data` is checked first
/// since it is the common case (most backup-bearing kinds are desktop-only).
/// Returns `None` (as `backup_path`/dispatch-to-core fallback) when neither
/// root has the manifest, e.g. a stale or hand-edited row.
fn backup_root_for(app_data: &Path, data_root: &Path, backup_dir: &str) -> Option<PathBuf> {
    let desktop_root = app_data.join(backup_dir);
    if desktop_root.join("manifest.json").exists() {
        return Some(desktop_root);
    }
    let core_root = data_root.join("history").join(backup_dir);
    if core_root.join("manifest.json").exists() {
        return Some(core_root);
    }
    None
}

/// Old builds wrote `harness_disable` and `harness_enable` rows to switch a
/// skill off in an agent's own config. Undoing one, or a restore that points
/// at one, would put a config file back from a backup, so neither gets an
/// Undo button.
fn is_agent_config_event(store: &EventStore, row: &EventRow) -> bool {
    use skill_studio_core::events::UndoOrigin;
    UndoOrigin::from_row(&row.kind, &row.payload)
        .concerns_agent_settings(|id| {
            store
                .get(&id.0)
                .map(|row| row.map(|r| UndoOrigin::from_row(&r.kind, &r.payload)))
        })
        .unwrap_or(true)
}

/// `pub` (not `pub(crate)`) so `tests/undo_activity_history.rs` can check
/// exactly what `list_skill_events` would hand the renderer for a row,
/// without a `tauri::AppHandle`.
pub fn dto_from_row(
    store: &EventStore,
    home: &Path,
    data_root: &Path,
    row: EventRow,
) -> SkillEventDto {
    project_event(store, home, data_root, row, &std::cell::OnceCell::new())
}

fn project_event(
    store: &EventStore,
    home: &Path,
    data_root: &Path,
    row: EventRow,
    runtime: &std::cell::OnceCell<Result<skill_studio_core::ports::Runtime, String>>,
) -> SkillEventDto {
    let expired = skill_studio_core::backup_retention::backup_is_expired(&row.payload);
    let restorable = row.restorable
        && !expired
        && row.inverse.is_some()
        && row
            .payload
            .get(skill_studio_core::events::ROLLED_BACK_PAYLOAD_KEY)
            .is_none()
        && row.reverted_by.is_none()
        && matches!(row.status.as_str(), "done" | "failed" | "interrupted")
        && !is_agent_config_event(store, &row);
    let backup_path = row.backup_dir.as_ref().map(|dir| {
        backup_root_for(&store.app_data, data_root, dir)
            // Neither root has a manifest yet (e.g. a `pending`/`interrupted`
            // row whose backup write raced this read): fall back to the
            // desktop root, matching the old always-`app_data` behavior,
            // rather than surfacing a path that resolves nowhere.
            .unwrap_or_else(|| store.app_data.join(dir))
            .to_string_lossy()
            .into_owned()
    });
    let force_restorable = restorable
        && row.kind != "make_independent_copy"
        && (row.kind != "explode_shared_dir"
            || skill_materialize::restore_guard_for_explode(store, &row, home).is_ok());
    let drift = row
        .inverse
        .as_ref()
        .filter(|i| restorable && i["invocation_files"] == true)
        .map(|inverse| {
            runtime
                .get_or_init(|| {
                    super::core_runtime::build_runtime_write_at_with_search_dirs(
                        home,
                        data_root,
                        Vec::new(),
                    )
                })
                .as_ref()
                .ok()
                .and_then(|rt| {
                    skill_studio_core::ops_invocation::invocation_file_drift(rt, inverse).ok()
                })
                .unwrap_or(skill_studio_core::dto::DriftState::Unchecked)
        });
    SkillEventDto {
        drift,
        method: row
            .payload
            .get("method")
            .and_then(serde_json::Value::as_str)
            .filter(|method| *method == "unfork")
            .map(str::to_owned),
        pinned_commit: row
            .payload
            .get("pinned_commit")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        id: row.id,
        ts: row.ts,
        kind: row.kind,
        skill: row.skill,
        harness: row.harness,
        scope: row.scope,
        project_path: row.project_path,
        status: row.status,
        restorable,
        force_restorable,
        restore_unavailable_reason: expired
            .then(|| skill_studio_core::backup_retention::BACKUP_EXPIRED_REASON.to_owned()),
        reverted_by: row.reverted_by,
        backup_path,
    }
}

/// Lists events newest-first, for the Activity view's History section.
#[tauri::command]
pub async fn list_skill_events(
    trace: crate::timing_log::IpcTrace,
    limit: Option<usize>,
    skill: Option<String>,
    app: tauri::AppHandle,
) -> Result<Vec<SkillEventDto>, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "list_skill_events", move || {
        let event_store = app.state::<EventStoreState>();
        let guard = locked_store(&event_store)?;
        let store = guard.as_ref().ok_or("Event store is unavailable")?;
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let data_root = super::core_runtime::data_root();
        let rows = store.list(limit.unwrap_or(200), skill.as_deref())?;
        let runtime = std::cell::OnceCell::new();
        Ok(rows
            .into_iter()
            .map(|row| project_event(store, &home, &data_root, row, &runtime))
            .collect())
    })
    .await
}

/// Legacy desktop rows with no `backup_dir`, whose inverse only the
/// desktop's own `EventStore::restore` can apply: their
/// `InverseOp::RecreateSymlink`/`RemoveSymlink`/`MoveBack` uses the field
/// name `"link"`, which the core's restore does not recognize, and `make_independent_copy` has its own
/// bespoke restore path below. Old distribution and move-aside rows still
/// need this decoder. Core writes new move-aside restore events without an inverse.
///
/// Kinds that *do* carry a `backup_dir` (e.g. `repair_skill_frontmatter`,
/// which both the desktop's `apply_skill_frontmatter_repair` and the core's
/// `ops::fix_skill` write) are ambiguous by kind alone, since both sides
/// write the same `restore_backup` inverse shape - dispatch for those goes
/// by which root actually has the row's backup manifest (`backup_root_for`
/// in `restore_event_with_runtime`), not by this list.
const DESKTOP_OWNED_KINDS: &[&str] = &[
    "unlink_harness",
    "relink_harness",
    "explode_shared_dir",
    "materialize_then_disable",
    "reconcile_remove_stale_link",
    "repair_remove_link",
    "repair_relink_link",
    "make_independent_copy",
    "distribute_from_shared",
    "move_aside_disable",
    "move_aside_restore",
];

/// Walks a chain of `restore` rows back to the kind that actually owns the
/// inverse shape. A `restore` row's own `kind` is always `"restore"`
/// regardless of which store wrote the event it reverted, so dispatch has to
/// follow `payload.target_event` to the original mutation to decide which
/// side understands it. Falls back to the chain's last-seen kind (itself
/// `"restore"` for a broken chain, which the core's own `EventKind::Restore`
/// writer covers) rather than erroring, since a restore-of-a-restore is
/// still something one side or the other successfully wrote.
fn owning_restore_kind(store: &EventStore, row: &EventRow) -> String {
    let mut current = row.clone();
    // Bounds an otherwise-unbounded walk against a corrupt or cyclic
    // `target_event` chain; no real restore chain nests this deep.
    for _ in 0..64 {
        if current.kind != "restore" {
            break;
        }
        let Some(target_id) = current.payload.get("target_event").and_then(|v| v.as_str()) else {
            break;
        };
        match store.get(target_id) {
            Ok(Some(next)) => current = next,
            _ => break,
        }
    }
    current.kind
}

/// Undoes one core-owned event through `skill_studio_core::ops::restore_event`,
/// resolving its own `Runtime`/lease at `home`/`data_root` independently of
/// the desktop's `EventStore` mutex - callers must not hold `write_lease`
/// while calling this, since `ops::restore_event`'s own `MutationSession`
/// acquires that same lease file internally (advisory locks don't nest
/// within one process; see `write_lease.rs`). Takes `home`/`data_root`
/// explicitly, like `core_runtime::build_runtime_write_at`, so tests can
/// point it at a tempdir instead of the real machine.
fn core_restore_event_at(
    home: &Path,
    data_root: &Path,
    event_id: &str,
    force: bool,
) -> Result<bool, crate::timing_log::CommandError> {
    let rt = super::core_runtime::build_runtime_write_at(home, data_root)?;
    let ctx = skill_studio_core::ports::OpContext::uncancellable(
        skill_studio_core::identity::CorrelationId(ulid::Ulid::generate().to_string()),
    );
    let result = skill_studio_core::ops::restore_event(
        &rt,
        &ctx,
        &skill_studio_core::dto::RestoreRequest {
            event_id: skill_studio_core::identity::EventId(event_id.to_string()),
            force,
        },
    );
    super::core_runtime::finish_core_command(
        skill_studio_core::ops::Operation::RestoreEvent,
        &rt,
        &ctx,
        result,
    )
    .map(|outcome| !outcome.already_restored)
}

/// Undoes one event against `store`, rooted at `home`/`data_root`. Dispatches
/// by the kind that actually owns the event's inverse shape
/// (`owning_restore_kind`): desktop-written kinds go through
/// `EventStore::restore` under the desktop's own write lease; every other
/// kind goes through the core's `ops::restore_event`, which manages its own
/// lease and must not be called while the desktop holds one. Refuses an
/// `explode_shared_dir` restore while any of its skills are individually
/// disabled (`restore_guard_for_explode`), and unregisters the materialized
/// root once such a restore succeeds.
///
/// The desktop lease is taken before the row is read, and held until the
/// restore event is finished and the backup retention has run, so no read
/// of the row and no write it leads to happens outside it.
///
/// Integration tests use this entry point with an isolated store. The
/// desktop command takes the same lease before locking its shared store.
pub fn restore_event_with_runtime(
    store: &EventStore,
    home: &Path,
    data_root: &Path,
    event_id: &str,
    force: bool,
) -> Result<(), String> {
    let mutation = WriteLease::for_data_root(data_root).try_acquire(home)?;
    let desktop_restored =
        restore_desktop_event(store, home, data_root, event_id, force, &mutation)
            .map_err(crate::timing_log::CommandError::into_ipc_rejection)?;
    drop(mutation);
    desktop_restored
        .finish(home, data_root, event_id, force)
        .map(|_| ())
        .map_err(crate::timing_log::CommandError::into_ipc_rejection)
}

enum DesktopRestore {
    CoreOwned,
    Changed,
    Unchanged,
}

impl DesktopRestore {
    /// Runs core-owned restores after the desktop releases its lease.
    fn finish(
        self,
        home: &Path,
        data_root: &Path,
        event_id: &str,
        force: bool,
    ) -> Result<bool, crate::timing_log::CommandError> {
        match self {
            Self::CoreOwned => core_restore_event_at(home, data_root, event_id, force),
            Self::Changed => Ok(true),
            Self::Unchanged => Ok(false),
        }
    }
}

fn restore_desktop_event(
    store: &EventStore,
    home: &Path,
    data_root: &Path,
    event_id: &str,
    force: bool,
    mutation: &WriteLeaseGuard,
) -> Result<DesktopRestore, crate::timing_log::CommandError> {
    let target = store
        .get(event_id)?
        .ok_or_else(|| skill_studio_core::error::CoreError::missing_event(event_id))?;
    if store.completed_restore(&target)?.is_some() {
        return finish_conversion_undo(store, &target, mutation).map_err(Into::into);
    }
    if skill_studio_core::backup_retention::backup_is_expired(&target.payload) {
        return Err(crate::timing_log::CommandError::with_code(
            skill_studio_core::error::ErrorCode::BackupExpired,
            skill_studio_core::backup_retention::BACKUP_EXPIRED_REASON,
        ));
    }
    skill_materialize::restore_guard_for_explode(store, &target, home)?;
    if target.kind == "make_independent_copy" {
        if force {
            return Err(crate::timing_log::CommandError::with_code(
                skill_studio_core::error::ErrorCode::Unsupported,
                "An independent copy cannot be force-restored because that could delete local edits",
            ));
        }
        super::skill_independent_copy::restore_independent_copy(store, home, &target, mutation)?;
        store.retain_backups(mutation.as_exclusive_guard());
        return Ok(DesktopRestore::Changed);
    }

    // A row with a `backup_dir` is dispatched by which root actually has its
    // manifest (see `backup_root_for`'s doc comment): the kind string alone
    // cannot tell a desktop-written `repair_skill_frontmatter` row from a
    // core-written one, since both sides write the same `restore_backup`
    // inverse shape under it. Only when the row carries no `backup_dir` (a
    // pure symlink-inverse kind) does the static `DESKTOP_OWNED_KINDS` list
    // decide.
    let desktop_owns = match target.backup_dir.as_deref() {
        Some(dir) => backup_root_for(&store.app_data, data_root, dir)
            .is_some_and(|root| root.starts_with(&store.app_data)),
        None => DESKTOP_OWNED_KINDS.contains(&owning_restore_kind(store, &target).as_str()),
    };
    if !desktop_owns {
        return Ok(DesktopRestore::CoreOwned);
    }

    store.restore_command(mutation, home, event_id, force)?;
    store.retain_backups(mutation.as_exclusive_guard());
    finish_conversion_undo(store, &target, mutation)?;
    Ok(DesktopRestore::Changed)
}

fn finish_conversion_undo(
    store: &EventStore,
    target: &EventRow,
    _mutation: &WriteLeaseGuard,
) -> Result<DesktopRestore, String> {
    if target.kind == "explode_shared_dir" {
        if let Some(root) = target
            .payload
            .get("root")
            .and_then(|v| v.as_str())
            .map(Path::new)
        {
            // A later conversion can have registered the same folder since this Undo.
            if store
                .materialized_root(root)?
                .and_then(|row| row.created_by)
                .as_deref()
                == Some(target.id.as_str())
            {
                store.unregister_materialized_root(root)?;
                return Ok(DesktopRestore::Changed);
            }
        }
    }
    Ok(DesktopRestore::Unchanged)
}

fn restore_event_with_state(
    state: &EventStoreState,
    home: &Path,
    data_root: &Path,
    event_id: &str,
    force: bool,
    acquire_lease: impl FnOnce() -> Result<WriteLeaseGuard, String>,
) -> Result<bool, crate::timing_log::CommandError> {
    // Match materialize, link repair and frontmatter repair: lease first.
    let desktop_restored = {
        let mutation = acquire_lease()?;
        let guard = locked_store(state)?;
        let store = guard.as_ref().ok_or("Event store is unavailable")?;
        restore_desktop_event(store, home, data_root, event_id, force, &mutation)?
    };
    desktop_restored.finish(home, data_root, event_id, force)
}

/// See [`restore_event_with_runtime`] for the dispatch this wraps.
#[tauri::command]
pub async fn restore_skill_event(
    trace: crate::timing_log::IpcTrace,
    event_id: String,
    force: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "restore_skill_event",
        move || {
            let event_store = app.state::<EventStoreState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let data_root = super::core_runtime::data_root();
            let changed = restore_event_with_state(
                &event_store,
                &home,
                &data_root,
                &event_id,
                force,
                || WriteLease::for_data_root(&data_root).try_acquire(&home),
            )?;
            if changed {
                skill_refresh::request_snapshot_rebuild(&app);
            }
            Ok(())
        },
    )
    .await
}

/// `materialize_harness_root`'s guard against a renderer-supplied
/// `(harness, root)` pair that doesn't match a real whole-directory link:
/// the snapshot must record a global deployment for `harness` at exactly
/// `root` with `shared_via_whole_dir_link` set.
fn validate_materialize_request(
    snapshot: &SkillSnapshot,
    target: &LifecycleTarget,
    harness: &str,
    root: &str,
) -> Result<PathBuf, String> {
    let deployment_id = target
        .deployment_id
        .as_deref()
        .ok_or("Conversion needs one copy id")?;
    if target.owner_id.is_some() {
        return Err("Conversion targets one copy, not a group of copies".to_string());
    }
    let (_, deployment) = super::skill_lifecycle::find_deployment(snapshot, deployment_id)?;
    super::skill_lifecycle::revalidate_deployment(deployment, deployment_id)?;
    let display = AgentId::all()
        .into_iter()
        .find(|agent| {
            agent.cli_name() == harness || (*agent == AgentId::OpenCode && harness == "open-code")
        })
        .map_or_else(
            || harness.to_string(),
            |agent| agent.display_name().to_string(),
        );
    if deployment.agent != display || !deployment.shared_via_whole_dir_link {
        return Err(format!(
            "Copy {deployment_id} is not a recorded whole-directory link for {harness}"
        ));
    }
    let deployment_root = Path::new(&deployment.path)
        .parent()
        .ok_or_else(|| format!("{} has no skills root", deployment.path))?;
    if deployment_root != Path::new(root) {
        return Err(format!(
            "{root} is not the agent folder of copy {deployment_id}"
        ));
    }
    let super::skill_deployment::BackingRelationship::LinkedTo {
        deployment_id: universal_id,
    } = &deployment.backing
    else {
        return Err("Conversion requires a copy linked to Universal".to_string());
    };
    let (_, universal) = super::skill_lifecycle::find_deployment(snapshot, universal_id)?;
    if universal.scope != deployment.scope
        || universal.project_path != deployment.project_path
        || !matches!(
            universal.backing,
            super::skill_deployment::BackingRelationship::Canonical
        )
    {
        return Err(
            "The agent copy does not match its exact scoped Universal folder copy".to_string(),
        );
    }
    Path::new(&universal.path)
        .parent()
        .map(PathBuf::from)
        .ok_or_else(|| format!("{} has no Universal root", universal.path))
}

/// Converts a harness's whole-dir link to the shared skills root into a real
/// directory of per-skill links, as an explicit, named action - the
/// Locations card's Convert dialog and Home's linked-root repair card, both
/// of which must ask before doing this (see the module doc). Refuses when
/// `root` isn't a symlink whose canonical target ends in `.agents/skills`, or
/// when the snapshot has no matching whole-dir-link deployment for `harness`.
#[tauri::command]
pub async fn materialize_harness_root(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
    target: LifecycleTarget,
    harness: String,
    root: String,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "materialize_harness_root",
        move || {
            let refresh_state = app.state::<SkillRefreshState>();
            let event_store = app.state::<EventStoreState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let write_lease = super::write_lease::WriteLease::default();
            let retention_guard = write_lease.try_acquire(&home)?;
            let root_path = PathBuf::from(&root);
            skill_materialize::validate_materialize_root(&root_path)?;

            let snapshot =
                super::skill_lifecycle::rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
            let universal_root = validate_materialize_request(&snapshot, &target, &harness, &root)?;
            let resolved_harness_root = std::fs::canonicalize(&root_path)
                .map_err(|error| format!("Failed to resolve {root}: {error}"))?;
            let resolved_universal_root =
                std::fs::canonicalize(&universal_root).map_err(|error| {
                    format!(
                        "Failed to resolve selected Universal root {}: {error}",
                        universal_root.display()
                    )
                })?;
            if resolved_harness_root != resolved_universal_root {
                return Err(format!(
                    "{root} does not point to the selected copy's exact scoped Universal root {}",
                    universal_root.display()
                ));
            }

            materialize_root_under_lease(&event_store, &root_path, &harness, &retention_guard)?;

            skill_refresh::request_snapshot_rebuild(&app);
            Ok(())
        },
    )
    .await
}

fn materialize_root_under_lease(
    state: &EventStoreState,
    root: &Path,
    harness: &str,
    lease: &WriteLeaseGuard,
) -> Result<(), String> {
    let guard = locked_store(state)?;
    let store = guard.as_ref().ok_or("Event store is unavailable")?;
    skill_materialize::explode_shared_dir(store, root, harness)?;
    store.retain_backups(lease.as_exclusive_guard());
    Ok(())
}

/// Converts a whole harness root and turns off the exact selected deployment as one durable operation.
#[tauri::command]
pub async fn materialize_harness_root_then_disable(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
    target: LifecycleTarget,
    harness: String,
    root: String,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "materialize_harness_root_then_disable",
        move || {
            let refresh_state = app.state::<SkillRefreshState>();
            let event_store = app.state::<EventStoreState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let write_lease = super::write_lease::WriteLease::default();
            let retention_guard = write_lease.try_acquire(&home)?;
            let deployment_id = target
                .deployment_id
                .as_deref()
                .ok_or("Convert and turn off needs one copy id")?;
            if target.owner_id.is_some() {
                return Err(
                    "Convert and turn off targets one copy, not a group of copies".to_string(),
                );
            }
            let root_path = PathBuf::from(&root);
            skill_materialize::validate_materialize_root(&root_path)?;
            let snapshot =
                super::skill_lifecycle::rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
            let universal_root = validate_materialize_request(&snapshot, &target, &harness, &root)?;
            let (installed_skill, deployment) =
                super::skill_lifecycle::find_deployment(&snapshot, deployment_id)?;
            let parsed = super::skill_deployment::parse_deployment_id(deployment_id)
                .ok_or_else(|| format!("Not a copy id: {deployment_id}"))?;
            let deployment_path = PathBuf::from(&deployment.path);
            if parsed.name != installed_skill.name
                || parsed.scope != deployment.scope
                || parsed.project_path != deployment.project_path
                || parsed.lexical_path != deployment_path
                || deployment_path.parent() != Some(root_path.as_path())
            {
                return Err(
                    "The selected copy identity no longer matches its exact path".to_string(),
                );
            }
            validate_skill_dir_name(&installed_skill.name)?;
            let resolved_harness_root = std::fs::canonicalize(&root_path)
                .map_err(|error| format!("Failed to resolve {root}: {error}"))?;
            let resolved_universal_root =
                std::fs::canonicalize(&universal_root).map_err(|error| {
                    format!(
                        "Failed to resolve selected Universal root {}: {error}",
                        universal_root.display()
                    )
                })?;
            if resolved_harness_root != resolved_universal_root {
                return Err(format!(
                    "{root} does not point to the selected copy's exact scoped Universal root {}",
                    universal_root.display()
                ));
            }

            let guard = locked_store(&event_store)?;
            let store = guard.as_ref().ok_or("Event store is unavailable")?;
            skill_materialize::convert_root_then_disable(
                store,
                skill_materialize::ConvertThenDisableRequest {
                    home: &home,
                    root: &root_path,
                    shared_root: &universal_root,
                    skill: &installed_skill.name,
                    harness: &harness,
                    deployment_id,
                    deployment_path: &deployment_path,
                    scope: &deployment.scope,
                    project_path: deployment.project_path.as_deref(),
                },
                &retention_guard,
            )?;
            store.retain_backups(retention_guard.as_exclusive_guard());
            drop(guard);
            skill_refresh::request_snapshot_rebuild(&app);
            Ok(())
        },
    )
    .await
}

/// Replaces one healthy Universal-backed deployment link with a local Copy
/// deployment at that exact path. A whole-root link is first converted to
/// per-skill links and restored if the selected copy cannot be completed.
#[tauri::command]
pub async fn make_skill_independent_copy(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "make_skill_independent_copy",
        move || {
            let refresh_state = app.state::<SkillRefreshState>();
            let event_store = app.state::<EventStoreState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let write_lease = super::write_lease::WriteLease::default();
            let write_guard = write_lease.try_acquire(&home)?;
            let deployment_id = target
                .deployment_id
                .as_deref()
                .ok_or("Make independent copy needs one copy id")?;
            if target.owner_id.is_some() {
                return Err(
                    "Make independent copy targets one copy, not a group of copies".to_string(),
                );
            }

            let snapshot =
                super::skill_lifecycle::rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
            let (installed_skill, deployment) =
                super::skill_lifecycle::find_deployment(&snapshot, deployment_id)?;
            super::skill_lifecycle::revalidate_deployment(deployment, deployment_id)?;
            if deployment.disabled
                || deployment.symlink_is_broken
                || deployment.symlink_error.is_some()
            {
                return Err("Make independent copy requires a healthy enabled link".to_string());
            }
            let super::skill_deployment::BackingRelationship::LinkedTo {
                deployment_id: universal_id,
            } = &deployment.backing
            else {
                return Err("Make independent copy requires a Universal-backed link".to_string());
            };
            if !deployment.is_symlink && !deployment.shared_via_whole_dir_link {
                return Err("Make independent copy requires a symlink-backed copy".to_string());
            }
            let (_, universal) = super::skill_lifecycle::find_deployment(&snapshot, universal_id)?;
            if universal.scope != deployment.scope
                || universal.project_path != deployment.project_path
                || !matches!(
                    universal.backing,
                    super::skill_deployment::BackingRelationship::Canonical
                )
            {
                return Err(
                    "The link does not match its exact scoped Universal folder copy".to_string(),
                );
            }
            let parsed = super::skill_deployment::parse_deployment_id(deployment_id)
                .ok_or_else(|| format!("Not a copy id: {deployment_id}"))?;
            if parsed.name != installed_skill.name
                || parsed.project_path != deployment.project_path
                || parsed.lexical_path != Path::new(&deployment.path)
            {
                return Err("The selected copy identity no longer matches its path".to_string());
            }
            let scope = match deployment.scope.as_str() {
                "global" => super::skill_dto::InstallScope::Global,
                "project" => super::skill_dto::InstallScope::Project,
                _ => {
                    return Err(
                        "Make independent copy supports global or project copies".to_string()
                    )
                }
            };
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let link = PathBuf::from(&deployment.path);
            let expected_source = PathBuf::from(&universal.path);
            let harness = deployment.agent.clone();
            let skill = installed_skill.name.clone();
            let project_path = deployment.project_path.clone();
            let whole_root = deployment.shared_via_whole_dir_link;
            if link.parent().is_none() {
                return Err(format!("{} has no skills root", link.display()));
            }

            let guard = locked_store(&event_store)?;
            let store = guard.as_ref().ok_or("Event store is unavailable")?;
            super::skill_independent_copy::make_skill_independent_copy(
                store,
                super::skill_independent_copy::IndependentCopyRequest {
                    home: &home,
                    skill: &skill,
                    link: &link,
                    expected_source: &expected_source,
                    harness: &harness,
                    scope,
                    project_path: project_path.as_deref(),
                    slot: &parsed.slot,
                    convert_whole_root: whole_root,
                },
                &write_guard,
            )?;
            store.retain_backups(write_guard.as_exclusive_guard());
            drop(guard);
            let affected_projects: Vec<PathBuf> = project_path.iter().map(PathBuf::from).collect();
            if let Err(error) = skill_refresh::reconcile_skill_names_and_emit(
                &app,
                &refresh_state,
                [skill],
                &affected_projects,
            ) {
                eprintln!(
                "[make_skill_independent_copy] targeted snapshot reconciliation failed: {error}"
            );
                refresh_state.mark_skills_dirty();
            }
            Ok(())
        },
    )
    .await
}

/// Normalizes a deployment path for comparison against the snapshot without
/// requiring it to resolve: `fs::canonicalize` fails on a broken symlink's
/// final component, so this canonicalizes the *parent* directory instead and
/// rejoins the file name. Works whether or not `path` itself resolves.
fn normalize_link_path(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?;
    let parent = path.parent()?;
    let canonical_parent = std::fs::canonicalize(parent).ok()?;
    Some(canonical_parent.join(file_name))
}

/// Finds the `(skill name, deployment)` in `snapshot` whose path is `path`,
/// matched via `normalize_link_path` so a broken symlink still resolves to
/// its snapshot entry. Used to keep `repair_skill_link` from becoming an
/// arbitrary rm/ln - it can only touch a path the snapshot already knows as
/// a deployment.
fn find_deployment_at<'a>(
    snapshot: &'a SkillSnapshot,
    path: &Path,
) -> Option<(&'a str, &'a Deployment)> {
    let normalized = normalize_link_path(path)?;
    snapshot.skills.iter().find_map(|skill| {
        skill
            .deployments
            .iter()
            .find(|d| {
                normalize_link_path(Path::new(&d.path)).as_deref() == Some(normalized.as_path())
            })
            .map(|d| (skill.name.as_str(), d))
    })
}

fn is_unresolved(deployment: &Deployment) -> bool {
    deployment.symlink_is_broken || deployment.symlink_error.is_some()
}

/// `SkillPage`'s "Repair this location" entry point for a broken deployment
/// symlink that `unlink_harness`/`relink_harness` don't cover (those only
/// handle the shared-root materialize pattern). Validates `path` against the
/// current snapshot as an unresolved deployment, and - for `"relink"` -
/// `target` as a healthy deployment of the *same* skill, so this can't be
/// used to rm/ln an arbitrary path.
#[tauri::command]
pub async fn repair_skill_link(
    trace: crate::timing_log::IpcTrace,
    path: String,
    action: String,
    target: Option<String>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "repair_skill_link", move || {
        let refresh_state = app.state::<SkillRefreshState>();
        let event_store = app.state::<EventStoreState>();
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let write_lease = super::write_lease::WriteLease::default();
        let retention_guard = write_lease.try_acquire(&home)?;
        let link = PathBuf::from(&path);

        let snapshot =
            super::skill_lifecycle::rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;

        let (skill_name, deployment) = find_deployment_at(&snapshot, &link)
            .ok_or_else(|| format!("Path is not an installed skill: {path}"))?;
        if !is_unresolved(deployment) {
            return Err(format!("{path} is not a broken link"));
        }
        let skill_name = skill_name.to_string();
        let harness = deployment.agent.clone();

        let guard = locked_store(&event_store)?;
        let store = guard.as_ref().ok_or("Event store is unavailable")?;

        let mut relinked_target: Option<String> = None;
        match action.as_str() {
            "remove" => skill_materialize::repair_remove_link(store, &link, &skill_name, &harness)?,
            "relink" => {
                let target = target.ok_or("relink requires a target")?;
                let target_path = PathBuf::from(&target);
                let (target_skill, target_deployment) = find_deployment_at(&snapshot, &target_path)
                    .ok_or_else(|| format!("Target is not an installed skill: {target}"))?;
                if target_skill != skill_name {
                    return Err("Target must be a copy of the same skill".to_string());
                }
                if is_unresolved(target_deployment) {
                    return Err("Target location is not healthy".to_string());
                }
                let resolved_target = std::fs::canonicalize(&target_path)
                    .map_err(|e| format!("Failed to resolve {target}: {e}"))?;
                skill_materialize::repair_relink_link(
                    store,
                    &link,
                    &resolved_target,
                    &skill_name,
                    &harness,
                )?;
                relinked_target = Some(resolved_target.to_string_lossy().into_owned());
            }
            other => return Err(format!("Unknown repair action: {other}")),
        }
        store.retain_backups(retention_guard.as_exclusive_guard());
        drop(guard);

        let normalized_link = normalize_link_path(&link);
        match action.as_str() {
            "remove" => {
                if let Err(e) =
                    skill_refresh::patch_snapshot_and_emit(&app, &refresh_state, |snapshot| {
                        let Some(skill) = snapshot.skills.iter_mut().find(|s| s.name == skill_name)
                        else {
                            return;
                        };
                        skill.deployments.retain(|d| {
                            normalize_link_path(Path::new(&d.path)).as_deref()
                                != normalized_link.as_deref()
                        });
                        if skill.deployments.is_empty() {
                            snapshot.skills.retain(|s| s.name != skill_name);
                        }
                    })
                {
                    eprintln!("[repair_skill_link] snapshot patch failed: {e}");
                }
            }
            "relink" => {
                let new_target = relinked_target;
                if let Err(e) =
                    skill_refresh::patch_snapshot_and_emit(&app, &refresh_state, |snapshot| {
                        let Some(skill) = snapshot.skills.iter_mut().find(|s| s.name == skill_name)
                        else {
                            return;
                        };
                        let Some(deployment) = skill.deployments.iter_mut().find(|d| {
                            normalize_link_path(Path::new(&d.path)).as_deref()
                                == normalized_link.as_deref()
                        }) else {
                            return;
                        };
                        deployment.symlink_target = new_target;
                        deployment.symlink_is_broken = false;
                        deployment.symlink_error = None;
                    })
                {
                    eprintln!("[repair_skill_link] snapshot patch failed: {e}");
                }
            }
            _ => unreachable!("validated above"),
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::super::event_store::{allocate_id, EventDraft, EventStatus, InverseOp};
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_command_during_startup_waits_for_recovery_or_reads_the_unrecovered_store() {
        let directory = tempfile::tempdir().unwrap();
        let store = EventStore::open(directory.path()).unwrap();
        let (entered, recovery_entered) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let recovered = finished.clone();
        let state = EventStoreState::with_recovery(Some(store), move |_| {
            entered.send(()).unwrap();
            resume.recv().unwrap();
            recovered.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        recovery_entered.recv().unwrap();
        assert!(
            state.0.try_lock().is_ok_and(|store| store.is_none()),
            "recovery must own the store without holding the command mutex"
        );
        let ready = state.recovery_ready();
        assert!(ready.get().is_none());
        let (attempted, attempt) = std::sync::mpsc::channel();
        let command = std::thread::spawn(move || {
            attempted.send(()).unwrap();
            ready.wait();
            let store = state.0.lock().unwrap();
            assert!(store.is_some());
            assert!(
                finished.load(std::sync::atomic::Ordering::SeqCst),
                "command entered before recovery finished"
            );
        });
        attempt.recv().unwrap();
        release.send(()).unwrap();
        command.join().unwrap();
    }

    #[test]
    fn a_failed_startup_recovery_refuses_store_commands_or_runs_a_write_after_failure() {
        let directory = tempfile::tempdir().unwrap();
        let store = EventStore::open(directory.path()).unwrap();
        let state =
            EventStoreState::with_recovery(Some(store), |_| Err("fixture recovery failed".into()))
                .unwrap();
        state.recovery_ready().wait();
        let error = locked_store(&state)
            .err()
            .expect("failed recovery must keep store commands closed");
        assert!(error.contains("fixture recovery failed"), "{error}");
    }

    #[test]
    fn undo_waits_for_materialize_and_holds_the_lease_through_history() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path();
        let data_root = home.join("data");
        let lease_root = data_root.join("leases");
        let mut store = EventStore::open(&home.join("app-data")).unwrap();
        let shared = home.join(".agents/skills");
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(home.join(".claude")).unwrap();
        let root = home.join(".claude/skills");
        symlink(&shared, &root).unwrap();
        fs::create_dir_all(home.join(".codex/skills")).unwrap();
        let removed_link = home.join(".codex/skills/broken-link");
        symlink(home.join("missing"), &removed_link).unwrap();
        skill_materialize::repair_remove_link(&store, &removed_link, "fixture", "codex").unwrap();
        let event_id = store.list(1, None).unwrap()[0].id.clone();
        let (observed, history) = std::sync::mpsc::channel();
        let (probe_root, probe_home) = (lease_root.clone(), home.to_path_buf());
        store.observe_history = Some(Box::new(move |phase| {
            if std::thread::current().name() == Some("undo-fixture") {
                assert!(
                    super::super::write_lease::current_thread_holds_home_lease()
                        && super::super::write_lease::exclusive_lease_is_held(
                            &probe_root,
                            &probe_home
                        ),
                    "Undo must hold the fixture home's lease at history {phase}"
                );
                observed.send(phase.to_owned()).unwrap();
            }
        }));
        let state = EventStoreState::with_recovery(Some(store), |_| Ok(())).unwrap();
        state.recovery_ready().wait();

        let materialize_lease = WriteLease::with_lease_root(lease_root)
            .try_acquire(home)
            .unwrap();
        let (waiting, undo_at_lease) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let (state, data_root, event_id) = (&state, &data_root, &event_id);
            let undo = std::thread::Builder::new()
                .name("undo-fixture".into())
                .spawn_scoped(scope, move || {
                    restore_event_with_state(state, home, data_root, event_id, false, || {
                        waiting.send(()).unwrap();
                        WriteLease::for_data_root(data_root).try_acquire(home)
                    })
                })
                .unwrap();
            undo_at_lease.recv().unwrap();
            materialize_root_under_lease(state, &root, "claude-code", &materialize_lease).unwrap();
            drop(materialize_lease);
            assert!(undo
                .join()
                .unwrap()
                .expect("Undo must finish after materialize"));
        });

        assert!(
            !restore_event_with_state(&state, home, &data_root, &event_id, false, || {
                WriteLease::for_data_root(&data_root).try_acquire(home)
            })
            .unwrap(),
            "a completed retry must not schedule a library refresh"
        );
        let phases: Vec<_> = history.try_iter().collect();
        assert_eq!(phases.first().map(String::as_str), Some("read"));
        assert_eq!(phases.last().map(String::as_str), Some("finish"));
        assert!(fs::symlink_metadata(removed_link).unwrap().is_symlink());
        let guard = locked_store(&state).unwrap();
        let rows = guard.as_ref().unwrap().list(50, Some("fixture")).unwrap();
        assert!(rows
            .iter()
            .any(|row| row.kind == "restore" && row.status == "done"));
    }

    /// The app can die before any history write of an Undo. After it starts
    /// again and the next core write runs its recovery, the change is marked
    /// undone only if an undo finished, so the user can undo it again.
    #[test]
    fn a_desktop_undo_cut_off_at_any_history_write_can_run_again_or_the_change_stays_marked_undone()
    {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};

        struct AppDies;

        for write_fails in [false, true] {
            let mut cut = 1;
            loop {
                let directory = tempfile::tempdir().unwrap();
                let home = directory.path();
                let (data_root, app_data) = (home.join("data"), home.join("app-data"));
                let links = home.join(".codex/skills");
                fs::create_dir_all(&links).unwrap();
                let removed_link = links.join("broken-link");
                symlink(home.join("missing"), &removed_link).unwrap();
                let mut store = crate::open_event_store_at(&app_data, &data_root).unwrap();
                skill_materialize::repair_remove_link(&store, &removed_link, "fixture", "codex")
                    .unwrap();
                let event_id = store.list(1, None).unwrap()[0].id.clone();
                if write_fails {
                    fs::set_permissions(&links, fs::Permissions::from_mode(0o555)).unwrap();
                }

                let writes = AtomicU64::new(0);
                store.observe_history = Some(Box::new(move |phase| {
                    if phase != "read" && writes.fetch_add(1, Ordering::SeqCst) + 1 == cut {
                        std::panic::panic_any(AppDies);
                    }
                }));
                let lease = WriteLease::for_data_root(&data_root)
                    .try_acquire(home)
                    .unwrap();
                let undo = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    store.restore(&lease, home, &event_id, false)
                })) {
                    Ok(result) => Some(result),
                    Err(payload) if payload.is::<AppDies>() => None,
                    Err(payload) => std::panic::resume_unwind(payload),
                };
                drop(lease);
                drop(store);
                fs::set_permissions(&links, fs::Permissions::from_mode(0o755)).unwrap();

                let store = crate::open_event_store_at(&app_data, &data_root).unwrap();
                store
                    .reconcile_at_startup(|_| Ok(skill_studio_core::events::PendingRepair::Unknown))
                    .unwrap();
                let rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
                    home,
                    &data_root,
                    Vec::new(),
                )
                .unwrap();
                let ctx = skill_studio_core::ports::OpContext::uncancellable(
                    skill_studio_core::identity::CorrelationId("fixture".into()),
                );
                drop(skill_studio_core::ports::MutationSession::begin(&rt, &ctx).unwrap());

                let target = store.get(&event_id).unwrap().unwrap();
                let undo_finished = target.reverted_by.as_deref().is_some_and(|by| {
                    store
                        .get(by)
                        .unwrap()
                        .is_some_and(|row| row.status == "done")
                });
                assert!(
                    target.reverted_by.is_none() || undo_finished,
                    "write_fails={write_fails}, cut {cut}: the change is marked undone by {:?}, but no undo finished",
                    target.reverted_by
                );
                let Some(result) = undo else {
                    cut += 1;
                    continue;
                };
                if write_fails {
                    let rows = store.list(50, Some("fixture")).unwrap();
                    let restores: Vec<_> =
                        rows.iter().filter(|row| row.kind == "restore").collect();
                    assert!(
                        result.is_err()
                            && target.reverted_by.is_none()
                            && restores.len() == 1
                            && restores[0].status == "failed",
                        "an Undo whose write fails must fail and leave the change undoable: {result:?}"
                    );
                } else {
                    assert!(
                        result.is_ok() && undo_finished,
                        "an Undo that is not cut off must finish: {result:?}"
                    );
                }
                break;
            }
        }
    }

    /// A desktop build from before the fix for issue 787 that died mid-Undo,
    /// or a core Undo whose release failed, leaves the change marked undone
    /// by an undo that was never recorded or that failed. The next core
    /// write frees the mark, so the user can undo the change again.
    #[test]
    fn a_change_marked_undone_by_a_missing_or_failed_undo_can_be_undone_after_the_next_core_write()
    {
        for holder in ["missing", "failed"] {
            let directory = tempfile::tempdir().unwrap();
            let home = directory.path();
            let (data_root, app_data) = (home.join("data"), home.join("app-data"));
            let links = home.join(".codex/skills");
            fs::create_dir_all(&links).unwrap();
            let removed_link = links.join("broken-link");
            symlink(home.join("missing"), &removed_link).unwrap();
            let store = crate::open_event_store_at(&app_data, &data_root).unwrap();
            skill_materialize::repair_remove_link(&store, &removed_link, "fixture", "codex")
                .unwrap();
            let event_id = store.list(1, None).unwrap()[0].id.clone();
            let stranded = allocate_id();
            if holder == "failed" {
                store
                    .record(
                        &stranded,
                        &EventDraft {
                            kind: "restore".to_string(),
                            skill: "fixture".to_string(),
                            harness: Some("codex".to_string()),
                            scope: Some("global".to_string()),
                            project_path: None,
                            payload: serde_json::json!({ "target_event": event_id }),
                            inverse: None,
                            backup_dir: None,
                            restorable: false,
                        },
                    )
                    .unwrap();
                store.finish(&stranded, EventStatus::Failed).unwrap();
            }
            store.claim_event_restore(&event_id, &stranded).unwrap();

            let rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
                home,
                &data_root,
                Vec::new(),
            )
            .unwrap();
            let ctx = skill_studio_core::ports::OpContext::uncancellable(
                skill_studio_core::identity::CorrelationId("fixture".into()),
            );
            drop(skill_studio_core::ports::MutationSession::begin(&rt, &ctx).unwrap());

            assert_eq!(
                store.get(&event_id).unwrap().unwrap().reverted_by,
                None,
                "a change marked undone by a {holder} undo must be freed by the next core write"
            );
            let lease = WriteLease::for_data_root(&data_root)
                .try_acquire(home)
                .unwrap();
            let restore = store.restore(&lease, home, &event_id, false).unwrap();
            assert!(fs::symlink_metadata(&removed_link).unwrap().is_symlink());
            assert_eq!(
                store.get(&event_id).unwrap().unwrap().reverted_by,
                Some(restore)
            );
        }
    }

    #[test]
    fn event_dto_keeps_non_restorable_backend_policy() {
        let temp = tempfile::tempdir().unwrap();
        let store = EventStore::open(&temp.path().join("app-data")).unwrap();
        let id = allocate_id();
        let path = temp.path().join("copy");
        let inverse = InverseOp::RestoreBackup {
            path,
            pre_fingerprint: "before".to_string(),
            post_fingerprint: Some("after".to_string()),
        };
        store
            .record(
                &id,
                &EventDraft {
                    kind: "restore".to_string(),
                    skill: "find-bugs".to_string(),
                    harness: Some("claude-code".to_string()),
                    scope: Some("global".to_string()),
                    project_path: None,
                    payload: serde_json::json!({"target_event": "make-event"}),
                    inverse: Some(serde_json::to_value(inverse).unwrap()),
                    backup_dir: Some(format!("backups/{id}")),
                    restorable: false,
                },
            )
            .unwrap();
        store.finish(&id, EventStatus::Done).unwrap();

        let row = store.get(&id).unwrap().unwrap();
        let dto = dto_from_row(&store, temp.path(), &temp.path().join("data-root"), row);
        assert!(!dto.restorable);
    }

    /// Builds a two-deployment snapshot for one skill: `broken_path` as an
    /// unresolved (broken symlink) deployment, `healthy_path` as a resolved
    /// one - for `find_deployment_at`/`repair_skill_link` validation tests,
    /// without needing a running Tauri app.
    fn fixture_snapshot(broken_path: &Path, healthy_path: &Path) -> SkillSnapshot {
        use super::super::skill_dto::InstalledSkill;
        use super::super::SourceKind;

        fn deployment(path: &Path, broken: bool) -> Deployment {
            Deployment {
                agent: "Claude Code".to_string(),
                scope: "project".to_string(),
                path: path.to_string_lossy().to_string(),
                is_symlink: true,
                plugin: None,
                symlink_is_broken: broken,
                ..Default::default()
            }
        }

        SkillSnapshot {
            revision: 0,
            skills: vec![InstalledSkill {
                name: "find-bugs".to_string(),
                source: "manual".to_string(),
                source_type: "manual".to_string(),
                source_url: None,
                skill_path: None,
                installed_at: chrono::Utc::now().to_rfc3339(),
                updated_at: None,
                has_update: false,
                update_owner_ids: Vec::new(),
                update_owners: Vec::new(),
                update_commit: None,
                update_commit_at: None,
                source_kind: SourceKind::Manual,
                deployments: vec![
                    deployment(broken_path, true),
                    deployment(healthy_path, false),
                ],
                has_spec: false,
                description: None,
                spec_violations: Vec::new(),
                skill_md_tokens: 0,
                description_tokens: 0,
                folder_bytes: 0,
                file_count: 0,
                content_hash: String::new(),
                content_hashes: Vec::new(),
                modified_at: None,
                frontmatter_fields: BTreeMap::new(),
                folder_truncated: false,
                fork: None,
                parked: false,
                parked_at: None,
                invocation: super::super::frontmatter::InvocationPolicy::Both,
            }],
            projects: Vec::new(),
            invocations: Vec::new(),
            agents_with_history: None,
            heatmap: skill_studio_core::skill_uses::InvocationHeatmap::default(),
            scanned_at: chrono::Utc::now().to_rfc3339(),
            update_check: Default::default(),
            opencode_config_kind: None,
            scan_partial: false,
            scan_observations: Vec::new(),
            unread_roots: Vec::new(),
        }
    }

    /// A snapshot with one global, whole-dir-linked Claude Code deployment,
    /// for `validate_materialize_request` tests.
    fn fixture_materialize_snapshot(root: &Path) -> SkillSnapshot {
        use super::super::skill_deployment::{
            deployment_id, BackingRelationship, SkillDestination,
        };

        let canonical_path = PathBuf::from("/home/.agents/skills/find-bugs");
        let canonical_id = deployment_id(
            "find-bugs",
            "global",
            SkillDestination::Universal,
            "universal",
            None,
            &canonical_path,
        );
        let linked_path = root.join("find-bugs");
        let linked_id = deployment_id(
            "find-bugs",
            "global",
            SkillDestination::Universal,
            "claude-code",
            None,
            &linked_path,
        );
        let mut snapshot = fixture_snapshot(&linked_path, &canonical_path);
        let linked = &mut snapshot.skills[0].deployments[0];
        linked.id = linked_id;
        linked.destination = SkillDestination::Universal;
        linked.scope = "global".to_string();
        linked.symlink_is_broken = false;
        linked.shared_via_whole_dir_link = true;
        linked.backing = BackingRelationship::LinkedTo {
            deployment_id: canonical_id.clone(),
        };
        let canonical = &mut snapshot.skills[0].deployments[1];
        canonical.id = canonical_id;
        canonical.agent = "shared".to_string();
        canonical.destination = SkillDestination::Universal;
        canonical.scope = "global".to_string();
        canonical.is_symlink = false;
        canonical.backing = BackingRelationship::Canonical;
        snapshot
    }

    fn materialize_target(snapshot: &SkillSnapshot) -> LifecycleTarget {
        LifecycleTarget {
            deployment_id: Some(snapshot.skills[0].deployments[0].id.clone()),
            owner_id: None,
        }
    }

    #[test]
    fn materialize_refuses_when_fresh_snapshot_no_longer_has_cached_target() {
        let root = PathBuf::from("/home/.claude/skills");
        let cached = fixture_materialize_snapshot(&root);
        let target = materialize_target(&cached);
        assert!(validate_materialize_request(
            &cached,
            &target,
            "claude-code",
            "/home/.claude/skills"
        )
        .is_ok());

        let mut fresh = cached;
        fresh.skills[0]
            .deployments
            .retain(|deployment| target.deployment_id.as_deref() != Some(&deployment.id));
        assert!(validate_materialize_request(
            &fresh,
            &target,
            "claude-code",
            "/home/.claude/skills"
        )
        .is_err());
    }

    #[test]
    fn materialize_resolves_whole_root_children_to_the_exact_universal_deployment() {
        use super::super::skill_deployment::{
            deployment_id, BackingRelationship, SkillDestination,
        };

        for (label, harness, slot, root) in [
            (
                "Claude Code",
                "claude-code",
                "claude-code",
                "/home/.claude/skills",
            ),
            (
                "OpenCode",
                "open-code",
                "opencode",
                "/home/.config/opencode/skills",
            ),
        ] {
            let root = PathBuf::from(root);
            let linked_path = root.join("find-bugs");
            let resolved_path = PathBuf::from("/home/.agents/skills/find-bugs");
            let id = |slot: &str, path: &std::path::Path| {
                deployment_id(
                    "find-bugs",
                    "global",
                    SkillDestination::Universal,
                    slot,
                    None,
                    path,
                )
            };
            let linked_id = id(slot, &linked_path);
            let backing = BackingRelationship::LinkedTo {
                deployment_id: id("universal", &resolved_path),
            };
            let mut snapshot = fixture_materialize_snapshot(&root);
            let linked = &mut snapshot.skills[0].deployments[0];
            linked.id = linked_id.clone();
            linked.agent = label.to_string();
            linked.path = linked_path.to_string_lossy().into_owned();
            linked.resolved_path = Some(resolved_path.to_string_lossy().into_owned());
            linked.backing = backing;
            let target = LifecycleTarget {
                deployment_id: Some(linked_id),
                owner_id: None,
            };

            let selected =
                validate_materialize_request(&snapshot, &target, harness, &root.to_string_lossy())
                    .unwrap();
            assert_eq!(selected, PathBuf::from("/home/.agents/skills"), "{label}");
        }
    }

    #[test]
    fn validate_materialize_request_rejects_a_root_not_in_the_snapshot() {
        let root = PathBuf::from("/home/.claude/skills");
        let snapshot = fixture_materialize_snapshot(&root);
        let target = materialize_target(&snapshot);
        let err =
            validate_materialize_request(&snapshot, &target, "claude-code", "/home/.codex/skills")
                .unwrap_err();
        assert!(err.contains("/home/.codex/skills"), "{err}");
    }

    #[test]
    fn validate_materialize_request_rejects_a_harness_root_mismatch() {
        let root = PathBuf::from("/home/.claude/skills");
        let snapshot = fixture_materialize_snapshot(&root);
        let target = materialize_target(&snapshot);
        // The root is recorded for Claude Code, not Codex - the two must
        // agree, not just each independently point at something real.
        let err = validate_materialize_request(&snapshot, &target, "codex", "/home/.claude/skills")
            .unwrap_err();
        assert!(err.contains("codex"), "{err}");
    }

    #[test]
    fn materialize_same_name_project_target_resolves_only_project_universal_root() {
        use super::super::skill_deployment::{
            deployment_id, BackingRelationship, SkillDestination,
        };

        let mut snapshot = fixture_materialize_snapshot(Path::new("/home/.claude/skills"));
        let project_root = PathBuf::from("/work/app/.agents/skills");
        let project_skill = project_root.join("find-bugs");
        let project_id = deployment_id(
            "find-bugs",
            "project",
            SkillDestination::Universal,
            "universal",
            Some("/work/app"),
            &project_skill,
        );
        let linked_path = PathBuf::from("/work/app/.claude/skills/find-bugs");
        let linked_id = deployment_id(
            "find-bugs",
            "project",
            SkillDestination::Universal,
            "claude-code",
            Some("/work/app"),
            &linked_path,
        );
        let mut project_link = snapshot.skills[0].deployments[0].clone();
        project_link.id = linked_id.clone();
        project_link.scope = "project".to_string();
        project_link.project_path = Some("/work/app".to_string());
        project_link.path = linked_path.to_string_lossy().into_owned();
        project_link.backing = BackingRelationship::LinkedTo {
            deployment_id: project_id.clone(),
        };
        let mut project_universal = snapshot.skills[0].deployments[1].clone();
        project_universal.id = project_id;
        project_universal.scope = "project".to_string();
        project_universal.project_path = Some("/work/app".to_string());
        project_universal.path = project_skill.to_string_lossy().into_owned();
        snapshot.skills[0].deployments.push(project_link);
        snapshot.skills[0].deployments.push(project_universal);
        let target = LifecycleTarget {
            deployment_id: Some(linked_id),
            owner_id: None,
        };

        let selected = validate_materialize_request(
            &snapshot,
            &target,
            "claude-code",
            "/work/app/.claude/skills",
        )
        .unwrap();
        assert_eq!(selected, project_root);
    }

    #[test]
    fn find_deployment_at_matches_a_broken_symlink_by_its_own_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir_all(&root).unwrap();
        let broken = root.join("find-bugs-claude");
        symlink("/does/not/exist", &broken).unwrap();
        let healthy = root.join("find-bugs-codex");
        fs::create_dir_all(&healthy).unwrap();

        let snapshot = fixture_snapshot(&broken, &healthy);
        let (skill, deployment) = find_deployment_at(&snapshot, &broken).unwrap();
        assert_eq!(skill, "find-bugs");
        assert!(is_unresolved(deployment));
    }

    #[test]
    fn find_deployment_at_rejects_a_path_outside_the_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir_all(&root).unwrap();
        let broken = root.join("find-bugs-claude");
        symlink("/does/not/exist", &broken).unwrap();
        let healthy = root.join("find-bugs-codex");
        fs::create_dir_all(&healthy).unwrap();
        let outside = root.join("some-other-skill");
        fs::create_dir_all(&outside).unwrap();

        let snapshot = fixture_snapshot(&broken, &healthy);
        assert!(find_deployment_at(&snapshot, &outside).is_none());
    }

    #[test]
    fn find_deployment_at_finds_the_healthy_deployment_as_resolved() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir_all(&root).unwrap();
        let broken = root.join("find-bugs-claude");
        symlink("/does/not/exist", &broken).unwrap();
        let healthy = root.join("find-bugs-codex");
        fs::create_dir_all(&healthy).unwrap();

        let snapshot = fixture_snapshot(&broken, &healthy);
        let (_, deployment) = find_deployment_at(&snapshot, &healthy).unwrap();
        assert!(!is_unresolved(deployment));
    }

    /// Regression for the launch BLOCKER: undoing a *done* "Make independent
    /// copy" row is this command's other nested-lease path -
    /// `restore_event_with_runtime` takes `home`'s `WriteLease` itself before
    /// dispatching to `skill_independent_copy::restore_independent_copy`,
    /// which used to record the removed Copy ownership through the unlocked
    /// `write_fork_registry` (a second, conflicting `try_acquire` on the
    /// lease `restore_event_with_runtime` already holds). Drives undo through
    /// the same seam the real `restore_skill_event` command calls, so a
    /// revert of the guard-threading fix in `restore_independent_copy`
    /// reintroduces the "another process holds the lease" failure here.
    #[test]
    fn undo_of_a_done_make_independent_copy_row_restores_the_link_and_removes_copy_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let data_root = temp.path().join("data-root");
        let source = home.join(".agents/skills/find-bugs");
        let link = home.join(".claude/skills/find-bugs");
        fs::create_dir_all(source.join("assets")).unwrap();
        fs::write(
            source.join("SKILL.md"),
            "---\nname: find-bugs\ndescription: test\n---\nBody\n",
        )
        .unwrap();
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink("../../.agents/skills/find-bugs", &link).unwrap();
        let store = EventStore::open(&temp.path().join("app-data")).unwrap();

        let event_id = {
            let write_lease = super::super::write_lease::WriteLease::default();
            let guard = write_lease.try_acquire(&home).unwrap();
            super::super::skill_independent_copy::make_skill_independent_copy(
                &store,
                super::super::skill_independent_copy::IndependentCopyRequest {
                    home: &home,
                    skill: "find-bugs",
                    link: &link,
                    expected_source: &source,
                    harness: "Claude Code",
                    scope: super::super::skill_dto::InstallScope::Global,
                    project_path: None,
                    slot: "claude-code",
                    convert_whole_root: false,
                },
                &guard,
            )
            .unwrap()
        };
        assert!(
            !super::super::skill_fork_registry::read_fork_registry(&home)
                .unwrap()
                .copies
                .is_empty()
        );

        restore_event_with_runtime(&store, &home, &data_root, &event_id, false).unwrap();
        let receipt = store.get(&event_id).unwrap().unwrap().reverted_by.unwrap();
        let count = store.list(20, None).unwrap().len();
        restore_event_with_runtime(&store, &home, &data_root, &event_id, false).unwrap();
        assert_eq!(
            store
                .get(&event_id)
                .unwrap()
                .unwrap()
                .reverted_by
                .as_deref(),
            Some(receipt.as_str())
        );
        assert_eq!(store.list(20, None).unwrap().len(), count);

        assert_eq!(
            fs::read_link(&link).unwrap(),
            PathBuf::from("../../.agents/skills/find-bugs")
        );
        assert!(super::super::skill_fork_registry::read_fork_registry(&home)
            .unwrap()
            .copies
            .is_empty());
    }
}
