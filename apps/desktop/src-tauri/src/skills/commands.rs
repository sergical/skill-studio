// ============================================================================
// Skills Module - Tauri Commands
// IPC commands for skill discovery, installation, and management
// ============================================================================

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::api;
use super::skill_dto::{
    BulkTargetResult, InstallCount, InstallCountKey, InstalledSkill, LifecycleTarget,
    PaginatedSkillsResponse, SkillDetails,
};
use super::skill_editor;
use super::skill_lifecycle::{self, rebuild_fresh_lifecycle_snapshot, resolve_lifecycle_target};
use super::skill_md_write::write_skill_md_compare_and_swap;
use super::skill_process::RealCommandRunner;
use super::skill_refresh::{self, SkillRefreshState};
use super::skill_update_check;
use serde::{Deserialize, Serialize};
use skill_studio_core::dto::{RemoveOutcome, RemoveRequest};
use skill_studio_core::identity::{CorrelationId, DeploymentId};
use skill_studio_core::ops::{self, Operation};
use skill_studio_core::ports::OpContext;
use tauri::{Emitter, Manager};

/// Search for skills on skills.sh
#[tauri::command]
pub async fn search_skills(
    trace: crate::timing_log::IpcTrace,
    query: String,
    limit: Option<u32>,
    app: tauri::AppHandle,
) -> Result<PaginatedSkillsResponse, String> {
    crate::timing_log::time_command_async(&app, trace, "search_skills", async move {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let access = api::resolve_skills_sh_access(&home)?;
        api::search_skills(&access, &query, limit).await
    })
    .await
}

/// Get popular skills (sorted by install count)
#[tauri::command]
pub async fn get_popular_skills(
    trace: crate::timing_log::IpcTrace,
    page: Option<u32>,
    per_page: Option<u32>,
    app: tauri::AppHandle,
) -> Result<PaginatedSkillsResponse, String> {
    crate::timing_log::time_command_async(&app, trace, "get_popular_skills", async move {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let access = api::resolve_skills_sh_access(&home)?;
        api::get_popular_skills(&access, page, per_page).await
    })
    .await
}

/// Get skill details from skills.sh
#[tauri::command]
pub async fn get_skill_details(
    trace: crate::timing_log::IpcTrace,
    skill_id: String,
    app: tauri::AppHandle,
) -> Result<SkillDetails, String> {
    crate::timing_log::time_command_async(&app, trace, "get_skill_details", async move {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let access = api::resolve_skills_sh_access(&home)?;
        api::get_skill_details(&access, &skill_id).await
    })
    .await
}

/// skills.sh install counts for installed skills-sh skills. Cached on disk
/// for 24 h and fetched in the background at a throttled pace; offline or
/// unknown skills come back with `installs: null`, never an error.
#[tauri::command]
pub async fn get_install_counts(
    trace: crate::timing_log::IpcTrace,
    keys: Vec<InstallCountKey>,
    app: tauri::AppHandle,
) -> Result<Vec<InstallCount>, String> {
    use super::skill_install_counts as counts;
    crate::timing_log::time_command_async(&app, trace, "get_install_counts", async {
        let cache_path = app
            .path()
            .app_data_dir()
            .map_err(|e| {
                crate::timing_log::CommandError::with_code(
                    skill_studio_core::ErrorCode::Io,
                    format!("Could not find the app data folder: {e}"),
                )
            })?
            .join("install-counts.json");
        let home = dirs::home_dir().ok_or_else(|| {
            crate::timing_log::CommandError::with_code(
                skill_studio_core::ErrorCode::InvalidScope,
                "Could not find home directory",
            )
        })?;
        let access = api::resolve_skills_sh_access(&home).map_err(|message| {
            crate::timing_log::CommandError::with_code(skill_studio_core::ErrorCode::Io, message)
        })?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Ok(counts::lookup_install_counts_with_report(
            std::sync::Arc::new(counts::SkillsShInstallsApi { access }),
            counts::shared_scheduler(),
            &cache_path,
            keys,
            now,
            |task, error| crate::timing_log::record_background_error(&app, task, error),
        )
        .await)
    })
    .await
    .map_err(crate::timing_log::CommandError::into_ipc_rejection)
}

