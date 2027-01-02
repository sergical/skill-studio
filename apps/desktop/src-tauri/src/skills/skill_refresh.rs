// ============================================================================
// Skills Module - Background Refresh
// "Never stale, never blocks": a background std thread builds a
// `SkillSnapshot` at startup, stores it in managed state, and rebuilds it
// whenever the filesystem sources it depends on change (skill roots, plugin
// caches, the lock file, Codex config, Claude Code transcripts). Every
// command that needs the current skills reads the cached snapshot instead of
// re-scanning the filesystem on the calling thread.
// ============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use skill_studio_core::harness_switch::{Look, SettingsSeen};
use skill_studio_core::ops::WatchedRoots;
use skill_studio_core::yaml;
use skill_studio_core::{CoreError, ErrorCode};

use chrono::{DateTime, NaiveDate, Timelike, Utc};
use notify_debouncer_mini::notify::{self, RecommendedWatcher, RecursiveMode, Watcher};
use notify_debouncer_mini::{new_debouncer_opt, Config as DebounceConfig, Debouncer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use skill_studio_core::discovery_sources::DiscoverySources;
use skill_studio_core::project_repo::ProjectRepos;
use skill_studio_core::skill_health::HistoryStatus;
use skill_studio_core::skill_uses::{InvocationHeatmap, SkillInvocationStats, SkillUseFilter};
use skill_studio_core::tracked_projects::{self, TrackedProjects};
use skill_studio_host::park_event_times;
use skill_studio_host::telemetry::{CommandSpan, Trigger};
use skill_studio_host::{SkillInvocationIndex, SkillUseRefreshReport};
use tauri::{AppHandle, Emitter, Manager};

use crate::timing_log::{CommandError, CommandOutcome};

use super::agents;
use super::skill_assembly;
use super::skill_dto::{Deployment, InstalledSkill};
use super::skill_fork_registry::ForkRegistry;
use super::skill_plugin_update;
use super::skill_update_check::{self, UpdateCheckSummary};
use skill_studio_core::lock_file;

/// Event emitted on the main window whenever the snapshot is (re)built.
pub const SNAPSHOT_EVENT: &str = "skills://snapshot";

/// Group the events from a save or move. Full rescans and history indexing
/// have separate limits on how often they can run.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// Keep the old refresh rate while an editor keeps writing. The first edit
/// and folder moves (including Park and Restore) need only the short debounce.
const CONTENT_REFRESH_INTERVAL: Duration = Duration::from_millis(750);

/// How often the background loop wakes up to check the dirty flags, rather
/// than blocking indefinitely on filesystem events, so `request_skill_rescan`
/// (which only sets a flag from another thread) is picked up promptly.
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const FULL_CHECK_INTERVAL: Duration = Duration::from_mins(30);

/// How often the loop looks whether an agent's settings file changed. Many are
/// in the home or in folders above a repo, which are not watched: macOS reports
/// everything below a watched folder, and an install of 40,000 files below a
/// watched home took half a core. A look at 860 files takes 1 to 2 ms (measured
/// 2026-12-29).
const SETTINGS_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Minimum spacing between invocations-only rebuilds, so a burst of
/// transcript writes doesn't reparse and re-emit on every debounce tick.
const INVOCATIONS_REBUILD_INTERVAL: Duration = Duration::from_secs(5);

/// How long the loop waits after a failed rebuild before it tries again, so a
/// persistent failure does not rescan on every `POLL_INTERVAL` tick.
const FAILED_REBUILD_RETRY: Duration = Duration::from_secs(5);

/// After a full rebuild that took `d`, a full rebuild that the file watcher
/// queued waits until `d * 4` has passed, so watched paths that change all the
/// time (agents start and stop all day) keep full rebuilds to at most a fifth
/// of one core. A full rebuild reads every skill: 5-21 s for 529 skills and
/// 78 projects in a release build (measured 2026-11-19). Without the wait, a
/// change every few seconds kept one core busy without a stop.
const WATCHED_REBUILD_WAIT_FACTOR: u32 = 4;

/// The longest that wait gets. A rebuild that waits on another process's
/// lease takes minutes of wall time but little CPU (114 s measured), and a
/// change made outside the app must still show within this time.
const WATCHED_REBUILD_MAX_WAIT: Duration = Duration::from_mins(2);

/// How long the refresh loop waits for macOS to start watching the skill
/// folders. It normally takes under 100 ms, but `fseventsd` answers slowly on a
/// busy Mac: 302 folders took 0.05 to 8 s, and once 153 s (measured 2026-12-28).
/// Past this wait the loop scans anyway, and scans once more when the watch is
/// live, because it may have missed a change.
const WATCH_START_WAIT: Duration = Duration::from_millis(250);

/// Everything the frontend needs about installed skills, discovered
/// projects, and invocation history, built together in one background pass.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillSnapshot {
    /// Process-local publication order. Zero is reserved for snapshots read
    /// from older serialized data that predates revisions.
    #[serde(default)]
    pub revision: u64,
    /// The `revision` that last read or edited the skills. An activity refresh
    /// keeps it, so a report about the skills is not read again for a use.
    #[serde(default)]
    pub skills_revision: u64,
    pub skills: Vec<InstalledSkill>,
    /// The projects to show: each folder of `project_folders`, a git worktree as
    /// its repository, once.
    pub projects: Vec<String>,
    /// Every project folder the scan read, each worktree as its own: the
    /// choices for a change that is saved in the chosen folder.
    #[serde(default)]
    pub project_folders: Vec<String>,
    /// The repository of each of `project_folders` that is a git worktree.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_repos: BTreeMap<String, String>,
    pub invocations: Vec<SkillInvocationStats>,
    /// Agents with retained usage records, including uses of skills since removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_with_history: Option<BTreeSet<String>>,
    /// Per-agent history conditions, independent of the installed skill counts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub history_status: BTreeMap<String, HistoryStatus>,
    pub heatmap: InvocationHeatmap,
    pub scanned_at: String,
    /// The latest background update-check result - see `skill_update_check`.
    #[serde(default)]
    pub update_check: UpdateCheckSummary,
    /// Which `OpenCode` config format is present, if any - `None` when
    /// `OpenCode` isn't configured, `Some(Jsonc)` when Skill Studio can only
    /// read (not write) its per-skill disables. See
    /// `skill_studio_core::opencode_config::detect_config_kind`.
    #[serde(default)]
    pub opencode_config_kind: Option<skill_studio_core::opencode_config::OpencodeConfigKind>,
    /// True when the core scan's read budget was exceeded before every root
    /// could be reached - `skills`/`projects` may be missing entries from
    /// the roots named in `scan_observations`. See `core_scan_installed_skills`.
    #[serde(default)]
    pub scan_partial: bool,
    /// Human-readable notes about roots the scan could not reach, each
    /// prefixed by a display of the root it is about.
    #[serde(default)]
    pub scan_observations: Vec<String>,
    /// Path prefixes this run could not read: whole roots, or single skill
    /// directories whose SKILL.md was unreadable. `rebuild_snapshot_now`
    /// folds a partial scan's carried-over deployments against them, and the
    /// partial-scan banner counts them as locations.
    #[serde(default)]
    pub unread_roots: Vec<PathBuf>,
    /// The folders macOS keeps this app out of (`Desktop`, `Documents`,
    /// `Downloads`) that hold one of `unread_roots` or a tracked pattern such
    /// as `~/Documents/*`. The user can allow each one in System Settings.
    /// See `blocked_privacy_folders`.
    #[serde(default)]
    pub blocked_folders: Vec<String>,
}

/// One filesystem path the background watcher should track, and whether
/// `notify` should watch it recursively.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WatchPath {
    pub path: PathBuf,
    pub recursive: bool,
}

/// Managed Tauri state, shared between the background refresh thread and
/// every command that can trigger or read a rebuild. Cheap to clone: every
/// field is an `Arc` (or a small owned `PathBuf`), so the background thread
/// works off its own clone rather than borrowing the managed instance.
#[derive(Clone)]
pub struct SkillRefreshState {
    pub snapshot: Arc<RwLock<Option<SkillSnapshot>>>,
    /// Serializes skill-folder reads and snapshot publication. Invocation
    /// indexing runs outside this mutex.
    rebuild_lock: Arc<Mutex<WatchedRoots>>,
    /// The agents' settings that the last full rebuild looked at.
    settings_seen: Arc<RwLock<Arc<SettingsSeen>>>,
    full_check_requested: Arc<AtomicBool>,
    check_on_focus_after_sleep: Arc<AtomicBool>,
    /// Something that can affect the skills list, project list, or plugin
    /// caches changed; the next rebuild should be a full one.
    skills_dirty: Arc<AtomicBool>,
    /// A Claude Code transcript changed; the next rebuild only needs to
    /// refresh the invocation index, not rescan skill directories.
    invocations_dirty: Arc<AtomicBool>,
    /// First pass or a byte-limited read that made progress, independent of watcher traffic.
    catching_up: Arc<AtomicBool>,
    invocation_index: Arc<Mutex<SkillInvocationIndex>>,
    /// The (UTC date, hour) of the last snapshot rebuild - full or
    /// invocations-only. The refresh loop compares this against the current
    /// hour on every tick so the wall-clock-dependent invocation windows in
    /// `SkillInvocationIndex::stats_at` (24h/7d/14d/30d, `by_day`) get rebuilt on
    /// an hour boundary even when nothing on disk changed.
    last_built_hour: Arc<Mutex<Option<(NaiveDate, u32)>>>,
    /// The hour of the last successful save of `invocation_index`. `None` at
    /// launch and after a failed save, so the next history pass saves.
    last_saved_hour: Arc<Mutex<Option<(NaiveDate, u32)>>>,
    cache_path: PathBuf,
    /// `<app data dir>/skill-studio/update-check.json`, where
    /// `skill_update_check` persists its result - read on every full rebuild
    /// to fill `has_update`/`update_check`.
    update_check_path: PathBuf,
}

impl SkillRefreshState {
    fn history_delay(&self) -> Duration {
        if self.catching_up.load(Ordering::SeqCst) {
            POLL_INTERVAL
        } else {
            INVOCATIONS_REBUILD_INTERVAL
        }
    }

    pub(crate) fn window_focused(&self) {
        if self
            .check_on_focus_after_sleep
            .swap(false, Ordering::SeqCst)
        {
            self.full_check_requested.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn update_check_projects(&self, home: &Path) -> Result<Vec<PathBuf>, String> {
        self.snapshot
            .read()
            .ok()
            .and_then(|snapshot| {
                snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.project_folders.clone())
            })
            .map_or_else(
                || effective_project_paths(home),
                |projects| Ok(projects.into_iter().map(PathBuf::from).collect()),
            )
    }

    /// True when something that can affect the skills list, project list, or
    /// plugin caches changed since the last rebuild and the background loop
    /// hasn't picked it up yet - see `get_installed_skills`, which uses this
    /// to decide whether the published snapshot is safe to read as-is.
    pub(crate) fn is_skills_dirty(&self) -> bool {
        self.skills_dirty.load(Ordering::SeqCst)
    }

    /// Mark the next rebuild as full - the responsive path a mutation command
    /// takes instead of an inline `rebuild_snapshot_now`. Equivalent to
    /// `request_skill_rescan`, just callable on the state directly rather
    /// than through Tauri IPC.
    pub(crate) fn mark_skills_dirty(&self) {
        self.skills_dirty.store(true, Ordering::SeqCst);
    }

    /// Queues a full rebuild when a settings file changed since the last one
    /// read it. A scan that runs now reads them itself.
    fn check_settings(&self, rebuild: &mut WatchedRebuildGate) {
        let seen = self.settings_seen.read().map(|seen| seen.clone());
        let (Ok(seen), true) = (seen, self.rebuild_lock.try_lock().is_ok()) else {
            return;
        };
        if let Some(path) = seen.changed(&skill_studio_host::RealFs::new()) {
            if rebuild.queue() {
                eprintln!("skill refresh: full rebuild queued by {}", path.display());
            }
        }
    }

    /// Record that a rebuild just completed at `now`, so `is_hour_stale`
    /// doesn't immediately fire again for the same hour.
    fn mark_built_at(&self, now: DateTime<Utc>) {
        if let Ok(mut guard) = self.last_built_hour.lock() {
            *guard = Some(hour_key(now));
        }
    }

    /// True when the wall-clock hour has moved on since the last rebuild (or
    /// there's never been one), meaning the rolling invocation windows in
    /// `stats()` may now be stale even though nothing on disk changed.
    fn is_hour_stale(&self, now: DateTime<Utc>) -> bool {
        self.last_built_hour
            .lock()
            .map_or(true, |guard| *guard != Some(hour_key(now)))
    }
}

#[cfg(test)]
impl SkillRefreshState {
    /// A state seeded with `snapshot` and otherwise-empty fields, for a test
    /// that drives `patch_snapshot`/`patch_snapshot_and_emit` without a
    /// running Tauri app - `init` needs a real `AppHandle` to resolve
    /// `app_data_dir`, which a plain unit test doesn't have.
    pub(crate) fn fixture(snapshot: SkillSnapshot) -> Self {
        Self {
            snapshot: Arc::new(RwLock::new(Some(snapshot))),
            rebuild_lock: Arc::default(),
            settings_seen: Arc::default(),
            full_check_requested: Arc::default(),
            check_on_focus_after_sleep: Arc::default(),
            skills_dirty: Arc::new(AtomicBool::new(false)),
            invocations_dirty: Arc::new(AtomicBool::new(false)),
            catching_up: Arc::default(),
            invocation_index: Arc::new(Mutex::new(SkillInvocationIndex::default())),
            last_built_hour: Arc::new(Mutex::new(None)),
            last_saved_hour: Arc::default(),
            cache_path: PathBuf::new(),
            update_check_path: PathBuf::new(),
        }
    }
}

/// The (UTC date, hour) `now` falls in, used to detect an hour boundary
/// crossing between refresh-loop ticks.
fn hour_key(now: DateTime<Utc>) -> (NaiveDate, u32) {
    (now.date_naive(), now.hour())
}

/// Start the background refresh thread and return the state to register
/// with `tauri::Builder::manage`. When the data folder is blocked
/// (`data_folder_writable` is false), skips the legacy-cache cleanup, the
/// cache load, and the loop itself - every one of those touches
/// `app_data_dir`, and the blocking screen means nothing reads
/// `state.snapshot` in a way that matters.
pub fn init(app: &AppHandle, launched: Instant) -> SkillRefreshState {
    let writable = super::data_folder_status::data_folder_writable(app);
    let cache_path = invocation_cache_path(app);

    let state = SkillRefreshState {
        snapshot: Arc::new(RwLock::new(None)),
        rebuild_lock: Arc::default(),
        settings_seen: Arc::default(),
        full_check_requested: Arc::default(),
        check_on_focus_after_sleep: Arc::default(),
        skills_dirty: Arc::new(AtomicBool::new(false)),
        invocations_dirty: Arc::new(AtomicBool::new(false)),
        catching_up: Arc::default(),
        invocation_index: Arc::new(Mutex::new(SkillInvocationIndex::default())),
        last_built_hour: Arc::new(Mutex::new(None)),
        last_saved_hour: Arc::default(),
        cache_path,
        update_check_path: skill_update_check::update_check_path(
            &app.path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from(".")),
        ),
    };

    if writable {
        let app_handle = app.clone();
        let cache_app = app.clone();
        let loop_state = state.clone();
        spawn_refresh_initialization(
            loop_state,
            move |path| {
                let old_cache = path.with_file_name("skill-invocations.json");
                if let Err(error) = std::fs::remove_file(&old_cache) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        crate::timing_log::record_background_error(
                            &cache_app,
                            "remove_old_invocation_cache",
                            CoreError::io(&old_cache, error),
                        );
                    }
                }
                SkillInvocationIndex::load_or_empty(path)
            },
            move |state| run_refresh_loop(app_handle, state, launched),
        );
    }

    state
}

fn spawn_refresh_initialization(
    state: SkillRefreshState,
    load: impl FnOnce(&Path) -> SkillInvocationIndex + Send + 'static,
    run: impl FnOnce(SkillRefreshState) + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let index = load(&state.cache_path);
        *state
            .invocation_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = index;
        run(state);
    })
}

/// Instant read of the current snapshot from managed state.
#[tauri::command]
pub async fn get_skill_snapshot(
    trace: crate::timing_log::IpcTrace,
    state: tauri::State<'_, SkillRefreshState>,
    app: tauri::AppHandle,
) -> Result<Option<SkillSnapshot>, String> {
    let snapshot = state.snapshot.clone();
    crate::timing_log::time_command_blocking(&app, trace, "get_skill_snapshot", move || {
        snapshot
            .read()
            .map(|guard| guard.clone())
            .map_err(|error| format!("snapshot lock poisoned: {error}"))
    })
    .await
}

/// Wait for a rebuild so the caller receives any failure.
#[tauri::command]
pub async fn request_skill_rescan(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "request_skill_rescan",
        move || {
            let state = app.state::<SkillRefreshState>();
            rebuild_snapshot_now(&app, &state).map(|_| ())
        },
    )
    .await
}

/// Rebuild the snapshot now and return it. A caller that needs the scan that
/// follows its own write uses this: a revision bump alone is not proof of a
/// rescan, because patches (`patch_snapshot`, name reconciliation, invocation
/// rebuilds) bump it without reading skill folders. `rebuild_lock` makes the
/// scan start after the caller's write; other listeners get the snapshot
/// through `SNAPSHOT_EVENT` as usual.
#[tauri::command(async)]
pub async fn rescan_skills_now(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<SkillSnapshot, String> {
    let timing_app = app.clone();
    crate::timing_log::time_core_command_blocking(
        &timing_app,
        trace,
        "rescan_skills_now",
        move || {
            let state = app.state::<SkillRefreshState>();
            rebuild_snapshot_now(&app, &state)
        },
    )
    .await
}

/// Mark the next rebuild as full, from a caller (`skill_update_check`) that
/// only has an `AppHandle`, not a `tauri::State`. A no-op before
/// `SkillRefreshState` is managed (there's nothing to rebuild yet).
pub fn request_snapshot_rebuild(app: &AppHandle) {
    if let Some(state) = app.try_state::<SkillRefreshState>() {
        state.mark_skills_dirty();
    }
}

/// True when `path` is the same directory as `home` - the global scope, not
/// a project. Compares canonicalized paths so `~` vs. its resolved form (or
/// a trailing slash) still matches; falls back to a direct comparison when
/// either side can't be canonicalized (e.g. a path that doesn't exist yet).
fn is_home_directory(path: &Path, home: &Path) -> bool {
    match (std::fs::canonicalize(path), std::fs::canonicalize(home)) {
        (Ok(p), Ok(h)) => p == h,
        _ => path == home,
    }
}

/// Drops any path in `paths` that is `home` - the global scope, not a
/// project, even though it can contain `.claude/skills` etc. - keeping the
/// rest. A single legacy home-dir entry (e.g. from a persisted project list)
/// shouldn't disable every other path in the same batch. Pulled out of
/// `register_skill_projects` so it's testable without a `tauri::State`.
fn drop_home_directory_from_batch(paths: Vec<String>, home: &Path) -> Vec<String> {
    paths
        .into_iter()
        .filter(|path| {
            let keep = !is_home_directory(Path::new(path), home);
            if !keep {
                eprintln!("[register_skill_projects] dropping home directory from batch: {path}");
            }
            keep
        })
        .collect()
}

/// Read one field of `<home>/.agents/skill-studio.json`, apply `change` to
/// it, and write the registry back only if `change` actually altered it - so
/// a repeated add/remove/toggle doesn't touch the file's mtime or disturb a
/// concurrent writer for no reason. Strict like `read_fork_registry`: a
/// malformed file is an `Err` and is left byte-for-byte unchanged, never
/// silently treated as empty.
fn update_registry_section<T: Clone + PartialEq>(
    home: &Path,
    section: fn(&mut ForkRegistry) -> &mut T,
    mut change: impl FnMut(&mut T),
) -> Result<(T, bool), String> {
    super::skill_fork_registry::update_fork_registry(home, |registry| {
        let before = section(registry).clone();
        change(section(registry));
        let changed = *section(registry) != before;
        (section(registry).clone(), changed)
    })
}

fn update_tracked_projects(
    home: &Path,
    mut change: impl FnMut(&mut TrackedProjects),
) -> Result<(TrackedProjects, bool), String> {
    let (projects, changed) = update_registry_section(
        home,
        |registry| &mut registry.projects,
        |saved| {
            let was_present = saved.is_some();
            let mut projects = saved.take().unwrap_or_default();
            change(&mut projects);
            *saved = (was_present || !projects.is_empty()).then_some(projects);
        },
    )?;
    Ok((projects.unwrap_or_default(), changed))
}

/// The saved project lists, straight off disk - unlike the other three
/// commands here, this doesn't change anything, so it uses the strict
/// `read_fork_registry` directly rather than going through
/// `update_registry_section`.
#[tauri::command]
pub async fn get_tracked_projects(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<TrackedProjects, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "get_tracked_projects",
        move || {
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            Ok(super::skill_fork_registry::read_fork_registry(&home)?
                .projects
                .unwrap_or_default())
        },
    )
    .await
}

