//! Sentry crash-report client (PR1, unit 6.4): one event per Rust panic,
//! carrying the code location, a redacted stack trace, and OS/CPU/`surface`
//! context - gated end-to-end by a live [`Consent`] flag. See `docs/spec-headless-performance-observability.md`.

use std::panic::PanicHookInfo;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, SystemTime};

use sentry::protocol::{Context, Event, Map, Span, SpanStatus, TraceContext, Transaction};
use sentry::transports::{RateLimiter, TokioTransportThread, TokioTransportThreadOptions};
use sentry::{ClientInitGuard, ClientOptions, Envelope, Hub, Level, Transport, TransportFactory};

use skill_studio_core::ops::Operation;
use skill_studio_core::ports::{NestedOp, NoopTelemetry, OpOutcome, OpRecord, Telemetry};
use skill_studio_core::timing::StepTiming;

mod application_metrics;
mod invocation;
pub use invocation::{Invocation, ProcessTiming};
mod command_failure;
mod command_span;
mod feedback;
mod structured_logs;
mod usage;
mod webview;
pub use command_failure::CommandFailure;
pub use command_span::{
    sampled_at, CommandSpan, TraceParent, Trigger, BACKGROUND_SAMPLE_RATE, USER_SAMPLE_RATE,
};
pub use feedback::{
    feedback_offered, feedback_refusal, send_feedback, Feedback, FeedbackError, FeedbackSource,
};
pub use structured_logs::{
    record_desktop_data_folder, record_desktop_startup, record_desktop_update_check,
};
pub use usage::{mark_internal, record_active, record_feature_used, set_mcp_client};
pub use webview::{WebviewBundle, WebviewItem, WebviewTelemetry, WEBVIEW_ERROR_CAP};

/// Run-time fallback for the compile-time DSN; see [`resolve_dsn`].
const DSN_ENV_VAR: &str = "SKILL_STUDIO_SENTRY_DSN";

/// Every crate of ours starts with this: `skill_studio` (the CLI),
/// `skill_studio_core`, `skill_studio_host`, `skill_studio_mcp`, and the
/// desktop's `skill_studio_lib` and `skill_studio_desktop`.
const IN_APP_PREFIX: &str = "skill_studio";

/// Flush budget for [`shutdown`] - also `ClientOptions::shutdown_timeout`,
/// so a slow client-side flush attempt and the caller's own patience agree.
pub const SHUTDOWN_FLUSH: Duration = Duration::from_secs(2);

/// How long one request, and the wait for it at exit or in a crash, may take:
/// [`SHUTDOWN_FLUSH`]. With `SKILL_STUDIO_TELEMETRY_WAIT_FOR_SENDS=1` a debug
/// build waits for the answer instead, so a test does not race a clock.
fn send_budget() -> Duration {
    if cfg!(debug_assertions)
        && std::env::var_os("SKILL_STUDIO_TELEMETRY_WAIT_FOR_SENDS").is_some_and(|v| v == "1")
    {
        return Duration::MAX;
    }
    SHUTDOWN_FLUSH
}

/// One tag value per binary - the only thing that tells two otherwise
/// identical panics apart in Sentry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// The Tauri desktop app.
    Desktop,
    /// The `skill-studio` CLI.
    Cli,
    /// The stdio MCP server.
    Mcp,
}

impl Surface {
    /// The `tags["surface"]` value this surface sends.
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::Desktop => "desktop",
            Surface::Cli => "cli",
            Surface::Mcp => "mcp",
        }
    }
}

/// Live consent flag shared by the transport gate and the callers that flip
/// it (Settings' switch, the first-run screen). Cloning shares the flag -
/// every clone reads and writes the same underlying `AtomicBool`.
#[derive(Clone)]
pub struct Consent(Arc<AtomicBool>, Option<Arc<std::path::PathBuf>>);

impl Consent {
    /// Builds a flag starting at `enabled`.
    pub fn new(enabled: bool) -> Self {
        Self(Arc::new(AtomicBool::new(enabled)), None)
    }

    /// Same as [`new`], and re-checks a saved off under `home` before each
    /// send so a later `telemetry off` stops an already-running CLI `watch`
    /// or an open desktop session.
    pub fn with_home(enabled: bool, home: std::path::PathBuf) -> Self {
        Self(Arc::new(AtomicBool::new(enabled)), Some(Arc::new(home)))
    }

    /// MCP outlives the desktop switch. Check the shared setting again before sending.
    /// `env` can force the process off for its whole life; a saved off still
    /// wins on each check, and a missing choice does not.
    pub fn for_server(home: std::path::PathBuf, env: &TelemetryProcessEnv) -> Self {
        Self::with_home(consent_with_env(true, env), home)
    }

    /// The current value.
    pub fn enabled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
            && self
                .1
                .as_ref()
                .is_none_or(|home| consent_from_registry(home))
    }

    /// Flips the flag. Takes effect on the next envelope the transport
    /// worker starts sending.
    pub fn set(&self, enabled: bool) {
        let previous = self.0.swap(enabled, Ordering::Relaxed);
        if previous != enabled
            && PROCESS
                .get()
                .is_some_and(|(surface, _)| *surface == Surface::Desktop)
        {
            if enabled {
                Hub::main().start_session();
            } else {
                Hub::main().end_session();
            }
        }
    }
}

/// Keeps the Sentry client alive. Dropping it without [`shutdown`] still
/// closes the client - `sentry::ClientInitGuard`'s own `Drop` does that -
/// but without the caller's own flush budget or return value.
pub struct TelemetryGuard(ClientInitGuard);

static PROCESS: OnceLock<(Surface, Consent)> = OnceLock::new();

/// Whether a request to the Skill Studio proxy may generate Sentry telemetry.
pub fn enabled() -> bool {
    PROCESS.get().is_some_and(|(_, consent)| consent.enabled())
}

fn release(app_version: &str) -> String {
    format!(
        "skill-studio@{}",
        option_env!("SKILL_STUDIO_RELEASE_VERSION").unwrap_or(app_version)
    )
}

/// Starts Sentry when a DSN is available (compile-time wins, then
/// [`DSN_ENV_VAR`] at run time), installs the panic hook, and returns the
/// guard. Returns `None` - and installs nothing - when no DSN is available
/// or the available one doesn't parse, which is every build until
/// `SKILL_STUDIO_SENTRY_DSN` is set to a valid DSN. Never panics:
/// `resolve_dsn` fails closed rather than falling back or panicking.
/// `sentry::init` runs before [`install_panic_hook`]: the process hub is
/// owned by whichever thread first touches a hub, so a panic on another
/// thread between the two calls would otherwise bind the client to the
/// wrong hub.
pub fn init(
    surface: Surface,
    app_version: &'static str,
    consent: Consent,
) -> Option<TelemetryGuard> {
    let dsn = resolve_dsn(compiled_dsn(), std::env::var(DSN_ENV_VAR).ok())?;
    let _ = PROCESS.set((surface, consent.clone()));
    let guard = sentry::init(client_options(dsn, surface, app_version, consent));
    install_panic_hook(surface);
    Some(TelemetryGuard(guard))
}

/// Flushes queued envelopes for at most [`SHUTDOWN_FLUSH`] and closes the
/// client. Returns what the transport reported - `true` only if the queue
/// fully drained in time. Takes the guard by value, not `&TelemetryGuard`,
/// so the caller cannot reuse a client that is already shutting down.
#[allow(clippy::needless_pass_by_value)]
pub fn shutdown(guard: TelemetryGuard) -> bool {
    sentry::end_session();
    guard.0.close(Some(SHUTDOWN_FLUSH))
}

/// The compile-time value wins; the run-time variable is the fallback so a
/// developer can point a local build at a test project without a rebuild.
/// An empty string counts as absent either way - an unset repo variable in
/// CI expands to `""`, not an omitted `env:` entry. A value that doesn't
/// parse as a DSN - from either source - returns `None` rather than falling
/// back to the other source: a malformed compile-time DSN must disable
/// telemetry, not silently let a run-time value (or `sentry::apply_defaults`
/// reading `SENTRY_DSN` from the environment) take over.
fn resolve_dsn(build: Option<&str>, process_env: Option<String>) -> Option<sentry::types::Dsn> {
    fn non_empty(value: String) -> Option<String> {
        if value.is_empty() {
            None
        } else {
            Some(value)
        }
    }
    let raw = build
        .map(str::to_string)
        .and_then(non_empty)
        .or_else(|| process_env.and_then(non_empty))?;
    raw.parse().ok()
}

/// Builds the options `init` hands to `sentry::init`. Kept apart from `init`
/// so a test can inspect the values without starting a real client.
fn client_options(
    dsn: sentry::types::Dsn,
    surface: Surface,
    app_version: &'static str,
    consent: Consent,
) -> ClientOptions {
    // `ClientOptions` is `#[non_exhaustive]`, so a struct-literal
    // (even with `..Default::default()`) doesn't compile outside its own
    // crate - build the default and mutate the fields this module cares
    // about instead.
    let mut options = ClientOptions::default();
    options.dsn = Some(dsn);
    options.release = Some(release(app_version).into());
    options.environment = Some(
        if cfg!(debug_assertions) {
            "development"
        } else {
            "production"
        }
        .into(),
    );
    options.server_name = Some("skill-studio".into());
    options.send_default_pii = false;
    options.attach_stacktrace = true;
    // Marks our crates' frames in-app. Sentry marks a native frame the SDK
    // left unmarked as not in-app, and with no frame marked the SDK marks
    // every unlisted crate in-app, ours and third-party alike.
    options.in_app_include = vec![IN_APP_PREFIX];
    options.auto_session_tracking = surface == Surface::Desktop && consent.enabled();
    options.max_breadcrumbs = 0;
    options.shutdown_timeout = send_budget();
    options.before_send = Some(Arc::new(move |event| Some(redact_event(event, surface))));
    let log_consent = consent.clone();
    options.before_send_log = Some(Arc::new(move |mut log| {
        if !log_consent.enabled() {
            return None;
        }
        log.attributes.retain(|key, _| !key.starts_with("user."));
        if let Some(span) = CommandSpan::current().filter(|span| span.sampled) {
            log.trace_id = Some(span.trace_id);
            log.attributes.insert(
                "sentry.trace.parent_span_id".into(),
                span.span_id.to_string().into(),
            );
        }
        Some(log)
    }));
    let metric_consent = consent.clone();
    options.before_send_metric = Some(Arc::new(move |mut metric| {
        if !metric_consent.enabled() {
            return None;
        }
        if let Some(span) = CommandSpan::current().filter(|span| span.sampled) {
            metric.trace_id = span.trace_id;
            metric.span_id = Some(span.span_id);
        }
        Some(metric)
    }));
    options.transport = Some(Arc::new(ConsentTransportFactory { consent }));
    options.sample_rate(1.0)
}

/// `before_send`'s body, factored out so a test can call it directly. A
/// safety net behind the panic hook: every *event* passes through here.
/// Raw envelopes (`Client::send_envelope`, the path transactions will use)
/// skip `before_send`, so their fields are shaped by their builder instead.
fn redact_event(mut event: Event<'static>, surface: Surface) -> Event<'static> {
    event.dist = Some(std::env::consts::ARCH.into());
    event.server_name = None;
    event.user = None;
    event.request = None;
    event.breadcrumbs = Default::default();
    event.extra = Map::new();
    // Keep the shipped executable's UUID and addresses for symbolication.
    // The loader's full image names can include the user's home directory.
    event.debug_meta.to_mut().images.retain_mut(|image| {
        use sentry::protocol::DebugImage;
        let name = match image {
            DebugImage::Apple(image) => &mut image.name,
            DebugImage::Symbolic(image) => {
                image.debug_file = None;
                &mut image.name
            }
            _ => return false,
        };
        let basename = std::path::Path::new(name)
            .file_name()
            .and_then(|name| name.to_str());
        let Some(basename @ ("skill-studio-desktop" | "skill-studio" | "skill-studio-mcp")) =
            basename
        else {
            return false;
        };
        *name = basename.to_owned();
        true
    });
    event
        .contexts
        .retain(|key, _| matches!(key.as_str(), "os" | "device" | "rust" | "runtime" | "trace"));
    // `sentry-backtrace` fills `abs_path` with the full build-machine path
    // (e.g. `/Users/someone/.cargo/registry/...`); `filename` already holds
    // just the basename. Strip `abs_path` from every frame - function
    // names, line numbers, and basenames stay, so the trace is still useful
    // without naming the machine it was built on.
    for thread in &mut event.threads.values {
        if let Some(stacktrace) = thread.stacktrace.as_mut() {
            for frame in &mut stacktrace.frames {
                frame.abs_path = None;
            }
        }
    }
    for exception in &mut event.exception.values {
        if let Some(stacktrace) = exception.stacktrace.as_mut() {
            for frame in &mut stacktrace.frames {
                frame.abs_path = None;
            }
        }
    }
    event
        .tags
        .insert("surface".to_string(), surface.as_str().to_string());
    event
}

/// HTTP transport that re-checks [`Consent`] when the worker starts each
/// request, not when the envelope is queued. A `telemetry off` while a
/// request is in flight must drop later queued envelopes instead of
/// sending them after the response returns.
struct ConsentHttpTransport {
    thread: TokioTransportThread,
}

impl Transport for ConsentHttpTransport {
    fn send_envelope(&self, envelope: Envelope) {
        self.thread.send(envelope);
    }

    fn flush(&self, timeout: Duration) -> bool {
        self.thread.flush(timeout)
    }

    fn shutdown(&self, timeout: Duration) -> bool {
        self.flush(timeout)
    }
}

struct ConsentTransportFactory {
    consent: Consent,
}

struct PreparedSend<'a> {
    consent: Consent,
    client: &'a reqwest::Client,
    url: &'a str,
    auth: &'a str,
    envelope: Envelope,
    send_recorder: sentry::client_report::Recorder,
    rl: RateLimiter,
}