/// Get all installed skills. Returns the background-refreshed snapshot's
/// skills (see `skill_refresh`) when one exists and no mutation is pending
/// (`skills_dirty`); otherwise rebuilds the snapshot synchronously (so a
/// read right after a write, or the very first read before the background
/// thread's initial build has landed, still sees fresh data). The project
/// list comes from `~/.agents/skill-studio.json` (see
/// `skill_refresh::effective_project_paths`), not from the caller.
#[tauri::command]
pub async fn get_installed_skills(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<Vec<InstalledSkill>, String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "get_installed_skills",
        move || {
            let refresh_state = app.state::<SkillRefreshState>();
            let snapshot = refresh_state.snapshot.read().ok().and_then(|g| g.clone());

            if let Some(snapshot) = &snapshot {
                if !refresh_state.is_skills_dirty() {
                    return Ok(snapshot.skills.clone());
                }
            }

            let rebuilt = skill_refresh::rebuild_snapshot_now(&app, &refresh_state)?;
            Ok(rebuilt.skills)
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::super::skill_md_write::write_skill_md;
    use super::super::write_lease::WriteLease;
    use super::*;

    /// Flow: an "Update all" batch holds one wildcard-dotagents (read-only)
    /// target and one updatable target. Expectation: the updatable one is
    /// still run, the read-only one comes back as a failed item carrying the
    /// refusal message, the call itself returns Ok, and progress counts both.
    /// A failure means one refused target aborts the batch (the "Updated 0 of
    /// 80" bug) or hides why it failed.
    #[test]
    fn update_all_batch_runs_the_updatable_target_and_reports_the_read_only_one_as_failed() {
        use skill_studio_core::dto::{
            InstallMethod, UpdateAllItem, UpdateAllOutcome, UpdateOutcome, UpdateRequest,
        };
        use skill_studio_core::identity::{EventId, RootScope, SkillName};

        let target = |owner: &str| LifecycleTarget {
            deployment_id: None,
            owner_id: Some(owner.to_string()),
        };
        let targets = [
            target("owner:v1/global/read-only"),
            target("owner:v1/global/updatable"),
        ];
        let resolve = |target: &LifecycleTarget| {
            let owner_id = target.owner_id.clone().unwrap();
            let name = owner_id.rsplit('/').next().unwrap().to_string();
            let kind = if name == "read-only" {
                super::super::skill_ownership::LifecycleOwnerKind::WildcardDotagents
            } else {
                super::super::skill_ownership::LifecycleOwnerKind::SkillsSh
            };
            let deployment = super::super::skill_dto::Deployment {
                path: format!("/home/.agents/skills/{name}"),
                owner_id: Some(owner_id),
                owner_kind: kind,
                mutability: if kind.is_mutable() {
                    super::super::skill_deployment::DeploymentMutability::Mutable
                } else {
                    super::super::skill_deployment::DeploymentMutability::ReadOnly
                },
                ..Default::default()
            };
            super::super::skill_lifecycle::require_direct_deployment_mutable(&deployment, "Update")
                .map_err(|message| UnresolvedUpdateTarget {
                    skill: SkillName(name.clone()),
                    target_path: Some(deployment.path.clone()),
                    error: Box::new(skill_studio_core::ErrorEntry::new(
                        skill_studio_core::ErrorCode::Unsupported,
                        message,
                    )),
                })?;
            Ok((
                UpdateRequest {
                    skill: SkillName(name.clone()),
                    method: InstallMethod::SkillsSh,
                    scope: RootScope::Global,
                    files: Vec::new(),
                    source: None,
                    ref_pin: None,
                    expected_folders: None,
                },
                (
                    name,
                    deployment.owner_id.clone(),
                    PathBuf::from(&deployment.path),
                ),
            ))
        };
        let mut ran = Vec::new();
        let mut progress = Vec::new();

        let (outcome, owners) = run_update_all_batch(
            &targets,
            resolve,
            |requests, on_finished| {
                ran = requests.iter().map(|r| r.skill.0.clone()).collect();
                let mut items = Vec::new();
                for request in requests {
                    on_finished(&request.skill.0);
                    items.push(UpdateAllItem {
                        target_path: None,
                        error: None,
                        skill: request.skill.clone(),
                        outcome: Some(UpdateOutcome {
                            event_id: EventId("event".to_string()),
                            skill: request.skill.clone(),
                            deployment_path: PathBuf::from("/home/.agents/skills/updatable"),
                            tree_hash_before: "a".to_string(),
                            tree_hash_after: "b".to_string(),
                        }),
                    });
                }
                Ok(UpdateAllOutcome {
                    items,
                    errors: Default::default(),
                    not_run: Vec::new(),
                })
            },
            |event| progress.push((event.done, event.total, event.skill_name)),
        )
        .expect("a refused target must not fail the whole batch");

        assert_eq!(ran, vec!["updatable"]);
        assert_eq!(outcome.items.len(), 2);
        let failed: Vec<_> = outcome
            .items
            .iter()
            .filter(|item| item.outcome.is_none())
            .collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].skill.0, "read-only");
        assert_eq!(
            failed[0].target_path.as_deref(),
            Some("/home/.agents/skills/read-only")
        );
        assert_eq!(
            failed[0].error.as_ref().unwrap().code,
            skill_studio_core::ErrorCode::Unsupported
        );
        assert!(
            outcome.errors["read-only"].contains("wildcard-dotagents (read-only)"),
            "{:?}",
            outcome.errors
        );
        assert_eq!(owners.len(), 1);
        assert_eq!(
            progress,
            vec![
                (1, 2, "read-only".to_string()),
                (2, 2, "updatable".to_string())
            ]
        );
    }

    /// Flow: Cancel reaches the backend before the batch has started, then a
    /// second batch starts. Expectation: the first batch still finds its flag
    /// set, and the second batch's flag is its own. A failure means a late
    /// start clears an earlier Cancel and the whole batch runs.
    #[test]
    fn a_cancel_before_the_batch_starts_stays_set_and_a_second_batch_keeps_its_own_flag_or_runs_everything(
    ) {
        use skill_studio_core::ports::CancelToken;
        let state = UpdateAllCancelState::default();

        state.cancel("first");
        let first = state.flag("first");
        let second = state.flag("second");

        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        state.forget("first");
        assert!(!state.flag("first").is_cancelled());
    }

    /// Flow: every target of an "Update all" batch is refused. Expectation:
    /// Ok with every item failed, and `run` (which builds the runtime and
    /// takes the write lease) is never called. A failure means an all-refused
    /// batch errors out or touches the write path for nothing.
    #[test]
    fn update_all_batch_where_every_target_is_refused_returns_ok_with_all_items_failed() {
        let targets = [LifecycleTarget {
            deployment_id: None,
            owner_id: Some("owner:v1/global/only".to_string()),
        }];

        let (outcome, owners) = run_update_all_batch(
            &targets,
            |_| {
                Err(UnresolvedUpdateTarget {
                    skill: skill_studio_core::identity::SkillName("only".to_string()),
                    target_path: None,
                    error: Box::new(skill_studio_core::ErrorEntry::new(
                        skill_studio_core::ErrorCode::Unsupported,
                        "Update is not available",
                    )),
                })
            },
            |_, _| panic!("no request resolved, so nothing should run"),
            |_| {},
        )
        .expect("all-refused batch still returns Ok");

        assert_eq!(outcome.items.len(), 1);
        assert!(outcome.items[0].outcome.is_none());
        assert_eq!(outcome.errors["only"], "Update is not available");
        assert_eq!(
            outcome.items[0].error.as_ref().unwrap().code,
            skill_studio_core::ErrorCode::Unsupported
        );
        assert!(owners.is_empty());
    }

    /// A minimal `SkillSnapshot` with one skill deployed at `dep_dir`, with
    /// or without a plugin deployment, for `check_skill_md_write_allowed` tests.
    fn fixture_snapshot(
        dep_dir: &std::path::Path,
        plugin: Option<super::super::skill_dto::PluginInfo>,
    ) -> skill_refresh::SkillSnapshot {
        use super::super::skill_dto::{Deployment, InstalledSkill};
        use super::super::SourceKind;
        use chrono::Utc;
        use skill_studio_core::skill_uses::InvocationHeatmap;
        use std::collections::BTreeMap;

        skill_refresh::SkillSnapshot {
            revision: 0,
            skills_revision: 0,
            skills: vec![InstalledSkill {
                name: "foo".to_string(),
                source: "manual".to_string(),
                source_type: "manual".to_string(),
                source_url: None,
                skill_path: None,
                installed_at: Utc::now().to_rfc3339(),
                updated_at: None,
                has_update: false,
                update_owner_ids: Vec::new(),
                update_owners: Vec::new(),
                update_commit: None,
                update_commit_at: None,
                source_kind: if plugin.is_some() {
                    SourceKind::Plugin
                } else {
                    SourceKind::Manual
                },
                exceptions: Vec::new(),
                deployments: vec![Deployment {
                    agent: "Claude Code".to_string(),
                    scope: "project".to_string(),
                    path: dep_dir.to_string_lossy().to_string(),
                    is_symlink: false,
                    plugin,
                    ..Default::default()
                }],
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
            invocations: Vec::new(),
            agents_with_history: None,
            history_status: Default::default(),
            heatmap: InvocationHeatmap::default(),
            scanned_at: Utc::now().to_rfc3339(),
            update_check: Default::default(),
            opencode_config_kind: None,
            scan_partial: false,
            scan_observations: Vec::new(),
            unread_roots: Vec::new(),
            blocked_folders: Vec::new(),
        }
    }

    fn installed_skill_fixture(name: &str) -> super::super::skill_dto::InstalledSkill {
        use super::super::SourceKind;
        use chrono::Utc;

        super::super::skill_dto::InstalledSkill {
            name: name.to_string(),
            source: "manual".to_string(),
            source_type: "manual".to_string(),
            source_url: None,
            skill_path: None,
            installed_at: Utc::now().to_rfc3339(),
            updated_at: None,
            has_update: true,
            update_owner_ids: vec![
                "skills-sh/global".to_string(),
                "dotagents/global".to_string(),
            ],
            update_owners: vec![
                super::super::skill_dto::OwnerUpdateInfo {
                    owner_id: "skills-sh/global".to_string(),
                    latest_commit: Some("aaa1111".to_string()),
                    latest_commit_at: None,
                    plugin_scope: None,
                    plugin_project_path: None,
                },
                super::super::skill_dto::OwnerUpdateInfo {
                    owner_id: "dotagents/global".to_string(),
                    latest_commit: Some("bbb2222".to_string()),
                    latest_commit_at: None,
                    plugin_scope: None,
                    plugin_project_path: None,
                },
            ],
            update_commit: Some("aaa1111".to_string()),
            update_commit_at: None,
            source_kind: SourceKind::Manual,
            exceptions: Vec::new(),
            deployments: Vec::new(),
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
            frontmatter_fields: Default::default(),
            folder_truncated: false,
            fork: None,
            parked: false,
            parked_at: None,
            health: Default::default(),
            invocation: super::super::frontmatter::InvocationPolicy::Both,
        }
    }

    fn discovered_dotagents_snapshot(
        home: &Path,
        projects: &[PathBuf],
    ) -> skill_refresh::SkillSnapshot {
        let update_check_path = home.join("core-data/update-check.json");
        let core_skills = super::super::skill_refresh::core_scan_installed_skills(
            home,
            projects,
            &update_check_path,
            &[],
        );
        let lock = skill_studio_core::lock_file::SkillLockFile {
            version: 3,
            skills: Default::default(),
        };
        let skills = super::super::skill_assembly::assemble_installed_skills(
            &core_skills.skills,
            &lock,
            &core_skills.lock_only,
        );
        let mut snapshot = fixture_snapshot(home, None);
        snapshot.skills = skills;
        snapshot
    }

    /// A snapshot with one skill owned by a single mutable owner (no
    /// direct-deployment target), matching what `lifecycleTargetForSkill`
    /// sends for Fork, `SkillsSh` and Dotagents owners: `{ owner_id }` with
    /// `deployment_id` absent.
    fn single_owner_target_fixture(root: &Path) -> (skill_refresh::SkillSnapshot, LifecycleTarget) {
        use super::super::skill_deployment::{
            deployment_id, BackingRelationship, DeploymentMutability, SkillDestination,
        };
        use super::super::skill_ownership::LifecycleOwnerKind;

        let dep_dir = root.join(".agents/skills/foo");
        std::fs::create_dir_all(&dep_dir).unwrap();
        std::fs::write(dep_dir.join("SKILL.md"), "---\nname: foo\n---\n").unwrap();
        let content_hash =
            crate::skills::core_content_hash::live_skill_content_hash(&dep_dir).unwrap();
        let id = deployment_id(
            "foo",
            "global",
            SkillDestination::Universal,
            "universal",
            None,
            &dep_dir,
        );
        let owner_id = "owner:v1/global/foo".to_string();

        let mut snapshot = fixture_snapshot(&dep_dir, None);
        snapshot.skills[0].deployments[0] = super::super::skill_dto::Deployment {
            id: id.clone(),
            destination: SkillDestination::Universal,
            owner_kind: LifecycleOwnerKind::SkillsSh,
            owner_id: Some(owner_id.clone()),
            mutability: DeploymentMutability::Mutable,
            backing: BackingRelationship::Canonical,
            agent: "shared".to_string(),
            scope: "global".to_string(),
            path: dep_dir.to_string_lossy().to_string(),
            content_hash,
            ..Default::default()
        };
        (
            snapshot,
            LifecycleTarget {
                deployment_id: None,
                owner_id: Some(owner_id),
            },
        )
    }

    #[test]
    fn write_refused_for_plugin_deployment() {
        let tmp = tempfile::tempdir().unwrap();
        let dep_dir = tmp.path().join("foo");
        std::fs::create_dir_all(&dep_dir).unwrap();
        let skill_md = dep_dir.join("SKILL.md");
        std::fs::write(&skill_md, "original").unwrap();

        let plugin = super::super::skill_dto::PluginInfo {
            name: "openai-templates".to_string(),
            version: Some("1.0.0".to_string()),
            harness: "Codex".to_string(),
            marketplace: "some-marketplace".to_string(),
            id: "openai-templates@some-marketplace".to_string(),
        };
        let snapshot = fixture_snapshot(&dep_dir, Some(plugin));

        let err = check_skill_md_write_allowed(Some(&snapshot), &skill_md).unwrap_err();
        assert!(err.contains("managed by a plugin"));
    }

    #[test]
    fn write_refused_for_non_owned_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dep_dir = tmp.path().join("foo");
        std::fs::create_dir_all(&dep_dir).unwrap();
        std::fs::write(dep_dir.join("SKILL.md"), "original").unwrap();
        let outside = tmp.path().join("outside").join("SKILL.md");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, "original").unwrap();

        let snapshot = fixture_snapshot(&dep_dir, None);

        let err = check_skill_md_write_allowed(Some(&snapshot), &outside).unwrap_err();
        assert!(err.contains("not an installed skill"));
    }

    #[test]
    fn atomic_write_round_trips_twice_in_a_row() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_md = tmp.path().join("SKILL.md");
        std::fs::write(&skill_md, "original").unwrap();

        write_skill_md(&skill_md, "first save").unwrap();
        assert_eq!(std::fs::read_to_string(&skill_md).unwrap(), "first save");

        write_skill_md(&skill_md, "second save").unwrap();
        assert_eq!(std::fs::read_to_string(&skill_md).unwrap(), "second save");
    }

    #[test]
    fn atomic_write_leaves_no_temp_file_on_failed_rename() {
        let tmp = tempfile::tempdir().unwrap();
        // `canonical` names a directory, not a file: the rename onto it fails,
        // and the temp file created alongside it must not survive.
        let canonical = tmp.path().join("SKILL.md");
        std::fs::create_dir_all(&canonical).unwrap();

        let err = write_skill_md(&canonical, "content");
        assert!(err.is_err());

        let entries: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(entries, vec![canonical]);
    }

    /// Flow: the detail page opens an installed skill's SKILL.md that is
    /// larger than the 2 MiB read cap.
    /// Expectation: the viewer gets the file's first 2 MiB and not a byte more.
    /// A failure here means a runaway file is read whole on the UI path.
    #[test]
    fn read_installed_skill_md_returns_only_the_first_2_mib_of_an_oversized_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dep_dir = tmp.path().join("foo");
        std::fs::create_dir_all(&dep_dir).unwrap();
        let skill_md = dep_dir.join("SKILL.md");
        std::fs::write(&skill_md, "a".repeat(MAX_SKILL_MD_BYTES + 10)).unwrap();
        let snapshot = fixture_snapshot(&dep_dir, None);

        let body =
            read_skill_md_for_snapshot(Some(&snapshot), &skill_md.to_string_lossy()).unwrap();

        assert_eq!(body.len(), MAX_SKILL_MD_BYTES);
    }

    /// Flow: the detail page opens an installed skill's SKILL.md.
    /// Expectation: the file's text comes back; a path outside the snapshot
    /// is refused with the "not an installed skill" error.
    /// A failure here means the viewer shows the wrong text or reads any file.
    #[test]
    fn read_installed_skill_md_returns_the_file_and_refuses_paths_outside_the_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let dep_dir = tmp.path().join("foo");
        std::fs::create_dir_all(&dep_dir).unwrap();
        let skill_md = dep_dir.join("SKILL.md");
        std::fs::write(&skill_md, "---\nname: foo\n---\nbody").unwrap();
        let outside_dir = tmp.path().join("other");
        std::fs::create_dir_all(&outside_dir).unwrap();
        let outside = outside_dir.join("SKILL.md");
        std::fs::write(&outside, "secret").unwrap();
        let snapshot = fixture_snapshot(&dep_dir, None);

        let body =
            read_skill_md_for_snapshot(Some(&snapshot), &skill_md.to_string_lossy()).unwrap();
        assert_eq!(body, "---\nname: foo\n---\nbody");

        let err =
            read_skill_md_for_snapshot(Some(&snapshot), &outside.to_string_lossy()).unwrap_err();
        assert!(err.contains("Path is not an installed skill"), "{err}");
    }

    /// Flow: the editor saves SKILL.md with the text it loaded as the baseline.
    /// Expectation: an unchanged file is replaced; a file someone changed
    /// after the read is refused and stays byte for byte as that person left it.
    /// A failure here means a save silently overwrites another edit.
    #[test]
    fn write_installed_skill_md_refuses_when_the_file_changed_since_it_was_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dep_dir = tmp.path().join("foo");
        std::fs::create_dir_all(&dep_dir).unwrap();
        let skill_md = dep_dir.join("SKILL.md");
        std::fs::write(&skill_md, "loaded").unwrap();
        let snapshot = fixture_snapshot(&dep_dir, None);
        let path = skill_md.to_string_lossy().to_string();
        let write_lease = WriteLease::with_lease_root(tmp.path().join("leases"));

        write_skill_md_if_unchanged_for_snapshot(
            &write_lease,
            tmp.path(),
            Some(&snapshot),
            &path,
            "loaded",
            "edit one",
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&skill_md).unwrap(), "edit one");

        std::fs::write(&skill_md, "someone else \u{2603} edited").unwrap();
        let before = std::fs::read(&skill_md).unwrap();
        let err = write_skill_md_if_unchanged_for_snapshot(
            &write_lease,
            tmp.path(),
            Some(&snapshot),
            &path,
            "edit one",
            "edit two",
        )
        .unwrap_err();

        assert!(err.contains("changed on disk since it was loaded"), "{err}");
        assert_eq!(std::fs::read(&skill_md).unwrap(), before);
    }

    /// Flow: two saves of the same SKILL.md start from the same baseline.
    /// Expectation: the second waits for the first save's lease and then
    /// refuses, so the first save's text stays on disk.
    /// A failure here means two saves interleave and one edit is lost.
    #[test]
    fn concurrent_compare_and_swap_allows_only_one_matching_write() {
        use std::sync::{mpsc, Arc};

        let tmp = tempfile::tempdir().unwrap();
        let home = Arc::new(tmp.path().to_path_buf());
        let lease_root = tmp.path().join("leases");
        let skill_md = Arc::new(tmp.path().join("SKILL.md"));
        std::fs::write(skill_md.as_ref(), "shared baseline").unwrap();

        let first_path = Arc::clone(&skill_md);
        let first_home = Arc::clone(&home);
        let first_lease_root = lease_root.clone();
        let (first_compared_tx, first_compared_rx) = mpsc::channel();
        let (release_first_tx, release_first_rx) = mpsc::channel();
        let first = std::thread::spawn(move || {
            let lease = WriteLease::with_lease_root(first_lease_root)
                .try_acquire(&first_home)
                .unwrap();
            super::super::skill_md_write::write_skill_md_compare_and_swap_with(
                &lease,
                &first_path,
                "shared baseline",
                "first write",
                || {
                    let _ = first_compared_tx.send(());
                    let _ = release_first_rx.recv();
                },
            )
        });

        first_compared_rx.recv().unwrap();
        let lease_was_held_across_compare =
            super::super::write_lease::exclusive_lease_is_held(&lease_root, &home);
        let second_path = Arc::clone(&skill_md);
        let second_home = Arc::clone(&home);
        let second = std::thread::spawn(move || {
            let lease = WriteLease::with_lease_root_and_wait(
                lease_root,
                std::time::Duration::from_secs(10),
            )
            .try_acquire(&second_home)?;
            write_skill_md_compare_and_swap(&lease, &second_path, "shared baseline", "second write")
        });
        release_first_tx.send(()).unwrap();

        let results = [first.join().unwrap(), second.join().unwrap()];
        assert!(lease_was_held_across_compare);
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);
        assert_eq!(
            std::fs::read_to_string(skill_md.as_ref()).unwrap(),
            "first write"
        );
    }

    /// Flow: the CLI or MCP runs a core write, such as `ops_invocation`,
    /// over the home while the editor saves a SKILL.md there.
    /// Expectation: the desktop save waits for the core lease, then refuses
    /// and leaves the file byte for byte as the core writer left it.
    /// A failure here means the desktop writes SKILL.md while a core writer
    /// holds the lease, so the two writes can interleave and one is lost.
    #[test]
    fn desktop_skill_md_save_refuses_while_a_core_writer_holds_the_lease() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let dep_dir = home.join(".claude/skills/foo");
        std::fs::create_dir_all(&dep_dir).unwrap();
        let skill_md = dep_dir.join("SKILL.md");
        std::fs::write(&skill_md, "loaded").unwrap();
        let snapshot = fixture_snapshot(&dep_dir, None);
        let rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
            &home,
            &data,
            vec![],
        )
        .unwrap();
        let core_writer =
            skill_studio_core::ports::acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope)
                .unwrap();
        std::fs::write(&skill_md, "core write in progress").unwrap();

        let result = write_skill_md_if_unchanged_for_snapshot(
            &WriteLease::with_lease_root_and_wait(
                data.join("leases"),
                std::time::Duration::from_millis(200),
            ),
            &home,
            Some(&snapshot),
            &skill_md.to_string_lossy(),
            "core write in progress",
            "desktop edit",
        );

        assert_eq!(
            std::fs::read_to_string(&skill_md).unwrap(),
            "core write in progress",
            "the desktop wrote SKILL.md while a core writer held the lease"
        );
        let error = result.unwrap_err();
        assert!(error.contains("Another write is in progress"), "{error}");
        drop(core_writer);
    }

    #[test]
    fn update_from_the_desktop_clears_the_outdated_flag_without_a_full_rescan_or_names_the_stale_row(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path().join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();

        let mut skill = installed_skill_fixture("alpha");
        skill.deployments = vec![
            super::super::skill_dto::Deployment {
                owner_id: Some("skills-sh/global".to_string()),
                agent: "shared".to_string(),
                scope: "global".to_string(),
                path: tmp.path().join("alpha").to_string_lossy().to_string(),
                ..Default::default()
            },
            super::super::skill_dto::Deployment {
                owner_id: Some("dotagents/global".to_string()),
                agent: "shared".to_string(),
                scope: "global".to_string(),
                path: tmp.path().join("alpha").to_string_lossy().to_string(),
                ..Default::default()
            },
        ];
        assert!(skill.has_update);
        let snapshot = skill_refresh::SkillSnapshot {
            revision: 0,
            skills_revision: 0,
            skills: vec![skill],
            projects: Vec::new(),
            invocations: Vec::new(),
            agents_with_history: None,
            history_status: Default::default(),
            heatmap: Default::default(),
            scanned_at: chrono::Utc::now().to_rfc3339(),
            update_check: Default::default(),
            opencode_config_kind: None,
            scan_partial: false,
            scan_observations: Vec::new(),
            unread_roots: Vec::new(),
            blocked_folders: Vec::new(),
        };
        let refresh_state = skill_refresh::SkillRefreshState::fixture(snapshot);
        // Both owners, the way `update_skill`/`update_all_skills` pass the
        // fresh snapshot's own owner ids rather than re-reading `refresh_state`.
        let current_owner_ids = vec![
            "skills-sh/global".to_string(),
            "dotagents/global".to_string(),
        ];

        // Seed the on-disk store the way the background loop's last check
        // would have left it before `update_skill` ran: both owners outdated.
        let store_state = |installed: &str, latest: &str, error: Option<&str>| {
            skill_update_check::SkillUpdateState {
                installed_commit: Some(installed.to_string()),
                latest_commit: Some(latest.to_string()),
                latest_commit_at: None,
                checked_at: chrono::Utc::now().to_rfc3339(),
                error: error.map(str::to_string),
            }
        };
        let store = skill_update_check::UpdateCheckStore {
            version: 3,
            checked_at: Some(chrono::Utc::now().to_rfc3339()),
            gh_status: skill_update_check::GhStatus::Ok,
            owners: [
                (
                    "skills-sh/global".to_string(),
                    // A stale error from a prior failed check, still on
                    // this owner's record when the update that just
                    // succeeded runs - N2 (review round 3) clears it.
                    store_state("old-a", "new-a", Some("gh: rate limited")),
                ),
                (
                    "dotagents/global".to_string(),
                    store_state("old-b", "new-b", None),
                ),
            ]
            .into_iter()
            .collect(),
            upstream_ahead: Default::default(),
            legacy_skills: Default::default(),
        };
        let update_check_path = skill_update_check::update_check_path(&app_data);
        std::fs::create_dir_all(update_check_path.parent().unwrap()).unwrap();
        std::fs::write(&update_check_path, serde_json::to_string(&store).unwrap()).unwrap();
        assert!(
            skill_update_check::read_update_check_store(&app_data)
                .owners
                .contains_key("skills-sh/global"),
            "the seeded store must load"
        );

        let built = clear_outdated_state(
            &app_data,
            &refresh_state,
            "alpha",
            Some("skills-sh/global"),
            &current_owner_ids,
        )
        .unwrap()
        .expect("a snapshot existed to patch");
        assert_eq!(
            built.skills[0].update_owner_ids,
            vec!["dotagents/global".to_string()]
        );
        let refreshed = skill_update_check::read_update_check_store(&app_data);
        assert_eq!(
            refreshed
                .owners
                .get("skills-sh/global")
                .and_then(|s| s.error.as_deref()),
            None,
            "a successful update must clear the stale error on the rewritten entry"
        );
        assert!(
            built.skills[0].has_update,
            "a second still-outdated owner must keep the badge on"
        );

        let built = clear_outdated_state(
            &app_data,
            &refresh_state,
            "alpha",
            Some("dotagents/global"),
            &current_owner_ids,
        )
        .unwrap()
        .expect("a snapshot existed to patch");
        assert!(built.skills[0].update_owner_ids.is_empty());
        assert!(
            !built.skills[0].has_update,
            "clearing the last outdated owner must drop the badge"
        );

        // Rebuild overlays straight from the store, the way the next full
        // `get_installed_skills` would - this is the B1 assertion.
        let refreshed_store = skill_update_check::read_update_check_store(&app_data);
        let mut skills = built.skills.clone();
        skill_refresh::apply_skill_snapshot_overlays(
            tmp.path(),
            &[],
            &mut skills,
            &super::super::skill_fork_registry::ForkRegistry::default(),
            &refreshed_store,
            &super::super::skill_plugin_update::PluginVersionCache::default(),
            &[],
        )
        .unwrap();
        assert!(
            !skills[0].has_update,
            "the badge must not reappear on the next full rebuild after B1's store patch"
        );
    }

    #[test]
    fn a_saved_update_for_linked_deployments_is_visible_once_and_clears_after_update() {
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path().join("app-data");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
        let mut lock_rows = serde_json::Map::new();
        let mut saved_checks = serde_json::Map::new();
        let timestamp = "2026-01-01T00:00:00Z";
        for name in ["foo", "bar"] {
            let folder = home.join(".agents/skills").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Example.\n---\nBody."),
            )
            .unwrap();
            let link = home.join(".claude/skills").join(name);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&folder, link).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_dir(&folder, link).unwrap();
            lock_rows.insert(
                name.into(),
                serde_json::json!({
                    "source": "example/skills", "sourceType": "github",
                    "sourceUrl": "https://github.com/example/skills",
                    "skillPath": format!("skills/{name}/SKILL.md"),
                    "skillFolderHash": "old", "installedAt": timestamp, "updatedAt": timestamp
                }),
            );
            saved_checks.insert(
                name.into(),
                serde_json::json!({
                    "repo": "example/skills", "path": format!("skills/{name}"),
                    "installed_commit": "old", "latest_commit": "new", "checked_at": timestamp
                }),
            );
        }
        std::fs::write(
            home.join(".agents/.skill-lock.json"),
            serde_json::json!({"version": 3, "skills": lock_rows}).to_string(),
        )
        .unwrap();
        let path = skill_update_check::update_check_path(&app_data);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            serde_json::json!({"gh_status": {"kind": "ok"}, "checked_at": timestamp, "skills": saved_checks}).to_string(),
        )
        .unwrap();
        let snapshot = || {
            skill_refresh::build_snapshot(
                &home,
                &mut Default::default(),
                skill_refresh::BuildPaths::new(&home.join("uses.json"), &path),
                chrono::Utc::now(),
            )
            .unwrap()
            .0
        };
        let pending = |snapshot: &skill_refresh::SkillSnapshot| {
            let mut owners: Vec<_> = snapshot
                .skills
                .iter()
                .flat_map(|skill| skill.update_owner_ids.iter().cloned())
                .collect();
            owners.sort();
            owners
        };
        let before = snapshot();
        let foo = "owner:v1/global/foo".to_string();
        let bar = "owner:v1/global/bar".to_string();
        assert_eq!(pending(&before), [bar.clone(), foo.clone()]);
        let current_owner_ids = skill_refresh::snapshot_owner_ids(&before.skills);
        let state = skill_refresh::SkillRefreshState::fixture(before);
        let after = clear_outdated_state(&app_data, &state, "foo", Some(&foo), &current_owner_ids)
            .unwrap()
            .unwrap();
        let remaining = [bar];
        assert_eq!(pending(&after), remaining);
        assert_eq!(pending(&snapshot()), remaining);
    }

    /// `update_for_a_project_owner_does_not_write_a_global_legacy_record_or_names_the_borrowed_state`
    /// (N2, review round 3): the round-2 `clear_owner_after_update` fell
    /// back to `legacy_skills[skill_name]` for *any* owner with no `owners`
    /// entry, wider than `state_for_owner`'s read-side fallback (sole
    /// matching Global owner only). Seeds a Project owner with no `owners`
    /// entry and a `legacy_skills["alpha"]` record a pre-3.6b Global-only
    /// checker wrote - a real shape, since the legacy store never
    /// distinguished scope. Without N2's fix this owner would get that
    /// Global-scoped commit pair written into `owners[owner_id]`, in effect
    /// reading a Global check result for a Project deployment. Asserts the
    /// call is a no-op instead: `owners` gains no entry for the Project id.
    #[test]
    fn update_for_a_project_owner_does_not_write_a_global_legacy_record_or_names_the_borrowed_state(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path().join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();

        let owner_id = "owner:v1/project/-/alpha";
        let update_check_path = skill_update_check::update_check_path(&app_data);
        std::fs::create_dir_all(update_check_path.parent().unwrap()).unwrap();
        // A genuine migrated v1 store: no `owners` entry for this Project
        // owner, only the legacy name-keyed pair a Global-only checker left
        // behind.
        std::fs::write(
            &update_check_path,
            serde_json::json!({
                "checked_at": "2026-01-01T00:00:00Z",
                "gh_status": {"kind": "ok"},
                "skills": {
                    "alpha": {
                        "repo": "obra/write-tests",
                        "path": "skills/alpha",
                        "installed_commit": "old-a",
                        "latest_commit": "new-a",
                        "latest_commit_at": null,
                        "checked_at": "2026-01-01T00:00:00Z",
                        "error": null
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        skill_update_check::clear_owner_after_update(&app_data, owner_id, &[owner_id.to_string()])
            .unwrap();

        let store = skill_update_check::read_update_check_store(&app_data);
        assert!(
            !store.owners.contains_key(owner_id),
            "a Project owner must not inherit a Global-scoped legacy record: {:?}",
            store.owners
        );
    }

    #[test]
    fn build_update_request_refuses_the_three_desktop_preconditions_or_names_the_accepted_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();
        let _home_guard = super::super::test_support::HomeGuard::new(&home);

        let agents_dir = home.join(".agents");
        for name in ["declared", "wildcard", "pinned", "adopted"] {
            std::fs::create_dir_all(agents_dir.join("skills").join(name)).unwrap();
            std::fs::write(
                agents_dir.join("skills").join(name).join("SKILL.md"),
                "body",
            )
            .unwrap();
        }
        // "wildcard" has an agents.lock row but no `[[skills]]` row selects
        // it, so `dotagents install` would not update it. "pinned" is declared with a `ref`
        // (needs a `latest_commit` from "Check for updates" before it can update).
        std::fs::write(
            agents_dir.join("agents.toml"),
            "[[skills]]\nname = \"declared\"\nsource = \"o/r\"\n\n[[skills]]\nname = \"pinned\"\nsource = \"o/r\"\nref = \"deadbeef\"\n\n[[skills]]\nname = \"adopted\"\nsource = \"path:skills/adopted\"\n",
        )
        .unwrap();
        std::fs::write(
            agents_dir.join("agents.lock"),
            "[skills.declared]\nsource = \"o/r\"\nresolved_path = \"skills/declared\"\nresolved_commit = \"aaa\"\n\
             [skills.wildcard]\nsource = \"o/r\"\nresolved_path = \"skills/wildcard\"\nresolved_commit = \"bbb\"\n\
             [skills.pinned]\nsource = \"o/r\"\nresolved_path = \"skills/pinned\"\nresolved_commit = \"ccc\"\n\
             [skills.adopted]\nsource = \"path:skills/adopted\"\nresolved_path = \"skills/adopted\"\n",
        )
        .unwrap();

        let snapshot = discovered_dotagents_snapshot(&home, &[]);
        // `classify_owner` (core) already routes a real wildcard scan to
        // `WildcardDotagents`, not `Dotagents` - so its `has_manifest_row`
        // check never fires from a live scan. It is still a real desktop
        // precondition (defends against a hand-built or stale `Dotagents`
        // deployment pointing at a wildcard ledger row), so this test
        // drives it directly with an explicit `owner_kind: Dotagents`
        // deployment rather than one `discovered_dotagents_snapshot` scanned.
        let declared_id = snapshot
            .skills
            .iter()
            .find(|s| s.name == "declared")
            .unwrap()
            .deployments
            .iter()
            .find(|d| d.owner_kind == super::super::skill_ownership::LifecycleOwnerKind::Dotagents)
            .unwrap()
            .id
            .clone();
        let dotagents_deployment_for = |name: &str| -> super::super::skill_dto::Deployment {
            super::super::skill_dto::Deployment {
                id: declared_id.clone(),
                owner_kind: super::super::skill_ownership::LifecycleOwnerKind::Dotagents,
                owner_id: Some(format!("owner:v1/global/{name}")),
                agent: "shared".to_string(),
                scope: "global".to_string(),
                path: agents_dir
                    .join("skills")
                    .join(name)
                    .to_string_lossy()
                    .to_string(),
                ..Default::default()
            }
        };

        // 1. Not in the matching agents.lock: a valid ledger match, but a
        // skill name the ledger has no entry for.
        let missing = installed_skill_fixture("missing");
        let err = build_update_request(
            &app_data,
            &snapshot,
            &missing,
            &dotagents_deployment_for("missing"),
        )
        .unwrap_err();
        assert_eq!(err.code, skill_studio_core::ErrorCode::NotFound);
        assert!(
            err.message.contains("not in the matching agents.lock"),
            "{err}"
        );

        // 2. A locked name that no `agents.toml` entry selects.
        let wildcard = installed_skill_fixture("wildcard");
        let err = build_update_request(
            &app_data,
            &snapshot,
            &wildcard,
            &dotagents_deployment_for("wildcard"),
        )
        .unwrap_err();
        assert_eq!(err.code, skill_studio_core::ErrorCode::Unsupported);
        assert!(
            err.message.contains("no agents.toml entry selects"),
            "{err}"
        );

        // 2b. A `path:` entry `dotagents sync` adopted: the folder is the
        // only copy, so there is nothing upstream to update from.
        let adopted = installed_skill_fixture("adopted");
        let err = build_update_request(
            &app_data,
            &snapshot,
            &adopted,
            &dotagents_deployment_for("adopted"),
        )
        .unwrap_err();
        assert_eq!(err.code, skill_studio_core::ErrorCode::Unsupported);
        assert!(err.message.contains("local folder"), "{err}");

        // 3. Pinned entry needs "Check for updates": no update-check store entry
        // yet, so there is no `latest_commit` to pin the update to.
        let pinned = installed_skill_fixture("pinned");
        let err = build_update_request(
            &app_data,
            &snapshot,
            &pinned,
            &dotagents_deployment_for("pinned"),
        )
        .unwrap_err();
        assert_eq!(err.code, skill_studio_core::ErrorCode::StaleProposal);
        assert!(err.message.contains("Check for updates"), "{err}");

        // 4. Accepted: a `SkillsSh`-owned deployment never touches the
        // ledger or the update-check store, so it always builds a request.
        let accepted_skill = installed_skill_fixture("accepted");
        let accepted_deployment = super::super::skill_dto::Deployment {
            owner_kind: super::super::skill_ownership::LifecycleOwnerKind::SkillsSh,
            owner_id: Some("owner:v1/global/accepted".to_string()),
            agent: "shared".to_string(),
            scope: "global".to_string(),
            path: home.join("accepted").to_string_lossy().to_string(),
            ..Default::default()
        };
        let req = build_update_request(&app_data, &snapshot, &accepted_skill, &accepted_deployment)
            .unwrap_or_else(|e| panic!("SkillsSh owner must be accepted, got: {e}"));
        assert_eq!(req.skill.0, "accepted");
    }

    /// Flow: `agents.toml` installs every skill of a repo with `name = "*"`,
    /// and "Check for updates" found a newer commit for one of them.
    /// Expectation: Home lists the update, and Update builds the dotagents
    /// install the CLI runs, with no ref pin, also when the wildcard follows
    /// a branch. A failure means Home hides an update the CLI reports, or
    /// offers one Update refuses.
    #[test]
    fn a_skill_from_a_wildcard_dotagents_entry_shows_its_update_and_updates() {
        use skill_studio_core::dto::InstallMethod;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();
        let _home_guard = super::super::test_support::HomeGuard::new(&home);
        let agents_dir = home.join(".agents");
        let skill_dir = agents_dir.join("skills/alpha");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: alpha\ndescription: test\n---\nbody",
        )
        .unwrap();
        std::fs::write(
            agents_dir.join("agents.lock"),
            "[skills.alpha]\nsource = \"o/r\"\nresolved_path = \"skills/alpha\"\nresolved_commit = \"aaa\"\n",
        )
        .unwrap();
        let update_target = |manifest: &str| {
            std::fs::write(agents_dir.join("agents.toml"), manifest).unwrap();
            let snapshot = discovered_dotagents_snapshot(&home, &[]);
            let owner_id = snapshot
                .skills
                .iter()
                .find(|skill| skill.name == "alpha")
                .and_then(|skill| {
                    skill.deployments.iter().find(|deployment| {
                        deployment.owner_kind
                            == super::super::skill_ownership::LifecycleOwnerKind::WildcardDotagents
                    })
                })
                .and_then(|deployment| deployment.owner_id.clone())
                .expect("the scan reads alpha as a wildcard dotagents copy");
            let store: skill_update_check::UpdateCheckStore =
                serde_json::from_value(serde_json::json!({
                    "version": 3, "checked_at": chrono::Utc::now().to_rfc3339(),
                    "gh_status": { "kind": "ok" },
                    "owners": { (owner_id.clone()): {
                        "repo": "o/r", "path": "skills/alpha",
                        "installed_commit": "a".repeat(40),
                        "latest_commit": "b".repeat(40),
                        "latest_commit_at": "2026-02-01T00:00:00Z",
                        "checked_at": chrono::Utc::now().to_rfc3339(), "error": null,
                    } },
                }))
                .unwrap();
            let mut skills = snapshot.skills.clone();
            skill_refresh::apply_skill_snapshot_overlays(
                &home,
                &[],
                &mut skills,
                &super::super::skill_fork_registry::ForkRegistry::default(),
                &store,
                &super::super::skill_plugin_update::PluginVersionCache::default(),
                &skill_refresh::snapshot_owner_ids(&snapshot.skills),
            )
            .unwrap();
            let badge = skills
                .into_iter()
                .find(|skill| skill.name == "alpha")
                .unwrap()
                .update_owner_ids;
            let target = LifecycleTarget {
                owner_id: Some(owner_id),
                deployment_id: None,
            };
            let request =
                skill_lifecycle::resolve_lifecycle_target_checked(&snapshot, &target, "Update")
                    .and_then(|(skill, deployment)| {
                        build_update_request(&app_data, &snapshot, &skill, &deployment)
                    });
            (badge, target.owner_id.unwrap(), request)
        };

        let (badge, owner_id, request) =
            update_target("[[skills]]\nname = \"*\"\nsource = \"o/r\"\n");
        assert_eq!(badge, vec![owner_id]);
        let request = request.unwrap_or_else(|e| panic!("Update must run, got: {e}"));
        assert_eq!(request.method, InstallMethod::Dotagents);
        assert_eq!(request.source.as_deref(), Some("o/r"));
        assert_eq!(request.ref_pin, None);

        // A wildcard that follows a branch updates by reinstalling from it.
        let (badge, owner_id, request) =
            update_target("[[skills]]\nname = \"*\"\nsource = \"o/r\"\nref = \"main\"\n");
        assert_eq!(badge, vec![owner_id]);
        let request = request.unwrap_or_else(|e| panic!("Update must run, got: {e}"));
        assert_eq!(request.source.as_deref(), Some("o/r"));
        assert_eq!(request.ref_pin, None);
    }

    /// Flow: a wildcard on `main` installed alpha and beta, and a named entry
    /// on branch `stable` installed gamma; all three show an update. Update on
    /// alpha runs `dotagents install`, which moves every `agents.lock` row.
    /// Expectation: Home shows no update for alpha or beta. gamma keeps its
    /// badge, because its check reads the default branch, not `stable`.
    #[test]
    fn updating_one_wildcard_member_clears_the_update_of_each_member_the_install_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("app-data");
        let _home_guard = super::super::test_support::HomeGuard::new(&home);
        let agents_dir = home.join(".agents");
        let names = ["alpha", "beta", "gamma"];
        for name in names {
            let dir = agents_dir.join("skills").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: test\n---\nbody"),
            )
            .unwrap();
        }
        std::fs::write(
            agents_dir.join("agents.toml"),
            "[[skills]]\nname = \"*\"\nsource = \"o/r\"\nref = \"main\"\n\n\
             [[skills]]\nname = \"gamma\"\nsource = \"o/r\"\nref = \"stable\"\n",
        )
        .unwrap();
        let lock_at = |commit: &str| {
            let rows = names
                .iter()
                .map(|name| format!("[skills.{name}]\nsource = \"o/r\"\nresolved_path = \"skills/{name}\"\nresolved_commit = \"{commit}\"\n"))
                .collect::<Vec<_>>()
                .concat();
            std::fs::write(agents_dir.join("agents.lock"), rows).unwrap();
        };
        lock_at(&"a".repeat(40));
        let snapshot = discovered_dotagents_snapshot(&home, &[]);
        let deployment = |name: &str| {
            snapshot
                .skills
                .iter()
                .find(|skill| skill.name == name)
                .and_then(|skill| skill.deployments.iter().find(|d| d.owner_id.is_some()))
                .cloned()
                .expect("the scan reads each member as a dotagents copy")
        };
        let owner = |name: &str| deployment(name).owner_id.unwrap();
        let saved: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .map(|name| {
                (
                    owner(name),
                    serde_json::json!({
                        "installed_commit": "a".repeat(40), "latest_commit": "b".repeat(40),
                        "latest_commit_at": null, "checked_at": "2026-01-01T00:00:00Z", "error": null,
                    }),
                )
            })
            .collect();
        let path = skill_update_check::update_check_path(&app_data);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            serde_json::json!({
                "version": 3, "checked_at": "2026-01-01T00:00:00Z",
                "gh_status": { "kind": "ok" }, "owners": saved,
            })
            .to_string(),
        )
        .unwrap();

        let current_owner_ids = skill_refresh::snapshot_owner_ids(&snapshot.skills);
        let with_saved_results = || {
            let mut skills = snapshot.skills.clone();
            skill_refresh::apply_skill_snapshot_overlays(
                &home,
                &[],
                &mut skills,
                &super::super::skill_fork_registry::ForkRegistry::default(),
                &skill_update_check::read_update_check_store(&app_data),
                &super::super::skill_plugin_update::PluginVersionCache::default(),
                &current_owner_ids,
            )
            .unwrap();
            skills
        };
        let shown = |skills: &[super::super::skill_dto::InstalledSkill]| {
            names
                .iter()
                .map(|name| {
                    let skill = skills.iter().find(|skill| skill.name == *name).unwrap();
                    (*name, !skill.update_owner_ids.is_empty())
                })
                .collect::<Vec<_>>()
        };
        let mut home_now = snapshot.clone();
        home_now.skills = with_saved_results();
        assert_eq!(
            shown(&home_now.skills),
            vec![("alpha", true), ("beta", true), ("gamma", true)],
            "Home before Update"
        );

        // `dotagents install` reinstalled every entry, so every row moved.
        lock_at(&"c".repeat(40));
        let state = skill_refresh::SkillRefreshState::fixture(home_now.clone());
        let built = clear_after_update(
            &app_data,
            &state,
            &home,
            &snapshot,
            "alpha",
            &deployment("alpha"),
        )
        .unwrap()
        .expect("a snapshot existed to patch");
        let expected = vec![("alpha", false), ("beta", false), ("gamma", true)];
        assert_eq!(shown(&built.skills), expected, "the snapshot Home gets now");

        assert_eq!(
            shown(&with_saved_results()),
            expected,
            "the next full rebuild"
        );
    }

    #[test]
    fn build_update_request_accepts_a_project_dotagents_skill_declared_in_the_project_root_or_names_the_refusal(
    ) {
        use skill_studio_core::dto::InstallMethod;
        use skill_studio_core::identity::RootScope;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = home.join("proj");
        let app_data = tmp.path().join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();
        let _home_guard = super::super::test_support::HomeGuard::new(&home);

        std::fs::create_dir_all(&home).unwrap();
        let skill_dir = project.join(".agents/skills/alpha");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "body").unwrap();
        // dotagents --project writes these in the project root, not `.agents/`.
        std::fs::write(
            project.join("agents.toml"),
            "[[skills]]\nname = \"alpha\"\nsource = \"o/r\"\n",
        )
        .unwrap();
        std::fs::write(
            project.join("agents.lock"),
            "[skills.alpha]\nsource = \"o/r\"\nresolved_path = \"skills/alpha\"\nresolved_commit = \"aaa\"\n",
        )
        .unwrap();

        let mut snapshot = discovered_dotagents_snapshot(&home, std::slice::from_ref(&project));
        snapshot.projects = vec![project.to_string_lossy().to_string()];
        let skill = snapshot
            .skills
            .iter()
            .find(|s| s.name == "alpha")
            .expect("the scan lists the project skill");
        let deployment = skill
            .deployments
            .iter()
            .find(|d| d.owner_kind == super::super::skill_ownership::LifecycleOwnerKind::Dotagents)
            .expect("the project skill is dotagents-owned");
        assert_eq!(deployment.scope, "project");

        let req = build_update_request(&app_data, &snapshot, skill, deployment)
            .unwrap_or_else(|e| panic!("project dotagents skill must be accepted, got: {e}"));
        assert_eq!(req.method, InstallMethod::Dotagents);
        assert_eq!(
            req.scope,
            RootScope::Project(skill_studio_core::identity::ProjectRef(project.clone()))
        );
        assert_eq!(req.source.as_deref(), Some("o/r"));
        let target = LifecycleTarget {
            owner_id: deployment.owner_id.clone(),
            deployment_id: None,
        };
        std::fs::write(
            project.join("agents.toml"),
            "[[skills]]\nname = \"alpha\"\nsource = \"o/r\"\nexclude = [\"docs\" \"tests\"]\n",
        )
        .unwrap();
        let prior = build_update_request(&app_data, &snapshot, skill, deployment).unwrap_err();
        let fresh = discovered_dotagents_snapshot(&home, std::slice::from_ref(&project));
        let after_refresh =
            skill_lifecycle::resolve_lifecycle_target_checked(&fresh, &target, "Update")
                .unwrap_err();
        for failure in [prior, after_refresh] {
            let refused = unresolved_update_target(&fresh, &target, failure);
            assert_eq!(refused.target_path.as_deref(), skill_dir.to_str());
            assert_eq!(refused.error.path.as_deref(), Some("~/proj/agents.toml"));
            assert!(
                refused.error.message.contains("missing comma"),
                "{}",
                refused.error
            );
        }
    }

    /// A `Copy` update request whose only file is `SKILL.md` = `body`.
    fn copy_update_request(
        skill: &str,
        scope: skill_studio_core::identity::RootScope,
        body: &[u8],
    ) -> skill_studio_core::dto::UpdateRequest {
        skill_studio_core::dto::UpdateRequest {
            skill: skill_studio_core::identity::SkillName(skill.to_string()),
            method: skill_studio_core::dto::InstallMethod::Copy,
            scope,
            files: vec![skill_studio_core::dto::InstallFile {
                relative_path: PathBuf::from("SKILL.md"),
                contents: body.to_vec(),
                mode: None,
            }],
            source: None,
            ref_pin: None,
            expected_folders: None,
        }
    }

    #[test]
    fn update_all_over_the_batch_limit_still_runs_every_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let data_root = tmp.path().join("data");
        std::fs::create_dir_all(&home).unwrap();
        let requests = vec![
            copy_update_request(
                "fixture",
                skill_studio_core::identity::RootScope::Global,
                b"updated",
            );
            skill_studio_core::ops::MAX_BATCH_ITEMS + 1
        ];

        let reported = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = reported.clone();
        let outcome = run_update_all_sync(
            &requests,
            move || {
                super::super::core_runtime::build_runtime_write_at_with_search_dirs(
                    &home,
                    &data_root,
                    super::super::core_runtime::process_path_search_dirs(),
                )
            },
            std::sync::Arc::new(skill_studio_core::ports::NeverCancel),
            move |_, _| {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            },
        )
        .unwrap();

        let total = skill_studio_core::ops::MAX_BATCH_ITEMS + 1;
        assert_eq!(outcome.items.len(), total);
        assert_eq!(reported.load(std::sync::atomic::Ordering::Relaxed), total);
    }

    /// `update_all_clears_both_owners_of_a_skill_installed_twice_or_names_the_owner_left_outdated`
    /// (B1, review round 2): `skillUpdateOwnerTargets` sends one target per
    /// outdated owner, so a skill outdated for two owners (e.g. a
    /// Global copy and a Project copy of the same name) produces two
    /// requests sharing one `SkillName`, and `ops::update_all` returns two
    /// `UpdateAllItem`s with that same shared name. A name-keyed lookup map
    /// collapses those two owners to one entry, so the first owner's badge
    /// never clears; matching each item to its owner by `deployment_path`
    /// (B1, review round 3) keeps them apart since each owner's deployment
    /// lives at its own path. The two owners are a Global one and a Project
    /// one, each with its own `.agents/skills` root - real owner ids
    /// (`owner:v1/<scope>/[project/]<name>`, round 4 post-verdict fix) can't
    /// express two *Global* owners of one name, since scope plus name is
    /// the whole id there.
    #[test]
    fn update_all_clears_both_owners_of_a_skill_installed_twice_or_names_the_owner_left_outdated() {
        use skill_studio_core::dto::{UpdateAllItem, UpdateAllOutcome, UpdateOutcome};
        use skill_studio_core::identity::SkillName;

        let project_path = "/home/project-two";
        let project_owner_id = format!(
            "owner:v1/project/{}/alpha",
            super::super::skill_deployment::encode_id_path(project_path)
        );

        let outcome_for = |suffix: &str, deployment_path: &str| UpdateOutcome {
            event_id: skill_studio_core::identity::EventId(format!("evt-{suffix}")),
            skill: SkillName("alpha".to_string()),
            deployment_path: PathBuf::from(deployment_path),
            tree_hash_before: "aaa".to_string(),
            tree_hash_after: "bbb".to_string(),
        };
        let outcome = UpdateAllOutcome {
            items: vec![
                UpdateAllItem {
                    target_path: None,
                    error: None,
                    skill: SkillName("alpha".to_string()),
                    outcome: Some(outcome_for("global", "/home/.agents/skills/alpha")),
                },
                UpdateAllItem {
                    target_path: None,
                    error: None,
                    skill: SkillName("alpha".to_string()),
                    outcome: Some(outcome_for(
                        "project",
                        "/home/project-two/.agents/skills/alpha",
                    )),
                },
            ],
            errors: std::collections::BTreeMap::new(),
            not_run: Vec::new(),
        };
        let owners = vec![
            (
                "alpha".to_string(),
                Some("owner:v1/global/alpha".to_string()),
                PathBuf::from("/home/.agents/skills/alpha"),
            ),
            (
                "alpha".to_string(),
                Some(project_owner_id.clone()),
                PathBuf::from("/home/project-two/.agents/skills/alpha"),
            ),
        ];

        let cleared = owners_to_clear(&outcome, &owners);

        assert_eq!(
            cleared,
            vec![
                (
                    "alpha".to_string(),
                    Some("owner:v1/global/alpha".to_string())
                ),
                ("alpha".to_string(), Some(project_owner_id)),
            ],
            "both owners of the twice-installed skill must clear: {cleared:?}"
        );
    }

    /// `update_all_clears_the_right_owner_when_items_finish_out_of_request_order_or_names_the_owner_left_outdated`
    /// (B1, review round 3): `dto.rs` documents `UpdateAllOutcome.items` as
    /// "in the order each one finished (not the order requested)". This
    /// hand-builds an outcome whose items are reversed relative to the
    /// request order to prove `owners_to_clear` still names the right owner
    /// - matching by `deployment_path` rather than zipping by index.
    #[test]
    fn update_all_clears_the_right_owner_when_items_finish_out_of_request_order_or_names_the_owner_left_outdated(
    ) {
        use skill_studio_core::dto::{UpdateAllItem, UpdateAllOutcome, UpdateOutcome};
        use skill_studio_core::identity::SkillName;

        let outcome_for = |name: &str, path: &str| UpdateOutcome {
            event_id: skill_studio_core::identity::EventId(format!("evt-{name}")),
            skill: SkillName(name.to_string()),
            deployment_path: PathBuf::from(path),
            tree_hash_before: "aaa".to_string(),
            tree_hash_after: "bbb".to_string(),
        };
        // Requested in order alpha, beta - `beta`'s update fails and
        // `alpha`'s succeeds, but `beta`'s (failed) item finishes first, so
        // `outcome.items` arrives reversed relative to the request. An
        // index zip would pair `beta`'s failed item with `alpha`'s request
        // (dropping it) and `alpha`'s succeeded item with `beta`'s request
        // (wrongly clearing `beta`'s badge instead of `alpha`'s).
        let outcome = UpdateAllOutcome {
            items: vec![
                UpdateAllItem {
                    target_path: None,
                    error: None,
                    skill: SkillName("beta".to_string()),
                    outcome: None,
                },
                UpdateAllItem {
                    target_path: None,
                    error: None,
                    skill: SkillName("alpha".to_string()),
                    outcome: Some(outcome_for("alpha", "/home/.agents/skills/alpha")),
                },
            ],
            errors: std::collections::BTreeMap::from([(
                "beta".to_string(),
                "update failed".to_string(),
            )]),
            not_run: Vec::new(),
        };
        let owners = vec![
            (
                "alpha".to_string(),
                Some("owner:v1/global/alpha".to_string()),
                PathBuf::from("/home/.agents/skills/alpha"),
            ),
            (
                "beta".to_string(),
                Some("owner:v1/global/beta".to_string()),
                PathBuf::from("/home/.agents/skills/beta"),
            ),
        ];

        let cleared = owners_to_clear(&outcome, &owners);

        assert_eq!(
            cleared,
            vec![(
                "alpha".to_string(),
                Some("owner:v1/global/alpha".to_string())
            )],
            "beta's badge must stay on (its update failed); an index zip \
             clears beta's badge instead of alpha's: {cleared:?}"
        );
    }

    /// `remove_from_the_desktop_runs_the_op_on_a_blocking_thread_or_names_the_thread`:
    /// mirrors `harness_first_run.rs`'s
    /// `detect_runs_the_probes_on_a_blocking_thread_not_the_ui_task_or_names_the_task_it_blocks`.
    /// Under a `current_thread` runtime the test task's own thread is the
    /// only async worker, so the runtime builder must run somewhere else -
    /// `spawn_blocking`'s pool - for `remove_with_runtime` to be off the UI
    /// task. Fails if `remove_with_runtime` builds the runtime, or calls
    /// `ops::remove`, on the calling task instead of through
    /// `spawn_blocking`.
    #[tokio::test(flavor = "current_thread")]
    async fn remove_from_the_desktop_runs_the_op_on_a_blocking_thread_or_names_the_thread() {
        use skill_studio_core::harness::HarnessCatalog;
        use skill_studio_core::ports::{Ports, Runtime};
        use skill_studio_core::RuntimeScope;
        use std::sync::Arc;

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

        let target = LifecycleTarget {
            deployment_id: Some("dep:v1/does-not-exist".to_string()),
            owner_id: None,
        };
        let test_task_thread = std::thread::current().id();
        let runtime_built_on: Arc<std::sync::Mutex<Option<std::thread::ThreadId>>> =
            Arc::new(std::sync::Mutex::new(None));
        let record_build_thread = runtime_built_on.clone();

        let _ = remove_with_runtime(
            target,
            || panic!("resolve_snapshot must not run for a direct deployment_id target"),
            move |_deployment_id| {
                *record_build_thread.lock().unwrap() = Some(std::thread::current().id());
                Ok(rt)
            },
        )
        .await;

        let build_thread = runtime_built_on
            .lock()
            .unwrap()
            .expect("the runtime builder never ran");
        assert_ne!(
            build_thread, test_task_thread,
            "remove_with_runtime built the runtime (and ran ops::remove) on the test task's own \
             thread ({test_task_thread:?}) instead of a spawn_blocking pool thread"
        );
    }

    /// Every UI remove path builds its target through
    /// `lifecycleTargetForSkill`, which sends `{ owner_id }` (no
    /// `deployment_id`) whenever the scope has one mutable owner - Fork,
    /// `SkillsSh` and Dotagents. `remove_with_runtime` must resolve that
    /// owner target against a fresh snapshot and hand the runtime builder
    /// the resolved deployment's id, not reject it for lacking one.
    #[tokio::test(flavor = "current_thread")]
    async fn remove_of_an_owner_target_resolves_the_canonical_deployment_or_names_the_missing_id() {
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let (snapshot, target) = single_owner_target_fixture(tmp.path());
        let expected_id = snapshot.skills[0].deployments[0].id.clone();

        let built_with_id: Arc<std::sync::Mutex<Option<String>>> =
            Arc::new(std::sync::Mutex::new(None));
        let record_id = built_with_id.clone();

        let _ = remove_with_runtime(
            target,
            move || Ok(snapshot),
            move |deployment_id| {
                *record_id.lock().unwrap() = Some(deployment_id.as_str().to_string());
                Err("stop before a real runtime is needed".to_string())
            },
        )
        .await;

        let resolved_id = built_with_id
            .lock()
            .unwrap()
            .clone()
            .expect("the runtime builder never ran, so the owner target was never resolved");
        assert_eq!(
            resolved_id, expected_id,
            "remove_with_runtime did not resolve the owner target to its deployment id"
        );
    }

    /// Three skills removed at once: one named by its owner, one that no
    /// longer exists, one named by its copy. Expect both real folders gone
    /// and the reason on the second target only, so the app brings back the
    /// right row.
    #[test]
    fn remove_batch_reports_each_target_in_the_order_it_was_sent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let (snapshot, by_owner) = single_owner_target_fixture(home);
        let foo = home.join(".agents/skills/foo");
        let bar = home.join(".agents/skills/bar");
        std::fs::create_dir_all(&bar).unwrap();
        std::fs::write(bar.join("SKILL.md"), "---\nname: bar\n---\n").unwrap();
        std::fs::write(
            home.join(".agents/skill-studio.json"),
            r#"{"forks":{"foo":{"origin_source":"o/r"},"bar":{"origin_source":"o/r"},"baz":{"origin_source":"o/r"}}}"#,
        )
        .unwrap();
        let copy = |name: &str, path: &Path| LifecycleTarget {
            deployment_id: Some(super::super::skill_deployment::deployment_id(
                name,
                "global",
                super::super::skill_deployment::SkillDestination::Universal,
                "universal",
                None,
                path,
            )),
            owner_id: None,
        };
        let ghost = home.join(".agents/skills/ghost");
        let mut rt = super::super::core_runtime::build_runtime_write_at_with_search_dirs(
            home,
            &home.join("data"),
            super::super::core_runtime::process_path_search_dirs(),
        )
        .unwrap();
        let telemetry =
            std::sync::Arc::new(skill_studio_core::testing::RecordingTelemetry::default());
        rt.ports.telemetry = telemetry.clone();

        let (results, removed) = remove_batch_with_runtime(
            &rt,
            &[by_owner, copy("ghost", &ghost), copy("bar", &bar)],
            || Ok(snapshot),
        )
        .unwrap();

        let failed: Vec<bool> = results.iter().map(|r| r.error.is_some()).collect();
        assert_eq!(failed, [false, true, false], "{results:?}");
        assert_eq!(removed, ["foo", "bar"]);
        assert!(!foo.exists() && !bar.exists());

        // One skill at a time, as the detail page sends it.
        let baz = home.join(".agents/skills/baz");
        std::fs::create_dir_all(&baz).unwrap();
        std::fs::write(baz.join("SKILL.md"), "---\nname: baz\n---\n").unwrap();
        for _ in 0..2 {
            remove_batch_with_runtime(&rt, &[copy("baz", &baz)], || unreachable!()).unwrap();
        }
        let changed: Vec<bool> = telemetry.records().iter().map(|r| r.changed).collect();
        assert_eq!(
            changed,
            [true, true, false],
            "two of three removed, one removed, and one that was already gone"
        );
    }
}

