//! Desktop skill fork actions and the GitHub importer’s archive reader.

use std::fs;
use std::path::{Path, PathBuf};

use tauri::Manager;

use super::commands::dotagents_add_args;
use super::skill_fork_registry::{
    fork_snapshot_dir, read_fork_registry, write_fork_registry_locked, ForkRecord, OriginTool,
};
use super::skill_fs::copy_dir_all;
use super::skill_process::{
    run_controlled_command_to_file, AddOperationControl, ControlledProcessError,
    MAX_PROCESS_OUTPUT_BYTES,
};
use super::skill_refresh::{self, SkillRefreshState};
use skill_studio_core::ops_fork::ForkRequest;
pub use skill_studio_core::ops_fork::PullResult;

// ============================================================================
// Traits - real implementations shell out / hit the network; tests use fakes.
// ============================================================================

/// Reinstalls a local fork from its recorded origin through the owning CLI.
pub trait LedgerTool {
    fn reinstall(&self, rec: &ForkRecord, name: &str) -> Result<(), String>;
}

/// Fetches a skill's directory out of its upstream repo at a specific
/// commit, read-only. The real implementation runs `gh api
/// repos/{repo}/tarball/{commit}`, extracts it to a temp dir, and locates
/// `<top>/<path>` inside it.
pub trait UpstreamFetch {
    fn fetch_skill_dir(
        &self,
        repo: &str,
        path: &str,
        commit: &str,
        into: &Path,
    ) -> Result<(), String>;

    /// Downloads `repo` at `commit` once so several folders can be copied
    /// out of it without refetching - see `add_skills`, which installs a
    /// whole picker's worth of skills from one tarball. `Ok(None)` means
    /// this implementation has no bulk mode and the caller falls back to
    /// one `fetch_skill_dir` per folder.
    fn open_repo(
        &self,
        _repo: &str,
        _commit: &str,
    ) -> Result<Option<Box<dyn RepoSnapshot>>, String> {
        Ok(None)
    }

    /// Fetch under one Add operation's cancellation flag and deadline.
    fn fetch_skill_dir_controlled(
        &self,
        repo: &str,
        path: &str,
        commit: &str,
        into: &Path,
        control: &AddOperationControl,
    ) -> Result<(), String> {
        control.check_message()?;
        let result = self.fetch_skill_dir(repo, path, commit, into);
        control.check_message()?;
        result
    }

    /// Open a reusable repo snapshot under one Add operation deadline.
    fn open_repo_controlled(
        &self,
        repo: &str,
        commit: &str,
        control: &AddOperationControl,
    ) -> Result<Option<Box<dyn RepoSnapshot>>, String> {
        control.check_message()?;
        let result = self.open_repo(repo, commit);
        control.check_message()?;
        result
    }
}

/// A repo already downloaded and extracted at one commit; `copy_dir` pulls
/// one folder out of it.
pub trait RepoSnapshot {
    fn copy_dir(&self, path: &str, into: &Path) -> Result<(), String>;

    /// Copy one folder while honoring an Add operation interruption.
    fn copy_dir_controlled(
        &self,
        path: &str,
        into: &Path,
        control: &AddOperationControl,
    ) -> Result<(), String> {
        control.check_message()?;
        let result = self.copy_dir(path, into);
        control.check_message()?;
        result
    }
}

/// Real `LedgerTool`, shelling out to `npx`.
pub struct RealLedgerTool;

/// The skills.sh argv that reinstalls a fork's origin into the global
/// Universal folder. Fork only ever applies to a global-scope skill (see
/// `skill_refresh::build_snapshot`), so this is always `--global` and runs
/// with no process cwd. `ops_install_cli.rs` builds the argv for every new
/// install; this reinstall-from-origin call is one `ops::install` does not
/// cover.
fn skills_sh_unfork_add_args(rec: &ForkRecord, name: &str) -> Vec<String> {
    [
        skill_studio_core::skills_cli_agents::SKILLS_CLI_PACKAGE,
        "add",
        &rec.origin_source,
        "--yes",
        "--global",
        "--skill",
        name,
        "--agent",
        "universal",
    ]
    .map(str::to_string)
    .to_vec()
}