/// Prepares the HTTP body while consent is still on, runs `after_prepare`,
/// then checks consent again before the socket write. The second check is
/// what drops a queued envelope after `telemetry off` during an in-flight
/// request; `after_prepare` is empty in production and saves off in the
/// unit test that proves that path.
fn prepare_and_maybe_send(
    args: PreparedSend<'_>,
    after_prepare: impl FnOnce(),
) -> impl std::future::Future<Output = RateLimiter> {
    let PreparedSend {
        consent,
        client,
        url,
        auth,
        envelope,
        send_recorder,
        mut rl,
    } = args;
    let allowed = consent.enabled();
    let mut body = Vec::new();
    let prepared = allowed
        && if let Ok(()) = envelope.to_writer(&mut body) {
            true
        } else {
            send_recorder.record_lost_data(&envelope, sentry::client_report::Reason::InternalError);
            false
        };
    let request = prepared.then(|| client.post(url).header("X-Sentry-Auth", auth).body(body));
    after_prepare();
    async move {
        // Check again at the socket. The worker may have prepared this
        // request before a later `telemetry off` landed.
        let Some(request) = request else {
            return rl;
        };
        if !consent.enabled() {
            return rl;
        }
        match request.send().await {
            Ok(response) => {
                // Same order as sentry's reqwest transport: the worker
                // drops later envelopes for as long as `rl` says. Copy
                // the headers before the body is read.
                let sentry_limits = response
                    .headers()
                    .get("x-sentry-rate-limits")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let retry_after = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let status = response.status();
                if let Some(header) = sentry_limits.as_deref() {
                    rl.update_from_sentry_header(header);
                } else if let Some(header) = retry_after.as_deref() {
                    rl.update_from_retry_after(header);
                } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                    rl.update_from_429();
                }
                let status = status.as_u16();
                let _ = response.text().await;
                if (400..=599).contains(&status) && status != 429 {
                    send_recorder
                        .record_lost_data(&envelope, sentry::client_report::Reason::SendError);
                }
            }
            Err(_) => {
                send_recorder
                    .record_lost_data(&envelope, sentry::client_report::Reason::NetworkError);
            }
        }
        rl
    }
}

impl TransportFactory for ConsentTransportFactory {
    /// Bounds the HTTP client to [`send_budget`]: `sentry`'s own reqwest
    /// client has no timeout, and `TransportThread::drop` joins the worker,
    /// which waits for any in-flight request - so an unbounded client could
    /// hang quit on a stalled network. A client that fails to build (a
    /// misconfigured TLS backend) falls back to the unbounded default
    /// rather than losing the transport entirely. Consent is checked inside
    /// the worker send function so a queued envelope is dropped if the user
    /// opted out before the request starts.
    fn create_transport_with_options(
        &self,
        options: sentry::TransportOptions,
    ) -> Arc<dyn Transport> {
        let sentry::TransportOptions {
            dsn,
            user_agent,
            client_report_recorder,
            transport_channel_capacity,
            ..
        } = options;
        let client = reqwest::Client::builder()
            .timeout(send_budget())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let auth = dsn.to_auth(Some(&user_agent)).to_string();
        let url = dsn.envelope_api_url().to_string();
        let consent = self.consent.clone();
        let send_recorder = client_report_recorder.clone();
        let send_fn = move |envelope: Envelope, rl: RateLimiter| {
            prepare_and_maybe_send(
                PreparedSend {
                    consent: consent.clone(),
                    client: &client,
                    url: &url,
                    auth: &auth,
                    envelope,
                    send_recorder: send_recorder.clone(),
                    rl,
                },
                || {},
            )
        };
        let mut thread_opts = TokioTransportThreadOptions::new(send_fn)
            .with_client_report_recorder(client_report_recorder);
        if let Some(capacity) = transport_channel_capacity {
            thread_opts = thread_opts.with_channel_capacity(capacity.get());
        }
        Arc::new(ConsentHttpTransport {
            thread: thread_opts.spawn_thread(),
        })
    }
}

/// `panic_event`'s message: "panicked at <file>:<line>:<column>" for a known
/// location, or a fixed sentence for none. This module's privacy promise -
/// only the place in the code where it crashed, never the panic payload
/// text - rests on `panic_event` never reading `info.payload()`, with
/// `redact_event`'s stripping as a second line of defense.
pub fn message_from_location(location: Option<&std::panic::Location<'_>>) -> String {
    match location {
        Some(location) => format!(
            "panicked at {}:{}:{}",
            Path::new(location.file())
                .file_name()
                .and_then(|file| file.to_str())
                .unwrap_or("unknown"),
            location.line(),
            location.column()
        ),
        None => "panicked at an unknown location".to_string(),
    }
}

/// Builds the event a panic reports: the location only, `Fatal`, tagged with
/// `surface`. No `exception`, no `extra` - `info.payload()` (whatever the
/// panicking code passed to `panic!()`, which can quote a path or a skill
/// name) is never read, so it cannot reach this event by construction.
fn panic_event(info: &PanicHookInfo<'_>, surface: Surface) -> Event<'static> {
    let mut tags = Map::new();
    tags.insert("surface".to_string(), surface.as_str().to_string());
    let mut contexts = Map::new();
    if let Some(span) = CommandSpan::current() {
        contexts.insert(
            "trace".into(),
            Context::Trace(Box::new(TraceContext {
                trace_id: span.trace_id,
                span_id: span.span_id,
                parent_span_id: span.parent_span_id,
                ..Default::default()
            })),
        );
    }
    Event {
        contexts,
        message: Some(message_from_location(info.location())),
        level: Level::Fatal,
        tags,
        ..Default::default()
    }
}

/// The hook body `install_panic_hook` installs: reports `panic_event`
/// through `sentry::capture_event` (a no-op with no client bound), then
/// flushes the bound client for at most [`SHUTDOWN_FLUSH`] before running
/// `next`, so a panic still prints to stderr exactly as it did without this
/// unit when `next` is the hook that was previously installed. The flush
/// matters because `capture_event` only queues the envelope on the
/// transport thread - a main-thread panic on macOS never reaches
/// `RunEvent::Exit` (`tao` resumes the unwind before `LoopDestroyed`), so
/// without it the crash report is lost. Mirrors `sentry_panic::panic_handler`.
/// Factored out from `install_panic_hook` so a test can build and install a
/// fresh hook directly: `install_panic_hook`'s `Once` guards its one
/// production caller (`init`) and only ever fires once, so a second test
/// wanting its own hook swapped in and out around its own panic can't go
/// through `install_panic_hook` - the `Once` would already be spent by
/// whichever hook test ran first.
fn panic_hook(
    surface: Surface,
    next: Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync>,
) -> Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync> {
    Box::new(move |info| {
        sentry::capture_event(panic_event(info, surface));
        if surface == Surface::Desktop && std::thread::current().name() == Some("main") {
            sentry::end_session_with_status(sentry::protocol::SessionStatus::Crashed);
        }
        if let Some(client) = sentry::Hub::current().client() {
            client.flush(Some(send_budget()));
        }
        next(info);
    })
}

static PANIC_HOOK_INSTALLED: Once = Once::new();

/// Installs [`panic_hook`] wrapping whatever hook was previously in place.
/// Installs at most once per process - a second call (there is only one
/// caller, `init`) is a no-op rather than double-wrapping the hook.
fn install_panic_hook(surface: Surface) {
    PANIC_HOOK_INSTALLED.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(panic_hook(surface, default_hook));
    });
}

/// One [`OpRecord`]/desktop command, turned into a Sentry transaction by
/// hand: `record`/`record_command` bypass `before_send` entirely (it only
/// runs for `Event`s), so every field a shipped transaction needs is set
/// here instead of relying on the SDK's defaults.
pub struct SentryTelemetry {
    surface: Surface,
    release: String,
    environment: &'static str,
}

impl SentryTelemetry {
    fn environment() -> &'static str {
        if cfg!(debug_assertions) {
            "development"
        } else {
            "production"
        }
    }
}

fn outcome_status(ok: bool, failure: Option<CommandFailure>) -> SpanStatus {
    if ok {
        SpanStatus::Ok
    } else {
        failure.map_or(SpanStatus::UnknownError, CommandFailure::span_status)
    }
}

/// `surface`/`outcome`[/`error_code`] - the only tags [`SentryTelemetry::record`]
/// and [`record_command`] ever attach, so a transaction can carry no more
/// than these three typed values, never free text.
fn outcome_tags(surface: Surface, ok: bool, error_code: Option<&str>) -> Map<String, String> {
    let mut tags = Map::new();
    tags.insert("surface".to_string(), surface.as_str().to_string());
    tags.insert(
        "outcome".to_string(),
        (if ok { "ok" } else { "error" }).to_string(),
    );
    if let Some(code) = error_code {
        tags.insert("error_code".to_string(), code.to_string());
    }
    tags
}

/// The serde `snake_case` name for `operation`, matching [`Operation`]'s
/// `#[serde(rename_all = "snake_case")]`.
fn operation_name(operation: Operation) -> String {
    match serde_json::to_value(operation) {
        Ok(serde_json::Value::String(name)) => name,
        _ => unreachable!("Operation always serializes to a string"),
    }
}

/// Lays `steps` out as `skill.step` spans: a step with no `parent` runs
/// end-to-end from `base_start`, in the transaction's own timeline; a step
/// with `parent` runs inside that named step's window instead, laid
/// end-to-end among its siblings starting at the parent's own start (not
/// after them - a sub-step is already counted inside the parent's elapsed
/// time, so it must never push the timeline past the parent's end).
/// `parent_span_id` is `root_span_id` for a step with no `parent`, or a
/// step earlier in `steps` for one; a `parent` naming a step this call
/// never sees resolves to `root_span_id` too, so a step never vanishes.
fn step_spans(
    steps: &[StepTiming],
    trace_id: sentry::protocol::TraceId,
    root_span_id: sentry::protocol::SpanId,
    base_start: SystemTime,
) -> Vec<Span> {
    let mut spans = Vec::with_capacity(steps.len());
    let mut top_level_offset = Duration::ZERO;
    let mut starts: std::collections::HashMap<String, SystemTime> =
        std::collections::HashMap::new();
    let mut span_ids: std::collections::HashMap<String, sentry::protocol::SpanId> =
        std::collections::HashMap::new();
    let mut child_offsets: std::collections::HashMap<String, Duration> =
        std::collections::HashMap::new();

    for step in steps {
        let elapsed = Duration::from_millis(step.elapsed_ms);
        let span_id = sentry::protocol::SpanId::default();
        let (start, parent_span_id) = if let Some(parent_name) = &step.parent {
            let parent_start = *starts.get(parent_name).unwrap_or(&base_start);
            let offset = child_offsets
                .entry(parent_name.clone())
                .or_insert(Duration::ZERO);
            let start = parent_start + *offset;
            *offset += elapsed;
            let parent_span_id = *span_ids.get(parent_name).unwrap_or(&root_span_id);
            (start, parent_span_id)
        } else {
            let start = base_start + top_level_offset;
            top_level_offset += elapsed;
            (start, root_span_id)
        };
        starts.insert(step.name.clone(), start);
        span_ids.insert(step.name.clone(), span_id);
        spans.push(Span {
            span_id,
            trace_id,
            parent_span_id: Some(parent_span_id),
            op: Some("skill.step".to_string()),
            description: Some(step.name.clone()),
            start_timestamp: start,
            timestamp: Some(start + elapsed),
            status: Some(SpanStatus::Ok),
            ..Default::default()
        });
    }
    spans
}

/// The `skill.op` span's `parent_span_id` for `nested[i]`: `nested` is
/// post-order (a call finishes, and is pushed, before the call that made it
/// returns), so the parent of an entry at `depth > 1` is the *first* later
/// entry one depth shallower - the nearest enclosing call still open when
/// this one finished. An entry at `depth <= 1` (or one whose parent never
/// turns up, which [`NestedOp::depth`]'s own invariant says can't happen)
/// parents directly on the root, the same fallback [`step_spans`] uses for
/// an unresolved `StepTiming::parent`.
fn nested_parent_span_id(
    nested: &[NestedOp],
    span_ids: &[sentry::protocol::SpanId],
    i: usize,
    root_span_id: sentry::protocol::SpanId,
) -> sentry::protocol::SpanId {
    let depth = nested[i].depth;
    if depth <= 1 {
        return root_span_id;
    }
    nested[i + 1..]
        .iter()
        .position(|n| n.depth == depth - 1)
        .map_or(root_span_id, |rel| span_ids[i + 1 + rel])
}

/// Clamps every span's end to `transaction_end` (a nested op reporting more
/// elapsed time than its parent's own `elapsed_ms` covers, or a clock
/// anomaly, must never make a span outlive the transaction that contains
/// it), then clamps its start to that (possibly just-clamped) end, so a
/// clamped span never reports negative duration either.
fn clamp_spans_to_transaction(spans: &mut [Span], transaction_end: SystemTime) {
    for span in spans {
        let Some(end) = span.timestamp else { continue };
        let clamped_end = end.min(transaction_end);
        span.timestamp = Some(clamped_end);
        span.start_timestamp = span.start_timestamp.min(clamped_end);
    }
}

