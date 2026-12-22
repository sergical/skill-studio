// ============================================================================
// Skill Studio - timing_log
// Appends one JSON line per Tauri command call to `timing.jsonl` in the app
// data dir, rotating to `timing.prev.jsonl` at a size threshold. Action-map
// perf work (`docs/flows.md`) reads this file to see which
// commands are slow on a real install, the same way core's `--time` flag
// reports per-step timing for the CLI.
// ============================================================================

use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::health::{Outcome, TimingRow};
use skill_studio_core::timing::StepTiming;
use skill_studio_host::telemetry::{CommandFailure, CommandSpan, TraceParent, Trigger};
use tauri::ipc::{CommandArg, CommandItem, InvokeError};
use tauri::{AppHandle, Manager};

use crate::skills::agents::AgentTarget;
use crate::skills::skill_refresh::SkillSnapshot;

/// File size, in bytes, past which [`record_command`] rotates
/// `timing.jsonl` before appending. `record_command` itself always passes
/// this constant; [`append_record`] takes it as a parameter so tests can
/// exercise rotation without writing 5 MB of fixture data.
pub const ROTATE_AT_BYTES: u64 = 5 * 1024 * 1024;

/// One `timing.jsonl` line.
#[derive(Debug, Serialize, Deserialize)]
struct TimingRecord<'a> {
    ts: String,
    #[serde(borrow)]
    command: std::borrow::Cow<'a, str>,
    elapsed_ms: u64,
    #[serde(default)]
    steps: Vec<StepTiming>,
    #[serde(borrow)]
    thread: std::borrow::Cow<'a, str>,
    /// `"ok"` or `"error"` - see [`CommandOutcome`]. Missing on lines written
    /// before this unit added the field, so it defaults to `"ok"` - the same
    /// default the CLI's `TimingLine` uses, so the two agree on old logs.
    #[serde(borrow, default = "default_outcome")]
    outcome: std::borrow::Cow<'a, str>,
    /// The error's first line, capped at 120 chars, when `outcome` is `"error"`.
    #[serde(default)]
    error: Option<String>,
}

fn default_outcome<'a>() -> std::borrow::Cow<'a, str> {
    std::borrow::Cow::Borrowed("ok")
}

/// How a `#[tauri::command]` body finished, for the `outcome`/`error`
/// fields [`record_command`] writes. `Result<T, E>` reports its own
/// `Ok`/`Err`; the handful of commands with no failure path (a bare `Vec`,
/// `Option`, or `()` return) are always `"ok"` - listed explicitly here
/// rather than as a blanket `impl<T> CommandOutcome for T`, so a future
/// command that starts returning a type with a real failure path doesn't
/// silently inherit an "always ok" impl instead of using `Result`.
pub trait CommandOutcome {
    /// `("ok", None)`, or `("error", Some(first line of the error, capped at 120 chars))`.
    fn outcome(&self) -> (&'static str, Option<String>);

    /// The telemetry code before the local timing log truncates the message.
    fn failure(&self) -> Option<CommandFailure> {
        None
    }
}

impl<T, E: std::fmt::Display + 'static> CommandOutcome for Result<T, E> {
    fn outcome(&self) -> (&'static str, Option<String>) {
        match self {
            Ok(_) => ("ok", None),
            Err(error) => ("error", Some(first_line_capped(&error.to_string()))),
        }
    }

    fn failure(&self) -> Option<CommandFailure> {
        self.as_ref().err().map(|error| {
            // Async and background wrappers also accept typed command errors.
            (error as &dyn std::any::Any)
                .downcast_ref::<CommandError>()
                .map_or_else(
                    || CommandError::from(error.to_string()).failure,
                    |error| error.failure,
                )
        })
    }
}

impl CommandOutcome for Vec<AgentTarget> {
    fn outcome(&self) -> (&'static str, Option<String>) {
        ("ok", None)
    }
}

impl CommandOutcome for Option<SkillSnapshot> {
    fn outcome(&self) -> (&'static str, Option<String>) {
        ("ok", None)
    }
}

impl CommandOutcome for () {
    fn outcome(&self) -> (&'static str, Option<String>) {
        ("ok", None)
    }
}

/// The first line of `text`, capped at 120 `char`s - `timing.jsonl` is one
/// JSON object per line, so a multi-line error (a stack trace, a long
/// diagnostic) would otherwise break that invariant.
pub(crate) fn first_line_capped(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or("");
    first_line.chars().take(120).collect()
}

/// The `sentry-trace` header the webview sends with `invoke`, so a command
/// root continues the webview trace. Commands take it as an argument; it is
/// read from the IPC headers, never from the JSON payload.
#[derive(Debug, Clone, Copy, Default)]
pub struct IpcTrace(Option<TraceParent>);

impl IpcTrace {
    pub fn from_header(header: Option<&str>) -> Self {
        Self(header.and_then(TraceParent::from_sentry_trace))
    }

