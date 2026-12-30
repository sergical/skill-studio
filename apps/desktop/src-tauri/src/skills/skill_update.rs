// ============================================================================
// Skills Module - skill_update
// In-app update through `tauri-plugin-updater` (unit 6.2): check `latest.json`
// on launch, every four hours, and from the Settings "Check for updates"
// button; download the new version in the background; install it only after
// the user confirms a restart. The state machine (`UpdateEngine`) and the
// schedule (`UpdateCheckScheduler`) are generic over `UpdaterPort` and
// `Clock` so both are unit-testable with a fake - no real network call and
// no wall-clock sleep in a test. `TauriUpdaterPort` is the only piece that
// touches the real plugin.
// ============================================================================

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

/// How often the background loop rechecks once it has already checked once
/// (the launch check is the first `due()` call, always true).
pub const UPDATE_CHECK_INTERVAL: Duration = Duration::from_hours(4);

/// How often the background loop wakes to ask `UpdateCheckScheduler` whether
/// `UPDATE_CHECK_INTERVAL` has elapsed. Short relative to the interval so the
/// loop's own sleep never meaningfully delays the four-hour recheck; not a
/// wall-clock assertion any test depends on.
const LOOP_POLL_INTERVAL: Duration = Duration::from_mins(1);

/// Event the Settings "Version" card subscribes to, so an automatic launch
/// or four-hour check (no direct caller awaiting a command response) still
/// updates the UI, the same way `onSkillSnapshot` covers a background scan.
pub const UPDATE_STATUS_EVENT: &str = "skills://update-status";

/// The Settings "Version" card's update state - up to date, checking,
/// downloading, ready to install, or refused. Mirrors `serde(tag =
/// "status")` on the TypeScript side (`UpdateStatus` in `skill-types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum UpdateStatus {
    NotChecked,
    Available { version: String },
    UpToDate,
    Checking,
    Downloading { version: String },
    ReadyToInstall { version: String },
    Error { message: String },
    // A background check (the launch check, or the four-hour loop) could not
    // reach the update endpoint at all. Kept distinct from `UpToDate` on
    // purpose: `UpToDate` means the check ran and nothing newer exists, while
    // this means the channel itself is broken and no update was ruled out -
    // reporting it as "up to date" hides exactly that.
    CheckFailed { message: String },
}

impl UpdateStatus {
    fn failure_message(&self) -> Option<&str> {
        match self {
            Self::Error { message } | Self::CheckFailed { message } => Some(message),
            _ => None,
        }
    }
}

impl crate::timing_log::CommandOutcome for UpdateStatus {
    fn outcome(&self) -> (&'static str, Option<String>) {
        match self.failure_message() {
            Some(message) => ("error", Some(crate::timing_log::first_line_capped(message))),
            None => ("ok", None),
        }
    }

    fn failure(&self) -> Option<skill_studio_host::telemetry::CommandFailure> {
        self.failure_message()
            .map(skill_studio_host::telemetry::CommandFailure::from_legacy)
    }
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Distinguishes a background check (the launch check, the four-hour loop)
/// from a manual "Check for updates" click, so `run_check` can label a
/// failed `check()` call differently: a manual click shows the hard
/// `Error`, a background check the softer `CheckFailed`. Neither may
/// present a failed check as `UpToDate` (round B item 3, corrected).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckTrigger {
    Manual,
    Background,
}

/// An update `UpdaterPort::check` found, not yet downloaded. Boxed as a
/// trait object (rather than a concrete `tauri_plugin_updater::Update`) so
/// `UpdateEngine` compiles against a fake in tests without linking the real
/// plugin.
pub trait PendingUpdate: Send {
    fn version(&self) -> String;
    /// Downloads and verifies the update's signature against the manifest
    /// pubkey in `tauri.conf.json`. Runs in the background - the caller
    /// decides when (or whether) to call `ReadyUpdate::install` after this
    /// resolves.
    fn download(self: Box<Self>) -> BoxFuture<'static, Result<Box<dyn ReadyUpdate>, String>>;
}

/// A downloaded, signature-verified update, staged for install.
pub trait ReadyUpdate: Send {
    fn version(&self) -> String;
    /// Installs the staged update. The only caller is `UpdateEngine::confirm_install`,
    /// itself only reachable from the `install_update` command the Settings
    /// "Restart to update" button fires - never from `run_check` directly, so
    /// no update installs itself without the user's confirmation.
    fn install(self: Box<Self>) -> Result<(), String>;
}

