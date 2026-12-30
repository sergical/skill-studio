// ============================================================================
// Skills Module - skill_park
// "Park" moves any real copy of a skill (the Universal folder, an agent's own
// folder, global or in a project) under `~/.agents/skills-parked/`, keyed by
// where it came from, and removes a per-skill Claude Code symlink pointing at
// it, if any; `unpark` returns it to that origin and reverses both. This is the desktop's first command wired onto
// `skill-studio-core`'s `ops` functions (see `core_runtime.rs`) rather than
// its own `std::fs` calls: `park_skill`/`unpark_skill` are thin adapters
// over `skill_studio_core::ops::park`/`ops::unpark`, the same functions the
// CLI's `park`/`unpark` subcommands and the MCP server's `park`/`unpark`
// tools call, so all three surfaces leave the same disk state.
// ============================================================================

use std::path::Path;

use skill_studio_core::dto::{
    DiscardOutcome, DiscardRequest, ParkCheck, ParkCheckRequest, ParkOutcome, ParkRequest,
    UnparkOutcome, UnparkRequest,
};
use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::identity::{CorrelationId, DeploymentId};
use skill_studio_core::ops::{self, Operation, Outcome};
use skill_studio_core::ports::{OpContext, Runtime};

use tauri::Manager;

use crate::timing_log::CommandError;

use super::skill_dto::{BulkTargetResult, LifecycleTarget};
use super::skill_refresh::{self, SkillRefreshState};

fn deployment_id_from_target(
    target: &LifecycleTarget,
    action: &str,
) -> Result<DeploymentId, CommandError> {
    let raw = target.deployment_id.as_deref().ok_or_else(|| {
        CommandError::with_code(
            ErrorCode::InvalidRequest,
            format!("{action} requires a copy id"),
        )
    })?;
    DeploymentId::parse(raw).map_err(CommandError::from)
}

/// The skill folder names `ids` were derived for, each once, in first-seen
/// order. An id that names no skill is skipped.
pub(super) fn skill_names_for_deployments<'a>(
    ids: impl IntoIterator<Item = &'a DeploymentId>,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in ids.into_iter().filter_map(DeploymentId::skill_name) {
        if !names.contains(&name.0) {
            names.push(name.0);
        }
    }
    names
}

/// Publishes the rows of the skills a lifecycle write just changed, so the
/// UI does not wait for the watcher's debounce. When the targeted rebuild
/// fails or no name can be derived, skills go dirty and the full rebuild
/// covers it.
pub(super) fn emit_snapshot_for_names(app: &tauri::AppHandle, command: &str, names: Vec<String>) {
    let refresh_state = app.state::<SkillRefreshState>();
    if names.is_empty() {
        refresh_state.mark_skills_dirty();
        return;
    }
    if let Err(error) =
        skill_refresh::reconcile_skill_names_and_emit(app, &refresh_state, names, &[])
    {
        eprintln!("[{command}] targeted snapshot reconciliation failed: {error}");
        refresh_state.mark_skills_dirty();
    }
}

/// Runs `ops::park` against a `Runtime` rooted at `home`/`data_root` given
/// directly, rather than the host's own home directory. `park_skill` below
/// (the real Tauri command) calls this with the host's paths; a test calls
/// it with a tempdir so it can compare the desktop's write against the
/// CLI's and MCP's for the same op, without a `tauri::AppHandle`.
pub fn park_with_runtime(
    home: &Path,
    data_root: &Path,
    deployment_id: DeploymentId,
) -> Result<ParkOutcome, String> {
    park_with_command_error(home, data_root, deployment_id).map_err(String::from)
}

fn park_with_command_error(
    home: &Path,
    data_root: &Path,
    deployment_id: DeploymentId,
) -> Result<ParkOutcome, CommandError> {
    let rt = super::core_runtime::build_runtime_write_at(home, data_root)?;
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::park(&rt, &ctx, &ParkRequest { deployment_id });
    super::core_runtime::finish_core_command(Operation::Park, &rt, &ctx, result)
}

