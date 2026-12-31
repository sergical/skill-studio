//! PR creation evidence in local transcripts. Keep call IDs inside the reader.
//! The opt-in answer omits even the ordinary session prompt and file path.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use super::{
    history_start, listing_scopes, read_claude_sessions, read_codex_sessions, resolve_name,
    AgentId, CoreError, ListingRequest, OpContext, Operation, ParsedSession, RootScope, Runtime,
    SkillSessionsRequest, DEFAULT_SESSIONS, MAX_SESSIONS,
};
use crate::skill_uses::{
    codex::{command_from_function_call_args, exec_input_literals},
    shell_segments, HISTORY_DAYS,
};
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
/// Coverage of an optional rolling window, independent of file selection.
pub struct Window {
    /// Number of 24-hour periods ending now.
    pub days: u32,
    /// Distinct attempts excluded because the call time was missing or invalid.
    pub undated: usize,
}

#[derive(Debug, Default, Serialize)]
/// Local PR attempts and the files covered by this read.
pub struct Report {
    /// Forms of local evidence recognized.
    pub coverage: &'static str,
    /// File modification window in days.
    pub history_days: u32,
    /// Present only when filtering by call time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<Window>,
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
    /// Confirmed creations preceded by each skill, across both agents.
    pub confirmed_by_skill: BTreeMap<String, usize>,
    /// Calls by agent, newest session first, in file order within each session.
    pub attempts: Vec<Attempt>,
}

impl crate::ops::Outcome for Report {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/attempts", &[""]),
        ViewList::new("/confirmed_by_skill", &[]),
    ];
}

/// Read the same files and apply the same project and history limits as sessions.
pub fn report(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SkillSessionsRequest,
    days: Option<u32>,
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
        let now = rt.ports.clock.now();
        let since = history_start(now);
        let limit = req
            .sessions
            .unwrap_or(DEFAULT_SESSIONS)
            .clamp(1, MAX_SESSIONS);
        let mut report = Report {
            coverage:
                "Reads GitHub CLI and T3 calls. Complex scripts and shell chains can be missed.",
            history_days: HISTORY_DAYS,
            window: days.map(|days| Window { days, undated: 0 }),
            limit_per_agent: limit,
            ..Report::default()
        };
        report.add(
            AgentId::CLAUDE_CODE,
            read_claude_sessions(rt, ctx, project, since, limit, true)?,
            now,
        );
        report.add(
            AgentId::CODEX,
            read_codex_sessions(rt, ctx, project, since, limit, true)?,
            now,
        );
        for attempt in &report.attempts {
            match attempt.status {
                Status::Confirmed => {
                    report.confirmed += 1;
                    for skill in &attempt.skills_before {
                        *report.confirmed_by_skill.entry(skill.clone()).or_default() += 1;
                    }
                }
                Status::Failed => report.failed += 1,
                Status::Unknown => report.unknown += 1,
            }
        }
        Ok(report)
    })
}

