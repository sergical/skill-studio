// ============================================================================
// Skills Module - skill_usage_compare
// A thin adapter over the `usage` compare read the CLI and MCP share: how
// each agent uses each skill, and what to do about it.
// ============================================================================

use std::path::Path;

use skill_studio_core::agent::usage::{UsageAnswer, UsageRequest};
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::Operation;
use skill_studio_core::ports::{Clock, OpContext};
use skill_studio_core::timing::{step, StepTiming};
use skill_studio_host::{LoginShellToolLookup, SystemClock};
use tauri::Manager;

use crate::timing_log::CommandError;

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
    crate::timing_log::time_core_command_with_steps(
        &app,
        trace,
        "skill_usage_compare",
        move |waits| {
            let mut steps = waits;
            let answer = compare_with_steps(cache.as_deref(), &mut steps);
            (answer, steps)
        },
    )
    .await
}

fn compare_with_steps(
    cache: Option<&Path>,
    steps: &mut Vec<StepTiming>,
) -> Result<UsageAnswer, CommandError> {
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    // The projects the skill list shows, so every skill in it gets advice.
    let projects = super::skill_refresh::effective_project_paths(&home)?;
    steps.push(step(&clock, "projects_lookup", started));
    // The first command after launch waits here for the login shell.
    let started = clock.monotonic();
    let search_dirs = LoginShellToolLookup::new().dirs().to_vec();
    steps.push(step(&clock, "login_shell_path", started));
    let started = clock.monotonic();
    let data_root = super::core_runtime::data_root();
    let rt = super::core_runtime::build_runtime_for_projects_at(
        &home,
        &data_root,
        search_dirs,
        &projects,
    )?;
    let rt = super::core_runtime::for_read_only_command(rt);
    steps.push(step(&clock, "runtime_build", started));
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let request = UsageRequest {
        compare: true,
        ..UsageRequest::default()
    };
    let result = skill_studio_host::agent_reads::usage_compare_answer(&rt, &ctx, &request, cache);
    steps.extend(ctx.take_steps());
    super::core_runtime::finish_core_command(Operation::SkillUsage, &rt, &ctx, result)
}
