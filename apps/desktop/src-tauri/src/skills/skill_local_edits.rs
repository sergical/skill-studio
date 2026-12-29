// ============================================================================
// Skills Module - skill_local_edits
// On-demand check behind the "Update will replace your edits" question. The
// core compares the folders with their source, as a pack update does
// (`ops::update_losses`): for dotagents also the other skills that one
// `dotagents install` rewrites, which asks each source once. Run per Update
// click, never during the scan, because it hashes every file in each folder.
//
// Every verdict also lists the folders the update replaces, with their tree
// hashes. Update takes that list back and the core refuses a folder that
// changed since, whatever its owner, so nothing is replaced that the user did
// not see.
// ============================================================================

use std::path::PathBuf;

use skill_studio_core::dto::{ExpectedFolder, UpdateRequest};
use skill_studio_core::pack_action::{UpdateLosses, EDITED};
use skill_studio_core::ports::{OpContext, Runtime};
use tauri::Manager;

use super::skill_dto::{LifecycleTarget, LocalEditsDto, UpdateLossDto};
use super::skill_lifecycle;
use super::skill_refresh::SkillRefreshState;

/// The verdict for a target that Update takes.
fn verdict(request: &UpdateRequest, losses: UpdateLosses) -> LocalEditsDto {
    let UpdateLosses { folders, reasons } = losses;
    LocalEditsDto {
        edited: !reasons.is_empty(),
        checked: true,
        other_loss: (!reasons.is_empty() && reasons != [EDITED]).then(|| UpdateLossDto {
            skill_name: request.skill.0.clone(),
            reason: reasons.join("; "),
        }),
        folders,
    }
}

/// The verdict for a target that Update refuses itself, with its own folder.
fn not_checked(rt: &Runtime, folder: Option<PathBuf>) -> LocalEditsDto {
    let hash = |path: PathBuf| {
        let fs = rt.ports.fs.as_ref();
        let tree_hash = skill_studio_core::tree_hash::tree_hash_ignoring_junk(fs, &path).ok()?;
        Some(ExpectedFolder { path, tree_hash })
    };
    LocalEditsDto {
        edited: false,
        checked: false,
        other_loss: None,
        folders: folder.and_then(hash).into_iter().collect(),
    }
}

/// One verdict per target, in the order sent. A target that no longer
/// resolves reads as not checked: Update itself reports that refusal. Fails
/// when the folders could not be compared at all.
#[tauri::command]
pub async fn skill_local_edits(
    trace: crate::timing_log::IpcTrace,
    targets: Vec<LifecycleTarget>,
    app: tauri::AppHandle,
) -> Result<Vec<LocalEditsDto>, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "skill_local_edits", move || {
        let refresh_state = app.state::<SkillRefreshState>();
        let snapshot = skill_lifecycle::rebuild_fresh_lifecycle_snapshot(&app, &refresh_state)?;
        let app_data = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("."));
        // Replacement planning needs the same project scope as Update.
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = OpContext::uncancellable(skill_studio_core::identity::CorrelationId(
            ulid::Ulid::generate().to_string(),
        ));
        // The request Update itself would send, or the verdict without one.
        let planned: Vec<Result<UpdateRequest, LocalEditsDto>> = targets
            .iter()
            .map(|target| {
                let (skill, deployment) =
                    skill_lifecycle::resolve_lifecycle_target(&snapshot, target, "Update")
                        .map_err(|e| {
                            eprintln!("[local-edits] target not resolved: {e}");
                            not_checked(&rt, None)
                        })?;
                super::commands::build_update_request(&app_data, &snapshot, &skill, &deployment)
                    .map_err(|_| not_checked(&rt, Some(deployment.path.into())))
            })
            .collect();
        let requests: Vec<UpdateRequest> = planned.iter().flatten().cloned().collect();
        let losses = if requests.is_empty() {
            Vec::new()
        } else {
            skill_studio_core::ops::update_losses(&rt, &ctx, &requests).map_err(|e| e.message)?
        };
        let mut verdicts = requests
            .iter()
            .zip(losses)
            .map(|(request, losses)| verdict(request, losses));
        // One verdict per request, so the list never runs out.
        Ok(planned
            .into_iter()
            .filter_map(|plan| plan.map_or_else(Some, |_| verdicts.next()))
            .collect())
    })
    .await
}