/// Runs each incoming path through `tracked_projects::entry_to_save`,
/// returning the values to store or the first error - so a picker path
/// (already absolute and existing) keeps working unchanged while a typed
/// path or `*` pattern is checked the same way the Settings form checks it.
fn validate_projects_to_save(
    fs: &dyn skill_studio_core::ports::ScopeFs,
    home: &Path,
    paths: Vec<String>,
) -> Result<Vec<PathBuf>, String> {
    paths
        .into_iter()
        .map(|path| tracked_projects::entry_to_save(fs, home, &path))
        .collect()
}

/// Register project paths the caller cares about (e.g. one the user just
/// opened, or one typed by hand as a plain path or a `*` pattern) so every
/// surface - not just this process - always includes them, even though
/// `skill_studio_host::discover_skill_projects` hasn't found them via a
/// Codex/Claude Code config yet. The first invalid entry
/// (`validate_projects_to_save`) aborts the whole batch before anything is
/// saved. Returns the saved lists; a full rebuild follows on the background
/// thread when they changed.
#[tauri::command]
pub async fn register_skill_projects(
    trace: crate::timing_log::IpcTrace,
    paths: Vec<String>,
    app: tauri::AppHandle,
) -> Result<TrackedProjects, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "register_skill_projects",
        move || {
            let state = app.state::<SkillRefreshState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let valid = drop_home_directory_from_batch(paths, &home);
            let to_save = validate_projects_to_save(&skill_studio_host::RealFs, &home, valid)?;
            let (projects, changed) =
                update_tracked_projects(&home, |tracked| tracked.track(to_save.clone()))?;
            if changed {
                state.mark_skills_dirty();
            }
            Ok(projects)
        },
    )
    .await
}

/// Stop tracking a project folder ("Stop tracking" in the sidebar) and record
/// the exclusion, so discovery cannot offer it again. Returns the saved lists;
/// a full rebuild follows on the background thread when they changed.
#[tauri::command]
pub async fn unregister_skill_project(
    trace: crate::timing_log::IpcTrace,
    path: String,
    app: tauri::AppHandle,
) -> Result<TrackedProjects, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "unregister_skill_project",
        move || {
            let state = app.state::<SkillRefreshState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let (projects, changed) =
                update_tracked_projects(&home, |tracked| tracked.untrack(Path::new(&path)))?;
            if changed {
                state.mark_skills_dirty();
            }
            Ok(projects)
        },
    )
    .await
}

/// "Remove" for a folder the user added by hand; unlike `unregister_skill_project`
/// it records no exclusion, so discovery can offer the folder again if it
/// later finds it in a harness's own history. Returns the saved lists; a full
/// rebuild follows on the background thread when they changed.
#[tauri::command]
pub async fn remove_skill_project(
    trace: crate::timing_log::IpcTrace,
    path: String,
    app: tauri::AppHandle,
) -> Result<TrackedProjects, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "remove_skill_project",
        move || {
            let state = app.state::<SkillRefreshState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let (projects, changed) =
                update_tracked_projects(&home, |tracked| tracked.forget(Path::new(&path)))?;
            if changed {
                state.mark_skills_dirty();
            }
            Ok(projects)
        },
    )
    .await
}

/// One-time migration from the desktop's old `localStorage`-only lists: track
/// `added` and untrack `excluded` in a single write, so a caller doesn't leave
/// the file in a half-migrated state if it's interrupted partway. Returns the
/// saved lists; a full rebuild follows on the background thread when they
/// changed.
#[tauri::command]
pub async fn import_tracked_projects(
    trace: crate::timing_log::IpcTrace,
    added: Vec<String>,
    excluded: Vec<String>,
    app: tauri::AppHandle,
) -> Result<TrackedProjects, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "import_tracked_projects",
        move || {
            let state = app.state::<SkillRefreshState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let added = drop_home_directory_from_batch(added, &home);
            let (projects, changed) = update_tracked_projects(&home, |tracked| {
                tracked.track(added.iter().map(|path| PathBuf::from(path.as_str())));
                for path in &excluded {
                    tracked.untrack(Path::new(path));
                }
            })?;
            if changed {
                state.mark_skills_dirty();
            }
            Ok(projects)
        },
    )
    .await
}

/// One discovery harness's on/off switch, as Settings shows it. `enabled:
/// false` means project discovery no longer reads that harness's own project
/// history (Codex's `config.toml`, Claude Code's transcripts, ...) when
/// looking for folders to add.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct DiscoverySourceSetting {
    pub harness: String,
    pub enabled: bool,
}

/// `sources` mapped to one [`DiscoverySourceSetting`] per harness, in
/// `discovery_harnesses`' display order.
fn discovery_source_settings(sources: &DiscoverySources) -> Vec<DiscoverySourceSetting> {
    skill_studio_host::discovery_harnesses()
        .map(|harness| DiscoverySourceSetting {
            harness: harness.to_string(),
            enabled: sources.is_enabled(harness),
        })
        .collect()
}

/// The saved discovery switches, straight off disk - like `get_tracked_projects`,
/// this doesn't change anything, so it uses the strict `read_fork_registry`
/// directly rather than going through `update_registry_section`.
#[tauri::command]
pub async fn get_discovery_sources(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<Vec<DiscoverySourceSetting>, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "get_discovery_sources",
        move || {
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            Ok(discovery_source_settings(
                &super::skill_fork_registry::read_fork_registry(&home)?.discovery,
            ))
        },
    )
    .await
}

/// Validate `harness`, flip its switch, and re-read the settings - the
/// testable half of `set_discovery_source`, taking `home` directly so a test
/// doesn't need Tauri state.
fn set_discovery_source_at(
    home: &Path,
    harness: &str,
    enabled: bool,
) -> Result<(Vec<DiscoverySourceSetting>, bool), String> {
    if !skill_studio_host::discovery_harnesses().any(|known| known == harness) {
        return Err(format!("Unknown discovery source: {harness}"));
    }
    let (sources, changed) = update_registry_section(
        home,
        |registry| &mut registry.discovery,
        |sources| sources.set(harness, enabled),
    )?;
    Ok((discovery_source_settings(&sources), changed))
}

/// Switch one discovery harness on or off (Settings' per-source toggle).
/// Returns the saved switches; a full rebuild follows on the background
/// thread when the switch actually changed, and its snapshot drops or regains
/// the folders only that harness's history named.
#[tauri::command(async)]
pub async fn set_discovery_source(
    trace: crate::timing_log::IpcTrace,
    harness: String,
    enabled: bool,
    app: tauri::AppHandle,
) -> Result<Vec<DiscoverySourceSetting>, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "set_discovery_source",
        move || {
            let state = app.state::<SkillRefreshState>();
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let (settings, changed) = set_discovery_source_at(&home, &harness, enabled)?;
            if changed {
                state.mark_skills_dirty();
            }
            Ok(settings)
        },
    )
    .await
}

/// The shared home lease a full rebuild needs. When a write holds it past the
/// wait, the rebuild gives up, and skills go dirty again: the refresh loop
/// clears the flag before it rebuilds, and an error alone would leave the
/// snapshot stale until some later file event.
fn acquire_rebuild_lease(
    lease: &super::write_lease::WriteLease,
    state: &SkillRefreshState,
    home: &Path,
    projects: &[PathBuf],
) -> Result<super::write_lease::ScanLeaseGuard, CommandError> {
    lease
        .acquire_scan_lease(home, projects)
        .inspect_err(|_| state.mark_skills_dirty())
}

fn try_rebuild_lock(
    state: &SkillRefreshState,
    scan_lease: super::write_lease::ScanLeaseGuard,
) -> Result<
    Option<(
        super::write_lease::ScanLeaseGuard,
        std::sync::MutexGuard<'_, WatchedRoots>,
    )>,
    String,
> {
    match state.rebuild_lock.try_lock() {
        Ok(guard) => Ok(Some((scan_lease, guard))),
        Err(std::sync::TryLockError::WouldBlock) => {
            drop(scan_lease);
            drop(
                state
                    .rebuild_lock
                    .lock()
                    .map_err(|error| format!("rebuild lock poisoned: {error}"))?,
            );
            Ok(None)
        }
        Err(std::sync::TryLockError::Poisoned(error)) => {
            Err(format!("rebuild lock poisoned: {error}"))
        }
    }
}

fn activity_sources(home: &Path) -> Result<DiscoverySources, String> {
    let registry = super::skill_fork_registry::read_fork_registry(home)?;
    let mut sources = registry.discovery;
    if let Some(choice) = registry.harnesses {
        for harness in skill_studio_host::discovery_harnesses() {
            if !choice.kept.iter().any(|kept| kept == harness) {
                sources.set(harness, false);
            }
        }
    }
    Ok(sources)
}

fn activity_sources_or_disabled(home: &Path) -> DiscoverySources {
    activity_sources(home).unwrap_or_else(|error| {
        eprintln!("skill refresh: could not read activity sources: {error}");
        let mut sources = DiscoverySources::default();
        for harness in skill_studio_host::discovery_harnesses() {
            sources.set(harness, false);
        }
        sources
    })
}

/// Build a full snapshot right now on the calling thread, store it, and emit
/// `SNAPSHOT_EVENT`. Used both by the background loop's full-rebuild path and
/// by commands that need the caller's next read to see fresh data (a new
/// project's skills, or the result of an install/remove/update). Blocks on
/// `rebuild_lock` so it never overlaps another rebuild. On error the
/// previous snapshot is left in place.
pub(crate) fn rebuild_snapshot_now(
    app: &AppHandle,
    state: &SkillRefreshState,
) -> Result<SkillSnapshot, CommandError> {
    if let Some(state) = app.try_state::<super::data_folder_status::DataFolderStatusState>() {
        if let Some(message) = state.0.lock().map_err(|error| error.to_string())?.clone() {
            return Err(CommandError::with_code(
                skill_studio_core::error::ErrorCode::InvalidScope,
                message,
            ));
        }
    }
    super::background_work::run(app, super::background_work::BackgroundWorker::Scan, || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        rebuild_snapshot_at(&home, state, |built| {
            app.emit(SNAPSHOT_EVENT, built)
                .map_err(|error| format!("failed to emit {SNAPSHOT_EVENT}: {error}"))
        })
    })
}

/// Brings agent folders that were converted to one link per skill in step
/// with the Universal folder before a rescan reads them, so a skill added
/// or removed there outside Skill Studio reaches those agents too. Skipped
/// on a thread that already holds a lease (a command rescanning under its
/// own write): the core lease does not nest, and that write's own commit
/// runs the same pass.
fn reconcile_converted_folders(home: &Path, data: &Path, projects: Option<&[PathBuf]>) {
    use super::core_runtime;
    if super::write_lease::current_thread_holds_home_lease() {
        return;
    }
    let ctx = skill_studio_core::ports::OpContext::uncancellable(
        skill_studio_core::identity::CorrelationId(ulid::Ulid::generate().to_string()),
    );
    let run = || {
        let dirs = core_runtime::process_path_search_dirs();
        let rt = if let Some(paths) = projects {
            core_runtime::build_runtime_for_projects_at(home, data, dirs, paths)?
        } else {
            // The journal lists every split folder, including project folders.
            // Skip discovery only when it proves there's nothing to reconcile.
            if let Ok(local) =
                core_runtime::build_runtime_for_projects_at(home, data, dirs.clone(), &[])
            {
                if matches!(has_split_folders(&local), Ok(false)) {
                    return Ok(());
                }
            }
            // A targeted edit has only the old snapshot. Resolve the current
            // project scope again before allowing any link writes.
            core_runtime::build_runtime_write_at_with_search_dirs(home, data, dirs)?
        };
        skill_studio_core::ops_materialize::reconcile(&rt, &ctx).map_err(|error| error.to_string())
    };
    if let Err(error) = run() {
        eprintln!("skill refresh: converted agent folders were not reconciled: {error}");
    }
    for warning in ctx.take_warnings() {
        eprintln!("skill refresh: {warning}");
    }
}

fn has_split_folders(rt: &skill_studio_core::ports::Runtime) -> Result<bool, CoreError> {
    use skill_studio_core::ports::HistoryAccess;
    let Some(store) = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)?
    else {
        return Ok(false);
    };
    Ok(!store.converted_roots()?.is_empty())
}

pub(crate) fn rebuild_snapshot_at(
    home: &Path,
    state: &SkillRefreshState,
    publish: impl FnOnce(&SkillSnapshot) -> Result<(), String>,
) -> Result<SkillSnapshot, CommandError> {
    rebuild_watched_snapshot_at(home, state, None, publish)
}

fn rebuild_watched_snapshot_at(
    home: &Path,
    state: &SkillRefreshState,
    changed: Option<&BTreeSet<PathBuf>>,
    publish: impl FnOnce(&SkillSnapshot) -> Result<(), String>,
) -> Result<SkillSnapshot, CommandError> {
    let mut seen = SettingsSeen::default();
    let mut resolve_projects = || match changed {
        Some(_) => state.update_check_projects(home),
        None => project_paths_looking(home, &mut |path| {
            seen.look(&skill_studio_host::RealFs::new(), path);
        }),
    };
    let mut projects = resolve_projects()?;
    reconcile_converted_folders(
        home,
        &super::core_runtime::data_root(),
        changed.is_none().then_some(projects.as_slice()),
    );
    let (scan_lease, mut roots) = loop {
        let scan_lease = acquire_rebuild_lease(
            &super::write_lease::WriteLease::default(),
            state,
            home,
            &projects,
        )?;
        if let Some((lease, guard)) = try_rebuild_lock(state, scan_lease)? {
            break (lease, guard);
        }
        projects = resolve_projects()?;
    };
    roots.settings = changed.is_none().then_some(seen);

    // Captured once and threaded through stats/heatmap/scanned_at/mark_built_at
    // below, so a rebuild that straddles an hour boundary doesn't record the
    // new hour against cutoffs computed for the old one.
    let now = Utc::now();
    rebuild_snapshot_with(
        state,
        now,
        changed.is_none(),
        |previous| {
            let (mut built, _) = build_snapshot_releasing(
                home,
                None,
                BuildPaths {
                    cache_path: &state.cache_path,
                    update_check_path: &state.update_check_path,
                },
                now,
                Some(scan_lease),
                Some(ManagedScan {
                    projects,
                    roots: &mut roots,
                    changed,
                    previous,
                }),
                || {},
            )?;
            if let (Some(seen), Ok(mut last)) = (roots.settings.take(), state.settings_seen.write())
            {
                *last = Arc::new(seen);
            }
            if previous.is_none() {
                let sources = activity_sources_or_disabled(home);
                built.history_status = skill_studio_host::discovery_harnesses()
                    .filter(|id| sources.is_enabled(id) && skill_studio_host::has_usage_reader(id))
                    .map(|id| (id.to_owned(), HistoryStatus::Indexing))
                    .collect();
                // Never wait for a history reader while holding the skill scan lock.
                if let Ok(index) = state.invocation_index.try_lock() {
                    if index.can_preview(home, &sources) {
                        let known_skills = built.skills.iter().map(|s| s.name.clone()).collect();
                        let repos = index.project_repos(home, &built.project_folders);
                        let filter = SkillUseFilter {
                            known_skills: &known_skills,
                            sources: &sources,
                            repos: &repos,
                        };
                        let (invocations, agents) = index.stats_with_history_at(now, &filter);
                        built.invocations = invocations;
                        built.agents_with_history = Some(agents);
                        built.heatmap = index.heatmap_at(now, &filter);
                    }
                }
                state.catching_up.store(true, Ordering::SeqCst);
            }
            Ok(built)
        },
        publish,
    )
    .map_err(CommandError::from)
}

fn rebuild_snapshot_with(
    state: &SkillRefreshState,
    now: DateTime<Utc>,
    full: bool,
    build: impl FnOnce(Option<&SkillSnapshot>) -> Result<SkillSnapshot, String>,
    publish: impl FnOnce(&SkillSnapshot) -> Result<(), String>,
) -> Result<SkillSnapshot, String> {
    let previous = state
        .snapshot
        .read()
        .map_err(|error| format!("snapshot lock poisoned: {error}"))?
        .clone();
    let mut built = build(previous.as_ref())?;
    let mut reindex = full || previous.is_none();
    if let Some(previous) = previous {
        if built.scan_partial {
            built = merge_partial_scan_snapshot(built, &previous);
        }
        reindex |= built
            .skills
            .iter()
            .map(|s| &s.name)
            .ne(previous.skills.iter().map(|s| &s.name));
        built.invocations = previous.invocations;
        built.agents_with_history = previous.agents_with_history;
        built.history_status = previous.history_status;
        built.heatmap = previous.heatmap;
    }
    if reindex {
        state.invocations_dirty.store(true, Ordering::SeqCst);
    }
    if !full && built.scan_partial {
        state.mark_skills_dirty();
    }

    let built = store_skill_snapshot(state, built)?;
    publish(&built)?;
    if reindex {
        state.mark_built_at(now);
    }
    Ok(built)
}

/// A partial scan (`built.scan_partial`) keeps whatever `ops::scan` managed
/// to read this run, but the roots it could not read contribute nothing on
/// their own - called from `rebuild_snapshot_now`, before the freshly built
/// snapshot is published, to fold the previous snapshot's skills back in,
/// scoped to `built.unread_roots`, so a transient failure (a lease held
/// elsewhere, one unreadable root) never makes the published list shrink for
/// a root this run never looked at, while a root it did read stays a source
/// of truth: a skill genuinely removed there disappears.
///
/// Deliberately not part of `store_skill_snapshot`: that function also backs
/// `patch_snapshot_and_emit`, whose `built` is a clone of the current
/// snapshot with a caller's edit already applied - merging there would let a
/// stale, pre-edit row from the same clone silently resurrect what the edit
/// just removed.
fn merge_partial_scan_snapshot(
    mut built: SkillSnapshot,
    previous: &SkillSnapshot,
) -> SkillSnapshot {
    built.skills = merge_partial_scan_skills(built.skills, &previous.skills, &built.unread_roots);
    built
}

