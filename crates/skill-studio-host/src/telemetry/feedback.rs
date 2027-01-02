//! One feedback report, sent as a Sentry User Feedback envelope.
//!
//! sentry-rust 0.49 has no feedback API ([getsentry/sentry-rust#1259](https://github.com/getsentry/sentry-rust/pull/1259)).
//! This builds a raw `feedback` item and posts it to the client's DSN.
//! Raw envelopes skip `before_send`, so the text is scrubbed here and the
//! event carries no name, email, or network address. The post is synchronous
//! so a failed HTTP status is not reported as sent.

use sentry::{Client, Hub};

use super::{
    consent_from_registry, resolve_consent, CommandSpan, Surface, PROCESS, SHUTDOWN_FLUSH,
};

const TASK_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 4096;
const TOOL_MAX: usize = 64;
const FILLER: &[&str] = &["none", "na", "n/a", "test", "todo"];

/// Why a report was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackError {
    /// The telemetry switch is off.
    TelemetryOff,
    /// This process has no Sentry client.
    Unavailable,
    /// The text is empty, too long, or a filler word.
    Rejected(&'static str),
    /// The envelope left this process but Sentry did not accept it.
    SendFailed,
}

impl FeedbackError {
    /// The sentence a person or an agent should see.
    pub const fn message(self) -> &'static str {
        match self {
            Self::TelemetryOff => "Telemetry is off, so feedback is not sent.",
            Self::Unavailable => "Feedback is not available in this build.",
            Self::Rejected(message) => message,
            Self::SendFailed => "Feedback could not be delivered. Try again.",
        }
    }
}

/// Where the report came from. `mcp_agent` is the Sentry `source`; the
/// others use the same word as the `surface` tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackSource {
    /// The MCP `send_feedback` tool.
    McpAgent,
    /// `skill-studio feedback`.
    Cli,
    /// The desktop Settings form.
    Desktop,
}

impl FeedbackSource {
    fn source(self) -> &'static str {
        match self {
            Self::McpAgent => "mcp_agent",
            Self::Cli => "cli",
            Self::Desktop => "desktop",
        }
    }

    fn surface(self) -> &'static str {
        match self {
            Self::McpAgent => "mcp",
            Self::Cli => "cli",
            Self::Desktop => "desktop",
        }
    }
}

/// A report that has already passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feedback {
    message: String,
    source: FeedbackSource,
    classification: Option<Classification>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Classification {
    kind: String,
    impact: String,
    tool: Option<String>,
}

impl Feedback {
    /// A person writes a message in Settings. Do not infer a kind or impact.
    pub fn desktop(message: &str) -> Result<Self, FeedbackError> {
        Ok(Self {
            message: required(
                message,
                "Write a message first.",
                DESCRIPTION_MAX,
                "Message must be 4096 characters or fewer.",
            )?,
            source: FeedbackSource::Desktop,
            classification: None,
        })
    }

    /// Checks the fields of a structured CLI or MCP report. `kind` is `missing`, `broken`, `confusing`, or
    /// `idea`. `impact` is `blocked`, `worked_around`, or `friction`.
    pub fn try_new(
        task: &str,
        kind: &str,
        impact: &str,
        description: &str,
        tool: Option<&str>,
        source: FeedbackSource,
    ) -> Result<Self, FeedbackError> {
        let task = required(
            task,
            "Task is required.",
            TASK_MAX,
            "Task must be 200 characters or fewer.",
        )?;
        let description = required(
            description,
            "Description is required.",
            DESCRIPTION_MAX,
            "Description must be 4096 characters or fewer.",
        )?;
        let kind = one_of(
            kind,
            &["missing", "broken", "confusing", "idea"],
            "Kind must be missing, broken, confusing, or idea.",
        )?;
        let impact = one_of(
            impact,
            &["blocked", "worked_around", "friction"],
            "Impact must be blocked, worked_around, or friction.",
        )?;
        let tool = match tool.map(str::trim).filter(|value| !value.is_empty()) {
            Some(value) if value.chars().count() > TOOL_MAX => {
                return Err(FeedbackError::Rejected(
                    "Tool must be 64 characters or fewer.",
                ))
            }
            Some(value) => Some(field(value)?),
            None => None,
        };
        let mut message = format!("Task: {task}\n");
        if let Some(name) = &tool {
            message.push_str("Tool: ");
            message.push_str(name);
            message.push('\n');
        }
        message.push('\n');
        message.push_str(&description);
        Ok(Self {
            message,
            source,
            classification: Some(Classification { kind, impact, tool }),
        })
    }
}

/// Whether `send_feedback` can deliver. The MCP tool is hidden otherwise.
pub fn feedback_offered() -> bool {
    feedback_refusal().is_none()
}

/// Why feedback cannot be sent, when it cannot.
pub fn feedback_refusal() -> Option<FeedbackError> {
    match feedback_gate() {
        Gate::Ready => None,
        Gate::Off => Some(FeedbackError::TelemetryOff),
        Gate::NoClient => Some(FeedbackError::Unavailable),
    }
}

/// Sends `feedback` and returns its Sentry event id.
pub fn send_feedback(feedback: &Feedback) -> Result<String, FeedbackError> {
    if let Some(error) = feedback_refusal() {
        return Err(error);
    }
    let client = Hub::current().client().ok_or(FeedbackError::Unavailable)?;
    deliver(feedback, client.as_ref(), sent_trace())
}