    fn start_span(self) -> CommandSpan {
        CommandSpan::start(Trigger::User, self.0)
    }
}

impl<'de, R: tauri::Runtime> CommandArg<'de, R> for IpcTrace {
    fn from_command(command: CommandItem<'de, R>) -> Result<Self, InvokeError> {
        let header = command
            .message
            .headers()
            .get("sentry-trace")
            .and_then(|value| value.to_str().ok());
        Ok(Self::from_header(header))
    }
}

/// Runs `f` on a blocking-pool thread inside the caller's current command
/// span, so the core ops `f` runs join the command's trace.
pub fn spawn_blocking_in_span<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> tauri::async_runtime::JoinHandle<T> {
    tauri::async_runtime::spawn_blocking(CommandSpan::bind_current(f))
}

/// Times a synchronous `#[tauri::command]` body and appends one record for
/// it, whether `f` returns `Ok` or `Err` - a slow error path is exactly the
/// kind of thing this log exists to surface.
pub fn time_command<T: CommandOutcome>(
    app: &AppHandle,
    trace: IpcTrace,
    command: &'static str,
    f: impl FnOnce() -> T,
) -> T {
    let span = trace.start_span();
    let start = std::time::Instant::now();
    if let Some(state) = app.try_state::<crate::skills::event_commands::EventStoreState>() {
        state.recovery_ready().wait();
    }
    let result = span.enter(f);
    let (outcome, error) = result.outcome();
    record_command(
        app,
        command,
        span,
        start.elapsed().as_millis() as u64,
        &[],
        "main",
        outcome,
        error,
        result.failure(),
    );
    result
}

/// As [`time_command`], for an async `#[tauri::command]` body: `fut` runs on
/// Tauri's async runtime, off the main thread, so this records `"worker"`.
/// The span is entered for each poll, because a poll can land on any worker.
pub async fn time_command_async<T: CommandOutcome>(
    app: &AppHandle,
    trace: IpcTrace,
    command: &'static str,
    fut: impl std::future::Future<Output = T>,
) -> T {
    let span = trace.start_span();
    let start = std::time::Instant::now();
    if let Some(state) = app.try_state::<crate::skills::event_commands::EventStoreState>() {
        let ready = state.recovery_ready();
        if ready.get().is_none() {
            let _ = tauri::async_runtime::spawn_blocking(move || {
                ready.wait();
            })
            .await;
        }
    }
    let mut fut = std::pin::pin!(fut);
    let result =
        std::future::poll_fn(|cx| span.enter(|| std::future::Future::poll(fut.as_mut(), cx))).await;
    let (outcome, error) = result.outcome();
    record_command(
        app,
        command,
        span,
        start.elapsed().as_millis() as u64,
        &[],
        "worker",
        outcome,
        error,
        result.failure(),
    );
    result
}

/// As [`time_command`], for a sync command body that does file, process,
/// network, or `SQLite` work: runs `f` on a blocking-pool thread via
/// `tauri::async_runtime::spawn_blocking` so it never stalls the main thread
/// or a Tokio worker, and records `"worker"`. `f` returns `Result<T, String>`
/// (the convention every command already follows) so a panic inside the
/// blocking closure - e.g. a poisoned mutex - becomes an `Err` carrying the
/// panic message instead of propagating as an unwind across the task
/// boundary.
pub async fn time_command_blocking<T: Send + 'static>(
    app: &AppHandle,
    trace: IpcTrace,
    command: &'static str,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    time_core_command_blocking(app, trace, command, move || f().map_err(CommandError::from)).await
}

/// Human-readable local text, the code returned to the caller, and the telemetry classification.
#[derive(Debug)]
pub(crate) struct CommandError {
    pub(crate) code: Option<ErrorCode>,
    pub(crate) force_restorable: bool,
    pub(crate) message: String,
    pub(crate) failure: CommandFailure,
}

impl CommandError {
    pub(crate) fn into_ipc_rejection(self) -> String {
        let Some(code) = self.code else {
            return self.message;
        };
        let mut error = serde_json::json!({"code": code.as_str(), "message": self.message});
        if code == ErrorCode::DriftConflict {
            error["force_restorable"] = self.force_restorable.into();
        }
        error.to_string()
    }

