//! The Settings panel reads the same bounded catalog as the CLI.
use skill_studio_host::served_skills::{list, Catalog};

#[tauri::command]
pub async fn list_served_skills(
    app: tauri::AppHandle,
    trace: crate::timing_log::IpcTrace,
    url: String,
) -> Result<Catalog, String> {
    crate::timing_log::time_core_command_blocking(&app, trace, "list_served_skills", move || {
        list(&url).map_err(|error| {
            let message = serde_json::json!({ "code": error.code, "message": error.message });
            crate::timing_log::CommandError::with_code(error.code, message.to_string())
        })
    })
    .await
}
