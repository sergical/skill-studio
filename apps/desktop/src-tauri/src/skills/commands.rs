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

    use super::*;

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
/// matching ownership ledger entry. The core says which entry's pin an update
/// moves (`DotagentsSkill::update_moves_pin`); the commit it moves to is the
/// newest one the app's update check found. Takes a bare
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
            // The core's one rule: only a row's own commit pin moves.
            let ref_pin = if entry.update_moves_pin() {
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
