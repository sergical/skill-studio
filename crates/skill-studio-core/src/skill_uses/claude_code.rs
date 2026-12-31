//! Claude Code transcript parsing: `~/.claude/projects/<project>/*.jsonl`
//! and `~/.claude/projects/<project>/<session>/subagents/*.jsonl`. Unlike
//! Codex, a Claude Code line repeats its `cwd` and `sessionId` on every
//! record, so no [`TranscriptContext`] is threaded across lines - each line
//! is self-contained (see `docs/agent-skill-conventions.md` "Skill uses" for
//! the record shapes).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use crate::skill_uses::{
    skill_name_from_skill_md_path, skill_names_read_by_shell, SkillInvocation, SkillTrigger,
};

/// Fast-path substrings a line must contain before it's worth a full JSON
/// parse: a `Skill` `tool_use`, a typed command block, or a `SKILL.md` path
/// (a `Read` or `Bash` file read).
pub(crate) const SKILL_TOOL_MARKER: &str = "\"Skill\"";
pub(crate) const COMMAND_MARKER: &str = "<command-name>";
pub(crate) const SKILL_MD_MARKER: &str = "SKILL.md";

/// A client-local command result points back to its typed slash-command row.
pub const LOCAL_COMMAND_MARKER: &str = "local_command";

/// The parent record key of a confirmed local command, using the same
/// session/UUID identity as the usage index.
pub fn local_command_parent(record: &serde_json::Value) -> Option<String> {
    if record["type"] != "system" || record["subtype"] != LOCAL_COMMAND_MARKER {
        return None;
    }
    let is_result = record["commandRun"]["command"].is_string()
        || record["content"]
            .as_str()
            .is_some_and(|text| text.starts_with("<local-command-stdout>"));
    is_result
        .then(|| record_key(record, "parentUuid"))
        .flatten()
}

fn record_key(record: &serde_json::Value, id_field: &str) -> Option<String> {
    let id = record[id_field].as_str().filter(|id| !id.is_empty())?;
    let session = record["sessionId"].as_str().unwrap_or("");
    Some(format!("{session}/{id}"))
}

/// A typed command and its local result arrive on separate lines.
#[derive(Debug, Default)]
pub(crate) struct ClaudeCommands {
    typed: BTreeMap<String, usize>,
    local: BTreeSet<usize>,
}

impl ClaudeCommands {
    pub(crate) fn retained(&self, prefix: usize) -> usize {
        prefix - self.local.range(..prefix).count()
    }

    pub(crate) fn finish(self, uses: &mut Vec<SkillInvocation>) {
        if self.local.is_empty() {
            return;
        }
        let mut index = 0;
        uses.retain(|_| {
            index += 1;
            !self.local.contains(&(index - 1))
        });
    }
}

/// Parses one Claude Code transcript's text (newline-delimited JSON) into
/// skill uses: an `Agent` use per `Skill` `tool_use` block, a `User` use per
/// typed slash command line, and a `FileRead` use per `Read` or `Bash`
/// `tool_use` block that reads a skill's `SKILL.md` directly. Never panics: a
/// malformed line, a missing timestamp, or an unrecognized shape is skipped
/// rather than failing the whole file.
pub fn parse_claude_code_uses(text: &str) -> Vec<SkillInvocation> {
    parse_claude_code_uses_checked(text, &mut 0)
}

/// Parses history and counts corrupt JSON records without parsing a record twice.
pub fn parse_claude_code_uses_checked(text: &str, invalid: &mut usize) -> Vec<SkillInvocation> {
    let mut out = Vec::new();
    let mut commands = ClaudeCommands::default();
    append_uses(text, &mut out, invalid, &mut commands, None);
    commands.finish(&mut out);
    out
}

pub(crate) fn markers(actions: bool) -> &'static [&'static str] {
    const SKILLS: &[&str] = &[
        SKILL_TOOL_MARKER,
        COMMAND_MARKER,
        SKILL_MD_MARKER,
        LOCAL_COMMAND_MARKER,
    ];
    if actions {
        &[
            "\"tool_use\"",
            "\"tool_result\"",
            COMMAND_MARKER,
            LOCAL_COMMAND_MARKER,
        ]
    } else {
        SKILLS
    }
}

