// ============================================================================
// Skill Studio - core_runtime
// The desktop's first wiring onto `skill-studio-core`'s `ops` functions.
// Mirrors `apps/cli/src/main.rs`'s `build_runtime_write` and the CLI's
// unflagged default scope (`apps/cli/src/scope.rs`), so the CLI, MCP, and
// desktop share one event store and lease root on the real machine and one
// `ops` function decides the result for all three.
// ============================================================================

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::error::CoreError;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::ops::{Operation, Outcome, ResultEnvelope};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::{OpStatus, RuntimeScope};
use skill_studio_host::telemetry::CommandFailure;

use crate::timing_log::CommandError;

/// `$XDG_DATA_HOME/skill-studio`, or `~/.local/share/skill-studio` when
/// `XDG_DATA_HOME` is unset, matching the CLI's default so the CLI, MCP, and
/// desktop read and write the same history database and lease file.
///
/// `pub(crate)` so `write_lease.rs` can root every desktop write's lease
/// under the same `leases` directory `build_runtime_write` uses for park
/// and unpark, instead of a second, unrelated location.
#[cfg(test)]
pub(crate) fn data_root() -> PathBuf {
    // Unit tests swap the process-wide `HOME` while other tests run in
    // parallel, so a lease root derived from it moved or vanished mid-write
    // (ENOENT, EINVAL) and wrote into the real data folder. One fixed
    // folder for the whole test process keeps the "every writer shares
    // one lease root" behaviour the lease tests rely on.
    static TEST_DATA_ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    TEST_DATA_ROOT
        .get_or_init(|| tempfile::tempdir().unwrap().keep().join("skill-studio"))
        .clone()
}

#[cfg(not(test))]
pub(crate) fn data_root() -> PathBuf {
    data_root_for(
        std::env::var("XDG_DATA_HOME").ok().as_deref(),
        dirs::home_dir(),
    )
}

#[cfg(not(test))]
fn data_root_for(xdg_data_home: Option<&str>, home: Option<PathBuf>) -> PathBuf {
    match xdg_data_home {
        Some(xdg) if !xdg.is_empty() => PathBuf::from(xdg).join("skill-studio"),
        _ => home
            .unwrap_or_else(|| PathBuf::from("/"))
            .join(".local/share/skill-studio"),
    }
}

/// `<data_root>/history/events.sqlite3` - the one `SQLite` file every core
/// `ops` mutation (`build_runtime_write_at`, below) reads and writes
/// history through. Also the file `lib.rs`'s `open_event_store` opens for
/// the desktop's own `EventStore`, so Activity/Undo see every core mutation
/// alongside the desktop's own (`docs/flows.md`);
/// `pub` (not `pub(crate)`) so `lib.rs` can share this instead of
/// hand-deriving the same path a second way, and so
/// `tests/undo_activity_history.rs` can point its own fixture `Runtime` and
/// `EventStore` at exactly the path the real app computes, instead of a
/// second, hand-restated copy that could silently drift from it.
pub fn history_db_path(data_root: &Path) -> PathBuf {
    data_root.join("history").join("events.sqlite3")
}

/// Builds a `Runtime` wired for a mutation: the real filesystem, a real
/// file lease, a writable `SQLite` history store, and a real process
/// spawner, rooted at the host's home directory. Every desktop command that
/// calls a core `ops` function that opens a `MutationSession` (park, unpark,
/// update, and every write to come) takes its `Runtime` from here. The
/// spawner (unused by park/unpark) is what lets
/// `ops::update`'s `Dotagents`/`SkillsSh` methods shell out to `npx` - the
/// same `RealProcessSpawner` the CLI's own `build_runtime_write` wires in
/// `apps/cli/src/main.rs`.
pub fn build_runtime_write() -> Result<Runtime, String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    build_runtime_write_at(&home, &data_root())
}

/// [`build_runtime_write`], but rooted at `home` and `data_root` given
/// directly rather than read from the host, so a test can root it under a
/// tempdir `home`.
pub fn build_runtime_write_at(home: &Path, data_root: &Path) -> Result<Runtime, String> {
    // `LoginShellToolLookup::new()` reads a process-wide cache (see its own
    // doc comment): the real `$SHELL -lic` probe still runs at most once no
    // matter how many `Runtime`s this process builds (park, unpark, update -
    // once per skill in Update All -, remove, doctor, fix, undo, twice at
    // startup), not once per call here.
    let search_dirs = skill_studio_host::LoginShellToolLookup::new()
        .dirs()
        .to_vec();
    build_runtime_write_at_with_search_dirs(home, data_root, search_dirs)
}

