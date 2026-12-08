//! One feedback report, sent as a Sentry User Feedback envelope.
//!
//! sentry-rust 0.49 has no feedback API ([getsentry/sentry-rust#1259](https://github.com/getsentry/sentry-rust/pull/1259)).
//! This builds a raw `feedback` item and sends it through the process client.
//! Raw envelopes skip `before_send`, so the text is scrubbed here and the
//! event carries no name, email, or IP.

use sentry::{Client, Envelope, Hub};

use super::{consent_from_registry, resolve_consent, PROCESS};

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
}

impl FeedbackError {
    /// The sentence a person or an agent should see.
    pub const fn message(self) -> &'static str {
        match self {
            Self::TelemetryOff => "Telemetry is off, so feedback is not sent.",
            Self::Unavailable => "Feedback is not available in this build.",
            Self::Rejected(message) => message,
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
    task: String,
    kind: String,
    impact: String,
    description: String,
    tool: Option<String>,
    source: FeedbackSource,
}

impl Feedback {
    /// Checks the fields. `kind` is `missing`, `broken`, `confusing`, or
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
        Ok(Self {
            task,
            kind,
            impact,
            description,
            tool,
            source,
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
    let consent = PROCESS
        .get()
        .map(|(_, consent)| consent.enabled())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from);
            resolve_consent(
                std::env::var("SKILL_STUDIO_TELEMETRY").ok(),
                consent_from_registry(&home),
            )
        });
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
    let (id, bytes) = envelope_bytes(
        feedback,
        options.release.as_deref(),
        options.environment.as_deref(),
    )?;
    let envelope = Envelope::from_bytes_raw(bytes).map_err(|_| FeedbackError::Unavailable)?;
    client.send_envelope(envelope);
    Ok(id)
}

fn envelope_bytes(
    feedback: &Feedback,
    release: Option<&str>,
    environment: Option<&str>,
) -> Result<(String, Vec<u8>), FeedbackError> {
    let id = event_id();
    let mut message = format!("Task: {}\n", feedback.task);
    if let Some(tool) = &feedback.tool {
        message.push_str("Tool: ");
        message.push_str(tool);
        message.push('\n');
    }
    message.push('\n');
    message.push_str(&feedback.description);
    let message: String = scrub(&message).chars().take(DESCRIPTION_MAX).collect();
    let mut tags = serde_json::json!({
        "feedback.kind": feedback.kind,
        "feedback.impact": feedback.impact,
        "surface": feedback.source.surface(),
    });
    if let Some(tool) = &feedback.tool {
        tags["feedback.tool"] = serde_json::json!(scrub(tool));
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

fn scrub_emails(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let start = rest[..at].rfind(char::is_whitespace).map_or(0, |index| {
            index + rest[index..].chars().next().map_or(1, char::len_utf8)
        });
        let tail = &rest[at + 1..];
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let local = &rest[start..at];
        let domain = &tail[..end];
        if !local.is_empty() && !local.contains('@') && domain.contains('.') {
            out.push_str(&rest[..start]);
            out.push_str("[filtered]");
            rest = &tail[end..];
        } else {
            out.push_str(&rest[..at + 1]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

const SECRET_PREFIXES: &[&str] = &[
    "Bearer ",
    "github_pat_",
    "glpat-",
    "ghp_",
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
        let found = SECRET_PREFIXES
            .iter()
            .filter_map(|prefix| rest.find(prefix).map(|at| (at, *prefix)))
            .min_by_key(|(at, prefix)| (*at, std::cmp::Reverse(prefix.len())));
        let Some((at, prefix)) = found else {
            out.push_str(rest);
            break;
        };
        let preceded = rest[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
        let tail = &rest[at + prefix.len()..];
        let token_len = tail
            .find(|ch: char| !is_token_char(ch))
            .unwrap_or(tail.len());
        let min = if prefix == "AKIA" { 16 } else { 8 };
        if preceded || token_len < min {
            let skip = rest[at..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&rest[..at + skip]);
            rest = &rest[at + skip..];
            continue;
        }
        out.push_str(&rest[..at]);
        out.push_str("[filtered]");
        rest = &tail[token_len..];
    }
    out
}

fn is_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+' | '/' | '=')
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn filler_empty_and_unknown_kind_are_refused() {
        assert!(report("test", "Scan returned nothing and I expected the list.").is_err());
        assert!(report("Scan failed", "todo").is_err());
        assert!(report("  ", "Scan returned nothing and I expected the list.").is_err());
        assert!(Feedback::try_new(
            "Scan failed",
            "nope",
            "blocked",
            "Scan returned nothing and I expected the list.",
            None,
            FeedbackSource::Cli,
        )
        .is_err());
        assert!(report(
            &"x".repeat(201),
            "Scan returned nothing and I expected the list."
        )
        .is_err());
    }

    #[test]
    fn the_envelope_keeps_the_fields_and_drops_email_home_and_tokens() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/ada".to_owned());
        let description = format!(
            "Called scan on {home}/skills. ada@example.com Bearer abcdefghijklmnop ghp_abcdefghijklmnopqrstuvwxyz /Users/other/proj"
        );
        let feedback = report("Scan failed for this task", &description).unwrap();
        let transport = sentry::test::TestTransport::new();
        let client = Client::with_options(
            sentry::ClientOptions::new()
                .dsn("https://public@example.invalid/1")
                .transport(transport.clone())
                .release("skill-studio@test"),
        );
        let id = deliver(&feedback, &client).unwrap();
        let envelopes = transport.fetch_and_clear_envelopes();
        assert_eq!(envelopes.len(), 1);
        let mut bytes = Vec::new();
        envelopes[0].to_writer(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("\"type\":\"feedback\""), "{text}");
        assert!(text.contains(&id), "{text}");
        assert!(text.contains("\"source\":\"mcp_agent\""), "{text}");
        assert!(text.contains("\"feedback.kind\":\"broken\""), "{text}");
        assert!(text.contains("\"feedback.impact\":\"blocked\""), "{text}");
        assert!(text.contains("\"feedback.tool\":\"scan\""), "{text}");
        assert!(text.contains("\"surface\":\"mcp\""), "{text}");
        assert!(text.contains("\"ip_address\":null"), "{text}");
        assert!(text.contains("skill-studio@test"), "{text}");
        assert!(!text.contains("ada@example.com"), "{text}");
        assert!(!text.contains("abcdefghijklmnop"), "{text}");
        assert!(!text.contains("ghp_abcdefghijklmnopqrstuvwxyz"), "{text}");
        assert!(!text.contains("/Users/other"), "{text}");
        if home.len() > 1 {
            assert!(!text.contains(&home), "{text}");
        }
        assert!(!text.contains("\"email\""), "{text}");
    }
}
