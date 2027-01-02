// ============================================================================
// Skills Module - event_commands
// Tauri IPC surface for the event store (docs/spec-event-store.md): listing
// History rows, restoring an event, and the Locations card's whole-folder
// conversion and link repair, which run as core ops (`ops_materialize`).
// `EventStoreState` wraps an `Option` rather than the bare `EventStore`
// because opening the database can fail (e.g. a locked or corrupt file) and
// the app should still start - every command surfaces that as an ordinary
// `Err` instead of panicking at startup.
// ============================================================================

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::agents::AgentId;
use super::event_store::EventStore;
use super::skill_dto::{BulkTargetResult, Deployment, LifecycleTarget, SkillEventDto};
use super::skill_path_validation::validate_skill_dir_name;
use super::skill_refresh::{self, SkillRefreshState, SkillSnapshot};
use skill_studio_core::dto::{RestoreCapability, RestoreOutcome};
use skill_studio_core::events::{EventFilter, EventRecord};
use skill_studio_core::identity::{EventId, SkillName};
use skill_studio_core::ports::{HistoryAccess, HistoryStore, Runtime};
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

/// The shared store and the original desktop writer both record
/// `backups/<id>`. Only consider a real folder with a regular manifest
/// under this history or the desktop's own app data.
fn backup_path_for(
    store: &dyn HistoryStore,
    row: &EventRecord,
    history: &Path,
    app_data: &Path,
) -> Option<String> {
    let relative = row.backup_dir.as_deref()?;
    let id = relative.strip_prefix("backups/")?;
    if Path::new(id).file_name()? != id {
        return None;
    }
    // A retried Restore can keep the first attempt's backup for Redo.
    if id != row.id.0 {
        let target = row.payload["target_event"].as_str()?;
        let first = store.get(&EventId(id.to_owned())).ok()??;
        if row.kind != "restore"
            || first.kind != "restore"
            || first.payload["target_event"] != target
            || first.backup_dir != row.backup_dir
        {
            return None;
        }
    }
    for root in [history, app_data] {
        let folder = root.join(relative);
        if root
            .join("backups")
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir())
            && folder.symlink_metadata().is_ok_and(|m| m.is_dir())
            && folder
                .join("manifest.json")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            return folder.into_os_string().into_string().ok();
        }
    }
    None
}

/// Old builds wrote `harness_disable` and `harness_enable` rows to switch a
/// skill off in an agent's own config. Undoing one, or a restore that points
/// at one, would put a config file back from a backup, so neither gets an
/// Undo button.
fn is_agent_config_event(store: &dyn HistoryStore, row: &EventRecord) -> bool {
    use skill_studio_core::events::UndoOrigin;
    UndoOrigin::from_row(&row.kind, &row.payload)
        .concerns_agent_settings(|id| {
            store
                .get(id)
                .map(|row| row.map(|r| UndoOrigin::from_row(&r.kind, &r.payload)))
        })
        .unwrap_or(true)
}

/// `runtime` undoing with the desktop's app-data folder opened the way the
/// CLI and MCP open it (`with_desktop_backups_for`): frontmatter repairs the
/// desktop applies keep their backup there, bound to the folder they edited.
fn with_desktop_backups(mut runtime: Runtime, data_root: &Path, app_data: &Path) -> Runtime {
    runtime.ports.history = std::sync::Arc::new(
        skill_studio_host::SqliteHistoryOpener::new(super::core_runtime::history_db_path(
            data_root,
        ))
        .with_desktop_app_data(
            skill_studio_core::ops::Operation::RestoreEvent,
            Some(app_data.to_path_buf()),
        ),
    );
    runtime
}

/// The folder note describes the same read that produced the rows.
#[derive(serde::Serialize)]
pub struct ActivityPage {
    pub events: Vec<SkillEventDto>,
    pub older_folder: Option<PathBuf>,
    pub older_unreadable: bool,
}

