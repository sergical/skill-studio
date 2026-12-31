//! PR creation evidence in local transcripts. Keep call IDs inside the reader.
//! The opt-in answer omits even the ordinary session prompt and file path.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use super::{
    history_start, listing_scopes, read_claude_sessions, read_codex_sessions, resolve_name,
    AgentId, CoreError, ListingRequest, OpContext, Operation, ParsedSession, RootScope, Runtime,
    SkillSessionsRequest, DEFAULT_SESSIONS, MAX_SESSIONS,
};
use crate::skill_uses::{codex::command_from_function_call_args, shell_segments, HISTORY_DAYS};
use crate::view::ViewList;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
/// What the matched tool result establishes.
pub enum Status {
    /// The tool reported a new pull request.
    Confirmed,
    /// The tool reported an error or returned an existing pull request.
    Failed,
    #[default]
    /// No conclusive result was recorded.
    Unknown,
}

#[derive(Debug, Serialize)]
/// One call in a local transcript.
pub struct Attempt {
    /// Agent that made the call.
    pub harness: AgentId,
    /// One-based position among this agent's sessions, newest file first.
    pub session: usize,
    /// Evidence from this call only.
    pub status: Status,
    /// First uses in file order, stopping at the call, not its result.
    pub skills_before: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
/// Local PR attempts and the files covered by this read.
pub struct Report {
    /// File modification window in days.
    pub history_days: u32,
    /// Maximum sessions selected per agent.
    pub limit_per_agent: usize,
    /// Selected sessions, including those with no attempts.
    pub sessions_read: BTreeMap<AgentId, usize>,
    /// New pull requests confirmed.
    pub confirmed: usize,
    /// Attempts known to have failed.
    pub failed: usize,
    /// Attempts without a conclusive result.
    pub unknown: usize,
    /// Calls by agent, newest session first, in file order within each session.
    pub attempts: Vec<Attempt>,
}

impl crate::ops::Outcome for Report {
    const LISTS: &'static [ViewList<'static>] = &[ViewList::new("/attempts", &[""])];
}

/// Read the same files and apply the same project and history limits as sessions.
pub fn report(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SkillSessionsRequest,
) -> Result<Report, CoreError> {
    rt.run(Operation::SkillSessions, ctx, || {
        let scopes = listing_scopes(
            rt,
            &ListingRequest {
                project_path: req.project_path.clone(),
                ..ListingRequest::default()
            },
        )?;
        let project = match scopes.last() {
            Some(RootScope::Project(p)) => Some(p.0.as_path()),
            _ => None,
        };
        let _guard = rt.ports.history.guard_read_data_folder()?;
        let since = history_start(rt.ports.clock.now());
        let limit = req
            .sessions
            .unwrap_or(DEFAULT_SESSIONS)
            .clamp(1, MAX_SESSIONS);
        let mut report = Report {
            history_days: HISTORY_DAYS,
            limit_per_agent: limit,
            ..Report::default()
        };
        report.add(
            AgentId::CLAUDE_CODE,
            read_claude_sessions(rt, ctx, project, since, limit, true)?,
        );
        report.add(
            AgentId::CODEX,
            read_codex_sessions(rt, ctx, project, since, limit, true)?,
        );
        for attempt in &report.attempts {
            match attempt.status {
                Status::Confirmed => report.confirmed += 1,
                Status::Failed => report.failed += 1,
                Status::Unknown => report.unknown += 1,
            }
        }
        Ok(report)
    })
}

