//! Grok Build app transcript parsing: `~/.cursor/projects/<project>/agent-
//! transcripts/<session>/<session>.jsonl` and its `subagents/<id>.jsonl`
//! siblings. Unlike Claude Code and Codex, a line of the Grok Build app carries neither a
//! timestamp nor a session id - both come from outside the file (see the
//! host adapter and `docs/agent-skill-conventions.md` "Skill uses"). No
//! local transcript holds a skill tool call or a typed skill command, so the
//! only use this file finds is a file read.

use chrono::{DateTime, Utc};

use crate::identity::AgentId;
use crate::skill_uses::{
    push_shell_reads, push_use, skill_name_from_read_path, SkillInvocation, SkillTrigger,
    TranscriptContext,
};

/// Fast-path substring a line must contain before it's worth a full JSON
/// parse.
const SKILL_MD_MARKER: &str = "SKILL.md";

/// Parses one Grok Build app transcript's text (newline-delimited JSON) into
/// `FileRead` uses: an assistant `Read`/`ReadFile` `tool_use` that reads a
/// skill's `SKILL.md` directly, or a `Shell` `tool_use` whose command prints
/// one. A line with no `message` (the Grok Build app's own `{"status":..,"type":..}`
/// lines) is skipped, as is any non-assistant line. `at` is used for every
/// use, since Grok Build app transcript lines carry no time of their own. Never
/// panics: a malformed line is skipped rather than failing the whole file.
///
/// Parses history and counts corrupt JSON records without parsing a record twice.
pub fn parse_cursor_uses_checked(
    text: &str,
    context: &TranscriptContext,
    at: DateTime<Utc>,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    let mut out = Vec::new();

    for line in text.lines() {
        let Some(record) = super::checked_history_line(line, &[SKILL_MD_MARKER], invalid) else {
            continue;
        };
        if record.get("role").and_then(|v| v.as_str()) != Some("assistant") {
            continue;
        }
        let Some(items) = record
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        else {
            continue;
        };
        for item in items {
            if item.get("type").and_then(|v| v.as_str()) != Some("tool_use") {
                continue;
            }
            let name = item.get("name").and_then(|v| v.as_str());
            let Some(input) = item.get("input") else {
                continue;
            };
            match name {
                Some("Read" | "ReadFile") => {
                    let Some(path) = input.get("path").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if let Some(skill) =
                        skill_name_from_read_path(path, context.project_path.as_deref())
                    {
                        push_use(
                            &mut out,
                            context,
                            AgentId::GROK_BUILD,
                            &skill,
                            SkillTrigger::FileRead,
                            at,
                        );
                    }
                }
                Some("Shell") => {
                    let Some(command) = input.get("command").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    push_shell_reads(&mut out, context, AgentId::GROK_BUILD, [command], at);
                }
                _ => {}
            }
        }
    }

    out
}