/// Removes one deployment through `skill_studio_core::ops::remove` - the
/// desktop no longer walks its own Copy/Fork/Dotagents/SkillsSh branches;
/// `ops::remove` already knows how to quarantine (Copy, Fork) or shell out
/// (Dotagents, `SkillsSh`) for every owner kind, and prunes quarantine as a
/// side effect of the removal (unit 3.9b, mirroring `skill_park.rs`'s
/// adapters over `ops::park`/`ops::unpark`).
#[tauri::command]
pub async fn remove_skill(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<RemoveOutcome, String> {
    let snapshot_app = app.clone();
    crate::timing_log::time_command_async(
        &app,
        trace,
        "remove_skill",
        remove_with_runtime(
            target,
            move || {
                let refresh_state = snapshot_app.state::<SkillRefreshState>();
                rebuild_fresh_lifecycle_snapshot(&snapshot_app, &refresh_state)
            },
            |_deployment_id| super::core_runtime::build_runtime_write(),
        ),
    )
    .await
    .map_err(crate::timing_log::CommandError::into_ipc_rejection)
}

/// The command body, kept apart so the test that pins `ops::remove` to
/// `spawn_blocking` can run it without a `tauri::AppHandle` - same split
/// `harness_first_run.rs`'s `detect_with_runtime` uses. The runtime is
/// built inside the blocking closure too, so `Runtime::new` never runs on
/// the async task.
///
/// `resolve_snapshot` is only called for an owner-only target
/// (`{ owner_id }`, no `deployment_id`) - every UI remove path builds its
/// target that way whenever the scope has one mutable owner
/// (`lifecycleTargetForSkill`), so `remove_with_runtime` resolves it to a
/// deployment id the same way `update_skill` does, against a freshly
/// rebuilt snapshot. Deferred to a closure so the direct-`deployment_id`
/// path (the common case) never pays for a snapshot rebuild, and so the
/// rebuild - which walks the filesystem - runs inside `spawn_blocking`
/// alongside `build_runtime`, not on the async task.
pub(crate) async fn remove_with_runtime(
    target: LifecycleTarget,
    resolve_snapshot: impl FnOnce() -> Result<skill_refresh::SkillSnapshot, String> + Send + 'static,
    build_runtime: impl FnOnce(&DeploymentId) -> Result<skill_studio_core::ports::Runtime, String>
        + Send
        + 'static,
) -> Result<RemoveOutcome, crate::timing_log::CommandError> {
    if target.deployment_id.is_none() && target.owner_id.is_none() {
        return Err(crate::timing_log::CommandError::with_code(
            skill_studio_core::error::ErrorCode::InvalidRequest,
            "Remove requires a deployment id",
        ));
    }
    let joined = crate::timing_log::spawn_blocking_in_span(move || {
        let snapshot = match target.deployment_id {
            Some(_) => None,
            None => Some(resolve_snapshot()?),
        };
        let deployment_id = removal_deployment_id(&target, snapshot.as_ref())?;
        let rt = build_runtime(&deployment_id)?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = ops::remove(&rt, &ctx, &RemoveRequest { deployment_id });
        super::core_runtime::finish_core_command(Operation::Remove, &rt, &ctx, result)
    })
    .await;
    crate::timing_log::join_result_to_err("remove_skill", joined)
}

/// The deployment a remove target names. Only an owner target
/// (`{ owner_id }`) needs the snapshot.
fn removal_deployment_id(
    target: &LifecycleTarget,
    snapshot: Option<&skill_refresh::SkillSnapshot>,
) -> Result<DeploymentId, crate::timing_log::CommandError> {
    if let Some(raw) = target.deployment_id.as_deref() {
        return Ok(DeploymentId::parse(raw)?);
    }
    let snapshot = snapshot.ok_or_else(|| "Remove needs the skill list".to_string())?;
    let (_, deployment) =
        resolve_lifecycle_target(snapshot, target, "Remove").map_err(|message| {
            crate::timing_log::CommandError::with_code(
                skill_studio_core::error::ErrorCode::AmbiguousTarget,
                message,
            )
        })?;
    Ok(DeploymentId::parse(&deployment.id)?)
}

/// Removes every target with one `ops::remove_batch` and answers one result
/// per target, in order, plus the names of the skills it removed. Owner
/// targets share one snapshot. A target that cannot be resolved fails alone.
pub fn remove_batch_with_runtime(
    rt: &skill_studio_core::ports::Runtime,
    targets: &[LifecycleTarget],
    resolve_snapshot: impl FnOnce() -> Result<skill_refresh::SkillSnapshot, String>,
) -> Result<(Vec<BulkTargetResult>, Vec<String>), String> {
    let snapshot = if targets.iter().any(|target| target.deployment_id.is_none()) {
        Some(resolve_snapshot()?)
    } else {
        None
    };
    let resolved: Vec<Result<DeploymentId, String>> = targets
        .iter()
        .map(|target| removal_deployment_id(target, snapshot.as_ref()).map_err(String::from))
        .collect();
    let ids: Vec<DeploymentId> = resolved.iter().flatten().cloned().collect();
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let removed = ops::remove_batch(rt, &ctx, &ids)
        .map_err(|error| String::from(crate::timing_log::CommandError::from(error)))?;
    let mut removed = removed.into_iter();
    let mut names = Vec::new();
    let mut results = Vec::with_capacity(resolved.len());
    for id in resolved {
        let (id, result) = match id {
            Ok(id) => match removed.next() {
                Some(result) => (id, result),
                None => return Err("The batch returned no result for a skill.".to_string()),
            },
            Err(error) => {
                results.push(BulkTargetResult {
                    error: Some(error),
                    event_id: None,
                });
                continue;
            }
        };
        // A removal that failed after it deleted something names its event too.
        let event_id = match &result {
            Ok(outcome) => Some(outcome.event_id.0.clone()),
            Err(error) => error.completed_events().last().map(|id| id.0.clone()),
        };
        if event_id.is_some() {
            names.extend(id.skill_name().map(|name| name.0));
        }
        let finished =
            super::core_runtime::finish_core_command(Operation::Remove, rt, &ctx, result);
        results.push(BulkTargetResult {
            error: finished.err().map(String::from),
            event_id,
        });
    }
    Ok((results, names))
}

/// Removes every target with one lease, one scan and one `npx skills remove`
/// per scope, then refreshes the skill list once. The refreshed list is
/// emitted before this answers, so a caller that hid the rows can trust the
/// next list it gets.
#[tauri::command]
pub async fn remove_skills(
    trace: crate::timing_log::IpcTrace,
    targets: Vec<LifecycleTarget>,
    app: tauri::AppHandle,
) -> Result<Vec<BulkTargetResult>, String> {
    let state_app = app.clone();
    crate::timing_log::time_command_blocking(&app, trace, "remove_skills", move || {
        let rt = super::core_runtime::build_runtime_write()?;
        let (results, names) = remove_batch_with_runtime(&rt, &targets, || {
            let refresh_state = state_app.state::<SkillRefreshState>();
            rebuild_fresh_lifecycle_snapshot(&state_app, &refresh_state)
        })?;
        super::skill_park::emit_snapshot_for_names(&state_app, "remove_skills", names);
        Ok(results)
    })
    .await
}

/// Maximum number of bytes read from an installed skill's SKILL.md, to keep
/// a runaway file from blocking the UI thread on a slow disk.
const MAX_SKILL_MD_BYTES: usize = 2 * 1024 * 1024;

/// Require that `path` belongs to an installed skill in the current
/// snapshot, so `read_installed_skill_md` / `open_skill_path` can't be used
/// to read or open an arbitrary path on disk.
pub(crate) fn require_snapshot_owns_path(
    refresh_state: &tauri::State<SkillRefreshState>,
    path: &std::path::Path,
) -> Result<(), String> {
    let snapshot = refresh_state.snapshot.read().ok().and_then(|g| g.clone());
    require_path_in_snapshot(snapshot.as_ref(), path)
}

/// `require_snapshot_owns_path` for an already-read snapshot, so the flows
/// built on it are testable without a `tauri::State`.
fn require_path_in_snapshot(
    snapshot: Option<&skill_refresh::SkillSnapshot>,
    path: &std::path::Path,
) -> Result<(), String> {
    match snapshot {
        Some(snapshot) if skill_refresh::snapshot_owns_path(snapshot, path) => Ok(()),
        _ => Err(format!(
            "Path is not an installed skill: {}",
            path.display()
        )),
    }
}

/// Resolves `path_buf` to a canonical, existing `SKILL.md` file path, without
/// checking ownership or plugin status - callers apply those separately.
/// Shared by `read_installed_skill_md` and `write_installed_skill_md`.
pub(crate) fn canonicalize_skill_md(
    path_buf: &std::path::Path,
    path: &str,
) -> Result<std::path::PathBuf, String> {
    if path_buf.file_name().and_then(|n| n.to_str()) != Some("SKILL.md") {
        return Err(format!("Path is not an installed skill: {path}"));
    }
    let canonical =
        std::fs::canonicalize(path_buf).map_err(|e| format!("Failed to open {path}: {e}"))?;
    let is_file = std::fs::symlink_metadata(&canonical).is_ok_and(|m| m.is_file());
    if !is_file {
        return Err(format!("Path is not an installed skill: {path}"));
    }
    Ok(canonical)
}

/// Read up to 2 MiB of an installed skill's `SKILL.md` straight off disk, for
/// the installed-skill detail page's SKILL.md viewer - works for
/// manual/plugin skills that have no remote source, unlike the skills.sh
/// browse panel's `getSkillDetails`. Restricted to `SKILL.md` files
/// belonging to a deployment in the current snapshot, to keep this from
/// becoming an arbitrary-file read.
#[tauri::command]
pub async fn read_installed_skill_md(
    trace: crate::timing_log::IpcTrace,
    path: String,
    app: tauri::AppHandle,
) -> Result<String, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "read_installed_skill_md",
        move || {
            let refresh_state = app.state::<SkillRefreshState>();
            let snapshot = refresh_state.snapshot.read().ok().and_then(|g| g.clone());
            read_skill_md_for_snapshot(snapshot.as_ref(), &path)
        },
    )
    .await
}

