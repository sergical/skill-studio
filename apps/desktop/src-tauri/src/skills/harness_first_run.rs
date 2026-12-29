// ============================================================================
// Skills Module - harness_first_run
// Detection runs in the blocking pool on each launch. The saved choice controls
// which agents are on; detecting an agent never changes that choice.
// ============================================================================

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use skill_studio_core::dto::HarnessesRequest;
use skill_studio_core::harness::HarnessReport;
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::{self, Operation};
use skill_studio_core::ports::OpContext;
use skill_studio_core::requirements::RequirementCheck;
use tauri::Manager;

/// The first-run screen's saved choice, round-tripped through the registry.
/// Kept small and documented per unit 3.2's issue: unit 4.4 reads `kept` to
/// decide which harnesses the rest of the app still shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HarnessesChoice {
    /// Catalog ids (`AgentId::as_str()`, e.g. `"claude-code"`) of the rows
    /// the user kept on the first-run screen.
    #[serde(deserialize_with = "deserialize_kept")]
    pub kept: Vec<String>,
    /// Whether the user opted in to searching harness history (Codex
    /// `config.toml` trust rows, Claude Code transcripts, ...) for project
    /// folders, mirroring the per-harness discovery switch in
    /// `docs/flows.md`.
    pub search_project_folders: bool,
    /// RFC 3339 timestamp of the save, for a support report; not read by any
    /// decision in the app.
    pub saved_at: String,
}

fn deserialize_kept<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Vec::<String>::deserialize(deserializer).map(|ids| {
        ids.into_iter()
            .map(|id| {
                skill_studio_core::identity::AgentId::parse_harness(&id)
                    .map_or(id, |parsed| parsed.as_str().to_owned())
            })
            .collect()
    })
}