/// True when `path` sits under one of `unread_roots` (or equals one, though a
/// root is never itself a skill directory).
fn under_an_unread_root(path: &Path, unread_roots: &[PathBuf]) -> bool {
    unread_roots.iter().any(|root| path.starts_with(root))
}

/// Fold `previous`'s deployments back into `built`, scoped to `unread_roots`:
/// a previous deployment survives only when its path sits under a root this
/// run could not read. `built`'s own rows always win for what they found -
/// a deployment under a root this run *did* read is this run's freshest
/// truth, dropped or kept exactly as this run found it.
fn merge_partial_scan_skills(
    built: Vec<InstalledSkill>,
    previous: &[InstalledSkill],
    unread_roots: &[PathBuf],
) -> Vec<InstalledSkill> {
    let mut by_name: BTreeMap<String, InstalledSkill> = built
        .into_iter()
        .map(|skill| (skill.name.clone(), skill))
        .collect();

    for previous_skill in previous {
        let retained: Vec<Deployment> = previous_skill
            .deployments
            .iter()
            .filter(|deployment| under_an_unread_root(Path::new(&deployment.path), unread_roots))
            .cloned()
            .collect();
        if retained.is_empty() {
            // Either a fresh row already covers this skill on its own (the
            // usual case: this run re-read every root it deployed to), or
            // the skill genuinely no longer exists under any root this run
            // could read - the list converging on a real deletion.
            continue;
        }
        if let Some(fresh) = by_name.get_mut(&previous_skill.name) {
            let mut seen: BTreeSet<String> =
                fresh.deployments.iter().map(|d| d.path.clone()).collect();
            let kept: Vec<Deployment> = retained
                .into_iter()
                .filter(|d| seen.insert(d.path.clone()))
                .collect();
            // This run did not read those copies, so their problems are the
            // last scan's; settle_snapshot_health drops any that no longer fit.
            fresh.health.problems.extend(
                previous_skill
                    .health
                    .problems
                    .iter()
                    .filter(|p| {
                        p.copy
                            .as_ref()
                            .is_some_and(|id| kept.iter().any(|d| d.id == id.as_str()))
                    })
                    .cloned(),
            );
            fresh
                .health
                .readers
                .extend(previous_skill.health.readers.iter().cloned());
            fresh.deployments.extend(kept);
        } else {
            let mut row = previous_skill.clone();
            row.deployments = retained;
            by_name.insert(previous_skill.name.clone(), row);
        }
    }

    by_name.into_values().collect()
}

fn store_skill_snapshot(
    state: &SkillRefreshState,
    built: SkillSnapshot,
) -> Result<SkillSnapshot, String> {
    store_snapshot(state, built, true)
}

fn store_snapshot(
    state: &SkillRefreshState,
    mut built: SkillSnapshot,
    skills_read: bool,
) -> Result<SkillSnapshot, String> {
    let mut guard = state
        .snapshot
        .write()
        .map_err(|e| format!("snapshot lock poisoned: {e}"))?;
    built.revision = match guard.as_ref() {
        Some(current) => current
            .revision
            .checked_add(1)
            .ok_or("snapshot revision exhausted")?,
        None => 1,
    };
    if skills_read {
        built.skills_revision = built.revision;
    }
    skill_assembly::settle_snapshot_health(&mut built.skills);
    *guard = Some(built.clone());
    Ok(built)
}

/// The locking-and-mutating half of `patch_snapshot_and_emit`, split out so a
/// caller with no `AppHandle` (a background-thread post-op step, or a test)
/// can drive the same in-memory edit and inspect the result before deciding
/// whether to emit it. Returns `Ok(None)` when there was no snapshot yet to
/// patch (the pending full build will pick up the change instead).
pub fn patch_snapshot(
    state: &SkillRefreshState,
    patch: impl FnOnce(&mut SkillSnapshot),
) -> Result<Option<SkillSnapshot>, String> {
    let _guard = state
        .rebuild_lock
        .lock()
        .map_err(|e| format!("rebuild lock poisoned: {e}"))?;
    let built = {
        let guard = state
            .snapshot
            .read()
            .map_err(|e| format!("snapshot lock poisoned: {e}"))?;
        let Some(snapshot) = guard.as_ref() else {
            // No snapshot yet - the pending full build will pick up the change.
            state.skills_dirty.store(true, Ordering::SeqCst);
            return Ok(None);
        };
        let mut built = snapshot.clone();
        patch(&mut built);
        built
    };
    state.skills_dirty.store(true, Ordering::SeqCst);
    store_skill_snapshot(state, built).map(Some)
}

/// Apply a surgical edit to the in-memory snapshot, emit it, and mark skills
/// dirty so the background loop reconciles with disk within its next poll.
/// Mutation commands whose disk change is small (one frontmatter rewrite, one
/// symlink) use this instead of an inline `rebuild_snapshot_now`, which
/// rescans every skill directory on the command thread and freezes the UI
/// for however long that takes.
pub fn patch_snapshot_and_emit(
    app: &AppHandle,
    state: &SkillRefreshState,
    patch: impl FnOnce(&mut SkillSnapshot),
) -> Result<(), String> {
    let Some(built) = patch_snapshot(state, patch)? else {
        return Ok(());
    };
    app.emit(SNAPSHOT_EVENT, &built)
        .map_err(|e| format!("failed to emit {SNAPSHOT_EVENT}: {e}"))?;
    Ok(())
}

/// Reconcile named skills at all configured global and project roots, replace
/// only those rows in the current projection, emit, then request the ordinary
/// watcher-backed full reconciliation.
pub fn reconcile_skill_names_and_emit(
    app: &AppHandle,
    state: &SkillRefreshState,
    names: impl IntoIterator<Item = String>,
    affected_projects: &[PathBuf],
) -> Result<(), String> {
    let home = dirs::home_dir().ok_or_else(|| {
        state.mark_skills_dirty();
        "Could not find home directory".to_string()
    })?;
    reconcile_skill_names_at(&home, state, names, affected_projects, |built| {
        app.emit(SNAPSHOT_EVENT, built)
            .map_err(|e| format!("failed to emit {SNAPSHOT_EVENT}: {e}"))
    })
}

/// The body of `reconcile_skill_names_and_emit`, split out so a test can drive it with
/// a temp `home` and no `AppHandle`. `publish` receives the stored snapshot
/// while the rebuild lock is still held.
///
/// A scan that comes back `Partial`, or names unread roots, is not applied:
/// the targeted scan has no row for a skill whose `SKILL.md` it could not
/// read, so replacing that skill's rows would drop a skill that is still on
/// disk. Skills go dirty instead, and the full rebuild keeps
/// the previous rows under the unread roots and sets `scan_partial` for the
/// banner.
fn reconcile_skill_names_at(
    home: &Path,
    state: &SkillRefreshState,
    names: impl IntoIterator<Item = String>,
    affected_projects: &[PathBuf],
    publish: impl FnOnce(&SkillSnapshot) -> Result<(), String>,
) -> Result<(), String> {
    let names: BTreeSet<String> = names.into_iter().collect();
    if names.is_empty()
        || names
            .iter()
            .any(|name| Path::new(name).components().count() != 1 || name == "." || name == "..")
    {
        state.mark_skills_dirty();
        return Err("Targeted skill reconciliation needs plain skill names".to_string());
    }

    let reconcile_start = Instant::now();
    let (_scan_lease, _guard) = loop {
        let Ok(scan_lease) = super::write_lease::WriteLease::default()
            .acquire_scan_lease(home, &effective_project_paths(home)?)
        else {
            state.mark_skills_dirty();
            return Ok(());
        };
        if let Some(guards) = try_rebuild_lock(state, scan_lease)? {
            break guards;
        }
    };
    let current = state
        .snapshot
        .read()
        .map_err(|error| format!("snapshot lock poisoned: {error}"))?
        .clone();
    let Some(current) = current else {
        state.mark_skills_dirty();
        return Ok(());
    };
    let mut candidates: BTreeSet<PathBuf> =
        current.project_folders.iter().map(PathBuf::from).collect();
    candidates.extend(affected_projects.iter().cloned());
    let projects = resolve_project_paths(home, candidates);

    // Uses the same core scan as a full rebuild (see
    // `core_scan_installed_skills`), restricted to `names` so `ops::scan`
    // only does real per-skill work for the handful being reconciled - a
    // second, desktop-only classifier here would let a targeted and a full
    // reconciliation disagree on the same skill's owner/backing/mutability
    // depending on which one ran last. `ops::process_entries` filters on `skills` before any
    // per-skill work, so the cost scales with the target count, not the
    // installed count: a release-mode scan over 300 fixture skills took
    // ~76ms for all of them but ~1.2ms restricted to one name.
    let names_vec: Vec<String> = names.iter().cloned().collect();
    let scan = core_scan_installed_skills(home, &projects, &state.update_check_path, &names_vec);
    if scan.completeness == skill_studio_core::dto::Completeness::Partial
        || !scan.unread_roots.is_empty()
    {
        state.mark_skills_dirty();
        return Ok(());
    }
    let core_skills = scan.skills;
    let lock_only = scan.lock_only;

    let lock_fs = skill_studio_host::RealFs::new();
    let lock = lock_file::read_lock_file(&lock_fs, &skill_studio_host::global_lock_file_path(home))
        .map_err(|error| {
            state.mark_skills_dirty();
            format!("Targeted skill reconciliation could not read lock file: {error}")
        })?;
    let fork_registry = super::skill_fork_registry::read_fork_registry(home).map_err(|error| {
        state.mark_skills_dirty();
        format!("Targeted skill reconciliation could not read lifecycle registry: {error}")
    })?;
    let mut replacements =
        skill_assembly::assemble_installed_skills(&core_skills, &lock, &lock_only);
    // The assembly also returns a row for every other skill in the lock file.
    replacements.retain(|skill| names.contains(&skill.name));
    let mut built = current;
    drop_scanned_deployments(&mut built.skills, &names, &projects);
    let mut current_owner_ids = snapshot_owner_ids(&built.skills);
    current_owner_ids.extend(snapshot_owner_ids(&replacements));
    let update_store = skill_update_check::read_update_check_store_at(&state.update_check_path);
    apply_skill_snapshot_overlays(
        home,
        &projects,
        &mut replacements,
        &fork_registry,
        &update_store,
        &skill_plugin_update::read_plugin_versions_beside(&state.update_check_path),
        &current_owner_ids,
    )?;
    built.skills.extend(replacements);
    sort_snapshot_skills(&mut built.skills);
    built.scanned_at = Utc::now().to_rfc3339();
    state.mark_skills_dirty();
    let built = store_skill_snapshot(state, built)?;
    publish(&built)?;
    eprintln!(
        "skill refresh: reconciled {} skills in {} ms",
        names.len(),
        reconcile_start.elapsed().as_millis()
    );
    Ok(())
}

/// Drops every copy of `names` that a complete scan of `names` over `projects`
/// would have found again. A copy in a project outside that scan stays.
fn drop_scanned_deployments(
    skills: &mut Vec<InstalledSkill>,
    names: &BTreeSet<String>,
    projects: &[PathBuf],
) {
    skills.retain_mut(|skill| {
        if !names.contains(&skill.name) {
            return true;
        }
        skill.deployments.retain(|deployment| {
            deployment
                .project_path
                .as_deref()
                .is_some_and(|project| !projects.iter().any(|p| p == Path::new(project)))
        });
        !skill.deployments.is_empty()
    });
}

fn sort_snapshot_skills(skills: &mut [InstalledSkill]) {
    for skill in skills.iter_mut() {
        skill.deployments.sort_by(|left, right| {
            left.id
                .cmp(&right.id)
                .then_with(|| left.path.cmp(&right.path))
        });
    }
    skills.sort_by(|left, right| left.name.cmp(&right.name));
}

/// Refresh only the invocation index and recompute stats/heatmap, reusing
/// `skills`/`projects` from the current snapshot rather than rescanning skill
/// directories. Cheaper than `rebuild_snapshot_now`, used for the frequent
/// case of "a transcript changed" so a burst of agent activity doesn't
/// trigger a full directory rescan every few seconds. Publishes only when the
/// usage data changed or a new hour began.
fn rebuild_invocations_only(app: &AppHandle, state: &SkillRefreshState) -> Result<(), String> {
    super::background_work::run(
        app,
        super::background_work::BackgroundWorker::Invocations,
        || rebuild_invocations_only_body(app, state),
    )
}

fn rebuild_invocations_only_body(app: &AppHandle, state: &SkillRefreshState) -> Result<(), String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    rebuild_invocations_at(
        &home,
        state,
        || {},
        |built| {
            app.emit(SNAPSHOT_EVENT, built)
                .map_err(|error| format!("failed to emit {SNAPSHOT_EVENT}: {error}"))
        },
    )
}

pub(crate) fn rebuild_invocations_at(
    home: &Path,
    state: &SkillRefreshState,
    before_indexing: impl FnOnce(),
    publish: impl FnOnce(&SkillSnapshot) -> Result<(), String>,
) -> Result<(), String> {
    let (revision, folders, known_skills): (u64, Vec<String>, BTreeSet<String>) = {
        let guard = state
            .snapshot
            .read()
            .map_err(|error| format!("snapshot lock poisoned: {error}"))?;
        let Some(snapshot) = guard.as_ref() else {
            return Ok(());
        };
        (
            snapshot.revision,
            snapshot.project_folders.clone(),
            snapshot
                .skills
                .iter()
                .map(|skill| skill.name.clone())
                .collect(),
        )
    };

    let sources = activity_sources(home)?;
    let mut invocation_index = state
        .invocation_index
        .lock()
        .map_err(|e| format!("invocation index lock poisoned: {e}"))?;
    before_indexing();
    let report = invocation_index.refresh(home, &sources);

    // Captured once and threaded through stats/heatmap/scanned_at/mark_built_at
    // below, so a rebuild that straddles an hour boundary doesn't record the
    // new hour against cutoffs computed for the old one.
    let now = Utc::now();
    let repos = invocation_index.project_repos(home, &folders);
    let filter = SkillUseFilter {
        known_skills: &known_skills,
        sources: &sources,
        repos: &repos,
    };
    let (invocations, agents_with_history) = invocation_index.stats_with_history_at(now, &filter);
    let heatmap = invocation_index.heatmap_at(now, &filter);
    let same_counts = state
        .snapshot
        .read()
        .map_err(|error| format!("snapshot lock poisoned: {error}"))?
        .as_ref()
        .is_some_and(|snapshot| {
            snapshot.invocations == invocations
                && snapshot.agents_with_history.as_ref() == Some(&agents_with_history)
                && snapshot.history_status == report.history_status
                && snapshot.heatmap == heatmap
        });
    // Saving writes the whole cache (megabytes), and a restart reads unsaved
    // transcript lines again. The hourly save limits how many. An incomplete
    // pass is progress through a long history, so keep it.
    let mut last_saved_hour = state
        .last_saved_hour
        .lock()
        .map_err(|error| format!("saved hour lock poisoned: {error}"))?;
    let hour = Some(hour_key(now));
    let persistence = if same_counts && !report.incomplete && *last_saved_hour == hour {
        Ok(())
    } else {
        let saved = invocation_index.save(&state.cache_path);
        *last_saved_hour = hour.filter(|_| saved.is_ok());
        saved.map_err(|error| format!("failed to save invocation cache: {error}"))
    };
    drop(last_saved_hour);
    drop(invocation_index);

    state.catching_up.store(
        report.bytes_read > 0
            && report
                .history_status
                .values()
                .any(|status| *status == HistoryStatus::Indexing),
        Ordering::SeqCst,
    );
    if report.incomplete {
        state.invocations_dirty.store(true, Ordering::SeqCst);
    }

    let _guard = state
        .rebuild_lock
        .lock()
        .map_err(|error| format!("rebuild lock poisoned: {error}"))?;
    let built = {
        let guard = state
            .snapshot
            .read()
            .map_err(|e| format!("snapshot lock poisoned: {e}"))?;
        let Some(snapshot) = guard.as_ref() else {
            return persistence; // the snapshot was cleared between the two reads above
        };
        if snapshot.revision != revision {
            state.catching_up.store(true, Ordering::SeqCst);
            state.invocations_dirty.store(true, Ordering::SeqCst);
            return persistence;
        }
        // Most transcript writes hold no skill use, and publishing sends the
        // whole snapshot (megabytes on a large setup) to the webview. A new
        // hour still publishes: Home and Activity read "today" from `scanned_at`.
        if !state.is_hour_stale(now) && same_counts {
            return persistence;
        }
        let mut built = snapshot.clone();
        built.invocations = invocations;
        built.agents_with_history = Some(agents_with_history);
        built.history_status = report.history_status;
        built.heatmap = heatmap;
        built.scanned_at = now.to_rfc3339();
        built
    };
    let built = store_snapshot(state, built, false)?;
    publish(&built)?;
    state.mark_built_at(now);
    persistence
}

/// True when `path` is inside `snapshot`: it canonicalizes to the same path
/// as one of its deployments' folders, or that folder's `SKILL.md`. Used to
/// reject `read_installed_skill_md` / `open_skill_path` requests for paths
/// outside anything the snapshot actually deployed, so a caller can't read or
/// open an arbitrary file on disk.
///
/// A `SKILL.md` is judged by the folder it lives in, not by where it points:
/// one symlinked `SKILL.md` per harness in front of a single shared file is a
/// normal layout, and the harness itself reads that target, so the target may
/// lie anywhere. Any other path, or a `SKILL.md` whose folder is not a
/// deployment, is still refused.
pub fn snapshot_owns_path(snapshot: &SkillSnapshot, path: &Path) -> bool {
    snapshot_deployment_owning_path(snapshot, path).is_some()
}

/// The deployment in `snapshot` that owns `path`, by the rule
/// `snapshot_owns_path` documents. Used by `write_installed_skill_md` to find
/// the deployment's `plugin` field (writes to a plugin-owned skill are
/// refused).
pub fn snapshot_deployment_owning_path<'a>(
    snapshot: &'a SkillSnapshot,
    path: &Path,
) -> Option<&'a Deployment> {
    let canonical = std::fs::canonicalize(path).ok()?;
    let skill_md_folder = if path.file_name().is_some_and(|name| name == "SKILL.md") {
        path.parent()
            .and_then(|dir| std::fs::canonicalize(dir).ok())
    } else {
        None
    };
    snapshot
        .skills
        .iter()
        .flat_map(|s| &s.deployments)
        .find(|d| {
            let Ok(dep_path) = std::fs::canonicalize(&d.path) else {
                return false;
            };
            canonical == dep_path
                || canonical == dep_path.join("SKILL.md")
                || skill_md_folder.as_ref() == Some(&dep_path)
        })
}

/// The cache file the invocation index is persisted to between runs.
fn invocation_cache_path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("skill-uses.json")
}