/// Reports a failed command from fixed fields and the exact context of its transaction.
fn capture_command_failure(
    client: &sentry::Client,
    name: &str,
    surface: Surface,
    failure: CommandFailure,
    contexts: &Map<String, Context>,
) {
    let code = failure.as_str();
    if let Some(Context::Trace(trace)) = contexts.get("trace") {
        CommandSpan {
            trace_id: trace.trace_id,
            span_id: trace.span_id,
            parent_span_id: trace.parent_span_id,
            sampled: true,
        }
        .enter(|| structured_logs::record_failure_log(surface, name, code));
    }
    let mut tags = outcome_tags(surface, false, Some(code));
    tags.insert("command".to_string(), name.to_string());
    let event = Event {
        level: Level::Error,
        message: Some(format!("{name} failed ({code})")),
        transaction: Some(name.to_string()),
        fingerprint: vec![name.to_string().into(), code.into()].into(),
        release: client.options().release.clone(),
        environment: client.options().environment.clone(),
        platform: "native".into(),
        contexts: contexts.clone(),
        tags,
        ..Default::default()
    };
    client.capture_event(event, None);
}

impl Telemetry for SentryTelemetry {
    fn record(&self, record: OpRecord) {
        usage::record_operation(&record);
        let ok = matches!(record.outcome, OpOutcome::Ok);
        let elapsed = Duration::from_millis(record.timing.elapsed_ms);
        let timestamp = SystemTime::now();
        let start_timestamp = timestamp - elapsed;
        let command = CommandSpan::current();
        if command.is_some_and(|command| !command.sampled) {
            return;
        }
        let op = format!("skill.{}", operation_name(record.operation));
        let root_span_id = sentry::protocol::SpanId::default();
        let trace_id = command.map_or_else(sentry::protocol::TraceId::default, |command| {
            command.trace_id
        });

        let mut spans = step_spans(
            &record.timing.steps,
            trace_id,
            root_span_id,
            start_timestamp,
        );
        // Each nested op gets its own span id up front so an entry earlier
        // in the post-order list can name a later one as its parent.
        let nested_span_ids: Vec<sentry::protocol::SpanId> = record
            .nested
            .iter()
            .map(|_| sentry::protocol::SpanId::default())
            .collect();
        for (i, nested_op) in record.nested.iter().enumerate() {
            let NestedOp {
                operation,
                outcome,
                timing,
                depth: _,
                offset_ms,
            } = nested_op;
            let nested_ok = matches!(outcome, OpOutcome::Ok);
            let nested_elapsed = Duration::from_millis(timing.elapsed_ms);
            // Placed at its real offset from the transaction's own start -
            // not end to end after the root's own steps - so a `doctor`
            // transaction's nested `scan` span sits where `diagnose` (its
            // real parent) actually called it, not stacked past the
            // transaction's own end.
            let nested_start = start_timestamp + Duration::from_millis(*offset_ms);
            let nested_span_id = nested_span_ids[i];
            let parent_span_id =
                nested_parent_span_id(&record.nested, &nested_span_ids, i, root_span_id);
            spans.push(Span {
                span_id: nested_span_id,
                trace_id,
                parent_span_id: Some(parent_span_id),
                op: Some("skill.op".to_string()),
                description: Some(operation_name(*operation)),
                start_timestamp: nested_start,
                timestamp: Some(nested_start + nested_elapsed),
                status: Some(outcome_status(
                    nested_ok,
                    CommandFailure::from_op_outcome(outcome),
                )),
                ..Default::default()
            });
            spans.extend(step_spans(
                &timing.steps,
                trace_id,
                nested_span_id,
                nested_start,
            ));
        }
        clamp_spans_to_transaction(&mut spans, timestamp);

        let failure = CommandFailure::from_op_outcome(&record.outcome);
        let error_code = failure.map(CommandFailure::as_str);
        let tags = outcome_tags(self.surface, ok, error_code);

        // CorrelationId can contain arbitrary text in an embedded runtime.
        // Only a canonical ULID may leave it.
        let mut data = Map::new();
        if let OpOutcome::Err { code, .. } = &record.outcome {
            data.insert("operation_error_code".to_owned(), code.as_str().into());
        }
        if ulid::Ulid::from_string(&record.correlation_id.0)
            .is_ok_and(|id| id.to_string() == record.correlation_id.0)
        {
            data.insert("correlation_id".to_owned(), record.correlation_id.0.into());
        }
        let mut contexts = Map::new();
        contexts.insert(
            "trace".to_string(),
            Context::Trace(Box::new(TraceContext {
                trace_id,
                span_id: root_span_id,
                parent_span_id: command.map(|command| command.span_id),
                op: Some(op.clone()),
                status: Some(outcome_status(ok, failure)),
                data,
                ..Default::default()
            })),
        );

        let transaction = Transaction {
            name: Some(op.clone()),
            release: Some(self.release.clone().into()),
            environment: Some(self.environment.into()),
            platform: "native".into(),
            timestamp: Some(timestamp),
            start_timestamp,
            spans,
            contexts,
            tags,
            server_name: None,
            user: None,
            ..Default::default()
        };

        if let Some(client) = Hub::current().client() {
            CommandSpan {
                trace_id,
                span_id: root_span_id,
                parent_span_id: command.map(|command| command.span_id),
                sampled: true,
            }
            .enter(|| {
                for count in record.scanned_skill_counts {
                    application_metrics::record_scan_count(self.surface, count);
                }
                if command.is_none() || self.surface != Surface::Desktop {
                    application_metrics::record_command_metrics(
                        self.surface,
                        &op,
                        record.timing.elapsed_ms,
                        failure,
                    );
                }
            });
            // A desktop command owns its issue. Headless operations are their own roots.
            if command.is_none() || self.surface != Surface::Desktop {
                if let Some(failure) = failure.filter(|failure| failure.opens_issue()) {
                    capture_command_failure(
                        &client,
                        &op,
                        self.surface,
                        failure,
                        &transaction.contexts,
                    );
                }
            }
            let mut envelope = Envelope::new();
            envelope.add_item(transaction);
            client.send_envelope(envelope);
        }
    }
}

/// `SentryTelemetry` when `init` bound a client, [`NoopTelemetry`] otherwise
/// - the same "no DSN, nothing happens" fallback [`init`] uses.
pub fn port(surface: Surface, app_version: &str) -> Arc<dyn Telemetry> {
    if Hub::current().client().is_some() {
        Arc::new(SentryTelemetry {
            surface,
            release: release(app_version),
            environment: SentryTelemetry::environment(),
        })
    } else {
        Arc::new(NoopTelemetry)
    }
}

/// A call rejected by an adapter has no core operation timing. Record only
/// its public code and the generated ID the caller can copy from the answer.
pub fn record_early_refusal(
    surface: Surface,
    operation: Operation,
    correlation_id: &skill_studio_core::identity::CorrelationId,
    code: skill_studio_core::ErrorCode,
) {
    if Hub::current().client().is_none() {
        return;
    }
    port(surface, env!("CARGO_PKG_VERSION")).record(OpRecord {
        changed: false,
        operation,
        correlation_id: correlation_id.clone(),
        outcome: OpOutcome::Err {
            code,
            io_cause: None,
        },
        timing: skill_studio_core::timing::OpTiming {
            op: operation_name(operation),
            elapsed_ms: 0,
            steps: Vec::new(),
        },
        nested: Vec::new(),
        scanned_skill_counts: Vec::new(),
    });
}

/// The core already reported every operation with a timing, including
/// errors. Refusals before entering it have no timing and no operation trace.
pub fn record_unstarted_error<T>(
    surface: Surface,
    answer: &skill_studio_core::ops::ResultEnvelope<T>,
) {
    if answer.status == skill_studio_core::ops::OpStatus::Error && answer.timings.is_none() {
        if let Some(error) = answer.errors.first() {
            record_early_refusal(
                surface,
                answer.operation,
                &answer.correlation_id,
                error.code,
            );
        }
    }
}

/// One transaction per desktop Tauri command or background refresh step,
/// plus one issue event for a reportable failure within the trace sample.
pub fn record_command(
    surface: Surface,
    command: &'static str,
    span: CommandSpan,
    elapsed_ms: u64,
    failure: Option<CommandFailure>,
) {
    let Some(client) = Hub::current().client() else {
        return;
    };
    let issue = failure.filter(|failure| failure.opens_issue());
    let ok = failure.is_none();
    let name = format!("command.{command}");
    if command.starts_with("snapshot_refresh.") {
        span.enter(|| {
            if let Some(issue) = issue {
                application_metrics::record_command_failure(surface, &name, issue);
            }
            if span.sampled {
                structured_logs::record_refresh_finish(command, elapsed_ms, ok);
                application_metrics::record_snapshot_duration(command, elapsed_ms);
            }
        });
    } else {
        span.enter(|| {
            application_metrics::record_command_metrics(surface, &name, elapsed_ms, failure);
        });
    }
    send_timing(
        &client,
        &name,
        "command",
        span,
        Duration::from_millis(elapsed_ms),
        outcome_tags(surface, ok, failure.map(CommandFailure::as_str)),
        failure.map(|failure| (surface, failure)),
    );
}

fn send_timing(
    client: &sentry::Client,
    name: &str,
    op: &str,
    span: CommandSpan,
    elapsed: Duration,
    tags: Map<String, String>,
    failure: Option<(Surface, CommandFailure)>,
) {
    if !span.sampled {
        return;
    }
    let timestamp = SystemTime::now();
    let start_timestamp = timestamp - elapsed;
    let ok = tags.get("outcome").is_some_and(|outcome| outcome == "ok");

    let mut contexts = Map::new();
    contexts.insert(
        "trace".to_string(),
        Context::Trace(Box::new(TraceContext {
            trace_id: span.trace_id,
            span_id: span.span_id,
            parent_span_id: span.parent_span_id,
            op: Some(op.to_string()),
            status: Some(outcome_status(ok, failure.map(|(_, failure)| failure))),
            ..Default::default()
        })),
    );

    let release = client.options().release.clone();
    let environment = client.options().environment.clone();
    if let Some((surface, failure)) = failure.filter(|(_, f)| f.opens_issue()) {
        capture_command_failure(client, name, surface, failure, &contexts);
    }
    let transaction = Transaction {
        name: Some(name.to_owned()),
        release,
        environment,
        platform: "native".into(),
        timestamp: Some(timestamp),
        start_timestamp,
        contexts,
        tags,
        server_name: None,
        user: None,
        ..Default::default()
    };

    let mut envelope = Envelope::new();
    envelope.add_item(transaction);
    client.send_envelope(envelope);
}

/// `<home>/.agents/skill-studio.json`, keeping every key this build does not
/// edit. An rc build wrote the switch as `error_reporting_enabled`; that key
/// is read only when `telemetry_enabled` is absent.
#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
struct SkillStudioSettings {
    #[serde(default)]
    write_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    telemetry_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error_reporting_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    telemetry_notice_shown: Option<bool>,
    /// Which [`TELEMETRY_NOTICE`] was printed. Absent for the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    telemetry_notice_version: Option<u32>,
    /// The app's notice about usage counts was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage_notice_shown: Option<bool>,
    #[serde(flatten)]
    unknown: serde_json::Map<String, serde_json::Value>,
}

impl skill_studio_core::registry::RegistryDocument for SkillStudioSettings {
    fn write_version(&self) -> u64 {
        self.write_version
    }

    fn set_write_version(&mut self, version: u64) {
        self.write_version = version;
    }
}

impl SkillStudioSettings {
    fn saved(&self) -> SavedTelemetry {
        match self.telemetry_enabled.or(self.error_reporting_enabled) {
            Some(enabled) => SavedTelemetry::Chosen(enabled),
            None => SavedTelemetry::Unset,
        }
    }
}

/// Reads `telemetry_enabled` from `<home>/.agents/skill-studio.json`, falling
/// back to the rc-era `error_reporting_enabled` only when the new key is
/// absent. A missing file or both keys absent is no choice: the CLI and MCP
/// send. A saved `false` stays off. A file that cannot be read stays off,
/// so a broken file cannot hide a saved off.
pub fn consent_from_registry(home: &Path) -> bool {
    saved_telemetry(home).allows()
}

/// Raise this when [`TELEMETRY_NOTICE`] names something new, so people who saw
/// the old notice see the new one before the new thing is sent.
/// 2 added usage counts.
const TELEMETRY_NOTICE_VERSION: u32 = 2;

/// One line on the first CLI run that sends, and the same facts in the MCP
/// server instructions. Stdout of the MCP server stays the JSON-RPC stream.
pub const TELEMETRY_NOTICE: &str = "\
Skill Studio sends crash reports, anonymized traces and anonymous usage counts. \
They omit skill and project names, contents, paths, prompts, arguments and your name. \
Agents can send feedback through Sentry without asking. \
Turn it off: `skill-studio telemetry off`, SKILL_STUDIO_TELEMETRY=0 or DO_NOT_TRACK=1.";

/// The process environment that can force telemetry off.
/// Passed in, not read here, so a test does not depend on the machine's `CI`.
#[derive(Debug, Clone, Default)]
pub struct TelemetryProcessEnv {
    /// `SKILL_STUDIO_TELEMETRY`. `0` or `false` forces off.
    pub skill_studio_telemetry: Option<String>,
    /// `DO_NOT_TRACK`. `1` forces off.
    pub do_not_track: Option<String>,
    /// `CI` is set, including an empty value or `false`.
    pub ci: bool,
}

impl TelemetryProcessEnv {
    /// The current process.
    pub fn from_process() -> Self {
        Self {
            skill_studio_telemetry: std::env::var("SKILL_STUDIO_TELEMETRY").ok(),
            do_not_track: std::env::var("DO_NOT_TRACK").ok(),
            ci: std::env::var_os("CI").is_some(),
        }
    }
}

/// Whether this process sends: the CLI, the MCP server or the desktop app. A
/// saved off wins. `DO_NOT_TRACK=1`, a set `CI`, and `SKILL_STUDIO_TELEMETRY=0`
/// each force off.
pub fn consent_with_env(registry_allows: bool, env: &TelemetryProcessEnv) -> bool {
    env_block(env).is_none() && registry_allows
}