/// Runs `ops::harnesses` off the UI thread, for the first-run screen.
#[tauri::command]
pub async fn detect_harnesses(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<HarnessReport, String> {
    crate::timing_log::time_command_async(
        &app,
        trace,
        "detect_harnesses",
        detect_harnesses_with_runtime(super::core_runtime::build_runtime_detect),
    )
    .await
    .map_err(crate::timing_log::CommandError::into_ipc_rejection)
}

/// The command body, kept apart so the test that pins the probes to
/// `spawn_blocking` can run it without a `tauri::AppHandle`. The runtime is
/// built inside the blocking closure because the login shell can block.
pub async fn detect_with_runtime(
    build_runtime: impl FnOnce() -> Result<skill_studio_core::ports::Runtime, String> + Send + 'static,
) -> Result<HarnessReport, String> {
    detect_harnesses_with_runtime(build_runtime)
        .await
        .map_err(crate::timing_log::CommandError::into_ipc_rejection)
}

async fn detect_harnesses_with_runtime(
    build_runtime: impl FnOnce() -> Result<skill_studio_core::ports::Runtime, String> + Send + 'static,
) -> Result<HarnessReport, crate::timing_log::CommandError> {
    let joined = crate::timing_log::spawn_blocking_in_span(move || {
        let rt = build_runtime()?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = ops::harnesses(&rt, &ctx, &HarnessesRequest {});
        super::core_runtime::finish_core_command(Operation::Harnesses, &rt, &ctx, result)
    })
    .await;
    crate::timing_log::join_result_to_err("detect_harnesses", joined)
}

/// Checks what Skill Studio needs on this Mac (Node.js, Git, the GitHub CLI,
/// network access) off the UI thread, for the first-run screen. Uses the
/// login shell's `PATH`, the same tools the app runs later.
#[tauri::command]
pub async fn check_requirements(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<Vec<RequirementCheck>, String> {
    crate::timing_log::time_command_async(&app, trace, "check_requirements", async {
        let joined = crate::timing_log::spawn_blocking_in_span(|| {
            let rt = super::core_runtime::build_runtime_detect()?;
            let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
            Ok(skill_studio_core::requirements::check(&rt, &ctx))
        })
        .await;
        crate::timing_log::join_result_to_err::<_, String>("check_requirements", joined)
    })
    .await
}

/// The saved first-run choice, or `None` when the screen has never been
/// completed - the frontend's signal to show it.
#[tauri::command]
pub async fn get_harnesses_choice(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<Option<HarnessesChoice>, String> {
    crate::timing_log::time_command_blocking(&app, trace, "get_harnesses_choice", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        Ok(super::skill_fork_registry::read_fork_registry(&home)?.harnesses)
    })
    .await
}

/// Saves the first-run screen's choice, so the next launch skips it. Takes
/// `home`'s `WriteLease` before reading the registry, not just before
/// writing it, so this read-modify-write can't lose a concurrent writer's
/// change the way an unguarded read followed by a locked write could -
/// matching every other registry mutation in this module family (see
/// `skill_harness_disable.rs`). Also saves `telemetry_enabled` from
/// the same screen's telemetry switch, so the first run's choice is the
/// registry's only value for it rather than whatever the default happened
/// to be. When `telemetry_touched` is false, the current saved choice is
/// kept under the same lock so a CLI `telemetry off` is not overwritten.
#[tauri::command]
pub async fn save_harnesses_choice(
    trace: crate::timing_log::IpcTrace,
    choice: HarnessesChoice,
    telemetry_enabled: bool,
    telemetry_touched: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    let consent = app
        .state::<super::telemetry_commands::TelemetryState>()
        .consent
        .clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "save_harnesses_choice",
        move || {
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let write_lease = super::write_lease::WriteLease::default();
            let discovery_changed = save_harnesses_choice_at(
                &write_lease,
                &home,
                choice,
                telemetry_enabled,
                telemetry_touched,
                &consent,
                &skill_studio_host::telemetry::TelemetryProcessEnv::from_process(),
            )?;
            super::telemetry_commands::record_usage_active();
            if discovery_changed {
                // The startup scan can finish while Setup is open. Publish the
                // new inventory before Continue reveals it, after releasing the lease.
                let state = app.state::<super::skill_refresh::SkillRefreshState>();
                super::skill_refresh::rebuild_snapshot_now(&app, &state)
                    .inspect_err(|_| state.mark_skills_dirty())?;
            }
            Ok(())
        },
    )
    .await
}

#[tauri::command]
pub async fn set_harness_enabled(
    trace: crate::timing_log::IpcTrace,
    id: String,
    enabled: bool,
    app: tauri::AppHandle,
) -> Result<HarnessesChoice, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "set_harness_enabled", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        set_harness_enabled_at(
            &super::write_lease::WriteLease::default(),
            &home,
            &id,
            enabled,
        )
    })
    .await
}

fn set_harness_enabled_at(
    lease: &super::write_lease::WriteLease,
    home: &std::path::Path,
    id: &str,
    enabled: bool,
) -> Result<HarnessesChoice, String> {
    if !skill_studio_core::harness::HarnessCatalog::builtin()
        .facts
        .iter()
        .any(|facts| facts.id.as_str() == id)
    {
        return Err("Choose a known agent.".into());
    }
    let guard = lease.try_acquire(home)?;
    let mut registry = super::skill_fork_registry::read_fork_registry(home)?;
    let choice = registry
        .harnesses
        .as_mut()
        .ok_or("Complete the welcome screen first.")?;
    choice.kept.retain(|kept| kept != id);
    if enabled {
        choice.kept.push(id.to_string());
    }
    choice.saved_at = chrono::Utc::now().to_rfc3339();
    let choice = choice.clone();
    super::skill_fork_registry::write_fork_registry_locked(&guard, home, &mut registry)?;
    Ok(choice)
}

