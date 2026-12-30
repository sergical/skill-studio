//! The only path webview telemetry has to Sentry. The webview's Sentry JS
//! SDK hands its envelope items to a Tauri command, and that command calls
//! [`WebviewTelemetry::send`]. Raw envelopes skip `before_send`, so every
//! item is rebuilt here from an allowlist of fields before it is sent: no
//! message text, URL, path, breadcrumb, user, or free-text span description
//! survives.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};

use sentry::{ClientOptions, Envelope, TransportFactory};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{resolve_dsn, Consent, ConsentTransportFactory, SHUTDOWN_FLUSH};

/// Run-time fallback for the compile-time webview DSN.
const WEBVIEW_DSN_ENV_VAR: &str = "SKILL_STUDIO_SENTRY_WEBVIEW_DSN";

/// Error events [`WebviewTelemetry::send`] forwards per process. A render
/// loop that throws on every frame must not turn into a flood.
pub const WEBVIEW_ERROR_CAP: u32 = 20;

const MAX_ITEM_BYTES: usize = 1 << 20;
const MAX_ITEMS_PER_ENVELOPE: usize = 8;
const MAX_EXCEPTIONS: usize = 5;
const MAX_FRAMES: usize = 100;
const MAX_SPANS: usize = 1000;
const MAX_COMPONENT_STACK_LINES: usize = 50;

/// What the desktop build wrote to [`WebviewBundle::FILE`]: the Sentry SDK
/// version it bundled, and the function, class, and method names its
/// JavaScript declares. A frame function, error class, or React component
/// name in a webview report is sent only when it is exactly one of these
/// names, so a skill, user, or path name cannot reach Sentry in those fields.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebviewBundle {
    sdk_version: Option<Box<str>>,
    code_names: HashSet<Box<str>>,
    #[serde(default)]
    debug_ids: HashMap<Box<str>, Box<str>>,
}

impl WebviewBundle {
    /// The file name, at the root of the built frontend.
    pub const FILE: &'static str = "webview-bundle.json";

    /// An unreadable file gives an empty bundle, which drops every name.
    pub fn from_json(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    fn has(&self, name: &str) -> bool {
        self.code_names.contains(name)
    }

    /// `name`, or the method part of a dotted V8 name such as
    /// `Object.render` when only that part is declared.
    fn code_name<'a>(&self, name: &'a str) -> Option<&'a str> {
        if self.has(name) {
            return Some(name);
        }
        let (_, method) = name.rsplit_once('.')?;
        self.has(method).then_some(method)
    }
}

type BundleLoader = Box<dyn FnOnce() -> WebviewBundle + Send>;

/// One envelope item as the webview transport sends it.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct WebviewItem {
    /// The envelope item type: `event`, `transaction`, or `span`. Any other
    /// type is dropped.
    #[serde(rename = "type")]
    pub kind: String,
    /// The item body exactly as the JS SDK built it.
    pub payload: Value,
}

/// Bounds the serialized request before allocating JSON payload trees.
/// Item bodies remain borrowed until their individual byte limits pass.
pub fn parse_webview_items(raw: &str) -> Option<Vec<WebviewItem>> {
    if raw.len() > MAX_ITEM_BYTES * MAX_ITEMS_PER_ENVELOPE {
        return None;
    }
    struct Items<'a>(Vec<&'a serde_json::value::RawValue>);
    impl<'de> serde::Deserialize<'de> for Items<'de> {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = Items<'de>;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("at most eight webview items")
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> Result<Self::Value, A::Error> {
                    let mut items = Vec::new();
                    while items.len() < MAX_ITEMS_PER_ENVELOPE {
                        let Some(item) = seq.next_element::<&serde_json::value::RawValue>()? else {
                            return Ok(Items(items));
                        };
                        if item.get().len() > MAX_ITEM_BYTES {
                            return Err(serde::de::Error::custom("webview item too large"));
                        }
                        items.push(item);
                    }
                    if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                        return Err(serde::de::Error::custom("too many webview items"));
                    }
                    Ok(Items(items))
                }
            }
            deserializer.deserialize_seq(Visitor)
        }
    }
    let items: Items<'_> = serde_json::from_str(raw).ok()?;
    items
        .0
        .into_iter()
        .map(|item| serde_json::from_str(item.get()).ok())
        .collect()
}