/// Runs for the app's lifetime on its own std thread (never the async
/// runtime): starts the filesystem watcher, builds the initial snapshot, then
/// rebuilds on change (full or invocations-only, depending on what's dirty)
/// or on an explicit rescan request. A failed rebuild keeps the previous snapshot in place and records the error.
// `app` and `state` must be owned: the sole caller moves both into a
// `thread::spawn` closure, which needs a `'static` capture.
#[allow(clippy::needless_pass_by_value)]
fn run_refresh_loop(app: AppHandle, state: SkillRefreshState, launched: Instant) {
    let Some(home) = dirs::home_dir() else {
        super::background_work::report_watcher_start_failure(
            &app,
            CoreError::new(
                ErrorCode::InvalidScope,
                "Could not find the home folder to check your skills.",
            ),
        );
        return;
    };
    let claude_projects_dir = skill_studio_host::agent_path(&home, ".claude/projects");

    let (tx, rx) = mpsc::channel();
    let config = DebounceConfig::default().with_timeout(DEBOUNCE);
    let debouncer = match new_debouncer_opt::<_, SkillWatcher>(config, tx) {
        Ok(d) => d,
        Err(e) => {
            super::background_work::report_watcher_start_failure(
                &app,
                CoreError::new(
                    ErrorCode::Io,
                    format!("Could not watch for skill changes: {e}"),
                ),
            );
            return;
        }
    };
    let mut watcher = FolderWatcher::spawn(watch_folders(app.clone(), debouncer));

    // Ask for the watch before the initial scan so a change made while the
    // first scan is running is never missed.
    let initial_projects = effective_project_paths(&home).unwrap_or_default();
    watcher.watch(desired_watch_paths(&home, &initial_projects));

    // Unit 3.9b: the sweep runs once, right after the first scan, on this
    // loop's own background thread (never the UI task) - `ops::remove`'s own
    // prune only fires as a side effect of removing a skill, so quarantine
    // needs a schedule of its own (`issue-3.9a-followup-a.md` item 3).
    // Routed through `first_scan_then_sweep` so a test can pin both the
    // order and the thread without re-implementing this loop's scaffold.
    let mut watched_rebuild = WatchedRebuildGate::default();
    let mut awaiting_activity = true;
    let mut awaiting_history = true;
    let _ = in_background_span(&app, "snapshot_refresh.startup", || {
        first_scan_then_sweep(
            &mut || {
                let started = Instant::now();
                let result = rebuild_snapshot_now(&app, &state);
                if let Ok(snapshot) = &result {
                    let elapsed = launched.elapsed();
                    crate::timing_log::record_launch_milestone(&app, "startup.skills", elapsed);
                    if snapshot.invocations.iter().any(|row| row.last_30_days > 0) {
                        crate::timing_log::record_launch_milestone(
                            &app,
                            "startup.activity",
                            elapsed,
                        );
                        awaiting_activity = false;
                    }
                    let agents: BTreeSet<_> = snapshot
                        .skills
                        .iter()
                        .flat_map(|skill| &skill.deployments)
                        .filter(|deployment| deployment.agent != "shared")
                        .map(|deployment| &deployment.agent)
                        .collect();
                    skill_studio_host::telemetry::record_desktop_startup(
                        elapsed,
                        snapshot.skills.len(),
                        agents.len(),
                        snapshot.projects.len(),
                    );
                }
                watched_rebuild.finish(started, Instant::now());
                watch_snapshot_folders(&home, &state, &mut watcher);
                result.map(|_| ())
            },
            super::core_runtime::build_runtime_write,
        )
    });
    run_startup_doctor_pass(&app);
    std::thread::spawn(super::core_runtime::keep_own_skills_cli);

    let mut last_invocations_rebuild = Instant::now();
    let mut retry_not_before: Option<Instant> = None;
    let mut last_full_check = Instant::now();
    let mut last_settings_check = Instant::now();
    let mut last_tick = (Instant::now(), Utc::now());
    let mut pending_paths = BTreeSet::new();
    let mut next_content_refresh = Instant::now();

    loop {
        match rx.recv_timeout(POLL_INTERVAL) {
            Ok(Ok(events)) => {
                // Computed once per batch, not per event: `opencode_databases`
                // derives from `home` alone, so recomputing it inside
                // `classify_watch_event` for every event in a debounced batch
                // re-walks the same `OpenCode` data directory once per event
                // instead of once per batch.
                let opencode_databases = skill_studio_host::opencode_databases(&home);
                let mut known =
                    state.snapshot.read().ok().and_then(|guard| {
                        guard.as_ref().map(|s| KnownSkills::from_snapshot(&home, s))
                    });
                // FSEvents can report a symlinked root using its physical spelling.
                // Classify it under its harness root so ordinary skill files are recognized.
                let aliases: Vec<_> = state
                    .rebuild_lock
                    .lock()
                    .map(|roots| {
                        roots
                            .root_aliases()
                            .map(|(physical, lexical)| (physical.to_owned(), lexical.to_owned()))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut paths = BTreeSet::new();
                for event in events {
                    for (physical, lexical) in &aliases {
                        if let Ok(rest) = event.path.strip_prefix(physical) {
                            paths.insert(lexical.join(rest));
                        }
                    }
                    paths.insert(event.path);
                }
                if let Some(known) = &mut known {
                    known
                        .roots
                        .extend(aliases.into_iter().map(|(physical, _)| physical));
                }
                let plan = plan_watch_batch(
                    paths.iter().map(PathBuf::as_path),
                    &home,
                    &claude_projects_dir,
                    &opencode_databases,
                    known.as_ref(),
                );
                if plan.invocations {
                    state.invocations_dirty.store(true, Ordering::SeqCst);
                }
                if let Some(path) = &plan.full_rebuild_by {
                    // Logged once per rebuild cycle so an unexpected
                    // rescan can be traced to the path that caused it.
                    if watched_rebuild.queue() {
                        eprintln!("skill refresh: full rebuild queued by {}", path.display());
                    }
                } else if !plan.changed_paths.is_empty() && !state.is_skills_dirty() {
                    if !known.as_ref().is_some_and(|skills| {
                        plan.changed_paths
                            .iter()
                            .all(|path| skills.skill_containing(path).is_some())
                    }) {
                        // A folder or link changed. Refresh it immediately,
                        // including any edits already waiting for this pass.
                        next_content_refresh = Instant::now();
                    }
                    pending_paths.extend(plan.changed_paths);
                }
            }
            Ok(Err(err)) => {
                crate::timing_log::record_background_error(
                    &app,
                    "watch_skill_folders",
                    CoreError::new(ErrorCode::Io, err.to_string()),
                );
                watched_rebuild.queue();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // Run on timeouts too so the last edit in a burst is always published.
        if !pending_paths.is_empty()
            && Instant::now() >= next_content_refresh
            && !state.is_skills_dirty()
        {
            let result = in_background_span(&app, "snapshot_refresh.targeted", || {
                rebuild_watched_snapshot_at(&home, &state, Some(&pending_paths), |snapshot| {
                    app.emit(SNAPSHOT_EVENT, snapshot)
                        .map_err(|error| error.to_string())
                })
            });
            if result.is_err() {
                state.mark_skills_dirty();
            }
            pending_paths.clear();
            next_content_refresh = Instant::now() + CONTENT_REFRESH_INTERVAL;
        }

        let now = Instant::now();
        let wall = Utc::now();
        // On macOS the uptime clock stops during sleep. Time spent on a
        // long scan advances both clocks and does not request another scan.
        if (wall - last_tick.1).to_std().is_ok_and(|elapsed| {
            elapsed.saturating_sub(now.duration_since(last_tick.0)) >= Duration::from_secs(2)
        }) {
            state
                .check_on_focus_after_sleep
                .store(true, Ordering::SeqCst);
            if app
                .get_webview_window("main")
                .is_some_and(|window| window.is_focused().unwrap_or(false))
            {
                state.window_focused();
            }
        }
        last_tick = (now, wall);
        if now.duration_since(last_settings_check) >= SETTINGS_CHECK_INTERVAL {
            state.check_settings(&mut watched_rebuild);
            last_settings_check = now;
        }
        let full_check = state.full_check_requested.load(Ordering::SeqCst)
            || now.duration_since(last_full_check) >= FULL_CHECK_INTERVAL;
        let has_snapshot = state.snapshot.read().is_ok_and(|guard| guard.is_some());
        let skills_dirty = state.skills_dirty.load(Ordering::SeqCst);
        let invocations_dirty = state.invocations_dirty.load(Ordering::SeqCst);
        let step = next_refresh_step(RefreshTick {
            has_snapshot,
            skills_dirty: skills_dirty || full_check,
            invocations_dirty,
            invocations_due: now.duration_since(last_invocations_rebuild) >= state.history_delay(),
            hour_stale: state.is_hour_stale(wall),
            retry_due: retry_not_before.is_none_or(|at| now >= at),
            watched_change_due: watcher.rebuild_due(&mut watched_rebuild, now),
        });

        let failed = match step {
            RefreshStep::Idle => continue,
            RefreshStep::Full => {
                // Clear the flags before rebuilding so an event that arrives
                // mid-rebuild sets them again rather than being lost.
                state.skills_dirty.store(false, Ordering::SeqCst);
                state.invocations_dirty.store(false, Ordering::SeqCst);
                let requested = state.full_check_requested.swap(false, Ordering::SeqCst);
                let prior = (full_check || requested)
                    .then(|| {
                        state.snapshot.read().ok().and_then(|guard| {
                            guard.as_ref().and_then(|s| {
                                serde_json::to_vec(&(&s.skills, &s.project_folders)).ok()
                            })
                        })
                    })
                    .flatten();
                let watched_change = watched_rebuild.start();
                let result = in_background_span(&app, "snapshot_refresh.full", || {
                    rebuild_snapshot_now(&app, &state)
                });
                watched_rebuild.finish(now, Instant::now());
                if let Ok(snapshot) = result {
                    pending_paths.clear();
                    last_full_check = Instant::now();
                    if let Some(previous) = prior {
                        if serde_json::to_vec(&(&snapshot.skills, &snapshot.project_folders))
                            .is_ok_and(|current| current != previous)
                        {
                            eprintln!("skill refresh: full check found changes missing from the published snapshot");
                        }
                    }
                    watch_snapshot_folders(&home, &state, &mut watcher);
                    false
                } else {
                    if full_check || requested {
                        state.full_check_requested.store(true, Ordering::SeqCst);
                    }
                    if watched_change {
                        watched_rebuild.queue();
                    }
                    state.skills_dirty.fetch_or(skills_dirty, Ordering::SeqCst);
                    state
                        .invocations_dirty
                        .fetch_or(invocations_dirty, Ordering::SeqCst);
                    true
                }
            }
            RefreshStep::InvocationsOnly => {
                state.invocations_dirty.store(false, Ordering::SeqCst);
                in_background_span(&app, "snapshot_refresh.invocations", || {
                    rebuild_invocations_only(&app, &state)
                })
                .is_err_and(|_| {
                    state.invocations_dirty.store(true, Ordering::SeqCst);
                    true
                })
            }
            // Nothing on disk changed, but the wall clock crossed an hour
            // boundary: the rolling invocation windows need recomputing even
            // though `skills`/`projects` don't.
            RefreshStep::HourlyWindows => {
                in_background_span(&app, "snapshot_refresh.hourly", || {
                    rebuild_invocations_only(&app, &state)
                })
                .is_err()
            }
        };
        let finished = Instant::now();
        if matches!(
            step,
            RefreshStep::InvocationsOnly | RefreshStep::HourlyWindows
        ) {
            last_invocations_rebuild = finished;
            if awaiting_history && !failed {
                let elapsed = finished.duration_since(launched);
                if awaiting_activity
                    && state.snapshot.read().is_ok_and(|guard| {
                        guard
                            .as_ref()
                            .is_some_and(|s| s.invocations.iter().any(|row| row.last_30_days > 0))
                    })
                {
                    crate::timing_log::record_launch_milestone(&app, "startup.activity", elapsed);
                    awaiting_activity = false;
                }
                if !state.catching_up.load(Ordering::SeqCst) {
                    crate::timing_log::record_launch_milestone(
                        &app,
                        "startup.history_checked",
                        elapsed,
                    );
                    awaiting_history = false;
                }
            }
        }
        retry_not_before = failed.then(|| finished + FAILED_REBUILD_RETRY);
    }
}

/// Runs one refresh step as a sampled background root, so the core ops it
/// runs join that root's trace and share its sampling decision.
fn in_background_span<T, E>(
    app: &AppHandle,
    name: &'static str,
    step: impl FnOnce() -> Result<T, E>,
) -> Result<T, E>
where
    E: std::fmt::Display + 'static,
{
    in_background_span_with_span(
        name,
        CommandSpan::start(Trigger::Background, None),
        step,
        |elapsed, message| {
            crate::timing_log::record_local_background_failure(app, name, elapsed, message);
        },
    )
}

fn in_background_span_with_span<T, E>(
    name: &'static str,
    span: CommandSpan,
    step: impl FnOnce() -> Result<T, E>,
    record_local_error: impl FnOnce(u64, &str),
) -> Result<T, E>
where
    E: std::fmt::Display + 'static,
{
    let start = Instant::now();
    let result = span.enter(step);
    let elapsed = start.elapsed().as_millis() as u64;
    skill_studio_host::telemetry::record_command(
        skill_studio_host::telemetry::Surface::Desktop,
        name,
        span,
        elapsed,
        result.failure(),
    );
    if let Err(error) = &result {
        record_local_error(elapsed, &error.to_string());
    }
    result
}

/// The inputs one refresh-loop tick reads before it picks a [`RefreshStep`].
#[derive(Debug, Clone, Copy)]
struct RefreshTick {
    has_snapshot: bool,
    skills_dirty: bool,
    invocations_dirty: bool,
    /// The history reader can resume a partial pass or check for new writes.
    invocations_due: bool,
    hour_stale: bool,
    /// No failed rebuild is waiting out `FAILED_REBUILD_RETRY`.
    retry_due: bool,
    /// The file watcher queued a full rebuild and its wait is over.
    watched_change_due: bool,
}

/// Holds a full rebuild that the file watcher queued until
/// `WATCHED_REBUILD_WAIT_FACTOR` times the last full rebuild's duration, at
/// most `WATCHED_REBUILD_MAX_WAIT`, has passed. Commands that change skills set `skills_dirty` instead and do not
/// wait here.
#[derive(Debug, Default)]
struct WatchedRebuildGate {
    queued: bool,
    not_before: Option<Instant>,
}

impl WatchedRebuildGate {
    /// Queues a rebuild. Returns false when one was already queued.
    fn queue(&mut self) -> bool {
        !std::mem::replace(&mut self.queued, true)
    }

    fn is_due(&self, now: Instant) -> bool {
        self.queued && self.not_before.is_none_or(|at| now >= at)
    }

    /// Takes the queued rebuild when a full rebuild starts, so a change that
    /// arrives during the rebuild queues the next one. Returns whether one
    /// was queued.
    fn start(&mut self) -> bool {
        std::mem::take(&mut self.queued)
    }

    /// Records a full rebuild that ran from `started` to `finished`.
    fn finish(&mut self, started: Instant, finished: Instant) {
        let took = finished.saturating_duration_since(started);
        self.not_before =
            Some(finished + (took * WATCHED_REBUILD_WAIT_FACTOR).min(WATCHED_REBUILD_MAX_WAIT));
    }
}

/// The one rebuild the refresh loop runs on a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefreshStep {
    Idle,
    /// Rescan every skill root, then rebuild invocations.
    Full,
    /// Reparse changed transcripts against the current skill list.
    InvocationsOnly,
    /// Recompute the rolling invocation windows after an hour boundary.
    HourlyWindows,
}

/// Picks the loop's next rebuild. A missing snapshot asks for a full rebuild,
/// because the invocation steps have no skill list to count against.
fn next_refresh_step(tick: RefreshTick) -> RefreshStep {
    if !tick.retry_due {
        RefreshStep::Idle
    } else if tick.skills_dirty || tick.watched_change_due || !tick.has_snapshot {
        RefreshStep::Full
    } else if tick.invocations_dirty && tick.invocations_due {
        RefreshStep::InvocationsOnly
    } else if tick.hour_stale {
        RefreshStep::HourlyWindows
    } else {
        RefreshStep::Idle
    }
}

/// Runs `run_refresh_loop`'s first-iteration sequence - the initial
/// snapshot rebuild, then the startup quarantine sweep, in that order, both
/// on whichever thread the caller runs on. `rebuild` (`&mut dyn FnMut() -> Result<(), String>` -
/// the production call site also reconciles the filesystem watcher, which
/// needs `&mut` access to its own locals) is the only injected
/// seam: it stands in for `rebuild_snapshot_now`, which needs a real Tauri
/// `AppHandle` a test can't construct (`tauri::test::mock_app` builds an
/// `App<MockRuntime>`, not the `App<Wry>` this crate's `AppHandle` alias
/// requires, and making every function on this call path generic over
/// `Runtime` is out of scope here). The sweep call is deliberately *not*
/// injected - it's hard-wired to `run_startup_quarantine_sweep` right here,
/// so a test that deletes or reorders it exercises this production body
/// directly, rather than a test-owned closure that would stay green under
/// that mutation. Only `build_runtime` - the sweep's own seam, already used
/// without a real `AppHandle` - is passed through.
fn first_scan_then_sweep<E: From<String>>(
    rebuild: &mut dyn FnMut() -> Result<(), E>,
    build_runtime: impl FnOnce() -> Result<skill_studio_core::ports::Runtime, String>,
) -> Result<(), E> {
    let rebuild_result = rebuild();
    let sweep_result = run_startup_quarantine_sweep(build_runtime);
    rebuild_result.and(sweep_result.map_err(E::from))
}

/// The startup quarantine sweep unit 3.9b's `run_refresh_loop` runs once,
/// right after the first scan: `ops::sweep_quarantine`'s own doc explains
/// why the schedule needs a call of its own, separate from `ops::remove`'s
/// per-removal prune. `build_runtime` is injectable, the same shape
/// `harness_first_run.rs`'s `detect_with_runtime` uses, so a test can record
/// which thread it ran on without a real `tauri::AppHandle`. Global scope
/// only - a project's own `.agents/skills` quarantine directory is swept the
/// next time that project's own `remove` runs; sweeping every tracked
/// project here as well is a follow-up, not part of the happy path.
fn run_startup_quarantine_sweep(
    build_runtime: impl FnOnce() -> Result<skill_studio_core::ports::Runtime, String>,
) -> Result<(), String> {
    let rt = build_runtime()?;
    let ctx = skill_studio_core::ports::OpContext::uncancellable(
        skill_studio_core::identity::CorrelationId(ulid::Ulid::generate().to_string()),
    );
    skill_studio_core::ops::sweep_quarantine(
        &rt,
        &ctx,
        &skill_studio_core::identity::RootScope::Global,
    )
    .map(|_| ())
    .map_err(|error| error.message)
}

/// Unit 5.3: one doctor pass over every lifecycle invariant, run once after
/// the first scan (and the quarantine sweep) on this loop's own background
/// thread (`init` starts it via `std::thread::spawn`, never Tauri's main or
/// async-worker threads), so a stale-from-a-crash journal plan or a
/// doubly-parked skill surfaces without the user having to open Settings and
/// ask for it. Logs one `timing.jsonl` line under the `"doctor"` command name
/// (`record_command` directly, not `time_command`/`time_command_blocking`,
/// since this call site is neither a `#[tauri::command]` body nor already
/// inside `spawn_blocking`) and emits the report on `DOCTOR_EVENT` for a
/// Settings card that's already open.
fn run_startup_doctor_pass(app: &AppHandle) {
    let app_for_result = app.clone();
    let span = CommandSpan::start(Trigger::Background, None);
    span.enter(|| {
        run_startup_doctor_pass_with(
            super::core_runtime::build_runtime_write,
            |result, elapsed| {
                let (outcome, error) = match &result {
                    Ok(_) => ("ok", None),
                    Err(e) => ("error", Some(e.message.clone())),
                };
                crate::timing_log::record_command(
                    &app_for_result,
                    "doctor",
                    span,
                    elapsed.as_millis() as u64,
                    &[],
                    "worker",
                    outcome,
                    error,
                    result.as_ref().err().map(|error| error.failure),
                );
                if let Ok(report) = result {
                    if let Err(error) =
                        app_for_result.emit(super::skill_doctor::DOCTOR_EVENT, &report)
                    {
                        crate::timing_log::record_background_error(
                            &app_for_result,
                            "publish_startup_doctor",
                            CoreError::new(ErrorCode::Io, error.to_string()),
                        );
                    }
                }
            },
        );
    });
}

/// The startup doctor sweep's body, split from [`run_startup_doctor_pass`] so
/// a test can drive it without a real `AppHandle` (which only a running
/// Tauri app can construct) - the same split `harness_first_run::detect_with_runtime`
/// and `run_startup_quarantine_sweep` use. `build_runtime` and `on_result`
/// are both parameters rather than fixed to the real adapters, so a test can
/// record which thread built the runtime and confirm it isn't the test's own
/// thread.
fn run_startup_doctor_pass_with(
    build_runtime: impl FnOnce() -> Result<skill_studio_core::ports::Runtime, String>,
    on_result: impl FnOnce(
        Result<skill_studio_core::dto::DoctorReport, crate::timing_log::CommandError>,
        std::time::Duration,
    ),
) {
    let start = Instant::now();
    let result = build_runtime()
        .map_err(crate::timing_log::CommandError::from)
        .and_then(|rt| super::skill_doctor::run_doctor(&rt));
    on_result(result, start.elapsed());
}

struct SkillWatcher(RecommendedWatcher);

// The debouncer keeps only paths and forwards errors immediately. A rescan
// can arrive without any path. Give it one shared key so a burst coalesces
// before reaching the rebuild gate. Every real watch path is absolute.
const RESCAN_KEY: &str = "<rescan>";

fn for_debouncer(mut event: notify::Result<notify::Event>) -> notify::Result<notify::Event> {
    if let Ok(change) = &mut event {
        if change.need_rescan() {
            change.paths = vec![PathBuf::from(RESCAN_KEY)];
        }
    }
    event
}

impl Watcher for SkillWatcher {
    fn new<F: notify::EventHandler>(
        mut handler: F,
        config: notify::Config,
    ) -> notify::Result<Self> {
        RecommendedWatcher::new(
            move |event| handler.handle_event(for_debouncer(event)),
            config,
        )
        .map(Self)
    }

    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        self.0.watch(path, mode)
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        self.0.unwatch(path)
    }

    fn paths_mut(&mut self) -> Box<dyn notify::PathsMut + '_> {
        self.0.paths_mut()
    }

    fn kind() -> notify::WatcherKind {
        RecommendedWatcher::kind()
    }
}

/// Watches the folders the current snapshot's projects imply (falling back to
/// a fresh discovery pass if there's no snapshot yet, which only happens
/// before the very first rebuild).
fn watch_snapshot_folders(home: &Path, state: &SkillRefreshState, watcher: &mut FolderWatcher) {
    let projects: Vec<PathBuf> = match state
        .snapshot
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|s| s.project_folders.clone()))
    {
        Some(projects) => projects.into_iter().map(PathBuf::from).collect(),
        None => match effective_project_paths(home) {
            Ok(projects) => projects,
            Err(_) => return,
        },
    };
    watcher.watch(desired_watch_paths(home, &projects));
}