/// Only the desktop launch that learned its data folder from the login
/// shell has a second location. Explicit roots and fixture homes stay isolated.
pub(crate) fn previous_root(home: &Path, data_root: &Path) -> Option<PathBuf> {
    let previous = skill_studio_host::default_data_root(home);
    (cfg!(target_os = "macos")
        && previous != data_root
        && std::env::var_os("XDG_DATA_HOME").is_none()
        && std::env::var_os("SKILL_STUDIO_FIXTURE").is_none()
        && dirs::home_dir().as_deref() == Some(home)
        && skill_studio_host::data_root(home) == data_root)
        .then_some(previous)
}

/// Activity rows newest first. Each backup stays with the history that recorded it.
pub fn activity_at(
    home: &Path,
    data_root: &Path,
    app_data: &Path,
    limit: usize,
    skill: Option<&str>,
) -> Result<ActivityPage, String> {
    let rt = super::core_runtime::build_runtime_for_projects_at(home, data_root, Vec::new(), &[])?;
    let store = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)
        .map_err(|e| e.message)?;
    let filter = EventFilter {
        skill: skill.map(|name| SkillName(name.to_owned())),
        limit: u32::try_from(limit).unwrap_or(u32::MAX),
        after: None,
        changes_only: true,
    };
    // Finding every project is slow, so only a row that needs them pays for it.
    let full = std::cell::OnceCell::<Result<Runtime, String>>::new();
    let core = || {
        full.get_or_init(|| {
            super::core_runtime::build_runtime_write_at_with_search_dirs(
                home,
                data_root,
                Vec::new(),
            )
        })
        .as_ref()
        .ok()
    };
    let mut events = Vec::new();
    if let Some(store) = store.as_deref() {
        let rows = store.list(&filter).map_err(|e| e.message)?;
        let capabilities = skill_studio_core::ops_undo_move::undo_capabilities(
            rt.ports.fs.as_ref(),
            store,
            &rows,
            true,
        )
        .map_err(|e| e.message)?;
        events.extend(rows.into_iter().zip(capabilities).map(|(row, capability)| {
            (
                row.ts,
                project_event(
                    &core,
                    store,
                    rt.ports.fs.as_ref(),
                    &rt.scope,
                    app_data,
                    (row, capability),
                ),
            )
        }));
    }
    let mut older_folder = previous_root(home, data_root).map(|root| root.join("history"));
    let mut older_unreadable = false;
    if let Some(folder) = &older_folder {
        let previous = skill_studio_host::SqliteHistoryOpener::new(folder.join("events.sqlite3"));
        let active = super::core_runtime::history_db_path(data_root);
        let mut history = skill_studio_core::ops::PreviousHistory::default();
        match previous.previous_activity(
            store.as_ref().map(|_| active.as_path()),
            filter.skill.as_ref(),
            filter.limit,
            |previous, row| {
                let project = row.project_path.as_ref().and_then(|_| core());
                let reason = skill_studio_core::ops::previous_history_refusal(
                    project.unwrap_or(&rt),
                    folder,
                    &mut history,
                    previous,
                    store.as_deref(),
                    &row,
                )?;
                let ts = row.ts;
                let mut event = event_summary(row, previous, folder, app_data);
                event.restore_unavailable_reason = reason.map(str::to_owned);
                event.restorable = reason.is_none();
                if event.restorable {
                    // An unfinished claim is released by the next Undo.
                    event.reverted_by = None;
                }
                Ok((ts, event))
            },
        ) {
            Ok(rows) if rows.is_empty() => older_folder = None,
            Ok(rows) => {
                events.extend(rows);
                // Stable sort preserves each store's rowid order and puts active rows first on ties.
                events.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
                events.truncate(limit);
            }
            Err(_) => older_unreadable = true,
        }
    }
    Ok(ActivityPage {
        events: events.into_iter().map(|(_, event)| event).collect(),
        older_folder,
        older_unreadable,
    })
}