/// This process's own `PATH`, split into directories. `pub` so test call
/// sites (`tests/undo_activity_history.rs` and unit tests) can pass
/// [`build_runtime_write_at_with_search_dirs`] a fixed, no-shell-spawn
/// answer instead of `build_runtime_write_at`'s real login-shell probe: the
/// process's own `PATH` is a smaller, honest stand-in, since it already came
/// from *some* shell (whichever launched `cargo test`).
pub fn process_path_search_dirs() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).collect()
}

/// [`build_runtime_write_at`], with `search_dirs` given directly instead of
/// resolved from the login-shell probe. `pub` so tests can pass
/// [`process_path_search_dirs`] - or a fixed fixture list - instead of
/// spawning the developer's real login shell just to build a `Runtime`.
pub fn build_runtime_write_at_with_search_dirs(
    home: &Path,
    data_root: &Path,
    search_dirs: Vec<PathBuf>,
) -> Result<Runtime, String> {
    build_runtime_for_project_at(home, data_root, search_dirs, None)
}

/// [`build_runtime_write_at_with_search_dirs`] over exactly `projects` (plus
/// global), so a scan sees the same projects as Home instead of discovering
/// its own.
pub fn build_runtime_for_projects_at(
    home: &Path,
    data_root: &Path,
    search_dirs: Vec<PathBuf>,
    projects: &[PathBuf],
) -> Result<Runtime, String> {
    build_runtime_for_project_at(home, data_root, search_dirs, Some(projects))
}

/// [`build_runtime_for_projects_at`] for this user, with the login-shell tool path.
pub(super) fn build_runtime_for_projects(projects: &[PathBuf]) -> Result<Runtime, String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    let dirs = skill_studio_host::LoginShellToolLookup::new()
        .dirs()
        .to_vec();
    build_runtime_for_projects_at(&home, &data_root(), dirs, projects)
}

/// `rt` for a command that only reads: its scan opens only the skill folders
/// that changed since the app last read them. A write, a dry run, a repair
/// proposal or a confirm step must not use it: a change is planned on facts
/// read from disk in the same call.
pub(super) fn for_read_only_command(mut rt: Runtime) -> Runtime {
    rt.ports.scan_memo = Some(super::skill_refresh::desktop_scan_memo());
    rt
}

/// An explicitly selected folder may belong to a teammate who has never opened it in an agent.
pub(super) fn build_runtime_write_in_project(project: &Path) -> Result<Runtime, String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    let dirs = skill_studio_host::LoginShellToolLookup::new()
        .dirs()
        .to_vec();
    build_runtime_for_project_at(&home, &data_root(), dirs, Some(&[project.to_owned()]))
}

fn build_runtime_for_project_at(
    home: &Path,
    data_root: &Path,
    search_dirs: Vec<PathBuf>,
    projects: Option<&[PathBuf]>,
) -> Result<Runtime, String> {
    let history_root = data_root.join("history");
    let codex_home = skill_studio_host::codex_home(home);
    let mut scope = skill_studio_host::resolve_agent_homes(
        RuntimeScope::live(home.to_path_buf(), history_root).with_codex_home(codex_home),
    );
    if let Some(projects) = projects {
        scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
            paths: projects.to_vec(),
        };
    }
    // Temp-home tests must not follow XDG_CONFIG_HOME / OPENCODE_CONFIG_DIR
    // into the real user's OpenCode folder; live home still does.
    scope.opencode_config_root = Some(match dirs::home_dir() {
        Some(real) if real == *home => skill_studio_host::opencode_config_dir(home),
        _ => skill_studio_host::opencode_config_dir_under(home),
    });
    let catalog = Arc::new(HarnessCatalog::builtin());
    scope.data_root = Some(data_root.to_path_buf());
    let lease_root = data_root.join("leases");
    let db_path = history_db_path(data_root);
    let mut ports = skill_studio_host::default_ports_with_history(lease_root, catalog, db_path);
    ports.telemetry = skill_studio_host::telemetry::port(
        skill_studio_host::telemetry::Surface::Desktop,
        env!("CARGO_PKG_VERSION"),
    );
    ports.discovery = Some(Arc::new(
        skill_studio_host::HostProjectDiscovery::for_scope(&scope),
    ));
    // A packaged `.app` launched from Finder gets `launchd`'s minimal `PATH`
    // (`/usr/bin:/bin:/usr/sbin:/sbin`), which has neither `npx` nor the
    // `node` its `#!/usr/bin/env node` shebang needs. Both ends of that
    // problem share one set of search dirs: `ports.tools` resolves `npx` for
    // `ops::install_preferences`'s detection and `ops_install_cli`'s method
    // pick, and `ports.spawner` gets the same directories so the `npx`
    // process it actually spawns (`ops::install`/`update`/`remove`'s
    // `Dotagents`/`SkillsSh` methods) can find itself and `node` too. The
    // spawner also appends this process's own `PATH`, so the lookup searches
    // that full list: the Node check must not refuse an `npx` the spawn finds.
    ports.tools = Some(Arc::new(
        skill_studio_host::PathToolLookup::with_search_dirs(
            std::env::split_paths(&skill_studio_host::child_path(&search_dirs)).collect(),
        ),
    ));
    ports.spawner = Some(Arc::new(skill_studio_host::RealProcessSpawner::for_home(
        home,
        search_dirs,
    )));
    Runtime::new(&scope, ports)
        .map(skill_studio_host::with_remotes)
        .map_err(|err| err.message)
}