/// A Sentry client for the webview project, gated by the same [`Consent`]
/// as the Rust client.
pub struct WebviewTelemetry {
    client: Arc<sentry::Client>,
    consent: Consent,
    errors_sent: AtomicU32,
    bundle: LazyLock<WebviewBundle, BundleLoader>,
}

impl WebviewTelemetry {
    /// Builds the client when a webview DSN is available (compile-time
    /// `SKILL_STUDIO_SENTRY_WEBVIEW_DSN` wins, then the same variable at run
    /// time). Returns `None` when there is no valid DSN. `bundle` runs
    /// once, on the first send, so reading the bundle never delays launch.
    pub fn init(
        app_version: &str,
        consent: Consent,
        bundle: impl FnOnce() -> WebviewBundle + Send + 'static,
    ) -> Option<Self> {
        let dsn = resolve_dsn(
            option_env!("SKILL_STUDIO_SENTRY_WEBVIEW_DSN"),
            std::env::var(WEBVIEW_DSN_ENV_VAR).ok(),
        )?;
        let transport = Arc::new(ConsentTransportFactory {
            consent: consent.clone(),
        });
        Some(Self::with_transport(
            dsn,
            app_version,
            consent,
            transport,
            Box::new(bundle),
        ))
    }

    fn with_transport(
        dsn: sentry::types::Dsn,
        app_version: &str,
        consent: Consent,
        transport: Arc<dyn TransportFactory>,
        bundle: BundleLoader,
    ) -> Self {
        let mut options = ClientOptions::default();
        options.dsn = Some(dsn);
        options.release = Some(super::release(app_version).into());
        options.environment = Some(super::SentryTelemetry::environment().into());
        options.send_default_pii = false;
        options.max_breadcrumbs = 0;
        options.default_integrations = false;
        options.shutdown_timeout = SHUTDOWN_FLUSH;
        options.transport = Some(transport);
        Self {
            client: Arc::new(sentry::Client::with_options(options)),
            consent,
            errors_sent: AtomicU32::new(0),
            bundle: LazyLock::new(bundle),
        }
    }

    /// Scrubs `items` and sends the ones that survive as one envelope.
    /// Sends nothing while consent is off. Returns how many items it sent.
    pub fn send_json(&self, raw: &str) -> usize {
        if !self.consent.enabled() {
            return 0;
        }
        parse_webview_items(raw).map_or(0, |items| self.send(items))
    }

    fn send(&self, items: Vec<WebviewItem>) -> usize {
        if !self.consent.enabled() {
            return 0;
        }
        let options = self.client.options();
        let stamp = Stamp {
            release: options.release.as_deref(),
            environment: options.environment.as_deref(),
            bundle: &self.bundle,
        };
        let mut body = Vec::new();
        let mut trace_id = None;
        let mut sent = 0;
        for item in items.into_iter().take(MAX_ITEMS_PER_ENVELOPE) {
            let Some(payload) = scrub_item(&item.kind, &item.payload, &stamp) else {
                continue;
            };
            let Ok(bytes) = serde_json::to_vec(&payload) else {
                continue;
            };
            if bytes.len() > MAX_ITEM_BYTES {
                continue;
            }
            if item.kind == "event"
                && self.errors_sent.fetch_add(1, Ordering::Relaxed) >= WEBVIEW_ERROR_CAP
            {
                continue;
            }
            trace_id = trace_id.or_else(|| item_trace_id(&payload));
            let mut header = serde_json::json!({ "type": item.kind, "length": bytes.len() });
            if payload.get("version") == Some(&Value::from(2)) {
                header["item_count"] = Value::from(payload["items"].as_array().map_or(0, Vec::len));
                header["content_type"] = match item.kind.as_str() {
                    "log" => "application/vnd.sentry.items.log+json",
                    "trace_metric" => "application/vnd.sentry.items.trace-metric+json",
                    _ => "application/vnd.sentry.items.span.v2+json",
                }
                .into();
            }
            body.extend_from_slice(header.to_string().as_bytes());
            body.push(b'\n');
            body.extend_from_slice(&bytes);
            body.push(b'\n');
            sent += 1;
        }
        if sent == 0 {
            return 0;
        }
        let mut envelope_header = Map::new();
        if let (Some(trace_id), Some(dsn)) = (trace_id, options.dsn.as_ref()) {
            let mut trace = Map::new();
            trace.insert("trace_id".into(), Value::String(trace_id));
            trace.insert("public_key".into(), dsn.public_key().into());
            trace.insert("sampled".into(), "true".into());
            if let Some(release) = stamp.release {
                trace.insert("release".into(), release.into());
            }
            if let Some(environment) = stamp.environment {
                trace.insert("environment".into(), environment.into());
            }
            envelope_header.insert("trace".into(), Value::Object(trace));
        }
        let mut bytes = Value::Object(envelope_header).to_string().into_bytes();
        bytes.push(b'\n');
        bytes.extend_from_slice(&body);
        if let Ok(envelope) = Envelope::from_bytes_raw(bytes) {
            self.client.send_envelope(envelope);
        }
        sent
    }