fn project_event<'a>(
    core: &dyn Fn() -> Option<&'a Runtime>,
    store: &dyn HistoryStore,
    fs: &dyn skill_studio_core::ports::ScopeFs,
    scope: &skill_studio_core::scope::NormalizedScope,
    app_data: &Path,
    (row, capability): (EventRecord, RestoreCapability),
) -> SkillEventDto {
    let restorable = capability == RestoreCapability::Yes && !is_agent_config_event(store, &row);
    let force_restorable = restorable
        && !matches!(
            row.kind.as_str(),
            "make_independent_copy" | "park" | "unpark" | "agent_switch_off" | "agent_switch_on"
        )
        && (row.kind != "explode_shared_dir"
            || skill_studio_core::ops_materialize::conversion_undo_refusal(store, fs, scope, &row)
                .is_ok_and(|refusal| refusal.is_none()));
    let drift = row
        .inverse
        .as_ref()
        .filter(|i| restorable && i["invocation_files"] == true)
        .map(|inverse| {
            core()
                .and_then(|rt| {
                    skill_studio_core::ops_invocation::invocation_file_drift(rt, inverse).ok()
                })
                .unwrap_or(skill_studio_core::dto::DriftState::Unchecked)
        });
    let restore_unavailable_reason = match &capability {
        RestoreCapability::BackupExpired { .. } => {
            Some(skill_studio_core::backup_retention::BACKUP_EXPIRED_REASON.to_owned())
        }
        RestoreCapability::NoInverse if row.changed_nothing() => {
            Some(skill_studio_core::events::CHANGED_NOTHING_REASON.to_owned())
        }
        RestoreCapability::NoInverse
            if skill_studio_core::ops_undo_move::turn_off_split_id(store, &row)
                .ok()
                .flatten()
                .is_some() =>
        {
            Some(skill_studio_core::ops_undo_move::TURN_OFF_PARK_UNDO_REASON.to_owned())
        }
        _ => None,
    };
    let mut event = event_summary(row, store, &scope.history_root, app_data);
    event.drift = drift;
    event.restorable = restorable;
    event.force_restorable = force_restorable;
    event.restore_unavailable_reason = restore_unavailable_reason;
    if let RestoreCapability::Reverted { by } = capability {
        event.reverted_by = Some(by.0);
    }
    event
}

fn event_summary(
    row: EventRecord,
    store: &dyn HistoryStore,
    history: &Path,
    app_data: &Path,
) -> SkillEventDto {
    SkillEventDto {
        backup_path: backup_path_for(store, &row, history, app_data),
        drift: None,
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
        id: row.id.0,
        ts: row.ts.to_rfc3339(),
        kind: row.kind,
        skill: row.skill.0,
        harness: row.harness.map(|harness| harness.as_str().to_owned()),
        scope: row.scope,
        project_path: row
            .project_path
            .map(|path| path.to_string_lossy().into_owned()),
        status: row.status.as_str().to_owned(),
        restorable: false,
        force_restorable: false,
        restore_unavailable_reason: None,
        reverted_by: row.reverted_by.map(|id| id.0),
    }
}

/// Lists events newest-first, for the Activity view's History section.
#[tauri::command]
pub async fn list_skill_events(
    trace: crate::timing_log::IpcTrace,
    limit: Option<usize>,
    skill: Option<String>,
    app: tauri::AppHandle,
) -> Result<ActivityPage, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "list_skill_events", move || {
        let app_data = app_data_after_recovery(&app.state::<EventStoreState>())?;
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let data_root = super::core_runtime::data_root();
        activity_at(
            &home,
            &data_root,
            &app_data,
            limit.unwrap_or(200),
            skill.as_deref(),
        )
    })
    .await
}

/// The desktop's app-data folder, once startup recovery has finished.
fn app_data_after_recovery(state: &EventStoreState) -> Result<PathBuf, String> {
    let guard = locked_store(state)?;
    let store = guard.as_ref().ok_or("Event store is unavailable")?;
    Ok(store.app_data.clone())
}

/// Look up the row again at click time. As in Activity, a current row
/// shadows an older row with the same ID even when its backup is gone.
pub fn reveal_skill_backup_at(
    home: &Path,
    data_root: &Path,
    app_data: &Path,
    event_id: String,
) -> Result<(), String> {
    let id = EventId(event_id);
    let previous = previous_root(home, data_root);
    for root in std::iter::once(data_root).chain(previous.as_deref()) {
        let rt = super::core_runtime::build_runtime_for_projects_at(home, root, Vec::new(), &[])?;
        let Some(store) = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadIfExists)
            .map_err(|e| e.message)?
        else {
            continue;
        };
        if let Some(row) = store.get(&id).map_err(|e| e.message)? {
            let path = backup_path_for(store.as_ref(), &row, &rt.scope.history_root, app_data)
                .ok_or("This backup is no longer available.")?;
            return super::commands::open_in_finder_or_editor(&path, "reveal");
        }
    }
    Err("This change is no longer in Activity.".into())
}

