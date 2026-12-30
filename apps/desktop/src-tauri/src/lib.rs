// Tauri logging and setup diagnostics go through println/eprintln today;
// the desktop app has no other console.
#![allow(clippy::print_stdout, clippy::print_stderr)]
// unwrap/expect/panic are fine in test code; production code must use ?
// or an explicit error.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// This crate's Cargo.toml downgrades `unsafe_code` from the workspace's
// `forbid` to `deny` for the same reason as skill-studio-host: a handful of
// genuine FFI blocks (POSIX process signaling, an atomic rename, a
// pre-startup HOME override) have no safe `std` wrapper. Each is a narrow,
// locally-`#[allow(unsafe_code)]`'d block with its own justification.
#![deny(unsafe_code)]

// ============================================================================
// Skill Studio - Rust Backend
// Skills.sh integration for skill discovery, installation, and management
// ============================================================================

mod atomic_file;
pub mod skills;
pub mod timing_log;
#[cfg(target_os = "macos")]
mod window_buttons;

use std::path::Path;

use tauri::Manager;

pub use skills::*;

/// Opens the event store against the core's shared history database
/// (`core_runtime::history_db_path`, under `core_runtime::data_root()`) while
/// still keeping backups and the journal under `app`'s own data dir
/// (docs/spec-event-store.md) - not `~/.agents`, which stays reserved for
/// `skill-studio.json`. Every desktop command that mutates through
/// `skill-studio-core`'s `ops` (park, unpark, install, etc.) writes its
/// history there too, so Activity and Undo see those events alongside the
/// desktop's own direct writes.
///
/// Also imports the desktop's pre-migration event log (its own
/// `events.sqlite3`, from before this shared file existed) once: a failed
/// or corrupt import only logs, so a bad legacy file never blocks startup.
///
/// Reconciliation is a separate step - see
/// [`reconcile_event_store_at_startup`] - so `run()` can run it off the UI
/// thread. A failure opening the store returns `None` rather than aborting
/// startup; every event command surfaces that as an ordinary `Err`.
///
/// Startup calls this only through [`skills::data_folder_status::check_and_open`].
/// Tests can pass fixture paths without a running Tauri app.
pub fn open_event_store_at(
    app_data_dir: &Path,
    data_root: &Path,
) -> Result<skills::event_store::EventStore, String> {
    let db_path = skills::core_runtime::history_db_path(data_root);
    let store = skills::event_store::EventStore::open_with_db(app_data_dir, &db_path)?;
    match store.import_legacy_events() {
        Ok(0) => {}
        Ok(imported) => eprintln!("[event_store] imported {imported} legacy event(s)"),
        Err(e) => eprintln!("[event_store] failed to import legacy events: {e}"),
    }
    Ok(store)
}

/// Repairs legacy event intents while startup holds every trusted scope
/// root's write lease and the command readiness gate is closed.
fn reconcile_event_store_at_startup(
    store: &skills::event_store::EventStore,
    home: &Path,
    data_root: &Path,
    guard: &skills::write_lease::WriteLeaseGuard,
    scope: &skill_studio_core::scope::NormalizedScope,
) {
    let fs = skill_studio_host::RealFs::new();
    match store.reconcile_at_startup(|row| {
        skill_studio_core::events::settle_pending_repair(
            &fs,
            scope,
            &row.id,
            &row.kind,
            &row.payload,
            row.inverse.as_ref(),
            || {
                let mut payload = row.payload.clone();
                payload["repair_published"] = true.into();
                store.patch_event_payload(&row.id, &payload).map_err(|e| {
                    skill_studio_core::CoreError::new(skill_studio_core::ErrorCode::Io, e)
                })
            },
        )
        .map_err(|error| error.to_string())
    }) {
        Ok(flipped) => {
            for row in &flipped {
                eprintln!(
                    "[event_store] event {} ({}) was pending at startup and is now {}",
                    row.id, row.kind, row.status
                );
            }
            if let Err(error) = recover_interrupted_conversions(home, data_root, guard) {
                eprintln!(
                    "[event_store] folder conversion and independent copy recovery did not run: {error}"
                );
            }
            let repair_rows = store
                .interrupted_frontmatter_repair_events()
                .unwrap_or_else(|error| {
                    eprintln!(
                        "[event_store] failed to list frontmatter repair recovery rows: {error}"
                    );
                    Vec::new()
                });
            for row in &repair_rows {
                if let Err(error) =
                    skills::skill_frontmatter_repair::reconcile_interrupted_frontmatter_repair(
                        store, home, row, guard,
                    )
                {
                    eprintln!(
                        "[event_store] frontmatter repair recovery for {} needs review: {error}",
                        row.id
                    );
                }
            }
        }
        Err(e) => eprintln!("[event_store] startup reconcile failed: {e}"),
    }
    store.retain_backups(guard.as_exclusive_guard());
}