    /// Flushes queued envelopes for at most [`SHUTDOWN_FLUSH`] and closes
    /// the client.
    pub fn shutdown(&self) -> bool {
        self.client.close(Some(SHUTDOWN_FLUSH))
    }
}

struct Stamp<'a> {
    release: Option<&'a str>,
    environment: Option<&'a str>,
    bundle: &'a WebviewBundle,
}

fn item_trace_id(payload: &Value) -> Option<String> {
    payload
        .pointer("/items/0/trace_id")
        .or_else(|| payload.pointer("/contexts/trace/trace_id"))
        .or_else(|| payload.get("trace_id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn scrub_item(kind: &str, payload: &Value, stamp: &Stamp<'_>) -> Option<Value> {
    match kind {
        "event" => scrub_event(payload, stamp),
        "transaction" => scrub_transaction(payload, stamp),
        "span" => scrub_span_container(payload, stamp),
        "log" | "trace_metric" => scrub_screen_activity(kind, payload, stamp),
        _ => None,
    }
}

// Only the two fixed records emitted by recordScreenOpen can cross IPC.
// Rebuild the whole item: arbitrary SDK or caller attributes never cross it.
fn scrub_screen_activity(kind: &str, payload: &Value, stamp: &Stamp<'_>) -> Option<Value> {
    let mut items = Vec::new();
    for item in payload.get("items")?.as_array()?.iter().take(MAX_SPANS) {
        let mut out = match kind {
            "log" if item["body"] == "Screen opened" => {
                serde_json::json!({"level":"info","body":"Screen opened"})
            }
            "trace_metric" if item["name"] == "skill_studio.view.opened" => {
                serde_json::json!({"name":"skill_studio.view.opened","type":"counter","value":1})
            }
            _ => continue,
        };
        out["timestamp"] = number(item.get("timestamp"))?;
        out["trace_id"] = hex_id(item.get("trace_id"), 32)?;
        out["attributes"] = serde_json::json!({
            "screen":{"type":"string","value":view_name(item.pointer("/attributes/screen/value"))},
            "surface":{"type":"string","value":"webview"},
            "sentry.release":{"type":"string","value":stamp.release?},
            "sentry.environment":{"type":"string","value":stamp.environment?}
        });
        items.push(out);
    }
    (!items.is_empty()).then(|| serde_json::json!({"version":2,"ingest_settings":{"infer_ip":"never","infer_user_agent":"never"},"items":items}))
}

fn scrub_span_container(payload: &Value, stamp: &Stamp<'_>) -> Option<Value> {
    if payload.get("version").and_then(Value::as_u64) != Some(2) {
        return scrub_span(payload);
    }
    let items: Vec<Value> = payload
        .get("items")?
        .as_array()?
        .iter()
        .take(MAX_SPANS)
        .filter_map(|span| scrub_streamed_span(span, stamp))
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(serde_json::json!({"version": 2, "ingest_settings": {
        "infer_ip": "never", "infer_user_agent": "never"
    }, "items": items}))
}

fn scrub_streamed_span(span: &Value, stamp: &Stamp<'_>) -> Option<Value> {
    let mut out = Map::new();
    out.insert("trace_id".into(), hex_id(span.get("trace_id"), 32)?);
    out.insert("span_id".into(), hex_id(span.get("span_id"), 16)?);
    put(
        &mut out,
        "parent_span_id",
        hex_id(span.get("parent_span_id"), 16),
    );
    out.insert(
        "start_timestamp".into(),
        number(span.get("start_timestamp"))?,
    );
    out.insert("end_timestamp".into(), number(span.get("end_timestamp"))?);
    put(&mut out, "is_segment", boolean(span.get("is_segment")));
    let attrs = span.get("attributes")?.as_object()?;
    let untyped: Map<String, Value> = attrs
        .iter()
        .filter_map(|(key, value)| value.get("value").map(|v| (key.clone(), v.clone())))
        .collect();
    let op = untyped.get("sentry.op").and_then(Value::as_str);
    let name = if op == Some("ipc") {
        Some(command_name(span.get("name")).unwrap_or_else(|| "ipc.unknown".into()))
    } else {
        Some(view_name(span.get("name")))
    };
    put(&mut out, "name", name);
    let data = scrub_span_data(Some(&Value::Object(untyped)));
    let mut attributes: Map<String, Value> = data
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| {
            let kind = if v.is_string() {
                "string"
            } else if v.is_boolean() {
                "boolean"
            } else if v.is_u64() || v.is_i64() {
                "integer"
            } else {
                "double"
            };
            (k, serde_json::json!({"type": kind, "value": v}))
        })
        .collect();
    for (key, value) in [
        ("sentry.release", stamp.release),
        ("sentry.environment", stamp.environment),
        ("surface", Some("webview")),
    ] {
        if let Some(value) = value {
            attributes.insert(
                key.into(),
                serde_json::json!({"type":"string","value":value}),
            );
        }
    }
    out.insert("attributes".into(), Value::Object(attributes));
    put(
        &mut out,
        "status",
        allowed(span.get("status"), &["ok", "error"]),
    );
    Some(Value::Object(out))
}

fn allowed(value: Option<&Value>, names: &[&str]) -> Option<Value> {
    let raw = value?.as_str()?;
    names.contains(&raw).then(|| raw.into())
}

fn span_op(value: Option<&Value>) -> Option<Value> {
    allowed(
        value,
        &[
            "ipc",
            "navigation",
            "pageload",
            "ui.long_task",
            "ui.long_animation_frame",
            "ui.interaction.click",
            "ui.interaction.press",
            "ui.interaction.drag",
            "ui.interaction.hover",
            "ui.webvital.lcp",
            "ui.webvital.cls",
        ],
    )
}
fn span_origin(value: Option<&Value>) -> Option<Value> {
    allowed(
        value,
        &[
            "manual",
            "auto.navigation.browser",
            "auto.pageload.browser",
            "auto.ui.browser.inp",
            "auto.ui.browser.lcp",
            "auto.ui.browser.cls",
            "auto.ui.browser.metrics",
        ],
    )
}
fn span_status(value: Option<&Value>) -> Option<Value> {
    allowed(
        value,
        &[
            "ok",
            "error",
            "cancelled",
            "unknown_error",
            "invalid_argument",
            "deadline_exceeded",
            "not_found",
            "permission_denied",
            "internal_error",
            "unavailable",
        ],
    )
}

fn command_name(value: Option<&Value>) -> Option<Value> {
    allowed(value, COMMAND_NAMES)
}

const COMMAND_NAMES: &[&str] = &[
    "add_skill",
    "app_version",
    "apply_skill_frontmatter_repair",
    "cancel_add_skill_operation",
    "cancel_update_all",
    "check_for_update",
    "check_skill_updates_now",
    "confirm_add_skill_trust",
    "data_folder_status",
    "detect_harnesses",
    "discard_skill_copy",
    "fix_skill",
    "fork_skill",
    "get_add_method_defaults",
    "get_add_skill_operation",
    "get_background_status",
    "get_discovery_sources",
    "get_editor_choices",
    "get_harnesses_choice",
    "get_install_counts",
    "get_installed_skills",
    "get_popular_skills",
    "get_skill_details",
    "get_skill_snapshot",
    "get_telemetry_enabled",
    "get_tracked_projects",
    "get_update_status",
    "get_webview_telemetry",
    "import_tracked_projects",
    "install_update",
    "list_github_skills",
    "list_project_folders",
    "list_skill_events",
    "make_skill_independent_copy",
    "materialize_harness_root",
    "materialize_harness_root_then_disable",
    "open_conflict_paths",
    "open_skill_path",
    "park_check",
    "park_skill",
    "park_skills",
    "preview_skill_frontmatter_repair",
    "pull_fork_upstream",
    "read_installed_skill_md",
    "register_skill_projects",
    "remove_skill",
    "remove_skill_project",
    "remove_skills",
    "repair_skill_link",
    "request_skill_rescan",
    "rescan_skills_now",
    "restore_moved_deployment",
    "restore_skill_event",
    "save_harnesses_choice",
    "save_usage_notice_shown",
    "scan_skills",
    "search_skills",
    "send_webview_envelope",
    "set_discovery_source",
    "set_harness_enabled",
    "set_plugin_enabled",
    "set_preferred_editor",
    "set_skills_invocation",
    "set_telemetry_enabled",
    "skill_local_edits",
    "split_skill",
    "split_skill_targets",
    "start_add_skill_operation",
    "start_add_skills_operation",
    "turn_off_check",
    "turn_off_for_agent",
    "unfork_skill",
    "uninstall_plugin",
    "unlist_parked_dotagents",
    "unpark_skill",
    "unpark_skills",
    "unregister_skill_project",
    "update_all_skills",
    "update_plugin",
    "update_skill",
    "usage_notice_due",
    "write_installed_skill_md_if_unchanged",
];

fn hex_id(value: Option<&Value>, len: usize) -> Option<Value> {
    let raw = value?.as_str()?;
    (raw.len() == len && raw.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| Value::String(raw.to_ascii_lowercase()))
}

fn number(value: Option<&Value>) -> Option<Value> {
    value.filter(|value| value.is_number()).cloned()
}

fn boolean(value: Option<&Value>) -> Option<Value> {
    value.filter(|value| value.is_boolean()).cloned()
}

/// The only SDK the webview loads; its version comes from [`WebviewBundle`].
const SDK_NAME: &str = "sentry.javascript.react";

/// The built-in JavaScript error classes. An app class such as
/// `ForkPullError` passes when the bundle declares it.
const ERROR_TYPES: &[&str] = &[
    "Error",
    "TypeError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "EvalError",
    "URIError",
    "AggregateError",
    "InternalError",
    "DOMException",
    "UnhandledRejection",
];

/// The mechanism types SDK 11's browser, core, and React packages set.
const MECHANISM_TYPES: &[&str] = &[
    "generic",
    "chained",
    "onerror",
    "onunhandledrejection",
    "instrument",
    "auto.browser.global_handlers.onerror",
    "auto.browser.global_handlers.onunhandledrejection",
    "auto.browser.browserapierrors.setTimeout",
    "auto.browser.browserapierrors.setInterval",
    "auto.browser.browserapierrors.requestAnimationFrame",
    "auto.browser.browserapierrors.addEventListener",
    "auto.browser.browserapierrors.handleEvent",
    "auto.browser.browserapierrors.xhr.onload",
    "auto.browser.browserapierrors.xhr.onerror",
    "auto.browser.browserapierrors.xhr.onprogress",
    "auto.browser.browserapierrors.xhr.onreadystatechange",
    "auto.core.linked_errors",
    "auto.function.react.error_boundary",
    "auto.function.react.error_handler",
];

/// Keeps only `view.<name>`, the names the webview gives its screens.
fn view_name(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_str)
        .filter(|raw| {
            matches!(
                *raw,
                "view.home"
                    | "view.skills"
                    | "view.plugins"
                    | "view.activity"
                    | "view.learn"
                    | "view.settings"
                    | "view.skill"
                    | "view.unknown"
            )
        })
        .map_or_else(|| "view.unknown".into(), |raw| raw.to_string().into())
}