#[tauri::command]
pub async fn reveal_skill_backup(
    trace: crate::timing_log::IpcTrace,
    event_id: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "reveal_skill_backup", move || {
        let app_data = app_data_after_recovery(&app.state::<EventStoreState>())?;
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        reveal_skill_backup_at(
            &home,
            &super::core_runtime::data_root(),
            &app_data,
            event_id,
        )
    })
    .await
}

/// Only the automatically discovered default can be a second owner.
/// A current event never depends on reading the previous folder.
fn previous_owner(
    active: &Runtime,
    home: &Path,
    data_root: &Path,
    id: &EventId,
) -> Result<Option<(Runtime, PathBuf)>, crate::timing_log::CommandError> {
    let Some(root) = previous_root(home, data_root) else {
        return Ok(None);
    };
    let Some(store) = active
        .ports
        .history
        .open(&active.scope, HistoryAccess::ReadIfExists)?
    else {
        return Ok(None);
    };
    if store.get(id)?.is_some() {
        return Ok(None);
    }
    let previous = super::core_runtime::build_runtime_write_at(home, &root)?;
    let Some(history) = previous
        .ports
        .history
        .open(&previous.scope, HistoryAccess::ReadIfExists)?
    else {
        return Ok(None);
    };
    if history.get(id)?.is_none() {
        return Ok(None);
    }
    Ok(Some((previous, root)))
}

/// Undoes one event through the core's `restore_event`, which takes its own
/// write lease: callers must not hold one. Takes `home`,
/// `data_root` and `app_data` explicitly so tests can point it at a
/// tempdir instead of the real machine.
fn core_restore_event_at(
    home: &Path,
    data_root: &Path,
    app_data: &Path,
    event_id: &str,
    force: bool,
) -> Result<RestoreOutcome, crate::timing_log::CommandError> {
    let rt = with_desktop_backups(
        super::core_runtime::build_runtime_write_at(home, data_root)?,
        data_root,
        app_data,
    );
    if let Some((previous, root)) =
        previous_owner(&rt, home, data_root, &EventId(event_id.to_owned()))?
    {
        let _folders = skill_studio_host::lock_data_folders(&[
            &data_root.join("history"),
            &root.join("history"),
        ])?;
        let previous = with_desktop_backups(previous, &root, app_data);
        return core_restore_in(&previous, event_id, force, |old, ctx, request| {
            skill_studio_core::ops::restore_previous_history(old, &rt, ctx, &request)
        });
    }
    let outcome = core_restore_in(&rt, event_id, force, |rt, ctx, request| {
        skill_studio_core::ops::restore_event(rt, ctx, &request)
    })?;
    // The next check for updates saves the same, so a failure only waits.
    if let Err(error) = super::skill_update_check::save_installed_after_undo(
        &rt,
        app_data,
        &outcome.reverted_event_id,
    ) {
        eprintln!("[undo] saving the installed version failed: {error}");
    }
    Ok(outcome)
}

/// Runs `restore`, one of the core's two undo operations, on one event with a
/// runtime the caller already built.
fn core_restore_in(
    rt: &Runtime,
    event_id: &str,
    force: bool,
    restore: impl FnOnce(
        &Runtime,
        &skill_studio_core::ports::OpContext,
        skill_studio_core::dto::RestoreRequest,
    ) -> Result<
        skill_studio_core::dto::RestoreOutcome,
        skill_studio_core::error::CoreError,
    >,
) -> Result<RestoreOutcome, crate::timing_log::CommandError> {
    let ctx = skill_studio_core::ports::OpContext::uncancellable(
        skill_studio_core::identity::CorrelationId(ulid::Ulid::generate().to_string()),
    );
    let request = skill_studio_core::dto::RestoreRequest {
        event_id: EventId(event_id.to_string()),
        force,
    };
    let result = restore(rt, &ctx, request);
    super::core_runtime::finish_core_command(
        skill_studio_core::ops::Operation::RestoreEvent,
        rt,
        &ctx,
        result,
    )
}

