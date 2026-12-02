// ============================================================================
// Skills Module - skill_fork
// Fork / Pull upstream / Un-fork for a dotagents- or skills.sh-managed skill:
// "Fork" detaches it from its owning ledger (so `sync`/`update` can't
// overwrite local edits) while keeping a snapshot of the last-synced copy;
// "Pull upstream" compares that snapshot against the skill's current on-disk
// copy and a freshly fetched upstream copy, never merging automatically: a
// file that differs on all three sides gets conflict markers written into it
// and is opened in the user's editor; "Un-fork" discards local edits and
// reinstalls from the recorded origin. The CLI-shelling and GitHub-fetching
// bits are behind small traits so the conflict-marker/refusal logic is
// testable with fakes.
// ============================================================================

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tauri::Manager;

use super::commands::dotagents_add_args;
use super::skill_fork_registry::{
    fork_snapshot_dir, read_fork_registry, write_fork_registry_locked, ForkRecord, ForkRegistry,
    OriginTool,
};
use super::skill_fs::copy_dir_all;
use super::skill_process::{
    run_controlled_command_to_file, AddOperationControl, ControlledProcessError,
    MAX_PROCESS_OUTPUT_BYTES,
};
use super::skill_refresh::{self, SkillRefreshState};
use super::skill_update_check::{self, CommitLookup, GhCommitLookup};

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

/// A `CommitLookup` that always fails with `message` - used when `gh` isn't
/// resolvable, so a lookup attempt surfaces exactly "Run Check for updates first"
/// instead of a confusing "failed to run gh" further down the call chain.
struct UnavailableLookup(String);

impl CommitLookup for UnavailableLookup {
    fn latest_commit(
        &self,
        _repo: &str,
        _path: &str,
        _until: Option<&str>,
    ) -> Result<Option<(String, String)>, String> {
        Err(self.0.clone())
    }
}