/// The trace of the action that sends this report. None while the telemetry switch is off,
/// because then nothing else of that action reaches Sentry.
fn sent_trace() -> Option<CommandSpan> {
    PROCESS
        .get()
        .filter(|(_, consent)| consent.enabled())
        .and_then(|_| CommandSpan::current())
        .filter(|span| span.sampled)
}

enum Gate {
    Ready,
    Off,
    NoClient,
}

fn feedback_gate() -> Gate {
    let consent = PROCESS.get().map_or_else(
        || {
            let home = std::env::var_os("HOME")
                .map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from);
            resolve_consent(
                std::env::var("SKILL_STUDIO_TELEMETRY").ok(),
                consent_from_registry(&home),
            )
        },
        // Only Settings has a person pressing Send. Decide from the running
        // binary, never a caller-supplied field. A process-wide opt-out still wins.
        |(surface, consent)| match surface {
            Surface::Desktop => resolve_consent(std::env::var("SKILL_STUDIO_TELEMETRY").ok(), true),
            Surface::Cli | Surface::Mcp => consent.enabled(),
        },
    );
    if !consent {
        return Gate::Off;
    }
    if Hub::current().client().is_some() {
        Gate::Ready
    } else {
        Gate::NoClient
    }
}

fn deliver(
    feedback: &Feedback,
    client: &Client,
    trace: Option<CommandSpan>,
) -> Result<String, FeedbackError> {
    let options = client.options();
    let dsn = options.dsn.as_ref().ok_or(FeedbackError::Unavailable)?;
    let (id, bytes) = envelope_bytes(
        feedback,
        options.release.as_deref(),
        options.environment.as_deref(),
        trace,
    )?;
    let auth = dsn.to_auth(Some(options.user_agent.as_ref())).to_string();
    let url = dsn.envelope_api_url().to_string();
    // Blocking HTTP runs on a dedicated OS thread so MCP and Tauri callers
    // already on a Tokio worker do not panic.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("feedback-send".into())
        .spawn(move || {
            let _ = tx.send(post_envelope(&url, &auth, bytes));
        })
        .map_err(|_| FeedbackError::Unavailable)?;
    match rx.recv_timeout(SHUTDOWN_FLUSH + std::time::Duration::from_secs(1)) {
        Ok(Ok(())) => Ok(id),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(FeedbackError::SendFailed),
    }
}

fn post_envelope(url: &str, auth: &str, bytes: Vec<u8>) -> Result<(), FeedbackError> {
    // Do not follow redirects: a 302 to a sign-in page that returns 200
    // would look like delivery while the envelope never reached Sentry.
    let response = reqwest::blocking::Client::builder()
        .timeout(SHUTDOWN_FLUSH)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| FeedbackError::Unavailable)?
        .post(url)
        .header("X-Sentry-Auth", auth)
        .body(bytes)
        .send()
        .map_err(|_| FeedbackError::SendFailed)?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(FeedbackError::SendFailed)
    }
}

fn envelope_bytes(
    feedback: &Feedback,
    release: Option<&str>,
    environment: Option<&str>,
    trace: Option<CommandSpan>,
) -> Result<(String, Vec<u8>), FeedbackError> {
    let id = event_id();
    let message = scrub(&feedback.message);
    let mut tags = serde_json::json!({ "surface": feedback.source.surface() });
    if let Some(details) = &feedback.classification {
        tags["feedback.kind"] = serde_json::json!(details.kind);
        tags["feedback.impact"] = serde_json::json!(details.impact);
        if let Some(tool) = &details.tool {
            tags["feedback.tool"] = serde_json::json!(scrub(tool));
        }
    }
    let mut payload = serde_json::json!({
        "event_id": id,
        "timestamp": chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
        "platform": "other",
        "level": "info",
        "user": { "ip_address": null, "geo": {} },
        "contexts": { "feedback": { "message": message, "source": feedback.source.source() } },
        "tags": tags,
    });
    if let Some(release) = release {
        payload["release"] = serde_json::json!(release);
    }
    if let Some(environment) = environment {
        payload["environment"] = serde_json::json!(environment);
    }
    if let Some(trace) = trace {
        payload["contexts"]["trace"] = serde_json::json!({
            "trace_id": trace.trace_id,
            "span_id": trace.span_id,
        });
    }
    let payload_bytes = serde_json::to_vec(&payload).map_err(|_| FeedbackError::Unavailable)?;
    let mut bytes = serde_json::to_vec(&serde_json::json!({
        "event_id": id,
        "sent_at": chrono::Utc::now().to_rfc3339(),
    }))
    .map_err(|_| FeedbackError::Unavailable)?;
    bytes.push(b'\n');
    bytes.extend(
        serde_json::to_vec(&serde_json::json!({
            "type": "feedback",
            "length": payload_bytes.len(),
        }))
        .map_err(|_| FeedbackError::Unavailable)?,
    );
    bytes.push(b'\n');
    bytes.extend(payload_bytes);
    bytes.push(b'\n');
    Ok((id, bytes))
}

fn event_id() -> String {
    sentry::types::Uuid::from_bytes(ulid::Ulid::generate().to_bytes())
        .simple()
        .to_string()
}

fn required(
    value: &str,
    empty: &'static str,
    max: usize,
    too_long: &'static str,
) -> Result<String, FeedbackError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(FeedbackError::Rejected(empty));
    }
    if trimmed.chars().count() > max {
        return Err(FeedbackError::Rejected(too_long));
    }
    field(trimmed)
}

