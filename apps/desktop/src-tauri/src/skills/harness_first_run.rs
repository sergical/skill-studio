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
    let mut kept = Vec::new();
    for id in Vec::<String>::deserialize(deserializer)? {
        let id = skill_studio_core::identity::AgentId::parse_harness(&id)
            .map_or(id, |parsed| parsed.as_str().to_owned());
        // Two saved spellings can name one agent.
        if !kept.contains(&id) {
            kept.push(id);
        }
    }
    Ok(kept)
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

    /// 0.5.6 saved `cursor` and `grok-build` as two kept agents.
    #[test]
    fn first_run_reads_a_kept_cursor_and_grok_build_as_one_grok_build() {
        let choice: super::HarnessesChoice = serde_json::from_value(serde_json::json!({
            "kept": ["cursor", "grok-build"], "search_project_folders": false, "saved_at": ""
        }))
        .unwrap();
        assert_eq!(choice.kept, ["grok-build"]);
    }
}