/// The body of `read_installed_skill_md`, over an already-read snapshot.
fn read_skill_md_for_snapshot(
    snapshot: Option<&skill_refresh::SkillSnapshot>,
    path: &str,
) -> Result<String, String> {
    let path_buf = std::path::PathBuf::from(path);
    require_path_in_snapshot(snapshot, &path_buf)?;
    canonicalize_skill_md(&path_buf, path)?;

    let mut file = File::open(path).map_err(|e| format!("Failed to open {path}: {e}"))?;
    let mut buf = vec![0u8; MAX_SKILL_MD_BYTES];
    let n = file
        .read(&mut buf)
        .map_err(|e| format!("Failed to read {path}: {e}"))?;
    buf.truncate(n);
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Refuses a `write_installed_skill_md` request that targets a path outside
/// the current snapshot, or a `SKILL.md` owned by a plugin-managed
/// deployment (the harness owns that file, not the user). Pulled out of the
/// command so it's testable without a `tauri::AppHandle`.
pub(crate) fn check_skill_md_write_allowed(
    snapshot: Option<&skill_refresh::SkillSnapshot>,
    path: &std::path::Path,
) -> Result<(), String> {
    let owning_deployment =
        snapshot.and_then(|s| skill_refresh::snapshot_deployment_owning_path(s, path));
    match owning_deployment {
        None => Err(format!(
            "Path is not an installed skill: {}",
            path.display()
        )),
        Some(d) if d.plugin.is_some() => {
            Err("Skill is managed by a plugin and cannot be edited here".to_string())
        }
        Some(_) => Ok(()),
    }
}

/// Runs every check `write_installed_skill_md` and
/// `write_installed_skill_md_if_unchanged` share - ownership, canonicalization,
/// the size limit, and the plugin-managed refusal - and returns the canonical
/// path to write to.
fn validate_skill_md_write(
    path: &str,
    content: &str,
    snapshot: Option<&skill_refresh::SkillSnapshot>,
) -> Result<std::path::PathBuf, String> {
    let path_buf = std::path::PathBuf::from(path);
    require_path_in_snapshot(snapshot, &path_buf)?;
    let canonical = canonicalize_skill_md(&path_buf, path)?;
    if content.len() > MAX_SKILL_MD_BYTES {
        return Err(format!(
            "SKILL.md is too large to save ({} bytes, max {})",
            content.len(),
            MAX_SKILL_MD_BYTES
        ));
    }

    check_skill_md_write_allowed(snapshot, &path_buf)?;
    Ok(canonical)
}

/// The body of `write_installed_skill_md_if_unchanged`, over an
/// already-read snapshot. Holds the write lease over `home` from the first
/// read to the replace, so a core or CLI write to the same scope waits for
/// it or this save refuses.
fn write_skill_md_if_unchanged_for_snapshot(
    write_lease: &super::write_lease::WriteLease,
    home: &Path,
    snapshot: Option<&skill_refresh::SkillSnapshot>,
    path: &str,
    expected_content: &str,
    content: &str,
) -> Result<(), String> {
    let lease = write_lease.try_acquire(home)?;
    let canonical = validate_skill_md_write(path, content, snapshot)?;
    write_skill_md_compare_and_swap(&lease, &canonical, expected_content, content)
}

/// Write `content` to an installed skill's `SKILL.md`, for the detail
/// drawer's inline editor and Audit proposal Apply. Same ownership check as
/// `read_installed_skill_md`, plus a refusal when the owning deployment is
/// plugin-managed. Refuses the write (rather than silently overwriting) when
/// the file's current content doesn't match `expected_content` - the copy the
/// caller last loaded, so an ordinary stale baseline is detected before
/// writing. Marks the snapshot dirty afterward so the background loop picks
/// up the new content and token/byte counts, rather than rescanning every
/// skill on this thread.
#[tauri::command]
pub async fn write_installed_skill_md_if_unchanged(
    trace: crate::timing_log::IpcTrace,
    path: String,
    expected_content: String,
    content: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "write_installed_skill_md_if_unchanged",
        move || {
            let refresh_state = app.state::<SkillRefreshState>();
            let snapshot = refresh_state.snapshot.read().ok().and_then(|g| g.clone());
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            write_skill_md_if_unchanged_for_snapshot(
                &super::write_lease::WriteLease::default(),
                &home,
                snapshot.as_ref(),
                &path,
                &expected_content,
                &content,
            )?;
            skill_refresh::request_snapshot_rebuild(&app);
            Ok(())
        },
    )
    .await
}