/// One step of the watch thread.
enum WatchStep {
    /// Watch exactly these folders.
    Folders(Vec<WatchPath>),
    /// Start a stream that failed to start, once its backoff is over.
    Retry,
}

/// Owns the thread that starts and stops folder watching, so a slow
/// `fseventsd` never holds up a scan.
struct FolderWatcher {
    requests: mpsc::Sender<(Vec<WatchPath>, mpsc::Sender<bool>)>,
    retried: mpsc::Receiver<()>,
    /// Requests still running when `watch` stopped waiting for them.
    late: Vec<mpsc::Receiver<bool>>,
}

impl FolderWatcher {
    /// `step` returns whether it restarted the watch.
    fn spawn(mut step: impl FnMut(WatchStep) -> bool + Send + 'static) -> Self {
        let (requests, incoming) = mpsc::channel::<(Vec<WatchPath>, mpsc::Sender<bool>)>();
        let (retry_done, retried) = mpsc::channel();
        std::thread::spawn(move || loop {
            match incoming.recv_timeout(POLL_INTERVAL) {
                Ok((folders, done)) => {
                    let _ = done.send(step(WatchStep::Folders(folders)));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if step(WatchStep::Retry) {
                        let _ = retry_done.send(());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        });
        Self {
            requests,
            retried,
            late: Vec::new(),
        }
    }

    /// Asks for a watch on `folders` and waits at most `WATCH_START_WAIT`.
    fn watch(&mut self, folders: Vec<WatchPath>) {
        let (reply, done) = mpsc::channel();
        if self.requests.send((folders, reply)).is_ok()
            && done.recv_timeout(WATCH_START_WAIT) == Err(mpsc::RecvTimeoutError::Timeout)
        {
            self.late.push(done);
        }
    }

    /// Whether a full rebuild is due. Queues one first when the watch restarted
    /// while nobody waited for it, because a change may have been missed.
    fn rebuild_due(&mut self, rebuild: &mut WatchedRebuildGate, now: Instant) -> bool {
        let mut missed = self.retried.try_iter().count() > 0;
        self.late.retain(|done| match done.try_recv() {
            Ok(restarted) => {
                missed |= restarted;
                false
            }
            Err(error) => error == mpsc::TryRecvError::Empty,
        });
        if missed {
            rebuild.queue();
        }
        rebuild.is_due(now)
    }
}

fn watch_folders(
    app: AppHandle,
    mut debouncer: Debouncer<SkillWatcher>,
) -> impl FnMut(WatchStep) -> bool + Send {
    let mut watches = SkillWatches::default();
    move |step| match step {
        WatchStep::Folders(folders) => {
            reconcile_watchers(&app, &mut debouncer, &mut watches, &folders)
        }
        WatchStep::Retry => {
            let due = watches.restart_at.is_some_and(|at| Instant::now() >= at);
            if due {
                watches.commit(&app, debouncer.watcher().paths_mut());
            }
            due && watches.restart_at.is_none()
        }
    }
}

#[derive(Default)]
struct SkillWatches {
    // FSEvents applies registrations immediately but only starts listening
    // on commit. While a restart is pending, none of these paths is live.
    registered: BTreeSet<PathBuf>,
    restart_at: Option<Instant>,
}

impl SkillWatches {
    fn commit(&mut self, app: &AppHandle, paths: Box<dyn notify::PathsMut + '_>) {
        self.restart_at = match paths.commit() {
            Ok(()) => None,
            Err(error) => {
                crate::timing_log::record_background_error(
                    app,
                    "watch_skill_folders",
                    CoreError::new(
                        ErrorCode::Io,
                        format!("Could not start watching skill folders: {error}"),
                    ),
                );
                Some(Instant::now() + FAILED_REBUILD_RETRY)
            }
        };
    }
}

/// Watch every existing path in `desired` that isn't already watched, and
/// unwatch every currently-watched path that's no longer in `desired` (it
/// vanished, or the project it belonged to left the desired set). Notify
/// errors are logged, never propagated: a watch failure on one path
/// shouldn't stop the others from being (un)watched. Returns whether the watch
/// was restarted and is live.
fn reconcile_watchers(
    app: &AppHandle,
    debouncer: &mut Debouncer<SkillWatcher>,
    watches: &mut SkillWatches,
    desired: &[WatchPath],
) -> bool {
    // `WatchStep::Retry` restarts the stream after backoff, and the refresh
    // loop then queues a full scan to catch both missed changes and new folders.
    if watches.restart_at.is_some() {
        return false;
    }
    let mut first_error = None;
    let desired_paths: BTreeSet<&PathBuf> = desired.iter().map(|w| &w.path).collect();

    let stale: Vec<PathBuf> = watches
        .registered
        .iter()
        .filter(|p| !desired_paths.contains(p))
        .cloned()
        .collect();
    let added: Vec<_> = desired
        .iter()
        .filter(|wp| !watches.registered.contains(&wp.path) && wp.path.exists())
        .collect();
    if stale.is_empty() && added.is_empty() {
        return false;
    }

    // Opening a batch stops the FSEvents stream. Finish the filesystem checks
    // above first, then restart it once for the whole set of changed folders.
    let mut paths = debouncer.watcher().paths_mut();
    for path in stale {
        if let Err(e) = paths.remove(&path) {
            first_error
                .get_or_insert_with(|| format!("Could not stop watching {}: {e}", path.display()));
        }
        watches.registered.remove(&path);
    }

    for wp in added {
        let mode = if wp.recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        match paths.add(&wp.path, mode) {
            Ok(()) => {
                watches.registered.insert(wp.path.clone());
            }
            Err(e) => {
                first_error
                    .get_or_insert_with(|| format!("Could not watch {}: {e}", wp.path.display()));
            }
        }
    }
    watches.commit(app, paths);
    if let Some(error) = first_error {
        crate::timing_log::record_background_error(
            app,
            "watch_skill_folders",
            CoreError::new(ErrorCode::Io, error),
        );
    }
    watches.restart_at.is_none()
}

/// The on-disk paths `build_snapshot` reads from, grouped so the function
/// doesn't need one parameter per file - all three come straight from
/// `SkillRefreshState`.
#[derive(Clone, Copy)]
pub struct BuildPaths<'a> {
    cache_path: &'a Path,
    update_check_path: &'a Path,
}

impl<'a> BuildPaths<'a> {
    /// Builds a `BuildPaths` pointing at two paths under a caller-chosen
    /// root, for a test that has no `SkillRefreshState` to draw them from.
    pub fn new(cache_path: &'a Path, update_check_path: &'a Path) -> Self {
        BuildPaths {
            cache_path,
            update_check_path,
        }
    }
}

/// Codex's own `agents/openai.yaml` `policy.allow_implicit_invocation` value
/// for the skill deployed at `skill_dir`, read straight off disk. `None`
/// when the file is missing, isn't YAML, or doesn't set that key - this is a
/// note-only field (see `skill_invocation`'s module docs), not something the
/// scanner needs to fail a rebuild over.
fn read_codex_allow_implicit_invocation(skill_dir: &Path) -> Option<bool> {
    let content = std::fs::read_to_string(skill_dir.join("agents").join("openai.yaml")).ok()?;
    #[derive(serde::Deserialize)]
    struct Sidecar {
        policy: Policy,
    }
    #[derive(serde::Deserialize)]
    struct Policy {
        allow_implicit_invocation: Option<bool>,
    }
    let value: Sidecar = yaml::from_str(&content).ok()?;
    value.policy.allow_implicit_invocation
}

/// Every owner id any deployment in `skills` carries - the one definition of
/// "current owner ids" `commands.rs` and this module both feed into
/// `skill_update_check::state_for_owner`/`clear_owner_after_update`'s
/// sole-Global-owner fallback, so the read and write predicates cannot
/// drift out of sync with each other. `pub(super)` rather than private so
/// `commands.rs` (the sibling module under `skills/`) can call it too.
pub(super) fn snapshot_owner_ids(skills: &[InstalledSkill]) -> Vec<String> {
    skills
        .iter()
        .flat_map(|skill| skill.deployments.iter())
        .filter_map(|deployment| deployment.owner_id.clone())
        .collect()
}

/// `OpenCode`'s config directory, for every reader and writer in the desktop
/// app: the deny overlay, `detect_config_kind`, the core-scan arm, and the
/// disable command's write. The host answers, and keeps a fixture run
/// (`SKILL_STUDIO_FIXTURE` set) under the fixture's own home.
pub(crate) fn opencode_config_root(home: &Path) -> PathBuf {
    skill_studio_host::opencode_config_dir(home)
}

/// Whether a fork took a newer upstream after an update check ran.
fn pulled_since(
    fork: &super::skill_fork_registry::ForkRecord,
    state: &skill_update_check::SkillUpdateState,
) -> bool {
    let time = |text: &str| DateTime::parse_from_rfc3339(text).ok();
    let Some(checked) = time(&state.checked_at) else {
        return false;
    };
    // Before the fork, the check looked at the installer's version, not at `base_commit`.
    let checked_fork = time(&fork.forked_at).is_some_and(|forked| forked <= checked);
    let other_version = state.installed_commit.as_deref() != Some(fork.base_commit.as_str());
    let pulled = fork.pulled_at.as_deref().and_then(time);
    pulled.is_some_and(|pulled| pulled > checked) || (checked_fork && other_version)
}

/// The repository of each of `folders` that is a git worktree.
fn project_repos(home: &Path, folders: &[PathBuf]) -> ProjectRepos {
    let folders = folders.iter().filter_map(|folder| folder.to_str());
    ProjectRepos::read(&skill_studio_host::RealFs::new(), home, folders)
}

/// Recompute registry, update, settings file, and invocation fields on freshly
/// assembled skills. Both full and targeted discovery use this same path.
/// `pub(crate)` (rather than private) so a `commands.rs` test can rebuild
/// overlays from a fixture `UpdateCheckStore` and assert `has_update` stays
/// off after `clear_outdated_state` - B2's "stays off after a full rebuild"
/// half, without spinning up a real scan.
pub(crate) fn apply_skill_snapshot_overlays(
    home: &Path,
    projects: &[PathBuf],
    skills: &mut [InstalledSkill],
    fork_registry: &super::skill_fork_registry::ForkRegistry,
    update_store: &skill_update_check::UpdateCheckStore,
    plugin_versions: &skill_plugin_update::PluginVersionCache,
    current_owner_ids: &[String],
) -> Result<(), String> {
    let repos = project_repos(home, projects);
    for skill in skills.iter_mut() {
        skill.has_update = false;
        skill.update_owner_ids.clear();
        skill.update_owners.clear();
        skill.update_commit = None;
        skill.update_commit_at = None;
        skill.fork = None;
        skill.parked = false;
        skill.parked_at = None;
        for deployment in &mut skill.deployments {
            deployment.codex_implicit_invocation = None;
            let folder = deployment.project_path.as_deref();
            let repo = folder.and_then(|folder| repos.repo_of(folder));
            deployment.project_repo = repo.map(str::to_owned);
        }
    }

    let forks = skill_studio_core::fork_note::forks_with_notes(
        &skill_studio_host::RealFs::new(),
        home,
        &skill_studio_host::global_lock_file_path(home),
        &fork_registry.forks,
    );
    // A forked skill is no longer in any ledger, so `classify_source_kind`
    // (which only sees on-disk facts) can't tell it apart from a plain
    // manual directory - only the fork registry and the skill's own note say
    // so. Forking only ever applies to the shared `.agents/skills` root, so a
    // same-named project-scoped skill is left alone.
    for skill in skills.iter_mut() {
        let Some(record) = forks.get(&skill.name) else {
            continue;
        };
        let expected_path = if record.skill_dir.as_os_str().is_empty() {
            home.join(".agents/skills").join(&skill.name)
        } else {
            record.skill_dir.clone()
        };
        let Some(deployment) = skill.deployments.iter_mut().find(|deployment| {
            deployment.scope == "global"
                && deployment.destination == super::skill_deployment::SkillDestination::Universal
                && matches!(
                    deployment.backing,
                    super::skill_deployment::BackingRelationship::Canonical
                )
                && Path::new(&deployment.path) == expected_path
                && (record.deployment_id.is_empty() || deployment.id == record.deployment_id)
        }) else {
            continue;
        };
        deployment.owner_kind = super::skill_ownership::LifecycleOwnerKind::Fork;
        deployment.owner_id = Some(format!("owner:v1/global/{}", skill.name));
        deployment.mutability = super::skill_deployment::DeploymentMutability::Mutable;
        skill.source_kind = super::SourceKind::Fork;
        skill.fork = Some(super::skill_dto::ForkInfo {
            origin_tool: record.origin_tool,
            origin_source: record.origin_source.clone(),
            repo: record.repo.clone(),
            base_commit: record.base_commit.clone(),
            forked_at: record.forked_at.clone(),
            linked: record.linked,
        });
    }

    // Only owners the update path can run are listed as outdated - the same
    // `update_refusal` rule `build_update_request` applies - so Home never
    // offers an update the backend would refuse.
    let project_paths: Vec<PathBuf> = skills
        .iter()
        .flat_map(|skill| skill.deployments.iter())
        .filter_map(|deployment| deployment.project_path.as_deref().map(PathBuf::from))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let ledgers = super::skill_ownership::load_ownership_ledgers(home, &project_paths);
    // A skill split into per-agent copies keeps its `.skill-lock.json` row,
    // so the update check still tracks it. Its copies take that owner id so
    // the badge and the Update action reach them. Only a copy whose registry
    // row names the lock row's source qualifies: a same-name copy installed
    // from elsewhere keeps its own owner.
    if let Some(global) = ledgers
        .iter()
        .find(|ledger| ledger.scope == super::skill_dto::InstallScope::Global)
    {
        let registry = super::skill_fork_registry::read_fork_registry_or_default(home);
        for skill in skills.iter_mut() {
            let Some(entry) = global.lock.skills.get(&skill.name) else {
                continue;
            };
            for deployment in skill.deployments.iter_mut().filter(|deployment| {
                deployment.owner_kind == super::skill_ownership::LifecycleOwnerKind::Copy
                    && deployment.owner_id.is_none()
                    && deployment.scope == "global"
                    && deployment.destination
                        == super::skill_deployment::SkillDestination::PerHarness
                    && skill_studio_core::identity::tracks_split_copy(
                        &entry.source,
                        &entry.source_type,
                        entry.skill_path.is_some(),
                        registry
                            .copies
                            .get(&deployment.id)
                            .and_then(|record| record.split_source.as_deref()),
                    )
            }) {
                deployment.owner_id = Some(format!("owner:v1/global/{}", skill.name));
            }
        }
    }
    use super::skill_ownership::LifecycleOwnerKind;
    use skill_studio_core::reported_sources::{
        dotagents_listed, reported_upstream, UPDATE_SKIPPED,
    };
    let mut listed_by_project = BTreeMap::new();
    let plugin_updates = skill_plugin_update::read_plugin_updates(home, projects, plugin_versions);
    for skill in skills.iter_mut() {
        let mut seen_owners: Vec<&str> = Vec::new();
        for deployment in &skill.deployments {
            let Some(owner_id) = deployment.owner_id.as_deref() else {
                continue;
            };
            if seen_owners.contains(&owner_id) {
                continue;
            }
            seen_owners.push(owner_id);
            let Some(state) =
                skill_update_check::state_for_owner(update_store, owner_id, current_owner_ids)
                    .filter(|state| skill_update_check::has_update(state))
                    // A check says nothing about a fork pulled since, here, by an agent
                    // or on another computer.
                    .filter(|state| {
                        deployment.owner_kind != super::skill_ownership::LifecycleOwnerKind::Fork
                            || !forks
                                .get(&skill.name)
                                .is_some_and(|fork| pulled_since(fork, state))
                    })
            else {
                continue;
            };
            let owned = || {
                skill
                    .deployments
                    .iter()
                    .filter(|candidate| candidate.owner_id.as_deref() == Some(owner_id))
            };
            // Update leaves a parked skill alone, so its row offers Unpark.
            let shared_copy_parked = owned().any(|copy| {
                copy.parked_origin
                    .as_ref()
                    .is_some_and(|origin| origin.kind == "universal")
            });
            if shared_copy_parked || owned().all(|copy| copy.scope == "parked") {
                continue;
            }
            let adapter =
                super::skill_lifecycle::owner_adapter_deployment(owned()).unwrap_or(deployment);
            if super::skill_lifecycle::update_refusal(adapter, &skill.name, &ledgers).is_some() {
                continue;
            }
            let reason = if adapter.reported_source {
                Some(UPDATE_SKIPPED)
            } else {
                match adapter.owner_kind {
                    LifecycleOwnerKind::Fork => skill
                        .fork
                        .as_ref()
                        .filter(|fork| reported_upstream(&fork.origin_source, Some(&fork.repo)))
                        .map(|_| UPDATE_SKIPPED),
                    LifecycleOwnerKind::Dotagents | LifecycleOwnerKind::WildcardDotagents => {
                        let project = adapter.project_path.as_deref().map(Path::new);
                        let listed = listed_by_project
                            .entry(project.map(Path::to_owned))
                            .or_insert_with(|| {
                                dotagents_listed(&skill_studio_host::RealFs, home, project)
                            });
                        listed.contains(&skill.name).then_some(UPDATE_SKIPPED)
                    }
                    _ => None,
                }
            };
            skill.update_owner_ids.push(owner_id.to_string());
            skill.update_owners.push(super::skill_dto::OwnerUpdateInfo {
                reported_source: reason.map(|why| format!("This update would fetch code {why}.")),
                owner_id: owner_id.to_string(),
                latest_commit: state.latest_commit.clone(),
                latest_commit_at: state.latest_commit_at.clone(),
                plugin_scope: None,
                plugin_project_path: None,
            });
        }
        // Plugins have no ledger owner; their update state comes straight
        // from Claude Code's own files on every build.
        let mut plugin_ids: Vec<&str> = skill
            .deployments
            .iter()
            .filter_map(|deployment| deployment.plugin.as_ref())
            .filter(|plugin| plugin.harness == "Claude Code")
            .map(|plugin| plugin.id.as_str())
            .collect();
        plugin_ids.sort_unstable();
        plugin_ids.dedup();
        for plugin_id in plugin_ids {
            let Some(installs) = plugin_updates.get(plugin_id) else {
                continue;
            };
            let owner_id = skill_plugin_update::plugin_owner_id(plugin_id);
            skill.update_owner_ids.push(owner_id.clone());
            for install in installs {
                skill.update_owners.push(super::skill_dto::OwnerUpdateInfo {
                    reported_source: None,
                    owner_id: owner_id.clone(),
                    latest_commit: None,
                    latest_commit_at: None,
                    plugin_scope: Some(install.scope.clone()),
                    plugin_project_path: install.project_path.clone(),
                });
            }
        }
        skill.has_update = !skill.update_owner_ids.is_empty();
        let shared_metadata = skill.update_owners.first().filter(|first| {
            skill.update_owners.iter().all(|update| {
                update.latest_commit == first.latest_commit
                    && update.latest_commit_at == first.latest_commit_at
            })
        });
        skill.update_commit = shared_metadata.and_then(|update| update.latest_commit.clone());
        skill.update_commit_at = shared_metadata.and_then(|update| update.latest_commit_at.clone());
    }

    let parked_paths: Vec<&str> = skills
        .iter()
        .flat_map(|skill| &skill.deployments)
        .filter(|deployment| deployment.scope == "parked")
        .map(|deployment| deployment.path.as_str())
        .collect();
    let park_times = park_event_times(
        &super::core_runtime::history_db_path(&super::core_runtime::data_root()),
        &parked_paths,
    )?;
    for skill in skills.iter_mut() {
        // A skill with any live copy is not parked as a whole: its parked
        // copies show as their own rows (and as "left behind" when a live
        // copy sits at the same origin).
        let fully_parked =
            !skill.deployments.is_empty() && skill.deployments.iter().all(|d| d.scope == "parked");
        if !fully_parked {
            continue;
        }
        skill.parked = true;
        let record = fork_registry.parked.get(&skill.name).filter(|record| {
            let expected = if record.skill_dir.as_os_str().is_empty() {
                home.join(".agents/skills-parked").join(&skill.name)
            } else {
                record.skill_dir.clone()
            };
            skill.deployments.iter().any(|deployment| {
                deployment.scope == "parked"
                    && Path::new(&deployment.path) == expected
                    && (record.deployment_id.is_empty() || deployment.id == record.deployment_id)
            })
        });
        if let Some(record) = record {
            skill.parked_at = Some(record.parked_at.clone());
            skill.source_kind = record.source_kind;
        } else {
            skill.parked_at = skill
                .deployments
                .iter()
                .filter_map(|deployment| park_times.get(&deployment.path))
                .max()
                .cloned();
        }
    }

    for skill in skills.iter_mut() {
        for deployment in &mut skill.deployments {
            if deployment.agent == "Codex" {
                deployment.codex_implicit_invocation =
                    read_codex_allow_implicit_invocation(&PathBuf::from(&deployment.path));
            }
        }
    }

    // Invocation policy comes straight from the already-parsed frontmatter
    // fields (`frontmatter_fields` is stringified, since that's shared with
    // the dashboard's "extra fields" display).
    for skill in skills.iter_mut() {
        let disable_model = skill
            .frontmatter_fields
            .get("disable-model-invocation")
            .map(|v| v == "true");
        let user_invocable = skill
            .frontmatter_fields
            .get("user-invocable")
            .map(|v| v == "true");
        skill.invocation =
            super::frontmatter::invocation_policy_from(disable_model, user_invocable).0;
    }
    Ok(())
}

/// Runs core `ops::scan` over `home`/`project_paths`, restricted to `names`
/// when non-empty (see `ScanRequest::skills` - `ops::process_entries` skips
/// every non-matching directory entry before it does any per-skill work, so
/// a targeted scan costs a walk of the (small, fixed) root list plus real
/// work for only the named skills, not a full rebuild), and returns its
/// `Inventory`'s skills for `skill_assembly::assemble_installed_skills` to
/// build `InstalledSkill`/`Deployment` records from - every scan fact comes
/// from here now, not from the desktop's own scanner. The scan leases at
/// the same `<data_root>/leases` the write commands use (see
/// `write_lease.rs`), shared for the read, so a writer and a scan exclude
/// each other while two scans do not. `history_root` sits next to
/// `update_check_path` - `scan` never writes, so a fresh, otherwise-unused
/// directory is fine; `NoHistoryOpener` (from `default_ports`) means the
/// history store is never touched.
///
/// A scan on a thread that already holds a write lease (a command rebuilding
/// the snapshot before it mutates) takes no lease of its own: advisory locks
/// do not nest within one process, so it would wait on itself.
///
/// Budget-limited scans carry partial inventory. Fatal scan failures carry an
/// error; the snapshot builder returns it before publication. Unread roots
/// remain available for targeted callers that schedule a full retry.
pub(crate) struct CoreScanResult {
    pub error: Option<String>,
    pub skills: Vec<skill_studio_core::dto::InstalledSkillDto>,
    pub completeness: skill_studio_core::dto::Completeness,
    pub observations: Vec<skill_studio_core::dto::Observation>,
    /// Roots this run could not read - see `Inventory::unread_roots`. On the
    /// total-failure branch below (the `Runtime` itself failed to build, so
    /// `ops::scan` never ran), every root under `home`, a tracked project,
    /// `CODEX_HOME`, or the `OpenCode` config root counts as unread, since
    /// nothing was scanned at all.
    pub unread_roots: Vec<PathBuf>,
    /// Lock entries in any scope whose folder is gone - see `Inventory::lock_only`.
    pub lock_only: Vec<skill_studio_core::dto::LockOnlySkill>,
}

/// Lease provider for a scan whose thread already holds the write lease:
/// grants without locking, since the caller's exclusive lease already keeps
/// every other writer and scan out.
struct CallerHoldsLease;

struct CallerHeldHandle {
    keys: Vec<skill_studio_core::ports::LeaseKey>,
    mode: skill_studio_core::ports::LeaseMode,
}

impl skill_studio_core::ports::LeaseHandle for CallerHeldHandle {
    fn keys(&self) -> &[skill_studio_core::ports::LeaseKey] {
        &self.keys
    }

    fn mode(&self) -> skill_studio_core::ports::LeaseMode {
        self.mode
    }
}

impl skill_studio_core::ports::LeaseProvider for CallerHoldsLease {
    fn acquire(
        &self,
        keys: &[skill_studio_core::ports::LeaseKey],
        mode: skill_studio_core::ports::LeaseMode,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn skill_studio_core::ports::LeaseHandle>, skill_studio_core::error::CoreError>
    {
        Ok(Box::new(CallerHeldHandle {
            keys: keys.to_vec(),
            mode,
        }))
    }
}

/// The one [`ScanMemo`](skill_studio_core::scan_memo::ScanMemo) of this
/// app process. Each scan reads, hashes and tokenizes only the skill
/// folders that changed since the scan before.
pub(super) fn desktop_scan_memo() -> std::sync::Arc<skill_studio_core::scan_memo::ScanMemo> {
    static MEMO: std::sync::LazyLock<std::sync::Arc<skill_studio_core::scan_memo::ScanMemo>> =
        std::sync::LazyLock::new(Default::default);
    MEMO.clone()
}

pub(crate) fn core_scan_installed_skills(
    home: &Path,
    project_paths: &[PathBuf],
    update_check_path: &Path,
    names: &[String],
) -> CoreScanResult {
    core_scan_with_watcher(home, project_paths, update_check_path, names, None)
}

fn core_scan_with_watcher(
    home: &Path,
    project_paths: &[PathBuf],
    update_check_path: &Path,
    names: &[String],
    watched: Option<(&mut WatchedRoots, Option<&BTreeSet<PathBuf>>)>,
) -> CoreScanResult {
    let data_dir = update_check_path
        .parent()
        .map_or_else(|| home.to_path_buf(), Path::to_path_buf);
    let lease_root = super::core_runtime::data_root().join("leases");
    let history_root = data_dir.join("core-history");

    // Fixture mode: `home` is the fixture root (see
    // `apply_fixture_home_override`), so the config root must stay under it
    // even when the ambient `XDG_CONFIG_HOME`/`OPENCODE_CONFIG_DIR` point
    // somewhere else, or a checklist run silently reads/writes the real
    // user's OpenCode config - see `opencode_config_root`.
    let opencode_config_root_path = opencode_config_root(home);
    let mut scope = if std::env::var_os("SKILL_STUDIO_FIXTURE").is_some() {
        skill_studio_core::scope::RuntimeScope::fixture(home)
    } else {
        skill_studio_host::resolve_agent_homes(skill_studio_core::scope::RuntimeScope::live(
            home,
            history_root,
        ))
    };
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: project_paths.to_vec(),
    };
    scope.opencode_config_root = Some(opencode_config_root_path.clone());
    // A background refresh can wait for a running write to release the lease;
    // the 2s default keeps stateless CLI/MCP reads from hanging behind one.
    scope.read_timeout_ms = 60_000;

    let catalog = std::sync::Arc::new(skill_studio_core::harness::HarnessCatalog::builtin());
    let mut ports = skill_studio_host::default_ports(lease_root, catalog);
    ports.scan_memo = Some(desktop_scan_memo());
    if std::env::var_os("SKILL_STUDIO_FIXTURE").is_some() {
        ports.history = std::sync::Arc::new(skill_studio_host::GuardedNoHistoryOpener::new(
            home.join(".history"),
        ));
    }
    if super::write_lease::current_thread_holds_home_lease() {
        ports.leases = std::sync::Arc::new(CallerHoldsLease);
    }
    ports.telemetry = skill_studio_host::telemetry::port(
        skill_studio_host::telemetry::Surface::Desktop,
        env!("CARGO_PKG_VERSION"),
    );
    let request = skill_studio_core::dto::ScanRequest {
        skills: names
            .iter()
            .map(|name| skill_studio_core::identity::SkillName(name.clone()))
            .collect(),
        ..Default::default()
    };
    let result = (|| {
        let rt = skill_studio_core::ports::Runtime::new(&scope, ports)?;
        let ctx = skill_studio_core::ports::OpContext::uncancellable(
            skill_studio_core::identity::CorrelationId("desktop-scan".into()),
        );
        match watched {
            Some((roots, changed)) => roots.scan(&rt, &ctx, changed),
            None => skill_studio_core::ops::scan(&rt, &ctx, &request),
        }
    })();

    match result {
        Ok(inventory) => CoreScanResult {
            error: None,
            skills: inventory.skills,
            completeness: inventory.completeness,
            observations: inventory.observations,
            unread_roots: inventory.unread_roots,
            lock_only: inventory.lock_only,
        },
        Err(e) => {
            eprintln!("skill refresh: core scan failed: {e}");
            let mut unread_roots = vec![home.to_path_buf()];
            unread_roots.extend(project_paths.iter().cloned());
            // The scan itself also reaches `CODEX_HOME` and the OpenCode
            // config root, both of which can live outside `home` - a
            // carry-over that stops at `home` would drop every previous
            // deployment under either when the whole scan errors. A root
            // already under a listed one is skipped so the banner counts
            // each unread location once.
            for extra in [
                scope.codex_home_or_default(),
                opencode_config_root_path.clone(),
            ] {
                if !unread_roots.iter().any(|root| extra.starts_with(root)) {
                    unread_roots.push(extra);
                }
            }
            CoreScanResult {
                error: Some(e.to_string()),
                skills: Vec::new(),
                completeness: skill_studio_core::dto::Completeness::Partial,
                observations: vec![skill_studio_core::dto::Observation {
                    root: None,
                    message: e.to_string(),
                }],
                unread_roots,
                lock_only: Vec::new(),
            }
        }
    }
}

/// The home folders macOS asks the user about before an app may list them.
const PRIVACY_FOLDERS: [&str; 3] = ["Desktop", "Documents", "Downloads"];

/// True when macOS refuses to list `dir` for privacy: it answers `EPERM`.
/// Missing file permissions answer `EACCES`, which System Settings can't fix.
fn macos_denies_listing(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_err_and(|error| error.raw_os_error() == Some(libc::EPERM))
}

/// The folder a tracked pattern lists: `~/Documents` for `~/Documents/*`.
/// Its projects are found before the scan, so a refusal there is not in
/// `unread_roots`.
fn tracked_pattern_parents(home: &Path, tracked: &TrackedProjects) -> Vec<PathBuf> {
    tracked
        .added
        .iter()
        .filter(|added| tracked_projects::is_pattern(added))
        .filter_map(|added| Some(tracked_projects::expand_home(added, home).parent()?.into()))
        .collect()
}

/// The [`PRIVACY_FOLDERS`] that hold one of `dirs` macOS refuses to list.
/// Paths are compared after links resolve, which needs no permission: a
/// skill folder elsewhere can link into Documents.
fn blocked_privacy_folders(
    home: &Path,
    dirs: &[PathBuf],
    is_denied: impl Fn(&Path) -> bool,
) -> Vec<String> {
    if dirs.is_empty() {
        return Vec::new();
    }
    let resolve = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let dirs: Vec<PathBuf> = dirs.iter().map(|dir| resolve(dir)).collect();
    PRIVACY_FOLDERS
        .iter()
        .filter(|name| {
            let folder = resolve(&home.join(name));
            dirs.iter()
                .any(|dir| dir.starts_with(&folder) && is_denied(dir))
        })
        .map(|name| (*name).to_string())
        .collect()
}

/// Formats one core `Observation` for `SkillSnapshot::scan_observations`:
/// the message, prefixed by a display of its root when it has one.
fn describe_observation(observation: &skill_studio_core::dto::Observation) -> String {
    match &observation.root {
        Some(root) => format!("{}: {}", describe_root(root), observation.message),
        None => observation.message.clone(),
    }
}

/// A short, human-readable name for a scan root, for `describe_observation`.
fn describe_root(root: &skill_studio_core::identity::RootRef) -> String {
    let scope = match &root.scope {
        skill_studio_core::identity::RootScope::Global => "global".to_string(),
        skill_studio_core::identity::RootScope::Project(project) => {
            format!("project {}", project.0.display())
        }
    };
    let kind = match &root.kind {
        skill_studio_core::identity::RootKind::Harness(folder) => {
            format!("{} root", folder.agent())
        }
        skill_studio_core::identity::RootKind::Universal => "universal root".to_string(),
        skill_studio_core::identity::RootKind::Legacy(id) => {
            format!("{} legacy root", id.as_str())
        }
        skill_studio_core::identity::RootKind::Parked => "parked root".to_string(),
        skill_studio_core::identity::RootKind::PluginCache(id) => {
            format!("{} plugin cache", id.as_str())
        }
    };
    format!("{scope} {kind}")
}

/// `candidates` plus the folders the user added by hand, minus the ones they
/// stopped tracking, folders that no longer exist, and the home directory -
/// see `skill_studio_core::tracked_projects::TrackedProjects::resolve`, which
/// does the actual set arithmetic against the saved
/// `~/.agents/skill-studio.json` lists.
pub(crate) fn resolve_project_paths(
    home: &Path,
    candidates: impl IntoIterator<Item = PathBuf>,
) -> Vec<PathBuf> {
    let tracked = TrackedProjects::read(&skill_studio_host::RealFs, home);
    tracked
        .resolve(&skill_studio_host::RealFs, home, candidates)
        .into_iter()
        .map(|root| root.lexical)
        .collect()
}

/// The project set a snapshot is built from: discovered projects, resolved
/// against the user's saved additions/exclusions.
pub(crate) fn effective_project_paths(home: &Path) -> Result<Vec<PathBuf>, String> {
    project_paths_looking(home, &mut |_| {})
}

/// [`effective_project_paths`], which tells `look` each path it looks at for
/// agents' settings.
fn project_paths_looking(home: &Path, look: Look<'_>) -> Result<Vec<PathBuf>, String> {
    let registry = super::skill_fork_registry::read_fork_registry(home)
        .map_err(|error| format!("Could not resolve projects from lifecycle registry: {error}"))?;
    Ok(registry
        .projects
        .unwrap_or_default()
        .resolve(
            &skill_studio_host::RealFs,
            home,
            skill_studio_host::discover_skill_projects_looking(home, look),
        )
        .into_iter()
        .map(|root| root.lexical)
        .collect())
}

/// Build a fresh snapshot from `home`, refreshing the invocation index along
/// the way. Pure aside from the filesystem reads, so it's the unit under test
/// for "a tracked project's skills show up in the snapshot" without needing a
/// running Tauri app.
pub fn build_snapshot(
    home: &Path,
    invocation_index: &mut SkillInvocationIndex,
    paths: BuildPaths,
    now: DateTime<Utc>,
) -> Result<(SkillSnapshot, SkillUseRefreshReport), String> {
    build_snapshot_releasing(home, Some(invocation_index), paths, now, None, None, || {})
}

struct ManagedScan<'a> {
    projects: Vec<PathBuf>,
    roots: &'a mut WatchedRoots,
    changed: Option<&'a BTreeSet<PathBuf>>,
    previous: Option<&'a SkillSnapshot>,
}

/// Drops `scan_lease` once the skill folders are read. An absent index leaves
/// invocation fields empty; managed refreshes carry the previous fields and
/// schedule indexing separately.
/// Transcript indexing, database queries and cache writes have no time limit
/// and read nothing a skill write changes, so a write must not wait on them.
/// `after_scan_reads` runs right after the drop; tests use it to pause there.
fn build_snapshot_releasing(
    home: &Path,
    invocation_index: Option<&mut SkillInvocationIndex>,
    paths: BuildPaths,
    now: DateTime<Utc>,
    scan_lease: Option<super::write_lease::ScanLeaseGuard>,
    managed: Option<ManagedScan<'_>>,
    after_scan_reads: impl FnOnce(),
) -> Result<(SkillSnapshot, SkillUseRefreshReport), String> {
    let total_start = Instant::now();
    let BuildPaths {
        cache_path,
        update_check_path,
    } = paths;
    let projects_start = Instant::now();
    let (project_paths, mut watched, previous) = match managed {
        Some(scan) => (
            scan.projects,
            Some((scan.roots, scan.changed)),
            scan.previous,
        ),
        None => (effective_project_paths(home)?, None, None),
    };
    let projects_ms = projects_start.elapsed().as_millis();

    let scan_start = Instant::now();
    let core_result = core_scan_with_watcher(
        home,
        &project_paths,
        update_check_path,
        &[],
        watched
            .as_mut()
            .map(|(roots, paths)| (&mut **roots, *paths)),
    );
    if let Some(error) = core_result.error {
        return Err(error);
    }
    let scan_ms = scan_start.elapsed().as_millis();
    let scan_partial = core_result.completeness == skill_studio_core::dto::Completeness::Partial;
    let scan_observations: Vec<String> = core_result
        .observations
        .iter()
        .map(describe_observation)
        .collect();
    if scan_partial {
        eprintln!(
            "skill refresh: core scan partial ({} roots not scanned)",
            scan_observations.len()
        );
    }
    let core_skills = core_result.skills;
    let unread_roots = core_result.unread_roots;
    let lock_only = core_result.lock_only;

    let lock_fs = skill_studio_host::RealFs::new();
    let lock = lock_file::read_lock_file(&lock_fs, &skill_studio_host::global_lock_file_path(home))
        .map_err(|error| format!("Skill refresh could not read lock file: {error}"))?;
    let fork_registry = super::skill_fork_registry::read_fork_registry(home)
        .map_err(|error| format!("Skill refresh could not read lifecycle registry: {error}"))?;
    let mut maybe_blocked = unread_roots.clone();
    if let Some(tracked) = &fork_registry.projects {
        maybe_blocked.extend(tracked_pattern_parents(home, tracked));
    }
    let blocked_folders = blocked_privacy_folders(home, &maybe_blocked, macos_denies_listing);
    let assembly_start = Instant::now();
    let mut skills = skill_assembly::assemble_installed_skills(&core_skills, &lock, &lock_only);
    let assembly_ms = assembly_start.elapsed().as_millis();

    let update_store = skill_update_check::read_update_check_store_at(update_check_path);
    let update_check = skill_update_check::summarize_current(&update_store, home, &project_paths);

    let current_owner_ids = snapshot_owner_ids(&skills);
    let mut kept = Vec::new();
    if let (Some((roots, Some(_))), Some(previous)) = (&watched, previous) {
        let by_name: BTreeMap<_, _> = previous.skills.iter().map(|s| (&s.name, s)).collect();
        skills.retain(|skill| {
            if !roots.refreshed_names().contains(&skill.name) {
                if let Some(old) = by_name.get(&skill.name) {
                    kept.push((*old).clone());
                    return false;
                }
            }
            true
        });
    }
    let overlays_start = Instant::now();
    apply_skill_snapshot_overlays(
        home,
        &project_paths,
        &mut skills,
        &fork_registry,
        &update_store,
        &skill_plugin_update::read_plugin_versions_beside(update_check_path),
        &current_owner_ids,
    )?;
    if !kept.is_empty() {
        skills.append(&mut kept);
        skills.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let overlays_ms = overlays_start.elapsed().as_millis();

    drop(scan_lease);
    after_scan_reads();

    let skill_names: Vec<String> = skills.iter().map(|skill| skill.name.clone()).collect();
    let known_skills: BTreeSet<String> = skill_names.iter().cloned().collect();
    let invocations_start = Instant::now();
    let (stats, heatmap, report) = if let Some(index) = invocation_index {
        let sources = activity_sources_or_disabled(home);
        let report = index.refresh(home, &sources);
        if let Err(error) = index.save(cache_path) {
            eprintln!("skill refresh: failed to save invocation cache: {error}");
        }
        let repos = index.project_repos(home, &project_paths);
        let filter = SkillUseFilter {
            known_skills: &known_skills,
            sources: &sources,
            repos: &repos,
        };
        (
            index.stats_with_history_at(now, &filter),
            index.heatmap_at(now, &filter),
            report,
        )
    } else {
        (
            (Vec::new(), BTreeSet::new()),
            InvocationHeatmap::default(),
            SkillUseRefreshReport::default(),
        )
    };
    let (invocations, agents_with_history) = stats;
    let invocations_ms = invocations_start.elapsed().as_millis();
    let skill_count = skills.len();
    let repos = project_repos(home, &project_paths);
    let project_folders: Vec<String> = project_paths
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let projects: BTreeSet<&str> = project_folders
        .iter()
        .map(|folder| repos.project_of(folder))
        .collect();
    let projects = projects.into_iter().map(str::to_owned).collect();

    let snapshot = SkillSnapshot {
        revision: 0,
        skills_revision: 0,
        skills,
        projects,
        project_folders,
        project_repos: repos.into_map(),
        invocations,
        agents_with_history: Some(agents_with_history),
        history_status: report.history_status.clone(),
        heatmap,
        scanned_at: now.to_rfc3339(),
        update_check,
        opencode_config_kind: skill_studio_core::opencode_config::detect_config_kind(
            &skill_studio_host::RealFs::new(),
            &opencode_config_root(home),
        ),
        scan_partial,
        scan_observations,
        unread_roots,
        blocked_folders,
    };

    let total_ms = total_start.elapsed().as_millis();
    let rest_ms = total_ms
        .saturating_sub(projects_ms)
        .saturating_sub(scan_ms)
        .saturating_sub(assembly_ms)
        .saturating_sub(overlays_ms)
        .saturating_sub(invocations_ms);
    eprintln!(
        "skill refresh: full rebuild {total_ms} ms (projects {projects_ms} ms, scan {scan_ms} ms, assembly {assembly_ms} ms, overlays {overlays_ms} ms, invocations {invocations_ms} ms, rest {rest_ms} ms; {skill_count} skills)"
    );

    Ok((snapshot, report))
}

/// Which kind of rebuild a single filesystem-watch event implies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEventKind {
    /// Rebuild the full snapshot (skills, projects, plugin caches, ...).
    Skills,
    /// Only the invocation index needs to be refreshed.
    Invocations,
    /// The event cannot change `snapshot.skills`, `snapshot.projects`, or the
    /// invocation index; do nothing.
    Ignored,
}

/// File and directory names that mark a path as a skill root, regardless of
/// where it lives.
const SKILL_DIR_NAMES: [&str; 3] = ["skills", "skill", "skills-parked"];

/// Harness directory names: a project's per-agent config/skill root. Their
/// creation or removal can change which skill roots exist, so it's a skills
/// change even though the directory itself holds no skill files yet.
const HARNESS_DIR_NAMES: [&str; 7] = [
    ".claude",
    ".codex",
    ".opencode",
    ".pi",
    ".cursor",
    ".grok",
    ".agents",
];

/// File names outside `claude_projects_dir` that are known config/lock
/// sources rather than skill directories, but still change `snapshot.skills`
/// or `snapshot.projects` when they change.
fn is_config_file_name(name: &std::ffi::OsStr, home: &Path) -> bool {
    let fork_registry_name = super::skill_fork_registry::fork_registry_path(home)
        .file_name()
        .map(std::borrow::ToOwned::to_owned);
    name == lock_file::LOCK_FILE_NAME
        || name == "config.toml"
        || name == "opencode.json"
        || name == "opencode.jsonc"
        || name == "skill-studio.json"
        || name == "settings.json"
        || name == "settings.local.json"
        || name == "agents.toml"
        || name == "agents.lock"
        || fork_registry_name.is_some_and(|fork_name| name == fork_name)
}

/// Editor and OS temp files that are never a skill's content.
fn is_editor_temp_name(name: &str) -> bool {
    name == "4913"
        || name == ".DS_Store"
        || name.ends_with('~')
        || Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("swp"))
}

