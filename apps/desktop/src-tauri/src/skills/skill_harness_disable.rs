// ============================================================================
// Skills Module - skill_harness_disable
// The way back for a legacy row the removed move-aside disable left under
// `.skill-studio-disabled/`. Skill Studio no longer turns a skill off by
// writing an agent's own config (Codex `config.toml`, OpenCode
// `opencode.json`, Claude Code `settings.json`): those settings are only
// read and shown, and `park` is the only off. `restore_moved_deployment`
// remains because `ops::scan` still reports those legacy rows as
// `disabled_by: "studio-moved"`; `issue-4.4-followup-a.md` tracks a one-shot
// migration that retires `.skill-studio-disabled/` entirely, after which
// this module goes too.
// ============================================================================

use std::path::PathBuf;

use tauri::Manager;

use skill_studio_core::identity::{CorrelationId, DeploymentId};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::ErrorCode;

use crate::timing_log::CommandError;

use super::skill_dto::LifecycleTarget;
use super::skill_refresh::{self, SkillRefreshState};

/// Name of the holding directory the universal move-aside disable renames a
/// deployment into. Core already defines this (`identity::MOVE_ASIDE_DIR_NAME`)
/// for `ops::scan`'s own one-level-reader skip; re-exported under its old
/// desktop name so every existing call site here keeps reading unchanged.
pub(crate) use skill_studio_core::identity::MOVE_ASIDE_DIR_NAME as STUDIO_DISABLED_DIR_NAME;

fn restore_moved_deployment_for(
    rt: &Runtime,
    deployment_id: &str,
) -> Result<(PathBuf, String), CommandError> {
    let parsed = super::skill_deployment::parse_deployment_id(deployment_id).ok_or_else(|| {
        CommandError::with_code(
            ErrorCode::InvalidRequest,
            format!("Not a copy id: {deployment_id}"),
        )
    })?;
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let new_path = skill_studio_core::ops_restore_moved::restore_moved_deployment(
        rt,
        &ctx,
        &DeploymentId::parse(deployment_id)?,
    )?;
    let new_id = super::skill_deployment::deployment_id(
        &parsed.name,
        &parsed.scope,
        parsed.destination,
        &parsed.slot,
        parsed.project_path.as_deref(),
        &new_path,
    );
    Ok((new_path, new_id))
}