/// Timeout for the un-fork `npx` remove/reinstall, matching
/// `ops_install_cli`/`ops_update`/`ops_remove`'s own `npx` deadline in
/// `skill-studio-core` so this desktop-only spawn isn't a special case.
const NPX_TIMEOUT_MS: u64 = 120_000;

fn run_npx(args: &[String], cwd: Option<&Path>) -> Result<(), String> {
    // Un-fork runs outside `core_runtime`'s `Runtime`/`Ports`, so it needs
    // its own search dirs: launched from Finder, this process only has
    // `launchd`'s minimal `PATH`, which has neither `npx` nor the `node` its
    // shebang needs (see `core_runtime::build_runtime_write_at`).
    // `LoginShellToolLookup::new()` reads the same process-wide login-shell
    // `PATH` cache `core_runtime` does, so this doesn't spawn a second real
    // shell when a `Runtime` has already probed one this launch.
    let search_dirs = skill_studio_host::LoginShellToolLookup::new()
        .dirs()
        .to_vec();
    let spawner = skill_studio_host::RealProcessSpawner::with_search_path(search_dirs);
    run_npx_with_spawner(&spawner, args, cwd)
}

/// [`run_npx`], but taking `spawner` directly - a testable seam so a test
/// can give it a `RealProcessSpawner::with_search_path` over a fake `npx`
/// script instead of paying for a real login-shell spawn or mutating the
/// process's own `PATH`.
fn run_npx_with_spawner(
    spawner: &dyn skill_studio_core::ports::ProcessSpawner,
    args: &[String],
    cwd: Option<&Path>,
) -> Result<(), String> {
    use skill_studio_core::ports::{NeverCancel, ProcessSpec};

    let spec = ProcessSpec {
        program: "npx".to_string(),
        args: args.to_vec(),
        cwd: cwd.map(Path::to_path_buf),
        env: Vec::new(),
        timeout_ms: NPX_TIMEOUT_MS,
    };
    let output = spawner
        .run(&spec, &NeverCancel)
        .map_err(|e| format!("Failed to execute npx: {}", e.message))?;
    if output.timed_out {
        return Err("npx timed out".to_string());
    }
    if output.status == Some(0) {
        Ok(())
    } else {
        Err(if output.stderr.is_empty() {
            output.stdout
        } else {
            output.stderr
        })
    }
}

impl LedgerTool for RealLedgerTool {
    fn reinstall(&self, rec: &ForkRecord, name: &str) -> Result<(), String> {
        let args = match rec.origin_tool {
            OriginTool::Dotagents => {
                dotagents_add_args(&rec.origin_source, name, rec.declared_ref.as_deref())
            }
            OriginTool::SkillsSh => skills_sh_unfork_add_args(rec, name),
        };
        run_npx(&args, None)
    }
}

/// Real `UpstreamFetch`, via `gh api .../tarball/<sha>` + `tar -xzf`.
pub struct RealUpstreamFetch {
    pub gh_bin: PathBuf,
    /// Scratch directory for the tarball and its extraction - the app cache
    /// dir, cleaned up (best-effort) after every fetch.
    pub cache_dir: PathBuf,
}

impl UpstreamFetch for RealUpstreamFetch {
    fn fetch_skill_dir(
        &self,
        repo: &str,
        path: &str,
        commit: &str,
        into: &Path,
    ) -> Result<(), String> {
        self.download(repo, commit)?.copy_dir(path, into)
    }

    fn open_repo(&self, repo: &str, commit: &str) -> Result<Option<Box<dyn RepoSnapshot>>, String> {
        Ok(Some(Box::new(self.download(repo, commit)?)))
    }

    fn fetch_skill_dir_controlled(
        &self,
        repo: &str,
        path: &str,
        commit: &str,
        into: &Path,
        control: &AddOperationControl,
    ) -> Result<(), String> {
        self.download_controlled(repo, commit, control)?
            .copy_dir_controlled(path, into, control)
    }