/// The one seam between `UpdateEngine` and the real `tauri-plugin-updater`
/// network calls, so a test can substitute a fake that never touches the
/// network.
pub trait UpdaterPort: Send + Sync {
    fn check(&self) -> BoxFuture<'_, Result<Option<Box<dyn PendingUpdate>>, String>>;
}

/// The update state machine: check, (maybe) download, wait for confirmation,
/// install. One instance lives for the app's lifetime as Tauri-managed
/// state (`UpdateEngineState`), shared by the launch check, the four-hour
/// loop, and the manual "Check for updates" button.
pub struct UpdateEngine<U: UpdaterPort> {
    updater: U,
    status: Mutex<UpdateStatus>,
    /// Set only once `run_check` reaches `ReadyToInstall`; taken (not just
    /// read) by `confirm_install`, so an update can only ever be installed
    /// once per download.
    ready: Mutex<Option<Box<dyn ReadyUpdate>>>,
    /// True for the duration of one `run_check` pass. Guards the launch
    /// check, the four-hour loop, and a manual click from overlapping - a
    /// second `run_check` while one is in flight is a no-op (round B item
    /// 1); the caller reads the in-progress status via `status()` instead.
    checking: Mutex<bool>,
}

/// Resets `checking` back to `false` on drop, so it never stays stuck
/// `true` regardless of how `run_check` exits - the normal end of the
/// function, a panic, or the future itself being dropped mid-await (a
/// cancelled command).
struct CheckingGuard<'a> {
    checking: &'a Mutex<bool>,
}

impl Drop for CheckingGuard<'_> {
    fn drop(&mut self) {
        *self.checking.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }
}

impl<U: UpdaterPort> UpdateEngine<U> {
    pub fn new(updater: U) -> Self {
        Self {
            updater,
            status: Mutex::new(UpdateStatus::NotChecked),
            ready: Mutex::new(None),
            checking: Mutex::new(false),
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_status(&self, status: &UpdateStatus, on_change: &mut impl FnMut(&UpdateStatus)) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = status.clone();
        on_change(status);
    }

    /// Marks `checking` back `false` on drop - a plain reset at the tail of
    /// `run_check` would skip on a panic or on the future being dropped
    /// before it completes (a cancelled command), leaving the flag stuck
    /// `true` and the Settings button disabled until relaunch (round C item
    /// 2). Held for the rest of `run_check` once acquired, so every exit
    /// path - the normal end, an early `return`, a panic - releases it.
    fn begin_checking(&self) -> Option<CheckingGuard<'_>> {
        let mut checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
        if *checking {
            return None;
        }
        *checking = true;
        Some(CheckingGuard {
            checking: &self.checking,
        })
    }

    /// Runs one check-download pass: `Checking` -> (`UpToDate` or
    /// `Downloading` -> `ReadyToInstall`) -> or `Error`/`CheckFailed` on
    /// `check()`'s own failure, depending on `trigger` (see below). Calls
    /// `on_change` after every transition, so a caller with no direct
    /// response to await (the launch check, the four-hour loop) can still
    /// emit each state to the UI. Never installs anything - `confirm_install`
    /// is the only path to `ReadyUpdate::install`.
    ///
    /// A no-op in two cases (round B item 1): while the status is already
    /// `ReadyToInstall`, nothing is left to check - a scheduled recheck must
    /// not download again, and a failed offline retry must not clobber
    /// `ready` with an `Error` (the "Restart to update" button would then
    /// disappear while an update is still staged). And while one pass is
    /// already in flight, a second overlapping call (launch check, the
    /// four-hour loop, and a manual click can all fire close together) does
    /// nothing rather than racing a second check or download; a manual
    /// caller reads the in-progress status via `status()` instead.
    pub async fn run_check(&self, trigger: CheckTrigger, on_change: impl FnMut(&UpdateStatus)) {
        self.run_enabled_check(trigger, || std::future::ready(Ok(true)), on_change)
            .await;
    }