/// Undoes one event, as the Activity Undo button does: through the core's
/// `restore_event`, the same restore the CLI and MCP run.
pub fn restore_event_with_runtime(
    store: &EventStore,
    home: &Path,
    data_root: &Path,
    event_id: &str,
    force: bool,
) -> Result<(), String> {
    core_restore_event_at(home, data_root, &store.app_data, event_id, force)
        .map(|_| ())
        .map_err(crate::timing_log::CommandError::into_ipc_rejection)
}

/// See [`restore_event_with_runtime`].
#[tauri::command]
pub async fn restore_skill_event(
    trace: crate::timing_log::IpcTrace,
    event_id: String,
    force: bool,
    app: tauri::AppHandle,
) -> Result<RestoreOutcome, String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "restore_skill_event",
        move || {
            let app_data = app_data_after_recovery(&app.state::<EventStoreState>())?;
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let data_root = super::core_runtime::data_root();
            let outcome = core_restore_event_at(&home, &data_root, &app_data, &event_id, force)?;
            if !outcome.already_restored {
                skill_refresh::request_snapshot_rebuild(&app);
            }
            Ok(outcome)
        },
    )
    .await
}

/// Undoes each event a toast names, with one runtime and one targeted list
/// refresh. A park or unpark toast names one event per skill. A removal toast
/// names one event, and the core undoes its whole batch, newest first. An
/// event that cannot be undone is reported on its own result and does not stop
/// the rest.
pub fn restore_events_with_runtime(
    home: &Path,
    data_root: &Path,
    app_data: &Path,
    event_ids: &[String],
) -> Result<(Vec<BulkTargetResult>, Vec<String>), String> {
    let rt = with_desktop_backups(
        super::core_runtime::build_runtime_write_at(home, data_root)?,
        data_root,
        app_data,
    );
    let ctx = skill_studio_core::ports::OpContext::uncancellable(
        skill_studio_core::identity::CorrelationId(ulid::Ulid::generate().to_string()),
    );
    let ids: Vec<_> = event_ids.iter().cloned().map(EventId).collect();
    let results = if let Some(moves) = skill_studio_core::ops::restore_moves_each(&rt, &ctx, &ids) {
        let warnings = ctx.take_warnings();
        moves
            .into_iter()
            .map(|result| {
                let finished = super::core_runtime::finish_core_command(
                    skill_studio_core::ops::Operation::RestoreEvent,
                    &rt,
                    &ctx,
                    result,
                )
                .map(|_| ())
                .map_err(|error| super::core_runtime::with_batch_warnings(error, &warnings));
                BulkTargetResult::new(finished, None)
            })
            .collect()
    } else {
        BulkTargetResult::collect(event_ids, |event_id| {
            core_restore_in(&rt, event_id, false, |rt, ctx, request| {
                skill_studio_core::ops::restore_event_and_batch(rt, ctx, || Ok(request))
            })
            .map(|_| None)
        })
    };
    let store = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)
        .map_err(|e| e.message)?;
    let mut names = Vec::new();
    for (id, result) in event_ids.iter().zip(&results) {
        let Some(store) = &store else { break };
        let Ok(Some(row)) = store.get(&EventId(id.clone())) else {
            continue;
        };
        match row.batch() {
            // A batch that failed can still have brought some skills back.
            Some(batch) => names.extend(
                store
                    .group(skill_studio_core::events::RowGroup::Batch, &batch)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|row| row.skill.0),
            ),
            None if result.error.is_none() => names.push(row.skill.0),
            None => {}
        }
    }
    names.sort_unstable();
    names.dedup();
    Ok((results, names))
}