fn put(out: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        out.insert(key.to_string(), value);
    }
}

fn stamp_common(out: &mut Map<String, Value>, stamp: &Stamp<'_>) {
    out.insert("platform".into(), "javascript".into());
    out.insert("dist".into(), std::env::consts::ARCH.into());
    put(out, "release", stamp.release.map(Into::into));
    put(out, "environment", stamp.environment.map(Into::into));
    let mut tags = Map::new();
    tags.insert("surface".into(), "desktop".into());
    tags.insert("source".into(), "webview".into());
    out.insert("tags".into(), Value::Object(tags));
    let mut sdk = Map::new();
    sdk.insert("name".into(), SDK_NAME.into());
    put(
        &mut sdk,
        "version",
        stamp.bundle.sdk_version.as_deref().map(Into::into),
    );
    out.insert("sdk".into(), Value::Object(sdk));
}

fn event_id(payload: &Value) -> Value {
    hex_id(payload.get("event_id"), 32)
        .unwrap_or_else(|| sentry::types::random_uuid().simple().to_string().into())
}

/// An error event keeps its exception types, mechanism, stack frames
/// (function name, file basename, line, column), trace context, and the
/// React component names. It loses the exception message, `message`,
/// breadcrumbs, request, user, extra, tags, and every other field. An event
/// with no exception (a `captureMessage`) is dropped.
fn scrub_event(payload: &Value, stamp: &Stamp<'_>) -> Option<Value> {
    let exceptions: Vec<Value> = payload
        .pointer("/exception/values")?
        .as_array()?
        .iter()
        .rev()
        .take(MAX_EXCEPTIONS)
        .rev()
        .map(|exception| scrub_exception(exception, stamp.bundle))
        .collect();
    if exceptions.is_empty() {
        return None;
    }
    let mut out = Map::new();
    out.insert("event_id".into(), event_id(payload));
    put(&mut out, "timestamp", number(payload.get("timestamp")));
    let level = payload
        .get("level")
        .and_then(Value::as_str)
        .filter(|level| matches!(*level, "fatal" | "error" | "warning"))
        .unwrap_or("error");
    out.insert("level".into(), level.into());
    let mut mapped_files = BTreeSet::new();
    for frame in exceptions
        .iter()
        .filter_map(|exception| exception.pointer("/stacktrace/frames")?.as_array())
        .flatten()
    {
        if let Some(file) = frame.get("abs_path").and_then(Value::as_str) {
            mapped_files.insert(file);
        }
    }
    let images: Vec<Value> = mapped_files
        .into_iter()
        .filter_map(|file| {
            let id = stamp
                .bundle
                .debug_ids
                .get(file.strip_prefix("app:///assets/")?)?;
            Some(serde_json::json!({ "type": "sourcemap", "code_file": file, "debug_id": id }))
        })
        .collect();
    if !images.is_empty() {
        out.insert("debug_meta".into(), serde_json::json!({ "images": images }));
    }
    out.insert(
        "exception".into(),
        serde_json::json!({ "values": exceptions }),
    );
    if payload.get("transaction").is_some() {
        out.insert("transaction".into(), view_name(payload.get("transaction")));
    }
    let mut contexts = Map::new();
    put(
        &mut contexts,
        "trace",
        scrub_trace_context(payload.pointer("/contexts/trace"), false),
    );
    put(
        &mut contexts,
        "react",
        scrub_react_context(
            payload.pointer("/contexts/react/componentStack"),
            stamp.bundle,
        ),
    );
    out.insert("contexts".into(), Value::Object(contexts));
    stamp_common(&mut out, stamp);
    Some(Value::Object(out))
}

