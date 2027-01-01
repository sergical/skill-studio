// ============================================================================
// Skills Module - skill_split
// "Split" replaces a Universal skill folder with one real copy per chosen
// harness. Thin adapters over `skill_studio_core::ops::split` (the same op
// the CLI `split` command and the MCP `split` tool call) and over
// `ops_split::split_target_root`, which the dialog uses to show the folders
// a split will write before the user confirms.
// ============================================================================

use std::path::PathBuf;

use skill_studio_core::dto::{
    AgentOffCheck, AgentOffOutcome, AgentOffRequest, AgentOnOutcome, SplitCopy, SplitOutcome,
    SplitRequest,
};
use skill_studio_core::identity::{AgentId, CorrelationId, DeploymentId, ProjectRef, RootScope};
use skill_studio_core::ops::{self, Operation};
use skill_studio_core::ports::OpContext;

use super::skill_dto::LifecycleTarget;
use super::skill_park::{emit_snapshot_for_names, skill_names_for_deployments};
use crate::timing_log::CommandError;
use skill_studio_core::ErrorCode;

fn parse_harnesses(harnesses: &[String]) -> Result<Vec<AgentId>, CommandError> {
    harnesses
        .iter()
        .map(|raw| AgentId::parse_harness(raw).map_err(CommandError::from))
        .collect()
}

#[tauri::command]
pub async fn split_skill(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    harnesses: Vec<String>,
    app: tauri::AppHandle,
) -> Result<SplitOutcome, String> {
    let state_app = app.clone();
    crate::timing_log::time_core_command_blocking(&app, trace, "split_skill", move || {
        let raw = target.deployment_id.as_deref().ok_or_else(|| {
            CommandError::with_code(ErrorCode::InvalidRequest, "Split requires a copy id")
        })?;
        let deployment_id = DeploymentId::parse(raw)?;
        let harnesses = parse_harnesses(&harnesses)?;
        let names = skill_names_for_deployments([&deployment_id]);
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = ops::split(
            &rt,
            &ctx,
            &SplitRequest {
                deployment_id,
                harnesses,
            },
        );
        let outcome =
            super::core_runtime::finish_core_command(Operation::Split, &rt, &ctx, result)?;
        emit_snapshot_for_names(&state_app, "split_skill", names);
        Ok(outcome)
    })
    .await
}

/// The folders `split_skill` would write for `harnesses`, in order. Reads
/// nothing on disk: it resolves the same paths the op itself uses, so the
/// dialog shows `CODEX_HOME` and the `OpenCode` config root as they are.
#[tauri::command]
pub async fn split_skill_targets(
    trace: crate::timing_log::IpcTrace,
    skill_name: String,
    project_path: Option<String>,
    harnesses: Vec<String>,
    app: tauri::AppHandle,
) -> Result<Vec<SplitCopy>, String> {
    crate::timing_log::time_core_command_blocking(&app, trace, "split_skill_targets", move || {
        let harnesses = parse_harnesses(&harnesses)?;
        let rt = super::core_runtime::build_runtime_write()?;
        let scope = match project_path {
            Some(path) => RootScope::Project(ProjectRef(PathBuf::from(path))),
            None => RootScope::Global,
        };
        harnesses
            .into_iter()
            .map(|harness| {
                let root = skill_studio_core::ops_split::split_target_root(&rt, &scope, &harness)
                    .ok_or_else(|| {
                    CommandError::with_code(
                        ErrorCode::Unsupported,
                        format!("Split cannot write a copy for {}", harness.as_str()),
                    )
                })?;
                Ok(SplitCopy {
                    harness,
                    path: root.join(&skill_name),
                })
            })
            .collect()
    })
    .await
}

fn agent_off_request(
    target: &LifecycleTarget,
    agent: &str,
    project_path: Option<PathBuf>,
) -> Result<AgentOffRequest, CommandError> {
    let raw = target.deployment_id.as_deref().ok_or_else(|| {
        CommandError::with_code(
            ErrorCode::InvalidRequest,
            "Turn off for one agent requires a copy id",
        )
    })?;
    Ok(AgentOffRequest {
        project_path,
        deployment_id: DeploymentId::parse(raw)?,
        agent: AgentId::parse_harness(agent)?,
    })
}

/// Turn the skill off in `agent`'s own settings, or park the one copy it reads
/// when that copy is in its own folder and its app ignores the setting. One
/// undo.
#[tauri::command]
pub async fn turn_off_for_agent(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    agent: String,
    project_path: Option<PathBuf>,
    app: tauri::AppHandle,
) -> Result<AgentOffOutcome, String> {
    let state_app = app.clone();
    crate::timing_log::time_core_command_blocking(&app, trace, "turn_off_for_agent", move || {
        let request = agent_off_request(&target, &agent, project_path)?;
        let names = skill_names_for_deployments([&request.deployment_id]);
        let rt = request.project_path.as_deref().map_or_else(
            super::core_runtime::build_runtime_write,
            super::core_runtime::build_runtime_write_in_project,
        )?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = skill_studio_core::ops_agent_off::turn_off_for_agent(&rt, &ctx, &request);
        let outcome = super::core_runtime::finish_core_command(
            Operation::TurnOffForAgent,
            &rt,
            &ctx,
            result,
        )?;
        emit_snapshot_for_names(&state_app, "turn_off_for_agent", names);
        Ok(outcome)
    })
    .await
}

/// Take out the line in `agent`'s settings that turned the skill off.
#[tauri::command]
pub async fn turn_on_for_agent(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    agent: String,
    project_path: Option<PathBuf>,
    app: tauri::AppHandle,
) -> Result<AgentOnOutcome, String> {
    let state_app = app.clone();
    crate::timing_log::time_core_command_blocking(&app, trace, "turn_on_for_agent", move || {
        let request = agent_off_request(&target, &agent, project_path)?;
        let names = skill_names_for_deployments([&request.deployment_id]);
        let rt = request.project_path.as_deref().map_or_else(
            super::core_runtime::build_runtime_write,
            super::core_runtime::build_runtime_write_in_project,
        )?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = skill_studio_core::ops_agent_off::turn_on_for_agent(&rt, &ctx, &request);
        let outcome =
            super::core_runtime::finish_core_command(Operation::TurnOnForAgent, &rt, &ctx, result)?;
        emit_snapshot_for_names(&state_app, "turn_on_for_agent", names);
        Ok(outcome)
    })
    .await
}

/// What the confirm shows before `turn_off_for_agent`: the reason it would
/// refuse, and the git warning. Writes nothing.
#[tauri::command]
pub async fn turn_off_check(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    agent: String,
    project_path: Option<PathBuf>,
    turn_on: Option<bool>,
    app: tauri::AppHandle,
) -> Result<AgentOffCheck, String> {
    crate::timing_log::time_core_command_blocking(&app, trace, "turn_off_check", move || {
        let request = agent_off_request(&target, &agent, project_path)?;
        let rt = request.project_path.as_deref().map_or_else(
            super::core_runtime::build_runtime_write,
            super::core_runtime::build_runtime_write_in_project,
        )?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        skill_studio_core::ops_agent_off::switch_check(
            &rt,
            &ctx,
            &request,
            !turn_on.unwrap_or(false),
        )
        .map_err(CommandError::from)
    })
    .await
}