/// See [`restore_events_with_runtime`].
#[tauri::command]
pub async fn restore_skill_events(
    trace: crate::timing_log::IpcTrace,
    event_ids: Vec<String>,
    app: tauri::AppHandle,
) -> Result<Vec<BulkTargetResult>, String> {
    let timing_app = app.clone();
    crate::timing_log::time_batch_command_blocking(
        &timing_app,
        trace,
        "restore_skill_events",
        move || {
            let app_data = app_data_after_recovery(&app.state::<EventStoreState>())?;
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let data_root = super::core_runtime::data_root();
            let (results, names) =
                restore_events_with_runtime(&home, &data_root, &app_data, &event_ids)?;
            super::skill_park::emit_snapshot_for_names(&app, "restore_skill_events", names);
            Ok(results)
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
            let root_path = PathBuf::from(&root);
            let snapshot =
                super::skill_lifecycle::rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
            let (_, project) = validate_materialize_target(&snapshot, &target, &harness, &root)?;
            let rt = core_write_runtime(project.as_deref())?;
            skill_studio_core::ops_materialize::convert_root(
                &rt,
                &core_ctx(),
                &skill_studio_core::ops_materialize::ConvertRootRequest {
                    root: root_path,
                    harness: core_agent(&harness)?,
                },
            )
            .map_err(core_rejection)?;
            skill_refresh::request_snapshot_rebuild(&app);
            Ok(())
        },
    )
    .await
}