impl Report {
    fn add(&mut self, agent: &'static str, sessions: Vec<ParsedSession>) {
        self.sessions_read.insert(agent.into(), sessions.len());
        // Forked files can repeat calls. Deduplicate only within the selected
        // sessions, preferring a copy that also has a conclusive result.
        let mut seen = BTreeMap::<String, usize>::new();
        for (index, session) in sessions.into_iter().enumerate() {
            let Some(calls) = session.actions else {
                continue;
            };
            let mut uses = session.uses.iter().enumerate().peekable();
            let mut skills = Vec::new();
            let mut names = BTreeSet::new();
            for call in calls.ordered {
                while let Some((_, usage)) = uses.next_if(|(i, _)| *i < call.prefix) {
                    let listed = session.listing.iter().flatten().map(|(n, _)| n.as_str());
                    let name = resolve_name(&usage.skill, listed);
                    if name
                        .chars()
                        .all(|c| c.is_alphanumeric() || "-_.:".contains(c))
                        && names.insert(name.clone())
                    {
                        skills.push(name);
                    }
                }
                if let Some(&i) = seen.get(&call.id) {
                    if self.attempts[i].status == Status::Unknown {
                        self.attempts[i].status = call.status;
                    }
                    continue;
                }
                seen.insert(call.id, self.attempts.len());
                self.attempts.push(Attempt {
                    harness: agent.into(),
                    session: index + 1,
                    status: call.status,
                    skills_before: skills.clone(),
                });
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Tool {
    Gh,
    T3,
}

#[derive(Debug, Clone)]
struct Call {
    id: String,
    tool: Tool,
    prefix: usize,
    status: Status,
}

/// Call order is independent of result order.
#[derive(Debug, Clone, Default)]
pub struct Calls {
    ordered: Vec<Call>,
    pending: BTreeMap<String, usize>,
}

impl Calls {
    pub(super) fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn filter_uses(&mut self, retained: impl Fn(usize) -> usize) {
        for call in &mut self.ordered {
            call.prefix = retained(call.prefix);
        }
    }

    fn start(&mut self, id: &Value, tool: Tool, prefix: usize) {
        let Some(id) = id.as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        self.pending.insert(id.to_owned(), self.ordered.len());
        self.ordered.push(Call {
            id: id.to_owned(),
            tool,
            prefix,
            status: Status::Unknown,
        });
    }

    pub(crate) fn claude_call(&mut self, block: &Value, prefix: usize) {
        let id = &block["id"];
        match block["name"].as_str() {
            Some("Bash") if block["input"]["command"].as_str().is_some_and(gh_create) => {
                self.start(id, Tool::Gh, prefix);
            }
            Some("mcp__t3_code__pull_request_create") => self.start(id, Tool::T3, prefix),
            _ => {}
        }
    }

    pub(super) fn codex(&mut self, p: &Value, prefix: usize) {
        let id = &p["call_id"];
        match p["type"].as_str() {
            Some("function_call_output" | "custom_tool_call_output") => {
                self.result(id, &p["output"], false);
            }
            Some("function_call") => match p["name"].as_str() {
                Some("exec_command" | "shell") => {
                    let args = p["arguments"]
                        .as_str()
                        .and_then(|s| serde_json::from_str(s).ok());
                    if args
                        .as_ref()
                        .and_then(command_from_function_call_args)
                        .as_deref()
                        .is_some_and(gh_create)
                    {
                        self.start(id, Tool::Gh, prefix);
                    }
                }
                Some("mcp__t3_code__pull_request_create") => self.start(id, Tool::T3, prefix),
                Some("pull_request_create") if p["namespace"] == "mcp__t3_code" => {
                    self.start(id, Tool::T3, prefix);
                }
                _ => {}
            },
            Some("custom_tool_call") if p["name"] == "exec" => {
                let input = p["input"].as_str().unwrap_or_default().trim();
                if input.starts_with("text(await tools.mcp__t3_code__pull_request_create(") {
                    self.start(id, Tool::T3, prefix);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn result(&mut self, id: &Value, content: &Value, error: bool) {
        let Some(index) = id.as_str().and_then(|id| self.pending.remove(id)) else {
            return;
        };
        let call = &mut self.ordered[index];
        let text = content
            .as_str()
            .or_else(|| content[0]["text"].as_str())
            .unwrap_or_default()
            .trim();
        call.status = if error {
            Status::Failed
        } else {
            match call.tool {
                Tool::Gh => gh_status(text),
                Tool::T3 => t3_status(text),
            }
        };
    }
}

fn gh_create(command: &str) -> bool {
    let command = command.trim();
    let mut words = command.split_ascii_whitespace();
    words.next().and_then(|s| s.rsplit('/').next()) == Some("gh")
        && words.next() == Some("pr")
        && words.next() == Some("create")
        && !words.any(|w| matches!(w, "--dry-run" | "--web" | "-w"))
        && shell_segments(command).len() == 1
}

fn pr_url(text: &str) -> bool {
    let Some(path) = text.strip_prefix("https://github.com/") else {
        return false;
    };
    let mut parts = path.split('/');
    let valid = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    parts.next().is_some_and(valid)
        && parts.next().is_some_and(valid)
        && parts.next() == Some("pull")
        && parts
            .next()
            .is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0))
        && parts.next().is_none()
}

fn gh_status(text: &str) -> Status {
    // Claude returns plain stdout. Codex wraps it in process metadata.
    if let Ok(result) = serde_json::from_str::<Value>(text) {
        let exit = result
            .get("exit_code")
            .unwrap_or(&result["metadata"]["exit_code"]);
        return match exit.as_i64() {
            Some(0) if result["output"].as_str().is_some_and(|s| pr_url(s.trim())) => {
                Status::Confirmed
            }
            Some(n) if n != 0 => Status::Failed,
            _ => Status::Unknown,
        };
    }
    let stdout = if let Some((header, output)) = text.split_once("\nOutput:") {
        let code = header.lines().find_map(|l| {
            l.strip_prefix("Process exited with code ")?
                .parse::<i32>()
                .ok()
        });
        match code {
            Some(0) => output.trim(),
            Some(_) => return Status::Failed,
            None => return Status::Unknown,
        }
    } else {
        text
    };
    if pr_url(stdout) {
        Status::Confirmed
    } else {
        Status::Unknown
    }
}

fn t3_status(text: &str) -> Status {
    let text = text
        .strip_prefix("Wall time: ")
        .and_then(|s| s.split_once(" seconds\nOutput:\n"))
        .map_or(text, |(_, body)| body);
    let Ok(result) = serde_json::from_str::<Value>(text) else {
        return Status::Unknown;
    };
    if result["isError"] == true {
        return Status::Failed;
    }
    let data = result.get("structuredContent").unwrap_or(&result);
    match data["created"].as_bool() {
        Some(true) if data["url"].as_str().is_some_and(pr_url) => Status::Confirmed,
        Some(false) => Status::Failed,
        _ => Status::Unknown,
    }
}
