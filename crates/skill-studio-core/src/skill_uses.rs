//! Skill uses: records of a harness running a skill, read from that
//! harness's own session history, plus the per-skill counts the app shows.
//!
//! This module holds no filesystem access; a host adapter reads the raw
//! session history and hands this module the parsed records.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::discovery_sources::DiscoverySources;
use crate::project_repo::ProjectRepos;

pub(crate) mod claude_code;
pub(crate) mod codex;
mod cursor;
mod grok;
mod opencode;
mod pi;
pub use claude_code::{
    local_command_parent, parse_claude_code_uses, parse_claude_code_uses_checked,
    LOCAL_COMMAND_MARKER,
};
pub use codex::{codex_skill_name_from_package, parse_codex_uses, parse_codex_uses_checked};
pub use cursor::parse_cursor_uses_checked;
pub use grok::{parse_grok_uses, parse_grok_uses_checked};
pub use opencode::{
    parse_opencode_message, parse_opencode_part, OpenCodeMessageRow, OpenCodePartRow,
};
pub use pi::parse_pi_uses_checked;

/// History that was unavailable or skipped. A path may identify a root or a file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct UsageObservation {
    /// Root or transcript that could not be fully read.
    #[schemars(extend("x-untrusted" = true))]
    pub path: std::path::PathBuf,
    /// Why history was unavailable.
    #[schemars(extend("x-untrusted" = true))]
    pub reason: String,
}

/// Days of agent history Skill Studio counts. Claude Code deletes its
/// transcripts after 30 days by default, so older history is missing for
/// most people; counting it would make a number depend on how long each
/// agent happens to keep its logs.
pub const HISTORY_DAYS: u32 = 30;

/// The earliest use time Skill Studio counts, relative to `now`.
pub fn history_start(now: DateTime<Utc>) -> DateTime<Utc> {
    now - chrono::Duration::days(i64::from(HISTORY_DAYS))
}

/// Finds an ASCII transcript marker without decoding the rest of the record.
pub(crate) fn contains_marker(text: impl AsRef<[u8]>, marker: &str) -> bool {
    memchr::memmem::find(text.as_ref(), marker.as_bytes()).is_some()
}

fn checked_history_line(
    line: &str,
    markers: &[&str],
    invalid: &mut usize,
) -> Option<serde_json::Value> {
    if line.trim().is_empty() {
        return None;
    }
    if !markers.iter().any(|marker| contains_marker(line, marker)) {
        if serde_json::from_str::<serde::de::IgnoredAny>(line).is_err() {
            *invalid += 1;
        }
        return None;
    }
    if let Ok(record) = serde_json::from_str(line) {
        Some(record)
    } else {
        *invalid += 1;
        None
    }
}

fn validate_invocation_timestamp(
    uses: &mut Vec<SkillInvocation>,
    start: usize,
    record: &serde_json::Value,
    invalid: &mut usize,
) {
    if uses.len() == start {
        return;
    }
    let at = record
        .get("timestamp")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok());
    if let Some(at) = at {
        for invocation in &mut uses[start..] {
            invocation.at = at.with_timezone(&Utc);
        }
    } else {
        uses.truncate(start);
        *invalid += 1;
    }
}

/// Facts a transcript states once, in a header line, that later lines need.
/// The host keeps one per transcript file between refreshes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptContext {
    /// Session id from the header.
    pub session: Option<String>,
    /// Working folder from the header.
    pub project_path: Option<String>,
    /// When the session was forked. Lines at or before it were copied from
    /// the parent session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_at: Option<DateTime<Utc>>,
    /// Tool call ids that already gave a use. Some transcripts write one call
    /// on several lines.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub counted_calls: BTreeSet<String>,
}

/// How a skill use started.
#[derive(
    Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SkillTrigger {
    /// The user typed the skill's command.
    User,
    /// The model called a skill tool.
    Agent,
    /// The model read the skill's `SKILL.md` without a skill tool.
    FileRead,
}

/// One recorded skill use from a harness's own session history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillInvocation {
    /// The skill's name, as recorded by the harness (may carry a
    /// `prefix:base` plugin qualifier).
    pub skill: String,
    /// Which harness recorded this use - an [`AgentId`](crate::identity::AgentId)
    /// wire name, e.g. [`AgentId::CLAUDE_CODE`](crate::identity::AgentId::CLAUDE_CODE).
    #[serde(deserialize_with = "deserialize_harness")]
    pub harness: String,
    /// How the use started.
    pub trigger: SkillTrigger,
    /// When the use happened.
    pub at: DateTime<Utc>,
    /// The project directory the use happened in, if the harness recorded one.
    pub project_path: Option<String>,
    /// The harness's own session id, used to dedupe file reads. Not every
    /// harness records one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Session identity for CLI/MCP usage; desktop counts use the native session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_session: Option<String>,
}