/// The selected copy's scoped Universal root and project, after checking
/// that `root` is the copy's agent folder and links exactly that root.
fn validate_materialize_target(
    snapshot: &SkillSnapshot,
    target: &LifecycleTarget,
    harness: &str,
    root: &str,
) -> Result<(PathBuf, Option<String>), String> {
    let universal_root = validate_materialize_request(snapshot, target, harness, root)?;
    let resolved_harness_root = std::fs::canonicalize(root)
        .map_err(|error| format!("Failed to resolve {root}: {error}"))?;
    let resolved_universal_root = std::fs::canonicalize(&universal_root).map_err(|error| {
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
    let deployment_id = target
        .deployment_id
        .as_deref()
        .ok_or("Conversion needs one copy id")?;
    let (_, deployment) = super::skill_lifecycle::find_deployment(snapshot, deployment_id)?;
    Ok((universal_root, deployment.project_path.clone()))
}

/// A core write runtime for a home copy, or for the project that holds one.
fn core_write_runtime(project: Option<&str>) -> Result<skill_studio_core::ports::Runtime, String> {
    match project {
        Some(project) => super::core_runtime::build_runtime_write_in_project(Path::new(project)),
        None => super::core_runtime::build_runtime_write(),
    }
}

fn core_ctx() -> skill_studio_core::ports::OpContext {
    skill_studio_core::ports::OpContext::uncancellable(skill_studio_core::identity::CorrelationId(
        ulid::Ulid::generate().to_string(),
    ))
}

/// The core id for `harness`, given as a wire name (`claude-code`) or as
/// the display label a scanned deployment carries (`Claude Code`).
fn core_agent(harness: &str) -> Result<skill_studio_core::identity::AgentId, String> {
    use skill_studio_core::identity::AgentId as CoreAgentId;
    CoreAgentId::parse_harness(harness)
        .or_else(|error| {
            AgentId::all()
                .into_iter()
                .find(|agent| agent.display_name() == harness)
                .map_or(Err(error), |agent| CoreAgentId::parse(agent.cli_name()))
        })
        .map_err(core_rejection)
}

fn core_rejection(error: skill_studio_core::CoreError) -> String {
    crate::timing_log::CommandError::from(error).into_ipc_rejection()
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
            let snapshot =
                super::skill_lifecycle::rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
            let (universal_root, project) =
                validate_materialize_target(&snapshot, &target, &harness, &root)?;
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
            let rt = core_write_runtime(project.as_deref())?;
            skill_studio_core::ops_materialize::convert_root_then_turn_off(
                &rt,
                &core_ctx(),
                &skill_studio_core::ops_materialize::ConvertThenTurnOffRequest {
                    root: root_path,
                    shared_root: universal_root,
                    skill: skill_studio_core::identity::SkillName(installed_skill.name.clone()),
                    harness: core_agent(&harness)?,
                    deployment_id: deployment_id.to_owned(),
                    deployment_path,
                    scope: deployment.scope.clone(),
                    project_path: deployment.project_path.as_deref().map(PathBuf::from),
                },
            )
            .map_err(core_rejection)?;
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
            let project_path = deployment.project_path.clone();
            let scope = match (deployment.scope.as_str(), &project_path) {
                ("global", _) => skill_studio_core::identity::RootScope::Global,
                ("project", Some(project)) => skill_studio_core::identity::RootScope::Project(
                    skill_studio_core::identity::ProjectRef(PathBuf::from(project)),
                ),
                _ => {
                    return Err(
                        "Make independent copy supports global or project copies".to_string()
                    )
                }
            };
            let skill = installed_skill.name.clone();
            let rt = core_write_runtime(project_path.as_deref())?;
            skill_studio_core::ops_independent_copy::make_independent_copy(
                &rt,
                &core_ctx(),
                &skill_studio_core::ops_independent_copy::IndependentCopyRequest {
                    link: PathBuf::from(&deployment.path),
                    expected_source: PathBuf::from(&universal.path),
                    skill: skill_studio_core::identity::SkillName(skill.clone()),
                    harness: core_agent(&deployment.agent)?,
                    scope,
                    slot: parsed.slot.clone(),
                    convert_whole_root: deployment.shared_via_whole_dir_link,
                },
            )
            .map_err(core_rejection)?;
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
        let project_path = deployment.project_path.clone();
        // The write scope holds both the link and the copy it will point at.
        let mut scope_projects: Vec<PathBuf> = project_path.iter().map(PathBuf::from).collect();

        let action_request = match action.as_str() {
            "remove" => skill_studio_core::ops_materialize::RepairLinkAction::Remove,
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
                scope_projects.extend(target_deployment.project_path.iter().map(PathBuf::from));
                let resolved_target = std::fs::canonicalize(&target_path)
                    .map_err(|e| format!("Failed to resolve {target}: {e}"))?;
                skill_studio_core::ops_materialize::RepairLinkAction::Relink {
                    target: resolved_target,
                }
            }
            other => return Err(format!("Unknown repair action: {other}")),
        };
        scope_projects.dedup();
        let rt = if scope_projects.is_empty() {
            super::core_runtime::build_runtime_write()?
        } else {
            super::core_runtime::build_runtime_for_projects(&scope_projects)?
        };
        skill_studio_core::ops_materialize::repair_link(
            &rt,
            &core_ctx(),
            &skill_studio_core::ops_materialize::RepairLinkRequest {
                link: link.clone(),
                skill: skill_studio_core::identity::SkillName(skill_name.clone()),
                harness: core_agent(&harness)?,
                action: action_request,
            },
        )
        .map_err(core_rejection)?;

        // A targeted rescan, not an in-memory patch: the skill's core health
        // (Broken, and the agents that load it, for Unused) comes from the scan.
        let affected_projects: Vec<PathBuf> = project_path.iter().map(PathBuf::from).collect();
        if let Err(error) = skill_refresh::reconcile_skill_names_and_emit(
            &app,
            &refresh_state,
            [skill_name],
            &affected_projects,
        ) {
            eprintln!("[repair_skill_link] targeted snapshot reconciliation failed: {error}");
            refresh_state.mark_skills_dirty();
        }
        Ok(())
    })
    .await
}

/// Kept files that hold a save Skill Studio moved aside, so the person
/// learns at startup that the save is not in the live file
/// (`ops_recovery::kept_editor_saves`). The app asks once; the call waits
/// for startup recovery to finish, and runs even when recovery stopped on
/// such a file.
#[tauri::command]
pub async fn kept_editor_saves(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<Vec<skill_studio_core::ops_recovery::KeptSave>, String> {
    crate::timing_log::time_command_after_recovery_attempt(
        &app,
        trace,
        "kept_editor_saves",
        read_kept_editor_saves,
    )
    .await
}

fn read_kept_editor_saves(
) -> Result<Vec<skill_studio_core::ops_recovery::KeptSave>, crate::timing_log::CommandError> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    let rt = super::core_runtime::build_runtime_write_at_with_search_dirs(
        &home,
        &super::core_runtime::data_root(),
        Vec::new(),
    )?;
    Ok(skill_studio_core::ops_recovery::kept_editor_saves(&rt)?)
}