/// Agent detection and the requirements checks inspect agent homes and tools.
/// They never read project skills, so avoid walking the user's session history.
pub fn build_runtime_detect() -> Result<Runtime, String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    let data = data_root();
    let tools = skill_studio_host::LoginShellToolLookup::new();
    let dirs = tools.dirs().to_vec();
    let mut runtime = build_runtime_for_projects_at(&home, &data, dirs.clone(), &[])?;
    runtime.ports.tools = Some(Arc::new(tools));
    runtime.ports.spawner = Some(Arc::new(
        skill_studio_host::RealProcessSpawner::with_search_path(dirs)
            .with_probe_cache(data.join("cache/version-probes.json")),
    ));
    Ok(runtime)
}

/// Gives later installs, updates and removals a skills CLI that starts without
/// `npx`. The refresh loop starts it once, on its own thread, after the first scan.
pub(super) fn keep_own_skills_cli() {
    let tools = skill_studio_host::LoginShellToolLookup::new();
    let spawner = skill_studio_host::RealProcessSpawner::with_search_path(tools.dirs().to_vec());
    skill_studio_host::keep_own_skills_cli(&data_root(), &tools, &spawner);
}

/// `error` with the warnings of the batch its item ran in. A batch brings
/// agent folders in step once, so no item's own answer carries the warning
/// that names a folder it could not update.
pub(crate) fn with_batch_warnings(mut error: CommandError, warnings: &[String]) -> CommandError {
    if !warnings.is_empty() {
        error.message = if error.message.is_empty() {
            warnings.join("; ")
        } else {
            format!("{}; {}", error.message, warnings.join("; "))
        };
    }
    error
}

/// Keeps the core code until the timed command sends its fixed telemetry fields.
pub(crate) fn finish_core_command<T: Outcome>(
    operation: Operation,
    rt: &Runtime,
    ctx: &OpContext,
    result: Result<T, CoreError>,
) -> Result<T, CommandError> {
    Ok(finish_core_command_reporting(operation, rt, ctx, result)?.0)
}

/// [`finish_core_command`], plus warnings the commit recorded. An install
/// that could not update a split agent folder still succeeds; the warning
/// names that folder.
pub(crate) fn finish_core_command_reporting<T: Outcome>(
    operation: Operation,
    rt: &Runtime,
    ctx: &OpContext,
    result: Result<T, CoreError>,
) -> Result<(T, Vec<String>), CommandError> {
    let failure = result
        .as_ref()
        .err()
        .map(|error| CommandFailure::from_core(error.code, error.source.as_ref(), &error.message));
    let force_restorable = result.as_ref().is_err_and(|error| error.force_restorable);
    let envelope = ResultEnvelope::from_result(operation, &rt.scope, ctx, result);
    match envelope.data {
        Some(data) if envelope.status != OpStatus::Error => Ok((data, envelope.warnings)),
        _ => {
            let Some(error) = envelope.errors.first() else {
                return Err(CommandError::from("operation failed".to_string()));
            };
            let message = if envelope.warnings.is_empty() {
                error.to_string()
            } else {
                format!("{}; {}", error, envelope.warnings.join("; "))
            };
            Err(CommandError {
                code: Some(error.code),
                force_restorable,
                message,
                failure: failure
                    .unwrap_or_else(|| CommandFailure::from_core(error.code, None, &error.message)),
            })
        }
    }
}