/// A dotfile such as `.gitignore` that is not an OS or editor temp file. Only
/// meaningful for a path already known to sit inside a skill folder, where
/// the scan hashes and counts it.
fn is_skill_content_dotfile(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        name.starts_with('.') && !is_editor_temp_name(&name) && !path.is_dir()
    })
}

/// A file (not a directory) that cannot change `snapshot.skills`: a dotfile
/// the app does not read, or an editor/OS temp file. A dotfile such as
/// `.last-complete-round`, which another app rewrites inside
/// `~/.agents/skills/synced/<id>/`, must not queue a rebuild. A directory is
/// never noise: harness directories (`.claude`, ...) and the move-aside
/// holding directory are dot-named and their creation or removal matters.
/// A removed path no longer exists, so it counts as a file.
fn is_noise_file(path: &Path, home: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    if is_config_file_name(name, home) || path.is_dir() {
        return false;
    }
    let name = name.to_string_lossy();
    is_editor_temp_name(&name)
        || (name.starts_with('.')
            && !HARNESS_DIR_NAMES.contains(&name.as_ref())
            && name != skill_studio_core::identity::MOVE_ASIDE_DIR_NAME)
}

/// The skill roots and skill names a watch batch is mapped against, taken
/// from the current snapshot.
struct KnownSkills {
    roots: Vec<PathBuf>,
    names: BTreeSet<String>,
}