/// Reads a saved agent id by any spelling as the id it has now.
pub fn deserialize_harness<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let raw = String::deserialize(deserializer)?;
    Ok(crate::identity::AgentId::current(&raw).to_owned())
}

/// Use counts by [`SkillTrigger`], over a rolling window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillTriggerCounts {
    /// Uses the user typed.
    pub user: u32,
    /// Uses the model called as a tool.
    pub agent: u32,
    /// Uses the model triggered by reading `SKILL.md` directly.
    pub file_read: u32,
}

/// One hour's worth of uses for one (harness, trigger, project) combination,
/// for the Activity page's hourly heatmap and day details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillUseHour {
    /// Whole hours since the Unix epoch, UTC.
    pub hour: u32,
    /// Which harness recorded these uses.
    pub harness: String,
    /// How these uses started.
    pub trigger: SkillTrigger,
    /// The project directory these uses happened in, if recorded; for a git
    /// worktree, its repository.
    pub project_path: Option<String>,
    /// Counted uses in this hour for this (harness, trigger, project).
    pub count: u32,
}

/// Per-skill use summary sent to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillInvocationStats {
    /// The skill's name.
    pub skill: String,
    /// Counted uses in the last 24 hours.
    pub last_24_hours: u32,
    /// Counted uses in the last 7 days.
    pub last_7_days: u32,
    /// Counted uses in the last 14 days.
    pub last_14_days: u32,
    /// Counted uses in the last 30 days: every use in the history.
    pub last_30_days: u32,
    /// The most recent use's timestamp in the last 30 days, RFC 3339.
    pub last_used: Option<String>,
    /// Use counts by full project path, over the last 30 days only. A git
    /// worktree counts as its repository.
    pub by_project_30_days: BTreeMap<String, u32>,
    /// Per-day use counts, "YYYY-MM-DD" (UTC), over the last 30 days.
    pub by_day: BTreeMap<String, u32>,
    /// Use counts by harness id, over the last 30 days only.
    pub by_harness_30_days: BTreeMap<String, u32>,
    /// Use counts by trigger, over the last 30 days only.
    pub by_trigger_30_days: SkillTriggerCounts,
    /// Hourly use buckets, grouped by (hour, harness, trigger, project),
    /// over the last 30 days.
    pub by_hour: Vec<SkillUseHour>,
}

/// Per-day use counts for the heatmap (date "YYYY-MM-DD" -> count), over
/// the last 30 days.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvocationHeatmap {
    /// Counted uses per day.
    pub days: BTreeMap<String, u32>,
}

/// Which recorded uses count toward [`skill_stats`] and [`skill_heatmap`].
pub struct SkillUseFilter<'a> {
    /// Installed skill names; a `User` or `FileRead` use whose skill isn't
    /// here (or isn't the `base` of a `prefix:base` name here) is dropped.
    pub known_skills: &'a BTreeSet<String>,
    /// Per-harness switches; a use whose harness is switched off is dropped.
    pub sources: &'a DiscoverySources,
    /// The project each recorded folder counts as.
    pub repos: &'a ProjectRepos,
}

/// True when `skill` is in `known_skills`, or is a `prefix:base` name whose
/// `base` (the part after the last `:`) is in `known_skills`.
fn is_known_skill(skill: &str, known_skills: &BTreeSet<String>) -> bool {
    if known_skills.contains(skill) {
        return true;
    }
    match skill.rsplit_once(':') {
        Some((_, base)) => known_skills.contains(base),
        None => false,
    }
}