fn scrub_exception(exception: &Value, bundle: &WebviewBundle) -> Value {
    let mut out = Map::new();
    out.insert(
        "type".into(),
        exception
            .get("type")
            .and_then(Value::as_str)
            .filter(|name| ERROR_TYPES.contains(name) || bundle.has(name))
            .unwrap_or("Error")
            .into(),
    );
    if let Some(mechanism) = exception.get("mechanism") {
        let mut mechanism_out = Map::new();
        mechanism_out.insert(
            "type".into(),
            allowed(mechanism.get("type"), MECHANISM_TYPES).unwrap_or_else(|| "generic".into()),
        );
        put(
            &mut mechanism_out,
            "handled",
            boolean(mechanism.get("handled")),
        );
        out.insert("mechanism".into(), Value::Object(mechanism_out));
    }
    if let Some(frames) = exception
        .pointer("/stacktrace/frames")
        .and_then(Value::as_array)
    {
        let frames: Vec<Value> = frames
            .iter()
            .rev()
            .take(MAX_FRAMES)
            .rev()
            .map(|frame| scrub_frame(frame, bundle))
            .collect();
        out.insert("stacktrace".into(), serde_json::json!({ "frames": frames }));
    }
    Value::Object(out)
}

fn scrub_frame(frame: &Value, bundle: &WebviewBundle) -> Value {
    let mut out = Map::new();
    put(
        &mut out,
        "function",
        frame
            .get("function")
            .and_then(Value::as_str)
            .and_then(|name| bundle.code_name(name))
            .map(Into::into),
    );
    let file = frame
        .get("abs_path")
        .or_else(|| frame.get("filename"))
        .and_then(Value::as_str)
        .and_then(|raw| app_file(raw, bundle));
    if let Some(file) = file {
        out.insert("filename".into(), file.clone().into());
        out.insert("abs_path".into(), file.into());
    }
    put(&mut out, "lineno", number(frame.get("lineno")));
    put(&mut out, "colno", number(frame.get("colno")));
    put(&mut out, "in_app", boolean(frame.get("in_app")));
    Value::Object(out)
}