/// Reveal a skill's folder in Finder, or open it in the user's default
/// editor, via macOS's `open` CLI. Restricted to paths belonging to a
/// deployment in the current snapshot. `async` so a cold `editor` mode - which
/// can start the login shell to read `$EDITOR` - never runs on the main
/// thread.
#[tauri::command(async)]
// Tauri commands deserialize their arguments fresh per invocation, so `path`
// and `mode` can't be borrowed from the caller - they must be owned.
#[allow(clippy::needless_pass_by_value)]
pub fn open_skill_path(
    path: String,
    mode: String,
    refresh_state: tauri::State<SkillRefreshState>,
) -> Result<(), String> {
    require_snapshot_owns_path(&refresh_state, std::path::Path::new(&path))?;

    open_in_finder_or_editor(&path, &mode)
}

pub(super) fn open_in_finder_or_editor(path: &str, mode: &str) -> Result<(), String> {
    let mut script_to_clean_up: Option<PathBuf> = None;
    let args: Vec<String> = match mode {
        "reveal" => vec!["-R".to_string(), path.to_owned()],
        // `-t` would mean the system default *text* editor, which is TextEdit
        // on a stock machine - see `skill_editor` for the setting behind this.
        "editor" => {
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            match skill_editor::editor_launch(&home) {
                skill_editor::EditorLaunch::Open(mut args) => {
                    args.push(path.to_owned());
                    args
                }
                skill_editor::EditorLaunch::Terminal { command } => {
                    let script =
                        skill_editor::write_terminal_launch_script(Path::new(path), &command)?;
                    let script_arg = script.to_string_lossy().to_string();
                    script_to_clean_up = Some(script);
                    vec![script_arg]
                }
            }
        }
        other => return Err(format!("Unknown open mode: {other}")),
    };

    let output = Command::new("open")
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to open {path}: {e}"))?;

    if !output.status.success() {
        if let Some(script) = &script_to_clean_up {
            let _ = std::fs::remove_file(script);
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("Failed to open {path}: {stderr}"));
    }
    Ok(())
}