/// Real `CommitLookup`: `gh` if resolvable, otherwise a lookup that always
/// fails with "Run Check for updates first" - so a fork/pull that doesn't actually
/// need a fresh lookup (a cached baseline in the update-check store) never
/// requires `gh` at all.
fn resolve_lookup() -> Box<dyn CommitLookup> {
    match skill_update_check::resolve_gh_binary() {
        Some(gh_bin) => Box::new(GhCommitLookup { gh_bin }),
        None => Box::new(UnavailableLookup("Run Check for updates first".to_string())),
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

/// Every relative file path (`/`-separated) under `dir`, skipping `.git` and
/// symlinks. Empty when `dir` doesn't exist.
fn collect_relative_files(dir: &Path, out: &mut BTreeSet<String>) {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(std::result::Result::ok) {
            if entry.file_name() == ".git" {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                walk(root, &entry.path(), out);
            } else if let Ok(rel) = entry.path().strip_prefix(root) {
                out.insert(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    walk(dir, dir, out);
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
        .ok_or("The selected deployment has no skill name")?;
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

#[tauri::command]
pub async fn fork_skill(
    trace: crate::timing_log::IpcTrace,
    target: super::skill_dto::LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<ForkRecord, String> {
    let state = app.clone();
    crate::timing_log::time_command_blocking(&app, trace, "fork_skill", move || {
        use skill_studio_core::identity::{CorrelationId, DeploymentId};
        use skill_studio_core::ops::Operation;
        use skill_studio_core::ops_fork::ForkRequest;
        use skill_studio_core::ports::OpContext;
        let raw_id = target
            .deployment_id
            .as_deref()
            .filter(|_| target.owner_id.is_none())
            .ok_or("Select one global shared folder to fork")?;
        let id = DeploymentId::parse(raw_id).map_err(|e| e.text())?;
        let skill = id
            .skill_name()
            .ok_or("The selected deployment has no skill name")?;
        let rt = super::core_runtime::build_runtime_write()?;
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let result = skill_studio_host::fork(
            &rt,
            &ctx,
            &ForkRequest {
                skill: skill.clone(),
                deployment_id: Some(id),
            },
        );
        let record = super::core_runtime::finish_core_command(Operation::Fork, &rt, &ctx, result)
            .map_err(|e| e.to_string())?
            .fork;
        super::skill_park::emit_snapshot_for_names(&state, "fork_skill", vec![skill.0]);
        Ok(record)
    })
    .await
}

// ============================================================================
// Pull upstream
// ============================================================================

/// What one `pull_fork_upstream` call did.
#[derive(Debug, Clone, Serialize, Deserialize, Default, JsonSchema)]
pub struct PullResult {
    pub from_commit: String,
    pub to_commit: String,
    pub merged: Vec<String>,
    pub conflicts: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: usize,
    /// Set to "Already up to date" when `to_commit == from_commit`; `None`
    /// otherwise.
    pub message: Option<String>,
}

/// True when `bytes` contains a NUL byte - a binary file never gets
/// git-style text markers written into it.
fn is_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0)
}

/// Opens one or more paths in the user's editor. Real callers hand the user
/// something to look at; tests hand a recorder so a conflict's editor-open
/// can be asserted without actually launching an application.
pub trait EditorOpener {
    fn open_paths(&self, paths: &[PathBuf]) -> Result<(), String>;
}

/// The real opener: `pull_fork_upstream`'s only caller in production,
/// delegating to `skill_editor`'s "Open in editor" choice.
pub struct RealEditorOpener;

impl EditorOpener for RealEditorOpener {
    fn open_paths(&self, paths: &[PathBuf]) -> Result<(), String> {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        super::skill_editor::open_paths_in_editor(&home, paths)
    }
}

/// Writes `mine` and `theirs` side by side in one file with git-style
/// conflict markers, the way `git merge-file` would report a conflicted
/// hunk - but built in-process rather than shelled out to `git`, since a
/// pull never merges automatically: any three-way divergence this deep
/// (base, mine, and theirs all differ) always needs the user, so there is
/// no "clean" case left to detect once we get here.
fn write_conflict_markers(mine: &[u8], theirs: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(mine.len() + theirs.len() + 32);
    out.extend_from_slice(b"<<<<<<< mine\n");
    out.extend_from_slice(mine);
    if !mine.is_empty() && !mine.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(b"=======\n");
    out.extend_from_slice(theirs);
    if !theirs.is_empty() && !theirs.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(b">>>>>>> theirs\n");
    out
}

/// Writes `bytes` at `root/rel`, creating parent directories as needed - the
/// staging-tree equivalent of what used to be an in-place write to the live
/// tree.
fn write_staged(root: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    let dest = root.join(rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    }
    fs::write(&dest, bytes).map_err(|e| format!("Failed to write {}: {e}", dest.display()))
}

/// Renames `src` to `dst`, falling back to copy-then-remove when the rename
/// fails (e.g. across filesystems).
fn rename_or_copy(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_dir_all(src, dst)?;
    fs::remove_dir_all(src).map_err(|e| format!("Failed to remove {}: {e}", src.display()))
}

/// Atomically swaps the staged merge result into place: `mine_dir` becomes
/// `staging_live`, `base_dir` becomes `staging_base`, and the registry's
/// `base_commit` advances to `to_commit` - in that order, backing up the two
/// live directories first so any failure before the registry write can be
/// rolled back and reported without touching the on-disk live tree or base
/// beyond what's undone here.
#[allow(clippy::too_many_arguments)]
fn swap_in_pull_result(
    guard: &super::write_lease::WriteLeaseGuard,
    home: &Path,
    app_data: &Path,
    name: &str,
    mine_dir: &Path,
    base_dir: &Path,
    staging_live: &Path,
    staging_base: &Path,
    to_commit: &str,
    registry: &mut ForkRegistry,
) -> Result<(), String> {
    let scratch = app_data.join("skill-studio").join("forks").join(name);
    let live_backup = scratch.join("live-backup");
    let old_base_backup = scratch.join("old-base-backup");
    for backup in [&live_backup, &old_base_backup] {
        if backup.exists() {
            fs::remove_dir_all(backup)
                .map_err(|e| format!("Failed to clear {}: {e}", backup.display()))?;
        }
    }

    fs::rename(mine_dir, &live_backup)
        .map_err(|e| format!("Failed to back up the live tree of {name}: {e}"))?;

    if let Err(e) = rename_or_copy(staging_live, mine_dir) {
        let _ = rename_or_copy(&live_backup, mine_dir);
        let _ = fs::remove_dir_all(&live_backup);
        return Err(format!(
            "Failed to install the merged tree for {name}, rolled back the live tree: {e}"
        ));
    }

    if let Err(e) = fs::rename(base_dir, &old_base_backup) {
        let _ = fs::remove_dir_all(mine_dir);
        let _ = rename_or_copy(&live_backup, mine_dir);
        let _ = fs::remove_dir_all(&live_backup);
        return Err(format!(
            "Failed to back up {name}'s old base snapshot, rolled back the live tree: {e}"
        ));
    }

    if let Err(e) = rename_or_copy(staging_base, base_dir) {
        let _ = rename_or_copy(&old_base_backup, base_dir);
        let _ = fs::remove_dir_all(mine_dir);
        let _ = rename_or_copy(&live_backup, mine_dir);
        let _ = fs::remove_dir_all(&live_backup);
        return Err(format!(
            "Failed to install {name}'s new base snapshot, rolled back the live tree and base: {e}"
        ));
    }

    if let Some(rec) = registry.forks.get_mut(name) {
        rec.base_commit = to_commit.to_string();
    }
    if let Err(e) = write_fork_registry_locked(guard, home, registry) {
        let _ = fs::remove_dir_all(base_dir);
        let _ = rename_or_copy(&old_base_backup, base_dir);
        let _ = fs::remove_dir_all(mine_dir);
        let _ = rename_or_copy(&live_backup, mine_dir);
        let _ = fs::remove_dir_all(&live_backup);
        return Err(format!(
            "Failed to record {name}'s pull, rolled back the live tree and base: {e}"
        ));
    }

    let _ = fs::remove_dir_all(&live_backup);
    let _ = fs::remove_dir_all(&old_base_backup);
    Ok(())
}

/// `pull_fork_upstream`'s logic, taking `home`/`app_data` directly and the
/// two traits as fakeable dependencies.
///
/// The merged tree and the new base snapshot are built in scratch staging
/// directories, never touching `mine_dir`/`base_dir` directly, so any
/// failure while fetching, diffing, or merging leaves the live tree and the
/// old base exactly as they were - `swap_in_pull_result` is the only place
/// that mutates them, and it does so as close to atomically as the
/// filesystem allows.
pub fn pull_fork_upstream_with(
    guard: &super::write_lease::WriteLeaseGuard,
    home: &Path,
    app_data: &Path,
    name: &str,
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
    editor: &dyn EditorOpener,
) -> Result<PullResult, String> {
    let mut registry = read_fork_registry(home)?;
    let record = registry
        .forks
        .get(name)
        .cloned()
        .ok_or_else(|| format!("`{name}` is not forked"))?;

    let store = skill_update_check::read_update_check_store(app_data);
    let owner_id = format!("owner:v1/global/{name}");
    let to_commit = match store
        .owners
        .get(&owner_id)
        .and_then(|state| state.latest_commit.clone())
    {
        Some(commit) => commit,
        None => match lookup.latest_commit(&record.repo, &record.path, None)? {
            Some((sha, _)) => sha,
            None => {
                return Err(format!(
                    "Could not determine {name}'s latest upstream commit"
                ))
            }
        },
    };

    if to_commit == record.base_commit {
        return Ok(PullResult {
            from_commit: record.base_commit,
            to_commit,
            message: Some("Already up to date".to_string()),
            ..Default::default()
        });
    }

    let mine_dir = if record.skill_dir.as_os_str().is_empty() {
        home.join(".agents").join("skills").join(name)
    } else {
        record.skill_dir.clone()
    };
    let base_dir = fork_snapshot_dir(app_data, name);
    let scratch = app_data.join("skill-studio").join("forks").join(name);
    let staging_live = scratch.join("staging-live");
    let staging_base = scratch.join("staging-base");
    for staging in [&staging_live, &staging_base] {
        if staging.exists() {
            fs::remove_dir_all(staging).map_err(|e| format!("Failed to clear scratch dir: {e}"))?;
        }
    }
    // The freshly fetched upstream tree doubles as both the "theirs" side of
    // the merge and (verbatim) the new base snapshot once the pull commits.
    fetch.fetch_skill_dir(&record.repo, &record.path, &to_commit, &staging_base)?;
    fs::create_dir_all(&staging_live)
        .map_err(|e| format!("Failed to create {}: {e}", staging_live.display()))?;
    let cleanup_staging = TempCleanup {
        paths: vec![staging_live.clone(), staging_base.clone()],
    };

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    collect_relative_files(&base_dir, &mut all_paths);
    collect_relative_files(&mine_dir, &mut all_paths);
    collect_relative_files(&staging_base, &mut all_paths);

    let mut result = PullResult {
        from_commit: record.base_commit.clone(),
        to_commit: to_commit.clone(),
        ..Default::default()
    };

    for rel in &all_paths {
        let base_bytes = fs::read(base_dir.join(rel)).ok();
        let mine_bytes = fs::read(mine_dir.join(rel)).ok();
        let theirs_bytes = fs::read(staging_base.join(rel)).ok();

        match (base_bytes, mine_bytes, theirs_bytes) {
            (None, None, Some(theirs)) => {
                write_staged(&staging_live, rel, &theirs)?;
                result.added.push(rel.clone());
            }
            (None, Some(mine), None) => {
                // Mine-only - added locally with no base or upstream copy -
                // carried forward untouched, and not counted as "unchanged"
                // since it was never compared to anything.
                write_staged(&staging_live, rel, &mine)?;
            }
            (Some(base), None, Some(theirs)) => {
                if base == theirs {
                    // Upstream never actually changed it - the local
                    // deletion wins, nothing to restore.
                } else {
                    // Upstream changed a file we deleted locally: restore it
                    // so the change isn't silently lost, but flag it.
                    write_staged(&staging_live, rel, &theirs)?;
                    result.conflicts.push(rel.clone());
                }
            }
            (Some(base), Some(mine), None) => {
                if base == mine {
                    result.removed.push(rel.clone());
                } else {
                    // Deleted upstream, but changed locally: keep mine and
                    // flag it.
                    write_staged(&staging_live, rel, &mine)?;
                    result.conflicts.push(rel.clone());
                }
            }
            (base, Some(mine), Some(theirs)) => {
                let base_eq_theirs = base.as_ref().is_some_and(|b| *b == theirs);
                let base_eq_mine = base.as_ref().is_some_and(|b| *b == mine);
                if mine == theirs {
                    write_staged(&staging_live, rel, &mine)?;
                    result.unchanged += 1;
                } else if base_eq_theirs {
                    // Mine changed, theirs didn't: keep mine as-is.
                    write_staged(&staging_live, rel, &mine)?;
                } else if base_eq_mine {
                    write_staged(&staging_live, rel, &theirs)?;
                    result.merged.push(rel.clone());
                } else {
                    let base_bytes = base.as_deref().unwrap_or(&[]);
                    if is_binary(&mine) || is_binary(base_bytes) || is_binary(&theirs) {
                        // Binary and all three differ: keep mine, flag it,
                        // never try to write text markers into it.
                        write_staged(&staging_live, rel, &mine)?;
                        result.conflicts.push(rel.clone());
                    } else {
                        // Text, and base, mine, and theirs all differ from
                        // each other: never merges - write git-style
                        // conflict markers and let the caller open the
                        // editor on it once it's swapped into place.
                        write_staged(&staging_live, rel, &write_conflict_markers(&mine, &theirs))?;
                        result.conflicts.push(rel.clone());
                    }
                }
            }
            // Deleted on both sides, or nothing anywhere: nothing to carry
            // into the merged tree.
            (Some(_) | None, None, None) => {}
        }
    }

    swap_in_pull_result(
        guard,
        home,
        app_data,
        name,
        &mine_dir,
        &base_dir,
        &staging_live,
        &staging_base,
        &to_commit,
        &mut registry,
    )?;
    drop(cleanup_staging);

    if !result.conflicts.is_empty() {
        // The markers are already on disk under `mine_dir`, and
        // `swap_in_pull_result` above already committed the registry and
        // swapped the marker file in - the pull itself is done. A failed
        // editor launch must not turn a completed pull into an `Err` (that
        // would discard `result.conflicts`, the only place the caller
        // learns markers are in SKILL.md); it's reported as a message on
        // the still-`Ok` result instead.
        let conflict_paths: Vec<PathBuf> = result
            .conflicts
            .iter()
            .map(|rel| mine_dir.join(rel))
            .collect();
        if let Err(e) = editor.open_paths(&conflict_paths) {
            let rel = &result.conflicts[0];
            result.message = Some(format!(
                "Conflict markers written to {rel}; could not open editor: {e}"
            ));
        }
    }

    Ok(result)
}

#[tauri::command]
pub async fn pull_fork_upstream(
    trace: crate::timing_log::IpcTrace,
    target: super::skill_dto::LifecycleTarget,
    app: tauri::AppHandle,
) -> Result<PullResult, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(&timing_app, trace, "pull_fork_upstream", move || {
        let refresh_state = app.state::<SkillRefreshState>();
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        let write_lease = super::write_lease::WriteLease::default();
        let guard = write_lease.try_acquire(&home)?;
        let app_data = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
        let lookup = resolve_lookup();
        let fetch = RealUpstreamFetch {
            gh_bin: skill_update_check::resolve_gh_binary()
                .ok_or_else(|| "Run Check for updates first".to_string())?,
            cache_dir: app_data.join("skill-studio").join("cache"),
        };

        let resolved = super::skill_lifecycle::resolve_fresh_lifecycle_target(
            &app,
            &refresh_state,
            &target,
            "Pull upstream",
        )?;
        let (name, _) = resolve_recorded_fork_target(&resolved.snapshot, &target, &home)?;
        let result = pull_fork_upstream_with(
            &guard,
            &home,
            &app_data,
            &name,
            &fetch,
            lookup.as_ref(),
            &RealEditorOpener,
        );
        skill_refresh::request_snapshot_rebuild(&app);
        result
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

    /// A `CommitLookup` that never expects to be called - fork/pull tests
    /// that already have a cached baseline in the update-check store must
    /// not need it.
    struct NeverCalledLookup;
    impl CommitLookup for NeverCalledLookup {
        fn latest_commit(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
        ) -> Result<Option<(String, String)>, String> {
            panic!("lookup should not have been called");
        }
    }

    /// An `EditorOpener` for tests that don't exercise a conflict: asserts
    /// it is never asked to open anything, the same guarantee
    /// `NeverCalledLookup` gives the commit lookup port.
    struct NoopEditorOpener;
    impl EditorOpener for NoopEditorOpener {
        fn open_paths(&self, paths: &[PathBuf]) -> Result<(), String> {
            assert!(paths.is_empty(), "unexpected editor open: {paths:?}");
            Ok(())
        }
    }

    /// Records every call so a conflict test can assert the editor opened
    /// on exactly the merged file's live path.
    #[derive(Default)]
    struct RecordingEditorOpener {
        opened: std::sync::Mutex<Vec<Vec<PathBuf>>>,
    }
    impl EditorOpener for RecordingEditorOpener {
        fn open_paths(&self, paths: &[PathBuf]) -> Result<(), String> {
            self.opened.lock().unwrap().push(paths.to_vec());
            Ok(())
        }
    }

    /// An `EditorOpener` that always fails, for the F2 regression: a
    /// failed editor launch must not turn a completed pull into an `Err`.
    struct FailingEditorOpener;
    impl EditorOpener for FailingEditorOpener {
        fn open_paths(&self, _paths: &[PathBuf]) -> Result<(), String> {
            Err("no editor configured".to_string())
        }
    }

    /// A fake `UpstreamFetch` that writes canned file contents, regardless
    /// of the requested commit - good enough for tests that only care about
    /// one commit's tree at a time.
    struct FakeFetch {
        files: Vec<(&'static str, &'static str)>,
    }
    impl UpstreamFetch for FakeFetch {
        fn fetch_skill_dir(
            &self,
            _repo: &str,
            _path: &str,
            _commit: &str,
            into: &Path,
        ) -> Result<(), String> {
            for (name, content) in &self.files {
                write_file(&into.join(name), content);
            }
            Ok(())
        }
    }

    fn write_file(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// F2 (unit 3.7b review round 1): `swap_in_pull_result` already
    /// committed the registry and swapped the marker file in by the time
    /// the editor is asked to open - a failing opener must keep that
    /// result and name it in `message`, not discard it as an `Err`.
    #[test]
    fn fork_pull_conflict_with_a_failing_editor_keeps_the_markers_and_names_them_or_names_the_lost_result(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(
            &home,
            &app_data,
            "find-bugs",
            &"a".repeat(40),
            "line one\nbase line\n",
        );
        write_file(
            &home.join(".agents/skills/find-bugs/SKILL.md"),
            "line one\nmine edit\n",
        );
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));
        let fetch_at_pull = FakeFetch {
            files: vec![("SKILL.md", "line one\ntheirs edit\n")],
        };
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch_at_pull,
            &NeverCalledLookup,
            &FailingEditorOpener,
        )
        .expect("a failed editor open must not turn a completed pull into an Err");

        assert_eq!(result.conflicts, vec!["SKILL.md".to_string()]);
        let message = result.message.expect("failed editor open must be named");
        assert!(message.contains("SKILL.md"), "{message}");
        assert!(message.contains("no editor configured"), "{message}");
        // The markers are on disk regardless of whether the editor opened.
        let on_disk = fs::read_to_string(home.join(".agents/skills/find-bugs/SKILL.md")).unwrap();
        assert!(on_disk.contains("<<<<<<<"), "{on_disk}");
    }

    fn seed_registry(
        home: &Path,
        app_data: &Path,
        name: &str,
        base_commit: &str,
        mine_content: &str,
    ) {
        let mut registry = read_fork_registry(home).unwrap();
        registry.forks.insert(
            name.to_string(),
            ForkRecord {
                deployment_id: String::new(),
                skill_dir: PathBuf::new(),
                forked_at: "2026-01-01T00:00:00Z".to_string(),
                origin_tool: OriginTool::Dotagents,
                origin_source: "getsentry/find-bugs".to_string(),
                repo: "getsentry/find-bugs".to_string(),
                path: "skills/find-bugs".to_string(),
                declared_ref: None,
                base_commit: base_commit.to_string(),
            },
        );
        write_fork_registry(home, &mut registry).unwrap();
        write_file(
            &fork_snapshot_dir(app_data, name).join("SKILL.md"),
            mine_content,
        );
        write_file(
            &home.join(".agents/skills").join(name).join("SKILL.md"),
            mine_content,
        );
    }

    fn seed_update_check_latest(app_data: &Path, name: &str, latest_commit: &str) {
        use super::super::skill_update_check::{GhStatus, SkillUpdateState, UpdateCheckStore};
        use std::collections::BTreeMap;
        fs::create_dir_all(app_data.join("skill-studio")).unwrap();
        let store = UpdateCheckStore {
            version: 2,
            checked_at: Some("2026-01-01T00:00:00Z".to_string()),
            gh_status: GhStatus::Ok,
            owners: BTreeMap::from([(
                format!("owner:v1/global/{name}"),
                SkillUpdateState {
                    repo: "getsentry/find-bugs".to_string(),
                    path: "skills/find-bugs".to_string(),
                    installed_commit: None,
                    latest_commit: Some(latest_commit.to_string()),
                    latest_commit_at: None,
                    checked_at: "2026-01-01T00:00:00Z".to_string(),
                    error: None,
                },
            )]),
            upstream_ahead: BTreeMap::new(),
            legacy_skills: BTreeMap::new(),
        };
        fs::write(
            app_data.join("skill-studio/update-check.json"),
            serde_json::to_string(&store).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn pull_already_up_to_date_when_commits_match() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        let commit = "a".repeat(40);
        seed_registry(&home, &app_data, "find-bugs", &commit, "same body");
        seed_update_check_latest(&app_data, "find-bugs", &commit);

        let fetch = FakeFetch { files: vec![] };
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &NoopEditorOpener,
        )
        .unwrap();
        assert_eq!(result.message.as_deref(), Some("Already up to date"));
        assert!(result.merged.is_empty() && result.conflicts.is_empty());
    }

    #[test]
    fn pull_clean_merge_takes_theirs_when_base_equals_mine() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(
            &home,
            &app_data,
            "find-bugs",
            &"a".repeat(40),
            "shared body",
        );
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "updated upstream body")],
        };
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &NoopEditorOpener,
        )
        .unwrap();

        assert_eq!(result.merged, vec!["SKILL.md".to_string()]);
        assert!(result.conflicts.is_empty());
        let mine = fs::read_to_string(home.join(".agents/skills/find-bugs/SKILL.md")).unwrap();
        assert_eq!(mine, "updated upstream body");
        // The snapshot advances to the new base commit.
        assert_eq!(
            read_fork_registry(&home).unwrap().forks["find-bugs"].base_commit,
            "b".repeat(40)
        );
    }

    /// A conflicting pull writes git-style markers directly into the file -
    /// no subprocess, never an automatic merge - and hands the caller's
    /// editor opener the exact live path the markers landed at; a failure
    /// here names the file that would have been merged silently under the
    /// deleted `git merge-file` path instead.
    #[test]
    fn fork_pull_conflict_writes_markers_and_opens_the_editor_or_names_the_merged_file() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(
            &home,
            &app_data,
            "find-bugs",
            &"a".repeat(40),
            "line one\nbase line\n",
        );
        write_file(
            &home.join(".agents/skills/find-bugs/SKILL.md"),
            "line one\nmine line\n",
        );
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "line one\ntheirs line\n")],
        };
        let editor = RecordingEditorOpener::default();
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &editor,
        )
        .unwrap();

        assert_eq!(result.conflicts, vec!["SKILL.md".to_string()]);
        let merged_path = home.join(".agents/skills/find-bugs/SKILL.md");
        let mine = fs::read_to_string(&merged_path).unwrap();
        assert!(
            mine.contains("<<<<<<< mine")
                && mine.contains("=======")
                && mine.contains(">>>>>>> theirs"),
            "expected conflict markers in {}: {mine}",
            merged_path.display()
        );
        let opened = editor.opened.lock().unwrap();
        assert_eq!(
            opened.as_slice(),
            [vec![merged_path.clone()]],
            "expected the editor to be opened once on {}: opened {opened:?}",
            merged_path.display()
        );
    }

    /// Restores a directory's permissions on drop, so a fault-injection test
    /// that locks a directory down doesn't leave the tempdir un-removable
    /// even if an assertion panics first.
    struct RestorePerms(PathBuf, std::fs::Permissions);
    impl Drop for RestorePerms {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, self.1.clone());
        }
    }

    #[test]
    fn pull_swap_failure_leaves_live_tree_base_and_registry_unchanged() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(&home, &app_data, "find-bugs", &"a".repeat(40), "body");
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        // Lock down the parent of `mine_dir` so `swap_in_pull_result`'s first
        // rename (mine -> live-backup) fails with a permission error.
        let skills_root = home.join(".agents").join("skills");
        let original_perms = std::fs::metadata(&skills_root).unwrap().permissions();
        let restore = RestorePerms(skills_root.clone(), original_perms.clone());
        let mut locked = original_perms;
        locked.set_mode(0o555);
        std::fs::set_permissions(&skills_root, locked).unwrap();

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "upstream changed it")],
        };
        let err = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &NoopEditorOpener,
        )
        .unwrap_err();
        assert!(err.contains("Failed to back up the live tree"));

        drop(restore); // restore write access before reading back through it

        assert_eq!(
            fs::read_to_string(skills_root.join("find-bugs/SKILL.md")).unwrap(),
            "body"
        );
        assert_eq!(
            fs::read_to_string(fork_snapshot_dir(&app_data, "find-bugs").join("SKILL.md")).unwrap(),
            "body"
        );
        assert_eq!(
            read_fork_registry(&home).unwrap().forks["find-bugs"].base_commit,
            "a".repeat(40)
        );
    }

    #[test]
    fn pull_added_upstream_only_file_is_added() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(&home, &app_data, "find-bugs", &"a".repeat(40), "body");
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "body"), ("NEW.md", "new upstream file")],
        };
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &NoopEditorOpener,
        )
        .unwrap();

        assert_eq!(result.added, vec!["NEW.md".to_string()]);
        assert!(home.join(".agents/skills/find-bugs/NEW.md").exists());
    }

    #[test]
    fn pull_removed_upstream_file_unchanged_locally_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(&home, &app_data, "find-bugs", &"a".repeat(40), "body");
        write_file(
            &fork_snapshot_dir(&app_data, "find-bugs").join("OLD.md"),
            "old file",
        );
        write_file(&home.join(".agents/skills/find-bugs/OLD.md"), "old file");
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "body")], // OLD.md gone upstream
        };
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &NoopEditorOpener,
        )
        .unwrap();

        assert_eq!(result.removed, vec!["OLD.md".to_string()]);
        assert!(!home.join(".agents/skills/find-bugs/OLD.md").exists());
    }

    #[test]
    fn pull_theirs_modified_mine_deleted_restores_theirs_and_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(&home, &app_data, "find-bugs", &"a".repeat(40), "body");
        write_file(
            &fork_snapshot_dir(&app_data, "find-bugs").join("SHARED.md"),
            "base",
        );
        // Deleted locally - no file at all under `mine_dir`.
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "body"), ("SHARED.md", "upstream changed it")],
        };
        let editor = RecordingEditorOpener::default();
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &editor,
        )
        .unwrap();

        assert_eq!(result.conflicts, vec!["SHARED.md".to_string()]);
        assert_eq!(
            fs::read_to_string(home.join(".agents/skills/find-bugs/SHARED.md")).unwrap(),
            "upstream changed it"
        );
        assert!(
            !editor.opened.lock().unwrap().is_empty(),
            "expected the conflict to open the editor"
        );
    }

    #[test]
    fn pull_mine_modified_theirs_deleted_keeps_mine_and_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(&home, &app_data, "find-bugs", &"a".repeat(40), "body");
        write_file(
            &fork_snapshot_dir(&app_data, "find-bugs").join("SHARED.md"),
            "base",
        );
        write_file(
            &home.join(".agents/skills/find-bugs/SHARED.md"),
            "my local edit",
        );
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "body")], // SHARED.md removed upstream
        };
        let editor = RecordingEditorOpener::default();
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &editor,
        )
        .unwrap();

        assert_eq!(result.conflicts, vec!["SHARED.md".to_string()]);
        assert_eq!(
            fs::read_to_string(home.join(".agents/skills/find-bugs/SHARED.md")).unwrap(),
            "my local edit"
        );
        assert!(
            !editor.opened.lock().unwrap().is_empty(),
            "expected the conflict to open the editor"
        );
    }

    #[test]
    fn pull_leaves_a_local_only_file_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_registry(&home, &app_data, "find-bugs", &"a".repeat(40), "body");
        write_file(
            &home.join(".agents/skills/find-bugs/NOTES.md"),
            "my private notes",
        );
        seed_update_check_latest(&app_data, "find-bugs", &"b".repeat(40));

        let fetch = FakeFetch {
            files: vec![("SKILL.md", "body")],
        };
        let result = pull_fork_upstream_with(
            &test_guard(&home),
            &home,
            &app_data,
            "find-bugs",
            &fetch,
            &NeverCalledLookup,
            &NoopEditorOpener,
        )
        .unwrap();

        assert!(!result.added.contains(&"NOTES.md".to_string()));
        assert!(!result.removed.contains(&"NOTES.md".to_string()));
        assert!(!result.conflicts.contains(&"NOTES.md".to_string()));
        assert_eq!(
            fs::read_to_string(home.join(".agents/skills/find-bugs/NOTES.md")).unwrap(),
            "my private notes"
        );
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