    async fn run_enabled_check<F: Future<Output = Result<bool, String>>>(
        &self,
        trigger: CheckTrigger,
        is_enabled: impl Fn() -> F,
        mut on_change: impl FnMut(&UpdateStatus),
    ) -> bool {
        let enabled = is_enabled().await;
        if matches!(enabled, Ok(false)) {
            return false;
        }
        if matches!(self.status(), UpdateStatus::ReadyToInstall { .. }) {
            return false;
        }
        let Some(_guard) = self.begin_checking() else {
            return false;
        };
        if let Err(message) = enabled {
            self.set_status(&UpdateStatus::CheckFailed { message }, &mut on_change);
            return true;
        }
        self.set_status(&UpdateStatus::Checking, &mut on_change);
        match self.updater.check().await {
            Ok(None) => self.set_status(&UpdateStatus::UpToDate, &mut on_change),
            Ok(Some(pending)) => {
                let version = pending.version();
                match is_enabled().await {
                    Ok(true) => {}
                    Ok(false) => {
                        self.set_status(&UpdateStatus::Available { version }, &mut on_change);
                        return true;
                    }
                    Err(message) => {
                        self.set_status(&UpdateStatus::CheckFailed { message }, &mut on_change);
                        return true;
                    }
                }
                self.set_status(
                    &UpdateStatus::Downloading {
                        version: version.clone(),
                    },
                    &mut on_change,
                );
                match pending.download().await {
                    Ok(ready) => {
                        *self.ready.lock().unwrap_or_else(PoisonError::into_inner) = Some(ready);
                        self.set_status(&UpdateStatus::ReadyToInstall { version }, &mut on_change);
                    }
                    Err(message) => {
                        self.set_status(&UpdateStatus::Error { message }, &mut on_change);
                    }
                }
            }
            // Round B item 3: a background trigger must not paint a red
            // error for a plain offline check the user never asked for. It
            // must not claim `UpToDate` either: a check that never
            // completed has ruled nothing out, and while the repo has only
            // pre-releases the endpoint 404s on every launch/four-hour
            // check, so `UpToDate` would tell every user the broken channel
            // is fine. A failed background check is `CheckFailed` -
            // visible in Settings, softer than the manual click's `Error`.
            Err(message) => match trigger {
                CheckTrigger::Manual => {
                    self.set_status(&UpdateStatus::Error { message }, &mut on_change);
                }
                CheckTrigger::Background => {
                    self.set_status(&UpdateStatus::CheckFailed { message }, &mut on_change);
                }
            },
        }
        true
    }

    /// Installs the update `run_check` already downloaded. Refused - naming
    /// the missing state rather than silently doing nothing - unless a
    /// download already reached `ReadyToInstall`; the Settings button is the
    /// only caller, so this is also the only place an install ever happens.
    ///
    /// On failure (round B item 2), the status moves to `Error` rather than
    /// staying on `ReadyToInstall` with `ready` already taken - otherwise
    /// the "Restart to update" button would stay enabled with nothing left
    /// to install.
    pub fn confirm_install(&self) -> Result<(), String> {
        let ready = self
            .ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match ready {
            Some(ready) => ready.install().inspect_err(|message| {
                *self.status.lock().unwrap_or_else(PoisonError::into_inner) = UpdateStatus::Error {
                    message: message.clone(),
                };
            }),
            None => Err("No update is ready to install".to_string()),
        }
    }
}

/// Injectable time source so `UpdateCheckScheduler` never calls
/// `Instant::now()` directly - a test can advance a fake clock instead of
/// sleeping.
pub trait Clock: Send + Sync {
    fn now(&self) -> std::time::Instant;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

/// Decides whether a background check is due: the first call is always due
/// (the launch check), and later calls are due once `interval` has elapsed
/// since the last due call. Records `now` as soon as a call is due, even if
/// the caller's check then fails - a failed check does not get an immediate
/// retry, matching `skill_update_check`'s six-hour loop precedent.
pub struct UpdateCheckScheduler<C: Clock = SystemClock> {
    clock: C,
    interval: Duration,
    last_check: Mutex<Option<std::time::Instant>>,
}

impl<C: Clock> UpdateCheckScheduler<C> {
    pub fn new(clock: C, interval: Duration) -> Self {
        Self {
            clock,
            interval,
            last_check: Mutex::new(None),
        }
    }

    pub fn due(&self) -> bool {
        let now = self.clock.now();
        let mut last = self
            .last_check
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let is_due = match *last {
            None => true,
            Some(previous) => now.duration_since(previous) >= self.interval,
        };
        if is_due {
            *last = Some(now);
        }
        is_due
    }
}

// ============================================================================
// Real plugin adapter
// ============================================================================

struct TauriReadyUpdate {
    update: tauri_plugin_updater::Update,
    bytes: Vec<u8>,
}

impl ReadyUpdate for TauriReadyUpdate {
    fn version(&self) -> String {
        self.update.version.clone()
    }