/// The subset of `uses` that count under `filter` at `now`, applying the
/// enabled-harness, known-skill, file-read-dedupe, and history rules shared by
/// [`skill_stats`] and [`skill_heatmap`]. The history cut comes last, so a
/// resumed session still counts once, at its first load.
fn counted_uses<'a>(
    uses: impl IntoIterator<Item = &'a SkillInvocation>,
    filter: &SkillUseFilter,
    now: DateTime<Utc>,
) -> Vec<&'a SkillInvocation> {
    let candidates: Vec<&SkillInvocation> = uses
        .into_iter()
        .filter(|use_| filter.sources.is_enabled(&use_.harness))
        .filter(|use_| {
            use_.trigger == SkillTrigger::Agent || is_known_skill(&use_.skill, filter.known_skills)
        })
        .collect();

    let (file_reads, mut kept): (Vec<&SkillInvocation>, Vec<&SkillInvocation>) = candidates
        .into_iter()
        .partition(|use_| use_.trigger == SkillTrigger::FileRead);

    // File-read dedupe: keyed by (harness, session, skill). Drop a
    // `FileRead` when a counted `User` or `Agent` use shares its key.
    let non_file_read_keys: BTreeSet<(&str, &str, &str)> = kept
        .iter()
        .filter_map(|use_| {
            use_.session
                .as_deref()
                .map(|session| (use_.harness.as_str(), session, use_.skill.as_str()))
        })
        .collect();

    // Among the remaining file reads, keep only the earliest per key. A
    // `FileRead` with `session: None` is never deduped against anything.
    let mut earliest_file_read: BTreeMap<(&str, &str, &str), &SkillInvocation> = BTreeMap::new();
    for use_ in &file_reads {
        let Some(session) = use_.session.as_deref() else {
            kept.push(use_);
            continue;
        };
        let key = (use_.harness.as_str(), session, use_.skill.as_str());
        if non_file_read_keys.contains(&key) {
            continue;
        }
        earliest_file_read
            .entry(key)
            .and_modify(|earliest| {
                if use_.at < earliest.at {
                    *earliest = use_;
                }
            })
            .or_insert(use_);
    }
    kept.extend(earliest_file_read.into_values());

    let start = history_start(now);
    kept.retain(|use_| use_.at >= start);
    kept
}

/// Per-skill use totals over the last 30 days of `uses`, with the rolling
/// windows (24h/7d/14d/30d) computed relative to `now` rather than the wall
/// clock. Output is sorted by skill name.
pub fn skill_stats<'a>(
    uses: impl IntoIterator<Item = &'a SkillInvocation>,
    filter: &SkillUseFilter,
    now: DateTime<Utc>,
) -> Vec<SkillInvocationStats> {
    struct Acc {
        last_24_hours: u32,
        last_7_days: u32,
        last_14_days: u32,
        last_30_days: u32,
        last_used: Option<DateTime<Utc>>,
        by_project_30_days: BTreeMap<String, u32>,
        by_day: BTreeMap<String, u32>,
        by_harness_30_days: BTreeMap<String, u32>,
        by_trigger_30_days: SkillTriggerCounts,
        by_hour: BTreeMap<(u32, String, SkillTrigger, Option<String>), u32>,
    }

    let cutoff_24h = now - chrono::Duration::hours(24);
    let cutoff_7 = now - chrono::Duration::days(7);
    let cutoff_14 = now - chrono::Duration::days(14);
    let mut by_skill: BTreeMap<String, Acc> = BTreeMap::new();

    for use_ in counted_uses(uses, filter, now) {
        let acc = by_skill.entry(use_.skill.clone()).or_insert(Acc {
            last_24_hours: 0,
            last_7_days: 0,
            last_14_days: 0,
            last_30_days: 0,
            last_used: None,
            by_project_30_days: BTreeMap::new(),
            by_day: BTreeMap::new(),
            by_harness_30_days: BTreeMap::new(),
            by_trigger_30_days: SkillTriggerCounts::default(),
            by_hour: BTreeMap::new(),
        });
        if use_.at >= cutoff_24h {
            acc.last_24_hours += 1;
        }
        if use_.at >= cutoff_7 {
            acc.last_7_days += 1;
        }
        if use_.at >= cutoff_14 {
            acc.last_14_days += 1;
        }
        if acc.last_used.is_none_or(|last| use_.at > last) {
            acc.last_used = Some(use_.at);
        }
        acc.last_30_days += 1;
        let recorded = use_.project_path.as_deref();
        let project = recorded.map(|folder| filter.repos.project_of(folder).to_owned());
        if let Some(project) = &project {
            *acc.by_project_30_days.entry(project.clone()).or_insert(0) += 1;
        }
        *acc.by_harness_30_days
            .entry(use_.harness.clone())
            .or_insert(0) += 1;
        match use_.trigger {
            SkillTrigger::User => acc.by_trigger_30_days.user += 1,
            SkillTrigger::Agent => acc.by_trigger_30_days.agent += 1,
            SkillTrigger::FileRead => acc.by_trigger_30_days.file_read += 1,
        }
        let day = use_.at.format("%Y-%m-%d").to_string();
        *acc.by_day.entry(day).or_insert(0) += 1;
        let hour = (use_.at.timestamp() / 3600) as u32;
        let key = (hour, use_.harness.clone(), use_.trigger, project);
        *acc.by_hour.entry(key).or_insert(0) += 1;
    }

    by_skill
        .into_iter()
        .map(|(skill, acc)| SkillInvocationStats {
            skill,
            last_24_hours: acc.last_24_hours,
            last_7_days: acc.last_7_days,
            last_14_days: acc.last_14_days,
            last_30_days: acc.last_30_days,
            last_used: acc.last_used.map(|at| at.to_rfc3339()),
            by_project_30_days: acc.by_project_30_days,
            by_day: acc.by_day,
            by_harness_30_days: acc.by_harness_30_days,
            by_trigger_30_days: acc.by_trigger_30_days,
            by_hour: acc
                .by_hour
                .into_iter()
                .map(
                    |((hour, harness, trigger, project_path), count)| SkillUseHour {
                        hour,
                        harness,
                        trigger,
                        project_path,
                        count,
                    },
                )
                .collect(),
        })
        .collect()
}