impl KnownSkills {
    fn from_snapshot(home: &Path, snapshot: &SkillSnapshot) -> Self {
        let projects: Vec<PathBuf> = snapshot.project_folders.iter().map(PathBuf::from).collect();
        Self {
            roots: agents::skill_roots(home, &projects)
                .into_iter()
                .map(|root| root.path)
                .collect(),
            names: snapshot
                .skills
                .iter()
                .map(|skill| skill.name.clone())
                .collect(),
        }
    }

    /// The name of the known skill whose existing folder holds `path`, mapped
    /// the way the scan lays skills out: `<root>/<name>/...`, or
    /// `<root>/<move-aside dir>/<name>/...` for a moved-aside skill. `None`
    /// for the folder or link itself (created or removed), for a folder that
    /// is gone or not a known skill yet, and for any path outside the roots.
    fn skill_containing(&self, path: &Path) -> Option<String> {
        self.roots.iter().find_map(|root| {
            let relative = path.strip_prefix(root).ok()?;
            let mut parts = relative.components();
            let first = parts.next()?.as_os_str().to_str()?;
            let (skill_dir, name, inner) =
                if first == skill_studio_core::identity::MOVE_ASIDE_DIR_NAME {
                    let name = parts.next()?.as_os_str().to_str()?;
                    (root.join(first).join(name), name, parts.next())
                } else {
                    (root.join(first), first, parts.next())
                };
            inner?;
            (self.names.contains(name) && skill_dir.is_dir()).then(|| name.to_string())
        })
    }
}

/// What one debounced batch of watch events asks for.
#[derive(Debug, Default, PartialEq, Eq)]
struct WatchBatchPlan {
    /// A rescan request or the first change outside a known root.
    full_rebuild_by: Option<PathBuf>,
    /// Paths within cached roots, including newly created or deleted skills.
    changed_paths: BTreeSet<PathBuf>,
    invocations: bool,
}

fn plan_watch_batch<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
    home: &Path,
    claude_projects_dir: &Path,
    opencode_databases: &[PathBuf],
    known: Option<&KnownSkills>,
) -> WatchBatchPlan {
    let mut plan = WatchBatchPlan::default();
    for path in paths {
        if path == Path::new(RESCAN_KEY) {
            plan.full_rebuild_by = Some(path.to_owned());
            continue;
        }
        if known.is_some()
            && path.ends_with("plugins/installed_plugins.json")
            && path == skill_studio_host::agent_path(home, ".claude/plugins/installed_plugins.json")
        {
            plan.changed_paths
                .insert(skill_studio_host::agent_path(home, ".claude/plugins/cache"));
            continue;
        }
        if known.is_some()
            && path.ends_with(".origin")
            && path.starts_with(
                home.join(skill_studio_core::identity::PARKED_ROOT_RELATIVE)
                    .join("projects"),
            )
        {
            plan.changed_paths.insert(path.to_owned());
            continue;
        }
        // The scan hashes dotfiles inside a skill folder, so an edit there
        // changes that skill's row even though `classify_watch_event` treats
        // a bare dotfile as noise.
        if is_skill_content_dotfile(path) && known.and_then(|k| k.skill_containing(path)).is_some()
        {
            plan.changed_paths.insert(path.to_owned());
            continue;
        }
        match classify_watch_event(path, home, claude_projects_dir, opencode_databases) {
            WatchEventKind::Skills => {
                let within_root = known.is_some_and(|known| {
                    known
                        .roots
                        .iter()
                        .any(|root| path != root && path.starts_with(root))
                        || plugin_cache_containing(path, home).is_some_and(|root| path != root)
                });
                if within_root {
                    plan.changed_paths.insert(path.to_owned());
                } else {
                    plan.full_rebuild_by.get_or_insert_with(|| path.to_owned());
                }
            }
            WatchEventKind::Invocations => plan.invocations = true,
            WatchEventKind::Ignored => {}
        }
    }
    if plan.full_rebuild_by.is_some() {
        plan.changed_paths.clear();
    }
    plan
}

/// Whether any component of `path` is a skill directory name.
fn has_skill_dir_component(path: &Path) -> bool {
    path.components()
        .any(|c| SKILL_DIR_NAMES.iter().any(|name| c.as_os_str() == *name))
}

/// The native plugin cache directory `path` is in, if any.
fn plugin_cache_containing(path: &Path, home: &Path) -> Option<PathBuf> {
    [
        skill_studio_host::agent_path(home, ".claude/plugins/cache"),
        skill_studio_host::agent_path(home, ".codex/plugins/cache"),
    ]
    .into_iter()
    .find(|cache| path.starts_with(cache))
}

/// Whether `path` is the harness's bookkeeping in a plugin cache, such as
/// Claude Code's `.in_use/<pid>` lock, written each time a Claude Code process
/// starts or stops, or its `temp_git_*` marketplace clone. The plugin walk skips these entries
/// (`skill_studio_core::harness::is_plugin_cache_bookkeeping`), so they cannot
/// change the scan. The rule stops where the walk does: at the `skills/`
/// folder of a plugin root (a folder holding a plugin manifest), which the
/// scan reads in full. A plugin or marketplace that is itself named `skills`
/// does not stop it.
fn is_plugin_cache_bookkeeping_path(path: &Path, cache: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(cache) else {
        return false;
    };
    let mut dir = cache.to_path_buf();
    for component in relative.components() {
        let name = component.as_os_str().to_string_lossy();
        if name == "skills" && is_plugin_root(&dir) {
            return false;
        }
        if skill_studio_core::harness::is_plugin_cache_bookkeeping(&name) {
            return true;
        }
        dir.push(component);
    }
    false
}

/// Whether `dir` holds a plugin manifest, the same test the plugin walk uses
/// to find a plugin root.
fn is_plugin_root(dir: &Path) -> bool {
    skill_studio_core::harness::PLUGIN_MANIFEST_CANDIDATES
        .iter()
        .any(|manifest| dir.join(manifest).is_file())
}

/// Classify a single filesystem-watch event. A path that is itself one of
/// `skill_studio_host::skill_use_watch_paths`' directories (created or
/// removed) triggers a full rebuild first, so the watch set gets reconciled
/// even though the directory didn't exist at startup. Claude Code names each
/// project directory under `claude_projects_dir` after the session's cwd, so
/// a new cwd always shows up as a new directory there: only an entry
/// directly under `claude_projects_dir` can change the project set. Every
/// other path under it is a transcript (new, changed, or deleted) and only
/// needs the invocation index refreshed; the index drops files that no
/// longer exist. Transcript-based project discovery reads under a byte
/// budget and can return a slightly different set on each run, so comparing
/// project sets is not a usable signal. A change under any other harness's
/// session-history directory named by `skill_studio_host::is_skill_use_change`
/// (`OpenCode`'s database, so far) is likewise invocations-only. Outside
/// `claude_projects_dir`, only paths that can actually change
/// `snapshot.skills` - a skill directory, a native plugin cache, a known
/// config/lock file, or a harness directory being created/removed - trigger
/// a rebuild; everything else (for example a git worktree's build output
/// under a project's `.claude/worktrees/*/target`) is ignored.
pub fn classify_watch_event(
    path: &Path,
    home: &Path,
    claude_projects_dir: &Path,
    opencode_databases: &[PathBuf],
) -> WatchEventKind {
    // `skill_use_watch_paths` and `is_skill_use_change` each derive an
    // OpenCode database list from `home`; this function calls both per
    // classified path, so the caller computes `opencode_databases` once per
    // watch batch (a debounced batch can hold many events) rather than this
    // function walking `home`'s OpenCode data directory again for each one.
    if skill_studio_host::skill_use_watch_paths_with_databases(home, opencode_databases)
        .iter()
        .any(|watch| watch.path == path)
    {
        return WatchEventKind::Skills;
    }

    if path.starts_with(claude_projects_dir) {
        return if path.parent() == Some(claude_projects_dir) {
            WatchEventKind::Skills
        } else {
            WatchEventKind::Invocations
        };
    }

    if skill_studio_host::is_skill_use_change_with_databases(home, path, opencode_databases) {
        return WatchEventKind::Invocations;
    }

    if is_noise_file(path, home) {
        return WatchEventKind::Ignored;
    }

    let plugin_cache = plugin_cache_containing(path, home);
    if plugin_cache
        .as_deref()
        .is_some_and(|cache| is_plugin_cache_bookkeeping_path(path, cache))
    {
        return WatchEventKind::Ignored;
    }

    let is_skills_change = has_skill_dir_component(path)
        || plugin_cache.is_some()
        || path
            .file_name()
            .is_some_and(|name| is_config_file_name(name, home))
        || path
            .file_name()
            .is_some_and(|name| HARNESS_DIR_NAMES.iter().any(|harness| name == *harness));

    if is_skills_change {
        WatchEventKind::Skills
    } else {
        WatchEventKind::Ignored
    }
}