/// The locked read-modify-write body of `save_harnesses_choice`, kept apart
/// so a test can drive it with a plain `home` path - `tauri::AppHandle`
/// can't be constructed outside a running app (see `detect_with_runtime`'s
/// own split for the same reason). Takes the `WriteLease` itself, not just
/// `home`, so a test can root it under a tempdir with
/// `WriteLease::with_lease_root` instead of the real data root. Takes `Consent` the same way, so the
/// first-run screen's telemetry choice takes effect without a restart the
/// same way Settings' toggle does. Takes `env` as a parameter, so a test
/// can drive an off in the environment without touching the real process env.
/// Returns whether the set of enabled discovery sources changed.
fn save_harnesses_choice_at(
    write_lease: &super::write_lease::WriteLease,
    home: &std::path::Path,
    choice: HarnessesChoice,
    telemetry_enabled: bool,
    telemetry_touched: bool,
    consent: &skill_studio_host::telemetry::Consent,
    env: &skill_studio_host::telemetry::TelemetryProcessEnv,
) -> Result<bool, String> {
    let guard = write_lease.try_acquire(home)?;
    let mut registry = super::skill_fork_registry::read_fork_registry(home)?;
    // Setup's off switch covers every history source. Leaving it on keeps
    // any per-agent choices already saved in Settings.
    let mut discovery_changed = false;
    if !choice.search_project_folders {
        for harness in skill_studio_host::discovery_harnesses() {
            discovery_changed |= registry.discovery.is_enabled(harness);
            registry.discovery.set(harness, false);
        }
    }
    registry.harnesses = Some(choice);
    let enabled = if telemetry_touched {
        telemetry_enabled
    } else {
        // Resolve under the home write lease so a concurrent `telemetry off`
        // cannot land between a frontend re-read and this write.
        match skill_studio_host::telemetry::saved_telemetry_choice(home)? {
            Some(saved) => saved,
            None => telemetry_enabled,
        }
    };
    registry.telemetry_enabled = enabled;
    registry.usage_notice_shown = true;
    super::skill_fork_registry::write_fork_registry_locked(&guard, home, &mut registry)?;
    consent.set(skill_studio_host::telemetry::consent_with_env(enabled, env));
    Ok(discovery_changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::harness::HarnessState;
    use skill_studio_core::ports::{OpContext, Ports, Runtime};
    use skill_studio_core::{harness::HarnessCatalog, RuntimeScope};
    use std::sync::Arc;

    #[test]
    fn first_run_reports_claude_install_method_from_fixture_home_or_drops_the_verified_method() {
        let home = tempfile::tempdir().unwrap();
        let method = "native";
        let config = home.path().join(".claude.json");
        std::fs::write(
            &config,
            serde_json::to_vec(&serde_json::json!({"installMethod": method})).unwrap(),
        )
        .unwrap();
        let scope = RuntimeScope::fixture(home.path());
        let ports = skill_studio_host::default_ports(
            home.path().join(".leases"),
            Arc::new(HarnessCatalog::builtin()),
        );
        let runtime = Runtime::new(&scope, ports).unwrap();
        let report =
            tauri::async_runtime::block_on(detect_with_runtime(move || Ok(runtime))).unwrap();
        let row = report
            .harnesses
            .iter()
            .find(|row| row.id.as_str() == "claude-code")
            .unwrap();
        assert_eq!(row.install_method.value.as_deref(), Some(method));
        assert_eq!(
            row.install_method.evidence.confidence,
            skill_studio_core::harness::Confidence::VerifiedFromDocs
        );
        assert!(row
            .install_method
            .evidence
            .source
            .contains(config.to_str().unwrap()));
    }

    /// `clean_home_with_no_harness_reaches_the_list_with_zero_harnesses_and_no_error`:
    /// an empty temp `$HOME` (no `ToolLookup`, no config, no sessions) must
    /// make `ops::harnesses` report every row `NotFound`, never an `Err` and
    /// never a panic on a missing home - the crash/failure test the issue
    /// names. Fails if a probe unwraps a missing directory instead of
    /// treating it as "not found".
    #[test]
    fn clean_home_with_no_harness_reaches_the_list_with_zero_harnesses_and_no_error() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let lease_root = tmp.path().join("leases");
        let catalog = Arc::new(HarnessCatalog::builtin());
        let scope = RuntimeScope::fixture(home.clone());
        let db_path = scope.history_root.join("events.sqlite3");
        let ports: Ports =
            skill_studio_host::default_ports_with_history(lease_root, catalog, db_path);
        let rt = Runtime::new(&scope, ports).unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("test".into()));

        let report = ops::harnesses(&rt, &ctx, &HarnessesRequest {}).unwrap();

        assert!(
            report
                .harnesses
                .iter()
                .all(|d| d.state == HarnessState::NotFound),
            "a clean home must report every harness NotFound, got: {:?}",
            report.harnesses
        );
        assert_eq!(
            report.harnesses.len(),
            HarnessCatalog::builtin().facts.len()
        );

        let inventory =
            ops::scan(&rt, &ctx, &skill_studio_core::dto::ScanRequest::default()).unwrap();
        assert!(inventory.skills.is_empty());
    }

    /// `detect_finds_claude_code_and_codex_and_reports_pi_and_opencode_not_found_or_names_the_wrong_row`:
    /// a fixture home with only Claude Code's and Codex's config/session
    /// files present must not mark pi or `OpenCode` as anything but
    /// `NotFound` - proves the four-signal recipe reads each harness's own
    /// relative paths, not a shared "any harness data exists" flag. Fails if
    /// `HarnessAdapter::detect` cross-reads another harness's files.
    #[test]
    fn detect_finds_claude_code_and_codex_and_reports_pi_and_opencode_not_found_or_names_the_wrong_row(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".claude/projects/one")).unwrap();
        std::fs::write(home.join(".claude/projects/one/session.jsonl"), "{}").unwrap();
        std::fs::write(home.join(".claude/settings.json"), "{}").unwrap();
        std::fs::create_dir_all(home.join(".codex/sessions/2026")).unwrap();
        std::fs::write(home.join(".codex/config.toml"), "").unwrap();

        let lease_root = tmp.path().join("leases");
        let catalog = Arc::new(HarnessCatalog::builtin());
        let scope = RuntimeScope::fixture(home.clone());
        let db_path = scope.history_root.join("events.sqlite3");
        let ports: Ports =
            skill_studio_host::default_ports_with_history(lease_root, catalog, db_path);
        let rt = Runtime::new(&scope, ports).unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("test".into()));

        let report = ops::harnesses(&rt, &ctx, &HarnessesRequest {}).unwrap();
        let state_of = |id: &str| {
            report
                .harnesses
                .iter()
                .find(|d| d.id.as_str() == id)
                .unwrap_or_else(|| panic!("no row for {id}"))
                .state
        };
        // No ToolLookup port here: neither binary resolves, so a
        // configured-and-used harness reads as DataOnly, not Configured.
        assert_eq!(
            state_of("claude-code"),
            HarnessState::DataOnly,
            "claude-code row"
        );
        assert_eq!(state_of("codex"), HarnessState::DataOnly, "codex row");
        assert_eq!(state_of("pi"), HarnessState::NotFound, "pi row");
        assert_eq!(state_of("opencode"), HarnessState::NotFound, "opencode row");
    }

    #[test]
    fn first_run_opt_out_keeps_only_explicit_projects_on_the_next_scan() {
        use super::super::skill_refresh::effective_project_paths;
        use std::fs;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let _env = super::super::test_support::OpencodeHomeGuard::new(&home);
        let tracked = home.join("tracked");
        let recent = home.join("recent");
        let sessions = home.join(".claude/projects/recent");
        for dir in [&tracked, &recent] {
            fs::create_dir_all(dir.join(".claude/skills")).unwrap();
        }
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("session.jsonl"),
            serde_json::json!({"type": "user", "cwd": recent}).to_string(),
        )
        .unwrap();
        fs::create_dir_all(home.join(".agents")).unwrap();
        fs::write(
            home.join(".agents/skill-studio.json"),
            serde_json::json!({"version": 4, "projects": {"added": [tracked]}}).to_string(),
        )
        .unwrap();
        let fresh = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert!(fresh.harnesses.is_none(), "fresh registry must show Setup");
        assert!(effective_project_paths(&home).unwrap().contains(&recent));

        save_harnesses_choice_at(
            &super::super::write_lease::WriteLease::with_lease_root(tmp.path().join("leases")),
            &home,
            HarnessesChoice {
                kept: vec!["claude-code".to_string()],
                search_project_folders: false,
                saved_at: "2026-09-18T00:00:00Z".to_string(),
            },
            false,
            true,
            &skill_studio_host::telemetry::Consent::new(false),
            &skill_studio_host::telemetry::TelemetryProcessEnv::default(),
        )
        .unwrap();
        assert_eq!(effective_project_paths(&home).unwrap(), vec![tracked]);

        let reloaded = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert_eq!(
            reloaded.harnesses.map(|c| c.kept),
            Some(vec!["claude-code".to_string()]),
            "a saved choice must round-trip so the next launch skips the screen"
        );
    }

    /// `a_first_run_save_writes_the_telemetry_choice_or_leaves_the_registrys_default`:
    /// `save_harnesses_choice_at` must write `telemetry_enabled`
    /// alongside `harnesses` in the same locked write, not leave it at
    /// whatever `ForkRegistry::default()` picked, and must flip the live
    /// `Consent` passed in so the choice takes effect without a restart.
    /// Fails if the telemetry switch's value never reaches the registry or
    /// the `Consent`. Uses `WriteLease::with_lease_root` rooted inside the
    /// tempdir so this test never touches the real data root's lock files.
    #[test]
    fn a_first_run_save_writes_the_telemetry_choice_or_leaves_the_registrys_default() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        let write_lease =
            super::super::write_lease::WriteLease::with_lease_root(tmp.path().join("leases"));
        let consent = skill_studio_host::telemetry::Consent::new(false);

        super::save_harnesses_choice_at(
            &write_lease,
            &home,
            HarnessesChoice {
                kept: vec!["claude-code".to_string()],
                search_project_folders: false,
                saved_at: "2026-09-28T00:00:00Z".to_string(),
            },
            false,
            true,
            &consent,
            &skill_studio_host::telemetry::TelemetryProcessEnv::default(),
        )
        .unwrap();
        let after_off = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert!(
            !after_off.telemetry_enabled,
            "a save with false must turn telemetry off in the registry"
        );

        super::save_harnesses_choice_at(
            &write_lease,
            &home,
            HarnessesChoice {
                kept: vec!["claude-code".to_string()],
                search_project_folders: false,
                saved_at: "2026-09-28T00:01:00Z".to_string(),
            },
            true,
            true,
            &consent,
            &skill_studio_host::telemetry::TelemetryProcessEnv::default(),
        )
        .unwrap();
        let after_on = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert!(
            after_on.telemetry_enabled,
            "a save with true must turn telemetry on in the registry"
        );
        assert!(
            consent.enabled(),
            "a save with true must flip the live Consent, not just the registry"
        );
    }

    #[test]
    fn an_untouched_welcome_save_keeps_a_newer_opt_out_under_the_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        let write_lease =
            super::super::write_lease::WriteLease::with_lease_root(tmp.path().join("leases"));
        let consent = skill_studio_host::telemetry::Consent::new(true);
        skill_studio_host::telemetry::save_telemetry_enabled(
            &home,
            &tmp.path().join("leases"),
            false,
        )
        .unwrap();

        super::save_harnesses_choice_at(
            &write_lease,
            &home,
            HarnessesChoice {
                kept: vec!["claude-code".to_string()],
                search_project_folders: true,
                saved_at: "2026-09-28T00:03:00Z".to_string(),
            },
            true,
            false,
            &consent,
            &skill_studio_host::telemetry::TelemetryProcessEnv::default(),
        )
        .unwrap();

        let after = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert!(
            !after.telemetry_enabled,
            "an untouched switch must keep a saved off, not write the welcome default on"
        );
        assert!(!consent.enabled());
    }

    /// `DO_NOT_TRACK=1` must win even when the first-run screen's own
    /// telemetry switch is saved on. Fails if `save_harnesses_choice_at`
    /// passes the switch's value straight to `Consent`.
    #[test]
    fn do_not_track_keeps_consent_off_when_the_welcome_switch_is_saved_on() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        let write_lease =
            super::super::write_lease::WriteLease::with_lease_root(tmp.path().join("leases"));
        let consent = skill_studio_host::telemetry::Consent::new(false);

        super::save_harnesses_choice_at(
            &write_lease,
            &home,
            HarnessesChoice {
                kept: vec!["claude-code".to_string()],
                search_project_folders: false,
                saved_at: "2026-09-28T00:02:00Z".to_string(),
            },
            true,
            true,
            &consent,
            &skill_studio_host::telemetry::TelemetryProcessEnv {
                do_not_track: Some("1".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(
            !consent.enabled(),
            "DO_NOT_TRACK must keep Consent off even though the welcome switch was saved on"
        );
        let after = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert!(
            after.telemetry_enabled,
            "the registry must still record the user's saved choice, only Consent is overridden"
        );
    }

    /// `unknown_prints_as_unknown_never_guessed_from_a_folder_name`: a
    /// harness whose `--version` prints nothing usable (here, no spawner
    /// port at all, the same "no primary source" case) must report `version`
    /// and `install_method` as the `Unknown` value, not a guess derived from
    /// the folder it was found under. Fails if any code path invents a
    /// version from a path segment instead of leaving it `Unknown`.
    #[test]
    fn unknown_prints_as_unknown_never_guessed_from_a_folder_name() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin-v9.9.9"); // a folder name that looks like a version
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        let claude_bin = bin_dir.join("claude");
        super::super::test_support::write_fake_executable(&claude_bin, "exit 0");

        let lease_root = tmp.path().join("leases");
        let catalog = Arc::new(HarnessCatalog::builtin());
        let scope = RuntimeScope::fixture(home.clone());
        let db_path = scope.history_root.join("events.sqlite3");
        let mut ports: Ports =
            skill_studio_host::default_ports_with_history(lease_root, catalog, db_path);
        ports.tools = Some(Arc::new(
            skill_studio_host::PathToolLookup::with_search_dirs(vec![bin_dir]),
        ));
        // No spawner port: version and install method must stay Unknown
        // rather than be inferred from `bin-v9.9.9`.
        let rt = Runtime::new(&scope, ports).unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("test".into()));

        let report = ops::harnesses(&rt, &ctx, &HarnessesRequest {}).unwrap();
        let claude = report
            .harnesses
            .iter()
            .find(|d| d.id.as_str() == "claude-code")
            .unwrap();
        assert!(
            claude.version.value.is_none(),
            "version must be Unknown, got {:?}",
            claude.version
        );
        assert!(
            claude.install_method.value.is_none(),
            "install_method must be Unknown, got {:?}",
            claude.install_method
        );
    }

    /// A `ProcessSpawner` that records the OS thread it ran on, standing in
    /// for a `--version` probe so the test below can prove where the probe
    /// ran without depending on wall-clock timing or a tick count.
    struct ThreadRecordingSpawner {
        ran_on: std::sync::Mutex<Option<std::thread::ThreadId>>,
    }

    impl skill_studio_core::ports::ProcessSpawner for ThreadRecordingSpawner {
        fn run(
            &self,
            _spec: &skill_studio_core::ports::ProcessSpec,
            _cancel: &dyn skill_studio_core::ports::CancelToken,
        ) -> Result<skill_studio_core::ports::ProcessOutput, skill_studio_core::CoreError> {
            tokio::runtime::Handle::current().block_on(async {});
            *self.ran_on.lock().unwrap() = Some(std::thread::current().id());
            Ok(skill_studio_core::ports::ProcessOutput {
                status: Some(0),
                stdout: "1.0.0\n".to_string(),
                stderr: String::new(),
                timed_out: false,
            })
        }
    }

    /// `detect_runs_the_probes_on_a_blocking_thread_not_the_ui_task_or_names_the_task_it_blocks`:
    /// runs the command body `detect_with_runtime` (the command itself needs
    /// a real `tauri::AppHandle` a unit test cannot construct). Nested
    /// `block_on` is allowed in a blocking pool and panics on an async worker.
    /// Both runtime construction and the probe check this contract.
    #[tokio::test(flavor = "current_thread")]
    async fn detect_runs_the_probes_on_a_blocking_thread_not_the_ui_task_or_names_the_task_it_blocks(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        let claude_bin = bin_dir.join("claude");
        super::super::test_support::write_fake_executable(&claude_bin, "exit 0");

        let lease_root = tmp.path().join("leases");
        let catalog = Arc::new(HarnessCatalog::builtin());
        let scope = RuntimeScope::fixture(home.clone());
        let db_path = scope.history_root.join("events.sqlite3");
        let mut ports: Ports =
            skill_studio_host::default_ports_with_history(lease_root, catalog, db_path);
        ports.tools = Some(Arc::new(
            skill_studio_host::PathToolLookup::with_search_dirs(vec![bin_dir]),
        ));
        let spawner = Arc::new(ThreadRecordingSpawner {
            ran_on: std::sync::Mutex::new(None),
        });
        ports.spawner = Some(spawner.clone());

        let test_task_thread = std::thread::current().id();
        let runtime_built_on = Arc::new(std::sync::Mutex::new(None));
        let record_build_thread = runtime_built_on.clone();

        let result = detect_with_runtime(move || {
            tokio::runtime::Handle::current().block_on(async {});
            *record_build_thread.lock().unwrap() = Some(std::thread::current().id());
            Runtime::new(&scope, ports).map_err(|error| error.to_string())
        })
        .await
        .unwrap();

        let build_thread = runtime_built_on
            .lock()
            .unwrap()
            .expect("the runtime builder never ran");
        assert_ne!(
            build_thread, test_task_thread,
            "the runtime (project discovery over harness transcripts) was built on the test \
             task's own thread ({test_task_thread:?}) instead of a spawn_blocking pool thread"
        );

        assert!(
            result
                .harnesses
                .iter()
                .any(|d| d.id.as_str() == "claude-code" && d.version.value.is_some()),
            "the probe should still have produced a version"
        );
        let probe_thread = spawner
            .ran_on
            .lock()
            .unwrap()
            .expect("the spawner never ran");
        assert_ne!(
            probe_thread, test_task_thread,
            "the version probe ran on the test task's own thread ({test_task_thread:?}) \
             instead of a spawn_blocking pool thread - detect_harnesses would block the UI task"
        );
    }
    #[test]
    fn enabling_a_new_agent_changes_only_the_saved_choice_or_creates_agent_folders() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        std::fs::write(home.join(".agents/skill-studio.json"), r#"{"version":4,"telemetry_enabled":false,"future":{"keep":true},"harnesses":{"kept":["claude-code"],"search_project_folders":true,"saved_at":"2026-01-01T00:00:00Z"}}"#).unwrap();
        let lease =
            super::super::write_lease::WriteLease::with_lease_root(dir.path().join("leases"));
        let enabled = set_harness_enabled_at(&lease, &home, "codex", true).unwrap();
        assert!(enabled.kept.iter().any(|id| id == "codex"));
        let disabled = set_harness_enabled_at(&lease, &home, "codex", false).unwrap();
        assert_eq!(disabled.kept, vec!["claude-code"]);
        let registry = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert!(!registry.telemetry_enabled);
        assert_eq!(registry.unknown["future"]["keep"], true);
        assert!(!home.join(".codex").exists());
        assert!(!home.join(".claude").exists());
        assert!(set_harness_enabled_at(&lease, &home, "unknown", true).is_err());
    }
}

#[cfg(test)]
mod legacy_choice_regression {
    #[test]
    fn first_run_reads_legacy_kept_opencode_as_enabled_instead_of_switching_it_off() {
        let choice: super::HarnessesChoice = serde_json::from_value(serde_json::json!({
            "kept": ["open-code"], "search_project_folders": false, "saved_at": ""
        }))
        .unwrap();
        assert_eq!(choice.kept, ["opencode"]);
    }
}
