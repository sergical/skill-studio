//! pi transcript parsing: `~/.pi/agent/sessions/**/*.jsonl`. Like Codex, a pi
//! line doesn't repeat its session id or project path - those are stated
//! once, in the file's first `session` header line - so parsing threads a
//! [`TranscriptContext`] through the whole file (see `docs/agent-skill-
//! conventions.md` "Skill uses" for the record shapes). pi has no skill
//! tool: every use is either the user's typed `<skill>` block or a file read.

use chrono::{DateTime, Utc};

use crate::identity::AgentId;
use crate::skill_uses::{
    push_shell_reads, push_use, skill_name_from_read_path, SkillInvocation, SkillTrigger,
    TranscriptContext,
};

/// Fast-path substrings a line must contain before it's worth a full JSON
/// parse.
const SESSION_MARKER: &str = "\"session\"";
const SKILL_BLOCK_MARKER: &str = "<skill name=";
const SKILL_MD_MARKER: &str = "SKILL.md";

/// The name in a user `<skill name="X" location="P">...` block, or `None`
/// when `text` doesn't open with that exact shape (a literal `/skill:X`
/// command, which pi did not load, must not match).
fn parse_user_skill_block(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("<skill name=\"")?;
    let end = rest.find('"')?;
    let name = &rest[..end];
    if name.is_empty() || name.contains('\n') {
        return None;
    }
    rest[end + 1..].starts_with(" location=\"").then_some(name)
}

/// The text items in a user message's `content`: each item's `text` when
/// `content` is an array of `{"type":"text","text":..}` items, or `content`
/// itself, treated as one text item, when it's a plain string.
fn content_texts(content: &serde_json::Value) -> Vec<&str> {
    if let Some(text) = content.as_str() {
        return vec![text];
    }
    let Some(items) = content.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| item.get("type").and_then(|v| v.as_str()) == Some("text"))
        .filter_map(|item| item.get("text").and_then(|v| v.as_str()))
        .collect()
}

/// A tool call's `arguments`, parsed: the value as-is, or (when it's a JSON
/// string) that string parsed as JSON.
fn tool_call_arguments(value: &serde_json::Value) -> Option<serde_json::Value> {
    match value.as_str() {
        Some(raw) => serde_json::from_str(raw).ok(),
        None => Some(value.clone()),
    }
}

/// Parses one pi session transcript's text (newline-delimited JSON) into
/// skill uses: a `User` use per user `<skill name="X" location="P">` block,
/// and a `FileRead` use per `read` or `bash` assistant tool call that reads a
/// skill's `SKILL.md`. `context` carries the session id and project path
/// across calls (see the module doc); a `session` header only sets it the
/// first time it's seen. Never panics: a malformed line, or one missing a
/// `timestamp`, is skipped rather than failing the whole file.
pub fn parse_pi_uses(text: &str, context: &mut TranscriptContext) -> Vec<SkillInvocation> {
    parse_pi_uses_checked(text, context, &mut 0)
}

/// Parses history and counts corrupt JSON records without parsing a record twice.
pub fn parse_pi_uses_checked(
    text: &str,
    context: &mut TranscriptContext,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    let mut out = Vec::new();

    for line in text.lines() {
        let Some(record) = super::checked_history_line(
            line,
            &[SESSION_MARKER, SKILL_BLOCK_MARKER, SKILL_MD_MARKER],
            invalid,
        ) else {
            continue;
        };
        let record_type = record.get("type").and_then(|v| v.as_str());

        if record_type == Some("session") {
            if context.session.is_none() {
                if let Some(id) = record.get("id").and_then(|v| v.as_str()) {
                    if !id.is_empty() {
                        context.session = Some(id.to_string());
                    }
                }
                if let Some(cwd) = record.get("cwd").and_then(|v| v.as_str()) {
                    if !cwd.is_empty() {
                        context.project_path = Some(cwd.to_string());
                    }
                }
            }
            continue;
        }
        if record_type != Some("message") {
            continue;
        }

        let before = out.len();
        let at = DateTime::<Utc>::UNIX_EPOCH;

        let Some(message) = record.get("message") else {
            continue;
        };
        let role = message.get("role").and_then(|v| v.as_str());
        let Some(content) = message.get("content") else {
            continue;
        };

        match role {
            Some("user") => {
                for item in content_texts(content) {
                    if let Some(name) = parse_user_skill_block(item) {
                        push_use(&mut out, context, AgentId::PI, name, SkillTrigger::User, at);
                    }
                }
            }
            Some("assistant") => {
                let Some(items) = content.as_array() else {
                    continue;
                };
                for item in items {
                    if item.get("type").and_then(|v| v.as_str()) != Some("toolCall") {
                        continue;
                    }
                    let name = item.get("name").and_then(|v| v.as_str());
                    let Some(arguments) = item.get("arguments") else {
                        continue;
                    };
                    let Some(arguments) = tool_call_arguments(arguments) else {
                        continue;
                    };
                    match name {
                        Some("read") => {
                            let Some(path) = arguments.get("path").and_then(|v| v.as_str()) else {
                                continue;
                            };
                            if let Some(skill) =
                                skill_name_from_read_path(path, context.project_path.as_deref())
                            {
                                push_use(
                                    &mut out,
                                    context,
                                    AgentId::PI,
                                    &skill,
                                    SkillTrigger::FileRead,
                                    at,
                                );
                            }
                        }
                        Some("bash") => {
                            let Some(command) = arguments.get("command").and_then(|v| v.as_str())
                            else {
                                continue;
                            };
                            push_shell_reads(&mut out, context, AgentId::PI, [command], at);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        super::validate_invocation_timestamp(&mut out, before, &record, invalid);
    }

    out
}