    fn install(self: Box<Self>) -> Result<(), String> {
        self.update.install(&self.bytes).map_err(|e| e.to_string())
    }
}

struct TauriPendingUpdate(tauri_plugin_updater::Update);

impl PendingUpdate for TauriPendingUpdate {
    fn version(&self) -> String {
        self.0.version.clone()
    }

    fn download(self: Box<Self>) -> BoxFuture<'static, Result<Box<dyn ReadyUpdate>, String>> {
        Box::pin(async move {
            let bytes = self
                .0
                .download(|_chunk_len, _total_len| {}, || {})
                .await
                .map_err(|e| e.to_string())?;
            Ok(Box::new(TauriReadyUpdate {
                update: self.0,
                bytes,
            }) as Box<dyn ReadyUpdate>)
        })
    }
}

/// The real `UpdaterPort`: reads the endpoint and pubkey from
/// `tauri.conf.json`'s `plugins.updater` via `UpdaterExt::updater`, so this
/// adapter carries no config of its own.
pub struct TauriUpdaterPort {
    app: AppHandle,
}

impl TauriUpdaterPort {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl UpdaterPort for TauriUpdaterPort {
    fn check(&self) -> BoxFuture<'_, Result<Option<Box<dyn PendingUpdate>>, String>> {
        let app = self.app.clone();
        Box::pin(async move {
            let updater =
                tauri_plugin_updater::UpdaterExt::updater(&app).map_err(|e| e.to_string())?;
            let found = updater.check().await.map_err(|e| e.to_string())?;
            Ok(found.map(|update| Box::new(TauriPendingUpdate(update)) as Box<dyn PendingUpdate>))
        })
    }
}

/// Tauri-managed state wrapping the one `UpdateEngine` the app's lifetime
/// shares between the background loop and both commands below.
pub struct UpdateEngineState(pub Arc<UpdateEngine<TauriUpdaterPort>>);

/// Effective setting. When the environment disables checks, Settings shows why its switch is locked.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomaticUpdates {
    enabled: bool,
    environment_disabled: bool,
}

fn automatic_updates_at(
    home: &std::path::Path,
    override_value: Option<&str>,
) -> Result<AutomaticUpdates, String> {
    let environment_disabled = override_value == Some("0");
    let enabled = !environment_disabled
        && !super::skill_fork_registry::read_fork_registry(home)?.automatic_app_updates_disabled;
    Ok(AutomaticUpdates {
        enabled,
        environment_disabled,
    })
}

fn automatic_updates() -> Result<AutomaticUpdates, String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    automatic_updates_at(
        &home,
        std::env::var("SKILL_STUDIO_AUTO_UPDATE").ok().as_deref(),
    )
}

#[tauri::command]
pub async fn get_automatic_updates(
    app: AppHandle,
    trace: crate::timing_log::IpcTrace,
) -> Result<AutomaticUpdates, String> {
    crate::timing_log::time_command_blocking(
        &app,
        trace,
        "get_automatic_updates",
        automatic_updates,
    )
    .await
}

#[tauri::command]
pub async fn set_automatic_updates(
    app: AppHandle,
    trace: crate::timing_log::IpcTrace,
    enabled: bool,
) -> Result<AutomaticUpdates, String> {
    crate::timing_log::time_command_blocking(&app, trace, "set_automatic_updates", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        super::skill_fork_registry::update_fork_registry(&home, |registry| {
            registry.automatic_app_updates_disabled = !enabled;
        })?;
        let environment_disabled = std::env::var("SKILL_STUDIO_AUTO_UPDATE").as_deref() == Ok("0");
        Ok(AutomaticUpdates {
            enabled: enabled && !environment_disabled,
            environment_disabled,
        })
    })
    .await
}