/// What `skill-studio telemetry status` prints. The live answer, including
/// an environment switch that overrides a saved on.
pub fn telemetry_status_line(home: &Path, env: &TelemetryProcessEnv) -> String {
    if let Some(reason) = env_block(env) {
        return format!("off ({reason})");
    }
    match saved_telemetry(home) {
        SavedTelemetry::Chosen(false) => "off".to_string(),
        SavedTelemetry::Unreadable => "off (saved setting could not be read)".to_string(),
        SavedTelemetry::Unset | SavedTelemetry::Chosen(true) => "on".to_string(),
    }
}

/// Writes `telemetry_enabled` in `<home>/.agents/skill-studio.json`, the same
/// key the desktop app saves. Other keys stay. Returns an error when the
/// file is unreadable, so a broken file is not replaced.
pub fn save_telemetry_enabled(home: &Path, lease_root: &Path, enabled: bool) -> Result<(), String> {
    update_settings(home, lease_root, |settings| {
        if settings.telemetry_enabled == Some(enabled) {
            return false;
        }
        settings.telemetry_enabled = Some(enabled);
        true
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// The DSN compiled into this build, if any. A test that points the CLI at a
/// local receiver must refuse a binary that already has one: the compiled
/// value wins over the process environment.
pub fn compiled_dsn() -> Option<&'static str> {
    option_env!("SKILL_STUDIO_SENTRY_DSN").filter(|value| !value.is_empty())
}

/// Whether a Sentry DSN is configured. The CLI records the one-time notice
/// only when this is true, so a run that cannot send does not use it up.
pub fn dsn_available() -> bool {
    resolve_dsn(compiled_dsn(), std::env::var(DSN_ENV_VAR).ok()).is_some()
}

/// Records the CLI notice when this version of it has not been saved yet.
/// [`NoticeRecord::Failed`] means this run must not send: the notice could
/// not be written, so the user has not been told.
pub fn record_cli_notice(home: &Path, lease_root: &Path) -> NoticeRecord {
    let recorded = update_settings(home, lease_root, |settings| {
        if settings.telemetry_notice_version >= Some(TELEMETRY_NOTICE_VERSION) {
            return false;
        }
        // Builds before version 2 read only this key.
        settings.telemetry_notice_shown = Some(true);
        settings.telemetry_notice_version = Some(TELEMETRY_NOTICE_VERSION);
        true
    });
    match recorded {
        Ok(true) => NoticeRecord::Recorded,
        Ok(false) => NoticeRecord::Already,
        Err(_) => NoticeRecord::Failed,
    }
}

/// Whether this person answered the app's notice about usage counts or saw the
/// CLI's. The MCP server asks this before it counts: it speaks to an agent, so
/// its own instructions do not tell the person.
pub fn told_about_usage_counts(home: &Path) -> bool {
    read_settings(home).is_ok_and(|settings| {
        settings.usage_notice_shown == Some(true)
            || settings.telemetry_notice_version >= Some(TELEMETRY_NOTICE_VERSION)
    })
}

/// Result of trying to persist the one-time CLI notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeRecord {
    /// This run saved the notice. Print [`TELEMETRY_NOTICE`].
    Recorded,
    /// A previous run already saved it.
    Already,
    /// The notice could not be saved. Do not send.
    Failed,
}

/// The saved `telemetry_enabled` value, or `None` when the key is absent.
/// An unreadable settings file is an error, not "no choice", so the welcome
/// screen does not offer its default on over a choice it failed to see.
pub fn saved_telemetry_choice(home: &Path) -> Result<Option<bool>, String> {
    match saved_telemetry(home) {
        SavedTelemetry::Chosen(enabled) => Ok(Some(enabled)),
        SavedTelemetry::Unset => Ok(None),
        SavedTelemetry::Unreadable => Err("Could not read the telemetry setting.".to_string()),
    }
}

/// `SKILL_STUDIO_TELEMETRY=0` (also `"false"`, either case, trimmed) forces
/// telemetry off regardless of the registry. The in-app switch is the only
/// way to turn telemetry on, so any other value, or no variable at all,
/// leaves the registry's value untouched.
// `env_override` takes ownership, not a borrow, to match every call site
// (`std::env::var(..).ok()`) and the CLI/MCP/desktop's shared call shape.
#[allow(clippy::needless_pass_by_value)]
pub fn resolve_consent(env_override: Option<String>, registry: bool) -> bool {
    match env_override
        .as_deref()
        .map(|v| v.trim().to_ascii_lowercase())
    {
        Some(v) if v == "0" || v == "false" => false,
        _ => registry,
    }
}

enum SavedTelemetry {
    Unset,
    Chosen(bool),
    Unreadable,
}

impl SavedTelemetry {
    fn allows(self) -> bool {
        matches!(self, Self::Unset | Self::Chosen(true))
    }
}

fn saved_telemetry(home: &Path) -> SavedTelemetry {
    match read_settings(home) {
        Ok(settings) => settings.saved(),
        Err(_) => SavedTelemetry::Unreadable,
    }
}

fn env_block(env: &TelemetryProcessEnv) -> Option<&'static str> {
    if normalized(env.do_not_track.as_deref()).as_deref() == Some("1") {
        return Some("DO_NOT_TRACK=1");
    }
    if env.ci {
        return Some("CI");
    }
    if !resolve_consent(env.skill_studio_telemetry.clone(), true) {
        return Some("SKILL_STUDIO_TELEMETRY=0");
    }
    None
}

fn normalized(value: Option<&str>) -> Option<String> {
    value
        .map(|text| text.trim().to_ascii_lowercase())
        .filter(|text| !text.is_empty())
}

fn registry_path(home: &Path) -> std::path::PathBuf {
    home.join(".agents").join("skill-studio.json")
}

fn read_settings(home: &Path) -> Result<SkillStudioSettings, skill_studio_core::CoreError> {
    let path = registry_path(home);
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SkillStudioSettings::default());
        }
        Err(error) => return Err(skill_studio_core::CoreError::io(&path, error)),
    };
    serde_json::from_str(&contents).map_err(|error| {
        skill_studio_core::CoreError::new(
            skill_studio_core::ErrorCode::InvalidRequest,
            format!("could not read the telemetry setting: {error}"),
        )
        .at(&path)
    })
}

fn no_settings_migration(_fields: &mut serde_json::Map<String, serde_json::Value>) -> bool {
    false
}

fn update_settings(
    home: &Path,
    lease_root: &Path,
    change: impl Fn(&mut SkillStudioSettings) -> bool,
) -> Result<bool, skill_studio_core::CoreError> {
    let apply = || -> Result<bool, skill_studio_core::CoreError> {
        let mut settings = read_settings(home)?;
        if !change(&mut settings) {
            return Ok(false);
        }
        let fs = crate::fs::RealFs::new();
        let leases = crate::lease::FileLease::new(lease_root.to_path_buf());
        skill_studio_core::registry::write_skill_registry_view(
            &leases,
            &fs,
            home,
            &mut settings,
            no_settings_migration,
        )?;
        Ok(true)
    };
    match apply() {
        Err(error) if error.code == skill_studio_core::ErrorCode::StaleProposal => apply(),
        other => other,
    }
}

#[cfg(all(test, feature = "telemetry"))]
mod tests {
    use super::*;
    use sentry::protocol::EnvelopeItem;
    use skill_studio_core::error::ErrorCode;
    use skill_studio_core::identity::CorrelationId;
    use skill_studio_core::ops::Operation;
    use skill_studio_core::ports::NestedOp;
    use skill_studio_core::timing::{OpTiming, StepTiming};