/// Everything the Settings "Open in editor" card shows: the automatic-row
/// label, the installed/saved apps, the `$EDITOR` row (if any), and the
/// still-usable saved choice. Reads the login shell for `$VISUAL`/`$EDITOR`,
/// so it runs off the main thread.
#[tauri::command]
pub async fn get_editor_choices(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<skill_editor::EditorChoices, String> {
    crate::timing_log::time_command_async(&app, trace, "get_editor_choices", async move {
        tauri::async_runtime::spawn_blocking(|| {
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            Ok(skill_editor::editor_choices(&home))
        })
        .await
        .map_err(|e| format!("Failed to read editor choices: {e}"))?
    })
    .await
}

/// `async` because saving `"$EDITOR"` can start the login shell to check that
/// a terminal editor is actually set - see `skill_editor::set_preferred_editor`.
#[tauri::command(async)]
pub fn set_preferred_editor(app_name: Option<String>) -> Result<(), String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    skill_editor::set_preferred_editor(&home, app_name)
}

/// Resolves one target's deployment into the `UpdateRequest`
/// `skill_studio_core::ops::update` needs: `method`/`scope` from the
/// deployment, and - `Dotagents` only - `source`/`ref_pin` from the
/// matching ownership ledger entry. `ops::update`'s own argv builder
/// (`ops_update::update_cli_args_and_cwd`) takes an already-resolved
/// `ref_pin`; resolving a `declared_ref` ledger entry to a commit stays the
/// caller's job (see `ops_update`'s module doc), the same lookup the old
/// `update_skill` body ran before shelling out itself. Takes a bare
/// `app_data` path rather than a `tauri::AppHandle` (N3, review round 1) -
/// the only thing it ever needed off the handle - so a table test over the
/// three desktop-owned preconditions below can call it without a running
/// Tauri app.
pub(super) fn build_update_request(
    app_data: &Path,
    snapshot: &skill_refresh::SkillSnapshot,
    skill: &InstalledSkill,
    deployment: &super::skill_dto::Deployment,
) -> Result<skill_studio_core::dto::UpdateRequest, skill_studio_core::ErrorEntry> {
    use skill_studio_core::dto::{InstallMethod, UpdateRequest};
    use skill_studio_core::identity::{ProjectRef, RootScope, SkillName};
    use skill_studio_core::{ErrorCode, ErrorEntry};

    let scope = match (deployment.scope.as_str(), &deployment.project_path) {
        ("global", _) => RootScope::Global,
        ("project", Some(project_path)) => {
            RootScope::Project(ProjectRef(PathBuf::from(project_path)))
        }
        _ => {
            return Err(ErrorEntry::new(
                ErrorCode::Unsupported,
                format!("Update is not available for {} scope", deployment.scope),
            ))
        }
    };
    let skill_name = SkillName(skill.name.clone());

    match deployment.owner_kind {
        super::skill_ownership::LifecycleOwnerKind::Dotagents
        | super::skill_ownership::LifecycleOwnerKind::WildcardDotagents => {
            let home = dirs::home_dir().ok_or_else(|| {
                ErrorEntry::new(ErrorCode::InvalidScope, "Could not find home directory")
            })?;
            let project_paths: Vec<PathBuf> = snapshot.projects.iter().map(Into::into).collect();
            let ledgers = super::skill_ownership::load_ownership_ledgers(&home, &project_paths);
            let entry = skill_lifecycle::dotagents_update_entry(&ledgers, deployment, &skill.name)?;
            // A wildcard member has no `ref` of its own: `dotagents install`
            // fetches it from its wildcard's `ref`.
            let ref_pin = if entry.has_manifest_row && entry.declared_ref.is_some() {
                let store = skill_update_check::read_update_check_store(app_data);
                let owner_id = deployment.owner_id.as_deref().ok_or_else(|| {
                    ErrorEntry::new(
                        ErrorCode::OwnershipChanged,
                        "Update is not available: the selected deployment has no owner identity",
                    )
                })?;
                let current_owner_ids = skill_refresh::snapshot_owner_ids(&snapshot.skills);
                let latest =
                    skill_update_check::state_for_owner(&store, owner_id, &current_owner_ids)
                        .and_then(|state| state.latest_commit.clone());
                Some(latest.ok_or_else(|| {
                    ErrorEntry::new(ErrorCode::StaleProposal, format!(
                        "Update is not available yet: run \"Check for updates\" to find {}'s latest commit first",
                        skill.name
                    ))
                })?)
            } else {
                None
            };
            Ok(UpdateRequest {
                skill: skill_name,
                method: InstallMethod::Dotagents,
                scope,
                files: Vec::new(),
                source: Some(entry.source.clone()),
                ref_pin,
                expected_folders: None,
            })
        }
        super::skill_ownership::LifecycleOwnerKind::SkillsSh => Ok(UpdateRequest {
            skill: skill_name,
            method: InstallMethod::SkillsSh,
            scope,
            files: Vec::new(),
            source: None,
            ref_pin: None,
            expected_folders: None,
        }),
        super::skill_ownership::LifecycleOwnerKind::Fork => Err(ErrorEntry::new(
            ErrorCode::Unsupported,
            "Forked skills update with Pull upstream",
        )),
        _ => Err(ErrorEntry::new(
            ErrorCode::Unsupported,
            "Update is not available for this deployment owner",
        )),
    }
}