/// Uses build-owned filenames for debug ID matching and a fixed name for builds without source maps.
fn app_file(raw: &str, bundle: &WebviewBundle) -> Option<String> {
    let path = raw.split(['?', '#']).next()?;
    let base = path
        .strip_prefix("tauri://localhost/assets/")
        .or_else(|| path.strip_prefix("http://tauri.localhost/assets/"))
        .or_else(|| path.strip_prefix("app:///assets/"))?;
    if bundle.debug_ids.contains_key(base) {
        return Some(format!("app:///assets/{base}"));
    }
    let hash = base.strip_prefix("index-")?.strip_suffix(".js")?;
    if hash.is_empty()
        || hash.len() > 16
        || !hash
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some("app:///assets/index.js".into())
}

/// Rebuilds React's component stack from component names only. Each line
/// of React's own stack, in V8 form (`at SkillRow (tauri://localhost/assets/x.js:1:2)`)
/// or Safari form (`SkillRow@tauri://localhost/assets/x.js:1:2`), becomes
/// `at SkillRow`.
fn scrub_react_context(component_stack: Option<&Value>, bundle: &WebviewBundle) -> Option<Value> {
    let raw = component_stack?.as_str()?;
    let names: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            line.strip_prefix("at ")
                .unwrap_or(line)
                .split([' ', '(', '@'])
                .next()
        })
        .filter(|name| bundle.has(name))
        .take(MAX_COMPONENT_STACK_LINES)
        .collect();
    if names.is_empty() {
        return None;
    }
    let stack: String = names.iter().flat_map(|name| ["\n    at ", name]).collect();
    Some(serde_json::json!({ "componentStack": stack }))
}

