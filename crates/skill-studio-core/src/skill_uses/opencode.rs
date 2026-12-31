//! Pure parsing of `OpenCode`'s own session history rows into
//! [`SkillInvocation`]s. No I/O: the host reads the rows (from either the
//! `session_message`/v2 or the `part`/v1 schema) and hands them here.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::identity::AgentId;
use crate::skill_uses::{skill_name_from_skill_md_path, SkillInvocation, SkillTrigger};

/// One `session_message` row (`OpenCode` v2), as read by the host.
pub struct OpenCodeMessageRow<'a> {
    /// The owning session, used for [`SkillInvocation::session`].
    pub session_id: &'a str,
    /// The row's `type` column: `"skill"` or `"assistant"` matter here.
    pub kind: &'a str,
    /// The row's `time_created` column, epoch milliseconds.
    pub time_created: i64,
    /// The row's `data` column, JSON text.
    pub data: &'a str,
    /// `session_v2.directory`, or `session.directory` when there's no v2 row.
    pub directory: Option<&'a str>,
}

/// One `part` row (`OpenCode` v1 schema), as read by the host.
pub struct OpenCodePartRow<'a> {
    /// The owning session, used for [`SkillInvocation::session`].
    pub session_id: &'a str,
    /// The row's `time_created` column, epoch milliseconds.
    pub time_created: i64,
    /// The row's `data` column, JSON text.
    pub data: &'a str,
    /// `session.directory`.
    pub directory: Option<&'a str>,
}

/// A non-empty string at `key`, or `None` for a missing key, a non-string
/// value, or an empty string.
fn string_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|s| !s.is_empty())
}

/// `directory`, trimmed of the "no directory recorded" case (an empty
/// string is treated the same as absent).
fn project_path(directory: Option<&str>) -> Option<String> {
    directory
        .filter(|s| !s.is_empty())
        .map(std::string::ToString::to_string)
}

/// `ms` as a UTC timestamp, or `None` when it's out of range for
/// [`DateTime::from_timestamp_millis`].
fn timestamp(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// A tool item's `at`: `time.created` when it's an integer timestamp
/// `DateTime::from_timestamp_millis` accepts, else the row's own
/// `time_created`.
fn item_at(item: &Value, row_time_created: i64) -> Option<DateTime<Utc>> {
    match item
        .get("time")
        .and_then(|t| t.get("created"))
        .and_then(serde_json::Value::as_i64)
    {
        Some(ms) => timestamp(ms),
        None => timestamp(row_time_created),
    }
}

/// Parses one `session_message` row into zero or more uses: a `type =
/// 'skill'` row gives one `User` use; a `type = 'assistant'` row gives one
/// use per `skill` or `read` tool item in `data.content[]`. Never panics:
/// invalid JSON, a missing or non-string skill name, or a rejected
/// timestamp drops that item rather than the whole row.
pub fn parse_opencode_message(row: &OpenCodeMessageRow) -> Vec<SkillInvocation> {
    let Ok(data) = serde_json::from_str::<Value>(row.data) else {
        return Vec::new();
    };
    let project_path = project_path(row.directory);

    match row.kind {
        "skill" => {
            let Some(skill) = string_field(&data, "skill").or_else(|| string_field(&data, "name"))
            else {
                return Vec::new();
            };
            let Some(at) = timestamp(row.time_created) else {
                return Vec::new();
            };
            vec![SkillInvocation {
                skill: skill.to_string(),
                harness: AgentId::OPEN_CODE.to_string(),
                trigger: SkillTrigger::User,
                at,
                project_path,
                session: Some(row.session_id.to_string()),
                use_session: None,
            }]
        }
        "assistant" => {
            let Some(content) = data.get("content").and_then(|c| c.as_array()) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for item in content {
                if item.get("type").and_then(|v| v.as_str()) != Some("tool") {
                    continue;
                }
                let Some(tool_name) = item.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                if !matches!(tool_name, "skill" | "read") {
                    continue;
                }
                let state = item.get("state");
                if state.and_then(|s| s.get("status")).and_then(|v| v.as_str()) == Some("error") {
                    continue;
                }
                let Some(at) = item_at(item, row.time_created) else {
                    continue;
                };
                let input = state.and_then(|s| s.get("input"));

                let use_ = if tool_name == "skill" {
                    let Some(skill) = input
                        .and_then(|i| string_field(i, "id").or_else(|| string_field(i, "name")))
                    else {
                        continue;
                    };
                    SkillInvocation {
                        skill: skill.to_string(),
                        harness: AgentId::OPEN_CODE.to_string(),
                        trigger: SkillTrigger::Agent,
                        at,
                        project_path: project_path.clone(),
                        session: Some(row.session_id.to_string()),
                        use_session: None,
                    }
                } else {
                    let path = input
                        .and_then(|i| string_field(i, "path"))
                        .or_else(|| input.and_then(|i| string_field(i, "filePath")));
                    let Some(skill) = path.and_then(skill_name_from_skill_md_path) else {
                        continue;
                    };
                    SkillInvocation {
                        skill: skill.to_string(),
                        harness: AgentId::OPEN_CODE.to_string(),
                        trigger: SkillTrigger::FileRead,
                        at,
                        project_path: project_path.clone(),
                        session: Some(row.session_id.to_string()),
                        use_session: None,
                    }
                };
                out.push(use_);
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Parses one `part` row (`OpenCode` v1) into zero or one use: a `read` tool
/// on a known `SKILL.md` path gives a `FileRead`, a `skill` tool gives an
/// `Agent` use. Never panics.
pub fn parse_opencode_part(row: &OpenCodePartRow) -> Vec<SkillInvocation> {
    let Ok(data) = serde_json::from_str::<Value>(row.data) else {
        return Vec::new();
    };
    if data.get("type").and_then(|v| v.as_str()) != Some("tool") {
        return Vec::new();
    }
    let Some(tool) = data.get("tool").and_then(|v| v.as_str()) else {
        return Vec::new();
    };
    if !matches!(tool, "skill" | "read") {
        return Vec::new();
    }
    let state = data.get("state");
    if state.and_then(|s| s.get("status")).and_then(|v| v.as_str()) == Some("error") {
        return Vec::new();
    }
    let Some(at) = timestamp(row.time_created) else {
        return Vec::new();
    };
    let input = state.and_then(|s| s.get("input"));

    let (trigger, skill) = if tool == "read" {
        let path = input
            .and_then(|i| string_field(i, "filePath"))
            .or_else(|| input.and_then(|i| string_field(i, "path")));
        let Some(skill) = path.and_then(skill_name_from_skill_md_path) else {
            return Vec::new();
        };
        (SkillTrigger::FileRead, skill.to_string())
    } else {
        let Some(skill) =
            input.and_then(|i| string_field(i, "name").or_else(|| string_field(i, "id")))
        else {
            return Vec::new();
        };
        (SkillTrigger::Agent, skill.to_string())
    };

    vec![SkillInvocation {
        skill,
        harness: AgentId::OPEN_CODE.to_string(),
        trigger,
        at,
        project_path: project_path(row.directory),
        session: Some(row.session_id.to_string()),
        use_session: None,
    }]
}