/// Clears `skill`'s outdated badge for one owner right away, instead of the
/// old `check_now_for_owner` full rescan (`gh api` calls plus a snapshot
/// rebuild) the pre-3.6b `update_skill` body ran after every successful
/// update - the background loop's own 6h currency check (unit 3.4)
/// reconciles the rest. `owner_id: None` (an owner-less deployment, which
/// `Update`'s own preconditions never actually allow through) leaves the
/// badge alone rather than guessing which entry to drop.
fn clear_update_flag(skill: &mut InstalledSkill, owner_id: Option<&str>) {
    let Some(owner_id) = owner_id else { return };
    skill.update_owner_ids.retain(|id| id != owner_id);
    skill
        .update_owners
        .retain(|update| update.owner_id != owner_id);
    skill.has_update = !skill.update_owner_ids.is_empty();
    if skill.update_owner_ids.is_empty() {
        skill.update_commit = None;
        skill.update_commit_at = None;
    }
}

/// The post-`ops::update` housekeeping one successfully updated owner needs:
/// write the just-updated commit into its persisted update-check state
/// (`skill_update_check::clear_owner_after_update` - review round 1's B1
/// fix, sharpened in round 2's B2 to write the commit rather than remove
/// the entry, so the next full rebuild's `apply_skill_snapshot_overlays`
/// doesn't recompute `has_update` from a stale pair and bring the badge
/// back), then patch the same owner's badge off the in-memory snapshot.
/// Takes a bare `app_data` path and `SkillRefreshState` rather than an
/// `AppHandle` so a test can drive it without a running Tauri app; returns
/// the snapshot `patch_snapshot` built (`None` when there was no snapshot
/// yet to patch) so a caller with an `AppHandle` can still emit it.
///
/// `current_owner_ids` is the caller's already-in-hand set (both
/// `update_skill` and `update_all_skills` hold the fresh snapshot
/// `rebuild_fresh_lifecycle_snapshot` just returned) rather than a second
/// `refresh_state.snapshot` lock acquisition here - re-locking would also
/// silently fall back to an empty set (disabling the legacy fallback below)
/// whenever the fresh snapshot hadn't been published to `refresh_state` yet.
fn clear_outdated_state(
    app_data: &Path,
    refresh_state: &SkillRefreshState,
    skill_name: &str,
    owner_id: Option<&str>,
    current_owner_ids: &[String],
) -> Result<Option<skill_refresh::SkillSnapshot>, String> {
    let owners: Vec<_> = owner_id
        .map(|owner_id| (skill_name.to_string(), owner_id.to_string()))
        .into_iter()
        .collect();
    clear_outdated_owners(app_data, refresh_state, &owners, current_owner_ids)
}

/// `clear_outdated_state` for several `(skill name, owner id)` pairs, with one
/// store write and one snapshot patch.
fn clear_outdated_owners(
    app_data: &Path,
    refresh_state: &SkillRefreshState,
    owners: &[(String, String)],
    current_owner_ids: &[String],
) -> Result<Option<skill_refresh::SkillSnapshot>, String> {
    let owner_ids: Vec<String> = owners.iter().map(|(_, owner)| owner.clone()).collect();
    // `legacy_fallback_name` (inside `clear_owners_after_update`) needs
    // every currently-known owner id to tell a sole Global owner from
    // a name shared by more than one - the same set `state_for_owner`
    // checks against on the read side.
    skill_update_check::clear_owners_after_update(app_data, &owner_ids, current_owner_ids)?;
    skill_refresh::patch_snapshot(refresh_state, |snapshot| {
        for (skill_name, owner_id) in owners {
            if let Some(entry) = snapshot.skills.iter_mut().find(|s| &s.name == skill_name) {
                clear_update_flag(entry, Some(owner_id));
            }
        }
    })
}

/// What a successful `update_skill` of `deployment` clears: its own owner and
/// each other copy the same `dotagents install` reinstalled.
fn clear_after_update(
    app_data: &Path,
    refresh_state: &SkillRefreshState,
    home: &Path,
    snapshot: &skill_refresh::SkillSnapshot,
    skill_name: &str,
    deployment: &super::skill_dto::Deployment,
) -> Result<Option<skill_refresh::SkillSnapshot>, String> {
    let mut owners = reinstalled_dotagents_owners(app_data, home, snapshot, deployment);
    if let Some(owner_id) = &deployment.owner_id {
        owners.push((skill_name.to_string(), owner_id.clone()));
    }
    clear_outdated_owners(
        app_data,
        refresh_state,
        &owners,
        &skill_refresh::snapshot_owner_ids(&snapshot.skills),
    )
}

/// The other copies a dotagents Update reinstalled. `dotagents install`
/// refreshes every entry in the scope. A copy there with a pending update
/// whose `agents.lock` commit moved was fetched from the ref its check reads
/// (a wildcard member's ref, or the default branch for a named entry without
/// one), so it is current like the updated copy. A named entry with its own
/// `ref` is checked against the default branch, so a move on its ref says
/// nothing. Returns `(skill name, owner id)` pairs.
fn reinstalled_dotagents_owners(
    app_data: &Path,
    home: &Path,
    snapshot: &skill_refresh::SkillSnapshot,
    updated: &super::skill_dto::Deployment,
) -> Vec<(String, String)> {
    use super::skill_ownership::LifecycleOwnerKind;
    let is_dotagents = |deployment: &super::skill_dto::Deployment| {
        matches!(
            deployment.owner_kind,
            LifecycleOwnerKind::Dotagents | LifecycleOwnerKind::WildcardDotagents
        )
    };
    if !is_dotagents(updated) {
        return Vec::new();
    }
    let project_paths: Vec<PathBuf> = snapshot.projects.iter().map(Into::into).collect();
    let ledgers = super::skill_ownership::load_ownership_ledgers(home, &project_paths);
    let Some(ledger) = skill_lifecycle::ledger_matching_deployment(&ledgers, updated) else {
        return Vec::new();
    };
    let store = skill_update_check::read_update_check_store(app_data);
    let mut reinstalled = std::collections::BTreeSet::new();
    for skill in &snapshot.skills {
        for deployment in skill.deployments.iter().filter(|d| is_dotagents(d)) {
            let Some(owner_id) = deployment.owner_id.as_ref() else {
                continue;
            };
            let same_scope = skill_lifecycle::ledger_matching_deployment(&ledgers, deployment)
                .is_some_and(|found| std::ptr::eq(found, ledger));
            let Some(saved) = store.owners.get(owner_id) else {
                continue;
            };
            let locked = ledger
                .dotagents
                .iter()
                .find(|entry| entry.name == skill.name)
                .filter(|entry| !entry.has_manifest_row || entry.declared_ref.is_none())
                .and_then(|entry| entry.installed_commit.as_ref());
            if same_scope
                && Some(owner_id) != updated.owner_id.as_ref()
                && skill_update_check::has_update(saved)
                && locked.is_some_and(|locked| saved.installed_commit.as_ref() != Some(locked))
            {
                reinstalled.insert((skill.name.clone(), owner_id.clone()));
            }
        }
    }
    reinstalled.into_iter().collect()
}

/// Runs `clear_outdated_state` for one owner and, when it produced a fresh
/// snapshot, emits it - the `AppHandle`-holding half production commands use;
/// tests call `clear_outdated_state` directly instead.
fn clear_outdated_state_and_emit(
    app: &tauri::AppHandle,
    refresh_state: &SkillRefreshState,
    skill_name: &str,
    owner_id: Option<&str>,
    current_owner_ids: &[String],
) {
    let app_data = match app.path().app_data_dir() {
        Ok(app_data) => app_data,
        Err(e) => {
            eprintln!("[update] could not resolve app data dir: {e}");
            return;
        }
    };
    emit_cleared_snapshot(
        app,
        clear_outdated_state(
            &app_data,
            refresh_state,
            skill_name,
            owner_id,
            current_owner_ids,
        ),
    );
}

fn emit_cleared_snapshot(
    app: &tauri::AppHandle,
    cleared: Result<Option<skill_refresh::SkillSnapshot>, String>,
) {
    match cleared {
        Ok(Some(built)) => {
            if let Err(e) = tauri::Emitter::emit(app, skill_refresh::SNAPSHOT_EVENT, &built) {
                eprintln!("[update] snapshot emit failed: {e}");
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("[update] outdated-state patch failed: {e}"),
    }
}

/// Thin adapter over `skill_studio_core::ops::update`: resolves the target
/// deployment, then hands its `Dotagents`/`SkillsSh` write to the core op
/// (Lease, journal row with a backup and inverse, `npx` through the
/// spawner port) - the same function the CLI's `update` subcommand and the
/// MCP server's `update` tool call. Old path deleted: `update_skill` no
/// longer shells out to `npx` itself, and `skill_lifecycle.rs`'s
/// `skills_sh_update_args`/`dotagents_update_args` argv builders are gone -
/// `ops_update::update_cli_args_and_cwd` owns that argv now.
///
/// `approved_folders` are the folders the caller's `skill_local_edits` check
/// reported, sent on as the request's `expected_folders`: the core refuses
/// with `stale_proposal`, writing nothing, when a folder this update
/// replaces is not among them or changed since.
#[tauri::command]
pub async fn update_skill(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    approved_folders: Vec<skill_studio_core::dto::ExpectedFolder>,
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(&timing_app, trace, "update_skill", move || {
        let refresh_state = app.state::<SkillRefreshState>();
        let snapshot = rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
        let (skill, deployment) =
            resolve_lifecycle_target(&snapshot, &target, "Update").map_err(|message| {
                crate::timing_log::CommandError::with_code(
                    skill_studio_core::error::ErrorCode::AmbiguousTarget,
                    message,
                )
            })?;
        let app_data = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("."));
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = skill_studio_core::ports::OpContext::uncancellable(
            skill_studio_core::identity::CorrelationId(ulid::Ulid::generate().to_string()),
        );
        if deployment.owner_kind == super::skill_ownership::LifecycleOwnerKind::Copy {
            super::skill_split_update::check_split_deployment(
                &deployment.scope,
                deployment.destination,
            )
            .map_err(|message| {
                crate::timing_log::CommandError::with_code(
                    skill_studio_core::error::ErrorCode::Unsupported,
                    message,
                )
            })?;
            return update_split_copies_command(
                &app,
                &refresh_state,
                &snapshot,
                &rt,
                &ctx,
                &skill,
                &deployment,
            );
        }
        let mut req =
            build_update_request(&app_data, &snapshot, &skill, &deployment).map_err(|error| {
                crate::timing_log::CommandError::with_code(error.code, error.message)
            })?;
        req.expected_folders = Some(approved_folders);
        let result = skill_studio_core::ops::update(&rt, &ctx, &req);
        let outcome = super::core_runtime::finish_core_command(
            skill_studio_core::ops::Operation::Update,
            &rt,
            &ctx,
            result,
        )?;

        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        emit_cleared_snapshot(
            &app,
            clear_after_update(
                &app_data,
                &refresh_state,
                &home,
                &snapshot,
                &skill.name,
                &deployment,
            ),
        );
        Ok(serde_json::to_value(outcome).map_err(|e| e.to_string())?)
    })
    .await
}

/// `update_skill` for a skill that was split into per-agent copies: one
/// fetch, every live copy written (see `skill_split_update`). The outdated
/// badge clears only when no copy was left behind, so a refused copy keeps
/// offering the update.
fn update_split_copies_command(
    app: &tauri::AppHandle,
    refresh_state: &SkillRefreshState,
    snapshot: &skill_refresh::SkillSnapshot,
    rt: &skill_studio_core::ports::Runtime,
    ctx: &skill_studio_core::ports::OpContext,
    skill: &InstalledSkill,
    deployment: &super::skill_dto::Deployment,
) -> Result<serde_json::Value, crate::timing_log::CommandError> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    let (fetch, lookup) = super::skill_install::resolve_fetch_and_lookup(app)?;
    let gh_bin = super::github_lookup::resolve_gh_binary()
        .ok_or("Install the GitHub CLI (gh) to update split copies.")?;
    let outcome = super::skill_split_update::update_split_skill(
        rt,
        ctx,
        &home,
        &skill.name,
        fetch.as_ref(),
        lookup.as_ref(),
        &super::github_lookup::GhTreeLookup { gh_bin },
    )?;
    let result = super::skill_split_update::split_update_result(&skill.name, &outcome);
    if result.is_ok() {
        clear_outdated_state_and_emit(
            app,
            refresh_state,
            &skill.name,
            deployment.owner_id.as_deref(),
            &skill_refresh::snapshot_owner_ids(&snapshot.skills),
        );
    }
    result?;
    Ok(serde_json::json!({ "updated": outcome.updated }))
}

/// The sync body a `spawn_blocking` closure runs for one update-all batch:
/// build the `Runtime`, then run every request through
/// `ops::update_all_unbounded`: a person asked for the whole set.
/// `update_all_skills` calls it inside the `spawn_blocking` closure
/// `time_command_blocking` provides; tests call it with a bare `Runtime`
/// fixture, since they have no `AppHandle`.
fn run_update_all_sync(
    requests: &[skill_studio_core::dto::UpdateRequest],
    build_runtime: impl FnOnce() -> Result<skill_studio_core::ports::Runtime, String>,
    cancel: std::sync::Arc<dyn skill_studio_core::ports::CancelToken>,
    mut on_outcome: impl FnMut(
        &skill_studio_core::identity::SkillName,
        &Result<skill_studio_core::dto::UpdateOutcome, skill_studio_core::error::CoreError>,
    ),
) -> Result<skill_studio_core::dto::UpdateAllOutcome, String> {
    let rt = build_runtime()?;
    let ctx = skill_studio_core::ports::OpContext::with_cancel(
        skill_studio_core::identity::CorrelationId(ulid::Ulid::generate().to_string()),
        cancel,
    );
    skill_studio_core::ops::update_all_unbounded(&rt, &ctx, requests, &mut on_outcome)
        .map_err(|err| err.text())
}

/// Which owners a batch's succeeded items should clear (N1: the review
/// round 1 fix) - a failed item (`item.outcome` is `None`) keeps its badge
/// on so the row still reads as outdated, so this drops it rather than
/// clearing it alongside the succeeded ones. Split out of `update_all_skills`
/// so a test can drive the filter without a real `tauri::AppHandle`.
///
/// Takes `owners` as a `Vec<(name, owner, deployment_path)>` and matches
/// each succeeded item to its owner by `deployment_path` (B1, review round
/// 3) rather than by request-order index: `dto.rs` documents
/// `UpdateAllOutcome.items` as "in the order each one finished (not the
/// order requested)", so zipping by index clears the wrong owner's badge
/// the moment `update_all` stops finishing requests strictly in order.
/// Matching by name alone doesn't work either - `skillUpdateOwnerTargets`
/// sends one target per outdated owner, so a skill outdated for two owners
/// produces two requests sharing one name - but each owner's deployment
/// lives at its own path, so the path is unique per request even when the
/// name is not.
fn owners_to_clear(
    outcome: &skill_studio_core::dto::UpdateAllOutcome,
    owners: &[(String, Option<String>, PathBuf)],
) -> Vec<(String, Option<String>)> {
    let by_path: std::collections::HashMap<&Path, (&str, Option<&str>)> = owners
        .iter()
        .map(|(name, owner, path)| (path.as_path(), (name.as_str(), owner.as_deref())))
        .collect();
    outcome
        .items
        .iter()
        .filter_map(|item| item.outcome.as_ref())
        .filter_map(|update_outcome| by_path.get(update_outcome.deployment_path.as_path()))
        .map(|(name, owner)| ((*name).to_string(), owner.map(str::to_string)))
        .collect()
}

