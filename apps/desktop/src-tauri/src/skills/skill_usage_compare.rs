// ============================================================================
// Skills Module - skill_usage_compare
// A thin adapter over the `usage` compare read the CLI and MCP share: how
// each agent uses each skill, and what to do about it.
// ============================================================================

use skill_studio_core::agent::usage::{UsageAnswer, UsageRequest};
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::Operation;
use skill_studio_core::ports::OpContext;
use tauri::Manager;

/// Every skill in one answer: its slow part reads all skills' text anyway.
#[tauri::command]
pub async fn skill_usage_compare(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<UsageAnswer, String> {
    let cache = app
        .path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("skill-uses.json"));
    crate::timing_log::time_core_command_blocking(&app, trace, "skill_usage_compare", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        // The projects the skill list shows, so every skill in it gets advice.
        let projects = super::skill_refresh::effective_project_paths(&home)?;
        let rt = super::core_runtime::build_runtime_for_projects(&projects)?;
        let rt = super::core_runtime::for_read_only_command(rt);
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let request = UsageRequest {
            compare: true,
            ..UsageRequest::default()
        };
        let result = skill_studio_host::agent_reads::usage_compare_answer(
            &rt,
            &ctx,
            &request,
            cache.as_deref(),
        );
        super::core_runtime::finish_core_command(Operation::SkillUsage, &rt, &ctx, result)
    })
    .await
}