    fn open_repo_controlled(
        &self,
        repo: &str,
        commit: &str,
        control: &AddOperationControl,
    ) -> Result<Option<Box<dyn RepoSnapshot>>, String> {
        Ok(Some(Box::new(
            self.download_controlled(repo, commit, control)?,
        )))
    }
}

impl RealUpstreamFetch {
    /// One `gh api .../tarball/<sha>` download, extracted to a scratch
    /// directory that is removed when the returned snapshot drops.
    fn download(&self, repo: &str, commit: &str) -> Result<ExtractedRepo, String> {
        self.download_controlled(repo, commit, &AddOperationControl::bounded_default())
    }

    fn download_controlled(
        &self,
        repo: &str,
        commit: &str,
        control: &AddOperationControl,
    ) -> Result<ExtractedRepo, String> {
        control.check_message()?;
        fs::create_dir_all(&self.cache_dir)
            .map_err(|e| format!("Failed to create {}: {e}", self.cache_dir.display()))?;

        let unique = format!("{}-{}", std::process::id(), commit);
        let tarball_path = self.cache_dir.join(format!("fork-pull-{unique}.tar.gz"));
        let extract_dir = self.cache_dir.join(format!("fork-pull-extract-{unique}"));
        let cleanup = TempCleanup {
            paths: vec![tarball_path.clone(), extract_dir.clone()],
        };

        run_controlled_command_to_file(
            &self.gh_bin,
            &["api".to_string(), format!("repos/{repo}/tarball/{commit}")],
            None,
            control,
            &tarball_path,
            MAX_PROCESS_OUTPUT_BYTES,
        )
        .map_err(ControlledProcessError::into_message)?;

        control.check_message()?;
        fs::create_dir_all(&extract_dir)
            .map_err(|e| format!("Failed to create {}: {e}", extract_dir.display()))?;
        run_controlled_command_to_file(
            Path::new("tar"),
            &[
                "-xzf".to_string(),
                tarball_path.to_string_lossy().into_owned(),
                "-C".to_string(),
                extract_dir.to_string_lossy().into_owned(),
            ],
            None,
            control,
            Path::new("/dev/null"),
            MAX_PROCESS_OUTPUT_BYTES,
        )
        .map_err(ControlledProcessError::into_message)?;
        control.check_message()?;

        Ok(ExtractedRepo {
            extract_dir,
            _cleanup: cleanup,
        })
    }
}

/// A tarball already extracted under `extract_dir`, kept alive for as long
/// as folders are still being copied out of it.
struct ExtractedRepo {
    extract_dir: PathBuf,
    _cleanup: TempCleanup,
}

impl RepoSnapshot for ExtractedRepo {
    fn copy_dir(&self, path: &str, into: &Path) -> Result<(), String> {
        let source_dir = locate_extracted_skill_dir(&self.extract_dir, path)?;
        copy_dir_all(&source_dir, into)
    }

    fn copy_dir_controlled(
        &self,
        path: &str,
        into: &Path,
        control: &AddOperationControl,
    ) -> Result<(), String> {
        control.check_message()?;
        let source_dir = locate_extracted_skill_dir(&self.extract_dir, path)?;
        super::skill_fs::copy_dir_all_controlled(&source_dir, into, control)
    }
}