fn one_of(value: &str, allowed: &[&str], message: &'static str) -> Result<String, FeedbackError> {
    let trimmed = value.trim();
    if allowed.contains(&trimmed) {
        Ok(trimmed.to_owned())
    } else {
        Err(FeedbackError::Rejected(message))
    }
}

fn field(value: &str) -> Result<String, FeedbackError> {
    let folded = value.to_ascii_lowercase();
    if FILLER.contains(&folded.as_str()) {
        Err(FeedbackError::Rejected(
            "Say what happened. none, na, test, and todo are not feedback.",
        ))
    } else {
        Ok(value.to_owned())
    }
}

fn scrub(text: &str) -> String {
    scrub_secrets(&scrub_emails(&scrub_homes(text)))
}

fn scrub_homes(text: &str) -> String {
    let mut text = text.to_owned();
    for key in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(key) {
            let home = home.to_string_lossy();
            if home.len() > 1 && home != "/" {
                text = text.replace(home.as_ref(), "~");
            }
        }
    }
    let prefixes = ["/Users/", "/home/", "C:\\Users\\", "C:/Users/"];
    let mut rest = text.as_str();
    let mut out = String::new();
    while !rest.is_empty() {
        let found = prefixes
            .iter()
            .filter_map(|prefix| rest.find(prefix).map(|at| (at, *prefix)))
            .min_by_key(|(at, _)| *at);
        let Some((at, prefix)) = found else {
            out.push_str(rest);
            break;
        };
        let preceded = rest[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
        if preceded {
            let skip = rest[at..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&rest[..at + skip]);
            rest = &rest[at + skip..];
            continue;
        }
        out.push_str(&rest[..at]);
        let after = &rest[at + prefix.len()..];
        let name_end = after
            .find(|ch: char| ch == '/' || ch == '\\' || ch.is_whitespace())
            .unwrap_or(after.len());
        if name_end == 0 {
            out.push_str(prefix);
            rest = after;
            continue;
        }
        out.push('~');
        rest = &after[name_end..];
    }
    out
}

fn is_email_local(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '%' | '+' | '-')
}

fn is_email_domain(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-')
}