fn scrub_trace_context(trace: Option<&Value>, with_data: bool) -> Option<Value> {
    let trace = trace?;
    let mut out = Map::new();
    out.insert("trace_id".into(), hex_id(trace.get("trace_id"), 32)?);
    out.insert("span_id".into(), hex_id(trace.get("span_id"), 16)?);
    put(
        &mut out,
        "parent_span_id",
        hex_id(trace.get("parent_span_id"), 16),
    );
    put(&mut out, "op", span_op(trace.get("op")));
    put(&mut out, "status", span_status(trace.get("status")));
    put(&mut out, "origin", span_origin(trace.get("origin")));
    if with_data {
        put(&mut out, "data", scrub_span_data(trace.get("data")));
    }
    Some(Value::Object(out))
}

/// A transaction keeps its ids, timing, op, status, Web Vitals
/// measurements, and spans. Its name must be a `view.<name>` screen name.
fn scrub_transaction(payload: &Value, stamp: &Stamp<'_>) -> Option<Value> {
    let mut out = Map::new();
    out.insert("event_id".into(), event_id(payload));
    out.insert("type".into(), "transaction".into());
    out.insert(
        "start_timestamp".into(),
        number(payload.get("start_timestamp"))?,
    );
    out.insert("timestamp".into(), number(payload.get("timestamp"))?);
    out.insert("transaction".into(), view_name(payload.get("transaction")));
    out.insert(
        "transaction_info".into(),
        serde_json::json!({ "source": "custom" }),
    );
    let mut contexts = Map::new();
    contexts.insert(
        "trace".into(),
        scrub_trace_context(payload.pointer("/contexts/trace"), true)?,
    );
    out.insert("contexts".into(), Value::Object(contexts));
    let spans: Vec<Value> = payload
        .get("spans")
        .and_then(Value::as_array)
        .map(|spans| {
            spans
                .iter()
                .take(MAX_SPANS)
                .filter_map(scrub_span)
                .collect()
        })
        .unwrap_or_default();
    out.insert("spans".into(), Value::Array(spans));
    put(
        &mut out,
        "measurements",
        scrub_measurements(payload.get("measurements")),
    );
    stamp_common(&mut out, stamp);
    Some(Value::Object(out))
}