/// Event name "Update all" reports each finished target on.
pub const UPDATE_ALL_PROGRESS_EVENT: &str = "skills://update-all-progress";

/// One finished target of an "Update all" batch, succeeded or failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAllProgress {
    pub done: usize,
    pub total: usize,
    pub skill_name: String,
}

/// A target the update path refused before it could run.
struct UnresolvedUpdateTarget {
    target_path: Option<String>,
    skill: skill_studio_core::identity::SkillName,
    error: Box<skill_studio_core::ErrorEntry>,
}

/// One target resolved to its request plus the row `owners_to_clear` needs.
type ResolvedUpdateTarget = (
    skill_studio_core::dto::UpdateRequest,
    (String, Option<String>, PathBuf),
);

/// A batch's outcome plus the owner rows `owners_to_clear` matches against.
type UpdateAllBatchResult = (
    skill_studio_core::dto::UpdateAllOutcome,
    Vec<(String, Option<String>, PathBuf)>,
);

/// The per-target loop of "Update all". A target that fails to resolve
/// becomes one failed item in the returned outcome, so one refused target
/// never aborts the batch; every resolvable target still goes through
/// `run`. `on_progress` sees each refused target first, then each finished
/// one, with `done` counting both. Split out of `update_all_skills` so a
/// test can drive it without a `tauri::AppHandle`.
fn run_update_all_batch(
    targets: &[LifecycleTarget],
    mut resolve: impl FnMut(&LifecycleTarget) -> Result<ResolvedUpdateTarget, UnresolvedUpdateTarget>,
    run: impl FnOnce(
        &[skill_studio_core::dto::UpdateRequest],
        &mut dyn FnMut(&str),
    ) -> Result<skill_studio_core::dto::UpdateAllOutcome, String>,
    mut on_progress: impl FnMut(UpdateAllProgress),
) -> Result<UpdateAllBatchResult, String> {
    let total = targets.len();
    let mut requests = Vec::with_capacity(total);
    let mut owners = Vec::with_capacity(total);
    let mut refused_items = Vec::new();
    let mut refused_errors = std::collections::BTreeMap::new();
    for target in targets {
        match resolve(target) {
            Ok((request, owner)) => {
                requests.push(request);
                owners.push(owner);
            }
            Err(UnresolvedUpdateTarget {
                skill,
                error,
                target_path,
            }) => {
                on_progress(UpdateAllProgress {
                    done: refused_items.len() + 1,
                    total,
                    skill_name: skill.0.clone(),
                });
                refused_errors.insert(skill.0.clone(), error.message.clone());
                refused_items.push(skill_studio_core::dto::UpdateAllItem {
                    error: Some(*error),
                    target_path,
                    skill,
                    outcome: None,
                });
            }
        }
    }

    let already_done = refused_items.len();
    let mut finished = 0;
    let mut outcome = if requests.is_empty() {
        skill_studio_core::dto::UpdateAllOutcome {
            items: Vec::new(),
            errors: std::collections::BTreeMap::new(),
            not_run: Vec::new(),
        }
    } else {
        run(&requests, &mut |skill_name| {
            finished += 1;
            on_progress(UpdateAllProgress {
                done: already_done + finished,
                total,
                skill_name: skill_name.to_string(),
            });
        })?
    };
    outcome.items.splice(0..0, refused_items);
    for (skill, message) in refused_errors {
        outcome.errors.entry(skill).or_insert(message);
    }
    Ok((outcome, owners))
}

/// Match a preflight refusal to its copy while the snapshot that refused it is still available.
fn unresolved_update_target(
    snapshot: &skill_refresh::SkillSnapshot,
    target: &LifecycleTarget,
    error: skill_studio_core::ErrorEntry,
) -> UnresolvedUpdateTarget {
    let copy = snapshot.skills.iter().find_map(|skill| {
        let deployment = match (&target.deployment_id, &target.owner_id) {
            (Some(id), None) => skill.deployments.iter().find(|d| &d.id == id),
            (None, Some(owner)) => skill_lifecycle::owner_adapter_deployment(
                skill
                    .deployments
                    .iter()
                    .filter(|d| d.owner_id.as_ref() == Some(owner)),
            ),
            _ => None,
        }?;
        Some((skill, deployment))
    });
    let (skill, target_path) = if let Some((skill, deployment)) = copy {
        (skill.name.clone(), Some(deployment.path.clone()))
    } else {
        let name = target
            .owner_id
            .as_deref()
            .and_then(super::skill_ownership::parse_owner_id)
            .map(|owner| owner.name)
            .or_else(|| target.deployment_id.clone())
            .or_else(|| target.owner_id.clone())
            .unwrap_or_else(|| "unknown".to_string());
        (name, None)
    };
    UnresolvedUpdateTarget {
        skill: skill_studio_core::identity::SkillName(skill),
        target_path,
        error: Box::new(error),
    }
}

/// Whether the running "Update all" batch should stop before its next skill.
#[derive(Default)]
struct UpdateAllCancelFlag(std::sync::atomic::AtomicBool);

impl skill_studio_core::ports::CancelToken for UpdateAllCancelFlag {
    fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Cancel flags by batch id. The UI names a batch before it starts, so a
/// Cancel that arrives first creates the flag already set, and a second batch
/// never touches another batch's flag.
#[derive(Default)]
pub struct UpdateAllCancelState(
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<UpdateAllCancelFlag>>>,
);

impl UpdateAllCancelState {
    fn flag(&self, batch_id: &str) -> std::sync::Arc<UpdateAllCancelFlag> {
        let mut flags = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        flags.entry(batch_id.to_string()).or_default().clone()
    }

    fn cancel(&self, batch_id: &str) {
        self.flag(batch_id)
            .0
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn forget(&self, batch_id: &str) {
        let mut flags = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        flags.remove(batch_id);
    }
}

/// Drops a finished batch's flag on every exit path of `update_all_skills`.
struct ForgetBatch<'a>(&'a UpdateAllCancelState, String);

impl Drop for ForgetBatch<'_> {
    fn drop(&mut self) {
        self.0.forget(&self.1);
    }
}

/// Asks the "Update all" batch `batch_id` to stop after the skill it is on. The
/// skill in progress finishes; no later skill starts. It works before the
/// batch has started.
#[tauri::command(async)]
#[allow(clippy::needless_pass_by_value)] // Tauri's command extractor requires an owned `State<T>`.
pub fn cancel_update_all(batch_id: String, state: tauri::State<UpdateAllCancelState>) {
    state.cancel(&batch_id);
}

/// "Update all": resolves every target, then runs `ops::update_all` over the
/// resolvable ones via `run_update_all_sync` in the one `spawn_blocking`
/// task `time_command_blocking` wraps the whole body in (N2: the review
/// round 1 fix - resolving targets reads ledgers off disk, which no longer
/// runs untimed on the Tokio worker) - each skill gets its own
/// journal row (`ops::update_all`'s own per-request loop), except a dotagents
/// skill an earlier install in the same scope covered, which shares that
/// install's row. No part of resolving targets, reading ledgers, or writing
/// skills touches the UI task. A refused target is one failed item, not a failed call
/// (`run_update_all_batch`). Each finished target emits
/// `UPDATE_ALL_PROGRESS_EVENT`. Only a succeeded item's owner has its badge
/// cleared (N1, via `owners_to_clear`); a failed item's badge stays on so
/// the row still reads as outdated. `approved_folders` as for
/// [`update_skill`], for every target: a target with a folder outside them
/// is one failed item.
#[tauri::command]
pub async fn update_all_skills(
    trace: crate::timing_log::IpcTrace,
    targets: Vec<LifecycleTarget>,
    approved_folders: Vec<skill_studio_core::dto::ExpectedFolder>,
    batch_id: Option<String>,
    app: tauri::AppHandle,
) -> Result<skill_studio_core::dto::UpdateAllOutcome, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "update_all_skills", move || {
        let refresh_state = app.state::<SkillRefreshState>();
        let cancel_state = app.state::<UpdateAllCancelState>();
        // A caller with no id (the list's bulk Update) cannot be cancelled.
        let (cancel, _forget) = match batch_id {
            Some(id) => (cancel_state.flag(&id), Some(ForgetBatch(&cancel_state, id))),
            None => (std::sync::Arc::default(), None),
        };
        let snapshot = rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
        let app_data = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("."));

        let (outcome, owners) = run_update_all_batch(
            &targets,
            |target| {
                let unresolved = |error| unresolved_update_target(&snapshot, target, error);
                let (skill, deployment) =
                    skill_lifecycle::resolve_lifecycle_target_checked(&snapshot, target, "Update")
                        .map_err(unresolved)?;
                let mut request = build_update_request(&app_data, &snapshot, &skill, &deployment)
                    .map_err(unresolved)?;
                request.expected_folders = Some(approved_folders.clone());
                Ok((
                    request,
                    (
                        skill.name.clone(),
                        deployment.owner_id.clone(),
                        PathBuf::from(&deployment.path),
                    ),
                ))
            },
            |requests, on_finished| {
                run_update_all_sync(
                    requests,
                    super::core_runtime::build_runtime_write,
                    cancel.clone(),
                    |skill, _| on_finished(&skill.0),
                )
            },
            |progress| {
                let _ = app.emit(UPDATE_ALL_PROGRESS_EVENT, progress);
            },
        )?;

        let current_owner_ids = skill_refresh::snapshot_owner_ids(&snapshot.skills);
        for (skill_name, owner_id) in owners_to_clear(&outcome, &owners) {
            clear_outdated_state_and_emit(
                &app,
                &refresh_state,
                &skill_name,
                owner_id.as_deref(),
                &current_owner_ids,
            );
        }
        Ok(outcome)
    })
    .await
}

/// Runs one Claude-Code-only plugin lifecycle action: checks `harness`,
/// holds the write lease for the CLI call, then requests a snapshot rebuild.
/// Shared by [`set_plugin_enabled`], [`update_plugin`] and
/// [`uninstall_plugin`], which differ only in which `claude plugin`
/// subcommand `action` runs.
fn run_plugin_lifecycle_action<T>(
    harness: &str,
    app: &tauri::AppHandle,
    home: &Path,
    action: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    super::skill_plugin_lifecycle::require_claude_code_harness(harness)?;
    let write_lease = super::write_lease::WriteLease::default();
    let _guard = write_lease.try_acquire(home)?;
    let result = action()?;
    skill_refresh::request_snapshot_rebuild(app);
    Ok(result)
}

/// Disable or re-enable one Claude Code plugin (`claude plugin
/// disable|enable <plugin_id> -s user`). Applies to every skill the plugin
/// ships - Claude Code tracks `enabledPlugins` per plugin, not per skill.
#[tauri::command]
pub async fn set_plugin_enabled(
    trace: crate::timing_log::IpcTrace,
    plugin_id: String,
    harness: String,
    enabled: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "set_plugin_enabled", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        run_plugin_lifecycle_action(&harness, &app, &home, || {
            super::skill_plugin_lifecycle::set_plugin_enabled_with(
                &RealCommandRunner::new(),
                &plugin_id,
                enabled,
            )
        })
    })
    .await
}

/// Update one install of a Claude Code plugin (`claude plugin update
/// <plugin_id> -s <scope>`). `scope` and `project_path` are the install's own,
/// as the snapshot's plugin update owner reports them, and must match an
/// entry of `installed_plugins.json`. Returns the CLI's `updateOutcome`
/// (`updated`, `up_to_date`, `skipped`, ...) with its message. When
/// the plugin is now current, its versions are re-checked in the background,
/// so the badge reflects the new install even when an unpinned ref moved
/// meanwhile. Claude Code applies the update to new sessions only.
#[tauri::command]
pub async fn update_plugin(
    trace: crate::timing_log::IpcTrace,
    plugin_id: String,
    harness: String,
    scope: String,
    project_path: Option<String>,
    skip_marketplace_refresh: Option<bool>,
    app: tauri::AppHandle,
) -> Result<super::skill_plugin_lifecycle::PluginUpdateResult, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "update_plugin", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let result = run_plugin_lifecycle_action(&harness, &app, &home, || {
            super::skill_plugin_update::require_plugin_install(
                &home,
                &plugin_id,
                &scope,
                project_path.as_deref(),
            )?;
            let update = if skip_marketplace_refresh.unwrap_or(false) {
                super::skill_plugin_lifecycle::update_plugin_without_refresh_with
            } else {
                super::skill_plugin_lifecycle::update_plugin_with
            };
            update(
                &RealCommandRunner::new(),
                &plugin_id,
                &scope,
                project_path.as_deref().map(Path::new),
            )
        })?;
        // An up-to-date result can still follow a stale cached version, whose
        // badge would otherwise outlive the click until the next background check.
        if matches!(result.outcome.as_str(), "updated" | "up_to_date") {
            spawn_plugin_version_recheck(app, home, plugin_id);
        }
        Ok(result)
    })
    .await
}

/// Re-runs one plugin's version lookups on its own thread after an update,
/// then asks for a snapshot rebuild, so the badge reflects the new install
/// without the update waiting for GitHub. Waits for a refresh that already
/// runs. Skipped without `gh` or a writable data folder; lookups still running
/// after the deadline fail, and the next background check catches up.
fn spawn_plugin_version_recheck(app: tauri::AppHandle, home: PathBuf, plugin_id: String) {
    std::thread::spawn(move || {
        let Ok(app_data) = app.path().app_data_dir() else {
            return;
        };
        if !crate::skills::data_folder_status::data_folder_writable(&app) {
            return;
        }
        if let Some(gh_bin) = super::github_lookup::resolve_gh_binary() {
            super::skill_plugin_update::refresh_plugin_versions(
                &home,
                &skill_refresh::effective_project_paths(&home).unwrap_or_default(),
                &app_data,
                &gh_bin,
                std::time::Duration::from_secs(20),
                Some(&plugin_id),
            );
            skill_refresh::request_snapshot_rebuild(&app);
        }
    });
}

/// Uninstall one Claude Code plugin (`claude plugin uninstall <plugin_id>
/// -s user -y`). Removes the `enabledPlugins` entry; Claude Code sweeps the
/// cache directory later.
#[tauri::command]
pub async fn uninstall_plugin(
    trace: crate::timing_log::IpcTrace,
    plugin_id: String,
    harness: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "uninstall_plugin", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        run_plugin_lifecycle_action(&harness, &app, &home, || {
            super::skill_plugin_lifecycle::uninstall_plugin_with(
                &RealCommandRunner::new(),
                &plugin_id,
            )
        })
    })
    .await
}