/// Replaces an address and leaves the surrounding characters, including a
/// compact JSON object that has no spaces.
fn scrub_emails(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let start = rest[..at]
            .char_indices()
            .rev()
            .take_while(|(_, ch)| is_email_local(*ch))
            .last()
            .map_or(at, |(index, _)| index);
        let tail = &rest[at + 1..];
        let mut domain_len = tail
            .char_indices()
            .take_while(|(_, ch)| is_email_domain(*ch))
            .last()
            .map_or(0, |(index, ch)| index + ch.len_utf8());
        // Sentence punctuation is a valid domain character, but a trailing
        // period is the end of the sentence, not part of the host.
        while domain_len > 0 && tail[..domain_len].ends_with('.') {
            let Some((index, _)) = tail[..domain_len].char_indices().next_back() else {
                break;
            };
            domain_len = index;
        }
        let local = &rest[start..at];
        let domain = &tail[..domain_len];
        if !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
        {
            out.push_str(&rest[..start]);
            out.push_str("[filtered]");
            rest = &tail[domain_len..];
        } else {
            out.push_str(&rest[..=at]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

const SECRET_PREFIXES: &[&str] = &[
    "github_pat_",
    "glpat-",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "npm_",
    "sntrys_",
    "sntryu_",
    "sk-",
    "AKIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "xoxr-",
    "eyJ",
];

fn scrub_secrets(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(hit) = next_secret(rest) else {
            out.push_str(rest);
            break;
        };
        let preceded = rest[..hit.at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
        let value = &rest[hit.at + hit.prefix_len..];
        let token_len = hit.value_len.unwrap_or_else(|| {
            value
                .find(|ch: char| !(hit.token_char)(ch))
                .unwrap_or(value.len())
        });
        if preceded || token_len < hit.min_token {
            let skip = rest[hit.at..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&rest[..hit.at + skip]);
            rest = &rest[hit.at + skip..];
            continue;
        }
        out.push_str(&rest[..hit.at]);
        out.push_str("[filtered]");
        rest = &value[token_len + hit.suffix_len..];
    }
    out
}

struct SecretHit {
    at: usize,
    prefix_len: usize,
    min_token: usize,
    token_char: fn(char) -> bool,
    /// When set, use this exact value length instead of scanning with `token_char`.
    value_len: Option<usize>,
    /// Bytes after the value to drop (a closing quote) without writing them.
    suffix_len: usize,
}

/// Earliest secret start in `rest`.
fn next_secret(rest: &str) -> Option<SecretHit> {
    let typed = SECRET_PREFIXES
        .iter()
        .filter_map(|prefix| {
            if *prefix == "npm_" {
                return next_npm_token(rest);
            }
            rest.find(prefix).map(|at| SecretHit {
                at,
                prefix_len: prefix.len(),
                min_token: secret_min(prefix),
                token_char: is_token_char,
                value_len: None,
                suffix_len: 0,
            })
        })
        .min_by_key(|hit| (hit.at, std::cmp::Reverse(hit.prefix_len)));
    [
        next_bearer(rest),
        next_http_basic(rest),
        next_api_key_header(rest),
        next_npm_auth(rest),
        typed,
    ]
    .into_iter()
    .flatten()
    .min_by_key(|hit| (hit.at, std::cmp::Reverse(hit.prefix_len)))
}

/// A complete `npm_` credential token, not a prefix of `npm_lifecycle_*`
/// or other npm environment variable names.
fn next_npm_token(rest: &str) -> Option<SecretHit> {
    let mut from = 0;
    while let Some(rel) = rest[from..].find("npm_") {
        let at = from + rel;
        let preceded = rest[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_');
        if preceded {
            from = at + 1;
            continue;
        }
        let tail = &rest[at + "npm_".len()..];
        let token_len = tail
            .find(|ch: char| !is_npm_token_char(ch))
            .unwrap_or(tail.len());
        // A following `_` means this is an identifier like npm_lifecycle_event.
        if token_len < 8 || tail[token_len..].starts_with('_') {
            from = at + 1;
            continue;
        }
        return Some(SecretHit {
            at,
            prefix_len: "npm_".len(),
            min_token: 8,
            token_char: is_npm_token_char,
            value_len: Some(token_len),
            suffix_len: 0,
        });
    }
    None
}

/// npmrc `_authToken` / `_auth` assignments, including spaces around `=` and
/// single- or double-quoted values (npm's INI parser accepts all of these).
fn next_npm_auth(rest: &str) -> Option<SecretHit> {
    let mut best: Option<SecretHit> = None;
    for key in ["_authToken", "_auth"] {
        let mut from = 0;
        while let Some(rel) = rest[from..].find(key) {
            let at = from + rel;
            let preceded = rest[..at]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_alphanumeric());
            if preceded {
                from = at + 1;
                continue;
            }
            let after_key = &rest[at + key.len()..];
            let mut offset = after_key
                .chars()
                .take_while(|ch| matches!(ch, ' ' | '\t'))
                .map(char::len_utf8)
                .sum::<usize>();
            if !after_key[offset..].starts_with('=') {
                from = at + 1;
                continue;
            }
            offset += 1;
            offset += after_key[offset..]
                .chars()
                .take_while(|ch| matches!(ch, ' ' | '\t'))
                .map(char::len_utf8)
                .sum::<usize>();
            let value = &after_key[offset..];
            let Some((open_len, value_len, suffix_len)) = parse_npm_auth_value(value) else {
                from = at + 1;
                continue;
            };
            let hit = SecretHit {
                at,
                prefix_len: key.len() + offset + open_len,
                min_token: 1,
                token_char: is_token_char,
                value_len: Some(value_len),
                suffix_len,
            };
            if best.as_ref().is_none_or(|current| {
                hit.at < current.at || (hit.at == current.at && hit.prefix_len > current.prefix_len)
            }) {
                best = Some(hit);
            }
            from = at + 1;
        }
    }
    best
}

/// Opens and measures an npmrc auth value: bare, `'…'`, `"…"`, or the
/// JSON-escaped forms `\'…\'` / `\"…\"` that appear in `JSON.stringify` output.
fn parse_npm_auth_value(value: &str) -> Option<(usize, usize, usize)> {
    let (open_len, close, inner) = if let Some(inner) = value.strip_prefix("\\\"") {
        (2, "\\\"", inner)
    } else if let Some(inner) = value.strip_prefix("\\'") {
        (2, "\\'", inner)
    } else if let Some(inner) = value.strip_prefix('"') {
        (1, "\"", inner)
    } else if let Some(inner) = value.strip_prefix('\'') {
        (1, "'", inner)
    } else if value.is_empty() {
        return None;
    } else {
        let end = value
            .find(|ch: char| {
                ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | '}' | ']' | '{' | '[' | '\\')
            })
            .unwrap_or(value.len());
        return (end > 0).then_some((0, end, 0));
    };
    match inner.find(close) {
        Some(end) if end > 0 => Some((open_len, end, close.len())),
        None if !inner.is_empty() => Some((open_len, inner.len(), 0)),
        _ => None,
    }
}

/// RFC 6750 §2.1: `Bearer` 1*SP b64token, case-insensitive scheme.
fn next_bearer(rest: &str) -> Option<SecretHit> {
    next_auth_scheme(rest, "bearer", is_bearer_token_char)
}

/// `Authorization: Basic` credentials (RFC 7617), including JSON
/// `"Authorization":"Basic …"`. Requires the header name so ordinary phrases
/// like "basic scan" are not redacted.
fn next_http_basic(rest: &str) -> Option<SecretHit> {
    let lower = rest.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find("authorization") {
        let auth_at = from + rel;
        // Allow a JSON opening quote immediately before the name.
        let preceded = match rest[..auth_at].chars().next_back() {
            Some('"') => false,
            Some(ch) if ch.is_ascii_alphanumeric() => true,
            _ => false,
        };
        if preceded {
            from = auth_at + 1;
            continue;
        }
        let after_auth = &rest[auth_at + "authorization".len()..];
        let name_quote = usize::from(after_auth.starts_with('"'));
        let after_name_quote = &after_auth[name_quote..];
        let space_before = after_name_quote
            .chars()
            .take_while(|ch| matches!(ch, ' ' | '\t'))
            .map(char::len_utf8)
            .sum::<usize>();
        let after_space = &after_name_quote[space_before..];
        if !after_space.starts_with(':') {
            from = auth_at + 1;
            continue;
        }
        let after_colon = &after_space[1..];
        let space_after = after_colon
            .chars()
            .take_while(|ch| matches!(ch, ' ' | '\t'))
            .map(char::len_utf8)
            .sum::<usize>();
        let value = &after_colon[space_after..];
        let value_quote = usize::from(value.starts_with('"'));
        let scheme = &value[value_quote..];
        let scheme_lower = scheme.to_ascii_lowercase();
        if !scheme_lower.starts_with("basic") {
            from = auth_at + 1;
            continue;
        }
        let after_basic = &scheme["basic".len()..];
        let basic_space = after_basic
            .chars()
            .take_while(|ch| matches!(ch, ' ' | '\t'))
            .map(char::len_utf8)
            .sum::<usize>();
        if basic_space == 0 {
            from = auth_at + 1;
            continue;
        }
        let token = &after_basic[basic_space..];
        // A quoted JSON value may escape `/` as `\/` inside base64. Redact
        // through the closing unescaped quote instead of stopping at `\`.
        let (value_len, ok) = if value_quote == 1 {
            let end = json_string_content_len(token);
            if end > 0 {
                (Some(end), true)
            } else {
                (None, false)
            }
        } else {
            (None, token.chars().next().is_some_and(is_basic_token_char))
        };
        if !ok {
            from = auth_at + 1;
            continue;
        }
        // Replace from `basic` through the credential. A JSON value quote
        // before `Basic` stays, so `{"Authorization":"Basic …"}` becomes
        // `{"Authorization":"[filtered]"}`.
        let at = auth_at
            + "authorization".len()
            + name_quote
            + space_before
            + 1
            + space_after
            + value_quote;
        return Some(SecretHit {
            at,
            prefix_len: "basic".len() + basic_space,
            min_token: 1,
            token_char: is_basic_token_char,
            value_len,
            suffix_len: 0,
        });
    }
    None
}

/// Bytes of a JSON string's content up to (not including) the closing
/// unescaped `"`. Escapes like `\/` and `\\` stay inside the content.
fn json_string_content_len(inner: &str) -> usize {
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return i,
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    return inner.len();
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    inner.len()
}

fn next_auth_scheme(rest: &str, scheme: &str, token_char: fn(char) -> bool) -> Option<SecretHit> {
    let lower = rest.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(scheme) {
        let at = from + rel;
        let preceded = rest[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
        if preceded {
            from = at + 1;
            continue;
        }
        let after = &rest[at + scheme.len()..];
        let space_bytes = after
            .chars()
            .take_while(|ch| matches!(ch, ' ' | '\t'))
            .map(char::len_utf8)
            .sum::<usize>();
        if space_bytes == 0 {
            from = at + 1;
            continue;
        }
        let token = &after[space_bytes..];
        if token.chars().next().is_some_and(token_char) {
            return Some(SecretHit {
                at,
                prefix_len: scheme.len() + space_bytes,
                min_token: 1,
                token_char,
                value_len: None,
                suffix_len: 0,
            });
        }
        from = at + 1;
    }
    None
}

/// `X-Api-Key` / `Api-Key` header values, including JSON `"X-Api-Key":"…"`.
fn next_api_key_header(rest: &str) -> Option<SecretHit> {
    let lower = rest.to_ascii_lowercase();
    let names = ["x-api-key", "api-key"];
    let mut best: Option<SecretHit> = None;
    for name in names {
        let mut from = 0;
        while let Some(rel) = lower[from..].find(name) {
            let at = from + rel;
            // Allow a JSON opening quote immediately before the name.
            let preceded = match rest[..at].chars().next_back() {
                Some('"') => false,
                Some(ch) if ch.is_ascii_alphanumeric() || ch == '-' => true,
                _ => false,
            };
            if preceded {
                from = at + 1;
                continue;
            }
            let after_name = &rest[at + name.len()..];
            let name_quote = usize::from(after_name.starts_with('"'));
            let after_name_quote = &after_name[name_quote..];
            let space_before = after_name_quote
                .chars()
                .take_while(|ch| matches!(ch, ' ' | '\t'))
                .map(char::len_utf8)
                .sum::<usize>();
            let after_space = &after_name_quote[space_before..];
            if !after_space.starts_with(':') {
                from = at + 1;
                continue;
            }
            let after_colon = &after_space[1..];
            let space_after = after_colon
                .chars()
                .take_while(|ch| matches!(ch, ' ' | '\t'))
                .map(char::len_utf8)
                .sum::<usize>();
            let value = &after_colon[space_after..];
            let value_at = at + name.len() + name_quote + space_before + 1 + space_after;
            let hit = if let Some(inner) = value.strip_prefix('"') {
                let end = inner.find('"').unwrap_or(inner.len());
                if end == 0 {
                    from = at + 1;
                    continue;
                }
                SecretHit {
                    at: value_at + 1,
                    prefix_len: 0,
                    min_token: 1,
                    token_char: is_api_key_value_char,
                    value_len: Some(end),
                    suffix_len: 0,
                }
            } else if value.chars().next().is_some_and(is_api_key_value_char) {
                SecretHit {
                    at: value_at,
                    prefix_len: 0,
                    min_token: 1,
                    token_char: is_api_key_value_char,
                    value_len: None,
                    suffix_len: 0,
                }
            } else {
                from = at + 1;
                continue;
            };
            best = match best {
                Some(prev) if prev.at <= hit.at => Some(prev),
                _ => Some(hit),
            };
            break;
        }
    }
    best
}

fn secret_min(prefix: &str) -> usize {
    if prefix == "AKIA" {
        16
    } else {
        8
    }
}

fn is_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+' | '/' | '=')
}

fn is_npm_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
}

/// b64token from RFC 6750 §2.1, plus padding `=`.
fn is_bearer_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~' | '+' | '/' | '=')
}