/// Every filesystem path a change to which should trigger a rebuild, given
/// the currently known project paths: each global skill root and its parent
/// (so a directory created later is still picked up), each native plugin
/// cache and its parent, the lock file's and Codex config's containing
/// directories, every harness's session-history directory named by
/// `skill_studio_host::skill_use_watch_paths` (Claude Code's transcripts
/// recursively, `OpenCode`'s database directory non-recursively) and each of
/// their parents, and for each project, only its skill roots:
/// `<project>/<sub>/skills` (recursive, plus `<project>/.opencode/skill` for
/// `OpenCode`'s legacy singular dir), `<project>/<sub>` itself (non-recursive,
/// so a `skills` dir created later is still seen), and the project root
/// (non-recursive, so a `.claude` etc. created later is still seen).
/// Watching only the skill roots - rather than each `<project>/<sub>`
/// recursively - keeps unrelated churn under a harness dir (for example a
/// git worktree's build output under `.claude/worktrees/*/target`) from
/// triggering a rebuild.
pub fn desired_watch_paths(home: &Path, projects: &[PathBuf]) -> Vec<WatchPath> {
    let mut merged: BTreeMap<PathBuf, bool> = BTreeMap::new();
    let add = |merged: &mut BTreeMap<PathBuf, bool>, path: PathBuf, recursive: bool| {
        let entry = merged.entry(path).or_insert(false);
        *entry = *entry || recursive;
    };

    for root in agents::skill_roots(home, &[]) {
        if root.project_path.is_some() {
            continue; // global roots only; project roots are handled below
        }
        add(&mut merged, root.path.clone(), true);
        if let Some(parent) = root.path.parent() {
            add(&mut merged, parent.to_path_buf(), false);
        }
    }

    for cache_dir in [
        skill_studio_host::agent_path(home, ".claude/plugins/cache"),
        skill_studio_host::agent_path(home, ".codex/plugins/cache"),
    ] {
        if let Some(parent) = cache_dir.parent() {
            add(&mut merged, parent.to_path_buf(), false);
        }
        add(&mut merged, cache_dir, true);
    }

    add(&mut merged, home.join(".agents"), false);
    // `XDG_STATE_HOME` moves the skills CLI's lock out of `~/.agents`, to a
    // folder the first install makes, so that folder's parent is watched too.
    let lock_path = skill_studio_host::global_lock_file_path(home);
    if !lock_path.starts_with(home.join(".agents")) {
        for folder in lock_path.ancestors().skip(1).take(2) {
            add(&mut merged, folder.to_path_buf(), false);
        }
    }
    add(
        &mut merged,
        skill_studio_host::agent_path(home, ".codex"),
        false,
    );
    for watch in skill_studio_host::skill_use_watch_paths(home) {
        // A dir that doesn't exist yet at startup is skipped by
        // `reconcile_watchers`, so its parent is watched too (non-recursive)
        // - the same pattern the global skill roots above use - and
        // `classify_watch_event` reconciles the watch set once it appears.
        if let Some(parent) = watch.path.parent() {
            add(&mut merged, parent.to_path_buf(), false);
        }
        add(&mut merged, watch.path, watch.recursive);
    }
    add(
        &mut merged,
        skill_studio_host::agent_path(home, ".claude"),
        false,
    );

    for project in projects {
        for sub in HARNESS_DIR_NAMES {
            let sub_dir = project.join(sub);
            add(&mut merged, sub_dir.join("skills"), true);
            add(&mut merged, sub_dir.clone(), false);
        }
        add(&mut merged, project.join(".opencode/skill"), true);
        add(&mut merged, project.clone(), false);
    }

    merged
        .into_iter()
        .map(|(path, recursive)| WatchPath { path, recursive })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Writes `home`'s `skill-studio.json` with the given tracked-project
    /// lists, for tests that need `build_snapshot`/`effective_project_paths`
    /// to see an added or excluded folder without going through a Tauri
    /// command.
    fn write_tracked_projects(home: &Path, added: &[PathBuf], excluded: &[PathBuf]) {
        let mut registry = super::super::skill_fork_registry::read_fork_registry(home).unwrap();
        registry.projects.get_or_insert_default().added = added.to_vec();
        registry.projects.get_or_insert_default().excluded = excluded.to_vec();
        super::super::skill_fork_registry::write_fork_registry(home, &mut registry).unwrap();
    }

    #[test]
    fn parked_history_read_leaves_absent_folder_missing_or_creates_history() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("history");
        assert!(
            park_event_times(&folder.join("events.sqlite3"), &["parked"])
                .unwrap()
                .is_empty()
        );
        assert!(!folder.exists());
    }

    #[test]
    fn fixture_scan_refuses_newer_history_before_lease_or_creates_cache_files() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(home.join(".history")).unwrap();
        fs::write(home.join(".history/schema_version"), b"2\n").unwrap();
        let _env = super::super::test_support::OpencodeHomeGuard::new(&home);
        let leases = dir.path().join("leases");
        let lease = super::super::write_lease::WriteLease::with_lease_root(leases.clone());
        assert!(lease.acquire_scan_lease(&home, &[]).is_err());
        assert!(!leases.exists());
        let cache = dir.path().join("cache/updates.json");
        let scan = core_scan_installed_skills(&home, &[], &cache, &[]);
        assert!(scan.unread_roots.contains(&home));
        assert!(!cache.parent().unwrap().exists());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        assert_eq!(fs::read_dir(home.join(".history")).unwrap().count(), 1);
    }

    #[test]
    fn parked_history_read_refuses_newer_folder_or_opens_an_incompatible_database() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("schema_version");
        std::fs::write(&marker, b"2\n").unwrap();
        let error = park_event_times(&dir.path().join("events.sqlite3"), &["parked"]).unwrap_err();
        assert_eq!(
            error,
            skill_studio_host::newer_data_folder_message(skill_studio_host::NewerDataFolder {
                folder_version: 2,
                app_version: skill_studio_host::CURRENT_DATA_VERSION
            })
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn build_snapshot_excludes_stopped_tracking_project() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("tracked-project");
        fs::create_dir_all(project.join(".claude/skills/foo")).unwrap();
        fs::write(
            project.join(".claude/skills/foo/SKILL.md"),
            "---\nname: foo\ndescription: test\n---\nbody",
        )
        .unwrap();
        fs::create_dir_all(&home).unwrap();
        write_tracked_projects(
            &home,
            std::slice::from_ref(&project),
            std::slice::from_ref(&project),
        );

        let mut invocation_index = SkillInvocationIndex::default();
        let cache_path = tmp.path().join("cache.json");
        let (snapshot, _report) = build_snapshot(
            &home,
            &mut invocation_index,
            BuildPaths {
                cache_path: &cache_path,
                update_check_path: &tmp.path().join("update-check.json"),
            },
            Utc::now(),
        )
        .unwrap();

        assert!(!snapshot
            .projects
            .contains(&project.to_string_lossy().to_string()));
    }

    #[test]
    fn update_tracked_projects_a_malformed_file_is_an_error_and_left_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".agents")).unwrap();
        let path = home.join(".agents/skill-studio.json");
        fs::write(&path, b"not json").unwrap();
        let before = fs::read(&path).unwrap();

        let result =
            update_tracked_projects(&home, |tracked| tracked.track([PathBuf::from("/tmp/p")]));

        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    /// Build a minimal `SkillSnapshot` with one skill deployed at `dep_dir`,
    /// for `snapshot_owns_path` tests.
    fn fixture_snapshot(dep_dir: &Path) -> SkillSnapshot {
        use super::super::skill_dto::{Deployment, InstalledSkill};
        use super::super::SourceKind;

        SkillSnapshot {
            revision: 0,
            skills_revision: 0,
            skills: vec![InstalledSkill {
                name: "foo".to_string(),
                source: "manual".to_string(),
                source_type: "manual".to_string(),
                source_url: None,
                skill_path: None,
                installed_at: Utc::now().to_rfc3339(),
                updated_at: None,
                has_update: false,
                update_owner_ids: Vec::new(),
                update_owners: Vec::new(),
                update_commit: None,
                update_commit_at: None,
                source_kind: SourceKind::Manual,
                exceptions: Vec::new(),
                deployments: vec![Deployment {
                    agent: "Claude Code".to_string(),
                    scope: "project".to_string(),
                    path: dep_dir.to_string_lossy().to_string(),
                    is_symlink: false,
                    plugin: None,
                    ..Default::default()
                }],
                has_spec: false,
                description: None,
                spec_violations: Vec::new(),
                skill_md_tokens: 0,
                description_tokens: 0,
                folder_bytes: 0,
                file_count: 0,
                content_hash: String::new(),
                content_hashes: Vec::new(),
                modified_at: None,
                frontmatter_fields: BTreeMap::new(),
                folder_truncated: false,
                fork: None,
                parked: false,
                parked_at: None,
                invocation: super::super::frontmatter::InvocationPolicy::Both,
                health: Default::default(),
            }],
            projects: Vec::new(),
            project_folders: Vec::new(),
            project_repos: Default::default(),
            invocations: Vec::new(),
            agents_with_history: None,
            history_status: Default::default(),
            heatmap: InvocationHeatmap::default(),
            scanned_at: Utc::now().to_rfc3339(),
            update_check: Default::default(),
            opencode_config_kind: None,
            scan_partial: false,
            scan_observations: Vec::new(),
            unread_roots: Vec::new(),
            blocked_folders: Vec::new(),
        }
    }

    #[test]
    fn snapshot_owns_path_rejects_path_outside_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let dep_dir = tmp.path().join("foo");
        fs::create_dir_all(&dep_dir).unwrap();
        fs::write(dep_dir.join("SKILL.md"), "body").unwrap();
        let outside = tmp.path().join("outside.md");
        fs::write(&outside, "body").unwrap();

        let snapshot = fixture_snapshot(&dep_dir);
        assert!(!snapshot_owns_path(&snapshot, &outside));
    }

    /// A `SkillRefreshState` with no snapshot, for `mark_built_at`/
    /// `is_hour_stale` tests that don't need a running Tauri app.
    fn fixture_state() -> SkillRefreshState {
        SkillRefreshState {
            snapshot: Arc::new(RwLock::new(None)),
            rebuild_lock: Arc::default(),
            settings_seen: Arc::default(),
            full_check_requested: Arc::default(),
            check_on_focus_after_sleep: Arc::default(),
            skills_dirty: Arc::new(AtomicBool::new(false)),
            invocations_dirty: Arc::new(AtomicBool::new(false)),
            catching_up: Arc::default(),
            invocation_index: Arc::new(Mutex::new(SkillInvocationIndex::default())),
            last_built_hour: Arc::new(Mutex::new(None)),
            last_saved_hour: Arc::default(),
            cache_path: PathBuf::from("/dev/null"),
            update_check_path: PathBuf::from("/dev/null"),
        }
    }

    /// #77: a deployment whose `SKILL.md` is a symlink to one shared file,
    /// with the target both inside the skills tree and outside it. The detail
    /// page reads the body through `read_installed_skill_md` and saves it
    /// through `write_installed_skill_md_if_unchanged`; both start with the
    /// ownership check, then `canonicalize_skill_md`, and the save writes the
    /// target. Each step must accept the link, and the save must leave the
    /// link in place.
    #[test]
    fn symlinked_skill_md_is_owned_readable_and_writable_through_the_link_or_names_the_refusal() {
        use super::super::commands::{canonicalize_skill_md, check_skill_md_write_allowed};
        use super::super::skill_md_write::write_skill_md_compare_and_swap;

        let tmp = tempfile::tempdir().unwrap();
        let inside_target = tmp.path().join(".agents/skills/foo/SKILL.md");
        let outside_target = tmp.path().join("repo/src/nest_skill.md");
        for (label, target) in [("inside", &inside_target), ("outside", &outside_target)] {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, "---\nname: foo\n---\nold body\n").unwrap();
            let dep_dir = tmp.path().join(format!("{label}/.claude/skills/foo"));
            fs::create_dir_all(&dep_dir).unwrap();
            let link = dep_dir.join("SKILL.md");
            std::os::unix::fs::symlink(target, &link).unwrap();
            let snapshot = fixture_snapshot(&dep_dir);

            assert!(
                snapshot_owns_path(&snapshot, &link),
                "{label}: a SKILL.md link in a deployment folder was refused as not installed"
            );
            let link_str = link.to_string_lossy().to_string();
            let canonical = canonicalize_skill_md(&link, &link_str)
                .unwrap_or_else(|e| panic!("{label}: the link did not resolve to a file: {e}"));
            check_skill_md_write_allowed(Some(&snapshot), &link)
                .unwrap_or_else(|e| panic!("{label}: the save was refused: {e}"));
            let lease =
                super::super::write_lease::WriteLease::with_lease_root(tmp.path().join("leases"))
                    .try_acquire(tmp.path())
                    .unwrap();
            write_skill_md_compare_and_swap(
                &lease,
                &canonical,
                "---\nname: foo\n---\nold body\n",
                "---\nname: foo\n---\nnew body\n",
            )
            .unwrap_or_else(|e| panic!("{label}: the save failed: {e}"));

            assert_eq!(
                fs::read_to_string(target).unwrap(),
                "---\nname: foo\n---\nnew body\n",
                "{label}: the save did not reach the shared file"
            );
            assert!(
                fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "{label}: the save replaced the SKILL.md link with a regular file"
            );
        }
    }

    /// The #77 fix judges a `SKILL.md` by the folder it lives in; it must not
    /// widen the check to other files. A link named `SKILL.md` in a folder the
    /// snapshot does not know, and a non-`SKILL.md` link inside a deployment
    /// folder, both point at a file outside and must stay refused.
    #[test]
    fn links_outside_a_deployments_own_skill_md_stay_refused_or_names_the_arbitrary_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dep_dir = tmp.path().join("foo");
        fs::create_dir_all(&dep_dir).unwrap();
        fs::write(dep_dir.join("SKILL.md"), "body").unwrap();
        let secret = tmp.path().join("secret.txt");
        fs::write(&secret, "secret").unwrap();
        let stranger_dir = tmp.path().join("stranger");
        fs::create_dir_all(&stranger_dir).unwrap();
        let stranger_link = stranger_dir.join("SKILL.md");
        std::os::unix::fs::symlink(&secret, &stranger_link).unwrap();
        let notes_link = dep_dir.join("notes.md");
        std::os::unix::fs::symlink(&secret, &notes_link).unwrap();
        let snapshot = fixture_snapshot(&dep_dir);

        assert!(
            !snapshot_owns_path(&snapshot, &stranger_link),
            "a SKILL.md link outside every deployment folder was accepted"
        );
        assert!(
            !snapshot_owns_path(&snapshot, &notes_link),
            "a non-SKILL.md link inside a deployment folder was accepted"
        );
    }

    fn write_skill(home: &Path, name: &str) {
        let dir = home.join(".claude/skills").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: test\n---\nbody"),
        )
        .unwrap();
    }

    #[test]
    fn a_queued_scan_releases_the_home_lease_instead_of_blocking_writes_during_indexing() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        write_skill(&home, "alpha");
        let lease_root = tmp.path().join("leases");
        let immediate_writer =
            super::super::write_lease::WriteLease::with_lease_root(lease_root.clone());
        let lease = super::super::write_lease::WriteLease::with_lease_root_and_wait(
            lease_root,
            std::time::Duration::from_secs(3),
        );
        let state = fixture_state();
        let indexing = state.rebuild_lock.lock().unwrap();
        let (queued_tx, queued_rx) = std::sync::mpsc::channel();
        let (try_rebuild_tx, try_rebuild_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let lease = &lease;
            let state = &state;
            let home = &home;
            let queued = scope.spawn(move || {
                let scan = acquire_rebuild_lease(
                    lease,
                    state,
                    home,
                    &effective_project_paths(home).unwrap(),
                )
                .unwrap();
                queued_tx.send(()).unwrap();
                try_rebuild_rx.recv().unwrap();
                try_rebuild_lock(state, scan).unwrap().is_none()
            });
            queued_rx.recv().unwrap();
            let write_while_scan_holds_lease = immediate_writer.try_acquire(home).map(drop);
            try_rebuild_tx.send(()).unwrap();
            let write = lease.try_acquire(home);
            drop(indexing);
            let released_before_waiting = queued.join().unwrap();
            assert!(
                write_while_scan_holds_lease.is_err(),
                "a writer acquired the home lease while the queued scan held it"
            );
            assert!(
                write.is_ok(),
                "a queued scan blocked a write during indexing"
            );
            assert!(
                released_before_waiting,
                "the scan kept its lease while waiting"
            );
        });
    }

    fn harness_enabled(settings: &[DiscoverySourceSetting], harness: &str) -> bool {
        settings
            .iter()
            .find(|setting| setting.harness == harness)
            .unwrap()
            .enabled
    }

    #[test]
    fn set_discovery_source_at_switches_a_harness_off_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let path = home.join(".agents/skill-studio.json");

        let (settings, changed) = set_discovery_source_at(&home, "codex", false).unwrap();
        assert!(changed);
        assert!(!harness_enabled(&settings, "codex"));
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(r#""discovery""#));
        let mtime_after_first = fs::metadata(&path).unwrap().modified().unwrap();

        std::thread::sleep(std::time::Duration::from_millis(10));
        let (settings_again, changed_again) =
            set_discovery_source_at(&home, "codex", false).unwrap();
        assert!(!changed_again);
        assert!(!harness_enabled(&settings_again, "codex"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            content,
            "a repeated identical switch must not rewrite the file"
        );
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            mtime_after_first,
            "a repeated identical switch must not touch the file's mtime"
        );
    }

    #[test]
    fn set_discovery_source_at_switching_back_on_removes_the_discovery_key() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        set_discovery_source_at(&home, "codex", false).unwrap();

        let (settings, changed) = set_discovery_source_at(&home, "codex", true).unwrap();

        assert!(changed);
        assert!(harness_enabled(&settings, "codex"));
        let content = fs::read_to_string(home.join(".agents/skill-studio.json")).unwrap();
        assert!(!content.contains("\"discovery\""));
    }

    #[test]
    fn set_discovery_source_at_an_unknown_harness_is_an_error_and_creates_no_file() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();

        let err = set_discovery_source_at(&home, "not-a-real-harness", false).unwrap_err();

        assert!(err.contains("not-a-real-harness"));
        assert!(!home.join(".agents/skill-studio.json").exists());
    }

    #[test]
    fn set_discovery_source_at_preserves_unknown_discovery_and_top_level_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".agents")).unwrap();
        fs::write(
            home.join(".agents/skill-studio.json"),
            r#"{"discovery":{"future-harness":false},"from_the_future":42}"#,
        )
        .unwrap();

        set_discovery_source_at(&home, "codex", false).unwrap();

        let on_disk = super::super::skill_fork_registry::read_fork_registry(&home).unwrap();
        assert!(!on_disk.discovery.is_enabled("future-harness"));
        assert!(!on_disk.discovery.is_enabled("codex"));
        assert_eq!(
            on_disk.unknown.get("from_the_future"),
            Some(&serde_json::json!(42))
        );
    }

    #[test]
    fn a_harness_removed_in_first_run_is_never_read_for_activity() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let sessions = home.join(".claude/projects/fixture");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(home.join(".agents")).unwrap();
        let transcript = format!(
            "{{\"type\":\"user\",\"timestamp\":\"{}\",\"message\":{{\"content\":\"/alpha\"}}}}\n",
            Utc::now().to_rfc3339()
        );
        fs::write(sessions.join("session.jsonl"), &transcript).unwrap();
        let mut discovery = DiscoverySources::default();
        for harness in
            skill_studio_host::discovery_harnesses().filter(|harness| *harness != "claude-code")
        {
            discovery.set(harness, false);
        }
        let write_choice = |kept: Vec<&str>| {
            fs::write(home.join(".agents/skill-studio.json"), serde_json::to_vec(&serde_json::json!({"version":4,"discovery":discovery,"harnesses":{"kept":kept,"search_project_folders":true,"saved_at":Utc::now().to_rfc3339()}})).unwrap()).unwrap();
        };
        write_choice(Vec::new());
        let mut index = SkillInvocationIndex::default();
        let disabled = index.refresh(home, &activity_sources(home).unwrap());
        assert_eq!(
            disabled.files_reparsed, 0,
            "an agent removed in first run was read"
        );
        assert_eq!(disabled.bytes_read, 0);
        write_choice(vec!["claude-code"]);
        let enabled = index.refresh(home, &activity_sources(home).unwrap());
        assert!(
            enabled.files_reparsed > 0,
            "the fixture was not readable when enabled"
        );
        assert!(enabled.bytes_read >= transcript.len() as u64);
    }
}