/// Best-effort recursive cleanup of scratch paths, run whether
/// `fetch_skill_dir` succeeds or fails.
struct TempCleanup {
    paths: Vec<PathBuf>,
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = fs::remove_file(path);
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// Finds `<top>/<path>` inside an already-extracted GitHub tarball
/// (`gh api repos/{repo}/tarball/{sha}` always has exactly one top-level
/// `<owner>-<repo>-<sha7>/` directory), and refuses a `path` that would
/// resolve outside the extraction directory. Pulled out of
/// `RealUpstreamFetch::fetch_skill_dir` so the tarball-locating logic is
/// testable without a network call.
fn locate_extracted_skill_dir(extract_dir: &Path, path: &str) -> Result<PathBuf, String> {
    let top = fs::read_dir(extract_dir)
        .map_err(|e| format!("Failed to read {}: {e}", extract_dir.display()))?
        .filter_map(std::result::Result::ok)
        .find(|e| e.path().is_dir())
        .ok_or_else(|| "Tarball had no top-level directory".to_string())?
        .path();

    let candidate = top.join(path);
    let canonical_extract = fs::canonicalize(extract_dir)
        .map_err(|e| format!("Failed to resolve {}: {e}", extract_dir.display()))?;
    let Ok(canonical_candidate) = fs::canonicalize(&candidate) else {
        return find_skill_dir_by_name(&top, path, &canonical_extract);
    };
    if !canonical_candidate.starts_with(&canonical_extract) {
        return Err("Refusing to extract a path outside the tarball".to_string());
    }
    Ok(canonical_candidate)
}

/// Deepest folder level below the tarball's top directory that the by-name
/// search visits.
const SKILL_SEARCH_MAX_DEPTH: usize = 6;
/// Most folders the by-name search reads, so a huge repo cannot stall an install.
const SKILL_SEARCH_MAX_DIRS: usize = 5_000;

/// Fallback for a `path` that is only a skill name (the store sends one) when
/// the repo keeps its skills under a subfolder such as `skills/<name>`. Like
/// the `npx skills` CLI, it accepts a folder holding `SKILL.md` whose own name
/// or whose frontmatter `name` equals the skill. Exactly one match is used;
/// several are an error that lists them. Never follows symlinks and skips
/// `node_modules` and `.git`.
fn find_skill_dir_by_name(
    top: &Path,
    path: &str,
    canonical_extract: &Path,
) -> Result<PathBuf, String> {
    let not_found = || format!("{path} was not found in the fetched tarball");
    let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
        return Err(not_found());
    };
    let mut matches: Vec<PathBuf> = Vec::new();
    let mut pending = vec![(top.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = pending.pop() {
        visited += 1;
        if visited > SKILL_SEARCH_MAX_DIRS {
            break;
        }
        if dir != top && skill_dir_matches(&dir, name) {
            matches.push(dir.clone());
        }
        if depth >= SKILL_SEARCH_MAX_DEPTH {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(std::result::Result::ok) {
            let file_name = entry.file_name();
            if file_name == ".git" || file_name == "node_modules" {
                continue;
            }
            // `DirEntry::file_type` does not follow a symlink.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push((entry.path(), depth + 1));
            }
        }
    }
    matches.sort();
    match matches.as_slice() {
        [] => Err(not_found()),
        [only] => {
            let canonical = fs::canonicalize(only).map_err(|_| not_found())?;
            if canonical.starts_with(canonical_extract) {
                Ok(canonical)
            } else {
                Err("Refusing to extract a path outside the tarball".to_string())
            }
        }
        several => {
            let listed: Vec<String> = several
                .iter()
                .map(|dir| {
                    dir.strip_prefix(top)
                        .unwrap_or(dir)
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            Err(format!(
                "{name} matches several folders in the fetched tarball: {}",
                listed.join(", ")
            ))
        }
    }
}

/// True when `dir` holds a regular `SKILL.md` and either `dir`'s folder name
/// or the file's frontmatter `name` equals `name`.
fn skill_dir_matches(dir: &Path, name: &str) -> bool {
    use std::io::Read;

    let skill_md = dir.join("SKILL.md");
    if !fs::symlink_metadata(&skill_md).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    if dir.file_name().and_then(|n| n.to_str()) == Some(name) {
        return true;
    }
    let mut head = String::new();
    let read =
        fs::File::open(&skill_md).and_then(|file| file.take(64 * 1024).read_to_string(&mut head));
    read.is_ok()
        && super::frontmatter::frontmatter_fields(&head)
            .get("name")
            .is_some_and(|declared| declared == name)
}

// ============================================================================
// Fork
// ============================================================================

/// Frontmatter repair owns the write lease until the edited document is installed.
pub(super) fn fork_for_repair(
    guard: &super::write_lease::WriteLeaseGuard,
    deployment: &str,
) -> Result<(), String> {
    use skill_studio_core::identity::{CorrelationId, DeploymentId};
    use skill_studio_core::ops_fork::{fork_under_lease, ForkRequest};
    use skill_studio_core::ports::OpContext;
    let id = DeploymentId::parse(deployment).map_err(|e| e.text())?;
    let skill = id
        .skill_name()
        .ok_or("The selected copy has no skill name")?;
    let rt = super::core_runtime::build_runtime_write()?;
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let spawner = rt
        .ports
        .spawner
        .clone()
        .ok_or("Git is unavailable on this host")?;
    let remote = skill_studio_host::GitPackRemote::new(spawner);
    fork_under_lease(
        &rt,
        &ctx,
        &ForkRequest {
            skill,
            deployment_id: Some(id),
        },
        &remote,
        guard.as_exclusive_guard(),
    )
    .map(|_| ())
    .map_err(|e| e.text())
}

fn fork_context() -> skill_studio_core::ports::OpContext {
    skill_studio_core::ports::OpContext::uncancellable(skill_studio_core::identity::CorrelationId(
        ulid::Ulid::generate().to_string(),
    ))
}

fn fork_target(target: &super::skill_dto::LifecycleTarget) -> Result<ForkRequest, String> {
    let raw_id = target
        .deployment_id
        .as_deref()
        .filter(|_| target.owner_id.is_none())
        .ok_or("Select one global shared skill folder")?;
    let id = skill_studio_core::identity::DeploymentId::parse(raw_id).map_err(|e| e.text())?;
    let skill = id
        .skill_name()
        .ok_or("The selected copy has no skill name")?;
    Ok(ForkRequest {
        skill,
        deployment_id: Some(id),
    })
}

#[tauri::command]
pub async fn fork_skill(
    trace: crate::timing_log::IpcTrace,
    target: super::skill_dto::LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<ForkRecord, String> {
    let state = app.clone();
    crate::timing_log::time_command_blocking(&app, trace, "fork_skill", move || {
        use skill_studio_core::ops::Operation;
        let request = fork_target(&target)?;
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = fork_context();
        let result = skill_studio_host::fork(&rt, &ctx, &request);
        let record = super::core_runtime::finish_core_command(Operation::Fork, &rt, &ctx, result)
            .map_err(|e| e.to_string())?
            .fork;
        super::skill_park::emit_snapshot_for_names(&state, "fork_skill", vec![request.skill.0]);
        Ok(record)
    })
    .await
}

// ============================================================================
// Pull upstream
// ============================================================================

#[tauri::command]
pub async fn pull_fork_upstream(
    trace: crate::timing_log::IpcTrace,
    target: super::skill_dto::LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<PullResult, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "pull_fork_upstream", move || {
        use skill_studio_core::ops::Operation;
        let request = fork_target(&target)?;
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = fork_context();
        let result = skill_studio_core::ops_fork::pull_upstream(&rt, &ctx, &request);
        let mut report =
            super::core_runtime::finish_core_command(Operation::PullUpstream, &rt, &ctx, result)
                .map_err(|e| e.to_string())?;
        if !report.conflicts.is_empty() {
            let home = &rt.scope.home.lexical;
            let folder = home.join(".agents/skills").join(&request.skill.0);
            let files: Vec<_> = report
                .conflicts
                .iter()
                .map(|name| folder.join(name))
                .collect();
            if let Err(error) = super::skill_editor::open_paths_in_editor(home, &files) {
                report.message = Some(format!(
                    "Conflict in {}. Could not open editor: {error}",
                    report.conflicts.join(", ")
                ));
            }
        }
        super::skill_park::emit_snapshot_for_names(
            &app,
            "pull_fork_upstream",
            vec![request.skill.0],
        );
        Ok(report)
    })
    .await
}

// ============================================================================
// Un-fork
// ============================================================================

/// `unfork_skill`'s logic, taking `home`/`app_data` and the trait directly.
pub fn unfork_skill_with(
    guard: &super::write_lease::WriteLeaseGuard,
    home: &Path,
    app_data: &Path,
    name: &str,
    ledger: &dyn LedgerTool,
) -> Result<(), String> {
    let mut registry = read_fork_registry(home)?;
    let record = registry
        .forks
        .get(name)
        .cloned()
        .ok_or_else(|| format!("`{name}` is not forked"))?;

    ledger.reinstall(&record, name)?;

    registry.forks.remove(name);
    write_fork_registry_locked(guard, home, &mut registry)?;
    let _ = fs::remove_dir_all(fork_snapshot_dir(app_data, name));
    Ok(())
}

#[tauri::command]
pub async fn unfork_skill(
    trace: crate::timing_log::IpcTrace,
    target: super::skill_dto::LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "unfork_skill", move || {
        let refresh_state = app.state::<SkillRefreshState>();
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let write_lease = super::write_lease::WriteLease::default();
        let guard = write_lease.try_acquire(&home)?;
        let app_data = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("Could not resolve app data dir: {e}"))?;

        let resolved = super::skill_lifecycle::resolve_fresh_lifecycle_target(
            &app,
            &refresh_state,
            &target,
            "Unfork",
        )?;
        let (name, _) = resolve_recorded_fork_target(&resolved.snapshot, &target, &home)?;
        let result = unfork_skill_with(&guard, &home, &app_data, &name, &RealLedgerTool);
        skill_refresh::request_snapshot_rebuild(&app);
        result
    })
    .await
}

fn resolve_recorded_fork_target(
    snapshot: &super::skill_refresh::SkillSnapshot,
    target: &super::skill_dto::LifecycleTarget,
    home: &Path,
) -> Result<(String, ForkRecord), String> {
    let id = target
        .deployment_id
        .as_deref()
        .ok_or("Fork lifecycle needs one Global Universal folder copy")?;
    if target.owner_id.is_some() {
        return Err(
            "Fork lifecycle targets one Global Universal folder, not a group of copies".to_string(),
        );
    }
    let (skill, deployment) = super::skill_lifecycle::find_deployment(snapshot, id)?;
    super::skill_lifecycle::revalidate_deployment(deployment, id)?;
    super::skill_lifecycle::require_global_universal_park_target(deployment).map_err(|_| {
        "Fork lifecycle is only available for the Global Universal folder.".to_string()
    })?;
    let registry = read_fork_registry(home)?;
    let record = registry
        .forks
        .get(&skill.name)
        .cloned()
        .ok_or_else(|| format!("`{}` is not forked", skill.name))?;
    let expected_path = if record.skill_dir.as_os_str().is_empty() {
        home.join(".agents/skills").join(&skill.name)
    } else {
        record.skill_dir.clone()
    };
    if (!record.deployment_id.is_empty() && record.deployment_id != id)
        || Path::new(&deployment.path) != expected_path
    {
        return Err(
            "The fork record does not belong to the selected Global Universal folder".to_string(),
        );
    }
    Ok((skill.name.clone(), record))
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::super::skill_fork_registry::write_fork_registry;
    use super::*;
    use std::process::Command;
    use std::sync::Mutex;

    fn test_guard(home: &Path) -> super::super::write_lease::WriteLeaseGuard {
        super::super::write_lease::WriteLease::default()
            .try_acquire(home)
            .unwrap()
    }

    /// Records every `remove`/`reinstall` call so tests can assert "called
    /// once with the right `OriginTool`" without shelling out to `npx`.
    #[derive(Default)]
    struct FakeLedger {
        reinstall_calls: Mutex<Vec<(ForkRecord, String)>>,
    }

    impl LedgerTool for FakeLedger {
        fn reinstall(&self, rec: &ForkRecord, name: &str) -> Result<(), String> {
            self.reinstall_calls
                .lock()
                .unwrap()
                .push((rec.clone(), name.to_string()));
            Ok(())
        }
    }

    fn write_file(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn skills_sh_unfork_argv_keeps_source_ref_skill_and_global_scope() {
        let record = ForkRecord {
            deployment_id: String::new(),
            skill_dir: PathBuf::new(),
            forked_at: "2026-01-01T00:00:00Z".to_string(),
            origin_tool: OriginTool::SkillsSh,
            origin_source: "obra/find-bugs@v1.2.3".to_string(),
            repo: "obra/find-bugs".to_string(),
            path: "skills/find-bugs".to_string(),
            declared_ref: None,
            base_commit: "a".repeat(40),
        };

        let args = skills_sh_unfork_add_args(&record, "find-bugs");
        assert_eq!(
            args,
            vec![
                skill_studio_core::skills_cli_agents::SKILLS_CLI_PACKAGE,
                "add",
                "obra/find-bugs@v1.2.3",
                "--yes",
                "--global",
                "--skill",
                "find-bugs",
                "--agent",
                "universal",
            ]
        );
    }

    /// `run_npx(args, Some(cwd))` must run the child process itself in
    /// `cwd`, not just log it - a fake `npx` (`touch` with a relative name)
    /// creates its marker in its own working directory, so this asserts the
    /// real `Command::current_dir` call, not the argv this function builds.
    /// Goes through `run_npx_with_spawner`, over a `RealProcessSpawner`
    /// scoped to the fake `npx`'s own dir: `run_npx` itself now resolves
    /// `npx` off a real login-shell probe, which a fake on this process's
    /// `PATH` can no longer intercept.
    #[cfg(unix)]
    #[test]
    fn run_npx_with_a_cwd_runs_the_process_there_or_names_the_ignored_cwd() {
        let bin_dir = tempfile::tempdir().expect("fake bin dir");
        // A link to the system shell, not a freshly written script: running a
        // just-written script can stall for minutes on macOS hosts that scan
        // new executables. Not `touch` either: uutils multi-call coreutils
        // (Ubuntu CI) refuse to run under another name.
        std::os::unix::fs::symlink("/bin/sh", bin_dir.path().join("npx")).expect("link fake npx");

        let target_dir = tempfile::tempdir().expect("target cwd");
        let spawner =
            skill_studio_host::RealProcessSpawner::with_search_path(vec![bin_dir.path().into()]);
        let result = run_npx_with_spawner(
            &spawner,
            &["-c".to_string(), ": > cwd-marker".to_string()],
            Some(target_dir.path()),
        );

        assert!(result.is_ok(), "{result:?}");
        assert!(
            target_dir.path().join("cwd-marker").exists(),
            "run_npx must launch the process in the given cwd, not wherever the test process runs"
        );
    }

    #[test]
    fn unfork_removes_record_and_snapshot_and_reinstalls_with_declared_ref() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        let mut registry = read_fork_registry(&home).unwrap();
        registry.forks.insert(
            "find-bugs".to_string(),
            ForkRecord {
                deployment_id: String::new(),
                skill_dir: PathBuf::new(),
                forked_at: "2026-01-01T00:00:00Z".to_string(),
                origin_tool: OriginTool::Dotagents,
                origin_source: "getsentry/find-bugs".to_string(),
                repo: "getsentry/find-bugs".to_string(),
                path: "skills/find-bugs".to_string(),
                declared_ref: Some("v1.2.3".to_string()),
                base_commit: "a".repeat(40),
            },
        );
        write_fork_registry(&home, &mut registry).unwrap();
        write_file(
            &fork_snapshot_dir(&app_data, "find-bugs").join("SKILL.md"),
            "body",
        );

        let ledger = FakeLedger::default();
        unfork_skill_with(&test_guard(&home), &home, &app_data, "find-bugs", &ledger).unwrap();

        assert!(!read_fork_registry(&home)
            .unwrap()
            .forks
            .contains_key("find-bugs"));
        assert!(!fork_snapshot_dir(&app_data, "find-bugs").exists());
        let calls = ledger.reinstall_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.declared_ref.as_deref(), Some("v1.2.3"));
    }

    // ------------------------------------------------------------------
    // Tarball extraction
    // ------------------------------------------------------------------

    #[test]
    fn locate_extracted_skill_dir_finds_top_and_rejects_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let extract_dir = tmp.path().join("extract");
        let top = extract_dir.join("owner-repo-abc1234");
        write_file(&top.join("skills/find-bugs/SKILL.md"), "body");
        fs::create_dir_all(&extract_dir).unwrap();
        // Build the extraction the way `tar -xzf` would leave it, by
        // actually round-tripping through a real tarball built with the
        // `tar` binary, so this test exercises the same tool the real
        // implementation shells out to.
        let build_dir = tmp.path().join("build");
        write_file(
            &build_dir.join("owner-repo-abc1234/skills/find-bugs/SKILL.md"),
            "body",
        );
        let tarball = tmp.path().join("test.tar.gz");
        let status = Command::new("tar")
            .args([
                "-czf",
                &tarball.to_string_lossy(),
                "-C",
                &build_dir.to_string_lossy(),
                "owner-repo-abc1234",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        fs::create_dir_all(&extract_dir).unwrap();
        let status = Command::new("tar")
            .args([
                "-xzf",
                &tarball.to_string_lossy(),
                "-C",
                &extract_dir.to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success());

        let found = locate_extracted_skill_dir(&extract_dir, "skills/find-bugs").unwrap();
        assert!(found.join("SKILL.md").exists());

        let err = locate_extracted_skill_dir(&extract_dir, "../../etc").unwrap_err();
        assert!(err.contains("outside") || err.contains("not found"));
    }

    fn extraction_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for (relative, body) in files {
            write_file(&tmp.path().join("owner-repo-abc1234").join(relative), body);
        }
        tmp
    }

    /// Flow: a Copy install sends the bare skill name as the path, and the repo
    /// keeps the skill under `skills/<name>`. Expectation: the folder is found
    /// by name. Failure means the install stops with "<name> was not found in
    /// the fetched tarball" for every repo that nests its skills.
    #[test]
    fn locate_extracted_skill_dir_falls_back_to_a_nested_folder_named_like_the_skill_or_reports_not_found(
    ) {
        let tmp = extraction_with(&[
            ("skills/find-bugs/SKILL.md", "body"),
            ("skills/other/SKILL.md", "body"),
        ]);

        let found = locate_extracted_skill_dir(tmp.path(), "find-bugs").unwrap();
        assert!(found.ends_with("skills/find-bugs"), "{found:?}");
    }

    #[test]
    fn locate_extracted_skill_dir_matches_a_skill_by_frontmatter_name_when_no_folder_carries_it() {
        let tmp = extraction_with(&[
            (
                "skills/renamed-folder/SKILL.md",
                "---\nname: find-bugs\ndescription: d\n---\nbody",
            ),
            ("skills/other/SKILL.md", "---\nname: other\n---\nbody"),
        ]);

        let found = locate_extracted_skill_dir(tmp.path(), "find-bugs").unwrap();
        assert!(found.ends_with("skills/renamed-folder"), "{found:?}");
    }

    #[test]
    fn locate_extracted_skill_dir_prefers_the_exact_path_over_a_nested_match() {
        let tmp = extraction_with(&[
            ("find-bugs/SKILL.md", "exact"),
            ("skills/find-bugs/SKILL.md", "nested"),
        ]);

        let found = locate_extracted_skill_dir(tmp.path(), "find-bugs").unwrap();
        assert_eq!(fs::read_to_string(found.join("SKILL.md")).unwrap(), "exact");
    }

    #[test]
    fn locate_extracted_skill_dir_names_every_candidate_when_several_folders_match() {
        let tmp = extraction_with(&[
            ("skills/find-bugs/SKILL.md", "a"),
            ("plugins/x/skills/find-bugs/SKILL.md", "b"),
        ]);

        let err = locate_extracted_skill_dir(tmp.path(), "find-bugs").unwrap_err();
        assert!(err.contains("skills/find-bugs"), "{err}");
        assert!(err.contains("plugins/x/skills/find-bugs"), "{err}");
    }

    #[test]
    fn locate_extracted_skill_dir_keeps_the_not_found_error_and_skips_node_modules_and_symlinks() {
        let tmp = extraction_with(&[
            ("node_modules/pkg/find-bugs/SKILL.md", "vendored"),
            ("skills/other/SKILL.md", "body"),
        ]);
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            tmp.path().join("owner-repo-abc1234/skills/other"),
            tmp.path().join("owner-repo-abc1234/skills/find-bugs"),
        )
        .unwrap();

        let err = locate_extracted_skill_dir(tmp.path(), "find-bugs").unwrap_err();
        assert_eq!(err, "find-bugs was not found in the fetched tarball");
    }
}

#[cfg(test)]
#[path = "skill_fork_traversal_tests.rs"]
mod traversal_tests;