/// A span keeps its ids, timing, op, status, and origin. Its description
/// is kept only for an `ipc` span, where it is the Tauri command name.
fn scrub_span(span: &Value) -> Option<Value> {
    let mut out = Map::new();
    out.insert("span_id".into(), hex_id(span.get("span_id"), 16)?);
    out.insert("trace_id".into(), hex_id(span.get("trace_id"), 32)?);
    put(
        &mut out,
        "parent_span_id",
        hex_id(span.get("parent_span_id"), 16),
    );
    put(&mut out, "segment_id", hex_id(span.get("segment_id"), 16));
    out.insert(
        "start_timestamp".into(),
        number(span.get("start_timestamp"))?,
    );
    put(&mut out, "timestamp", number(span.get("timestamp")));
    put(
        &mut out,
        "exclusive_time",
        number(span.get("exclusive_time")),
    );
    put(&mut out, "is_segment", boolean(span.get("is_segment")));
    let op = span_op(span.get("op"));
    if op.as_ref().and_then(Value::as_str) == Some("ipc") {
        put(
            &mut out,
            "description",
            command_name(span.get("description")),
        );
    }
    put(&mut out, "op", op);
    put(&mut out, "status", span_status(span.get("status")));
    put(&mut out, "origin", span_origin(span.get("origin")));
    put(&mut out, "data", scrub_span_data(span.get("data")));
    put(
        &mut out,
        "measurements",
        scrub_measurements(span.get("measurements")),
    );
    Some(Value::Object(out))
}

/// Keeps fixed SDK attributes and validates each value for its field.
fn scrub_span_data(data: Option<&Value>) -> Option<Value> {
    let data = data?.as_object()?;
    let mut out = Map::new();
    for (key, value) in data {
        let kept = match key.as_str() {
            "transaction" | "sentry.transaction" | "sentry.segment.name" => {
                Some(view_name(Some(value)))
            }
            "sentry.op" => span_op(Some(value)),
            "sentry.origin" => span_origin(Some(value)),
            "sentry.source" => allowed(Some(value), &["custom", "component", "route", "task"]),
            "sentry.exclusive_time"
            | "sentry.sample_rate"
            | "browser.web_vital.inp.value"
            | "browser.web_vital.lcp.value"
            | "browser.web_vital.cls.value"
            | "browser.web_vital.fcp.value"
            | "browser.web_vital.ttfb.value" => number(Some(value)),
            "sentry.segment.id" => hex_id(Some(value), 16),
            _ => None,
        };
        put(&mut out, key, kept);
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn scrub_measurements(measurements: Option<&Value>) -> Option<Value> {
    let measurements = measurements?.as_object()?;
    let mut out = Map::new();
    for (name, measurement) in measurements {
        if !matches!(
            name.as_str(),
            "lcp" | "fcp" | "fp" | "cls" | "inp" | "ttfb" | "fid"
        ) {
            continue;
        }
        let Some(value) = number(measurement.get("value")) else {
            continue;
        };
        let mut kept = Map::new();
        kept.insert("value".into(), value);
        put(
            &mut kept,
            "unit",
            allowed(measurement.get("unit"), &["millisecond", "second", "none"]),
        );
        out.insert(name.clone(), Value::Object(kept));
    }
    (!out.is_empty()).then_some(Value::Object(out))
}
