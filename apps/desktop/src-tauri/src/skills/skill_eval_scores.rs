// ============================================================================
// Skills Module - skill_eval_scores
// The scores `skill-studio eval --save` kept for one skill. Reads only.
// ============================================================================

use std::path::Path;

use skill_studio_core::skill_evals::{latest, EvalScore};
use skill_studio_host::RealFs;
use tauri::Manager;

use super::skill_refresh::SkillRefreshState;

#[tauri::command]
pub async fn skill_eval_scores(
    trace: crate::timing_log::IpcTrace,
    name: String,
    path: String,
    app: tauri::AppHandle,
) -> Result<Vec<EvalScore>, String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "skill_eval_scores",
        move || {
            // Read only a folder that the last scan found for this skill.
            let is_copy = app
                .state::<SkillRefreshState>()
                .snapshot
                .read()
                .is_ok_and(|snapshot| {
                    snapshot.iter().flat_map(|s| &s.skills).any(|skill| {
                        skill.name == name && skill.deployments.iter().any(|copy| copy.path == path)
                    })
                });
            if !is_copy {
                return Err(format!("{path} is not a copy of {name}").into());
            }
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            latest(&RealFs::new(), &home, &name, [Path::new(&path)])
                .map_err(|_| "Couldn’t read the saved eval scores.".into())
        },
    )
    .await
}