#[tauri::command]
pub async fn park_skill(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<ParkOutcome, String> {
    let state_app = app.clone();
    crate::timing_log::time_core_command_blocking(&app, trace, "park_skill", move || {
        let deployment_id = deployment_id_from_target(&target, "Park")?;
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let names = skill_names_for_deployments([&deployment_id]);
        let outcome =
            park_with_command_error(&home, &super::core_runtime::data_root(), deployment_id)?;
        emit_snapshot_for_names(&state_app, "park_skill", names);
        Ok(outcome)
    })
    .await
}

/// What to know before parking or removing one copy: whether git tracks it.
/// Read-only; the confirm uses the answer to warn, and never blocks on it.
#[tauri::command]
pub async fn park_check(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<ParkCheck, String> {
    crate::timing_log::time_core_command_blocking(&app, trace, "park_check", move || {
        let deployment_id = deployment_id_from_target(&target, "Park check")?;
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        ops::park_check(&rt, &ctx, &ParkCheckRequest { deployment_id }).map_err(CommandError::from)
    })
    .await
}

/// Deletes one real copy, for the "parked copy left behind" fix: the parked
/// copy ("Keep live") or the live one ("Keep parked"). Activity holds the undo.
#[tauri::command]
pub async fn discard_skill_copy(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    keep: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<DiscardOutcome, String> {
    let state_app = app.clone();
    crate::timing_log::time_core_command_blocking(&app, trace, "discard_skill_copy", move || {
        let deployment_id = deployment_id_from_target(&target, "Delete copy")?;
        let keep_deployment_id = deployment_id_from_target(&keep, "Keep copy")?;
        let names = skill_names_for_deployments([&deployment_id]);
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = ops::discard(
            &rt,
            &ctx,
            &DiscardRequest {
                deployment_id,
                keep_deployment_id,
            },
        );
        let outcome =
            super::core_runtime::finish_core_command(Operation::Remove, &rt, &ctx, result)?;
        emit_snapshot_for_names(&state_app, "discard_skill_copy", names);
        Ok(outcome)
    })
    .await
}

/// Stops dotagents from installing a parked skill again, for the "still in
/// dotagents" fix: runs `dotagents remove -y` and keeps the parked copy.
#[tauri::command]
pub async fn unlist_parked_dotagents(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let state_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &app,
        trace,
        "unlist_parked_dotagents",
        move || {
            let deployment_id = deployment_id_from_target(&target, "Stop dotagents installing it")?;
            let names = skill_names_for_deployments([&deployment_id]);
            let rt = super::core_runtime::build_runtime_write()?;
            let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
            let result = ops::unlist_parked_dotagents(&rt, &ctx, &deployment_id);
            super::core_runtime::finish_core_command(Operation::Remove, &rt, &ctx, result)?;
            emit_snapshot_for_names(&state_app, "unlist_parked_dotagents", names);
            Ok(())
        },
    )
    .await
}

#[tauri::command]
pub async fn unpark_skill(
    trace: crate::timing_log::IpcTrace,
    target: LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<UnparkOutcome, String> {
    let state_app = app.clone();
    crate::timing_log::time_core_command_blocking(&app, trace, "unpark_skill", move || {
        let deployment_id = deployment_id_from_target(&target, "Unpark")?;
        let names = skill_names_for_deployments([&deployment_id]);
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = ops::unpark(&rt, &ctx, &UnparkRequest { deployment_id });
        let outcome =
            super::core_runtime::finish_core_command(Operation::Unpark, &rt, &ctx, result)?;
        emit_snapshot_for_names(&state_app, "unpark_skill", names);
        Ok(outcome)
    })
    .await
}

/// Parks every target in one write session and reports each outcome on its
/// own target, so one refused folder never stops the rest. `pub` so the
/// timing run of `examples/perf_snapshot.rs` calls what `park_skills` calls.
pub fn park_many(rt: &Runtime, targets: &[LifecycleTarget]) -> Vec<BulkTargetResult> {
    let park = |ctx: &OpContext, ids: &[DeploymentId]| ops::park_each(rt, ctx, ids);
    run_batch("Park", Operation::Park, rt, targets, park, |outcome| {
        outcome.event_id.map(|id| id.0)
    })
}

/// [`park_many`] for parked copies: turns each target on.
pub fn unpark_many(rt: &Runtime, targets: &[LifecycleTarget]) -> Vec<BulkTargetResult> {
    let unpark = |ctx: &OpContext, ids: &[DeploymentId]| ops::unpark_each(rt, ctx, ids);
    run_batch(
        "Unpark",
        Operation::Unpark,
        rt,
        targets,
        unpark,
        |outcome| Some(outcome.event_id.0),
    )
}

/// [`park_many`] with one runtime. One targeted snapshot refresh at the end
/// covers the skills that moved; the watcher's full rebuild then confirms
/// them.
#[tauri::command]
pub async fn park_skills(
    trace: crate::timing_log::IpcTrace,
    targets: Vec<LifecycleTarget>,
    app: tauri::AppHandle,
) -> Result<Vec<BulkTargetResult>, String> {
    let state_app = app.clone();
    crate::timing_log::time_command_blocking(&app, trace, "park_skills", move || {
        let rt = super::core_runtime::build_runtime_write()?;
        let results = park_many(&rt, &targets);
        emit_snapshot_for_names(&state_app, "park_skills", written_names(&targets, &results));
        Ok(results)
    })
    .await
}

#[tauri::command]
pub async fn unpark_skills(
    trace: crate::timing_log::IpcTrace,
    targets: Vec<LifecycleTarget>,
    app: tauri::AppHandle,
) -> Result<Vec<BulkTargetResult>, String> {
    let state_app = app.clone();
    crate::timing_log::time_command_blocking(&app, trace, "unpark_skills", move || {
        let rt = super::core_runtime::build_runtime_write()?;
        let results = unpark_many(&rt, &targets);
        emit_snapshot_for_names(
            &state_app,
            "unpark_skills",
            written_names(&targets, &results),
        );
        Ok(results)
    })
    .await
}

/// The skill names of the targets whose write succeeded. A target without a
/// parseable deployment id failed and is skipped.
fn written_names(targets: &[LifecycleTarget], results: &[BulkTargetResult]) -> Vec<String> {
    let ids: Vec<DeploymentId> = targets
        .iter()
        .zip(results)
        .filter(|(_, result)| result.error.is_none())
        .filter_map(|(target, _)| DeploymentId::parse(target.deployment_id.as_deref()?).ok())
        .collect();
    skill_names_for_deployments(&ids)
}

/// Hands the targets that name a copy to `each`, the core's batch, and pairs
/// its answers with the targets in order. A target without a copy id fails
/// on its own and is not sent.
fn run_batch<T: Outcome>(
    action: &'static str,
    operation: Operation,
    rt: &Runtime,
    targets: &[LifecycleTarget],
    each: impl FnOnce(&OpContext, &[DeploymentId]) -> Vec<Result<T, CoreError>>,
    event: impl Fn(T) -> Option<String>,
) -> Vec<BulkTargetResult> {
    let start = std::time::Instant::now();
    let new_ctx = || OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let ids: Vec<Result<DeploymentId, String>> = targets
        .iter()
        .map(|target| deployment_id_from_target(target, action).map_err(String::from))
        .collect();
    let copies: Vec<DeploymentId> = ids.iter().filter_map(|id| id.clone().ok()).collect();
    let ctx = new_ctx();
    let mut outcomes = each(&ctx, &copies).into_iter();
    // The batch brings agent folders in step once. Take that warning before
    // a copy's own answer does, so every refused copy names the folder.
    let batch_warnings = ctx.take_warnings();
    let results = BulkTargetResult::collect(&ids, |id| {
        id.clone()?;
        let result = outcomes
            .next()
            .ok_or("the batch gave no answer for this copy")?;
        super::core_runtime::finish_core_command(operation, rt, &new_ctx(), result)
            .map(&event)
            .map_err(|error| super::core_runtime::with_batch_warnings(error, &batch_warnings))
            .map_err(String::from)
    });
    eprintln!(
        "skill refresh: batch {} {} targets in {} ms",
        action.to_lowercase(),
        targets.len(),
        start.elapsed().as_millis()
    );
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(id: &str) -> LifecycleTarget {
        LifecycleTarget {
            deployment_id: Some(id.to_string()),
            owner_id: None,
        }
    }

    const ALPHA: &str = "dep:v1/global/universal/universal/alpha/-/%2Fh%2F.agents%2Fskills%2Falpha";
    const BETA: &str = "dep:v1/global/universal/universal/beta/-/%2Fh%2F.agents%2Fskills%2Fbeta";

    /// Given two deployments of one skill and one of another, expect each
    /// skill name once, so the snapshot refresh rebuilds a row once.
    #[test]
    fn skill_names_for_deployments_lists_each_skill_once() {
        let alpha = DeploymentId::parse(ALPHA).unwrap();
        let alpha_link =
            DeploymentId::parse("dep:v1/global/claude-code/per-harness/alpha/-/%2Fh%2Flink")
                .unwrap();
        let beta = DeploymentId::parse(BETA).unwrap();

        let names = skill_names_for_deployments([&alpha, &beta, &alpha_link]);

        assert_eq!(names, vec!["alpha".to_string(), "beta".to_string()]);
    }

    /// Given a batch where the second target failed, expect only the first
    /// skill's name to be republished; a refused park changed nothing.
    #[test]
    fn written_names_skips_targets_whose_write_failed() {
        let targets = [target(ALPHA), target(BETA)];
        let refusal =
            CommandError::with_code(ErrorCode::Unsupported, "The second copy is read-only");
        let results = [
            BulkTargetResult {
                error: None,
                event_id: None,
            },
            BulkTargetResult {
                error: Some(refusal.into()),
                event_id: None,
            },
        ];
        assert_eq!(
            results[1].error.as_deref(),
            Some("The second copy is read-only")
        );
        assert_eq!(written_names(&targets, &results), vec!["alpha".to_string()]);
    }
}
