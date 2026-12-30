//! One feedback report, sent as a Sentry User Feedback envelope.
//!
//! sentry-rust 0.49 has no feedback API ([getsentry/sentry-rust#1259](https://github.com/getsentry/sentry-rust/pull/1259)).
//! This builds a raw `feedback` item and posts it to the client's DSN.
//! Raw envelopes skip `before_send`, so the text is scrubbed here and the
//! event carries no name, email, or network address. The post is synchronous
//! so a failed HTTP status is not reported as sent.

use sentry::{Client, Hub};

use super::{consent_from_registry, resolve_consent, Surface, PROCESS, SHUTDOWN_FLUSH};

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
    deliver(feedback, client.as_ref())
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

fn deliver(feedback: &Feedback, client: &Client) -> Result<String, FeedbackError> {
    let options = client.options();
    let dsn = options.dsn.as_ref().ok_or(FeedbackError::Unavailable)?;
    let (id, bytes) = envelope_bytes(
        feedback,
        options.release.as_deref(),
        options.environment.as_deref(),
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
        "user": { "ip_address": null },
        "contexts": { "feedback": { "message": message, "source": feedback.source.source() } },
        "tags": tags,
    });
    if let Some(release) = release {
        payload["release"] = serde_json::json!(release);
    }
    if let Some(environment) = environment {
        payload["environment"] = serde_json::json!(environment);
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
}