async fn run_check_and_emit(
    app: &AppHandle,
    engine: &UpdateEngine<TauriUpdaterPort>,
    trigger: CheckTrigger,
) -> UpdateStatus {
    let started = std::time::Instant::now();
    let app_for_emit = app.clone();
    let emit = move |status: &UpdateStatus| {
        // Best-effort, matching every other `emit` in this crate - a
        // frontend that hasn't subscribed yet (or has none open) is not
        // a failure the check itself should report.
        let _ = app_for_emit.emit(UPDATE_STATUS_EVENT, status.clone());
    };
    match trigger {
        CheckTrigger::Manual => engine.run_check(trigger, emit).await,
        CheckTrigger::Background => {
            let enabled = || async {
                tauri::async_runtime::spawn_blocking(automatic_updates)
                    .await
                    .map_err(|error| error.to_string())?
                    .map(|setting| setting.enabled)
            };
            if !engine.run_enabled_check(trigger, enabled, emit).await {
                return engine.status();
            }
        }
    }
    let status = engine.status();
    if trigger == CheckTrigger::Background {
        if let Some(message) = status.failure_message() {
            crate::timing_log::record_local_background_failure(
                app,
                "check_for_update",
                started.elapsed().as_millis() as u64,
                message,
            );
        }
    }
    let outcome = match &status {
        UpdateStatus::NotChecked => "not_checked",
        UpdateStatus::Available { .. } => "available",
        UpdateStatus::UpToDate => "up_to_date",
        UpdateStatus::Checking => "checking",
        UpdateStatus::Downloading { .. } => "downloading",
        UpdateStatus::ReadyToInstall { .. } => "ready_to_install",
        UpdateStatus::Error { .. } => "error",
        UpdateStatus::CheckFailed { .. } => "check_failed",
    };
    skill_studio_host::telemetry::record_desktop_update_check(
        matches!(trigger, CheckTrigger::Manual),
        outcome,
    );
    status
}

/// Starts the background loop on the async runtime (never the main thread,
/// per the 0.3 rule): checks once immediately (the launch check - the
/// scheduler's first `due()` call is always true), then rechecks every
/// `UPDATE_CHECK_INTERVAL`. Both the launch check and every four-hour
/// recheck run as `CheckTrigger::Background`, so a failure (offline, or no
/// non-pre-release release published yet) is recorded by the check and does not stop
/// the loop, surface the manual click's hard `Error`, or block the rest of
/// startup - `run_check` reports it as `CheckFailed`, which Settings shows
/// without claiming the app is up to date.
pub fn spawn_update_check_loop(app: AppHandle) {
    let engine = app.state::<UpdateEngineState>().0.clone();
    let scheduler = UpdateCheckScheduler::new(SystemClock, UPDATE_CHECK_INTERVAL);
    tauri::async_runtime::spawn(async move {
        loop {
            if scheduler.due() {
                run_check_and_emit(&app, &engine, CheckTrigger::Background).await;
            }
            tokio::time::sleep(LOOP_POLL_INTERVAL).await;
        }
    });
}

/// The Settings "Check for updates" button's only backend call - always
/// runs as `CheckTrigger::Manual`, regardless of when the background loop
/// last checked, so a failure here (unlike the launch/four-hour loop) does
/// surface as `Error` - the user just asked for this one.
#[tauri::command]
pub async fn check_for_update(
    trace: crate::timing_log::IpcTrace,
    app: AppHandle,
) -> Result<UpdateStatus, String> {
    let status = crate::timing_log::time_command_async(&app, trace, "check_for_update", async {
        let engine = app.state::<UpdateEngineState>().0.clone();
        run_check_and_emit(&app, &engine, CheckTrigger::Manual).await
    })
    .await;
    Ok(status)
}

/// Catch-up read for the Settings card on mount, matching
/// `get_add_skill_operation`'s pattern - the background loop's own checks
/// have no other way to reach a component that (re)mounted after they ran.
#[tauri::command(async)]
#[allow(clippy::needless_pass_by_value)] // Tauri's command extractor requires an owned `State<T>`.
pub fn get_update_status(state: tauri::State<UpdateEngineState>) -> UpdateStatus {
    state.0.status()
}

/// The Settings "Restart to update" button's only backend call: installs
/// the already-downloaded update and restarts. Refused (naming the state)
/// if no download has reached `ReadyToInstall` - the button is disabled
/// until then, but the backend does not trust that alone. If `install()`
/// itself fails, `confirm_install` has already moved the engine to `Error`
/// (round B item 2) - emit that here so Settings updates without the
/// restart it will now never get.
#[tauri::command]
pub async fn install_update(
    trace: crate::timing_log::IpcTrace,
    app: AppHandle,
) -> Result<(), String> {
    let restart_app = app.clone();
    crate::timing_log::time_command_async(&app, trace, "install_update", async move {
        let engine = restart_app.state::<UpdateEngineState>().0.clone();
        match engine.confirm_install() {
            Ok(()) => {
                restart_app.request_restart();
                Ok(())
            }
            Err(message) => {
                let _ = restart_app.emit(UPDATE_STATUS_EVENT, engine.status());
                Err(message)
            }
        }
    })
    .await
}