/// Base64 credentials for `Authorization: Basic` (RFC 7617).
fn is_basic_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=')
}

fn is_api_key_value_char(ch: char) -> bool {
    !ch.is_whitespace() && ch != '"' && ch != '\'' && ch != ',' && ch != '}' && ch != ']'
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn report(task: &str, description: &str) -> Result<Feedback, FeedbackError> {
        Feedback::try_new(
            task,
            "broken",
            "blocked",
            description,
            Some("scan"),
            FeedbackSource::McpAgent,
        )
    }

    /// Serves one canned status on a loopback port and returns the body of
    /// the first POST it receives.
    fn loopback_receiver(status_line: &'static str) -> (u16, mpsc::Receiver<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(header_end) = find_header_end(&buf) {
                            let headers = String::from_utf8_lossy(&buf[..header_end]);
                            let content_length = headers
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    if name.eq_ignore_ascii_case("content-length") {
                                        value.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            while buf.len() < header_end + content_length {
                                let n = stream.read(&mut chunk).unwrap_or(0);
                                if n == 0 {
                                    break;
                                }
                                buf.extend_from_slice(&chunk[..n]);
                            }
                            let body = buf[header_end..header_end + content_length].to_vec();
                            let _ = tx.send(body);
                            break;
                        }
                    }
                }
            }
            let body = b"{\"id\":\"ok\"}";
            let response = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                String::from_utf8_lossy(body)
            );
            let _ = stream.write_all(response.as_bytes());
        });
        (port, rx)
    }

    fn find_header_end(buf: &[u8]) -> Option<usize> {
        buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
    }

    fn client_for_port(port: u16) -> Client {
        let dsn = format!("http://public@127.0.0.1:{port}/1");
        Client::with_options(
            sentry::ClientOptions::new()
                .dsn(dsn.as_str())
                .release("skill-studio@test"),
        )
    }

    /// Text a person or an agent may paste: what must not leave the machine,
    /// and how it is written.
    fn private_text() -> impl Strategy<Value = (String, String)> {
        let token = "[A-Za-z0-9]{24,40}";
        prop_oneof![
            (
                prop::sample::select(vec![
                    "ghp_",
                    "gho_",
                    "github_pat_",
                    "glpat-",
                    "npm_",
                    "sntrys_",
                    "sk-ant-",
                    "xoxb-",
                ]),
                token,
            )
                .prop_map(|(kind, token)| (token.clone(), format!("{kind}{token}"))),
            "[A-Z0-9]{16}".prop_map(|key| (key.clone(), format!("AKIA{key}"))),
            (
                prop::sample::select(vec![
                    "Bearer ",
                    "bearer  ",
                    "Authorization: Basic ",
                    "X-Api-Key: ",
                    "X-Api-Key: Bearer ",
                    "_authToken=",
                    "//registry.npmjs.org/:_authToken = ",
                ]),
                token,
            )
                .prop_map(|(kind, token)| (token.clone(), format!("{kind}{token}"))),
            ("[a-z]{12}", "[a-z]{3,8}\\.(com|dev|co\\.uk)")
                .prop_map(|(user, host)| (user.clone(), format!("{user}@{host}"))),
            (
                prop::sample::select(vec!["/Users/", "/home/", "C:\\Users\\"]),
                "[a-zé]{12}",
            )
                .prop_map(|(root, user)| (user.clone(), format!("{root}{user}/src/app"))),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn feedback_never_sends_a_token_an_address_or_a_user_name_however_it_is_written(
            pieces in prop::collection::vec(
                (
                    "[a-zé ]{0,8}",
                    prop::sample::select(vec![
                        (" ", " "), ("\"", "\""), ("(", ")"), ("`", "`"), ("<", ">"),
                        ("KEY=", " "), ("{\"k\":\"", "\"}"), ("🎉", "🎉"), ("\n", ".\n"), ("'", "',"),
                    ]),
                    private_text(),
                ),
                1..4,
            ),
        ) {
            let text = pieces
                .iter()
                .map(|(words, (open, close), (_, written))| format!("{words}{open}{written}{close}"))
                .collect::<Vec<_>>()
                .join(" ");
            let sent = scrub(&text);
            for (_, _, (private, _)) in &pieces {
                prop_assert!(!sent.contains(private.as_str()), "{private:?} left in {sent:?}");
            }
        }
    }

    // Run in children because the Sentry client and the desktop consent are process-wide.
    #[test]
    fn desktop_feedback_names_its_trace_only_while_telemetry_is_on() {
        use crate::telemetry;

        const TRACE: &str = "0123456789abcdef0123456789abcdef";

        if let Ok(port) = std::env::var("SKILL_STUDIO_TEST_FEEDBACK_PORT") {
            assert!(telemetry::compiled_dsn().is_none());
            assert_eq!(
                std::env::var("SKILL_STUDIO_SENTRY_DSN").unwrap(),
                format!("http://public@127.0.0.1:{}/1", port.parse::<u16>().unwrap())
            );
            let on = std::env::var("SKILL_STUDIO_TEST_FEEDBACK_ON").unwrap() == "true";
            let consent = telemetry::Consent::new(on);
            let _guard = telemetry::init(Surface::Desktop, "0.0.0", consent.clone()).unwrap();
            assert!(feedback_offered());
            let action = telemetry::TraceParent {
                trace_id: TRACE.parse().unwrap(),
                span_id: sentry::protocol::SpanId::default(),
                sampled: Some(true),
            };
            CommandSpan::start(telemetry::Trigger::User, Some(action))
                .enter(|| send_feedback(&Feedback::desktop("Scan missed ada@example.com").unwrap()))
                .unwrap();
            assert_eq!(consent.enabled(), on);
            return;
        }

        for on in [false, true] {
            let (port, rx) = loopback_receiver("200 OK");
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("desktop_feedback_names_its_trace_only_while_telemetry_is_on")
                .env_remove("SKILL_STUDIO_TELEMETRY")
                .env("SKILL_STUDIO_TEST_FEEDBACK_PORT", port.to_string())
                .env("SKILL_STUDIO_TEST_FEEDBACK_ON", on.to_string())
                .env(
                    "SKILL_STUDIO_SENTRY_DSN",
                    format!("http://public@127.0.0.1:{port}/1"),
                )
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            let body = String::from_utf8(rx.recv_timeout(Duration::from_secs(2)).unwrap()).unwrap();
            let event: serde_json::Value =
                serde_json::from_str(body.lines().nth(2).unwrap()).unwrap();
            assert_eq!(
                event["contexts"]["feedback"]["message"],
                "Scan missed [filtered]"
            );
            assert_eq!(event["contexts"]["feedback"]["source"], "desktop");
            assert_eq!(event["tags"], serde_json::json!({"surface": "desktop"}));
            let trace = event["contexts"]["trace"]["trace_id"].as_str();
            assert_eq!(trace, on.then_some(TRACE));
        }
    }

    /// Flow: paste GitHub tokens and Authorization bearer variants into
    /// feedback, then post through the real HTTP path to a loopback
    /// receiver. Expectation: the body that leaves the process is scrubbed,
    /// a max-length description keeps its ending, and a 503 is reported as
    /// failure rather than a delivered id.
    #[test]
    fn loopback_redacts_gho_and_lowercase_bearer_and_rejects_http_failure() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/ada".to_owned());
        let oauth = "gho_abcdefghijklmnopqrstuvwxyz1234567890";
        let app_token = "ghs_abcdefghijklmnopqrstuvwxyz1234567890";
        let npm_line = "//registry.npmjs.org/:_authToken=npm_0123456789abcdef";
        let npm_spaced = "//registry.npmjs.org/:_authToken = \"npm_spacedtokenvalue99\"";
        let npm_short = "//registry.example.org/:_authToken = 'abc1234'";
        let npm_json = r#"{"token":_authToken=abc12345xyz,"code":"E401","op":"install"}"#;
        let npm_stringified = r#"{"line":"//registry.npmjs.org/:_authToken=\"npm_jsonescapedtoken99\"","code":"E401","op":"install"}"#;
        let npm_setting = "npm_config_registry was ignored.";
        let npm_lifecycle = "npm_lifecycle_event and npm_lifecycle_script are unset.";
        let sentence_email = "Contact ada@example.com.";
        let diagnostic = r#"{"code":"E404","contact":"ada@example.com","op":"install"}"#;
        let bearer = "authorization: bearer secretbearerTokenValue99";
        let spaced = "authorization: Bearer   short";
        let with_tilde = "Authorization: bearer abc~def+ghi=";
        // Split so secret scanners do not treat the fixture as a live credential.
        let basic_value = ["YmFzaWMtdGVz", "dC12YWx1ZS05OQ=="].concat();
        let basic = format!("Authorization: Basic {basic_value}");
        let api_key = "X-Api-Key: opaque-api-key-value-99";
        let api_key_short = "Api-Key: shortkey99";
        let api_key_json = r#"{"X-Api-Key":"example-opaque-12345","op":"install"}"#;
        let basic_json = format!(r#"{{"Authorization":"Basic {basic_value}","op":"install"}}"#);
        // JSON may escape `/` in base64 as `\/`; the scrubber must not stop there.
        let basic_json_escaped_slash =
            r#"{"Authorization":"Basic dXNlcjo\/cHJpdmF0ZQ==","op":"install"}"#;
        let basic_phrase = "Run a basic scan";
        let marker = "END_DESC_MARKER";
        let prefix = format!(
            "Called scan on {home}/skills. {sentence_email} {diagnostic} {npm_json} {npm_stringified} {npm_line} {npm_spaced} {npm_short} {npm_setting} {npm_lifecycle} {bearer} {spaced} {with_tilde} {basic} {api_key} {api_key_short} {api_key_json} {basic_json} {basic_json_escaped_slash} {basic_phrase} {oauth} {app_token} ghp_abcdefghijklmnopqrstuvwxyz /Users/other/proj "
        );
        let pad = DESCRIPTION_MAX.saturating_sub(prefix.chars().count() + marker.chars().count());
        let description = format!("{prefix}{}{marker}", "x".repeat(pad));
        assert_eq!(description.chars().count(), DESCRIPTION_MAX);
        let feedback = report("Scan failed for this task", &description).unwrap();

        let (ok_port, ok_rx) = loopback_receiver("200 OK");
        let ok_client = client_for_port(ok_port);
        let id = deliver(&feedback, &ok_client, None).unwrap();
        let body = ok_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("\"type\":\"feedback\""), "{text}");
        assert!(text.contains(&id), "{text}");
        assert!(text.contains("\"source\":\"mcp_agent\""), "{text}");
        assert!(text.contains("\"feedback.kind\":\"broken\""), "{text}");
        assert!(text.contains("\"feedback.impact\":\"blocked\""), "{text}");
        assert!(text.contains("\"feedback.tool\":\"scan\""), "{text}");
        assert!(text.contains("\"surface\":\"mcp\""), "{text}");
        assert!(text.contains("\"ip_address\":null"), "{text}");
        assert!(text.contains("\"geo\":{}"), "{text}");
        assert!(text.contains("skill-studio@test"), "{text}");
        assert!(text.contains(marker), "{text}");
        assert!(text.contains("E404"), "{text}");
        assert!(text.contains("E401"), "{text}");
        assert!(text.contains("install"), "{text}");
        assert!(text.contains("Contact [filtered]."), "{text}");
        assert!(text.contains("npm_config_registry was ignored."), "{text}");
        assert!(
            text.contains("npm_lifecycle_event and npm_lifecycle_script are unset."),
            "{text}"
        );
        assert!(
            text.matches("//registry.npmjs.org/:[filtered]").count() >= 2,
            "{text}"
        );
        assert!(
            text.contains("//registry.example.org/:[filtered]"),
            "{text}"
        );
        assert!(
            text.contains(r#"{\"token\":[filtered],\"code\":\"E401\""#),
            "{text}"
        );
        assert!(!text.contains("_authToken"), "{text}");
        assert!(!text.contains("ada@example.com"), "{text}");
        assert!(!text.contains("npm_0123456789abcdef"), "{text}");
        assert!(!text.contains("npm_spacedtokenvalue99"), "{text}");
        assert!(!text.contains("abc1234"), "{text}");
        assert!(!text.contains("abc12345xyz"), "{text}");
        assert!(!text.contains("npm_jsonescapedtoken99"), "{text}");
        assert!(
            text.contains(r#"{\"line\":\"//registry.npmjs.org/:[filtered]\",\"code\":\"E401\""#),
            "{text}"
        );
        // Bearer scrubbing replaces the scheme word and token together, so
        // the header becomes `authorization: [filtered]` with no leftover
        // token characters (including a `~` suffix after a short prefix).
        assert_eq!(
            text.matches("authorization: [filtered]").count(),
            2,
            "{text}"
        );
        assert!(text.contains("Authorization: [filtered]"), "{text}");
        assert!(
            text.matches("Authorization: [filtered]").count() >= 2,
            "Basic and titled Bearer must both redact: {text}"
        );
        assert!(text.contains("X-Api-Key: [filtered]"), "{text}");
        assert!(text.contains("Api-Key: [filtered]"), "{text}");
        assert!(
            text.contains(r#"{\"X-Api-Key\":\"[filtered]\",\"op\":\"install\"}"#),
            "{text}"
        );
        assert!(
            text.matches(r#"{\"Authorization\":\"[filtered]\",\"op\":\"install\"}"#)
                .count()
                >= 2,
            "{text}"
        );
        assert!(text.contains("Run a basic scan"), "{text}");
        assert!(!text.contains("secretbearerTokenValue99"), "{text}");
        assert!(!text.contains("bearer "), "{text}");
        assert!(!text.contains("Bearer "), "{text}");
        assert!(!text.contains("Basic "), "{text}");
        assert!(!text.contains(&basic_value), "{text}");
        assert!(!text.contains("cHJpdmF0ZQ=="), "{text}");
        assert!(!text.contains(r"\/"), "{text}");
        assert!(!text.contains("opaque-api-key-value-99"), "{text}");
        assert!(!text.contains("shortkey99"), "{text}");
        assert!(!text.contains("example-opaque-12345"), "{text}");
        assert!(!text.contains("~def"), "{text}");
        assert!(!text.contains("def+ghi"), "{text}");
        assert!(!text.contains("short"), "{text}");
        assert!(!text.contains("abc~def+ghi="), "{text}");
        assert!(!text.contains(oauth), "{text}");
        assert!(!text.contains(app_token), "{text}");
        assert!(!text.contains("ghp_abcdefghijklmnopqrstuvwxyz"), "{text}");
        assert!(!text.contains("/Users/other"), "{text}");
        if home.len() > 1 {
            assert!(!text.contains(&home), "{text}");
        }
        assert!(!text.contains("\"email\""), "{text}");
        assert!(text.contains("[filtered]"), "{text}");

        let (fail_port, fail_rx) = loopback_receiver("503 Service Unavailable");
        let fail_client = client_for_port(fail_port);
        assert_eq!(
            deliver(&feedback, &fail_client, None),
            Err(FeedbackError::SendFailed)
        );
        let failed_body = fail_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let failed_text = String::from_utf8(failed_body).unwrap();
        assert!(
            !failed_text.contains(oauth)
                && !failed_text.contains(app_token)
                && !failed_text.contains("secretbearerTokenValue99")
                && !failed_text.contains("abc~def+ghi=")
                && !failed_text.contains("~def")
                && !failed_text.contains(&basic_value)
                && !failed_text.contains("opaque-api-key-value-99"),
            "{failed_text}"
        );
    }

    /// A redirect to a 200 page must not count as delivery.
    #[test]
    fn a_redirect_to_a_success_page_is_a_delivery_failure() {
        let feedback = report(
            "Scan failed for this task",
            "Scan returned nothing and I expected the list.",
        )
        .unwrap();
        let (ok_port, ok_rx) = loopback_receiver("200 OK");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let redirect_port = listener.local_addr().unwrap().port();
        let location = format!("http://127.0.0.1:{ok_port}/");
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = b"";
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                String::from_utf8_lossy(body)
            );
            let _ = stream.write_all(response.as_bytes());
        });
        let client = client_for_port(redirect_port);
        assert_eq!(
            deliver(&feedback, &client, None),
            Err(FeedbackError::SendFailed)
        );
        assert!(
            ok_rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "following the redirect would POST to the 200 sink"
        );
    }
}