/// Opens each kept save beside the live file it was meant for, in the user's
/// editor. It reads the pairs again and takes no path, so the webview cannot
/// name a file to open.
#[tauri::command]
pub async fn open_kept_editor_saves(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<(), String> {
    // As the read above: a kept save can be why recovery does not finish, and the files open anyway.
    crate::timing_log::time_command_after_recovery_attempt(
        &app,
        trace,
        "open_kept_editor_saves",
        || {
            let paths: Vec<std::path::PathBuf> = read_kept_editor_saves()?
                .into_iter()
                .flat_map(|save| [save.kept, save.original])
                .filter(|path| path.exists())
                .collect();
            if paths.is_empty() {
                return Err("No save is kept aside any more.".to_string().into());
            }
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            Ok(super::skill_editor::open_paths_in_editor(&home, &paths)?)
        },
    )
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
    fn event_dto_keeps_non_restorable_backend_policy() {
        let temp = tempfile::tempdir().unwrap();
        let data_root = temp.path().join("data-root");
        let store = EventStore::open_with_db(
            &temp.path().join("app-data"),
            &super::super::core_runtime::history_db_path(&data_root),
        )
        .unwrap();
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

        let rows = activity_at(temp.path(), &data_root, &store.app_data, 10, None)
            .unwrap()
            .events;
        assert!(!rows.iter().find(|row| row.id == id).unwrap().restorable);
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
            skills_revision: 0,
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
                exceptions: Vec::new(),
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
                health: Default::default(),
            }],
            projects: Vec::new(),
            project_folders: Vec::new(),
            project_repos: Default::default(),
            invocations: Vec::new(),
            agents_with_history: None,
            history_status: Default::default(),
            heatmap: skill_studio_core::skill_uses::InvocationHeatmap::default(),
            scanned_at: chrono::Utc::now().to_rfc3339(),
            update_check: Default::default(),
            opencode_config_kind: None,
            scan_partial: false,
            scan_observations: Vec::new(),
            unread_roots: Vec::new(),
            blocked_folders: Vec::new(),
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

    /// Undo of a done "Make independent copy" row from the desktop goes to
    /// the core, which owns these rows: the link comes back, copy ownership
    /// goes, and a second Undo returns the first receipt.
    #[test]
    fn undo_of_a_done_make_independent_copy_row_restores_the_link_and_removes_copy_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(temp.path()).unwrap().join("home");
        let data_root = home.join(".skill-studio");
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
        let rt = super::super::core_runtime::build_runtime_write_at(&home, &data_root).unwrap();
        let store = EventStore::open_with_db(
            &temp.path().join("app-data"),
            &super::super::core_runtime::history_db_path(&data_root),
        )
        .unwrap();

        let event_id = skill_studio_core::ops_independent_copy::make_independent_copy(
            &rt,
            &core_ctx(),
            &skill_studio_core::ops_independent_copy::IndependentCopyRequest {
                link: link.clone(),
                expected_source: source.clone(),
                skill: skill_studio_core::identity::SkillName("find-bugs".into()),
                harness: core_agent("Claude Code").unwrap(),
                scope: skill_studio_core::identity::RootScope::Global,
                slot: "claude-code".into(),
                convert_whole_root: false,
            },
        )
        .unwrap()
        .0;
        assert!(
            !super::super::skill_fork_registry::read_fork_registry(&home)
                .unwrap()
                .copies
                .is_empty()
        );

        restore_event_with_runtime(&store, &home, &data_root, &event_id, false).unwrap();
        let receipt = store.get(&event_id).unwrap().unwrap().reverted_by.unwrap();
        let count = activity_at(&home, &data_root, &store.app_data, 20, None)
            .unwrap()
            .events
            .len();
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
        assert_eq!(
            activity_at(&home, &data_root, &store.app_data, 20, None)
                .unwrap()
                .events
                .len(),
            count
        );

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
