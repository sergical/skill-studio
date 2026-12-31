// ============================================================================
// Skills Module - add_method_defaults
// What the Add Skill sheet needs to know before it can default the Method
// picker and the Harnesses selector: whether the dotagents CLI can actually
// run, whether skills.sh has ever been used on this machine, and which
// first-class agents are themselves installed - see `AddMethodDefaults`.
// ============================================================================

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::agents::AgentId;

/// The binary every dotagents command in `commands.rs`/`skill_add.rs`
/// actually shells out to - `npx -y @sentry/dotagents ...`, same as the
/// skills.sh commands' `npx skills ...`. Its presence on `PATH` is the best
/// available proxy for "can dotagents run at all" without invoking it.
const DOTAGENTS_BINARY: &str = "npx";

/// The home-relative config directories that mark a first-class agent
/// "installed" on this machine - not its skills directory (which Skill
/// Studio itself may have just created), but the directory the agent's own
/// CLI/app creates on first run. `OpenCode` checks both its current
/// (`.config/opencode`) and legacy (`.opencode`) locations.
fn harness_config_dirs(id: AgentId, home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<_> = skill_studio_host::agent_path(home, id.global_path())
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    if id == AgentId::OpenCode {
        dirs.push(home.join(".opencode"));
    }
    dirs
}

/// What the Add Skill sheet needs before it can pick sensible defaults.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AddMethodDefaults {
    /// Whether `npx` (what every dotagents command shells out to) resolves
    /// on `PATH` - dotagents can't run at all without it.
    pub dotagents_installed: bool,
    /// Whether the skills.sh global lock file exists - skills.sh has been used
    /// to install at least one skill on this machine before.
    pub has_skill_lock: bool,
    /// Every first-class agent whose own config directory exists on this
    /// machine, in `AgentId`'s declaration order - see `harness_config_dirs`.
    pub installed_harnesses: Vec<AgentId>,
    /// Whether the install scope's `.claude/skills` is a symlink that resolves
    /// to the same scope's `.agents/skills` - true when Claude Code already
    /// reads the shared folder on its own, false when it's a real directory,
    /// a link to any other folder, or doesn't exist yet.
    pub claude_reads_shared_folder: bool,
}

/// `path` with `.` and `..` folded away, without touching the disk.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether `root/.claude/skills` is a link to `root/.agents/skills`. A link
/// whose target does not exist yet is compared by its written target, the
/// same way the core install plan decides it.
fn claude_reads_shared_folder(root: &Path) -> bool {
    let claude = skill_studio_host::agent_path(root, ".claude/skills");
    let shared = root.join(".agents").join("skills");
    let is_link =
        std::fs::symlink_metadata(&claude).is_ok_and(|meta| meta.file_type().is_symlink());
    if !is_link {
        return false;
    }
    match (
        std::fs::canonicalize(&claude),
        std::fs::canonicalize(&shared),
    ) {
        (Ok(resolved), Ok(shared)) => resolved == shared,
        _ => std::fs::read_link(&claude).is_ok_and(|target| {
            lexical(&skill_studio_host::agent_home(root, ".claude").join(target))
                == lexical(&shared)
        }),
    }
}

/// Whether `binary` resolves to an executable file on `path_var` (a `PATH`-
/// style, `:`-joined string) - walks each entry itself rather than shelling
/// out to `which`.
fn resolves_on_path(binary: &str, path_var: &str) -> bool {
    std::env::split_paths(path_var).any(|dir| {
        let candidate = dir.join(binary);
        std::fs::metadata(&candidate).is_ok_and(|meta| meta.is_file())
    })
}

/// `get_add_method_defaults`'s logic against an arbitrary home dir and `PATH`
/// value, so tests don't need to touch the real `~/.agents` or `PATH`.
/// `project` picks the install scope for `claude_reads_shared_folder`: that
/// project's folders, or the home folders when it is `None`.
fn add_method_defaults(home: &Path, project: Option<&Path>, path_var: &str) -> AddMethodDefaults {
    AddMethodDefaults {
        dotagents_installed: resolves_on_path(DOTAGENTS_BINARY, path_var),
        has_skill_lock: skill_studio_host::global_lock_file_path(home).exists(),
        installed_harnesses: skill_studio_core::harness::BUILTIN_HARNESSES
            .iter()
            .map(|row| row.agent)
            .filter(|id| {
                harness_config_dirs(*id, home)
                    .iter()
                    .any(|dir| dir.exists())
            })
            .collect(),
        claude_reads_shared_folder: claude_reads_shared_folder(project.unwrap_or(home)),
    }
}

/// Whether dotagents can run, whether skills.sh has been used before, and
/// which first-class agents are installed - the Add Skill sheet fetches this
/// when it opens, and again when the install scope or project changes, to
/// pick its Method and Harnesses defaults.
#[tauri::command]
pub async fn get_add_method_defaults(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
    project_path: Option<String>,
) -> Result<AddMethodDefaults, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "get_add_method_defaults",
        move || {
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let path_var = std::env::var("PATH").unwrap_or_default();
            Ok(add_method_defaults(
                &home,
                project_path.as_deref().map(Path::new),
                &path_var,
            ))
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_harnesses_finds_claude_code_and_opencodes_legacy_dir() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".claude")).unwrap();
        std::fs::create_dir_all(tmp.path().join(".opencode")).unwrap();

        let defaults = add_method_defaults(tmp.path(), None, "");
        assert_eq!(
            defaults.installed_harnesses,
            vec![AgentId::ClaudeCode, AgentId::OpenCode]
        );
    }
}
