// ============================================================================
// Skills Module - skill_fix
// "Fix" runs the doctor invariants in `docs/flows.md`
// for one skill by name and reports anything it repaired plus anything it
// couldn't; a conflict (two differing copies of the same skill) is reported,
// never merged. `fix_skill` is a thin adapter over
// `skill_studio_core::ops::fix_skill`, the same function the CLI's `fix`
// subcommand and the MCP server's `fix` tool call, so all three surfaces
// leave the same disk state.
// ============================================================================

use skill_studio_core::dto::{FixSkillOutcome, FixSkillRequest};
use skill_studio_core::identity::{CorrelationId, SkillName};
use skill_studio_core::ops::{self, Operation};
use skill_studio_core::ports::OpContext;
use tauri::Manager;

use super::skill_refresh::{self, SkillRefreshState, SkillSnapshot};

#[tauri::command]
pub async fn fix_skill(
    trace: crate::timing_log::IpcTrace,
    skill: String,
    app: tauri::AppHandle,
) -> Result<FixSkillOutcome, String> {
    crate::timing_log::time_core_command_blocking(&app, trace, "fix_skill", move || {
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = ops::fix_skill(
            &rt,
            &ctx,
            &FixSkillRequest {
                skill: SkillName(skill),
                deployment_id: None,
            },
        );
        super::core_runtime::finish_core_command(Operation::FixSkill, &rt, &ctx, result)
    })
    .await
}

/// The check `open_conflict_paths` applies to each path before asking the
/// editor to open it - the same containment `require_snapshot_owns_path`
/// (`commands.rs`) wraps around a live `tauri::State`, pulled out here as a
/// plain function of a snapshot so it's testable without one.
fn require_conflict_path_is_owned(
    snapshot: Option<&SkillSnapshot>,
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

/// Opens a conflict's two differing paths side by side in the user's chosen
/// editor. Writes nothing to either path itself; the caller already has both
/// paths from a `ConflictSummary` in a `FixSkillOutcome`. Each path must
/// belong to an installed skill in the current snapshot - the same guard
/// `open_skill_path` (`commands.rs`) applies - so the webview can't send an
/// arbitrary path for us to open.
#[tauri::command]
pub async fn open_conflict_paths(
    trace: crate::timing_log::IpcTrace,
    paths: Vec<String>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "open_conflict_paths", move || {
        let refresh_state = app.state::<SkillRefreshState>();
        let snapshot = refresh_state.snapshot.read().ok().and_then(|g| g.clone());
        let paths: Vec<std::path::PathBuf> =
            paths.into_iter().map(std::path::PathBuf::from).collect();
        for path in &paths {
            require_conflict_path_is_owned(snapshot.as_ref(), path)?;
        }
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        super::skill_editor::open_paths_in_editor(&home, &paths)
    })
    .await
}

#[cfg(test)]
mod tests {

    use super::*;

    /// Row F5 (unit 3.7b review round 1): `open_conflict_paths` must not open
    /// whatever path the webview sends - only a path inside an installed
    /// skill's own snapshot, the same containment `open_skill_path`
    /// (`commands.rs`) applies. Proves the refusal at the pure-helper level
    /// `open_conflict_paths` itself delegates to.
    #[test]
    fn open_conflict_paths_refuses_a_path_outside_the_snapshot_or_names_the_escaping_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dep_dir = tmp.path().join("foo");
        std::fs::create_dir_all(&dep_dir).expect("dep dir");
        let outside = tmp.path().join("outside.md");
        std::fs::write(&outside, "body").expect("write outside");

        let snapshot = crate::skills::test_support::fixture_snapshot_owning(&dep_dir);

        assert!(require_conflict_path_is_owned(Some(&snapshot), &outside).is_err());
        assert!(require_conflict_path_is_owned(None, &outside).is_err());
    }
}
