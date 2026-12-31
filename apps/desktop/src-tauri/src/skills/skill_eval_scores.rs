// ============================================================================
// Skills Module - skill_eval_scores
// The scores `skill-studio eval --save` kept for one skill. Reads only.
// ============================================================================

use std::path::PathBuf;

use skill_studio_core::skill_evals::{latest, EvalScore};
use skill_studio_host::RealFs;

#[tauri::command]
pub async fn skill_eval_scores(
    trace: crate::timing_log::IpcTrace,
    name: String,
    path: PathBuf,
    app: tauri::AppHandle,
) -> Result<Vec<EvalScore>, String> {
    crate::timing_log::time_core_command_blocking(&app, trace, "skill_eval_scores", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        latest(&RealFs::new(), &home, &name, [path.as_path()])
            .map_err(|_| "Couldn’t read the saved eval scores.".into())
    })
    .await
}