/// Per-day use counts over the last 30 days, relative to `now`.
pub fn skill_heatmap<'a>(
    uses: impl IntoIterator<Item = &'a SkillInvocation>,
    filter: &SkillUseFilter,
    now: DateTime<Utc>,
) -> InvocationHeatmap {
    let mut result = BTreeMap::new();
    for use_ in counted_uses(uses, filter, now) {
        let day = use_.at.format("%Y-%m-%d").to_string();
        *result.entry(day).or_insert(0) += 1;
    }
    InvocationHeatmap { days: result }
}

/// The skill name in a path that ends `/skills/<name>/SKILL.md` or
/// `/skill/<name>/SKILL.md`. Used to recognize a plain file read of a
/// skill's own doc as a use of that skill.
pub fn skill_name_from_skill_md_path(path: &str) -> Option<&str> {
    let segments: Vec<&str> = path.split('/').collect();
    let len = segments.len();
    if len < 3 || segments[len - 1] != "SKILL.md" {
        return None;
    }
    let name = segments[len - 2];
    // A shell variable or glob (`skills/$s/SKILL.md`) names no skill.
    if name.is_empty() || name == "." || name == ".." || name.contains(['$', '*', '?', '{', '[']) {
        return None;
    }
    match segments[len - 3] {
        "skills" | "skill" => Some(name),
        _ => None,
    }
}

/// The skill name a relative-or-absolute `read` path names, resolving a
/// relative path against `cwd` first (pi and the Grok Build app both report a tool
/// call's raw `path` argument, which may be relative to the harness's
/// working folder rather than to the skill root). `path` starting with `/`
/// or `~`, or no `cwd`, is checked as-is; otherwise every leading `./` is
/// stripped and the rest is joined onto `cwd`. A `../` in the remainder is
/// left unresolved rather than walked up (accepted gap: such a path is
/// simply not recognized).
fn skill_name_from_read_path(path: &str, cwd: Option<&str>) -> Option<String> {
    if path.starts_with('/') || path.starts_with('~') || cwd.is_none() {
        return skill_name_from_skill_md_path(path).map(str::to_string);
    }
    let cwd = cwd?;
    let mut rest = path;
    while let Some(stripped) = rest.strip_prefix("./") {
        rest = stripped;
    }
    let joined = format!("{}/{}", cwd.trim_end_matches('/'), rest);
    skill_name_from_skill_md_path(&joined).map(str::to_string)
}

/// True when `command` redirects into a path ending `SKILL.md` (`>` or
/// `>>`), so [`skill_names_read_by_shell`] treats the whole command as a
/// write rather than a read.
fn redirects_into_skill_md(command: &str) -> bool {
    let stop = |c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')');
    let mut search_from = 0;
    while let Some(rel) = command[search_from..].find('>') {
        let gt = search_from + rel;
        let mut after = gt + 1;
        if command[after..].starts_with('>') {
            after += 1;
        }
        after += command[after..]
            .find(|c: char| c != ' ' && c != '\t')
            .unwrap_or(command[after..].len());
        let rest = &command[after..];
        let end = rest.find(stop).unwrap_or(rest.len());
        let token = rest[..end].trim_matches(|c| c == '\'' || c == '"' || c == '`');
        if token.ends_with("SKILL.md") {
            return true;
        }
        search_from = gt + 1;
    }
    false
}