/// Finishes or rolls back folder conversions a crash interrupted, under the
/// startup lease, through the same core recovery every core write runs.
fn recover_interrupted_conversions(
    home: &Path,
    data_root: &Path,
    guard: &skills::write_lease::WriteLeaseGuard,
) -> Result<(), String> {
    let rt = skills::core_runtime::build_runtime_write_at(home, data_root)?;
    let Some(mut store) = rt
        .ports
        .history
        .open(
            &rt.scope,
            skill_studio_core::ports::HistoryAccess::ReadWrite,
        )
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let (_, left) = skill_studio_core::ops_materialize::recover_interrupted_conversions(
        &rt,
        guard.as_exclusive_guard(),
        store.as_mut(),
    );
    for (id, error) in left {
        eprintln!(
            "[event_store] recovery for {} preserved ambiguous filesystem state: {error}",
            id.0
        );
    }
    Ok(())
}

/// Finishes what a crash left half done before any command may run. That needs
/// every scope root's lease, which a scan, this app's own first one included,
/// can hold for many seconds. So with nothing left behind, commands may run at
/// once. The retry of an interrupted folder change and the cleanup of old
/// backups wait for the lease on their own thread.
fn recover_at_startup(
    store: &skills::event_store::EventStore,
    home: &Path,
    data_root: &Path,
    lease: skills::write_lease::WriteLease,
) -> Result<(), String> {
    let fs = std::sync::Arc::new(skill_studio_host::RealFs::new());
    let nothing_left = store.has_unfinished_changes() == Ok(false)
        && matches!(
            skill_studio_core::journal::scope_journal_has_pending(home, fs),
            Ok(false)
        );
    if !nothing_left {
        return run_startup_recovery(home, data_root, &lease, |guard, scope| {
            reconcile_event_store_at_startup(store, home, data_root, guard, scope);
            reconcile_core_journal_at_startup(store, guard)
        });
    }
    let (home, app_data, data_root) = (
        home.to_path_buf(),
        store.app_data.clone(),
        data_root.to_path_buf(),
    );
    let cleanup = move || {
        let db_path = skills::core_runtime::history_db_path(&data_root);
        let store = skills::event_store::EventStore::open_with_db(&app_data, &db_path)?;
        run_startup_recovery(&home, &data_root, &lease, |guard, _| {
            if let Err(error) = recover_interrupted_conversions(&home, &data_root, guard) {
                eprintln!("[event_store] folder conversion and independent copy recovery did not run: {error}");
            }
            store.retain_backups(guard.as_exclusive_guard());
            Ok(())
        })
    };
    std::thread::Builder::new()
        .name("skill-studio-startup-cleanup".into())
        .spawn(move || {
            if let Err(error) = cleanup() {
                eprintln!("[event_store] startup cleanup deferred: {error}");
            }
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Runs `work` and then the core journal's own recovery and cleanup, under
/// every trusted scope root's lease.
fn run_startup_recovery(
    home: &Path,
    data_root: &Path,
    lease: &skills::write_lease::WriteLease,
    work: impl FnOnce(
        &skills::write_lease::WriteLeaseGuard,
        &skill_studio_core::scope::NormalizedScope,
    ) -> Result<(), String>,
) -> Result<(), String> {
    let runtime =
        skills::core_runtime::build_runtime_write_at_with_search_dirs(home, data_root, Vec::new())?;
    let guard = lease.acquire_for_startup(&runtime.scope.lease_keys())?;
    work(&guard, &runtime.scope)?;
    skill_studio_core::journal::reconcile_scope_journal(&runtime, guard.as_exclusive_guard())
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Recovers the desktop journal under the startup coordinator's lease.
fn reconcile_core_journal_at_startup(
    store: &skills::event_store::EventStore,
    guard: &skills::write_lease::WriteLeaseGuard,
) -> Result<(), String> {
    let fs = skill_studio_host::RealFs::new();
    match skill_studio_core::journal::reconcile(store, guard.as_exclusive_guard(), &fs) {
        Ok(report) => {
            for id in &report.reversed {
                eprintln!(
                    "[event_store] core journal plan {id:?} was pending at startup - reversed"
                );
            }
            for interrupted in &report.interrupted {
                eprintln!(
                    "[event_store] core journal plan {:?} could not be reversed: {}",
                    interrupted.id, interrupted.error
                );
            }
            if !report.interrupted.is_empty() {
                return Err("Desktop journal recovery did not finish. Resolve the interrupted plans before writing.".into());
            }
            for id in &report.resolved_without_steps {
                eprintln!("[event_store] core journal plan {id:?} had no steps - marked failed");
            }
        }
        Err(error) => return Err(error.to_string()),
    }
    Ok(())
}

/// When `SKILL_STUDIO_FIXTURE` names a directory, points every `HOME`
/// resolution in the app - `dirs::home_dir()` throughout the desktop crate,
/// and `RuntimeScope::live` vs. `RuntimeScope::fixture` in
/// `skill_refresh::build_snapshot` - at that directory instead of the real
/// one, for the manual fixture-mode checklist in
/// `docs/spec-core-primitives.md` section 11.5. Must run before anything
/// else reads `HOME` (the refresh thread, the event store), so it's the
/// very first thing `run()` does.
///
/// SAFETY: single-threaded at this point - `run()` hasn't spawned the
/// refresh thread or handed control to Tauri yet, so nothing else reads
/// `HOME` concurrently with this write.
fn apply_fixture_home_override() {
    if let Some(fixture) = std::env::var_os("SKILL_STUDIO_FIXTURE") {
        eprintln!(
            "skill-studio: SKILL_STUDIO_FIXTURE set, running against fixture home {}",
            fixture.to_string_lossy()
        );
        // Safety: this runs before `run()` spawns the refresh thread or
        // hands control to Tauri, so nothing else reads or writes `HOME`
        // concurrently with this write.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("HOME", &fixture);
        }
    }
}

/// Only web links may leave the app. `file:`, `javascript:` and custom
/// schemes (`vscode:`, `x-apple.*:`) would let page content launch local
/// handlers, so they are refused.
fn is_openable_external_url(url: &tauri::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Every `target="_blank"` link and `window.open` call lands here. The
/// webview never opens a window of its own: web links go to the system
/// default browser and everything else is dropped.
fn route_new_window<R: tauri::Runtime>(url: &tauri::Url) -> tauri::webview::NewWindowResponse<R> {
    let (to_open, response) = plan_new_window(url);
    if let Some(target) = to_open {
        // A worker thread keeps the webview callback from blocking, and
        // `status()` waits on the child so no zombie `open` is left behind.
        std::thread::spawn(move || {
            match std::process::Command::new("open").arg(&target).status() {
                Ok(status) if status.success() => {}
                Ok(status) => eprintln!("[external_link] open {target} exited with {status}"),
                Err(error) => eprintln!("[external_link] could not open {target}: {error}"),
            }
        });
    }
    response
}

/// The decision without the side effect: the URL to hand to `open` (if any)
/// and the response for the webview, which is always `Deny`.
fn plan_new_window<R: tauri::Runtime>(
    url: &tauri::Url,
) -> (Option<String>, tauri::webview::NewWindowResponse<R>) {
    let to_open = is_openable_external_url(url).then(|| url.to_string());
    (to_open, tauri::webview::NewWindowResponse::Deny)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
// `run()` is the process entry point (called only from `main()`); a failure
// building or running the Tauri event loop is fatal and unrecoverable, so
// the standard Tauri quickstart pattern of `.expect()` here - rather than
// threading a `Result` back through `main()` - is the idiom.
#[allow(clippy::expect_used)]
pub fn run() {
    let launched = std::time::Instant::now();
    apply_fixture_home_override();
    // macOS starts the app without the shell's variables, so a folder moved in
    // a shell profile is read from the login shell. A fixture home ignores them.
    if std::env::var_os("SKILL_STUDIO_FIXTURE").is_none() {
        skill_studio_host::fill_folder_variables_from_login_shell();
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            // The main window is declared in tauri.conf.json with
            // `create: false` so it can be built here with the new-window
            // handler attached.
            let window_config = app
                .config()
                .app
                .windows
                .first()
                .ok_or("tauri.conf.json declares no main window")?;
            // Set in the config, because the builder's own setter reaches only
            // the web view, and the window loses the position after full screen.
            #[cfg(target_os = "macos")]
            let window_config = &tauri::utils::config::WindowConfig {
                traffic_light_position: window_buttons::position(),
                ..window_config.clone()
            };
            tauri::WebviewWindowBuilder::from_config(app.handle(), window_config)?
                .on_new_window(|url, _features| route_new_window(&url))
                .build()?;

            // Reads `~/.agents/skill-studio.json`, not `app_data_dir` -
            // independent of the data-folder migration below - so this runs
            // first: a panic anywhere else in setup, including that
            // migration and `skill_refresh::init`, is still caught by the
            // hook `telemetry::init` installs.
            let home = dirs::home_dir();
            let registry_telemetry_enabled = home
                .as_ref()
                .and_then(|home| skills::skill_fork_registry::read_fork_registry(home).ok())
                .is_some_and(|registry| registry.telemetry_enabled);
            let telemetry_enabled = skill_studio_host::telemetry::consent_with_env(
                registry_telemetry_enabled,
                &skill_studio_host::telemetry::TelemetryProcessEnv::from_process(),
            );
            // Re-check a saved off before each send so a CLI `telemetry off`
            // stops an already-open desktop session without a restart.
            let consent = match home {
                Some(home) => {
                    skill_studio_host::telemetry::Consent::with_home(telemetry_enabled, home)
                }
                None => skill_studio_host::telemetry::Consent::new(telemetry_enabled),
            };
            let telemetry_guard = skill_studio_host::telemetry::init(
                skill_studio_host::telemetry::Surface::Desktop,
                env!("CARGO_PKG_VERSION"),
                consent.clone(),
            );
            let assets = app.asset_resolver();
            let webview_telemetry = skill_studio_host::telemetry::WebviewTelemetry::init(
                env!("CARGO_PKG_VERSION"),
                consent.clone(),
                move || skills::telemetry_commands::read_webview_bundle(&assets),
            );
            app.manage(skills::telemetry_commands::TelemetryState {
                consent,
                guard: std::sync::Mutex::new(telemetry_guard),
                webview: webview_telemetry,
            });

            // The version gate must run before the event-store opener or background writers.
            let (data_folder_message, event_store) = match app.path().app_data_dir() {
                Ok(app_data) => skills::data_folder_status::check_and_open_with_fixture(
                    &app_data,
                    &skills::core_runtime::data_root(),
                    std::env::var_os("SKILL_STUDIO_FIXTURE")
                        .as_deref()
                        .map(std::path::Path::new),
                ),
                Err(error) => (
                    Some(format!("Could not resolve the data folder: {error}")),
                    None,
                ),
            };
            skill_studio_host::telemetry::record_desktop_data_folder(
                data_folder_message.is_some(),
                event_store.is_some(),
            );
            app.manage(skills::data_folder_status::DataFolderStatusState(
                std::sync::Mutex::new(data_folder_message.clone()),
            ));

            let refresh_state = skills::skill_refresh::init(app.handle(), launched);
            app.manage(refresh_state);
            app.manage(skills::skill_add_operation::AddSkillOperationState::default());
            app.manage(skills::commands::UpdateAllCancelState::default());
            skills::skill_update_check::spawn_update_check_loop(app.handle().clone());
            // Unit 6.2: in-app update through tauri-plugin-updater. The
            // engine is managed state so the launch check below, the
            // four-hour loop, and the manual "Check for updates" command
            // all share one `ready`-to-install slot.
            app.manage(skills::skill_update::UpdateEngineState(
                std::sync::Arc::new(skills::skill_update::UpdateEngine::new(
                    skills::skill_update::TauriUpdaterPort::new(app.handle().clone()),
                )),
            ));
            skills::skill_update::spawn_update_check_loop(app.handle().clone());

            let recovery_state =
                skills::event_commands::EventStoreState::with_recovery(event_store, |store| {
                    recover_at_startup(
                        store,
                        &dirs::home_dir().ok_or("Could not find home directory")?,
                        &skills::core_runtime::data_root(),
                        skills::write_lease::WriteLease::default(),
                    )
                })
                .map_err(std::io::Error::other)?;
            app.manage(recovery_state);

            // Trims timing.jsonl to its 30-day retention once per process
            // start (unit 6.5); off the main thread, since it's a full read
            // and rewrite of the log.
            let timing_app = app.handle().clone();
            tauri::async_runtime::spawn_blocking(move || timing_log::trim_on_open(&timing_app));

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            skills::background_work::get_background_status,
            skills::background_work::record_webview_background_failure,
            skills::app_version::app_version,
            skills::data_folder_status::data_folder_status,
            // In-app update (unit 6.2)
            skills::skill_update::check_for_update,
            skills::skill_update::get_update_status,
            skills::skill_update::get_automatic_updates,
            skills::skill_update::set_automatic_updates,
            skills::skill_update::install_update,
            skills::add_method_defaults::get_add_method_defaults,
            // Skills.sh integration
            skills::commands::search_skills,
            skills::commands::get_popular_skills,
            skills::commands::get_skill_details,
            skills::commands::get_install_counts,
            skills::commands::get_installed_skills,
            skills::commands::remove_skill,
            skills::commands::remove_skills,
            skills::commands::update_skill,
            skills::commands::update_all_skills,
            skills::commands::cancel_update_all,
            skills::commands::read_installed_skill_md,
            skills::commands::write_installed_skill_md_if_unchanged,
            skills::skill_frontmatter_repair::preview_skill_frontmatter_repair,
            skills::skill_frontmatter_repair::apply_skill_frontmatter_repair,
            skills::skill_fix::fix_skill,
            skills::skill_fix::open_conflict_paths,
            skills::commands::open_skill_path,
            skills::commands::get_editor_choices,
            skills::commands::set_preferred_editor,
            skills::telemetry_commands::get_saved_telemetry_choice,
            skills::telemetry_commands::get_telemetry_enabled,
            skills::telemetry_commands::set_telemetry_enabled,
            skills::telemetry_commands::usage_notice_due,
            skills::telemetry_commands::save_usage_notice_shown,
            skills::telemetry_commands::record_usage_active,
            skills::telemetry_commands::feedback_available,
            skills::telemetry_commands::send_feedback,
            skills::telemetry_commands::get_webview_telemetry,
            skills::telemetry_commands::send_webview_envelope,
            // Fork / Pull upstream / Un-fork
            skills::skill_fork::fork_skill,
            skills::skill_fork::pull_fork_upstream,
            skills::skill_fork::unfork_skill,
            // Add skill
            skills::skill_install::add_skill,
            skills::skill_create::check_pasted_skill,
            skills::skill_create::create_pasted_skill,
            skills::skill_add_operation::start_add_skill_operation,
            skills::skill_add_operation::start_add_skills_operation,
            skills::skill_add_operation::get_add_skill_operation,
            skills::skill_add_operation::cancel_add_skill_operation,
            skills::skill_add_operation::confirm_add_skill_trust,
            skills::github_skill_listing::list_github_skills,
            // Packs
            skills::skill_pack::pack_list,
            skills::skill_pack::pack_add,
            skills::skill_pack::pack_update,
            skills::skill_pack::pack_remove,
            skills::skill_pack::pack_restore,
            skills::skill_pack::pack_switch_source,
            skills::skill_pack::pack_export,
            // Park (disable globally) / per-harness disable / invocation policy
            skills::skill_local_edits::skill_local_edits,
            skills::skill_park::park_skill,
            skills::skill_park::unpark_skill,
            skills::skill_park::park_check,
            skills::skill_listing::skill_listing,
            skills::skill_listing::open_listing_setting,
            skills::skill_listing::save_listing_setting,
            skills::skill_sessions::skill_sessions,
            skills::skill_usage_compare::skill_usage_compare,
            skills::skill_park::discard_skill_copy,
            skills::skill_park::unlist_parked_dotagents,
            skills::skill_park::park_skills,
            skills::skill_park::unpark_skills,
            skills::skill_split::split_skill,
            skills::skill_split::split_skill_targets,
            skills::skill_split::turn_off_for_agent,
            skills::skill_split::turn_on_for_agent,
            skills::skill_split::turn_off_check,
            skills::skill_harness_disable::restore_moved_deployment,
            skills::skill_invocation::set_skills_invocation,
            skills::commands::set_plugin_enabled,
            skills::commands::uninstall_plugin,
            skills::commands::update_plugin,
            // Event store: History and per-harness materialize disable
            skills::event_commands::list_skill_events,
            skills::event_commands::restore_skill_event,
            skills::event_commands::restore_skill_events,
            skills::event_commands::materialize_harness_root,
            skills::event_commands::materialize_harness_root_then_disable,
            skills::event_commands::make_skill_independent_copy,
            skills::event_commands::repair_skill_link,
            skills::event_commands::kept_editor_saves,
            // Background refresh / invocation snapshot
            skills::skill_update_check::check_skill_updates_now,
            skills::skill_refresh::get_skill_snapshot,
            skills::skill_refresh::request_skill_rescan,
            skills::skill_refresh::rescan_skills_now,
            skills::skill_refresh::get_tracked_projects,
            skills::skill_refresh::register_skill_projects,
            skills::skill_refresh::unregister_skill_project,
            skills::skill_refresh::remove_skill_project,
            skills::skill_refresh::import_tracked_projects,
            skills::skill_refresh::get_discovery_sources,
            skills::skill_refresh::set_discovery_source,
            skills::skill_project_folders::list_project_folders,
            // First-run harness detection (unit 3.2)
            skills::harness_first_run::detect_harnesses,
            skills::harness_first_run::check_requirements,
            skills::harness_first_run::get_harnesses_choice,
            skills::harness_first_run::save_harnesses_choice,
            skills::harness_first_run::set_harness_enabled,
            // MCP server setup in agent configs
            skills::served_skills::list_served_skills,
            skills::skill_mcp_connect::get_mcp_connections,
            skills::skill_mcp_connect::connect_mcp,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(move |app, event| {
            if let tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Focused(true),
                ..
            } = &event
            {
                if label == "main" {
                    if let Some(state) = app.try_state::<skills::skill_refresh::SkillRefreshState>()
                    {
                        state.window_focused();
                    }
                }
            }
            if let tauri::RunEvent::Exit = event {
                let Some(state) = app.try_state::<skills::telemetry_commands::TelemetryState>()
                else {
                    return;
                };
                if let Some(webview) = &state.webview {
                    webview.shutdown();
                }
                let taken_guard = state
                    .guard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(guard) = taken_guard {
                    let flushed = skill_studio_host::telemetry::shutdown(guard);
                    #[cfg(debug_assertions)]
                    eprintln!("[telemetry] shutdown flush complete: {flushed}");
                    #[cfg(not(debug_assertions))]
                    let _ = flushed;
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::{is_openable_external_url, plan_new_window, recover_at_startup};
    use tauri::webview::NewWindowResponse;

    fn parse(url: &str) -> tauri::Url {
        url.parse().expect("test URL parses")
    }

    /// Flow: the app opens while a scan holds the home folder's lease: its own
    /// first scan, or an agent's. Expectation: with nothing to recover, commands
    /// may run at once, and old backups go when the scan ends. After a crash in
    /// the middle of a change, commands wait until recovery has the lease, at
    /// that one start only. A failure means Home waits for the whole scan, old
    /// backups pile up, or a command reads files a crash left half changed.
    #[test]
    fn only_an_unfinished_change_makes_startup_wait_for_a_running_scan() {
        use skill_studio_core::backup_retention::BACKUP_RETENTION_COUNT;
        use skill_studio_core::ports::{LeaseKey, LeaseMode, LeaseProvider};
        use std::time::Duration;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let [home, app_data, data_root] = ["home", "app-data", "data"].map(|name| root.join(name));
        let skill = home.join(".agents/skills/alpha");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "alpha").unwrap();
        let open = || {
            let db_path = crate::skills::core_runtime::history_db_path(&data_root);
            crate::skills::event_store::EventStore::open_with_db(&app_data, &db_path).unwrap()
        };
        let start = || {
            let (home, data_root) = (home.clone(), data_root.clone());
            let store = open();
            let (sent, ready) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let lease = crate::skills::write_lease::WriteLease::for_data_root(&data_root);
                let _ = sent.send(recover_at_startup(&store, &home, &data_root, lease));
            });
            ready
        };
        let begin_scan = || {
            let key = LeaseKey {
                canonical_root: home.clone(),
            };
            skill_studio_host::FileLease::new(data_root.join("leases"))
                .acquire(&[key], LeaseMode::Shared, Duration::from_secs(20))
                .unwrap()
        };
        let draft = crate::skills::event_store::EventDraft {
            kind: "park".into(),
            skill: "alpha".into(),
            harness: None,
            scope: Some("global".into()),
            project_path: None,
            payload: serde_json::json!({}),
            inverse: Some(serde_json::json!({ "op": "restore_backup", "path": skill })),
            backup_dir: None,
            restorable: true,
        };
        let backups: Vec<_> = (0..=BACKUP_RETENTION_COUNT)
            .map(|_| {
                let id = crate::skills::event_store::allocate_id();
                open()
                    .backup_paths(&id, std::slice::from_ref(&skill))
                    .unwrap();
                let backup_dir = format!("backups/{id}");
                let backup = app_data.join(&backup_dir);
                let old = crate::skills::event_store::EventDraft {
                    backup_dir: Some(backup_dir),
                    ..draft.clone()
                };
                open().record(&id, &old).unwrap();
                open()
                    .finish(&id, crate::skills::event_store::EventStatus::Done)
                    .unwrap();
                backup
            })
            .collect();
        rusqlite::Connection::open(crate::skills::core_runtime::history_db_path(&data_root))
            .unwrap()
            .execute("UPDATE events SET ts = '2020-01-01T00:00:00+00:00'", [])
            .unwrap();
        let kept = || backups.iter().filter(|backup| backup.exists()).count();

        let scan = begin_scan();
        let ready = start().recv_timeout(Duration::from_secs(20));
        assert_eq!(ready, Ok(Ok(())), "startup waited for the scan");
        assert_eq!(kept(), backups.len());
        drop(scan);
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while kept() == backups.len() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(kept(), BACKUP_RETENTION_COUNT);

        let scan = begin_scan();
        let id = crate::skills::event_store::allocate_id();
        open().record(&id, &draft).unwrap();
        let recovering = start();
        assert!(recovering.recv_timeout(Duration::from_millis(500)).is_err());
        drop(scan);
        let ready = recovering.recv_timeout(Duration::from_secs(20));
        assert_eq!(ready, Ok(Ok(())));
        assert_eq!(open().get(&id).unwrap().unwrap().status, "interrupted");

        let _scan = begin_scan();
        let ready = start().recv_timeout(Duration::from_secs(20));
        assert_eq!(ready, Ok(Ok(())), "a settled crash slows every later start");
    }

    // Flow: a user clicks a target="_blank" link in a skill's markdown.
    // Expectation: web links open in the system browser.
    // Failure: a link silently does nothing, as before this fix.
    #[test]
    fn external_link_filter_allows_http_and_https() {
        assert!(is_openable_external_url(&parse("https://skills.sh/a/b")));
        assert!(is_openable_external_url(&parse("http://example.com/")));
    }

    // Flow: skill markdown, which is untrusted, contains a link with a
    // local or custom scheme.
    // Expectation: the click opens nothing.
    // Failure: page content launches a local file or app handler.
    #[test]
    fn external_link_filter_refuses_file_javascript_and_custom_schemes() {
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "vscode://file/etc/passwd",
            "x-apple.systempreferences:com.apple.preference",
            "data:text/html,hi",
            "ftp://example.com/",
        ] {
            assert!(
                !is_openable_external_url(&parse(url)),
                "{url} must be refused"
            );
        }
    }

    // Flow: any new-window request (http, file:, javascript:) reaches the handler.
    // Expectation: the webview is always told Deny; only the http URL is queued for `open`.
    // Failure: Allow lets the webview open a window, or a local scheme reaches `open`.
    #[test]
    fn new_window_is_always_denied_and_only_web_urls_are_opened() {
        let cases = [
            ("https://skills.sh/a/b", Some("https://skills.sh/a/b")),
            ("file:///etc/passwd", None),
            ("javascript:alert(1)", None),
        ];
        for (url, expected) in cases {
            let (to_open, response) = plan_new_window::<tauri::Wry>(&parse(url));
            assert!(
                matches!(response, NewWindowResponse::Deny),
                "{url} must be denied"
            );
            assert_eq!(to_open.as_deref(), expected, "{url}");
        }
    }
}