impl Report {
    fn add(&mut self, agent: &'static str, sessions: Vec<ParsedSession>, now: DateTime<Utc>) {
        self.sessions_read.insert(agent.into(), sessions.len());
        // Forked files can repeat calls. Deduplicate only within the selected
        // sessions, preferring a copy that also has a conclusive result.
        let mut seen = BTreeMap::<String, usize>::new();
        let mut unique = Vec::<(Attempt, Option<DateTime<Utc>>)>::new();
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
                    let (attempt, at) = &mut unique[i];
                    // A later copy must not bring an old call into the window.
                    *at = match (*at, call.at) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                    if attempt.status == Status::Unknown {
                        attempt.status = call.status;
                    }
                    continue;
                }
                seen.insert(call.id, unique.len());
                unique.push((
                    Attempt {
                        harness: agent.into(),
                        session: index + 1,
                        status: call.status,
                        skills_before: skills.clone(),
                    },
                    call.at,
                ));
            }
        }
        // A fork may supply a missing call time or result. Filter only after
        // merging copies, without dropping skills loaded before the window.
        for (attempt, at) in unique {
            if let Some(window) = &mut self.window {
                let Some(at) = at else {
                    window.undated += 1;
                    continue;
                };
                if at < now - Duration::days(i64::from(window.days)) || at > now {
                    continue;
                }
            }
            self.attempts.push(attempt);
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
    at: Option<DateTime<Utc>>,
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

    fn start(&mut self, id: &Value, tool: Tool, prefix: usize, timestamp: &Value) {
        let Some(id) = id.as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        self.pending.insert(id.to_owned(), self.ordered.len());
        self.ordered.push(Call {
            id: id.to_owned(),
            tool,
            at: timestamp.as_str().and_then(|s| s.parse().ok()),
            prefix,
            status: Status::Unknown,
        });
    }

    pub(crate) fn claude_call(&mut self, block: &Value, prefix: usize, timestamp: &Value) {
        let id = &block["id"];
        match block["name"].as_str() {
            Some("Bash") if block["input"]["command"].as_str().is_some_and(gh_create) => {
                self.start(id, Tool::Gh, prefix, timestamp);
            }
            Some("mcp__t3_code__pull_request_create" | "mcp__t3-code__pull_request_create") => {
                self.start(id, Tool::T3, prefix, timestamp);
            }
            _ => {}
        }
    }

    pub(super) fn codex(&mut self, p: &Value, prefix: usize, timestamp: &Value) {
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
                        self.start(id, Tool::Gh, prefix, timestamp);
                    }
                }
                Some("mcp__t3_code__pull_request_create" | "mcp__t3-code__pull_request_create") => {
                    self.start(id, Tool::T3, prefix, timestamp);
                }
                Some("pull_request_create") if p["namespace"] == "mcp__t3_code" => {
                    self.start(id, Tool::T3, prefix, timestamp);
                }
                _ => {}
            },
            Some("custom_tool_call") if p["name"] == "exec" => {
                let input = p["input"].as_str().unwrap_or_default().trim();
                if let Some(tool) = script_tool(input) {
                    self.start(id, tool, prefix, timestamp);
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
        // Code mode sends a separate header before the printed result.
        let mut pieces = content
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["text"].as_str().or_else(|| item.as_str()));
        let first = content
            .as_str()
            .or_else(|| pieces.next())
            .unwrap_or_default()
            .trim();
        let text = if first.starts_with("Script completed")
            || (first.starts_with("Wall time: ") && first.lines().nth(1) == Some("Output:"))
        {
            first
                .split_once("\nOutput:")
                .map(|(_, body)| body.trim())
                .filter(|s| !s.is_empty())
                .or_else(|| pieces.next())
                .unwrap_or_default()
        } else {
            first
        };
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

// Only attribute a script's result to a single awaited tool. A literal
// mentioning the command elsewhere (for example in a PR body) is not a call.
fn script_tool(input: &str) -> Option<Tool> {
    #[allow(clippy::expect_used)]
    static CALL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:// @exec:[^\n]*\n\s*)?",
            r"(?:text\(\s*\(?|(?:const|let|var)\s+\w+\s*=\s*)?",
            r"await\s+tools\.(mcp__t3_code__pull_request_create|exec_command)\(\s*\{\s*"
        ))
        .expect("fixed tool call pattern")
    });
    let capture = CALL.captures(input)?;
    let args = &input[capture.get(0)?.end()..];
    if args.contains("await tools.") {
        return None;
    }
    if &capture[1] == "mcp__t3_code__pull_request_create" {
        return Some(Tool::T3);
    }
    let cmd = args
        .strip_prefix("cmd")
        .or_else(|| args.strip_prefix("\"cmd\""))?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    if !cmd.starts_with(['\'', '"', '`']) {
        return None;
    }
    exec_input_literals(cmd)
        .first()
        .filter(|s| gh_create(s))
        .map(|_| Tool::Gh)
}

fn gh_create(command: &str) -> bool {
    // Keep checking the command after a here-document. A fallback such
    // as `|| gh pr view` can print an existing URL and exit successfully.
    let command = command.trim();
    let mut lines = command.lines();
    let first = lines.next().unwrap_or_default();
    let without_body;
    let command = if let Some((_, delimiter)) = first.split_once("<<") {
        let marker = delimiter.trim().trim_matches(['\'', '"']);
        if marker.is_empty() || !lines.any(|line| line == marker) {
            return false;
        }
        without_body = std::iter::once(first)
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n");
        without_body.as_str()
    } else {
        command
    };
    let command = command.strip_suffix("2>&1").unwrap_or(command);
    let segments = shell_segments(command);
    let Some((last, before)) = segments.split_last() else {
        return false;
    };
    // Allow a working directory change or push before the final create.
    // A command after it could supply a different exit status or URL.
    let mut rest = command;
    for pair in before.chunks(2) {
        let [prefix, ""] = pair else { return false };
        if !prefix.trim_start().starts_with("cd ") && !prefix.trim_start().starts_with("git push ")
        {
            return false;
        }
        let Some(next) = rest[prefix.len()..].strip_prefix("&&") else {
            return false;
        };
        rest = next;
    }
    // The title or body can describe a flag without setting it.
    #[allow(clippy::expect_used)]
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"'[^']*'|"(?:\\.|[^"\\])*""#).expect("fixed shell quote pattern")
    });
    let unquoted = QUOTED.replace_all(last, "_");
    let mut words = unquoted.split_ascii_whitespace();
    words.next().and_then(|s| s.rsplit('/').next()) == Some("gh")
        && words.next() == Some("pr")
        && words.next() == Some("create")
        && !words.any(|w| matches!(w, "--dry-run" | "--web" | "-w"))
}

// gh can mix warnings and an agent hint into the output. The hint repeats
// the URL in a command. Only the line printed for the new PR counts.
fn gh_created(output: &str) -> bool {
    let mut found = false;
    let mut hint = false;
    for line in output.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if pr_url(line) && !found {
            found = true;
        } else if line.starts_with("hint:") {
            hint = true;
        } else if !(hint
            && (line.starts_with("gh event listen --resource ") || line.starts_with("- "))
            || [
                "Warning: ",
                "Shell cwd was reset to ",
                "To ",
                "remote:",
                "branch ",
                "Everything up-to-date",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
            || line.contains(" -> "))
        {
            return false;
        }
    }
    found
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
            Some(0) if result["output"].as_str().is_some_and(gh_created) => Status::Confirmed,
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
    if gh_created(stdout) {
        Status::Confirmed
    } else {
        Status::Unknown
    }
}

fn t3_status(text: &str) -> Status {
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