pub(crate) fn append_uses(
    text: &str,
    out: &mut Vec<SkillInvocation>,
    invalid: &mut usize,
    commands: &mut ClaudeCommands,
    mut calls: Option<&mut crate::skill_sessions::actions::Calls>,
) {
    let markers = markers(calls.is_some());
    for line in text.lines() {
        let Some(record) = super::checked_history_line(line, markers, invalid) else {
            continue;
        };
        if let Some(parent) = local_command_parent(&record) {
            if let Some(index) = commands.typed.remove(&parent) {
                commands.local.insert(index);
            }
            continue;
        }
        let before = out.len();
        let at = DateTime::<Utc>::UNIX_EPOCH;
        let project_path = record
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(std::string::ToString::to_string);
        let session = record
            .get("sessionId")
            .and_then(|v| v.as_str())
            .map(std::string::ToString::to_string);

        let record_type = record.get("type").and_then(|v| v.as_str());
        let push = |out: &mut Vec<SkillInvocation>, skill: &str, trigger: SkillTrigger| {
            out.push(SkillInvocation {
                skill: skill.to_string(),
                harness: crate::identity::AgentId::CLAUDE_CODE.to_string(),
                trigger,
                at,
                project_path: project_path.clone(),
                session: session.clone(),
                use_session: None,
            });
        };

        if record_type == Some("assistant") {
            let Some(content) = record
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_array())
            else {
                continue;
            };
            for block in content {
                if block.get("type").and_then(|v| v.as_str()) != Some("tool_use") {
                    continue;
                }
                if let Some(calls) = calls.as_deref_mut() {
                    calls.claude_call(block, out.len(), &record["timestamp"]);
                }
                let tool_name = block.get("name").and_then(|v| v.as_str());
                let input = block.get("input");
                match tool_name {
                    Some("Skill") => {
                        let Some(skill) = input
                            .and_then(|i| i.get("skill"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                        else {
                            *invalid += 1;
                            continue;
                        };
                        push(out, skill, SkillTrigger::Agent);
                    }
                    Some("Read") => {
                        let Some(file_path) = input
                            .and_then(|i| i.get("file_path"))
                            .and_then(|v| v.as_str())
                        else {
                            continue;
                        };
                        let Some(name) = skill_name_from_skill_md_path(file_path) else {
                            continue;
                        };
                        push(out, name, SkillTrigger::FileRead);
                    }
                    Some("Bash") => {
                        let Some(command) = input
                            .and_then(|i| i.get("command"))
                            .and_then(|v| v.as_str())
                        else {
                            continue;
                        };
                        for name in skill_names_read_by_shell(command) {
                            push(out, name, SkillTrigger::FileRead);
                        }
                    }
                    _ => {}
                }
            }
        } else if record_type == Some("user") {
            if let Some(calls) = calls.as_deref_mut() {
                for block in record["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if block["type"] == "tool_result" {
                        calls.result(
                            &block["tool_use_id"],
                            &block["content"],
                            block["is_error"] == true,
                        );
                    }
                }
            }
            if record.get("isMeta").and_then(serde_json::Value::as_bool) == Some(true) {
                continue;
            }
            let Some(content) = record
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_str())
            else {
                continue;
            };
            let trimmed = content.trim_start();
            if !trimmed.starts_with("<command-message>") && !trimmed.starts_with("<command-name>") {
                continue;
            }
            let Some(start) = content.find("<command-name>") else {
                continue;
            };
            let after_open = &content[start + "<command-name>".len()..];
            let Some(end) = after_open.find("</command-name>") else {
                continue;
            };
            let name = after_open[..end]
                .strip_prefix('/')
                .unwrap_or(&after_open[..end]);
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            push(out, name, SkillTrigger::User);
        }
        super::validate_invocation_timestamp(out, before, &record, invalid);
        if record_type == Some("user") && out.len() > before {
            if let Some(key) = record_key(&record, "uuid") {
                commands.typed.insert(key, before);
            }
        }
    }
}