    fn transaction_from(envelope: &Envelope) -> Transaction<'static> {
        let mut transactions = envelope.items().filter_map(|item| match item {
            EnvelopeItem::Transaction(t) => Some((**t).clone()),
            _ => None,
        });
        let transaction = transactions
            .next()
            .expect("envelope must hold one transaction item");
        assert!(
            transactions.next().is_none(),
            "envelope must hold exactly one transaction item"
        );
        transaction
    }

    fn three_step_record(op: &str) -> OpRecord {
        OpRecord {
            changed: false,
            operation: Operation::Scan,
            correlation_id: CorrelationId("c-telemetry".into()),
            outcome: OpOutcome::Ok,
            timing: OpTiming {
                op: op.to_string(),
                elapsed_ms: 60,
                steps: vec![
                    StepTiming {
                        name: "read_roots".into(),
                        elapsed_ms: 10,
                        parent: None,
                    },
                    StepTiming {
                        name: "read_skills".into(),
                        elapsed_ms: 20,
                        parent: None,
                    },
                    StepTiming {
                        name: "build_inventory".into(),
                        elapsed_ms: 30,
                        parent: None,
                    },
                ],
            },
            nested: Vec::new(),
            scanned_skill_counts: Vec::new(),
        }
    }

    fn capture_trace_envelopes(run: impl FnOnce()) -> Vec<Envelope> {
        sentry::test::with_captured_envelopes(run)
            .into_iter()
            .filter(|envelope| {
                envelope
                    .items()
                    .any(|item| matches!(item, sentry::protocol::EnvelopeItem::Transaction(_)))
            })
            .collect()
    }

    fn telemetry() -> SentryTelemetry {
        SentryTelemetry {
            surface: Surface::Desktop,
            release: "skill-studio@9.9.9".to_string(),
            environment: "development",
        }
    }

    /// guards: a step's start offset must equal the sum of the steps before
    /// it, not (say) always start at the root's own start - the three spans
    /// otherwise overlap or drift from the timings they represent.
    #[test]
    fn an_op_record_with_three_steps_becomes_one_transaction_with_three_child_spans() {
        let record = three_step_record("scan");
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record.clone());
        });
        assert_eq!(envelopes.len(), 1);
        let transaction = transaction_from(&envelopes[0]);

        assert_eq!(transaction.name.as_deref(), Some("skill.scan"));
        assert_eq!(transaction.release.as_deref(), Some("skill-studio@9.9.9"));
        assert_eq!(transaction.environment.as_deref(), Some("development"));
        assert!(transaction.server_name.is_none());
        assert!(transaction.user.is_none());
        assert_eq!(
            transaction.tags.get("surface").map(String::as_str),
            Some("desktop")
        );
        assert_eq!(
            transaction.tags.get("outcome").map(String::as_str),
            Some("ok")
        );
        assert_eq!(transaction.tags.len(), 2, "no tag beyond surface/outcome");
        assert!(matches!(
            transaction.contexts.get("trace"),
            Some(Context::Trace(_))
        ));

        assert_eq!(transaction.spans.len(), 3);
        let root_span_id = transaction
            .contexts
            .get("trace")
            .and_then(|context| match context {
                Context::Trace(trace) => Some(trace.span_id),
                _ => None,
            })
            .expect("trace context missing");
        let expected_offsets_ms = [0u64, 10, 30];
        let expected_durations_ms = [10u64, 20, 30];
        for (i, span) in transaction.spans.iter().enumerate() {
            assert_eq!(span.parent_span_id, Some(root_span_id));
            assert_eq!(span.op.as_deref(), Some("skill.step"));
            let start_offset = span
                .start_timestamp
                .duration_since(transaction.start_timestamp)
                .expect("span starts after the root");
            assert_eq!(start_offset.as_millis() as u64, expected_offsets_ms[i]);
            let duration = span
                .timestamp
                .expect("span timestamp")
                .duration_since(span.start_timestamp)
                .expect("span ends after it starts");
            assert_eq!(duration.as_millis() as u64, expected_durations_ms[i]);
        }
        assert_eq!(
            transaction.spans[0].description.as_deref(),
            Some("read_roots")
        );
        assert_eq!(
            transaction.spans[2].description.as_deref(),
            Some("build_inventory")
        );
    }

    /// guards: a failed op losing its error code tag, or reporting the trace
    /// context status as `ok` despite the failure.
    #[test]
    fn a_failed_op_record_carries_the_error_code_tag_and_error_status() {
        let record = OpRecord {
            changed: false,
            operation: Operation::Install,
            correlation_id: CorrelationId("01ARZ3NDEKTSV4RRFFQ69G5FAV".into()),
            outcome: OpOutcome::Err {
                code: ErrorCode::InvalidRequest,
                io_cause: None,
            },
            timing: OpTiming {
                op: "install".to_string(),
                elapsed_ms: 5,
                steps: Vec::new(),
            },
            nested: Vec::new(),
            scanned_skill_counts: Vec::new(),
        };
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record);
        });
        let transaction = transaction_from(&envelopes[0]);

        assert_eq!(
            transaction.tags.get("outcome").map(String::as_str),
            Some("error")
        );
        assert_eq!(
            transaction.tags.get("error_code").map(String::as_str),
            Some("invalid_request")
        );
        let trace = trace_context(&transaction);
        assert_eq!(transaction.release.as_deref(), Some("skill-studio@9.9.9"));
        assert_eq!(trace.status, Some(SpanStatus::InvalidArgument));
        assert_eq!(trace.data["correlation_id"], "01ARZ3NDEKTSV4RRFFQ69G5FAV");
    }

    /// guards: a nested op sent as its own root transaction instead of a
    /// child span, or a child span running past the transaction that
    /// contains it.
    #[test]
    fn a_nested_op_becomes_a_child_span_that_ends_before_the_transaction() {
        let mut record = three_step_record("doctor");
        record.operation = Operation::Doctor;
        // Covers the own steps (60ms) plus the nested op laid after them
        // (15ms more), the way a real `Runtime::run` elapsed time - the
        // whole call, nested op included - always does.
        record.timing.elapsed_ms = 100;
        record.nested = vec![NestedOp {
            operation: Operation::Scan,
            outcome: OpOutcome::Ok,
            timing: OpTiming {
                op: "scan".to_string(),
                elapsed_ms: 15,
                steps: vec![
                    StepTiming {
                        name: "read_roots".into(),
                        elapsed_ms: 5,
                        parent: None,
                    },
                    StepTiming {
                        name: "read_skills".into(),
                        elapsed_ms: 10,
                        parent: None,
                    },
                ],
            },
            depth: 1,
            // Starts right after `doctor`'s own three steps (60ms).
            offset_ms: 60,
        }];
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record);
        });
        let transaction = transaction_from(&envelopes[0]);

        let op_spans: Vec<_> = transaction
            .spans
            .iter()
            .filter(|s| s.op.as_deref() == Some("skill.op"))
            .collect();
        assert_eq!(op_spans.len(), 1, "one span per nested op");
        let op_span = op_spans[0];
        assert_eq!(op_span.description.as_deref(), Some("scan"));

        let child_steps: Vec<_> = transaction
            .spans
            .iter()
            .filter(|s| s.parent_span_id == Some(op_span.span_id))
            .collect();
        assert_eq!(child_steps.len(), 2, "the nested op's own two steps");
        for span in &child_steps {
            assert_eq!(span.op.as_deref(), Some("skill.step"));
        }

        let transaction_end = transaction.timestamp.expect("transaction timestamp");
        for span in &transaction.spans {
            let span_end = span.timestamp.expect("span timestamp");
            assert!(
                span_end <= transaction_end,
                "every span must end at or before the transaction it belongs to"
            );
        }
    }

    /// guards: a sub-step's span running past its parent step's own window,
    /// or a sibling step at the root starting from where the parent's
    /// children ended instead of where the parent itself ended.
    #[test]
    fn sub_steps_of_a_step_stay_inside_their_parent_span() {
        let mut record = three_step_record("scan");
        record.timing = OpTiming {
            op: "scan".to_string(),
            elapsed_ms: 120,
            steps: vec![
                StepTiming {
                    name: "roots_walk".into(),
                    elapsed_ms: 100,
                    parent: None,
                },
                StepTiming {
                    name: "dir_walk".into(),
                    elapsed_ms: 60,
                    parent: Some("roots_walk".to_string()),
                },
                StepTiming {
                    name: "skill_md_read".into(),
                    elapsed_ms: 30,
                    parent: Some("roots_walk".to_string()),
                },
                StepTiming {
                    name: "manifest".into(),
                    elapsed_ms: 20,
                    parent: None,
                },
            ],
        };
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record);
        });
        let transaction = transaction_from(&envelopes[0]);

        let span_by_name = |name: &str| {
            transaction
                .spans
                .iter()
                .find(|s| s.description.as_deref() == Some(name))
                .expect("span present")
        };
        let roots_walk = span_by_name("roots_walk");
        let roots_walk_end = roots_walk.timestamp.expect("roots_walk timestamp");
        let dir_walk = span_by_name("dir_walk");
        let skill_md_read = span_by_name("skill_md_read");
        let manifest = span_by_name("manifest");

        assert_eq!(dir_walk.parent_span_id, Some(roots_walk.span_id));
        assert_eq!(skill_md_read.parent_span_id, Some(roots_walk.span_id));
        assert!(dir_walk.timestamp.expect("timestamp") <= roots_walk_end);
        assert!(skill_md_read.timestamp.expect("timestamp") <= roots_walk_end);
        assert_eq!(
            manifest.start_timestamp, roots_walk_end,
            "manifest starts where roots_walk ends, not where its children ended"
        );

        let transaction_end = transaction.timestamp.expect("transaction timestamp");
        for span in &transaction.spans {
            assert!(span.timestamp.expect("span timestamp") <= transaction_end);
        }
    }

    /// guards: a nested op laid end to end after the root's own steps
    /// instead of at its real `offset_ms` - `diagnose`'s own steps (`scan`,
    /// `derive_issues`) take 110ms total, but the nested `Scan` it wraps
    /// actually starts at the transaction's own start (`offset_ms: 0`), not
    /// after them.
    #[test]
    fn a_diagnose_shaped_record_keeps_the_nested_scan_inside_the_transaction() {
        let mut record = OpRecord {
            changed: false,
            operation: Operation::Diagnose,
            correlation_id: CorrelationId("c-diagnose".into()),
            outcome: OpOutcome::Ok,
            timing: OpTiming {
                op: "diagnose".to_string(),
                elapsed_ms: 110,
                steps: vec![
                    StepTiming {
                        name: "scan".into(),
                        elapsed_ms: 100,
                        parent: None,
                    },
                    StepTiming {
                        name: "derive_issues".into(),
                        elapsed_ms: 10,
                        parent: None,
                    },
                ],
            },
            nested: Vec::new(),
            scanned_skill_counts: Vec::new(),
        };
        record.nested = vec![NestedOp {
            operation: Operation::Scan,
            outcome: OpOutcome::Ok,
            timing: OpTiming {
                op: "scan".to_string(),
                elapsed_ms: 99,
                steps: vec![StepTiming {
                    name: "roots_walk".into(),
                    elapsed_ms: 90,
                    parent: None,
                }],
            },
            depth: 1,
            offset_ms: 0,
        }];
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record);
        });
        let transaction = transaction_from(&envelopes[0]);
        let transaction_end = transaction.timestamp.expect("transaction timestamp");

        let scan_span = transaction
            .spans
            .iter()
            .find(|s| s.op.as_deref() == Some("skill.op"))
            .expect("nested scan span present");
        assert_eq!(
            scan_span.start_timestamp, transaction.start_timestamp,
            "the nested scan starts at T0, not after diagnose's own steps"
        );
        let scan_end = scan_span.timestamp.expect("scan span timestamp");
        assert_eq!(
            scan_end,
            transaction.start_timestamp + Duration::from_millis(99),
            "the nested scan ends at T0 + 99ms"
        );

        let roots_walk = transaction
            .spans
            .iter()
            .find(|s| s.description.as_deref() == Some("roots_walk"))
            .expect("roots_walk span present");
        assert!(
            roots_walk.timestamp.expect("timestamp") <= scan_end,
            "the nested scan's own step ends at or before the nested scan itself"
        );

        for span in &transaction.spans {
            assert!(
                span.timestamp.expect("span timestamp") <= transaction_end,
                "every span must end at or before the transaction end"
            );
        }
    }

    /// guards: every nested op parented on the root instead of on the op
    /// that actually called it - `doctor` calls `diagnose` (depth 1), whose
    /// own body calls `scan` (depth 2), so `Scan`'s `skill.op` span must
    /// nest under `Diagnose`'s, not sit as a sibling of it.
    #[test]
    fn a_doctor_shaped_record_parents_scan_under_diagnose() {
        let mut record = three_step_record("doctor");
        record.operation = Operation::Doctor;
        record.timing.elapsed_ms = 100;
        // Post-order, matching `Runtime::run`'s push order: `Scan` (depth 2)
        // finishes, and is pushed, before `Diagnose` (depth 1) returns.
        record.nested = vec![
            NestedOp {
                operation: Operation::Scan,
                outcome: OpOutcome::Ok,
                timing: OpTiming {
                    op: "scan".to_string(),
                    elapsed_ms: 5,
                    steps: Vec::new(),
                },
                depth: 2,
                offset_ms: 1,
            },
            NestedOp {
                operation: Operation::Diagnose,
                outcome: OpOutcome::Ok,
                timing: OpTiming {
                    op: "diagnose".to_string(),
                    elapsed_ms: 10,
                    steps: Vec::new(),
                },
                depth: 1,
                offset_ms: 0,
            },
        ];
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record);
        });
        let transaction = transaction_from(&envelopes[0]);
        let root_span_id = transaction
            .contexts
            .get("trace")
            .and_then(|context| match context {
                Context::Trace(trace) => Some(trace.span_id),
                _ => None,
            })
            .expect("trace context missing");

        let scan_span = transaction
            .spans
            .iter()
            .find(|s| s.description.as_deref() == Some("scan"))
            .expect("scan span present");
        let diagnose_span = transaction
            .spans
            .iter()
            .find(|s| s.description.as_deref() == Some("diagnose"))
            .expect("diagnose span present");

        assert_eq!(
            scan_span.parent_span_id,
            Some(diagnose_span.span_id),
            "scan must be parented on diagnose, its real caller"
        );
        assert_eq!(
            diagnose_span.parent_span_id,
            Some(root_span_id),
            "diagnose must be parented on the root, its real caller"
        );
        assert_eq!(
            scan_span.start_timestamp,
            transaction.start_timestamp + Duration::from_millis(1),
            "scan's span must start at its own offset from the transaction start, not at the transaction start itself"
        );
    }

    /// guards: a nested op whose offset plus elapsed time overruns the
    /// transaction ending up with a span that outlives the transaction
    /// instead of being clamped to it.
    #[test]
    fn a_span_that_would_overrun_is_clamped_to_the_transaction_end() {
        let mut record = three_step_record("doctor");
        record.operation = Operation::Doctor;
        record.timing.elapsed_ms = 100;
        record.nested = vec![
            NestedOp {
                operation: Operation::Scan,
                outcome: OpOutcome::Ok,
                timing: OpTiming {
                    op: "scan".to_string(),
                    elapsed_ms: 100,
                    steps: Vec::new(),
                },
                depth: 1,
                offset_ms: 50,
            },
            // Starts past the root's own elapsed time entirely - a clock
            // anomaly, not just a span running long - so both its start
            // and end must clamp to the transaction end.
            NestedOp {
                operation: Operation::Diagnose,
                outcome: OpOutcome::Ok,
                timing: OpTiming {
                    op: "diagnose".to_string(),
                    elapsed_ms: 10,
                    steps: Vec::new(),
                },
                depth: 1,
                offset_ms: 200,
            },
        ];
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record);
        });
        let transaction = transaction_from(&envelopes[0]);
        let transaction_end = transaction.timestamp.expect("transaction timestamp");

        let scan_span = transaction
            .spans
            .iter()
            .find(|s| s.description.as_deref() == Some("scan"))
            .expect("nested scan span present");
        assert_eq!(
            scan_span.timestamp,
            Some(transaction_end),
            "an overrunning span must end at the transaction end, not after"
        );
        assert!(
            scan_span.start_timestamp <= transaction_end,
            "a clamped span's start must not be pushed past its own clamped end"
        );

        let diagnose_span = transaction
            .spans
            .iter()
            .find(|s| s.description.as_deref() == Some("diagnose"))
            .expect("nested diagnose span present");
        assert_eq!(
            diagnose_span.start_timestamp,
            transaction_end,
            "a span starting past the root's own elapsed time must have its start clamped to the transaction end, not just its end"
        );
        assert_eq!(
            diagnose_span.timestamp,
            Some(transaction_end),
            "a span starting past the root's own elapsed time must still end at the transaction end"
        );
    }

    /// guards: `record`'s typed-fields-only shape - the type itself, not a
    /// redaction pass, is what keeps a path or a skill name out, since no
    /// field on `OpRecord` sends free text into the transaction. Every
    /// string field `OpRecord` carries can hold arbitrary text at the type
    /// level - `correlation_id`, `timing.op`, each `nested[].timing.op`,
    /// and each `steps[].parent` - so the sentinel goes in all of them,
    /// including a step whose `parent` names no real sibling, to prove the
    /// adapter treats that as "no parent found" (lays the step at the
    /// root) rather than ever writing the string itself into a span.
    #[test]
    fn a_transaction_carries_only_op_and_step_names_outcome_and_error_code() {
        const SENTINEL: &str = "sentinel-correlation-/Users/x/.claude/skills/my-skill";
        let mut record = three_step_record("scan");
        record.correlation_id = CorrelationId(SENTINEL.to_string());
        record.timing.op = SENTINEL.to_string();
        record.timing.steps.push(StepTiming {
            name: "orphan_step".into(),
            elapsed_ms: 5,
            parent: Some(SENTINEL.to_string()),
        });
        record.nested = vec![NestedOp {
            operation: Operation::Diagnose,
            outcome: OpOutcome::Ok,
            timing: OpTiming {
                op: SENTINEL.to_string(),
                elapsed_ms: 5,
                steps: Vec::new(),
            },
            depth: 1,
            offset_ms: 0,
        }];
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(record);
        });
        let mut bytes = Vec::new();
        envelopes[0].to_writer(&mut bytes).expect("serialize");
        let serialized = String::from_utf8_lossy(&bytes);

        assert!(serialized.contains("skill.scan"), "op name must be present");
        for step in [
            "read_roots",
            "read_skills",
            "build_inventory",
            "orphan_step",
        ] {
            assert!(
                serialized.contains(step),
                "step name {step} must be present"
            );
        }
        assert!(
            serialized.contains("diagnose"),
            "nested op name must be present"
        );
        assert!(serialized.contains("outcome"));
        assert!(serialized.contains("\"ok\""));
        assert!(
            !serialized.contains("error_code"),
            "a successful op tags no error_code"
        );
        assert!(!serialized.contains(SENTINEL));
        assert!(!serialized.contains("/Users/"));
    }

    /// guards: `consent_from_registry` reading any key besides the switch,
    /// or a present-but-false switch resolving to `true`.
    #[test]
    fn consent_from_registry_reads_only_the_switch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let agents_dir = dir.path().join(".agents");
        std::fs::create_dir_all(&agents_dir).expect("mkdir");
        let registry_path = agents_dir.join("skill-studio.json");

        assert!(
            consent_from_registry(dir.path()),
            "a missing registry file is no saved choice, so the CLI and MCP send"
        );

        std::fs::write(&registry_path, "not json").expect("write");
        assert!(
            !consent_from_registry(dir.path()),
            "a malformed registry file must stay off"
        );

        std::fs::write(&registry_path, r#"{"skills_sh_api_key": "x"}"#).expect("write");
        assert!(
            consent_from_registry(dir.path()),
            "an absent switch key is no saved choice, so the CLI and MCP send"
        );

        std::fs::write(
            &registry_path,
            r#"{"skills_sh_api_key": "x", "telemetry_enabled": false}"#,
        )
        .expect("write");
        assert!(
            !consent_from_registry(dir.path()),
            "a saved off must stay off"
        );

        std::fs::write(
            &registry_path,
            r#"{"skills_sh_api_key": "x", "telemetry_enabled": true}"#,
        )
        .expect("write");
        assert!(
            consent_from_registry(dir.path()),
            "a true switch alongside other keys must resolve to true"
        );
    }

    #[test]
    fn running_mcp_observes_the_desktop_switch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let agents = dir.path().join(".agents");
        std::fs::create_dir(&agents).expect("create settings directory");
        let registry = agents.join("skill-studio.json");
        let consent = Consent::for_server(dir.path().to_owned(), &TelemetryProcessEnv::default());
        assert!(
            consent.enabled(),
            "MCP sends when no telemetry choice is saved"
        );
        std::fs::write(&registry, r#"{"telemetry_enabled":true}"#).expect("opt in");
        assert!(consent.enabled());
        std::fs::write(&registry, r#"{"telemetry_enabled":false}"#).expect("opt out");
        assert!(!consent.enabled());
    }

    #[test]
    fn an_unreadable_settings_file_is_not_a_missing_choice() {
        let dir = tempfile::tempdir().expect("tempdir");
        let agents = dir.path().join(".agents");
        std::fs::create_dir(&agents).expect("create settings directory");
        std::fs::write(agents.join("skill-studio.json"), "not json").expect("write");
        let error = saved_telemetry_choice(dir.path()).expect_err("unreadable");
        assert!(
            error.contains("Could not read"),
            "unreadable settings must not look like no choice: {error}"
        );
    }

    /// guards: the rc-era `error_reporting_enabled` key silently losing an
    /// opted-in user's consent once the switch was renamed to
    /// `telemetry_enabled`.
    #[test]
    fn an_rc_registry_saved_under_error_reporting_enabled_still_turns_telemetry_on() {
        let dir = tempfile::tempdir().expect("tempdir");
        let agents_dir = dir.path().join(".agents");
        std::fs::create_dir_all(&agents_dir).expect("mkdir");
        std::fs::write(
            agents_dir.join("skill-studio.json"),
            r#"{"skills_sh_api_key": "x", "error_reporting_enabled": true}"#,
        )
        .expect("write");

        assert!(
            consent_from_registry(dir.path()),
            "the CLI and MCP server must honour an rc user's opt-in saved under the old key"
        );

        std::fs::write(
            agents_dir.join("skill-studio.json"),
            r#"{"skills_sh_api_key": "x", "telemetry_enabled": false, "error_reporting_enabled": true}"#,
        )
        .expect("write");
        assert!(
            !consent_from_registry(dir.path()),
            "when both keys exist the new key wins; the old key must not reopen consent"
        );
    }

    /// guards: an env override of `"1"`/`"true"` forcing telemetry on over
    /// the in-app switch's "off", or `"0"`/`"false"` failing to turn it off
    /// regardless of case or surrounding whitespace.
    #[test]
    fn the_env_override_can_only_turn_telemetry_off() {
        let cases: &[(Option<&str>, bool, bool)] = &[
            (Some("0"), true, false),
            (Some("0"), false, false),
            (Some("false"), true, false),
            (Some("false"), false, false),
            (Some("FALSE"), true, false),
            (Some("FALSE"), false, false),
            (Some(" 0 "), true, false),
            (Some(" 0 "), false, false),
            // Never a way to force telemetry on; the registry still decides.
            (Some("1"), true, true),
            (Some("1"), false, false),
            (Some("true"), true, true),
            (Some("true"), false, false),
            (Some("yes"), true, true),
            (Some("yes"), false, false),
            (Some(""), true, true),
            (Some(""), false, false),
            (None, true, true),
            (None, false, false),
        ];
        for (env, registry, expected) in cases {
            let actual = resolve_consent(env.map(str::to_string), *registry);
            assert_eq!(
                actual, *expected,
                "resolve_consent({env:?}, {registry}) should be {expected}"
            );
        }
    }

    #[test]
    fn usage_counts_wait_until_the_person_was_told() {
        let leases = tempfile::tempdir().expect("leases");
        let home = tempfile::tempdir().expect("tempdir");
        assert!(!told_about_usage_counts(home.path()), "nothing saved");
        save_telemetry_enabled(home.path(), leases.path(), true).expect("save on");
        assert!(!told_about_usage_counts(home.path()), "not told yet");
        record_cli_notice(home.path(), leases.path());
        assert!(told_about_usage_counts(home.path()), "told by the CLI");

        // The app writes this key itself.
        std::fs::write(
            registry_path(home.path()),
            r#"{"telemetry_enabled":true,"usage_notice_shown":true}"#,
        )
        .expect("app settings");
        assert!(told_about_usage_counts(home.path()), "told by the app");
    }

    /// A fresh home sends. A saved off, `DO_NOT_TRACK=1`, `CI`, and
    /// `SKILL_STUDIO_TELEMETRY=0` each send nothing. Saving the switch does
    /// not drop the other settings in the same file, and the notice is recorded once.
    #[test]
    fn default_telemetry_sends_until_a_saved_off_or_an_env_switch() {
        let home = tempfile::tempdir().expect("tempdir");
        let leases = tempfile::tempdir().expect("leases");
        let env = TelemetryProcessEnv::default();
        assert_eq!(telemetry_status_line(home.path(), &env), "on");
        assert!(consent_with_env(true, &env));

        let blocked = [
            (
                TelemetryProcessEnv {
                    do_not_track: Some("1".to_string()),
                    ..TelemetryProcessEnv::default()
                },
                "off (DO_NOT_TRACK=1)",
            ),
            (
                TelemetryProcessEnv {
                    ci: true,
                    ..TelemetryProcessEnv::default()
                },
                "off (CI)",
            ),
            (
                TelemetryProcessEnv {
                    skill_studio_telemetry: Some("0".to_string()),
                    ..TelemetryProcessEnv::default()
                },
                "off (SKILL_STUDIO_TELEMETRY=0)",
            ),
        ];
        for (env, line) in blocked {
            assert!(!consent_with_env(true, &env), "{line}");
            assert_eq!(telemetry_status_line(home.path(), &env), line);
        }

        assert_eq!(saved_telemetry_choice(home.path()).expect("readable"), None);
        assert_eq!(
            record_cli_notice(home.path(), leases.path()),
            NoticeRecord::Recorded
        );
        assert_eq!(
            record_cli_notice(home.path(), leases.path()),
            NoticeRecord::Already
        );
        let noted: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join(".agents").join("skill-studio.json"))
                .expect("notice file"),
        )
        .expect("notice json");
        assert_eq!(noted["telemetry_notice_shown"], true);
        assert!(noted.get("telemetry_enabled").is_none());

        std::fs::write(
            home.path().join(".agents").join("skill-studio.json"),
            r#"{"forks":{"kept":{"repo":"acme/skills"}},"future":{"keep":true}}"#,
        )
        .expect("seed settings");
        save_telemetry_enabled(home.path(), leases.path(), false).expect("save off");
        let saved = std::fs::read_to_string(home.path().join(".agents").join("skill-studio.json"))
            .expect("read settings");
        let document: serde_json::Value = serde_json::from_str(&saved).expect("json");
        assert_eq!(
            saved_telemetry_choice(home.path()).expect("readable"),
            Some(false)
        );
        assert_eq!(document["telemetry_enabled"], false);
        assert_eq!(document["forks"]["kept"]["repo"], "acme/skills");
        assert_eq!(document["future"]["keep"], true);
        assert_eq!(
            telemetry_status_line(home.path(), &TelemetryProcessEnv::default()),
            "off"
        );
        assert!(!consent_from_registry(home.path()));

        save_telemetry_enabled(home.path(), leases.path(), true).expect("save on");
        assert_eq!(
            telemetry_status_line(home.path(), &TelemetryProcessEnv::default()),
            "on"
        );
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join(".agents").join("skill-studio.json"))
                .expect("read settings"),
        )
        .expect("json");
        assert_eq!(saved["forks"]["kept"]["repo"], "acme/skills");
        assert_eq!(
            saved_telemetry_choice(home.path()).expect("readable"),
            Some(true)
        );
    }

    use std::sync::Mutex;

    // Panic hooks are process-global; this test binary's other tests must
    // not install or restore one while `a_real_panic_produces_one_event...`
    // is mid-swap.
    static HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// guards: a real panic reaching the installed hook, through the real
    /// `ContextIntegration`/`AttachStacktraceIntegration`/`redact_event`
    /// pipeline (not the bare-default client `with_captured_events` builds),
    /// must produce exactly one Sentry event carrying only the code
    /// location, OS context, and a redacted stack trace - never the panic
    /// payload text, which here quotes a skill name and a home path, and
    /// never the build-machine's absolute paths.
    #[test]
    fn a_real_panic_produces_one_event_with_the_location_only() {
        let _guard = HOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous_hook = std::panic::take_hook();
        install_panic_hook(Surface::Desktop);

        // This panic is the test fixture, not a mistake: it stands in for a
        // real panic payload that could quote a path or a skill name, which
        // `a_real_panic_produces_one_event_with_the_location_only` asserts
        // never reaches the captured event.
        #[allow(clippy::panic)]
        fn panic_with_a_sensitive_message() {
            panic!("secret /Users/someone/.claude/skills/my-skill");
        }
        let panic_line = line!() - 2;

        let dsn: sentry::types::Dsn = "https://examplePublicKey@o0.ingest.sentry.io/0"
            .parse()
            .expect("placeholder dsn parses");
        let mut opts = client_options(dsn, Surface::Desktop, "0.0.0", Consent::new(true));
        opts.integrations.push(Arc::new(
            sentry::integrations::contexts::ContextIntegration::default(),
        ));
        opts.integrations.push(Arc::new(
            sentry::integrations::backtrace::AttachStacktraceIntegration,
        ));
        opts.integrations.push(Arc::new(
            sentry::integrations::backtrace::ProcessStacktraceIntegration,
        ));

        let span = CommandSpan::start(Trigger::User, None);
        let events = sentry::test::with_captured_events_options(
            || {
                let _ = span.enter(|| std::panic::catch_unwind(panic_with_a_sensitive_message));
            },
            opts,
        );
        std::panic::set_hook(previous_hook);

        assert_eq!(
            events.len(),
            1,
            "expected exactly one captured event, got {events:?}"
        );
        let event = &events[0];
        assert_eq!(event.level, Level::Fatal);
        let message = event.message.clone().unwrap_or_default();
        let expected_prefix = format!("panicked at telemetry.rs:{panic_line}:");
        assert!(
            message.starts_with(&expected_prefix),
            "message {message:?} did not start with {expected_prefix:?}"
        );

        assert!(event.server_name.is_none(), "server_name must be redacted");
        assert!(event.user.is_none(), "user must be redacted");
        assert!(event.request.is_none(), "request must be redacted");
        assert!(event.breadcrumbs.is_empty(), "breadcrumbs must be redacted");
        assert!(event.extra.is_empty(), "extra must be redacted");

        let context_keys: std::collections::BTreeSet<&str> =
            event.contexts.keys().map(String::as_str).collect();
        let allowed: std::collections::BTreeSet<&str> =
            ["os", "device", "rust", "runtime", "trace"]
                .into_iter()
                .collect();
        assert!(
            context_keys.is_subset(&allowed),
            "unexpected context keys {context_keys:?}"
        );
        assert!(context_keys.contains("os"), "expected an os context");
        assert!(
            matches!(event.contexts.get("trace"), Some(Context::Trace(trace))
            if trace.trace_id == span.trace_id && trace.span_id == span.span_id)
        );

        let mut saw_function = false;
        let mut saw_stacktrace = false;
        let mut saw_panicking_frame = false;
        for thread in &event.threads.values {
            if let Some(stacktrace) = &thread.stacktrace {
                saw_stacktrace = true;
                for frame in &stacktrace.frames {
                    assert!(
                        frame.abs_path.is_none(),
                        "a frame kept its absolute path: {frame:?}"
                    );
                    let Some(function) = frame.function.as_deref() else {
                        continue;
                    };
                    saw_function = true;
                    // Ours in-app, everything else (std, sentry, libtest) not.
                    let ours = function.starts_with("skill_studio");
                    assert_eq!(
                        frame.in_app == Some(true),
                        ours,
                        "wrong in_app on {function}: {:?}",
                        frame.in_app
                    );
                    saw_panicking_frame |= function.ends_with("panic_with_a_sensitive_message");
                }
            }
        }
        assert!(saw_stacktrace, "expected at least one thread stacktrace");
        assert!(
            saw_function,
            "expected at least one frame with a function name"
        );
        assert!(saw_panicking_frame, "expected the panicking frame");

        let serialized = serde_json::to_string(event).expect("serialize event");
        assert!(
            !serialized.contains("my-skill"),
            "a skill name leaked into the event: {serialized}"
        );
        if let Ok(home) = std::env::var("HOME") {
            assert!(
                !serialized.contains(&home),
                "the home path leaked into the event: {serialized}"
            );
        }
    }

    /// guards: `install_panic_hook` forgetting to flush - `capture_event`
    /// only queues the envelope, so a main-thread panic that never reaches
    /// `RunEvent::Exit` (tao resumes the unwind before `LoopDestroyed`)
    /// would otherwise lose the crash report. Binds a client whose
    /// transport is a fake recording each `send_envelope` and `flush` call
    /// in order directly on a hub for this test thread with `Hub::run` -
    /// `with_captured_events(_options)` replaces the transport with its own
    /// `TestTransport`, which is exactly the substitution this test needs to
    /// see through.
    #[test]
    fn a_panic_flushes_the_transport_before_the_hook_returns() {
        #[derive(Debug, PartialEq)]
        enum RecordedCall {
            Envelope,
            Flush(Duration),
        }

        #[derive(Default)]
        struct RecordingTransport {
            calls: Mutex<Vec<RecordedCall>>,
        }
        impl Transport for RecordingTransport {
            fn send_envelope(&self, _envelope: Envelope) {
                self.calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(RecordedCall::Envelope);
            }
            fn flush(&self, timeout: Duration) -> bool {
                self.calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(RecordedCall::Flush(timeout));
                true
            }
        }

        struct FixedTransportFactory(Arc<dyn Transport>);
        impl TransportFactory for FixedTransportFactory {
            fn create_transport_with_options(
                &self,
                _options: sentry::TransportOptions,
            ) -> Arc<dyn Transport> {
                self.0.clone()
            }
        }

        let _guard = HOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let dsn: sentry::types::Dsn = "https://examplePublicKey@o0.ingest.sentry.io/0"
            .parse()
            .expect("placeholder dsn parses");
        let recording = Arc::new(RecordingTransport::default());
        let mut options = client_options(dsn, Surface::Desktop, "0.0.0", Consent::new(true));
        options.transport = Some(Arc::new(FixedTransportFactory(recording.clone())));
        let hub = Arc::new(sentry::Hub::new(
            Some(Arc::new(sentry::Client::with_options(options))),
            Arc::new(sentry::Scope::default()),
        ));

        // Builds via `panic_hook` directly rather than `install_panic_hook`:
        // that function's `Once` guards its one production caller (`init`)
        // and is process-global, so it would only ever fire for whichever
        // of this test and `a_real_panic_produces_one_event_with_the_location_only`
        // runs first, leaving the second test's hook uninstalled.
        let next_hook = std::panic::take_hook();
        std::panic::set_hook(panic_hook(Surface::Desktop, next_hook));

        #[allow(clippy::panic)]
        fn panic_fixture() {
            panic!("a panic the hook must flush before returning");
        }

        sentry::Hub::run(hub, || {
            let _ = std::panic::catch_unwind(panic_fixture);
        });
        // Discard our hook rather than an explicitly saved "previous" one:
        // `next_hook` was moved into `panic_hook` above, and dropping
        // whatever `take_hook` returns here resets to the same default
        // hook `next_hook` was under this lock.
        let _ = std::panic::take_hook();

        let calls = recording
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            *calls,
            vec![RecordedCall::Envelope, RecordedCall::Flush(SHUTDOWN_FLUSH)],
            "expected exactly one envelope then one flush with SHUTDOWN_FLUSH, got {calls:?}"
        );
    }

    /// guards: `redact_event` failing to strip a hostname, user, request,
    /// breadcrumbs, or a frame's absolute path - the safety net this
    /// function exists to be.
    #[test]
    fn before_send_strips_hostname_user_request_and_breadcrumbs() {
        let mut event = Event {
            server_name: Some("alices-mac.local".into()),
            user: Some(sentry::User {
                email: Some("alice@example.com".to_string()),
                ..Default::default()
            }),
            request: Some(sentry::protocol::Request {
                url: Some("https://example.com".parse().expect("url")),
                ..Default::default()
            }),
            ..Default::default()
        };
        event.breadcrumbs.values.push(sentry::Breadcrumb::default());
        event.debug_meta = serde_json::from_value(serde_json::json!({"images": [
            {"type": "symbolic", "name": "/Users/alice/Skill Studio.app/Contents/MacOS/skill-studio-desktop",
             "debug_file": "/Users/alice/skill-studio-desktop.dSYM",
             "image_addr": "0x1000", "image_size": 4096, "id": "d0e05a8a-3463-30ac-a860-2ca48cc10209"},
            {"type": "symbolic", "name": "/Users/alice/libPrivate.dylib",
             "image_addr": "0x2000", "image_size": 4096, "id": "88a5ff48-a9dd-3a46-971c-b38d394141f2"}
        ]})).expect("debug images");
        event.extra.insert(
            "note".to_string(),
            serde_json::Value::String("secret".to_string()),
        );
        event.threads.values.push(sentry::protocol::Thread {
            stacktrace: Some(sentry::protocol::Stacktrace {
                frames: vec![sentry::protocol::Frame {
                    abs_path: Some("/Users/someone/.cargo/registry/x/lib.rs".into()),
                    filename: Some("lib.rs".into()),
                    function: Some("skill_studio_core::ops::install".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        });

        let redacted = redact_event(event, Surface::Desktop);

        assert!(redacted.server_name.is_none());
        assert!(redacted.user.is_none());
        assert!(redacted.request.is_none());
        assert!(redacted.breadcrumbs.is_empty());
        assert!(redacted.extra.is_empty());
        let images = &redacted.debug_meta.images;
        assert_eq!(images.len(), 1);
        let image = images
            .iter()
            .find_map(|image| match image {
                sentry::protocol::DebugImage::Symbolic(image) => Some(image),
                _ => None,
            })
            .expect("the app image is present");
        assert_eq!(image.name, "skill-studio-desktop");
        assert!(image.debug_file.is_none());
        assert_eq!(image.id.to_string(), "d0e05a8a-3463-30ac-a860-2ca48cc10209");
        assert_eq!(
            redacted.tags.get("surface").map(String::as_str),
            Some("desktop")
        );
        let frame = &redacted.threads.values[0]
            .stacktrace
            .as_ref()
            .expect("stacktrace")
            .frames[0];
        assert!(frame.abs_path.is_none(), "abs_path must be stripped");
        assert_eq!(frame.filename.as_deref(), Some("lib.rs"));
        assert_eq!(
            frame.function.as_deref(),
            Some("skill_studio_core::ops::install")
        );
    }

    /// guards: the worker-time consent gate sending while off. The real
    /// transport checks `Consent::enabled` inside its send function; this
    /// keeps that predicate honest without spinning an HTTP worker.
    #[test]
    fn consent_enabled_is_the_worker_send_gate() {
        let consent = Consent::new(false);
        assert!(
            !consent.enabled(),
            "an off flag must block the worker from starting a request"
        );
        consent.set(true);
        assert!(
            consent.enabled(),
            "turning consent on must let the worker send"
        );
        let home = tempfile::tempdir().expect("home");
        std::fs::create_dir_all(home.path().join(".agents")).expect("agents");
        let leases = tempfile::tempdir().expect("leases");
        let live = Consent::with_home(true, home.path().to_path_buf());
        assert!(live.enabled(), "no saved choice keeps consent on");
        save_telemetry_enabled(home.path(), leases.path(), false).expect("save off");
        assert!(
            !live.enabled(),
            "a later saved off must flip the worker gate without set()"
        );
    }

    /// guards: removing the consent check that runs after prepare. The
    /// watch integration test alone still passes without it, because the
    /// next envelope is prepared only after the held response returns and
    /// opt-out is already saved. This case prepares while on, saves off,
    /// then polls the prepared send.
    #[test]
    fn prepared_send_is_dropped_when_consent_turns_off_before_the_socket() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_thread = Arc::clone(&hits);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        std::thread::spawn(move || {
            listener.set_nonblocking(true).expect("nonblocking");
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0_u8; 4096];
                        let _ = stream.read(&mut buf);
                        if buf.starts_with(b"POST ") {
                            hits_thread.fetch_add(1, Ordering::Relaxed);
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let home = tempfile::tempdir().expect("home");
        std::fs::create_dir_all(home.path().join(".agents")).expect("agents");
        let leases = tempfile::tempdir().expect("leases");
        let consent = Consent::with_home(true, home.path().to_path_buf());
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .expect("client");
        let url = format!("http://127.0.0.1:{port}/api/1/envelope/");
        let envelope = {
            let event = Event {
                message: Some("prepared-send".into()),
                ..Default::default()
            };
            let mut envelope = Envelope::new();
            envelope.add_item(event);
            envelope
        };
        let recorder = sentry::client_report::Recorder::default();
        // Prepare while on, then save off before the future is polled. The
        // helper builds the request body synchronously, so opt-out after it
        // returns still hits the socket consent check.
        let send = prepare_and_maybe_send(
            PreparedSend {
                consent: consent.clone(),
                client: &client,
                url: &url,
                auth: "Sentry sentry_key=public",
                envelope,
                send_recorder: recorder,
                rl: RateLimiter::new(),
            },
            || {},
        );
        save_telemetry_enabled(home.path(), leases.path(), false).expect("save off");
        assert!(
            !consent.enabled(),
            "opt-out must be visible before the prepared send is polled"
        );
        // Drive the future to completion. Assert zero POSTs rather than
        // Ready-on-first-poll, so a harmless yield before the consent check
        // does not fail the test while the server still sees nothing.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let _ = runtime.block_on(send);
        stop.store(true, Ordering::Relaxed);
        assert_eq!(
            hits.load(Ordering::Relaxed),
            0,
            "a prepared send must not POST after telemetry is saved off"
        );
    }

    /// guards: `shutdown` failing to pass `SHUTDOWN_FLUSH` down to the
    /// transport, or swallowing the transport's own report of whether the
    /// queue drained. `options.shutdown_timeout` is set far above
    /// `SHUTDOWN_FLUSH` so this test cannot pass by accident: were `shutdown`
    /// to pass `None` (falling back to `ClientInitGuard::drop`'s own
    /// `close(None)`, which reads `shutdown_timeout`) the recorded timeout
    /// would be 30s, not `SHUTDOWN_FLUSH`. Only the *first* `flush`/`shutdown`
    /// call is recorded, because `close` always calls `flush` once itself and
    /// then `ClientInitGuard`'s `Drop` calls `close(None)` again on top of
    /// that - recording the last call would see the drop's `None`, not
    /// `shutdown`'s own request.
    #[test]
    fn shutdown_asks_the_transport_to_flush_within_two_seconds() {
        #[derive(Default)]
        struct RecordingTransport {
            first_timeout: Mutex<Option<Duration>>,
        }
        impl Transport for RecordingTransport {
            fn send_envelope(&self, _envelope: Envelope) {}
            fn flush(&self, timeout: Duration) -> bool {
                let mut seen = self
                    .first_timeout
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if seen.is_none() {
                    *seen = Some(timeout);
                }
                true
            }
            fn shutdown(&self, timeout: Duration) -> bool {
                self.flush(timeout)
            }
        }

        struct FixedTransportFactory(Arc<dyn Transport>);
        impl TransportFactory for FixedTransportFactory {
            fn create_transport_with_options(
                &self,
                _options: sentry::TransportOptions,
            ) -> Arc<dyn Transport> {
                self.0.clone()
            }
        }

        let recording = Arc::new(RecordingTransport::default());
        let mut options = ClientOptions::default();
        options.dsn = "https://examplePublicKey@o0.ingest.sentry.io/0"
            .parse()
            .ok();
        options.shutdown_timeout = Duration::from_secs(30);
        options.transport = Some(Arc::new(FixedTransportFactory(recording.clone())));
        let guard = TelemetryGuard(sentry::init(options));

        let result = shutdown(guard);

        assert!(result, "the fake transport reports a completed flush");
        assert_eq!(
            *recording.first_timeout.lock().expect("recorder"),
            Some(SHUTDOWN_FLUSH),
            "shutdown did not ask the transport to flush within SHUTDOWN_FLUSH"
        );
    }

    /// guards: the compile-time DSN losing to the run-time one, an empty
    /// string (an unset repo variable's `env:` expansion) counting as
    /// present, or a malformed DSN falling back to the other source instead
    /// of disabling telemetry.
    #[test]
    fn resolve_dsn_prefers_the_build_value_and_treats_empty_as_absent() {
        const VALID: &str = "https://examplePublicKey@o0.ingest.sentry.io/0";
        let cases: &[(Option<&str>, Option<&str>, bool)] = &[
            (Some(VALID), Some("not-a-dsn"), true),
            (None, Some(VALID), true),
            (Some(""), Some(VALID), true),
            (None, Some(""), false),
            (None, None, false),
            (Some("not-a-dsn"), None, false),
            (Some("not-a-dsn"), Some(VALID), false),
        ];
        for (build, env, expect_some) in cases {
            let actual = resolve_dsn(*build, env.map(str::to_string));
            assert_eq!(
                actual.is_some(),
                *expect_some,
                "resolve_dsn({build:?}, {env:?}) should resolve to a dsn: {expect_some}"
            );
        }
    }

    /// guards: `client_options` growing a default that carries PII (a real
    /// hostname, an unbounded breadcrumb trail) or losing the release
    /// string the version passed in.
    #[test]
    fn client_options_never_carry_pii_defaults() {
        let dsn: sentry::types::Dsn = "https://examplePublicKey@o0.ingest.sentry.io/0"
            .parse()
            .expect("placeholder dsn parses");
        let options = client_options(dsn, Surface::Desktop, "9.9.9", Consent::new(false));

        assert!(!options.send_default_pii);
        assert_eq!(options.server_name.as_deref(), Some("skill-studio"));
        assert_eq!(options.max_breadcrumbs, 0);
        assert_eq!(options.release.as_deref(), Some("skill-studio@9.9.9"));
    }

    fn trace_context(transaction: &Transaction<'static>) -> TraceContext {
        let Some(Context::Trace(trace)) = transaction.contexts.get("trace") else {
            unreachable!("every transaction this module builds carries a trace context");
        };
        (**trace).clone()
    }

    #[test]
    fn an_unsampled_refresh_still_counts_reportable_failures() {
        use sentry::protocol::ItemContainer;

        let span = CommandSpan {
            sampled: false,
            ..CommandSpan::start(Trigger::Background, None)
        };
        let options = client_options(
            "https://examplePublicKey@o0.ingest.sentry.io/0"
                .parse()
                .expect("fixture DSN"),
            Surface::Desktop,
            "9.9.9",
            Consent::new(true),
        );
        let envelopes = sentry::test::with_captured_envelopes_options(
            || {
                record_command(
                    Surface::Desktop,
                    "snapshot_refresh.full",
                    span,
                    80,
                    Some(CommandFailure::TooManyOpenFiles),
                );
            },
            options,
        );
        let items: Vec<_> = envelopes.iter().flat_map(Envelope::items).collect();
        assert_eq!(items.len(), 1, "only a failure metric is sent");
        let metrics = items
            .iter()
            .find_map(|item| match item {
                EnvelopeItem::ItemContainer(ItemContainer::Metrics(metrics)) => Some(metrics),
                _ => None,
            })
            .expect("failure metrics envelope");
        assert_eq!(metrics.len(), 1, "one failure metric is sent");
        let failure = &metrics[0];
        assert_eq!(failure.name, "skill_studio.command.failures");
        assert!((failure.value - 1.0).abs() < f64::EPSILON);
        assert_eq!(
            failure.attributes["command"],
            "command.snapshot_refresh.full".into()
        );
        assert_eq!(
            failure.attributes["error_code"],
            "too_many_open_files".into()
        );
        assert_ne!(failure.trace_id, span.trace_id);
        assert!(failure.span_id.is_none());
    }

    #[test]
    fn a_headless_doctor_scan_reports_its_rounded_count_on_the_doctor_trace() {
        use sentry::protocol::ItemContainer;
        use skill_studio_core::ports::{OpContext, Runtime};

        let home = tempfile::tempdir().expect("fixture home");
        for name in ["first-skill", "second-skill"] {
            let skill = home.path().join(".agents/skills").join(name);
            std::fs::create_dir_all(&skill).expect("create fixture skill folder");
            std::fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: A fixture skill.\n---\n"),
            )
            .expect("write fixture skill");
        }
        let options = client_options(
            "https://examplePublicKey@o0.ingest.sentry.io/0"
                .parse()
                .expect("fixture DSN"),
            Surface::Cli,
            "9.9.9",
            Consent::new(true),
        );
        let envelopes = sentry::test::with_captured_envelopes_options(
            || {
                let mut ports = crate::default_ports(
                    home.path().join("leases"),
                    Arc::new(skill_studio_core::harness::HarnessCatalog::builtin()),
                );
                ports.telemetry = port(Surface::Cli, "9.9.9");
                let runtime = Runtime::new(
                    &skill_studio_core::RuntimeScope::fixture(home.path()),
                    ports,
                )
                .expect("fixture runtime");
                let ctx = OpContext::uncancellable(CorrelationId("c-doctor-scan".into()));
                skill_studio_core::ops::doctor(&runtime, &ctx, &Default::default())
                    .expect("doctor ran successfully");
            },
            options,
        );
        let items = || envelopes.iter().flat_map(Envelope::items);
        let trace = items()
            .find_map(|item| match item {
                EnvelopeItem::Transaction(tx) if tx.name.as_deref() == Some("skill.doctor") => {
                    Some(trace_context(tx))
                }
                _ => None,
            })
            .expect("doctor transaction");
        let counts: Vec<_> = items()
            .filter_map(|item| match item {
                EnvelopeItem::ItemContainer(ItemContainer::Metrics(metrics)) => Some(metrics),
                _ => None,
            })
            .flatten()
            .filter(|metric| metric.name == "skill_studio.scan.skills")
            .collect();
        assert_eq!(counts.len(), 1);
        // Two skills, sent as the start of the range 1 to 9.
        assert!((counts[0].value - 1.0).abs() < f64::EPSILON);
        assert_eq!(counts[0].trace_id, trace.trace_id);
        assert_eq!(counts[0].span_id, Some(trace.span_id));
    }

    #[test]
    fn desktop_startup_sends_rounded_skill_and_project_counts() {
        use sentry::protocol::ItemContainer;

        let options = client_options(
            "https://examplePublicKey@o0.ingest.sentry.io/0"
                .parse()
                .expect("fixture DSN"),
            Surface::Desktop,
            "9.9.9",
            Consent::new(true),
        );
        let envelopes = sentry::test::with_captured_envelopes_options(
            || record_desktop_startup(std::time::Duration::from_millis(5), 371, 5, 12),
            options,
        );
        let log = envelopes
            .iter()
            .flat_map(Envelope::items)
            .find_map(|item| match item {
                EnvelopeItem::ItemContainer(ItemContainer::Logs(logs)) => logs
                    .iter()
                    .find(|log| log.body == "Desktop inventory loaded"),
                _ => None,
            })
            .expect("startup log");
        assert_eq!(log.attributes["skills"], 200_u64.into());
        assert_eq!(log.attributes["projects"], 10_u64.into());
    }

    #[test]
    fn a_core_file_limit_failure_sends_one_issue_linked_to_the_operation_without_the_path() {
        use sentry::protocol::{EnvelopeItem, ItemContainer};

        const PRIVATE_PATH: &str = "/Users/alice/.agents/skills/private-skill/SKILL.md";
        let home = tempfile::tempdir().expect("fixture home");
        let options = client_options(
            "https://examplePublicKey@o0.ingest.sentry.io/0"
                .parse()
                .expect("fixture DSN"),
            Surface::Cli,
            "9.9.9",
            Consent::new(true),
        );
        let envelopes = sentry::test::with_captured_envelopes_options(
            || {
                let mut ports = crate::default_ports(
                    home.path().join("leases"),
                    Arc::new(skill_studio_core::harness::HarnessCatalog::builtin()),
                );
                ports.telemetry = port(Surface::Cli, "9.9.9");
                let runtime = skill_studio_core::ports::Runtime::new(
                    &skill_studio_core::RuntimeScope::fixture(home.path()),
                    ports,
                )
                .expect("fixture runtime");
                let ctx = skill_studio_core::ports::OpContext::uncancellable(CorrelationId(
                    "c-file-limit".into(),
                ));
                let error = runtime
                    .run(Operation::Listing, &ctx, || {
                        Err::<Vec<skill_studio_core::dto::EventDto>, _>(
                            skill_studio_core::error::CoreError::io(
                                PRIVATE_PATH,
                                std::io::Error::other(skill_studio_core::fsops::FsOpsError::Io {
                                    path: PRIVATE_PATH.into(),
                                    source: std::io::Error::from_raw_os_error(
                                        rustix::io::Errno::MFILE.raw_os_error(),
                                    ),
                                }),
                            ),
                        )
                    })
                    .expect_err("listing failed");
                assert_eq!(error.code, ErrorCode::Io);
                let client = Hub::current().client().expect("test client");
                assert!(client.flush(Some(SHUTDOWN_FLUSH)));
            },
            options,
        );
        let events: Vec<_> = envelopes
            .iter()
            .flat_map(Envelope::items)
            .filter_map(|item| match item {
                EnvelopeItem::Event(event) => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(events.len(), 1, "expected one issue event");
        let event = events[0];
        assert_eq!(event.tags["command"], "skill.listing");
        assert_eq!(event.tags["error_code"], "too_many_open_files");
        assert_eq!(event.tags["surface"], "cli");
        assert_eq!(event.release.as_deref(), Some("skill-studio@9.9.9"));
        assert_eq!(
            &*event.fingerprint,
            ["skill.listing", "too_many_open_files"]
        );
        let transaction = envelopes
            .iter()
            .flat_map(Envelope::items)
            .find_map(|item| match item {
                EnvelopeItem::Transaction(transaction) => Some(transaction),
                _ => None,
            })
            .expect("operation transaction");
        assert_eq!(event.contexts["trace"], transaction.contexts["trace"]);
        assert_eq!(transaction.tags["error_code"], "too_many_open_files");
        assert_eq!(
            trace_context(transaction).data["operation_error_code"],
            "io"
        );
        assert!(envelopes.iter().flat_map(Envelope::items).any(|item| {
            matches!(item, EnvelopeItem::ItemContainer(ItemContainer::Logs(logs))
                if logs.iter().any(|log| log.body == "Command failed"
                    && log.attributes["error_code"] == "too_many_open_files".into()))
        }));
        assert!(envelopes.iter().flat_map(Envelope::items).any(|item| {
            matches!(item, EnvelopeItem::ItemContainer(ItemContainer::Metrics(metrics))
                if metrics.iter().any(|metric| metric.name == "skill_studio.command.failures"
                    && metric.attributes["error_code"] == "too_many_open_files".into()))
        }));
        let listing_error = format!(
            "io: {} ({PRIVATE_PATH})",
            std::io::Error::from_raw_os_error(rustix::io::Errno::MFILE.raw_os_error()),
        );
        assert_eq!(
            CommandFailure::from_legacy(&listing_error).as_str(),
            "too_many_open_files"
        );

        for envelope in envelopes {
            let mut bytes = Vec::new();
            envelope.to_writer(&mut bytes).expect("serialize envelope");
            let serialized = String::from_utf8_lossy(&bytes);
            assert!(!serialized.contains("/Users/alice"));
            assert!(!serialized.contains("private-skill"));
        }
    }

    #[test]
    fn a_validation_refusal_sends_a_trace_without_an_issue_event() {
        let envelopes = sentry::test::with_captured_envelopes(|| {
            record_command(
                Surface::Desktop,
                "skill_listing",
                CommandSpan::start(Trigger::User, None),
                10,
                Some(CommandFailure::Core(
                    skill_studio_core::error::ErrorCode::InvalidRequest,
                )),
            );
        });
        assert!(envelopes.iter().all(|envelope| envelope.event().is_none()));
        let transaction = transaction_from(&envelopes[0]);
        assert_eq!(transaction.tags["outcome"], "error");
        assert_eq!(
            trace_context(&transaction).status,
            Some(SpanStatus::InvalidArgument)
        );
    }

    /// Flow: the webview invokes a command that runs a core op. Expectation:
    /// the webview trace id is the command root's trace id and the op
    /// transaction's trace id, the root's parent is the webview span, and
    /// the op's parent is the root. Catches: an op or a root that starts
    /// its own trace, which splits one click into unrelated traces.
    #[test]
    fn a_failed_webview_command_owns_one_issue_on_the_operation_trace() {
        let webview =
            TraceParent::from_sentry_trace("4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-1")
                .expect("well-formed header");
        let span = CommandSpan::start(Trigger::User, Some(webview));
        let envelopes = sentry::test::with_captured_envelopes(|| {
            let mut operation = three_step_record("scan");
            operation.outcome = OpOutcome::Err {
                code: ErrorCode::Io,
                io_cause: None,
            };
            span.enter(|| telemetry().record(operation));
            record_command(
                Surface::Desktop,
                "install_skill",
                span,
                80,
                Some(CommandFailure::Core(ErrorCode::Io)),
            );
        });
        let mut transactions = envelopes
            .iter()
            .flat_map(Envelope::items)
            .filter_map(|item| {
                if let EnvelopeItem::Transaction(transaction) = item {
                    Some(transaction.as_ref())
                } else {
                    None
                }
            });
        let op = transactions.next().expect("operation transaction");
        let root = transactions.next().expect("command transaction");
        assert!(transactions.next().is_none());
        assert_eq!(op.name.as_deref(), Some("skill.scan"));
        assert_eq!(root.name.as_deref(), Some("command.install_skill"));

        let mut issues = envelopes
            .iter()
            .flat_map(Envelope::items)
            .filter_map(|item| {
                if let EnvelopeItem::Event(event) = item {
                    Some(event.as_ref())
                } else {
                    None
                }
            });
        let issue = issues.next().expect("command issue event");
        assert!(issues.next().is_none(), "one issue for the whole command");
        assert_eq!(issue.tags["command"], "command.install_skill");
        assert_eq!(issue.contexts["trace"], root.contexts["trace"]);

        let op_trace = trace_context(op);
        let root_trace = trace_context(root);
        assert_eq!(root_trace.trace_id, webview.trace_id);
        assert_eq!(op_trace.trace_id, webview.trace_id);
        assert_eq!(root_trace.parent_span_id, Some(webview.span_id));
        assert_eq!(root_trace.span_id, span.span_id);
        assert_eq!(op_trace.parent_span_id, Some(root_trace.span_id));
        assert!(
            op.spans
                .iter()
                .all(|step| step.trace_id == webview.trace_id),
            "every step span stays in the same trace"
        );
    }

    /// Flow: a background refresh step whose trace id falls outside the
    /// sample. Expectation: neither the root nor the ops under it are sent.
    /// Catches: a sampler applied to the root only, which leaves orphan op
    /// transactions with a parent that never arrives.
    #[test]
    fn an_unsampled_root_sends_neither_itself_nor_its_ops() {
        let span = CommandSpan {
            sampled: false,
            ..CommandSpan::start(Trigger::Background, None)
        };
        let envelopes = capture_trace_envelopes(|| {
            span.enter(|| telemetry().record(three_step_record("scan")));
            record_command(Surface::Desktop, "snapshot_refresh.full", span, 80, None);
        });
        assert!(envelopes.is_empty(), "got {} envelopes", envelopes.len());
    }

    /// Flow: the CLI or MCP server runs an op with no command root.
    /// Expectation: the op is still sent, as the root of a new trace.
    /// Catches: a span check that drops every op outside the desktop.
    #[test]
    fn an_op_outside_any_command_span_starts_its_own_trace() {
        let envelopes = capture_trace_envelopes(|| {
            telemetry().record(three_step_record("scan"));
        });
        assert_eq!(envelopes.len(), 1);
        assert_eq!(
            trace_context(&transaction_from(&envelopes[0])).parent_span_id,
            None
        );
    }
}