/// Splits a shell command at each `;`, `&`, `|` and newline outside quotes.
/// A quote with no partner, such as an apostrophe in a comment, quotes nothing.
pub(crate) fn shell_segments(command: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let (mut start, mut at) = (0, 0);
    while let Some(found) = command[at..].find(['\n', ';', '&', '|', '\'', '"', '\\']) {
        let mark = at + found;
        at = mark + 1;
        match command.as_bytes()[mark] {
            b'\\' => at += command[at..].chars().next().map_or(0, char::len_utf8),
            quote @ (b'\'' | b'"') => {
                if let Some(end) = command[at..].find(char::from(quote)) {
                    at += end + 1;
                }
            }
            _ => {
                segments.push(&command[start..mark]);
                start = at;
            }
        }
    }
    segments.push(&command[start..]);
    segments
}

/// Names of the skills whose `SKILL.md` a shell command prints: the command
/// is split into `;`/`&`/`|`/newline segments (covers `&&`, `||`, `2>&1`),
/// and a segment counts as a read when its first word's verb (the text
/// after the last `/`) is `cat`, `head`, `tail`, `nl`, `less`, `more`, `bat`,
/// or `sed` with a `-n`/`--quiet`/`--silent` argument and no `-i*`/
/// `--in-place` argument. A command that redirects into a `SKILL.md`
/// (`>`/`>>`) is a write, not a read, and yields nothing at all.
pub fn skill_names_read_by_shell(command: &str) -> Vec<&str> {
    if redirects_into_skill_md(command) {
        return Vec::new();
    }
    let mut out: Vec<&str> = Vec::new();
    // Both ways to split: `bash -c "cd x && cat …"` hides its read from the
    // quoted split, and `sed -n '1,9p;20,30p' …` hides it from the plain one.
    let plain = command.split(['\n', ';', '&', '|']);
    for segment in plain.chain(shell_segments(command)) {
        let words: Vec<&str> = segment
            .split_ascii_whitespace()
            .map(|w| w.trim_matches(|c| c == '\'' || c == '"' || c == '`' || c == '(' || c == ')'))
            .filter(|w| !w.is_empty())
            .collect();
        let Some(first) = words.first() else {
            continue;
        };
        let verb = first.rsplit('/').next().unwrap_or(first);
        let is_read = match verb {
            "cat" | "head" | "tail" | "nl" | "less" | "more" | "bat" => true,
            "sed" => {
                let has_quiet = words[1..]
                    .iter()
                    .any(|w| matches!(*w, "-n" | "--quiet" | "--silent"));
                let has_in_place = words[1..]
                    .iter()
                    .any(|w| w.starts_with("-i") || w.starts_with("--in-place"));
                has_quiet && !has_in_place
            }
            _ => false,
        };
        if !is_read {
            continue;
        }
        for word in &words[1..] {
            if let Some(name) = skill_name_from_skill_md_path(word) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// Builds one [`SkillInvocation`] from a transcript's context and pushes it.
/// Shared by every transcript parser; only the harness id differs between
/// them.
fn push_use(
    out: &mut Vec<SkillInvocation>,
    context: &TranscriptContext,
    harness: &str,
    skill: &str,
    trigger: SkillTrigger,
    at: DateTime<Utc>,
) {
    out.push(SkillInvocation {
        skill: skill.to_string(),
        harness: harness.to_string(),
        trigger,
        at,
        project_path: context.project_path.clone(),
        session: context.session.clone(),
        use_session: None,
    });
}

/// One `FileRead` per skill whose `SKILL.md` one of `commands` prints. The
/// commands all belong to one tool call, so a name counts once across them.
fn push_shell_reads<S: AsRef<str>>(
    out: &mut Vec<SkillInvocation>,
    context: &TranscriptContext,
    harness: &str,
    commands: impl IntoIterator<Item = S>,
    at: DateTime<Utc>,
) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for command in commands {
        for name in skill_names_read_by_shell(command.as_ref()) {
            if seen.insert(name.to_string()) {
                push_use(out, context, harness, name, SkillTrigger::FileRead, at);
            }
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn known(skills: &[&str]) -> BTreeSet<String> {
        skills
            .iter()
            .map(std::string::ToString::to_string)
            .collect()
    }

    #[test]
    fn a_switched_off_harness_is_dropped() {
        let known_skills = known(&["deploy"]);
        let mut sources = DiscoverySources::default();
        sources.set("claude-code", false);
        let use_ = SkillInvocation {
            skill: "deploy".to_string(),
            harness: crate::identity::AgentId::CLAUDE_CODE.to_string(),
            trigger: SkillTrigger::User,
            at: Utc::now(),
            project_path: None,
            session: None,
            use_session: None,
        };
        let filter = SkillUseFilter {
            known_skills: &known_skills,
            sources: &sources,
            repos: &ProjectRepos::default(),
        };
        let stats = skill_stats(&[use_], &filter, Utc::now());
        assert!(stats.is_empty());
    }
}