/// Restores a deployment the removed (unit 4.4) move-aside disable left
/// under `.skill-studio-disabled/`. `ops::scan` still reports those rows as
/// `disabled_by: "studio-moved"` (`crates/skill-studio-core/src/ops.rs`'s
/// `scan_move_aside_dir`) so the UI keeps showing them, but `unpark` refuses
/// them - their root is a plain directory, not `RootKind::Parked` - and no
/// native per-harness switch applies to a plain directory copy either. This
/// is the only way back for one of those legacy rows now that the disable
/// side (`disable_deployment_at`) is gone; `issue-4.4-followup-a.md` tracks
/// a one-shot migration that retires `.skill-studio-disabled/` entirely,
/// after which this command goes too. See
/// `docs/flows.md`. Delegates the synchronous checks
/// and restore to `restore_moved_deployment_for`.
#[tauri::command]
pub async fn restore_moved_deployment(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "restore_moved_deployment",
        move || {
            let refresh_state = app.state::<SkillRefreshState>();
            let (Some(deployment_id), None) = (target.deployment_id, target.owner_id) else {
                return Err(CommandError::with_code(
                    ErrorCode::InvalidRequest,
                    "Restoring a moved copy needs one copy id",
                ));
            };
            let rt = super::core_runtime::build_runtime_write()?;
            let (new_path, new_id) = restore_moved_deployment_for(&rt, &deployment_id)?;

            // Surgical: patch the moved deployment's path and disabled state right
            // away, the background loop's full
            // rebuild (skills_dirty) reconciles the rest moments later.
            if let Err(e) =
                skill_refresh::patch_snapshot_and_emit(&app, &refresh_state, |snapshot| {
                    let Some(deployment) = snapshot
                        .skills
                        .iter_mut()
                        .flat_map(|skill| skill.deployments.iter_mut())
                        .find(|deployment| deployment.id == deployment_id)
                    else {
                        return;
                    };
                    deployment.path = new_path.to_string_lossy().to_string();
                    deployment.id = new_id;
                    deployment.disabled = false;
                    deployment.disabled_by = None;
                })
            {
                eprintln!("[restore_moved_deployment] snapshot patch failed: {e}");
            }
            Ok(())
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::test_support::write_skill;
    use skill_studio_core::events::{EventKind, EventStatus};
    use std::fs;

    #[test]
    fn legacy_restore_reports_a_changed_destination_and_keeps_both_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let root = home.join(".cursor/skills");
        let path = root.join(STUDIO_DISABLED_DIR_NAME).join("sample");
        write_skill(&path, "original");
        let rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
            home,
            &home.join("data"),
            vec![],
        )
        .unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("legacy-conflict".into()));
        let scan = skill_studio_core::ops::scan(&rt, &ctx, &Default::default()).unwrap();
        let selected = scan
            .skills
            .iter()
            .flat_map(|s| &s.deployments)
            .find(|row| row.path == path)
            .unwrap();

        let occupied = root.join("sample");
        write_skill(&occupied, "replacement");
        let saved = fs::read(path.join("SKILL.md")).unwrap();
        let replacement = fs::read(occupied.join("SKILL.md")).unwrap();
        let error = restore_moved_deployment_for(&rt, selected.id.as_str()).unwrap_err();
        assert_eq!(error.failure.as_str(), "drift_conflict", "{error}");
        assert_eq!(fs::read(path.join("SKILL.md")).unwrap(), saved);
        assert_eq!(fs::read(occupied.join("SKILL.md")).unwrap(), replacement);
    }

    #[cfg(unix)]
    #[test]
    fn restoring_a_moved_relative_link_keeps_its_target_even_when_the_source_folder_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let root = home.join(".cursor/skills");
        let holding = root.join(STUDIO_DISABLED_DIR_NAME);
        fs::create_dir_all(&holding).unwrap();
        let moved = holding.join("sample");
        std::os::unix::fs::symlink("../../../old-pack/skills/sample", &moved).unwrap();
        let rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
            &home,
            &home.join("data"),
            vec![],
        )
        .unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("moved-link".into()));
        let inventory = skill_studio_core::ops::scan(&rt, &ctx, &Default::default()).unwrap();
        let row = inventory
            .skills
            .iter()
            .flat_map(|skill| &skill.deployments)
            .find(|row| row.path == moved)
            .unwrap();
        let (restored, _) = restore_moved_deployment_for(&rt, row.id.as_str()).unwrap();
        assert_eq!(
            fs::read_link(restored).unwrap(),
            std::path::Path::new("../../old-pack/skills/sample")
        );
        assert!(fs::symlink_metadata(moved).is_err());
    }

    #[test]
    fn restore_moved_deployment_leaves_a_registry_copy_in_place() {
        use skill_studio_core::events::EventFilter;
        use skill_studio_core::ports::HistoryAccess;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let root = home.join(".cursor/skills");
        let path = root.join(STUDIO_DISABLED_DIR_NAME).join("sample");
        write_skill(&path, "sample");
        let rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
            home,
            &home.join("data"),
            vec![],
        )
        .unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("legacy-copy".into()));
        let inventory = skill_studio_core::ops::scan(&rt, &ctx, &Default::default()).unwrap();
        let copy = inventory
            .skills
            .iter()
            .flat_map(|s| &s.deployments)
            .find(|row| row.path == path)
            .unwrap();
        let registry = serde_json::json!({ "copies": { (copy.id.as_str()): {
            "name": "sample", "path": path, "scope": "global", "destination": "per-harness",
            "content_hash": copy.content_fingerprint.as_ref().unwrap().bare_hex(), "disabled": true
        } } });
        let registry_path = home.join(".agents/skill-studio.json");
        fs::create_dir_all(registry_path.parent().unwrap()).unwrap();
        fs::write(&registry_path, registry.to_string()).unwrap();

        let error = restore_moved_deployment_for(&rt, copy.id.as_str()).unwrap_err();
        assert_eq!(error.failure.as_str(), "unsupported", "{error}");
        assert!(path.join("SKILL.md").is_file());
        assert!(!root.join("sample").exists());
        assert_eq!(
            fs::read_to_string(registry_path).unwrap(),
            registry.to_string()
        );
        let store = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadIfExists)
            .unwrap()
            .unwrap();
        assert!(store
            .list(&EventFilter {
                limit: 1,
                ..Default::default()
            })
            .unwrap()
            .is_empty());
    }

    #[test]
    fn restore_moved_deployment_takes_shared_lease_and_records_one_event() {
        use skill_studio_core::events::EventFilter;
        use skill_studio_core::ports::{acquire_exclusive, HistoryAccess};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let data = home.join("data");
        let path = home
            .join(".cursor/skills")
            .join(STUDIO_DISABLED_DIR_NAME)
            .join("legacy-folder");
        write_skill(&path, "find-bugs");
        let mut rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
            home,
            &data,
            vec![],
        )
        .unwrap();
        rt.scope.raw.write_timeout_ms = 0;
        let ctx = OpContext::uncancellable(CorrelationId("restore-test".into()));
        let inventory = skill_studio_core::ops::scan(&rt, &ctx, &Default::default()).unwrap();
        let found = inventory
            .skills
            .iter()
            .flat_map(|s| &s.deployments)
            .find(|d| d.path == path)
            .unwrap();
        let guard = acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope).unwrap();
        let error = restore_moved_deployment_for(&rt, found.id.as_str()).unwrap_err();
        assert!(
            error.message.contains("another process holds the lease"),
            "{error}"
        );
        assert_eq!(error.failure.as_str(), "scope_busy");
        assert!(path.join("SKILL.md").is_file());
        let store = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadWrite)
            .unwrap()
            .unwrap();
        assert!(store
            .list(&EventFilter {
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .is_empty());
        drop(store);
        drop(guard);

        let (restored, _) = restore_moved_deployment_for(&rt, found.id.as_str()).unwrap();
        assert_eq!(restored, home.join(".cursor/skills/legacy-folder"));
        assert!(restored.join("SKILL.md").is_file());
        assert!(!path.exists());
        let store = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadIfExists)
            .unwrap()
            .unwrap();
        let rows = store
            .list(&EventFilter {
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, EventKind::MoveAsideRestore.as_str());
        assert_eq!(rows[0].status, EventStatus::Done);
        assert_eq!(
            rows[0]
                .harness
                .as_ref()
                .map(skill_studio_core::identity::AgentId::as_str),
            Some("cursor")
        );
        assert_eq!(rows[0].payload["from"], serde_json::json!(path));
        assert_eq!(rows[0].payload["to"], serde_json::json!(restored));
    }
}