    /// Keeps a known refusal's code alongside its existing IPC text.
    pub(crate) fn with_code(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: Some(code),
            force_restorable: false,
            failure: CommandFailure::Core(code),
        }
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<CoreError> for CommandError {
    fn from(error: CoreError) -> Self {
        Self {
            code: Some(error.code),
            force_restorable: error.force_restorable,
            failure: CommandFailure::from_core(error.code, error.source.as_ref(), &error.message),
            message: error.message,
        }
    }
}

impl From<&str> for CommandError {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

impl From<String> for CommandError {
    fn from(message: String) -> Self {
        let failure = if message == crate::skills::skill_process::PROCESS_CANCELLED_MESSAGE {
            CommandFailure::Core(ErrorCode::Cancelled)
        } else if message.starts_with(crate::skills::write_lease::WRITE_LEASE_BUSY_PREFIX) {
            CommandFailure::Core(ErrorCode::ScopeBusy)
        } else {
            CommandFailure::from_legacy(&message)
        };
        Self {
            message,
            failure,
            code: None,
            force_restorable: false,
        }
    }
}

impl From<CommandError> for String {
    fn from(error: CommandError) -> Self {
        error.message
    }
}

/// Times a blocking command before converting its typed refusal to the IPC response.
pub(crate) async fn time_core_command_blocking<T: Send + 'static>(
    app: &AppHandle,
    trace: IpcTrace,
    command: &'static str,
    f: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<T, String> {
    time_blocking_after_recovery(app, trace, command, RecoveryGate::Succeeded, f).await
}

/// [`time_core_command_blocking`] for a read that must also run when startup
/// recovery stopped, such as naming the files recovery could not settle.
pub(crate) async fn time_command_after_recovery_attempt<T: Send + 'static>(
    app: &AppHandle,
    trace: IpcTrace,
    command: &'static str,
    f: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<T, String> {
    time_blocking_after_recovery(app, trace, command, RecoveryGate::Finished, f).await
}

/// What a command waits for from startup recovery before it runs.
#[derive(Clone, Copy)]
enum RecoveryGate {
    /// Recovery finished and succeeded; a failure refuses the command.
    Succeeded,
    /// Recovery finished, whatever its outcome.
    Finished,
}

async fn time_blocking_after_recovery<T: Send + 'static>(
    app: &AppHandle,
    trace: IpcTrace,
    command: &'static str,
    gate: RecoveryGate,
    f: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<T, String> {
    let span = trace.start_span();
    let start = std::time::Instant::now();
    let ready = app
        .try_state::<crate::skills::event_commands::EventStoreState>()
        .map(|state| state.recovery_ready());
    let joined = tauri::async_runtime::spawn_blocking(move || {
        span.enter(|| run_after_startup_recovery(ready.as_deref(), gate, f))
    })
    .await;
    let result = join_result_to_err(command, joined);
    let failure = result.as_ref().err().map(|error| error.failure);
    let (outcome, error) = result.outcome();
    record_command(
        app,
        command,
        span,
        start.elapsed().as_millis() as u64,
        &[],
        "worker",
        outcome,
        error,
        failure,
    );
    result.map_err(CommandError::into_ipc_rejection)
}

fn run_after_startup_recovery<T, E: From<String>>(
    ready: Option<&std::sync::OnceLock<crate::skills::event_commands::StartupRecoveryOutcome>>,
    gate: RecoveryGate,
    run: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if let (Some(ready), RecoveryGate::Succeeded) = (ready, gate) {
        if let crate::skills::event_commands::StartupRecoveryOutcome::Failed(error) = ready.wait() {
            return Err(format!("Startup recovery failed: {error}").into());
        }
    } else if let Some(ready) = ready {
        ready.wait();
    }
    run()
}

/// The panic-to-`Err` conversion [`time_command_blocking`] applies to a
/// `spawn_blocking` join result: an `Ok(result)` passes through unchanged, a
/// `JoinError` (the task panicked or was cancelled) becomes an `Err`
/// carrying the panic message instead of a `spawn_blocking(..).await.unwrap()`
/// that would itself panic on the calling thread.
pub(crate) fn join_result_to_err<T, E: From<String>>(
    command: &'static str,
    joined: Result<Result<T, E>, tauri::Error>,
) -> Result<T, E> {
    joined.unwrap_or_else(|join_error| Err(format!("{command} panicked: {join_error}").into()))
}

/// Appends one record to `<app_data_dir>/timing.jsonl`, rotating first if
/// the file has grown past [`ROTATE_AT_BYTES`]. Best-effort: a failure to
/// resolve the app data dir or to write is logged to stderr and otherwise
/// ignored, matching `open_event_store`'s "never abort the command over a
/// logging failure" rule. Skips the write entirely when
/// `data_folder_writable` reports a blocking message - a newer data folder
/// `check_and_migrate` already refused to open must never receive a stray
/// write from a command the frontend fired before the blocking screen
/// painted.
#[allow(clippy::too_many_arguments)]
pub fn record_command(
    app: &AppHandle,
    command: &'static str,
    span: CommandSpan,
    elapsed_ms: u64,
    steps: &[StepTiming],
    thread: &str,
    outcome: &str,
    error: Option<String>,
    failure: Option<CommandFailure>,
) {
    // Every command reports to Sentry regardless of the local `timing.jsonl`
    // write below - a data folder the desktop can't write to must not also
    // black out its own perf picture.
    skill_studio_host::telemetry::record_command(
        skill_studio_host::telemetry::Surface::Desktop,
        command,
        span,
        elapsed_ms,
        failure,
    );
    record_local(app, command, elapsed_ms, steps, thread, outcome, error);
}

#[allow(clippy::too_many_arguments)]
fn record_local(
    app: &AppHandle,
    command: &'static str,
    elapsed_ms: u64,
    steps: &[StepTiming],
    thread: &str,
    outcome: &str,
    error: Option<String>,
) {
    if !crate::skills::data_folder_status::data_folder_writable(app) {
        return;
    }
    if let Err(error) = append_to_app_log(app, command, elapsed_ms, steps, thread, outcome, error) {
        eprintln!("[timing_log] failed to record {command}: {error}");
    }
}

fn append_to_app_log(
    app: &AppHandle,
    command: &'static str,
    elapsed_ms: u64,
    steps: &[StepTiming],
    thread: &str,
    outcome: &str,
    error: Option<String>,
) -> Result<(), String> {
    let directory = app.path().app_data_dir().map_err(|e| e.to_string())?;
    append_record(
        &directory,
        command,
        elapsed_ms,
        steps,
        thread,
        outcome,
        error,
        ROTATE_AT_BYTES,
    )
    .map_err(|e| e.to_string())
}

/// The `WebView` keeps its pending diagnostic until the native log accepts it.
pub(crate) fn save_webview_failure(
    app: &AppHandle,
    command: &'static str,
    message: &str,
) -> Result<(), String> {
    if !crate::skills::data_folder_status::data_folder_writable(app) {
        return Err("The desktop data folder is unavailable for writing".into());
    }
    append_to_app_log(
        app,
        command,
        0,
        &[],
        "webview",
        "error",
        Some(first_line_capped(message)),
    )?;
    skill_studio_host::telemetry::record_command(
        skill_studio_host::telemetry::Surface::Desktop,
        command,
        CommandSpan::start(Trigger::Background, None),
        0,
        Some(CommandFailure::Core(skill_studio_core::ErrorCode::Internal)),
    );
    Ok(())
}

/// Replacement during retention and rename during rotation must use the same
/// lock as append, including when another desktop process uses this folder.
fn lock_timing_file(path: &Path) -> std::io::Result<std::fs::File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Elapsed time from app launch to a published snapshot. Local diagnostics only.
pub(crate) fn record_launch_milestone(
    app: &AppHandle,
    name: &'static str,
    elapsed: std::time::Duration,
) {
    record_local(
        app,
        name,
        elapsed.as_millis() as u64,
        &[],
        "worker",
        "ok",
        None,
    );
}

/// A task that already reports to telemetry keeps the diagnostic in the local log.
pub(crate) fn record_local_background_failure(
    app: &AppHandle,
    task: &'static str,
    elapsed_ms: u64,
    message: &str,
) {
    record_local(
        app,
        task,
        elapsed_ms,
        &[],
        "worker",
        "error",
        Some(first_line_capped(message)),
    );
}

/// Keeps details in the local timing log and sends only a classified failure to telemetry.
pub(crate) fn record_background_error(
    app: &AppHandle,
    operation: &'static str,
    mut error: CoreError,
) {
    if let Some(path) = &error.path {
        error.message = format!("{} ({})", error.message, path.display());
    }
    let result: Result<(), CommandError> = Err(error.into());
    let (outcome, error) = result.outcome();
    record_command(
        app,
        operation,
        CommandSpan::start(Trigger::Background, None),
        0,
        &[],
        "worker",
        outcome,
        error,
        result.failure(),
    );
}

/// The rotation/append logic [`record_command`] drives, with the app data
/// dir and rotation threshold as plain parameters so tests can point it at
/// a temp dir and a small threshold.
#[allow(clippy::too_many_arguments)]
fn append_record(
    app_data: &Path,
    command: &str,
    elapsed_ms: u64,
    steps: &[StepTiming],
    thread: &str,
    outcome: &str,
    error: Option<String>,
    rotate_at_bytes: u64,
) -> std::io::Result<()> {
    std::fs::create_dir_all(app_data)?;
    let log_path = app_data.join("timing.jsonl");
    let _lock = lock_timing_file(&log_path)?;
    rotate_if_needed(&log_path, app_data, rotate_at_bytes)?;

    let record = TimingRecord {
        ts: chrono::Utc::now().to_rfc3339(),
        command: command.into(),
        elapsed_ms,
        steps: steps.to_vec(),
        thread: thread.into(),
        outcome: outcome.into(),
        error,
    };
    let line = serde_json::to_string(&record).unwrap_or_default();

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// Renames `timing.jsonl` to `timing.prev.jsonl` (overwriting any earlier
/// `timing.prev.jsonl`, so only one previous file is ever kept) when it has
/// grown past `rotate_at_bytes`, leaving the next [`append_record`] call to
/// create a fresh `timing.jsonl`.
fn rotate_if_needed(log_path: &Path, app_data: &Path, rotate_at_bytes: u64) -> std::io::Result<()> {
    let size = match std::fs::metadata(log_path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if size < rotate_at_bytes {
        return Ok(());
    }
    let prev_path = app_data.join("timing.prev.jsonl");
    match std::fs::rename(log_path, prev_path) {
        Ok(()) => Ok(()),
        // A concurrent rotation already moved it.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Rows older than this are dropped from `timing.jsonl` on each process
/// start ([`trim_on_open`]) - matches unit 6.5's 30-day retention.
const RETAIN: std::time::Duration = std::time::Duration::from_hours(720);

/// Reads every parsable line of `<app_data_dir>/timing.jsonl` into a
/// [`TimingRow`], for [`skill_studio_core::health::health_rollup`]. A line
/// that fails to parse (a partial write, corrupt JSON) is skipped rather
/// than aborting the whole read - `command_health` should never fail just
/// because one old line is unreadable. A line from before this unit added
/// `outcome`/`error` still parses; the missing fields default to `"ok"`/
/// `None`.
pub fn read_rows(app: &AppHandle) -> Vec<TimingRow> {
    let Ok(app_data) = app.path().app_data_dir() else {
        return Vec::new();
    };
    read_rows_from(&app_data.join("timing.jsonl"))
}

fn read_rows_from(log_path: &Path) -> Vec<TimingRow> {
    let Ok(file) = std::fs::File::open(log_path) else {
        return Vec::new();
    };
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| record_to_row(&line))
        .collect()
}

fn record_to_row(line: &str) -> Option<TimingRow> {
    let record: TimingRecord = serde_json::from_str(line).ok()?;
    let ts = chrono::DateTime::parse_from_rfc3339(&record.ts)
        .ok()?
        .with_timezone(&chrono::Utc);
    let outcome = if record.outcome.as_ref() == "error" {
        Outcome::Error
    } else {
        Outcome::Ok
    };
    Some(TimingRow {
        ts,
        command: record.command.into_owned(),
        elapsed_ms: record.elapsed_ms,
        outcome,
        error: record.error,
    })
}

/// Rewrites `timing.jsonl` with rows older than [`RETAIN`] dropped, via
/// [`skill_studio_core::health::trim_rows`], so the log stays bounded across
/// a long-running install. Called once from `setup()` (see `lib.rs`), off
/// the main thread. A line that doesn't parse into a [`TimingRow`] is kept
/// unconditionally - there's no dated row to hand `trim_rows` a decision
/// about, so it's left for a future line to overwrite through the normal
/// [`ROTATE_AT_BYTES`] rotation instead of guessed away here. Skips the
/// rewrite when `data_folder_writable` reports a blocking message, same as
/// [`record_command`].
pub fn trim_on_open(app: &AppHandle) {
    if !crate::skills::data_folder_status::data_folder_writable(app) {
        return;
    }
    let Ok(app_data) = app.path().app_data_dir() else {
        return;
    };
    if let Err(error) = trim_log_file(&app_data.join("timing.jsonl"), chrono::Utc::now(), RETAIN) {
        eprintln!("[timing_log] failed to trim: {error}");
    }
}

fn trim_log_file(
    log_path: &Path,
    now: chrono::DateTime<chrono::Utc>,
    retain: std::time::Duration,
) -> std::io::Result<()> {
    let text = match std::fs::read_to_string(log_path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    trim_log_snapshot(log_path, &text, now, retain)
}

fn trim_log_snapshot(
    log_path: &Path,
    text: &str,
    now: chrono::DateTime<chrono::Utc>,
    retain: std::time::Duration,
) -> std::io::Result<()> {
    let lines: Vec<&str> = text.lines().collect();
    // One-row-at-a-time so the same `trim_rows` a caller passes a whole log
    // to decides each line's fate individually, while this rewrite keeps
    // every field of the original line (`steps`, `thread`) that `TimingRow`
    // itself doesn't carry.
    let kept: Vec<&str> = lines
        .iter()
        .filter(|line| match record_to_row(line) {
            Some(row) => !skill_studio_core::health::trim_rows(vec![row], now, retain).is_empty(),
            None => true,
        })
        .copied()
        .collect();
    if kept.len() == lines.len() {
        return Ok(()); // nothing dated old enough to drop
    }
    let mut trimmed = String::with_capacity(text.len());
    for line in kept {
        trimmed.push_str(line);
        trimmed.push('\n');
    }
    let mut trimmed = trimmed.into_bytes();
    let _lock = lock_timing_file(log_path)?;
    let current = match std::fs::read(log_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    // Commands can append while startup parses old rows. Keep their exact bytes.
    // Rotation or a concurrent trim may replace the snapshot altogether.
    let Some(appended) = current.strip_prefix(text.as_bytes()) else {
        return Ok(());
    };
    if !appended.is_empty() && !text.ends_with('\n') {
        return Ok(());
    }
    trimmed.extend_from_slice(appended);
    crate::atomic_file::replace(
        log_path,
        &trimmed,
        Some(std::fs::metadata(log_path)?.permissions()),
        crate::atomic_file::Sync::None,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_failed_startup_recovery_blocks_a_timed_write_or_runs_the_command_after_failure() {
        let ready = std::sync::OnceLock::new();
        ready
            .set(
                crate::skills::event_commands::StartupRecoveryOutcome::Failed(
                    "fixture recovery failed".into(),
                ),
            )
            .unwrap();
        let ran = std::cell::Cell::new(false);
        let result: Result<(), String> =
            run_after_startup_recovery(Some(&ready), RecoveryGate::Succeeded, || {
                ran.set(true);
                Ok(())
            });
        assert!(!ran.get(), "a timed write ran after failed recovery");
        assert!(result.unwrap_err().contains("fixture recovery failed"));

        // The kept-save read runs after a failed recovery: a kept save can be
        // what stopped it.
        let read: Result<&str, String> =
            run_after_startup_recovery(Some(&ready), RecoveryGate::Finished, || Ok("kept"));
        assert_eq!(read.unwrap(), "kept");
    }

    /// Flow: the app starts, and the kept-save scan is asked for before
    /// startup recovery has run. Expectation: the scan runs only once
    /// recovery finished, so it sees the files recovery leaves (#939).
    #[test]
    fn the_kept_save_read_waits_for_startup_recovery_to_finish() {
        let ready = std::sync::OnceLock::new();
        std::thread::scope(|threads| {
            let (sent, ran) = std::sync::mpsc::channel();
            let ready = &ready;
            threads.spawn(move || {
                let read: Result<(), String> =
                    run_after_startup_recovery(Some(ready), RecoveryGate::Finished, || {
                        sent.send(()).unwrap();
                        Ok(())
                    });
                read.unwrap();
            });
            assert!(
                ran.recv_timeout(std::time::Duration::from_millis(300))
                    .is_err(),
                "the kept-save read ran before startup recovery finished"
            );
            ready
                .set(crate::skills::event_commands::StartupRecoveryOutcome::Completed)
                .unwrap();
            ran.recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
        });
    }

    use super::*;
    use std::fs::File;
    use std::io::BufRead;

    /// Flow: an async command reads its `sentry-trace` header, then hands
    /// core work to a blocking-pool task. Expectation: the task sees the
    /// command root, and the root carries the header's trace id. Catches: a
    /// nested `spawn_blocking` that drops the span, so its ops start a new
    /// trace instead of joining the command.
    #[test]
    fn a_nested_blocking_task_runs_inside_the_command_root_from_the_header() {
        let header = "4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-1";
        let span = IpcTrace::from_header(Some(header)).start_span();
        assert_eq!(
            span.trace_id.to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );

        let seen = tauri::async_runtime::block_on(async {
            span.enter(|| spawn_blocking_in_span(CommandSpan::current))
                .await
                .expect("blocking task joins")
        });
        assert_eq!(seen, Some(span));
        assert_eq!(
            IpcTrace::from_header(None).start_span().parent_span_id,
            None
        );
    }

    fn read_lines(path: &Path) -> Vec<serde_json::Value> {
        let file = File::open(path).unwrap();
        std::io::BufReader::new(file)
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn join_result_to_err_converts_a_panic_join_error_into_err_carrying_the_panic_message() {
        let joined: Result<Result<(), String>, tauri::Error> =
            tauri::async_runtime::spawn_blocking(|| -> Result<(), String> { panic!("boom") }).await;
        let result = join_result_to_err("cmd", joined);
        let error = result.unwrap_err();
        assert!(error.contains("cmd panicked"));
        assert!(
            error.contains("boom"),
            "expected the panic payload text in the error, got: {error}"
        );
    }

    #[test]
    fn writes_and_reads_back_two_records() {
        let temp = tempfile::tempdir().unwrap();
        append_record(
            temp.path(),
            "scan",
            12,
            &[],
            "main",
            "ok",
            None,
            ROTATE_AT_BYTES,
        )
        .unwrap();
        append_record(
            temp.path(),
            "add_skill",
            34,
            &[StepTiming {
                name: "write".into(),
                elapsed_ms: 20,
                parent: None,
            }],
            "worker",
            "error",
            Some("disk full".to_string()),
            ROTATE_AT_BYTES,
        )
        .unwrap();

        let rows = read_lines(&temp.path().join("timing.jsonl"));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["command"], "scan");
        assert_eq!(rows[0]["elapsed_ms"], 12);
        assert_eq!(rows[0]["thread"], "main");
        assert_eq!(rows[0]["outcome"], "ok");
        assert!(rows[0]["error"].is_null());
        assert!(rows[0]["steps"].as_array().unwrap().is_empty());
        assert_eq!(rows[1]["command"], "add_skill");
        assert_eq!(rows[1]["steps"][0]["name"], "write");
        assert_eq!(rows[1]["outcome"], "error");
        assert_eq!(rows[1]["error"], "disk full");
        assert!(rows[0]["ts"].as_str().unwrap().contains('T'));
    }

    #[test]
    fn rotates_at_threshold_and_keeps_one_previous_file() {
        let temp = tempfile::tempdir().unwrap();
        // A threshold small enough that the very first record trips it on
        // the *second* append (rotation runs before the write, so the
        // first record establishes the file that then rotates away).
        let threshold = 10;
        append_record(temp.path(), "one", 1, &[], "main", "ok", None, threshold).unwrap();
        let first_size = std::fs::metadata(temp.path().join("timing.jsonl"))
            .unwrap()
            .len();
        assert!(
            first_size >= threshold,
            "fixture record must trip the threshold"
        );

        append_record(temp.path(), "two", 2, &[], "main", "ok", None, threshold).unwrap();

        let prev_path = temp.path().join("timing.prev.jsonl");
        let current_path = temp.path().join("timing.jsonl");
        assert!(prev_path.exists());
        assert!(current_path.exists());

        let prev_rows = read_lines(&prev_path);
        assert_eq!(prev_rows.len(), 1);
        assert_eq!(prev_rows[0]["command"], "one");

        let current_rows = read_lines(&current_path);
        assert_eq!(current_rows.len(), 1);
        assert_eq!(current_rows[0]["command"], "two");

        // A second rotation must not pile up more than one previous file.
        append_record(temp.path(), "three", 3, &[], "main", "ok", None, threshold).unwrap();
        let prev_rows = read_lines(&prev_path);
        assert_eq!(prev_rows.len(), 1);
        assert_eq!(prev_rows[0]["command"], "two");
    }

    /// Every `.rs` file under `dir`, recursively.
    fn rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in
            std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()))
        {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                rs_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    fn fn_name(line: &str) -> Option<&str> {
        let declaration = if line.starts_with("pub(") {
            line.split_once(") ")?.1
        } else {
            line.strip_prefix("pub ").unwrap_or(line)
        };
        let after_fn = declaration
            .strip_prefix("async fn ")
            .or_else(|| declaration.strip_prefix("fn "))?;
        after_fn.split(['(', '<', ' ']).next()
    }

    fn commands_on_main(source: &str) -> Vec<String> {
        let lines: Vec<_> = source.lines().map(str::trim).collect();
        let mut failures = Vec::new();
        for (index, attribute) in lines.iter().enumerate() {
            if !attribute.starts_with("#[tauri::command") {
                continue;
            }
            let asynchronous = attribute.contains("(async)") || attribute.contains("(async,");
            let declaration = lines[index + 1..]
                .iter()
                .find(|line| fn_name(line).is_some());
            if let Some(declaration) = declaration {
                if !asynchronous && !declaration.contains("async fn ") {
                    failures.push(fn_name(declaration).unwrap().to_string());
                }
            }
        }
        failures
    }

    #[test]
    fn every_tauri_command_dispatches_off_main_or_names_the_command_that_can_block_the_ui() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rs_files(&src_dir, &mut files);
        let failures: Vec<_> = files
            .iter()
            .flat_map(|file| {
                let source = std::fs::read_to_string(file).unwrap();
                commands_on_main(&source)
                    .into_iter()
                    .map(|name| {
                        format!("{}: {name} must use async command dispatch", file.display())
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn a_sync_command_behind_comments_and_attributes_fails_the_dispatch_guard_or_silently_blocks_main(
    ) {
        let attribute = ["#[tauri", "::command]"].concat();
        let source = format!(
            "{attribute}\n// fixture context\n#[allow(dead_code)]\npub fn startup_scan() {{}}"
        );
        assert_eq!(commands_on_main(&source), vec!["startup_scan"]);
        for visibility in ["", "pub(crate) ", "pub(super) "] {
            let private = source.replace("pub fn ", &format!("{visibility}fn "));
            assert_eq!(commands_on_main(&private), vec!["startup_scan"]);
            assert!(commands_on_main(&private.replace("fn ", "async fn ")).is_empty());
        }
        assert!(commands_on_main(&source.replace("pub fn", "pub async fn")).is_empty());
        assert!(commands_on_main(
            &source.replace(&attribute, &["#[tauri", "::command(async)]"].concat())
        )
        .is_empty());
    }

    #[test]
    fn command_outcome_reports_ok_for_ok_and_the_capped_first_error_line_for_err() {
        let ok: Result<u32, String> = Ok(7);
        assert_eq!(ok.outcome(), ("ok", None));

        let multi_line_err: Result<u32, String> = Err("boom\nstack trace line two".to_string());
        assert_eq!(
            multi_line_err.outcome(),
            ("error", Some("boom".to_string()))
        );

        let long = "x".repeat(200);
        let long_err: Result<u32, String> = Err(long.clone());
        let (outcome, error) = long_err.outcome();
        assert_eq!(outcome, "error");
        assert_eq!(error.unwrap().chars().count(), 120);

        assert_eq!(Vec::<AgentTarget>::new().outcome(), ("ok", None));
        assert_eq!(None::<SkillSnapshot>.outcome(), ("ok", None));
        assert_eq!(().outcome(), ("ok", None));
    }

    #[test]
    fn read_rows_skips_unparsable_lines_and_carries_outcome_and_error_through() {
        let temp = tempfile::tempdir().unwrap();
        let log_path = temp.path().join("timing.jsonl");
        append_record(
            temp.path(),
            "scan",
            12,
            &[],
            "main",
            "ok",
            None,
            ROTATE_AT_BYTES,
        )
        .unwrap();
        append_record(
            temp.path(),
            "add_skill",
            34,
            &[],
            "worker",
            "error",
            Some("disk full".to_string()),
            ROTATE_AT_BYTES,
        )
        .unwrap();
        // A line that isn't even JSON, as a partial write would leave.
        let mut file = OpenOptions::new().append(true).open(&log_path).unwrap();
        writeln!(file, "not json").unwrap();

        let rows = read_rows_from(&log_path);
        assert_eq!(rows.len(), 2, "the unparsable third line is skipped");
        assert_eq!(rows[0].command, "scan");
        assert_eq!(rows[0].outcome, Outcome::Ok);
        assert_eq!(rows[0].error, None);
        assert_eq!(rows[1].command, "add_skill");
        assert_eq!(rows[1].outcome, Outcome::Error);
        assert_eq!(rows[1].error, Some("disk full".to_string()));
    }

    #[test]
    fn a_pre_upgrade_timing_row_without_an_outcome_parses_as_ok_or_names_the_dropped_row() {
        let temp = tempfile::tempdir().unwrap();
        let log_path = temp.path().join("timing.jsonl");
        // A line written before this unit added `outcome`/`error` - the
        // schema `append_record` wrote when the log had only these fields.
        std::fs::write(
            &log_path,
            "{\"ts\":\"2024-01-01T00:00:00Z\",\"command\":\"scan\",\"elapsed_ms\":12,\"steps\":[],\"thread\":\"main\"}\n",
        )
        .unwrap();

        let rows = read_rows_from(&log_path);
        assert_eq!(
            rows.len(),
            1,
            "the pre-upgrade row was dropped, not defaulted to ok"
        );
        assert_eq!(rows[0].outcome, Outcome::Ok);
        assert_eq!(rows[0].error, None);
    }

    #[test]
    fn trim_log_file_drops_rows_older_than_thirty_days_and_keeps_the_rest_and_the_unparsable_line()
    {
        let temp = tempfile::tempdir().unwrap();
        let log_path = temp.path().join("timing.jsonl");
        let now = chrono::Utc::now();
        let old_ts = (now - chrono::Duration::days(45)).to_rfc3339();
        let recent_ts = (now - chrono::Duration::days(1)).to_rfc3339();
        std::fs::write(
            &log_path,
            format!(
                "{{\"ts\":\"{old_ts}\",\"command\":\"scan\",\"elapsed_ms\":1,\"steps\":[],\"thread\":\"main\",\"outcome\":\"ok\",\"error\":null}}\n\
                 {{\"ts\":\"{recent_ts}\",\"command\":\"scan\",\"elapsed_ms\":2,\"steps\":[],\"thread\":\"main\",\"outcome\":\"ok\",\"error\":null}}\n\
                 not json\n"
            ),
        )
        .unwrap();

        let reader = std::fs::File::open(&log_path).unwrap();
        let snapshot = std::fs::read_to_string(&log_path).unwrap();
        append_record(
            temp.path(),
            "startup_scan",
            2,
            &[],
            "worker",
            "ok",
            None,
            ROTATE_AT_BYTES,
        )
        .unwrap();
        trim_log_snapshot(&log_path, &snapshot, now, RETAIN).unwrap();
        let before = std::io::read_to_string(reader).unwrap();
        assert!(before.contains(&old_ts) && before.contains(&recent_ts));

        let text = std::fs::read_to_string(&log_path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "the 45-day-old row is dropped");
        assert_eq!(record_to_row(lines[2]).unwrap().command, "startup_scan");
        assert!(lines[0].contains(&recent_ts));
        assert_eq!(
            lines[1], "not json",
            "an unparsable line survives - there's no dated row to judge it by"
        );
    }
}
