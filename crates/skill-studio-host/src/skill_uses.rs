//! Skill-use index: parses each enabled harness's own session history for
//! skill uses and keeps a per-source cache so a refresh only re-reads what
//! changed. Two kinds of source exist: append-only JSONL transcripts,
//! resumed from a byte offset (Claude Code, Codex), and `SQLite` databases,
//! re-queried from a `time_updated` watermark (`OpenCode`). Read discipline
//! mirrors `discovery.rs`: only regular files are opened, each transcript
//! line is capped so a pathological line can't be buffered in full, and a
//! file/run byte budget bounds worst-case I/O per refresh.
//!
//! A transcript source's `parse` function takes a
//! [`TranscriptContext`](skill_studio_core::skill_uses::TranscriptContext),
//! carried across lines and (for a resumed, not reparsed, file) across
//! refreshes - Codex states its session id and project path once, in a
//! header line, rather than repeating them on every line the way Claude Code
//! does.
//!
//! `SOURCES` is the table of harnesses this index reads from: Claude Code,
//! pi, and Cursor each watch one transcript root; Codex watches two
//! (`sessions`, `archived_sessions`); `OpenCode` reads its `SQLite` databases
//! instead of JSONL; Grok Build watches `.grok/sessions` and only lists a
//! session's `updates.jsonl` once its `summary.json` also exists. Adding a
//! harness later means adding a row, not reworking `refresh`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use skill_studio_core::discovery_sources::DiscoverySources;
use skill_studio_core::identity::AgentId;
use skill_studio_core::skill_health::HistoryStatus;
use skill_studio_core::skill_uses::{
    history_start, local_command_parent, parse_claude_code_uses_checked, LOCAL_COMMAND_MARKER,
};
use skill_studio_core::skill_uses::{
    parse_codex_uses_checked, parse_cursor_uses_checked, parse_grok_uses_checked,
    parse_pi_uses_checked, skill_heatmap, skill_stats, InvocationHeatmap, SkillInvocation,
    SkillInvocationStats, SkillUseFilter, TranscriptContext,
};

use crate::discovery::{cursor_workspace_folders, grok_session_cwd, MAX_GROK_SESSION_DIRS};
use crate::opencode_db::opencode_databases;

#[cfg(test)]
mod growing_transcript_properties;
mod opencode;
#[cfg(test)]
mod opencode_refresh_properties;

/// The recording agent is known even when the skill named in the record is no longer installed.
pub(crate) fn is_retained_usage(
    record: &SkillInvocation,
    start: DateTime<Utc>,
    sources: &DiscoverySources,
) -> bool {
    record.at >= start && sources.is_enabled(&record.harness)
}

/// Above this size only records with a possible skill marker need parsing.
const MAX_LINE_BYTES: usize = 256 * 1024;

/// Work slice per file. The first record may borrow more from the run
/// budget so that a large record doesn't prevent the file making progress.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Total bytes one `refresh` call may read across every changed file, so a
/// burst of large transcripts can't make one refresh unbounded.
const MAX_RUN_BYTES: u64 = 128 * 1024 * 1024;

/// A cache file larger than this is treated as unreadable rather than being
/// loaded, so a runaway cache can't blow up memory on startup.
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;

const USAGE_READER_VERSION: u32 = 10;

// Changes to the database reader need not replay unrelated transcripts.
const DATABASE_READER_VERSION: u8 = 1;

/// Claude Code keeps one directory per project here, and (for subagent
/// sessions) one `<session>/subagents/*.jsonl` per parent session inside it.
#[cfg(test)]
const CLAUDE_PROJECTS_ROOT: &str = ".claude/projects";

fn claude_projects_watch_dir(home: &Path) -> PathBuf {
    crate::discovery::agent_home(home, ".claude").join("projects")
}

fn default_file_budget() -> u64 {
    MAX_FILE_BYTES
}

fn default_run_budget() -> u64 {
    MAX_RUN_BYTES
}

/// A transcript file's cached parse result, keyed by size/mtime so a refresh
/// can tell whether it needs to be re-parsed. `parsed_bytes` is the offset of
/// the end of the last fully-parsed line, so an append-only transcript can be
/// resumed from where the previous refresh left off instead of reparsed from
/// scratch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct IndexedTranscript {
    #[serde(default)]
    source_harness: String,
    size: u64,
    modified: SystemTime,
    parsed_bytes: u64,
    uses: Vec<SkillInvocation>,
    /// Only drain the rest of a record that exceeded the hard size limit.
    #[serde(default)]
    skipping_line: bool,
    /// The last <=64 bytes of the file immediately before `parsed_bytes`,
    /// captured when this entry was written. Lets a later refresh tell a
    /// plain append (those bytes are unchanged) from a same-size or
    /// still-growing rewrite (those bytes differ), even when size/mtime
    /// alone can't tell the difference.
    #[serde(default)]
    tail_sample: Vec<u8>,
    /// State the transcript's `parse` function carries across lines (see the
    /// module doc). Resumed alongside `parsed_bytes` when a refresh appends;
    /// reset to [`TranscriptContext::default`] whenever the file is
    /// reparsed from byte 0, so a rewritten file's uses never carry a stale
    /// session or project path.
    #[serde(default)]
    context: IndexedContext,
    #[serde(default)]
    compressed_complete: bool,
    #[serde(default, skip_serializing_if = "LineGaps::is_empty")]
    gaps: LineGaps,
    // Earlier caches conflated an exhausted work budget with a damaged record.
    #[serde(
        default,
        rename = "observations",
        skip_serializing_if = "Vec::is_empty"
    )]
    legacy_observations: Vec<UsageObservation>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct LineGaps {
    malformed: u64,
    oversized: u64,
    invalid_utf8: u64,
}

impl LineGaps {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn reason(self) -> String {
        let reasons = [
            (self.malformed, "unparseable"),
            (self.oversized, "over 32 MiB"),
            (self.invalid_utf8, "invalid UTF-8"),
        ];
        let counts = reasons
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, reason)| format!("{n} {reason}"))
            .collect::<Vec<_>>();
        format!("Skipped records ({})", counts.join(", "))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct IndexedContext {
    #[serde(flatten)]
    transcript: TranscriptContext,
    #[serde(default)]
    claude_records: BTreeMap<String, Vec<SkillInvocation>>,
    #[serde(default)]
    codex_transcript: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex_fork: Option<Box<IndexedCodexFork>>,
}

/// Parsed parent history remains available if the original rollout disappears.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct IndexedCodexFork {
    parent_session: String,
    inherited_lines: u64,
    history_start_ordinal: u64,
    transcript: TranscriptContext,
    uses: Vec<SkillInvocation>,
}

impl IndexedCodexFork {
    fn from_session_meta(line: &str) -> Option<Self> {
        let record: serde_json::Value = serde_json::from_str(line).ok()?;
        if record["type"].as_str()? != "session_meta" {
            return None;
        }
        let payload = &record["payload"];
        let parent_session = payload["forked_from_id"]
            .as_str()
            .filter(|id| !id.is_empty())?;
        let history_start_ordinal = payload["subagent_history_start_ordinal"].as_u64()?;
        Some(Self {
            parent_session: parent_session.to_owned(),
            // The fork header is ordinal 0. The parent copy starts on the next line.
            inherited_lines: history_start_ordinal.saturating_sub(1),
            history_start_ordinal,
            transcript: TranscriptContext::default(),
            uses: Vec::new(),
        })
    }

    fn take_inherited_line(&mut self, line: &str) -> bool {
        if self.inherited_lines == 0 {
            return false;
        }
        let ordinal = serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .and_then(|record| record["ordinal"].as_u64());
        if ordinal.is_some_and(|ordinal| ordinal >= self.history_start_ordinal) {
            self.inherited_lines = 0;
            return false;
        }
        self.inherited_lines -= 1;
        true
    }
}

/// How many bytes of a transcript's already-parsed tail are kept for
/// rewrite detection (see `IndexedTranscript::tail_sample`).
const TAIL_SAMPLE_BYTES: u64 = 64;

/// Size and mtime of a database file and of its `-wal` file, used to tell a
/// changed database from an unchanged one without reopening it. `0` /
/// `UNIX_EPOCH` when a file (typically the `-wal`) is absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct DatabaseStamp {
    db_size: u64,
    db_modified: SystemTime,
    wal_size: u64,
    wal_modified: SystemTime,
}

impl Default for DatabaseStamp {
    fn default() -> Self {
        Self {
            db_size: 0,
            db_modified: SystemTime::UNIX_EPOCH,
            wal_size: 0,
            wal_modified: SystemTime::UNIX_EPOCH,
        }
    }
}

fn file_size_and_mtime(path: &Path) -> (u64, SystemTime) {
    fs::metadata(path).map_or((0, SystemTime::UNIX_EPOCH), |meta| {
        (
            meta.len(),
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        )
    })
}

fn database_stamp(path: &Path) -> DatabaseStamp {
    let (db_size, db_modified) = file_size_and_mtime(path);
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let (wal_size, wal_modified) = file_size_and_mtime(Path::new(&wal));
    DatabaseStamp {
        db_size,
        db_modified,
        wal_size,
        wal_modified,
    }
}

/// A database's cached parse result, keyed by [`DatabaseStamp`] so a refresh
/// can tell whether it needs to be re-queried.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct IndexedDatabase {
    #[serde(default)]
    reader_version: u8,
    stamp: DatabaseStamp,
    /// Highest `time_updated` (`"<table>"`), highest rowid (`"<table>.rowid"`)
    /// and row count (`"<table>.count"`) seen per table, so a refresh only
    /// re-queries rows that changed since the last pass.
    watermarks: BTreeMap<String, i64>,
    /// Uses per row id (keyed `"<table>:<id>"`), only for rows that gave at
    /// least one use.
    rows: BTreeMap<String, Vec<SkillInvocation>>,
}

/// History that was unavailable or skipped. A path may identify a root or a file.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct UsageObservation {
    /// Root or transcript that could not be fully read.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
    /// Why history was unavailable.
    #[schemars(extend("x-untrusted" = true))]
    pub reason: String,
}

/// Outcome of one `SkillInvocationIndex::refresh` call.
#[derive(Debug, Clone, Default)]
pub struct SkillUseRefreshReport {
    /// Read or listing failures during this pass.
    pub observations: Vec<UsageObservation>,
    /// Source diagnostics without local paths or raw errors.
    pub history_status: BTreeMap<String, HistoryStatus>,
    /// Number of transcript files re-parsed (in full or in part) this call.
    pub files_reparsed: usize,
    /// Number of cached files or databases removed because they no longer
    /// exist.
    pub files_dropped: usize,
    /// Total bytes read from transcripts this call.
    pub bytes_read: u64,
    /// Number of databases successfully re-queried this call (their stamp
    /// had changed since the last refresh).
    pub databases_read: usize,
    /// Set when a per-file or per-run budget stopped a file short of EOF, or
    /// a source's own listing failed; a short file is left with
    /// `parsed_bytes < size` so a later refresh resumes and finishes
    /// draining the backlog.
    pub incomplete: bool,
}

impl SkillUseRefreshReport {
    fn problem(&mut self, agent: &str, status: HistoryStatus, path: PathBuf, reason: String) {
        // A gap must not make a partial pass look finished. Its diagnostics are
        // collected again from the index when this agent reaches the end.
        self.history_status
            .entry(agent.to_owned())
            .and_modify(|old| {
                *old = match (*old, status) {
                    (HistoryStatus::Indexing, _) | (_, HistoryStatus::Indexing) => {
                        HistoryStatus::Indexing
                    }
                    (prior, next) => prior.max(next),
                };
            })
            .or_insert(status);
        self.observations.push(UsageObservation { path, reason });
    }
}

/// What a transcript parser may need to know besides the text: where the
/// file lives, and when it was last written (used by Cursor, whose lines
/// carry no timestamp of their own).
struct TranscriptFile<'a> {
    home: &'a Path,
    path: &'a Path,
    harness: &'static str,
    /// The file's modification time, or now when the platform can't tell.
    modified: DateTime<Utc>,
}

fn is_subagent_log(path: &Path) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "subagents")
}

fn is_legacy_claude_subagent_log(path: &Path) -> bool {
    path.file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("agent-"))
}

fn log_session(file: &TranscriptFile<'_>, session: Option<&str>, legacy_sidechain: bool) -> String {
    match session {
        None => file.path.to_string_lossy().into_owned(),
        Some(session) if legacy_sidechain || is_subagent_log(file.path) => {
            format!(
                "{session}:subagent:{}",
                file.path.file_name().unwrap_or_default().to_string_lossy()
            )
        }
        Some(session) => session.to_owned(),
    }
}

/// Only changed files enter the shared desktop read budget.
struct PendingTranscript<'a> {
    home: &'a Path,
    source: &'a UseSource,
    path: PathBuf,
    meta: fs::Metadata,
    modified: SystemTime,
}

/// How one [`UseSource`] reads its uses: an append-only transcript, resumed
/// from a byte offset, or a `SQLite` database, re-queried from a watermark.
enum UseReader {
    /// Append-only JSONL transcripts, parsed incrementally from a byte
    /// offset.
    Transcripts {
        list: fn(&Path) -> SourceListing,
        parse: fn(&TranscriptFile, &str, &mut IndexedContext, &mut usize) -> Vec<SkillInvocation>,
    },
    /// `SQLite` databases, re-queried from a `time_updated` watermark.
    Databases {
        list: fn(&Path) -> Vec<PathBuf>,
        read: fn(&Path, &mut IndexedDatabase) -> bool,
    },
}

/// One harness's session history this index reads uses from: where to find
/// it under `home` (`root`) and how to read it (`reader`).
struct UseSource {
    /// `AgentId` wire name, e.g. `AgentId::CLAUDE_CODE`.
    harness: &'static str,
    /// The resolved history root, used for diagnostics and cache invalidation.
    root: fn(&Path) -> PathBuf,
    reader: UseReader,
    /// Where the app should watch on disk for changes that can add, change,
    /// or remove this source's uses - see [`skill_use_watch_paths`].
    watch: &'static [SourceWatch],
}

/// A directory under `home` whose changes can add, change, or remove this
/// source's uses.
struct SourceWatch {
    /// Resolved from `home`. Most sources just join a fixed relative path
    /// (e.g. [`claude_projects_watch_dir`]); `OpenCode`'s
    /// ([`opencode_data_watch_dir`]) instead defers to
    /// `opencode_db::opencode_data_dir`, so a `XDG_DATA_HOME` override moves
    /// the watch along with the data it watches.
    dir: fn(&Path) -> PathBuf,
    recursive: bool,
    /// Which changed paths under `dir` matter, given relative to `dir`.
    accepts: fn(&Path) -> bool,
}

/// Matches any path - Claude Code's and pi's transcript directories have no
/// path-based filter, since every file under them can hold uses.
fn any_path(_: &Path) -> bool {
    true
}

/// True when `rel` (a single file name: this watch is non-recursive) is an
/// `OpenCode` database file, or that database's `-wal` sidecar. `-shm` is
/// excluded on purpose: a read-only reader (ours included) can touch `-shm`
/// just by opening the database, so treating it as a use-changing event
/// would make our own reads queue another refresh.
fn is_opencode_database_or_wal(rel: &Path) -> bool {
    let Some(name) = rel.to_str() else {
        return false;
    };
    match name.strip_suffix("-wal") {
        Some(db_name) => crate::opencode_db::is_opencode_database_name(db_name),
        None => crate::opencode_db::is_opencode_database_name(name),
    }
}

/// True when the second component of `rel` (`<project>/agent-transcripts/
/// ...`) is `agent-transcripts`. A recursive watch of `.cursor/projects`
/// also sees Cursor's terminal logs and tool files under other project
/// subdirectories: this keeps them out.
fn is_cursor_transcript_path(rel: &Path) -> bool {
    let mut components = rel.components();
    components.next(); // <project>
    components
        .next()
        .is_some_and(|c| c.as_os_str() == "agent-transcripts")
}

/// One source's listing of the transcript files it found under `home`.
struct SourceListing {
    files: Vec<PathBuf>,
    /// Directories listed successfully (parent dirs of `files`, plus any
    /// intermediate directory checked along the way), used by the drop rule.
    listed_dirs: BTreeSet<PathBuf>,
    /// Set when a directory this source needed to list could not be listed,
    /// for a reason other than "the directory doesn't exist" where that's
    /// expected (see `list_claude_code_transcripts`).
    incomplete: bool,
}

/// Opening a FIFO blocks, and a symlink can point anywhere, so transcripts
/// are read only when they are regular files.
fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn is_zstd(path: &Path) -> bool {
    path.to_str().is_some_and(|p| p.ends_with(".jsonl.zst"))
}

fn is_jsonl(path: &Path) -> bool {
    (path.extension().is_some_and(|ext| ext == "jsonl") || is_zstd(path)) && is_regular_file(path)
}

fn claude_code_root(home: &Path) -> PathBuf {
    crate::discovery::agent_home(home, ".claude").join("projects")
}

/// How many directory levels [`list_claude_code_transcripts`] descends below
/// a session's `subagents` - two cover `workflows/<run>`, with one to spare.
const CLAUDE_SUBAGENTS_WALK_DEPTH: u32 = 3;

/// Lists Claude Code's transcripts: `<home>/.claude/projects/<project>/*.jsonl`
/// and `<home>/.claude/projects/<project>/<session>/subagents/**/*.jsonl` (a
/// workflow's agents write to `subagents/workflows/<run>/agent-*.jsonl`). A
/// missing `projects` root is normal (Claude Code was never installed) and
/// yields an empty, complete listing; any other failure to list it, or a
/// failed listing of a `<project>` directory, marks the listing incomplete.
/// A missing `subagents` directory is normal (most sessions have no
/// subagents) and does not.
fn list_claude_code_transcripts(home: &Path) -> SourceListing {
    let mut files = Vec::new();
    let mut listed_dirs = BTreeSet::new();
    let mut incomplete = false;

    let projects_dir = claude_code_root(home);
    let project_dirs = match fs::read_dir(&projects_dir) {
        Ok(dirs) => dirs,
        // No Claude Code on this machine: an empty listing, not a failure,
        // so the desktop refresh loop (which re-runs while `incomplete` is
        // set) doesn't spin forever for a user who never installed it.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return SourceListing {
                files,
                listed_dirs,
                incomplete: false,
            };
        }
        Err(_) => {
            return SourceListing {
                files,
                listed_dirs,
                incomplete: true,
            };
        }
    };
    for project_dir in project_dirs.flatten() {
        let dir = project_dir.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            incomplete = true;
            continue;
        };
        listed_dirs.insert(dir.clone());
        for entry in entries.flatten() {
            let path = entry.path();
            if is_jsonl(&path) {
                files.push(path);
                continue;
            }
            if !path.is_dir() {
                continue;
            }
            walk_jsonl_files(
                &path.join("subagents"),
                CLAUDE_SUBAGENTS_WALK_DEPTH,
                &mut files,
                &mut listed_dirs,
                &mut incomplete,
            );
        }
    }

    SourceListing {
        files,
        listed_dirs,
        incomplete,
    }
}

fn parse_claude_code_uses_with_context(
    file: &TranscriptFile,
    text: &str,
    context: &mut IndexedContext,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    let mut unidentified = Vec::new();
    let legacy_subagent_log = is_legacy_claude_subagent_log(file.path);
    for line in text.lines() {
        if line.contains(LOCAL_COMMAND_MARKER) {
            if let Some(key) = serde_json::from_str(line)
                .ok()
                .as_ref()
                .and_then(local_command_parent)
            {
                context.claude_records.insert(key, Vec::new());
                continue;
            }
        }
        let mut uses = parse_claude_code_uses_checked(line, invalid);
        if uses.is_empty() {
            continue;
        }
        let record = serde_json::from_str::<serde_json::Value>(line).ok();
        let legacy_sidechain = legacy_subagent_log
            && record.as_ref().and_then(|r| r["isSidechain"].as_bool()) == Some(true);
        for use_ in &mut uses {
            use_.use_session = Some(log_session(file, use_.session.as_deref(), legacy_sidechain));
        }
        let key = record.and_then(|record| {
            let uuid = record["uuid"].as_str().filter(|uuid| !uuid.is_empty())?;
            let session = record["sessionId"].as_str().unwrap_or("");
            Some(format!("{session}/{uuid}"))
        });
        if let Some(key) = key {
            context.claude_records.entry(key).or_insert(uses);
        } else {
            unidentified.extend(uses);
        }
    }
    unidentified
}

/// Adapts [`parse_codex_uses_checked`] to the [`UseReader::Transcripts`] `parse`
/// signature; Codex never needs the file itself.
fn parse_codex_uses_with_file(
    _file: &TranscriptFile,
    text: &str,
    context: &mut IndexedContext,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    context.codex_transcript = true;
    let mut uses = Vec::new();
    for line in text.lines() {
        if let Some(fork) = &mut context.codex_fork {
            if fork.take_inherited_line(line) {
                let mut inherited = parse_codex_uses_checked(line, &mut fork.transcript, invalid);
                for use_ in &mut inherited {
                    use_.session = Some(fork.parent_session.clone());
                    use_.use_session.clone_from(&use_.session);
                }
                fork.uses.extend(inherited);
                continue;
            }
        }
        if context.transcript.session.is_none() && line.contains("session_meta") {
            context.codex_fork = IndexedCodexFork::from_session_meta(line).map(Box::new);
        }
        uses.extend(parse_codex_uses_checked(
            line,
            &mut context.transcript,
            invalid,
        ));
    }
    uses
}

fn opencode_root(home: &Path) -> PathBuf {
    crate::opencode_db::opencode_data_dir(home)
}

/// Codex's live rollouts under the default `<home>/.codex`; also used
/// (stripped of its `.codex/` prefix) as the sub-path under an overridden
/// [`codex_root`].
#[cfg(test)]
const CODEX_SESSIONS_DIR: &str = ".codex/sessions";
/// Rollouts Codex has moved aside (still readable, never appended to again),
/// under the default `<home>/.codex`; see [`CODEX_SESSIONS_DIR`].
#[cfg(test)]
const CODEX_ARCHIVED_SESSIONS_DIR: &str = ".codex/archived_sessions";

/// Codex's own directory: `$CODEX_HOME`, or `<home>/.codex` when unset (see
/// [`crate::discovery::codex_home`]). Watch paths use the same resolved root.
fn codex_root(home: &Path) -> PathBuf {
    crate::discovery::codex_home(home)
}

fn codex_sessions_watch_dir(home: &Path) -> PathBuf {
    codex_root(home).join("sessions")
}

fn codex_archived_sessions_watch_dir(home: &Path) -> PathBuf {
    codex_root(home).join("archived_sessions")
}

/// How many directory levels [`list_codex_rollouts`] descends below each of
/// `sessions` and `archived_sessions`: enough for the dated `YYYY/MM/DD`
/// layout with room to spare, without walking the rest of [`codex_root`]
/// (plugin caches, logs, state databases - all churn constantly and hold no
/// skill-use signal) should a rollout ever nest deeper than expected.
const CODEX_WALK_DEPTH: u32 = 4;

/// Lists Codex's rollout transcripts: `<codex_root>/sessions/**/*.jsonl` and
/// `<codex_root>/archived_sessions/**/*.jsonl`, walked to
/// [`CODEX_WALK_DEPTH`] levels below each. A missing top dir is normal
/// (Codex was never installed, or has archived nothing yet); any other
/// failure to list a directory marks the listing incomplete.
fn list_codex_rollouts(home: &Path) -> SourceListing {
    list_codex_rollouts_at(&codex_root(home))
}

fn list_codex_rollouts_at(root: &Path) -> SourceListing {
    let mut files = Vec::new();
    let mut listed_dirs = BTreeSet::new();
    let mut incomplete = false;
    for top in ["sessions", "archived_sessions"] {
        walk_jsonl_files(
            &root.join(top),
            CODEX_WALK_DEPTH,
            &mut files,
            &mut listed_dirs,
            &mut incomplete,
        );
    }

    SourceListing {
        files,
        listed_dirs,
        incomplete,
    }
}

/// One directory's share of a source's listing: lists `dir`, collects its
/// `.jsonl` files, and (while `depth_remaining` allows) recurses into its
/// real (non-symlink) subdirectories. Shared by Codex, pi and Cursor. A
/// missing `dir` is normal (nothing has been written there yet) and not an
/// error; any other failure to list it marks `incomplete`.
fn walk_jsonl_files(
    dir: &Path,
    depth_remaining: u32,
    files: &mut Vec<PathBuf>,
    listed_dirs: &mut BTreeSet<PathBuf>,
    incomplete: &mut bool,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(_) => {
            *incomplete = true;
            return;
        }
    };
    listed_dirs.insert(dir.to_path_buf());

    for entry in entries.flatten() {
        let path = entry.path();
        if is_jsonl(&path) {
            files.push(path);
            continue;
        }
        if depth_remaining == 0 {
            continue;
        }
        let is_real_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_dir());
        if is_real_dir {
            walk_jsonl_files(&path, depth_remaining - 1, files, listed_dirs, incomplete);
        }
    }
}

/// pi keeps one directory per session here:
/// `.pi/agent/sessions/<dir>/<file>.jsonl`.
#[cfg(test)]
const PI_SESSIONS_ROOT: &str = ".pi/agent/sessions";

/// How many directory levels [`list_pi_sessions`] descends below
/// `.pi/agent/sessions` - one level covers the known layout, with the same
/// room to spare as [`CODEX_WALK_DEPTH`].
const PI_WALK_DEPTH: u32 = 4;

fn pi_root(home: &Path) -> PathBuf {
    crate::discovery::agent_home(home, ".pi/agent").join("sessions")
}

/// Lists pi's session transcripts: `<home>/.pi/agent/sessions/**/*.jsonl`. A
/// missing top dir is normal (pi was never installed); any other failure to
/// list a directory marks the listing incomplete.
fn list_pi_sessions(home: &Path) -> SourceListing {
    let mut files = Vec::new();
    let mut listed_dirs = BTreeSet::new();
    let mut incomplete = false;

    walk_jsonl_files(
        &crate::discovery::agent_home(home, ".pi/agent").join("sessions"),
        PI_WALK_DEPTH,
        &mut files,
        &mut listed_dirs,
        &mut incomplete,
    );

    SourceListing {
        files,
        listed_dirs,
        incomplete,
    }
}

/// Adapts [`parse_pi_uses_checked`] to the [`UseReader::Transcripts`] `parse`
/// signature; pi never needs the file itself.
fn parse_pi_uses_with_file(
    _file: &TranscriptFile,
    text: &str,
    context: &mut IndexedContext,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    parse_pi_uses_checked(text, &mut context.transcript, invalid)
}

/// Cursor keeps one directory per opened project here, each holding its own
/// `agent-transcripts` directory of session (and subagent) transcripts.
const CURSOR_PROJECTS_ROOT: &str = ".cursor/projects";

/// How many directory levels [`list_cursor_transcripts`] descends below each
/// project's `agent-transcripts`: covers `<session>/<session>.jsonl` and
/// `<session>/subagents/<id>.jsonl`, with a level of room to spare.
const CURSOR_TRANSCRIPTS_WALK_DEPTH: u32 = 3;

fn cursor_root(home: &Path) -> PathBuf {
    home.join(CURSOR_PROJECTS_ROOT)
}

/// Lists Cursor's transcripts: for each real (non-symlink) directory under
/// `<home>/.cursor/projects`, `<project>/agent-transcripts/**/*.jsonl`. A
/// missing `.cursor/projects` is normal (Cursor was never installed); a
/// missing `agent-transcripts` under a given project is normal too (most
/// project dirs hold none). Any other failure to list a directory marks the
/// listing incomplete.
fn list_cursor_transcripts(home: &Path) -> SourceListing {
    let mut files = Vec::new();
    let mut listed_dirs = BTreeSet::new();
    let mut incomplete = false;

    let projects_dir = home.join(CURSOR_PROJECTS_ROOT);
    let project_dirs = match fs::read_dir(&projects_dir) {
        Ok(dirs) => dirs,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return SourceListing {
                files,
                listed_dirs,
                incomplete: false,
            };
        }
        Err(_) => {
            return SourceListing {
                files,
                listed_dirs,
                incomplete: true,
            };
        }
    };
    for project_dir in project_dirs.flatten() {
        let dir = project_dir.path();
        let is_real_dir = fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_dir());
        if !is_real_dir {
            continue;
        }
        walk_jsonl_files(
            &dir.join("agent-transcripts"),
            CURSOR_TRANSCRIPTS_WALK_DEPTH,
            &mut files,
            &mut listed_dirs,
            &mut incomplete,
        );
    }

    SourceListing {
        files,
        listed_dirs,
        incomplete,
    }
}

/// The directory directly under `agent-transcripts` in `path` - the
/// session id, shared by a session's own transcript and its
/// `subagents/<id>.jsonl` siblings.
fn cursor_session_from_path(path: &Path) -> Option<String> {
    let mut components = path.components();
    loop {
        let component = components.next()?;
        if component.as_os_str() == "agent-transcripts" {
            return components.next()?.as_os_str().to_str().map(str::to_string);
        }
    }
}

/// The directory name directly under `.cursor/projects` in `path` - the
/// encoded project name [`cursor_project_dir_name`] produces.
fn cursor_project_dir_from_path(home: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(home.join(CURSOR_PROJECTS_ROOT)).ok()?;
    rel.components()
        .next()?
        .as_os_str()
        .to_str()
        .map(str::to_string)
}

/// Cursor's `projects/<name>` encoding of a workspace folder's absolute
/// path: the path without its leading `/`, with every character that isn't
/// an ASCII letter or digit replaced by `-`.
fn cursor_project_dir_name(folder: &Path) -> String {
    let s = folder.to_string_lossy();
    let s = s.strip_prefix('/').unwrap_or(&s);
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The one Cursor workspace folder under `home` whose encoded name
/// ([`cursor_project_dir_name`]) equals `project_dir_name`; `None` when no
/// folder matches, or more than one does.
fn cursor_project_path(home: &Path, project_dir_name: &str) -> Option<String> {
    let mut matches = cursor_workspace_folders(home)
        .into_iter()
        .filter(|folder| cursor_project_dir_name(folder) == project_dir_name);
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first.to_string_lossy().into_owned())
}

/// Adapts [`parse_cursor_uses_checked`] to the [`UseReader::Transcripts`] `parse`
/// signature. Cursor transcript lines carry no session id, project path, or
/// timestamp of their own (see the core module doc), so the first call for
/// a file fills the context from `file.path`/`file.home` before parsing;
/// later calls (a resumed, appended file) reuse the context already stored
/// alongside it, so the folder lookup only runs once per file.
fn parse_cursor_uses_with_file(
    file: &TranscriptFile,
    text: &str,
    context: &mut IndexedContext,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    if context.transcript.session.is_none() {
        context.transcript.session = cursor_session_from_path(file.path);
        context.transcript.project_path = cursor_project_dir_from_path(file.home, file.path)
            .and_then(|name| cursor_project_path(file.home, &name));
    }
    parse_cursor_uses_checked(text, &context.transcript, file.modified, invalid)
}

/// Grok Build keeps one directory per working folder here, each holding one
/// subdirectory per session (`<encoded cwd>/<session id>/{updates.jsonl,
/// summary.json}`); a session only counts once it has a `summary.json` (see
/// `list_grok_sessions`).
#[cfg(test)]
const GROK_SESSIONS_ROOT: &str = ".grok/sessions";

/// `summary.json` is read only to check for `forked_at`; a file bigger than
/// this is treated as not forked rather than read in full.
const MAX_GROK_SUMMARY_BYTES: u64 = 1024 * 1024;

fn grok_root(home: &Path) -> PathBuf {
    crate::discovery::agent_home(home, ".grok").join("sessions")
}

/// True when `rel` (relative to `.grok/sessions`) is a session's
/// `updates.jsonl` or `summary.json`: `<cwd dir>/<session>/<file>`, exactly
/// three components. A new `summary.json` must pass this watch, because
/// `list_grok_sessions` otherwise skips the session until one exists.
fn is_grok_session_file(rel: &Path) -> bool {
    rel.components().count() == 3
        && matches!(
            rel.file_name().and_then(|n| n.to_str()),
            Some("updates.jsonl" | "summary.json")
        )
}

/// Lists Grok Build's session transcripts: for each real (non-symlink)
/// working-folder directory under `<home>/.grok/sessions`, each real
/// (non-symlink) session directory whose `updates.jsonl` and `summary.json`
/// are both regular files. A session with no `summary.json` yet is skipped,
/// not counted incomplete - it isn't a session until Grok Build finishes
/// writing one. A missing `.grok/sessions` is normal (Grok Build was never
/// installed); any other failure to list a directory marks the listing
/// incomplete.
fn list_grok_sessions(home: &Path) -> SourceListing {
    let mut files = Vec::new();
    let mut listed_dirs = BTreeSet::new();
    let mut incomplete = false;

    let sessions_dir = crate::discovery::agent_home(home, ".grok").join("sessions");
    let cwd_dirs = match fs::read_dir(&sessions_dir) {
        Ok(dirs) => dirs,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return SourceListing {
                files,
                listed_dirs,
                incomplete: false,
            };
        }
        Err(_) => {
            return SourceListing {
                files,
                listed_dirs,
                incomplete: true,
            };
        }
    };
    listed_dirs.insert(sessions_dir.clone());

    for cwd_entry in cwd_dirs.flatten().take(MAX_GROK_SESSION_DIRS) {
        let cwd_dir = cwd_entry.path();
        let is_real_dir = fs::symlink_metadata(&cwd_dir).is_ok_and(|m| m.file_type().is_dir());
        if !is_real_dir {
            continue;
        }
        let session_entries = match fs::read_dir(&cwd_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        listed_dirs.insert(cwd_dir.clone());

        for session_entry in session_entries.flatten() {
            let session_dir = session_entry.path();
            let is_real_session_dir =
                fs::symlink_metadata(&session_dir).is_ok_and(|m| m.file_type().is_dir());
            if !is_real_session_dir {
                continue;
            }
            listed_dirs.insert(session_dir.clone());

            let updates = session_dir.join("updates.jsonl");
            let summary = session_dir.join("summary.json");
            if is_regular_file(&updates) && is_regular_file(&summary) {
                files.push(updates);
            }
        }
    }

    SourceListing {
        files,
        listed_dirs,
        incomplete,
    }
}

/// `summary.json`'s only key this reader needs; unknown keys are ignored.
#[derive(Deserialize)]
struct GrokSummary {
    forked_at: Option<String>,
}

/// The session directory's `summary.json` `forked_at`, parsed as RFC 3339 -
/// `None` when there is no fork, the file is missing or oversized
/// (see [`MAX_GROK_SUMMARY_BYTES`]), or its `forked_at` doesn't parse.
fn grok_forked_at(session_dir: &Path) -> Option<DateTime<Utc>> {
    let path = session_dir.join("summary.json");
    let meta = fs::metadata(&path).ok()?;
    if meta.len() > MAX_GROK_SUMMARY_BYTES {
        return None;
    }
    let content = fs::read_to_string(&path).ok()?;
    let summary: GrokSummary = serde_json::from_str(&content).ok()?;
    DateTime::parse_from_rfc3339(&summary.forked_at?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// Adapts [`parse_grok_uses_checked`] to the [`UseReader::Transcripts`] `parse`
/// signature. Grok Build's `updates.jsonl` lines carry no session id or
/// project path of their own, so the first call for a file fills the context
/// from the file's path (the session directory name, and its parent decoded
/// by `discovery.rs`'s `grok_session_cwd`) and from `summary.json`'s
/// `forked_at`, before parsing; later calls (a resumed, appended file) reuse
/// the context already stored alongside it.
fn parse_grok_uses_with_file(
    file: &TranscriptFile,
    text: &str,
    context: &mut IndexedContext,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    if context.transcript.session.is_none() {
        let session_dir = file.path.parent();
        context.transcript.session = session_dir
            .and_then(|dir| dir.file_name())
            .and_then(|name| name.to_str())
            .map(str::to_string);
        context.transcript.project_path = session_dir
            .and_then(|dir| dir.parent())
            .and_then(grok_session_cwd)
            .map(|cwd| cwd.to_string_lossy().into_owned());
        context.transcript.forked_at = session_dir.and_then(grok_forked_at);
    }
    parse_grok_uses_checked(text, &mut context.transcript, file.modified, invalid)
}

/// Every harness this index reads uses from, in the order they're processed.
const SOURCES: &[UseSource] = &[
    UseSource {
        harness: AgentId::CLAUDE_CODE,
        root: claude_code_root,
        reader: UseReader::Transcripts {
            list: list_claude_code_transcripts,
            parse: parse_claude_code_uses_with_context,
        },
        watch: &[SourceWatch {
            dir: claude_projects_watch_dir,
            recursive: true,
            accepts: any_path,
        }],
    },
    UseSource {
        harness: AgentId::CODEX,
        root: codex_root,
        reader: UseReader::Transcripts {
            list: list_codex_rollouts,
            parse: parse_codex_uses_with_file,
        },
        watch: &[
            SourceWatch {
                dir: codex_sessions_watch_dir,
                recursive: true,
                accepts: any_path,
            },
            SourceWatch {
                dir: codex_archived_sessions_watch_dir,
                recursive: true,
                accepts: any_path,
            },
        ],
    },
    UseSource {
        harness: AgentId::OPEN_CODE,
        root: opencode_root,
        reader: UseReader::Databases {
            list: opencode_databases,
            read: opencode::read_database,
        },
        // No static entry here: OpenCode's watch set is dynamic (a
        // custom `OPENCODE_DB` can point outside the data dir), so it's
        // derived from `opencode_databases` itself in
        // `skill_use_watch_paths`/`is_skill_use_change` instead of a fixed
        // `dir`/`accepts` pair.
        watch: &[],
    },
    UseSource {
        harness: AgentId::PI,
        root: pi_root,
        reader: UseReader::Transcripts {
            list: list_pi_sessions,
            parse: parse_pi_uses_with_file,
        },
        watch: &[SourceWatch {
            dir: pi_root,
            recursive: true,
            accepts: any_path,
        }],
    },
    UseSource {
        harness: AgentId::CURSOR,
        root: cursor_root,
        reader: UseReader::Transcripts {
            list: list_cursor_transcripts,
            parse: parse_cursor_uses_with_file,
        },
        watch: &[SourceWatch {
            dir: cursor_root,
            recursive: true,
            accepts: is_cursor_transcript_path,
        }],
    },
    UseSource {
        harness: AgentId::GROK_BUILD,
        root: grok_root,
        reader: UseReader::Transcripts {
            list: list_grok_sessions,
            parse: parse_grok_uses_with_file,
        },
        watch: &[SourceWatch {
            dir: grok_root,
            recursive: true,
            accepts: is_grok_session_file,
        }],
    },
];

/// A directory the app should watch so session-history changes refresh
/// skill uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillUseWatchPath {
    /// The directory to watch, absolute (`home` joined with the source's
    /// relative watch dir).
    pub path: PathBuf,
    /// Whether the watch should recurse into subdirectories.
    pub recursive: bool,
}

/// The directories to watch for `OpenCode` skill-use changes, derived from
/// `opencode_databases` (the same list the reader itself uses) rather than
/// the data dir alone: the data dir is always included, so a newly created
/// rotated `opencode*.db` is watched before it would even show up in
/// `opencode_databases`'s own listing; the parent of every path
/// `opencode_databases` currently returns is included too, so an
/// `OPENCODE_DB` override that points outside the data dir is watched as
/// well. One source of truth ([`crate::opencode_db::opencode_databases`])
/// for "which databases count", shared with [`is_opencode_skill_use_change`].
/// Takes `databases` rather than calling `opencode_databases(home)` itself
/// so a caller classifying several paths in one batch (`classify_watch_event`)
/// computes the list once and shares it with [`is_opencode_skill_use_change`].
fn opencode_watch_dirs(home: &Path, databases: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = vec![opencode_root(home)];
    for db in databases {
        if let Some(parent) = db.parent() {
            if !dirs.iter().any(|dir| dir == parent) {
                dirs.push(parent.to_path_buf());
            }
        }
    }
    dirs
}

/// True when `path` (or its `-wal` sidecar) is exactly one of the paths
/// `opencode_databases` returns for the sidecar's base name.
fn is_opencode_database_path_or_wal(databases: &[PathBuf], path: &Path) -> bool {
    databases.iter().any(|db| {
        if path == db {
            return true;
        }
        path.to_str()
            .and_then(|p| p.strip_suffix("-wal"))
            .is_some_and(|base| Path::new(base) == db)
    })
}

/// True when a change at `path` counts as an `OpenCode` skill-use change: a
/// `opencode*.db`/`-wal` file directly inside the data dir (the pattern
/// [`is_opencode_database_or_wal`] matches, kept so a rotated file counts
/// even before `opencode_databases` lists it), or `path` (or its `-wal`
/// sidecar) is exactly one of the paths `opencode_databases` currently
/// returns - the same list [`opencode_watch_dirs`] derives its watch set
/// from, so an `OPENCODE_DB` override outside the data dir counts too.
/// Takes `databases` rather than calling `opencode_databases(home)` itself;
/// see [`opencode_watch_dirs`].
fn is_opencode_skill_use_change(home: &Path, path: &Path, databases: &[PathBuf]) -> bool {
    let data_dir = opencode_root(home);
    let in_data_dir = path.parent() == Some(data_dir.as_path())
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| is_opencode_database_or_wal(Path::new(name)));
    in_data_dir || is_opencode_database_path_or_wal(databases, path)
}

/// Whether the installed application has a usage reader for this harness.
pub fn has_usage_reader(harness: &str) -> bool {
    SOURCES.iter().any(|source| source.harness == harness)
}

/// Every directory to watch for skill-use changes, for every source
/// (switched-off harnesses included: a refresh skips them anyway, and the
/// watch set then doesn't depend on settings).
pub fn skill_use_watch_paths(home: &Path) -> Vec<SkillUseWatchPath> {
    skill_use_watch_paths_with_databases(home, &opencode_databases(home))
}

/// Same as [`skill_use_watch_paths`], but takes an already-computed
/// `OpenCode` database list rather than calling `opencode_databases(home)`
/// itself. A caller classifying a batch of paths in one pass
/// (`classify_watch_event`) computes the list once and shares it with
/// [`is_skill_use_change_with_databases`], instead of each call
/// re-reading the data dir.
pub fn skill_use_watch_paths_with_databases(
    home: &Path,
    databases: &[PathBuf],
) -> Vec<SkillUseWatchPath> {
    SOURCES
        .iter()
        .flat_map(|source| source.watch)
        .map(|watch| SkillUseWatchPath {
            path: (watch.dir)(home),
            recursive: watch.recursive,
        })
        .chain(
            opencode_watch_dirs(home, databases)
                .into_iter()
                .map(|path| SkillUseWatchPath {
                    path,
                    recursive: false,
                }),
        )
        .collect()
}

/// True when a change at `path` can change skill uses: `path` is under a
/// recursive watch dir, or directly inside a non-recursive one, and the
/// path relative to that dir passes the watch's `accepts`; or `path` is an
/// `OpenCode` skill-use change per [`is_opencode_skill_use_change`].
pub fn is_skill_use_change(home: &Path, path: &Path) -> bool {
    is_skill_use_change_with_databases(home, path, &opencode_databases(home))
}

/// Same as [`is_skill_use_change`], but takes an already-computed `OpenCode`
/// database list rather than calling `opencode_databases(home)` itself; see
/// [`skill_use_watch_paths_with_databases`].
pub fn is_skill_use_change_with_databases(home: &Path, path: &Path, databases: &[PathBuf]) -> bool {
    SOURCES.iter().flat_map(|source| source.watch).any(|watch| {
        let dir = (watch.dir)(home);
        let Ok(rel) = path.strip_prefix(&dir) else {
            return false;
        };
        if !watch.recursive && rel.components().count() != 1 {
            return false;
        }
        (watch.accepts)(rel)
    }) || is_opencode_skill_use_change(home, path, databases)
}

/// Index of skill uses parsed from local harness session history, cached per
/// file or database so unchanged sources are never re-read. `file_budget`/
/// `run_budget` are not persisted (see `with_budgets` for the test-only
/// override).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillInvocationIndex {
    #[serde(skip)]
    codex_home: Option<PathBuf>,
    #[serde(default)]
    reader_version: u32,
    files: BTreeMap<PathBuf, IndexedTranscript>,
    /// Last resolved root for each refreshed transcript source.
    #[serde(default)]
    transcript_roots: BTreeMap<String, PathBuf>,
    #[serde(default)]
    databases: BTreeMap<PathBuf, IndexedDatabase>,
    #[serde(skip, default = "default_file_budget")]
    file_budget: u64,
    #[serde(skip, default = "default_run_budget")]
    run_budget: u64,
}

impl Default for SkillInvocationIndex {
    fn default() -> Self {
        Self {
            codex_home: None,
            reader_version: USAGE_READER_VERSION,
            files: BTreeMap::new(),
            transcript_roots: BTreeMap::new(),
            databases: BTreeMap::new(),
            file_budget: MAX_FILE_BYTES,
            run_budget: MAX_RUN_BYTES,
        }
    }
}

const RESOLVED_CODEX: UseSource = UseSource {
    harness: AgentId::CODEX,
    root: Path::to_path_buf,
    reader: UseReader::Transcripts {
        list: list_codex_rollouts_at,
        parse: parse_codex_uses_with_file,
    },
    watch: &[
        SourceWatch {
            dir: |root| root.join("sessions"),
            recursive: true,
            accepts: any_path,
        },
        SourceWatch {
            dir: |root| root.join("archived_sessions"),
            recursive: true,
            accepts: any_path,
        },
    ],
};

impl SkillInvocationIndex {
    pub(crate) fn set_codex_home(&mut self, root: PathBuf) {
        self.codex_home = Some(root);
    }

    /// Whether this holds history that a refresh can build on. A refresh
    /// drops everything another reader version wrote.
    pub(crate) fn is_reusable(&self) -> bool {
        self.reader_version == USAGE_READER_VERSION
            && !(self.files.is_empty() && self.databases.is_empty())
    }

    /// A first frame may reuse the previous totals while file stamps are checked,
    /// but never across a reader upgrade or a change of history location.
    pub fn can_preview(&self, home: &Path, sources: &DiscoverySources) -> bool {
        self.is_reusable()
            && SOURCES
                .iter()
                .filter(|source| sources.is_enabled(source.harness))
                .all(|source| match source.reader {
                    UseReader::Transcripts { .. } => {
                        let root = if source.harness == AgentId::CODEX {
                            self.codex_home
                                .clone()
                                .unwrap_or_else(|| (source.root)(home))
                        } else {
                            (source.root)(home)
                        };
                        self.transcript_roots.get(source.harness) == Some(&root)
                    }
                    UseReader::Databases { list, .. } => {
                        let paths = list(home);
                        self.databases.iter().all(|(path, db)| {
                            paths.contains(path) && db.reader_version == DATABASE_READER_VERSION
                        })
                    }
                })
    }

    /// A test-only index with small per-file/per-run budgets, so a backlog
    /// that spans multiple `refresh` passes can be exercised without
    /// generating megabytes of fixture data.
    #[cfg(test)]
    fn with_budgets(file_bytes: u64, run_bytes: u64) -> Self {
        Self {
            file_budget: file_bytes,
            run_budget: run_bytes,
            ..Self::default()
        }
    }

    /// Test-only: forces the next refresh to treat `path` as changed
    /// regardless of its actual stamp, sidestepping filesystem mtime
    /// granularity that a fast rewrite-and-refresh test can otherwise race.
    #[cfg(test)]
    fn clear_database_stamp(&mut self, path: &Path) {
        if let Some(entry) = self.databases.get_mut(path) {
            entry.stamp = DatabaseStamp::default();
        }
    }

    /// Load the cache from `cache_path`. A missing, oversized, or
    /// unparseable cache yields an empty index rather than an error, so a
    /// corrupt cache file never blocks startup. A cache that fails to parse
    /// is renamed to `<path>.corrupt` so it doesn't keep failing on every
    /// startup and the raw bytes are still around to inspect.
    pub fn load_or_empty(cache_path: &Path) -> Self {
        if let Ok(meta) = fs::metadata(cache_path) {
            if meta.len() > MAX_CACHE_BYTES {
                eprintln!(
                    "skill uses: cache is {} bytes, refusing to load",
                    meta.len()
                );
                return Self::default();
            }
        }
        let Ok(content) = fs::read_to_string(cache_path) else {
            return Self::default();
        };
        if let Ok(index) = serde_json::from_str(&content) {
            index
        } else {
            eprintln!("skill uses: cache corrupt");
            let mut corrupt_path = cache_path.as_os_str().to_owned();
            corrupt_path.push(".corrupt");
            if let Err(e) = fs::rename(cache_path, &corrupt_path) {
                eprintln!("skill uses: failed to rename corrupt cache: {e}");
            }
            Self::default()
        }
    }

    /// Load the cache from `cache_path` without ever writing it. Unlike
    /// [`Self::load_or_empty`], a corrupt cache is ignored rather than
    /// renamed, because the file belongs to the desktop app and a CLI or MCP
    /// reader must leave it exactly as it found it.
    pub fn load_read_only(cache_path: &Path) -> Self {
        let too_big = fs::metadata(cache_path).is_ok_and(|meta| meta.len() > MAX_CACHE_BYTES);
        if too_big {
            return Self::default();
        }
        fs::read_to_string(cache_path)
            .ok()
            .and_then(|content| serde_json::from_str(&content).ok())
            .unwrap_or_default()
    }

    /// Persist the cache to `cache_path`, creating its parent directory if
    /// needed. Writes to a sibling `<path>.tmp` file and renames it into
    /// place, so a crash mid-write never leaves a half-written cache file.
    pub fn save(&self, cache_path: &Path) -> Result<(), String> {
        if let Some(parent) = cache_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        let mut tmp_path = cache_path.as_os_str().to_owned();
        tmp_path.push(".tmp");
        let tmp_path = PathBuf::from(tmp_path);
        fs::write(&tmp_path, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp_path, cache_path).map_err(|e| e.to_string())
    }

    fn collect_diagnostics(
        &self,
        home: &Path,
        sources: &DiscoverySources,
        report: &mut SkillUseRefreshReport,
        since: DateTime<Utc>,
        harness: Option<&str>,
    ) {
        let codex_home = self.codex_home.clone();
        for source in SOURCES {
            if harness.is_some_and(|id| id != source.harness) {
                continue;
            }
            let (source, home) = match &codex_home {
                Some(root) if source.harness == AgentId::CODEX => (&RESOLVED_CODEX, root.as_path()),
                _ => (source, home),
            };
            let roots = if source.watch.is_empty() {
                opencode_watch_dirs(home, &opencode_databases(home))
            } else {
                source.watch.iter().map(|watch| (watch.dir)(home)).collect()
            };
            for path in roots {
                let reason = match fs::read_dir(&path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => Some(error.to_string()),
                    Ok(_) if sources.is_enabled(source.harness) => None,
                    Ok(_)
                        if match &source.reader {
                            UseReader::Transcripts { list, .. } => {
                                !list(home).files.iter().any(|file| file.starts_with(&path))
                            }
                            UseReader::Databases { list, .. } => !list(home)
                                .iter()
                                .any(|file| file.starts_with(&path) && file.is_file()),
                        } =>
                    {
                        None
                    }
                    Ok(_) => Some(format!(
                        "{} history disabled in discovery settings",
                        source.harness
                    )),
                };
                if let Some(reason) = reason {
                    let status = if sources.is_enabled(source.harness) {
                        HistoryStatus::Unreadable
                    } else {
                        HistoryStatus::Disabled
                    };
                    report.problem(source.harness, status, path, reason);
                }
            }
        }
        for (path, entry) in &self.files {
            // A damaged record has no reliable timestamp. Only retire
            // its warning when the whole file predates the window.
            if !entry.gaps.is_empty()
                && harness.is_none_or(|id| id == entry.source_harness)
                && sources.is_enabled(&entry.source_harness)
                && (entry.modified == SystemTime::UNIX_EPOCH
                    || DateTime::<Utc>::from(entry.modified) >= since)
            {
                report.problem(
                    &entry.source_harness,
                    HistoryStatus::SkippedRecords,
                    path.clone(),
                    entry.gaps.reason(),
                );
            }
        }
    }

    /// Re-reads every enabled source in `SOURCES` that changed since the
    /// last refresh - transcript files by size/mtime, databases by
    /// [`DatabaseStamp`] - and drops cached entries that no longer exist. A
    /// source whose harness is switched off in `sources` is skipped
    /// entirely: it is neither listed nor does it drop any of its previously
    /// cached entries. Never panics: unreadable dirs/files/databases are
    /// skipped.
    pub fn refresh(&mut self, home: &Path, sources: &DiscoverySources) -> SkillUseRefreshReport {
        self.refresh_since(home, sources, history_start(Utc::now()), None)
    }

    fn refresh_since(
        &mut self,
        home: &Path,
        sources: &DiscoverySources,
        since: DateTime<Utc>,
        harness: Option<&str>,
    ) -> SkillUseRefreshReport {
        if self.reader_version != USAGE_READER_VERSION {
            self.files.clear();
            self.databases.clear();
            self.reader_version = USAGE_READER_VERSION;
        }
        let mut report = SkillUseRefreshReport::default();
        if self.transcript_roots.is_empty() {
            // Legacy caches did not record which root owned each transcript.
            report.files_dropped += self.files.len();
            self.files.clear();
        }
        let mut run_budget = self.run_budget;
        let mut pending = Vec::new();

        let codex_home = self.codex_home.clone();
        for source in SOURCES {
            if harness.is_some_and(|id| id != source.harness) {
                continue;
            }
            let (source, home) = match &codex_home {
                Some(root) if source.harness == AgentId::CODEX => (&RESOLVED_CODEX, root.as_path()),
                _ => (source, home),
            };
            if !sources.is_enabled(source.harness) {
                continue;
            }
            match &source.reader {
                UseReader::Transcripts { list, .. } => {
                    self.collect_transcripts(home, source, *list, &mut pending, &mut report);
                }
                UseReader::Databases { list, read } => {
                    self.refresh_databases(home, source, *list, *read, &mut report);
                }
            }
        }

        // Spend a limited pass on the most recent sessions across all agents.
        // Headless callers read everything and need no sort.
        if run_budget != u64::MAX {
            pending.sort_by_key(|file| std::cmp::Reverse(file.modified));
        }
        self.refresh_transcripts(pending, &mut run_budget, &mut report);
        self.collect_diagnostics(home, sources, &mut report, since, harness);
        report
    }

    /// Reads all changed history for callers that do not run on the UI thread.
    pub(crate) fn refresh_all(
        &mut self,
        home: &Path,
        sources: &DiscoverySources,
        since: DateTime<Utc>,
        harness: Option<&str>,
    ) -> SkillUseRefreshReport {
        let budgets = (self.file_budget, self.run_budget);
        self.file_budget = u64::MAX;
        self.run_budget = u64::MAX;
        let report = self.refresh_since(home, sources, since, harness);
        (self.file_budget, self.run_budget) = budgets;
        report
    }

    fn collect_transcripts<'a>(
        &mut self,
        home: &'a Path,
        source: &'a UseSource,
        list: fn(&Path) -> SourceListing,
        pending: &mut Vec<PendingTranscript<'a>>,
        report: &mut SkillUseRefreshReport,
    ) {
        let owned_root = (source.root)(home);
        if self.transcript_roots.get(source.harness) != Some(&owned_root) {
            let before = self.files.len();
            self.files
                .retain(|_, entry| entry.source_harness != source.harness);
            report.files_dropped += before - self.files.len();
            self.transcript_roots
                .insert(source.harness.to_owned(), owned_root.clone());
        }
        let listing = list(home);
        if listing.files.is_empty() {
            report
                .history_status
                .insert(source.harness.into(), HistoryStatus::NoFiles);
        }
        if listing.incomplete {
            report.incomplete = true;
            report.problem(
                source.harness,
                HistoryStatus::Unreadable,
                owned_root.clone(),
                "Could not list all history directories".into(),
            );
        }
        let listed_dirs = listing.listed_dirs;
        let mut seen: BTreeSet<PathBuf> = BTreeSet::new();

        for path in listing.files {
            seen.insert(path.clone());
            let Ok(meta) = fs::metadata(&path) else {
                report.problem(
                    source.harness,
                    HistoryStatus::Unreadable,
                    path,
                    "Could not inspect transcript".into(),
                );
                continue;
            };
            let size = meta.len();
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);

            // Replay only files with old skip diagnostics, even when the
            // file stamp is unchanged. Clean entries stay warm.
            if self
                .files
                .get(&path)
                .is_some_and(|e| !e.legacy_observations.is_empty())
            {
                self.files.remove(&path);
            }

            // Older caches discarded inherited uses. Replay those Codex rollouts once.
            if source.harness == AgentId::CODEX
                && self
                    .files
                    .get(&path)
                    .is_some_and(|entry| !entry.context.codex_transcript)
            {
                self.files.remove(&path);
            }

            // A Cursor use has its file's modification time, so an append moves
            // the cached uses too. Caches from 0.5.2 and earlier kept the old time.
            if source.harness == AgentId::CURSOR {
                if let Some(entry) = self.files.get_mut(&path) {
                    for use_ in &mut entry.uses {
                        use_.at = DateTime::<Utc>::from(modified);
                    }
                }
            }

            if self.files.get(&path).is_some_and(|e| {
                e.size == size
                    && e.modified == modified
                    && if is_zstd(&path) {
                        e.compressed_complete
                    } else {
                        e.parsed_bytes >= size
                    }
            }) {
                continue;
            }
            pending.push(PendingTranscript {
                home,
                source,
                path,
                meta,
                modified,
            });
        }

        let before = self.files.len();
        self.files.retain(|path, entry| {
            if entry.source_harness != source.harness || seen.contains(path) {
                return true;
            }
            let Some(parent) = path.parent() else {
                return true;
            };
            if listed_dirs.contains(parent) {
                return false;
            }
            // The parent wasn't listed successfully this refresh, but its
            // owning source ran: drop only if the parent directory itself
            // is now gone, not on a merely transient read failure.
            !matches!(
                fs::symlink_metadata(parent),
                Err(e) if e.kind() == io::ErrorKind::NotFound
            )
        });
        report.files_dropped += before - self.files.len();
    }

    fn refresh_transcripts(
        &mut self,
        pending: Vec<PendingTranscript<'_>>,
        run_budget: &mut u64,
        report: &mut SkillUseRefreshReport,
    ) {
        for PendingTranscript {
            home,
            source,
            path,
            meta,
            modified,
        } in pending
        {
            let UseReader::Transcripts { parse, .. } = source.reader else {
                unreachable!("only transcript sources queue files")
            };
            let size = meta.len();
            let log_root = source
                .watch
                .iter()
                .map(|watch| (watch.dir)(home))
                .find(|root| path.starts_with(root))
                .unwrap_or_else(|| (source.root)(home));

            if is_zstd(&path) {
                let file = TranscriptFile {
                    home,
                    path: &path,
                    harness: source.harness,
                    modified: DateTime::<Utc>::from(modified),
                };
                self.refresh_compressed(&file, &log_root, &meta, parse, run_budget, report);
                continue;
            }

            let (start_offset, mut uses, skip_to_newline, mut context) = match self.files.get(&path)
            {
                Some(existing) if existing.size == size && existing.parsed_bytes >= size => {
                    // Same size, but the mtime moved: rewritten in place
                    // at exactly the old length. Reparse from scratch
                    // rather than trusting a byte-for-byte-identical-
                    // looking cache entry.
                    (0, Vec::new(), false, IndexedContext::default())
                }
                Some(existing) if size < existing.parsed_bytes => {
                    (0, Vec::new(), false, IndexedContext::default())
                }
                Some(existing) => {
                    let current_tail = read_tail_sample(&path, existing.parsed_bytes);
                    if current_tail == existing.tail_sample {
                        (
                            existing.parsed_bytes,
                            existing.uses.clone(),
                            existing.skipping_line,
                            existing.context.clone(),
                        )
                    } else {
                        // The bytes just before our resume point no
                        // longer match what we parsed last time: this
                        // wasn't a plain append, so the cached uses may
                        // be stale.
                        (0, Vec::new(), false, IndexedContext::default())
                    }
                }
                None => (0, Vec::new(), false, IndexedContext::default()),
            };

            if *run_budget == 0 {
                report.incomplete = true;
                report.problem(
                    source.harness,
                    HistoryStatus::Indexing,
                    log_root.clone(),
                    "History read byte budget reached".into(),
                );
                continue;
            }

            let file_budget = self.file_budget.min(*run_budget);
            let budget_before = *run_budget;
            let mut gaps = self
                .files
                .get(&path)
                .filter(|_| start_offset > 0)
                .map(|e| e.gaps)
                .unwrap_or_default();
            let Some((text, consumed, skipping_line)) = read_transcript_from_offset(
                &path,
                start_offset,
                file_budget,
                run_budget,
                skip_to_newline,
                &mut gaps,
            ) else {
                report.problem(
                    source.harness,
                    HistoryStatus::Unreadable,
                    path.clone(),
                    "Could not read transcript".into(),
                );
                continue;
            };
            let mut invalid = 0;
            let parsed_bytes = start_offset + consumed;
            let modified_utc = meta
                .modified()
                .map_or_else(|_| Utc::now(), DateTime::<Utc>::from);
            let file = TranscriptFile {
                home,
                path: &path,
                harness: source.harness,
                modified: modified_utc,
            };
            let mut parsed = parse(&file, &text, &mut context, &mut invalid);
            for use_ in &mut parsed {
                use_.use_session
                    .get_or_insert_with(|| log_session(&file, use_.session.as_deref(), false));
            }
            uses.extend(parsed);
            gaps.malformed += invalid as u64;
            if parsed_bytes < size && budget_before.saturating_sub(*run_budget) >= file_budget {
                report.incomplete = true;
                report.problem(
                    source.harness,
                    HistoryStatus::Indexing,
                    log_root.clone(),
                    "Transcript read stopped before end of file".into(),
                );
            }

            report.files_reparsed += 1;
            report.bytes_read += consumed;
            let tail_sample = read_tail_sample(&path, parsed_bytes);
            self.files.insert(
                path,
                IndexedTranscript {
                    source_harness: source.harness.to_owned(),
                    size,
                    modified,
                    parsed_bytes,
                    uses,
                    skipping_line,
                    tail_sample,
                    context,
                    gaps,
                    compressed_complete: false,
                    legacy_observations: Vec::new(),
                },
            );
        }
    }

    fn refresh_compressed(
        &mut self,
        transcript: &TranscriptFile,
        root: &Path,
        meta: &fs::Metadata,
        parse: fn(&TranscriptFile, &str, &mut IndexedContext, &mut usize) -> Vec<SkillInvocation>,
        run_budget: &mut u64,
        report: &mut SkillUseRefreshReport,
    ) {
        let path = transcript.path;
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let previous = self
            .files
            .get(path)
            .filter(|e| e.size == meta.len() && e.modified == modified);
        if previous.is_some_and(|e| e.compressed_complete) {
            return;
        }
        if *run_budget == 0 {
            report.incomplete = true;
            report.problem(
                transcript.harness,
                HistoryStatus::Indexing,
                root.to_path_buf(),
                "History read byte budget reached".into(),
            );
            return;
        }
        let mut entry = previous.cloned().unwrap_or(IndexedTranscript {
            source_harness: transcript.harness.to_owned(),
            size: meta.len(),
            modified,
            parsed_bytes: 0,
            uses: Vec::new(),
            skipping_line: false,
            tail_sample: Vec::new(),
            context: IndexedContext::default(),
            gaps: LineGaps::default(),
            compressed_complete: false,
            legacy_observations: Vec::new(),
        });
        let result = (|| -> io::Result<()> {
            let file = fs::File::open(path)?;
            let mut decoder = zstd::stream::read::Decoder::new(file)?;
            // Zstd has no byte seek. Replay to the decoded offset without buffering it.
            let skipped = io::copy(
                &mut decoder.by_ref().take(entry.parsed_bytes),
                &mut io::sink(),
            )?;
            if skipped != entry.parsed_bytes {
                return Err(io::Error::other(
                    "Compressed transcript changed while reading",
                ));
            }
            let mut reader = BufReader::new(decoder);
            let budget = self.file_budget.min(*run_budget);
            let budget_before = *run_budget;
            let (text, consumed, skipping) = read_transcript_lines(
                &mut reader,
                budget,
                run_budget,
                entry.skipping_line,
                &mut entry.gaps,
            )?;
            let mut invalid = 0;
            let mut parsed = parse(transcript, &text, &mut entry.context, &mut invalid);
            for use_ in &mut parsed {
                use_.use_session
                    .get_or_insert_with(|| log_session(transcript, use_.session.as_deref(), false));
            }
            entry.uses.extend(parsed);
            entry.parsed_bytes += consumed;
            entry.skipping_line = skipping;
            entry.gaps.malformed += invalid as u64;
            report.bytes_read += consumed;
            entry.compressed_complete = budget_before.saturating_sub(*run_budget) < budget;
            Ok(())
        })();
        if let Err(e) = result {
            report.problem(
                transcript.harness,
                HistoryStatus::Unreadable,
                path.to_path_buf(),
                format!("Could not decode compressed transcript: {e}"),
            );
            return;
        }
        report.files_reparsed += 1;
        if !entry.compressed_complete {
            report.incomplete = true;
            report.problem(
                transcript.harness,
                HistoryStatus::Indexing,
                root.to_path_buf(),
                "Compressed transcript read stopped at the byte budget".into(),
            );
        }
        self.files.insert(path.to_path_buf(), entry);
    }

    /// One [`UseReader::Databases`] source's share of `refresh`: lists its
    /// databases, re-queries the ones whose [`DatabaseStamp`] changed, and
    /// drops cached databases under this source's root that are no longer
    /// listed and no longer exist.
    fn refresh_databases(
        &mut self,
        home: &Path,
        source: &UseSource,
        list: fn(&Path) -> Vec<PathBuf>,
        read: fn(&Path, &mut IndexedDatabase) -> bool,
        report: &mut SkillUseRefreshReport,
    ) {
        let owned_root = (source.root)(home);
        let mut seen: BTreeSet<PathBuf> = BTreeSet::new();

        let paths = list(home);
        if paths.is_empty() {
            report
                .history_status
                .insert(source.harness.into(), HistoryStatus::NoFiles);
        }
        for path in paths {
            seen.insert(path.clone());
            let stamp = database_stamp(&path);
            let cached = self
                .databases
                .get(&path)
                .filter(|db| db.reader_version == DATABASE_READER_VERSION);
            if cached.is_some_and(|existing| existing.stamp == stamp) {
                continue;
            }

            let mut entry = cached.cloned().unwrap_or_default();
            if read(&path, &mut entry) {
                entry.reader_version = DATABASE_READER_VERSION;
                entry.stamp = stamp;
                self.databases.insert(path, entry);
                report.databases_read += 1;
            } else {
                report.problem(
                    source.harness,
                    HistoryStatus::Unreadable,
                    path,
                    "Could not read history database".into(),
                );
            }
            // A failed read leaves the old cached stamp in place, so the
            // next refresh retries it on its own - `report.incomplete`
            // wouldn't add anything here, and a persistently unreadable
            // database would otherwise wedge it on forever.
        }

        let before = self.databases.len();
        self.databases.retain(|path, _| {
            if seen.contains(path) {
                return true;
            }
            if !path.starts_with(&owned_root) {
                return true;
            }
            !matches!(
                fs::symlink_metadata(path),
                Err(e) if e.kind() == io::ErrorKind::NotFound
            )
        });
        report.files_dropped += before - self.databases.len();
    }

    /// Per-skill use totals over the last 30 days of cached history, with the
    /// rolling windows computed relative to `now`, over uses `filter` counts.
    pub fn stats_at(
        &self,
        now: DateTime<Utc>,
        filter: &SkillUseFilter,
    ) -> Vec<SkillInvocationStats> {
        skill_stats(self.all_uses(), filter, now)
    }

    /// Count installed skills' activity and identify the agents whose retained history
    /// was readable, including records for skills that have since been removed.
    pub fn stats_with_history_at(
        &self,
        now: DateTime<Utc>,
        filter: &SkillUseFilter,
    ) -> (Vec<SkillInvocationStats>, BTreeSet<String>) {
        let start = history_start(now);
        let mut agents = BTreeSet::new();
        let records = self.all_uses().inspect(|record| {
            if is_retained_usage(record, start, filter.sources) {
                agents.insert(record.harness.as_str());
            }
        });
        let stats = skill_stats(records, filter, now);
        (stats, agents.into_iter().map(str::to_owned).collect())
    }

    /// Per-day use counts over the last 30 days, relative to `now`, over uses
    /// `filter` counts.
    pub fn heatmap_at(&self, now: DateTime<Utc>, filter: &SkillUseFilter) -> InvocationHeatmap {
        skill_heatmap(self.all_uses(), filter, now)
    }

    /// File uses plus database uses, with the best available copy of missing
    /// Codex parent history. A database row id (`"<table>:<id>"`)
    /// that appears in more than one database (`opencode-next.db` rows get
    /// copied into `opencode.db`) counts once: databases are visited in
    /// path order and the first one to have a row wins.
    pub(crate) fn all_uses(&self) -> impl Iterator<Item = &SkillInvocation> {
        let mut seen_row_ids: BTreeSet<&str> = BTreeSet::new();
        let database_uses: Vec<&SkillInvocation> = self
            .databases
            .values()
            .flat_map(|database| database.rows.iter())
            .filter(move |(row_id, _)| seen_row_ids.insert(row_id.as_str()))
            .flat_map(|(_, uses)| uses.iter())
            .collect();
        let mut seen_uuids = BTreeSet::new();
        let claude_subagent =
            |path: &Path| is_subagent_log(path) || is_legacy_claude_subagent_log(path);
        let claude_uses = self
            .files
            .iter()
            .filter(move |(path, _)| !claude_subagent(path))
            .chain(
                self.files
                    .iter()
                    .filter(move |(path, _)| claude_subagent(path)),
            )
            .flat_map(|(_, t)| t.context.claude_records.iter())
            .filter(move |(key, _)| seen_uuids.insert(key.as_str()))
            .flat_map(|(_, uses)| uses.iter());
        self.files
            .values()
            .flat_map(|t| t.uses.iter())
            .chain(claude_uses)
            .chain(self.orphaned_codex_uses())
            .chain(database_uses)
    }

    fn orphaned_codex_uses(&self) -> impl Iterator<Item = &SkillInvocation> {
        let mut by_parent: BTreeMap<&str, &[SkillInvocation]> = BTreeMap::new();
        for fork in self
            .files
            .values()
            .filter_map(|entry| entry.context.codex_fork.as_deref())
        {
            // Sibling forks copy prefixes of the same parent history. Use the
            // copy with the most parsed skill uses so siblings count it once.
            let uses = by_parent.entry(&fork.parent_session).or_default();
            if fork.uses.len() > uses.len() {
                *uses = &fork.uses;
            }
        }
        if !by_parent.is_empty() {
            for entry in self
                .files
                .values()
                .filter(|entry| entry.context.codex_transcript)
            {
                if let Some(session) = entry.context.transcript.session.as_deref() {
                    by_parent.remove(session);
                }
            }
        }
        by_parent.into_values().flatten()
    }
}

/// Read the up to `TAIL_SAMPLE_BYTES` bytes of `path` immediately before
/// `offset`, used to detect a same-size (or still-growing) rewrite that
/// size/mtime alone can't distinguish from a plain append. An unreadable
/// path, or `offset == 0`, yields an empty sample.
fn read_tail_sample(path: &Path, offset: u64) -> Vec<u8> {
    let start = offset.saturating_sub(TAIL_SAMPLE_BYTES);
    let len = (offset - start) as usize;
    if len == 0 {
        return Vec::new();
    }
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = vec![0u8; len];
    match file.read_exact(&mut buf) {
        Ok(()) => buf,
        Err(_) => Vec::new(),
    }
}

/// Read complete records. Leave an unfinished tail at its previous offset.
fn read_transcript_from_offset(
    path: &Path,
    start_offset: u64,
    file_budget: u64,
    run_budget: &mut u64,
    skip_to_newline: bool,
    gaps: &mut LineGaps,
) -> Option<(String, u64, bool)> {
    let mut file = fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(start_offset)).ok()?;
    read_transcript_lines(
        &mut BufReader::new(file),
        file_budget,
        run_budget,
        skip_to_newline,
        gaps,
    )
    .ok()
}

fn could_hold_skill_use(bytes: &[u8]) -> bool {
    [
        "SKILL.md",
        "<skill",
        "\"Skill\"",
        "<command-name>",
        LOCAL_COMMAND_MARKER,
        "session_meta",
        "\"session\"",
        "\"skills\"",
        "user_message_chunk",
        "tool_call",
    ]
    .iter()
    .any(|marker| memchr::memmem::find(bytes, marker.as_bytes()).is_some())
}

fn read_transcript_lines(
    reader: &mut impl BufRead,
    budget: u64,
    run_budget: &mut u64,
    mut skipping: bool,
    gaps: &mut LineGaps,
) -> io::Result<(String, u64, bool)> {
    const SKILL_LINE_CAP: usize = 32 * 1024 * 1024;
    let mut text = String::new();
    let mut consumed = 0;
    while consumed < budget {
        // Retry a split record from its beginning on the next pass. Only
        // the first record can exceed the file slice, never the run budget.
        let limit = if consumed == 0 && !skipping {
            budget.max((SKILL_LINE_CAP as u64 + 1).min(*run_budget))
        } else {
            budget
        };
        let mut line = Vec::new();
        let mut length = 0;
        loop {
            let mut chunk = Vec::new();
            let n = reader
                .by_ref()
                .take((MAX_LINE_BYTES as u64).min(limit - consumed))
                .read_until(b'\n', &mut chunk)?;
            if n == 0 {
                return Ok((text, consumed - length, skipping));
            }
            consumed += n as u64;
            length += n as u64;
            *run_budget = run_budget.saturating_sub(n as u64);
            if !skipping && length <= SKILL_LINE_CAP as u64 {
                line.extend_from_slice(&chunk);
            }
            if chunk.last() == Some(&b'\n') {
                break;
            }
            if consumed == limit {
                if skipping || length > SKILL_LINE_CAP as u64 {
                    if !skipping {
                        gaps.oversized += 1;
                    }
                    return Ok((text, consumed, true));
                }
                return Ok((text, consumed - length, false));
            }
        }
        if skipping {
            skipping = false;
            text.push('\n');
            continue;
        }
        if length > SKILL_LINE_CAP as u64 {
            gaps.oversized += 1;
            text.push('\n');
            continue;
        }
        if length > MAX_LINE_BYTES as u64 && !could_hold_skill_use(&line) {
            text.push('\n');
            continue;
        }
        if let Ok(line) = std::str::from_utf8(&line) {
            text.push_str(line);
        } else {
            gaps.invalid_utf8 += 1;
            text.push('\n');
        }
    }
    Ok((text, consumed, skipping))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::skill_uses::SkillTrigger;
    use std::collections::BTreeSet as StdBTreeSet;
    use std::time::Duration;

    #[test]
    fn usage_disabled_empty_root_stays_complete_instead_of_inventing_a_gap() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".codex/sessions");
        fs::create_dir_all(&root).unwrap();
        let mut sources = DiscoverySources::default();
        sources.set("codex", false);
        let mut index = SkillInvocationIndex::default();
        assert!(index.refresh(home.path(), &sources).observations.is_empty());
        fs::write(root.join("session.jsonl"), "{}\n").unwrap();
        assert_eq!(
            index.refresh(home.path(), &sources).history_status["codex"],
            HistoryStatus::Disabled
        );
    }

    fn skill_line(skill: &str, timestamp: &str, cwd: &str) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{timestamp}","cwd":"{cwd}","message":{{"content":[{{"type":"tool_use","name":"Skill","input":{{"skill":"{skill}"}}}}]}}}}"#
        )
    }

    fn write_transcript(
        dir: &Path,
        name: &str,
        skill: &str,
        timestamp: &str,
        cwd: &str,
    ) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, format!("{}\n", skill_line(skill, timestamp, cwd))).unwrap();
        path
    }

    fn known(skills: &[&str]) -> StdBTreeSet<String> {
        skills
            .iter()
            .map(std::string::ToString::to_string)
            .collect()
    }

    fn filter<'a>(
        known_skills: &'a StdBTreeSet<String>,
        sources: &'a DiscoverySources,
    ) -> SkillUseFilter<'a> {
        SkillUseFilter {
            known_skills,
            sources,
        }
    }

    /// Stats as of one minute after the newest indexed use, so a fixture with
    /// fixed timestamps stays inside the 30-day history.
    fn stats(
        index: &SkillInvocationIndex,
        known_skills: &StdBTreeSet<String>,
        sources: &DiscoverySources,
    ) -> Vec<SkillInvocationStats> {
        let now = index
            .all_uses()
            .map(|use_| use_.at)
            .max()
            .map_or_else(Utc::now, |at| at + chrono::Duration::minutes(1));
        index.stats_at(now, &filter(known_skills, sources))
    }

    fn usage(
        home: &Path,
        skills: &StdBTreeSet<String>,
        now: DateTime<Utc>,
    ) -> crate::usage_report::UsageHistory {
        let inventory = skill_studio_core::dto::Inventory {
            lock_only: Vec::new(),
            skills: Vec::new(),
            projects: Vec::new(),
            completeness: skill_studio_core::dto::Completeness::Complete,
            observations: Vec::new(),
            unread_roots: Vec::new(),
            timings: Vec::new(),
        };
        crate::usage_report::SkillUsage::default().history(
            home,
            &inventory,
            30,
            now,
            &Default::default(),
            skills,
        )
    }

    /// The Codex and pi fixtures write fixed 2026-09-16 timestamps, so their stats read the
    /// window from the next day. A wall-clock `now` ages them out of the 30-day window.
    fn stats_on_fixture_day(
        index: &SkillInvocationIndex,
        known_skills: &StdBTreeSet<String>,
        sources: &DiscoverySources,
    ) -> Vec<SkillInvocationStats> {
        let now = DateTime::parse_from_rfc3339("2026-09-17T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        index.stats_at(now, &filter(known_skills, sources))
    }

    #[test]
    fn refreshing_usage_excludes_a_confirmed_builtin_but_keeps_a_typed_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join(CLAUDE_PROJECTS_ROOT).join("-proj");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("s.jsonl");
        let typed = |name: &str| {
            serde_json::json!({
                "type":"user", "uuid":name, "sessionId":"s", "timestamp":"2026-11-21T12:00:00Z",
                "message":{"content":format!("<command-name>/{name}</command-name>")}
            })
            .to_string()
        };
        let first = format!("{}\n{}\n", typed("release-summary"), typed("context"));
        fs::write(&path, &first).unwrap();
        let mut index = SkillInvocationIndex::default();
        let sources = DiscoverySources::default();
        index.refresh(tmp.path(), &sources);
        let local = serde_json::json!({"type":"system","subtype":"local_command","sessionId":"s","parentUuid":"context","commandRun":{"command":"context","args":""}});
        fs::write(&path, format!("{first}{local}\n")).unwrap();
        index.refresh(tmp.path(), &sources);
        assert_eq!(
            index
                .all_uses()
                .map(|u| u.skill.as_str())
                .collect::<Vec<_>>(),
            ["release-summary"]
        );
    }

    #[test]
    fn claude_records_with_one_uuid_in_two_sessions_both_count() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-proj");
        fs::create_dir_all(&dir).unwrap();
        for session in ["one", "two"] {
            let mut value: serde_json::Value =
                serde_json::from_str(&skill_line("deploy", "2026-09-16T12:00:00Z", "/proj"))
                    .unwrap();
            value["uuid"] = "shared".into();
            value["sessionId"] = session.into();
            fs::write(
                dir.join(format!("{session}.jsonl")),
                value.to_string() + "\n",
            )
            .unwrap();
        }
        let mut index = SkillInvocationIndex::default();
        index.refresh(home, &DiscoverySources::default());
        assert_eq!(
            index.all_uses().count(),
            2,
            "a uuid seen in another session is a different use, not a resumed copy"
        );
    }

    #[test]
    fn resumed_claude_records_count_once_across_files_and_cached_refreshes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-proj");
        fs::create_dir_all(&dir).unwrap();
        let record = |uuid: &str| {
            let mut value: serde_json::Value =
                serde_json::from_str(&skill_line("deploy", "2026-09-16T12:00:00Z", "/proj"))
                    .unwrap();
            value["uuid"] = uuid.into();
            value.to_string() + "\n"
        };
        let path = dir.join("a.jsonl");
        fs::write(&path, record("first").repeat(2)).unwrap();
        fs::write(dir.join("b.jsonl"), record("first")).unwrap();
        let sources = DiscoverySources::default();
        let mut index = SkillInvocationIndex::default();
        index.refresh(home, &sources);
        assert_eq!(
            index.all_uses().count(),
            1,
            "resumed and copied UUIDs must count once"
        );
        let cache = home.join("cache.json");
        index.save(&cache).unwrap();
        let mut index = SkillInvocationIndex::load_or_empty(&cache);
        let mut content = fs::read_to_string(&path).unwrap();
        let appended = record("first") + &record("second");
        content.push_str(&appended);
        fs::write(&path, content).unwrap();
        let refresh = index.refresh(home, &sources);
        assert_eq!(
            refresh.bytes_read,
            appended.len() as u64,
            "resume from the cached offset"
        );
        assert_eq!(
            index.all_uses().count(),
            2,
            "cached UUIDs must not count again, but new UUIDs must count"
        );
        fs::remove_file(&path).unwrap();
        index.refresh(home, &sources);
        assert_eq!(
            index.all_uses().count(),
            1,
            "a surviving copy must still count after the original is deleted"
        );
    }

    #[test]
    fn refresh_skips_unchanged_files() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        write_transcript(
            &session_dir,
            "session.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        let first = index.refresh(home, &sources);
        assert_eq!(first.files_reparsed, 1);
        assert_eq!(stats(&index, &known_skills, &sources).len(), 1);

        let second = index.refresh(home, &sources);
        assert_eq!(second.files_reparsed, 0);
    }

    #[test]
    fn refresh_drops_deleted_files() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        let path = write_transcript(
            &session_dir,
            "session.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        assert_eq!(stats(&index, &known_skills, &sources).len(), 1);

        fs::remove_file(&path).unwrap();
        let report = index.refresh(home, &sources);
        assert_eq!(report.files_dropped, 1);
        assert!(stats(&index, &known_skills, &sources).is_empty());
    }

    #[test]
    fn switching_to_missing_claude_projects_drops_former_history_and_stays_complete() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        write_transcript(
            &home.join(CLAUDE_PROJECTS_ROOT).join("-my-project"),
            "session.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );
        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        assert_eq!(stats(&index, &known_skills, &sources).len(), 1);

        // Switching to a home without Claude history is a complete scan of
        // an empty source, even when the former home still has its logs.
        let missing_home = tmp.path().join("missing-home");
        fs::create_dir_all(&missing_home).unwrap();
        let report = index.refresh(&missing_home, &sources);
        assert!(!report.incomplete);
        assert_eq!(report.files_dropped, 1);
        assert!(stats(&index, &known_skills, &sources).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn permission_denied_projects_dir_reports_incomplete() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let projects_dir = home.join(CLAUDE_PROJECTS_ROOT);
        fs::create_dir_all(&projects_dir).unwrap();
        fs::set_permissions(&projects_dir, fs::Permissions::from_mode(0o000)).unwrap();

        let mut index = SkillInvocationIndex::default();
        let sources = DiscoverySources::default();
        let report = index.refresh(home, &sources);

        // Restore permissions so the tempdir can be cleaned up regardless of
        // the assertion outcome.
        fs::set_permissions(&projects_dir, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(report.incomplete);
    }

    #[test]
    fn stats_totals_last_30_days_and_by_project_30_days() {
        let mut index = SkillInvocationIndex::default();
        let recent = Utc::now().to_rfc3339();
        let old = (Utc::now() - chrono::Duration::days(60)).to_rfc3339();
        let session_dir = tempfile::tempdir().unwrap();
        let home = session_dir.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-p");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.jsonl"),
            format!(
                "{}\n{}\n{}\n",
                skill_line("write-tests", &recent, "/proj-a"),
                skill_line("write-tests", &recent, "/proj-b"),
                skill_line("write-tests", &old, "/proj-a"),
            ),
        )
        .unwrap();

        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        let stats = stats(&index, &known_skills, &sources);
        assert_eq!(stats.len(), 1, "the 60-day-old use is before the history");
        assert_eq!(stats[0].last_24_hours, 2);
        assert_eq!(stats[0].last_7_days, 2);
        assert_eq!(stats[0].last_14_days, 2);
        assert_eq!(stats[0].last_30_days, 2);
        assert_eq!(stats[0].by_project_30_days.get("/proj-a"), Some(&1));
        assert_eq!(stats[0].by_project_30_days.get("/proj-b"), Some(&1));
        let today = Utc::now().format("%Y-%m-%d").to_string();
        assert_eq!(stats[0].by_day.get(&today), Some(&2));
    }

    #[test]
    fn stats_at_windows_are_relative_to_the_given_now() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let now = Utc::now();
        let twenty_five_hours_ago = (now - chrono::Duration::hours(25)).to_rfc3339();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-p");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.jsonl"),
            format!(
                "{}\n",
                skill_line("write-tests", &twenty_five_hours_ago, "/proj-a")
            ),
        )
        .unwrap();

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        let stats = index.stats_at(now, &filter(&known_skills, &sources));
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].last_24_hours, 0, "25h-old use counted in 24h");
        assert_eq!(stats[0].last_7_days, 1, "25h-old use missing from 7d");
    }

    #[test]
    fn heatmap_buckets_by_day() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let today = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-p");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.jsonl"),
            format!(
                "{}\n{}\n",
                skill_line("write-tests", &today, "/proj-a"),
                skill_line("lint-code", &today, "/proj-a"),
            ),
        )
        .unwrap();

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests", "lint-code"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        let heatmap = index.heatmap_at(Utc::now(), &filter(&known_skills, &sources));
        assert_eq!(heatmap.days.len(), 1);
        assert_eq!(*heatmap.days.values().next().unwrap(), 2);
    }

    #[test]
    fn oversized_line_is_skipped_and_later_lines_still_count() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-huge-line");
        fs::create_dir_all(&dir).unwrap();
        let mut content = vec![b'x'; MAX_LINE_BYTES + 1024];
        content.push(b'\n');
        content.extend(skill_line("write-tests", "2026-08-01T12:00:00Z", "/proj").into_bytes());
        content.push(b'\n');
        fs::write(dir.join("session.jsonl"), content).unwrap();

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        let stats = stats(&index, &known_skills, &sources);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].skill, "write-tests");
        assert_eq!(stats[0].last_30_days, 1);
    }

    #[test]
    fn truncated_transcript_is_reparsed_from_scratch() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        let path = write_transcript(
            &session_dir,
            "session.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests", "lint-code"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 1);

        fs::write(
            &path,
            format!(
                "{}\n",
                skill_line("lint-code", "2026-08-02T12:00:00Z", "/other")
            ),
        )
        .unwrap();
        index.refresh(home, &sources);
        let stats = stats(&index, &known_skills, &sources);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].skill, "lint-code");
    }

    #[test]
    fn file_larger_than_budget_finishes_over_multiple_refreshes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        fs::create_dir_all(&session_dir).unwrap();
        let mut content = String::new();
        for i in 0..20 {
            content.push_str(&skill_line(
                "write-tests",
                "2026-08-01T12:00:00Z",
                &format!("/proj-{i}"),
            ));
            content.push('\n');
        }
        fs::write(session_dir.join("session.jsonl"), &content).unwrap();

        let mut index = SkillInvocationIndex::with_budgets(200, 200);
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        let first = index.refresh(home, &sources);
        assert!(first.incomplete);
        assert!(stats(&index, &known_skills, &sources)[0].last_30_days < 20);

        let mut passes = 0;
        loop {
            let report = index.refresh(home, &sources);
            passes += 1;
            if !report.incomplete {
                break;
            }
            assert!(passes < 50, "backlog never drained");
        }
        assert_eq!(index.all_uses().count(), 20);
        assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 20);
    }

    #[test]
    fn partial_final_line_is_not_committed_until_terminated() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        fs::create_dir_all(&session_dir).unwrap();
        let path = session_dir.join("session.jsonl");
        let full = skill_line("write-tests", "2026-08-01T12:00:00Z", "/my-project");
        let half = &full[..full.len() / 2];
        fs::write(&path, half).unwrap();

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        assert!(
            stats(&index, &known_skills, &sources).is_empty(),
            "half-written record was committed"
        );
        assert_eq!(index.files.get(&path).unwrap().parsed_bytes, 0);

        fs::write(&path, format!("{full}\n")).unwrap();
        index.refresh(home, &sources);
        let stats = stats(&index, &known_skills, &sources);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].skill, "write-tests");
    }

    #[test]
    fn recent_history_appears_before_an_older_session_exhausts_the_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("a.jsonl");
        let new = dir.join("z.jsonl");
        for (path, skill) in [(&old, "old"), (&new, "recent")] {
            let line = skill_line(skill, "2026-08-01T12:00:00Z", "/proj");
            fs::write(
                path,
                format!("{{bad json}}\n{line}\n{}", "{}\n".repeat(100)),
            )
            .unwrap();
        }
        fs::File::open(old)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let mut index = SkillInvocationIndex::with_budgets(300, 300);
        let sources = DiscoverySources::default();
        let initial = index.refresh(home, &sources);
        assert_eq!(
            initial.history_status.get("claude-code"),
            Some(&HistoryStatus::Indexing)
        );
        let first: Vec<_> = index.all_uses().map(|u| u.skill.as_str()).collect();
        assert_eq!(first, ["recent"]);
        for _ in 0..5 {
            if !index.refresh(home, &sources).incomplete {
                break;
            }
        }
        assert_eq!(index.all_uses().count(), 2);
        assert_eq!(
            index
                .refresh(home, &sources)
                .history_status
                .get("claude-code"),
            Some(&HistoryStatus::SkippedRecords)
        );
    }

    #[test]
    fn usage_retries_a_record_split_by_the_run_budget_even_when_larger_than_a_file_slice() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.jsonl"), "{}\n".repeat(60)).unwrap();
        let line = skill_line("write-tests", "2026-08-01T12:00:00Z", "/proj");
        let content = format!("{line}{}\n{line}\n", " ".repeat(150));
        fs::write(
            dir.join("b.jsonl.zst"),
            zstd::stream::encode_all(content.as_bytes(), 1).unwrap(),
        )
        .unwrap();
        let mut index = SkillInvocationIndex::with_budgets(200, 350);
        let sources = DiscoverySources::default();
        for _ in 0..5 {
            if !index.refresh(home, &sources).incomplete {
                break;
            }
        }
        assert_eq!(index.all_uses().count(), 2);
        assert!(index.refresh(home, &sources).observations.is_empty());
    }

    #[test]
    fn oversized_unterminated_tail_waits_for_the_next_append() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        fs::create_dir_all(&session_dir).unwrap();
        let path = session_dir.join("session.jsonl");
        let content = vec![b'x'; MAX_LINE_BYTES + 1024];
        fs::write(&path, &content).unwrap();

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        let first = index.refresh(home, &sources);
        assert!(!first.incomplete);
        let entry = index.files.get(&path).unwrap();
        assert_eq!(entry.parsed_bytes, 0);
        assert!(!entry.skipping_line);
        assert!(stats(&index, &known_skills, &sources).is_empty());

        let second = index.refresh(home, &sources);
        assert_eq!(second.files_reparsed, 1);
        assert!(!second.incomplete);
        assert_eq!(index.files.get(&path).unwrap().parsed_bytes, 0);
        assert!(stats(&index, &known_skills, &sources).is_empty());
    }

    #[test]
    fn truncate_and_regrow_clears_stale_uses_via_tail_sample() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        let path = write_transcript(
            &session_dir,
            "session.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests", "lint-code"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        assert_eq!(
            stats(&index, &known_skills, &sources)[0].skill,
            "write-tests"
        );

        // Regrow past the old length, so refresh reaches the tail-sample
        // check instead of the shorter-file branch: the bytes before the old
        // end no longer match, so the file is parsed again from the start.
        let old_len = fs::metadata(&path).unwrap().len();
        let mut new_content = String::from("short\n");
        new_content.push_str(&skill_line("lint-code", "2026-08-02T12:00:00Z", "/other"));
        new_content.push('\n');
        new_content.push_str(&"\n".repeat(old_len as usize));
        assert!(new_content.len() as u64 > old_len);
        fs::write(&path, &new_content).unwrap();

        index.refresh(home, &sources);
        let stats = stats(&index, &known_skills, &sources);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].skill, "lint-code");
    }

    /// Flow: a Claude Code transcript is refreshed once, appended to, and
    /// refreshed again (resume); then it is truncated and rewritten with
    /// different content at the same size and refreshed a third time
    /// (rewrite).
    /// Expectation: the append is picked up without reparsing the first
    /// line (`files_reparsed` stays `0` on the append pass, since the
    /// resumed read only consumes the new bytes), and the rewrite is
    /// detected and fully reparsed, so only the rewrite's skill remains in
    /// the index.
    /// Failure here (an appended use going missing, or a rewrite's stale
    /// use surviving alongside the new one) would mean Activity shows a
    /// Claude Code use that never happened, or drops one that did.
    #[test]
    fn claude_code_transcript_reader_resumes_from_a_byte_offset_and_detects_a_rewrite_or_names_the_missed_use(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        let path = write_transcript(
            &session_dir,
            "session.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests", "lint-code", "run-tests"]);
        let sources = DiscoverySources::default();
        let first = index.refresh(home, &sources);
        assert_eq!(first.files_reparsed, 1);
        assert_eq!(
            stats(&index, &known_skills, &sources)[0].skill,
            "write-tests"
        );

        // Append: the resumed read only sees the new line, not a reparse.
        let size_before_append = fs::metadata(&path).unwrap().len();
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        writeln!(
            file,
            "{}",
            skill_line("lint-code", "2026-08-02T12:00:00Z", "/my-project")
        )
        .unwrap();
        drop(file);
        let appended_len = fs::metadata(&path).unwrap().len() - size_before_append;
        let appended = index.refresh(home, &sources);
        assert_eq!(
            appended.bytes_read, appended_len,
            "an append must be resumed from the byte offset, not reparsed from 0"
        );
        let after_append: Vec<_> = stats(&index, &known_skills, &sources)
            .into_iter()
            .map(|s| s.skill)
            .collect();
        assert_eq!(
            after_append.len(),
            2,
            "the appended use was missed: {after_append:?}"
        );
        assert!(after_append.contains(&"write-tests".to_string()));
        assert!(after_append.contains(&"lint-code".to_string()));

        // Rewrite: same byte length as the file above, different content.
        let before_rewrite_size = fs::metadata(&path).unwrap().len();
        let rewritten = format!(
            "{}\n",
            skill_line("run-tests", "2026-08-03T12:00:00Z", "/my-project")
        );
        let padded = format!("{:1$}", rewritten, before_rewrite_size as usize);
        assert_eq!(padded.len() as u64, before_rewrite_size);
        fs::write(&path, &padded).unwrap();
        let bumped_mtime =
            fs::metadata(&path).unwrap().modified().unwrap() + Duration::from_secs(1);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(bumped_mtime)
            .unwrap();

        index.refresh(home, &sources);
        let after_rewrite = stats(&index, &known_skills, &sources);
        assert_eq!(
            after_rewrite.len(),
            1,
            "a rewrite must clear the stale uses from before it: {after_rewrite:?}"
        );
        assert_eq!(after_rewrite[0].skill, "run-tests");
    }

    #[test]
    fn corrupt_cache_yields_empty_index_and_leaves_a_corrupt_file() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_path = tmp.path().join("skill-uses.json");
        fs::write(&cache_path, "not valid json").unwrap();

        let index = SkillInvocationIndex::load_or_empty(&cache_path);
        assert!(index.files.is_empty());
        assert!(!cache_path.exists());
        assert!(cache_path
            .with_file_name("skill-uses.json.corrupt")
            .exists());
    }
    #[test]
    fn claude_subagent_read_keeps_native_session_for_desktop_and_separate_usage() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("p");
        fs::create_dir_all(dir.join("s1/subagents")).unwrap();
        let now = Utc::now();
        let mut parent: serde_json::Value =
            serde_json::from_str(&skill_line("foo", &now.to_rfc3339(), "/proj")).unwrap();
        parent["sessionId"] = "s1".into();
        parent["uuid"] = "parent".into();
        let mut child = serde_json::json!({
            "type": "assistant", "sessionId": "s1", "uuid": "child", "timestamp": now.to_rfc3339(),
            "message": {"content": [{"type": "tool_use", "name": "Read", "input": {"file_path": "/x/skills/foo/SKILL.md"}}]}
        });
        fs::write(dir.join("s1.jsonl"), parent.to_string() + "\n").unwrap();
        fs::write(
            dir.join("s1/subagents/sub1.jsonl"),
            child.to_string() + "\n",
        )
        .unwrap();
        // An agent of a workflow run writes two folders deeper.
        let run = dir.join("s1/subagents/workflows/wf_1");
        fs::create_dir_all(&run).unwrap();
        child["uuid"] = "workflow-child".into();
        child["isSidechain"] = true.into();
        fs::write(run.join("agent-1.jsonl"), child.to_string() + "\n").unwrap();
        let mut index = SkillInvocationIndex::default();
        let skills = known(&["foo"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        assert_eq!(index.all_uses().count(), 3);
        assert!(index
            .all_uses()
            .all(|use_| use_.session.as_deref() == Some("s1")));
        assert_eq!(stats(&index, &skills, &sources)[0].last_30_days, 1);
        let report = usage(home, &skills, now);
        assert_eq!(report.rows[0].recent_uses, 3);
        assert_eq!(report.rows[0].sessions, 3);
        let cache = home.join("index.json");
        index.save(&cache).unwrap();
        let loaded = SkillInvocationIndex::load_read_only(&cache);
        assert_eq!(
            loaded.all_uses().collect::<Vec<_>>(),
            index.all_uses().collect::<Vec<_>>()
        );
    }

    #[test]
    fn typed_command_and_its_is_meta_copy_give_one_user_use() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(CLAUDE_PROJECTS_ROOT).join("-p");
        fs::create_dir_all(&dir).unwrap();
        let typed_at = Utc::now().to_rfc3339();
        let meta_at = (Utc::now() + chrono::Duration::seconds(1)).to_rfc3339();
        let typed = format!(
            r#"{{"type":"user","timestamp":"{typed_at}","message":{{"content":"<command-message>deploy</command-message>\n<command-name>/deploy</command-name>"}}}}"#
        );
        let meta_copy = format!(
            r#"{{"type":"user","timestamp":"{meta_at}","isMeta":true,"message":{{"content":[{{"type":"text","text":"<command-name>/deploy</command-name>"}}]}}}}"#
        );
        fs::write(dir.join("session.jsonl"), format!("{typed}\n{meta_copy}\n")).unwrap();

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["deploy"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        let stats = stats(&index, &known_skills, &sources);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].skill, "deploy");
        assert_eq!(stats[0].last_30_days, 1);
        assert_eq!(stats[0].by_trigger_30_days.user, 1);
        let _ = SkillTrigger::User; // referenced for readability of the assertion above
    }

    #[test]
    fn switched_off_harness_reads_nothing_and_keeps_cached_uses() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("-my-project");
        write_transcript(
            &session_dir,
            "session.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let enabled = DiscoverySources::default();
        index.refresh(home, &enabled);
        assert_eq!(stats(&index, &known_skills, &enabled).len(), 1);

        let mut off = DiscoverySources::default();
        off.set("claude-code", false);
        let report = index.refresh(home, &off);
        assert_eq!(report.files_reparsed, 0);
        assert_eq!(index.files.len(), 1, "cached entries are kept");
        assert!(stats(&index, &known_skills, &off).is_empty());
    }

    #[test]
    fn deleting_a_session_directory_drops_its_subagent_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let session_dir = home.join(CLAUDE_PROJECTS_ROOT).join("p/s1");
        write_transcript(
            &session_dir.join("subagents"),
            "a.jsonl",
            "write-tests",
            "2026-08-01T12:00:00Z",
            "/my-project",
        );

        let mut index = SkillInvocationIndex::default();
        let known_skills = known(&["write-tests"]);
        let sources = DiscoverySources::default();
        index.refresh(home, &sources);
        assert_eq!(stats(&index, &known_skills, &sources).len(), 1);

        fs::remove_dir_all(&session_dir).unwrap();
        let report = index.refresh(home, &sources);
        assert_eq!(report.files_dropped, 1);
        assert!(stats(&index, &known_skills, &sources).is_empty());
    }
    #[test]
    fn is_skill_use_change_matches_opencode_databases_and_claude_transcripts() {
        let home = PathBuf::from("/home/tester");
        assert!(is_skill_use_change(
            &home,
            &home.join(".local/share/opencode/opencode.db"),
        ));
        assert!(is_skill_use_change(
            &home,
            &home.join(".local/share/opencode/opencode-next.db-wal"),
        ));
        assert!(is_skill_use_change(
            &home,
            &home.join(CLAUDE_PROJECTS_ROOT).join("-p/abc.jsonl"),
        ));

        assert!(!is_skill_use_change(
            &home,
            &home.join(".local/share/opencode/opencode.db-shm"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".local/share/opencode/auth.json"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".local/share/opencode/storage/session/x.json"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".local/share/opencode/log/x.log"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".claude/settings.json")
        ));

        assert!(is_skill_use_change(
            &home,
            &home.join(".codex/sessions/2026/09/16/rollout-x.jsonl"),
        ));
        assert!(is_skill_use_change(
            &home,
            &home.join(".codex/archived_sessions/rollout-x.jsonl"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".codex/config.toml")
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".codex/log/codex-tui.log"),
        ));

        assert!(is_skill_use_change(
            &home,
            &home.join(".pi/agent/sessions/d/f.jsonl"),
        ));
        assert!(is_skill_use_change(
            &home,
            &home.join(".cursor/projects/p/agent-transcripts/s/s.jsonl"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".cursor/projects/p/terminals/1.txt"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".cursor/projects/p")
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".pi/agent/settings.json"),
        ));

        assert!(is_skill_use_change(
            &home,
            &home.join(".grok/sessions/p/s/updates.jsonl"),
        ));
        assert!(is_skill_use_change(
            &home,
            &home.join(".grok/sessions/p/s/summary.json"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".grok/sessions/p/s/images/a.png"),
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".grok/sessions/p/s")
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".grok/sessions/p/s/.cwd")
        ));
        assert!(!is_skill_use_change(
            &home,
            &home.join(".grok/settings.json")
        ));
    }

    /// Flow: `OPENCODE_DB` names an absolute path in a temp directory that
    /// is not `OpenCode`'s data dir, next to a sibling `other.db` it does not
    /// name.
    /// Expectation: the watch set (`skill_use_watch_paths`) contains that
    /// file's parent directory, and the change filter
    /// (`is_skill_use_change`) accepts the exact `OPENCODE_DB` path but
    /// rejects the sibling - both derived from `opencode_databases`, not a
    /// literal path typed twice.
    /// Failure here would mean edits to a custom database are read on
    /// refresh (`opencode_databases` already follows `OPENCODE_DB`) but
    /// never trigger one - invocation stats would go stale until something
    /// else happens to poke the app.
    #[test]
    fn a_custom_opencode_db_path_is_watched_or_names_the_database_whose_edits_never_count() {
        crate::opencode_db::run_with_env_in_child(
            module_path!(),
            "a_custom_opencode_db_path_is_watched_or_names_the_database_whose_edits_never_count",
            |root| vec![("OPENCODE_DB", root.join("custom-dbs").join("mine.db"))],
            |root| {
                let home = root.join("home");
                fs::create_dir_all(&home).unwrap();
                let custom_dir = root.join("custom-dbs");
                fs::create_dir_all(&custom_dir).unwrap();
                let custom_db = custom_dir.join("mine.db");
                let sibling_db = custom_dir.join("other.db");
                fs::write(&custom_db, b"").unwrap();
                fs::write(&sibling_db, b"").unwrap();

                let databases = crate::opencode_db::opencode_databases(&home);
                assert_eq!(databases, vec![custom_db.clone()]);

                let watch_paths = skill_use_watch_paths(&home);
                assert!(
                    watch_paths.iter().any(
                        |watch| watch.path == databases[0].parent().unwrap() && !watch.recursive
                    ),
                    "expected the custom database's parent directory in the watch set: {watch_paths:?}"
                );

                assert!(is_skill_use_change(&home, &custom_db));
                assert!(!is_skill_use_change(&home, &sibling_db));
            },
        );
    }

    mod codex_rollouts {
        use super::stats_on_fixture_day as stats;
        use super::*;

        fn rollout_line(record_type: &str, timestamp: &str, payload: &str) -> String {
            format!(r#"{{"type":"{record_type}","timestamp":"{timestamp}","payload":{payload}}}"#)
        }

        fn session_meta_line(id: &str, cwd: &str) -> String {
            format!(r#"{{"type":"session_meta","payload":{{"id":"{id}","cwd":"{cwd}"}}}}"#)
        }

        fn skill_block_line(timestamp: &str, name: &str) -> String {
            rollout_line(
                "response_item",
                timestamp,
                &format!(
                    r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":"<skill>\n<name>{name}</name>\n<path>/u/.codex/skills/{name}/SKILL.md</path>\n"}}]}}"#
                ),
            )
        }

        fn exec_cat_line(timestamp: &str, path: &str) -> String {
            rollout_line(
                "response_item",
                timestamp,
                &format!(
                    r#"{{"type":"custom_tool_call","name":"exec","input":"tools.exec_command({{\"cmd\": \"cat {path}\"}})"}}"#
                ),
            )
        }

        fn write_rollout(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
            fs::create_dir_all(dir).unwrap();
            let path = dir.join(name);
            let mut content = lines.join("\n");
            content.push('\n');
            fs::write(&path, content).unwrap();
            path
        }

        fn known(skills: &[&str]) -> StdBTreeSet<String> {
            skills
                .iter()
                .map(std::string::ToString::to_string)
                .collect()
        }

        #[test]
        fn reads_without_native_session_keep_desktop_events_and_one_usage_session() {
            for compressed in [false, true] {
                let tmp = tempfile::tempdir().unwrap();
                let home = tmp.path();
                let path = write_rollout(
                    &home.join(CODEX_SESSIONS_DIR),
                    "no-header.jsonl",
                    &[
                        exec_cat_line("2026-09-16T12:00:00Z", "/x/skills/foo/SKILL.md"),
                        exec_cat_line("2026-09-16T12:05:00Z", "/x/skills/foo/SKILL.md"),
                    ],
                );
                if compressed {
                    let text = fs::read(&path).unwrap();
                    fs::write(
                        path.with_extension("jsonl.zst"),
                        zstd::stream::encode_all(text.as_slice(), 1).unwrap(),
                    )
                    .unwrap();
                    fs::remove_file(path).unwrap();
                }
                let mut index = SkillInvocationIndex::default();
                let known_skills = known(&["foo"]);
                let sources = DiscoverySources::default();
                index.refresh(home, &sources);
                assert!(index.all_uses().all(|use_| use_.session.is_none()));
                assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 2);
                let report = usage(
                    home,
                    &known_skills,
                    DateTime::parse_from_rfc3339("2026-09-17T00:00:00Z")
                        .unwrap()
                        .with_timezone(&Utc),
                );
                assert_eq!(report.rows[0].recent_uses, 1, "compressed={compressed}");
                assert_eq!(report.rows[0].sessions, 1, "compressed={compressed}");
            }
        }

        #[test]
        fn usage_recovers_skipped_records_from_an_unchanged_legacy_cache() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let path = write_rollout(
                &home.join(CODEX_SESSIONS_DIR),
                "old.jsonl",
                &[exec_cat_line(
                    "2026-09-16T12:00:00Z",
                    "/x/skills/foo/SKILL.md",
                )],
            );
            let sources = DiscoverySources::default();
            let mut index = SkillInvocationIndex::default();
            index.refresh(home, &sources);
            let mut old = serde_json::to_value(&index).unwrap();
            let file = &mut old["files"][path.to_str().unwrap()];
            file["uses"] = serde_json::json!([]);
            file["observations"] = serde_json::json!([{"path": path, "reason": "Skipped 1 unparseable or oversized lines"}]);
            let mut restored: SkillInvocationIndex = serde_json::from_value(old).unwrap();
            assert!(restored.refresh(home, &sources).observations.is_empty());
            assert_eq!(restored.all_uses().count(), 1);
        }

        #[test]
        fn forked_codex_history_counts_parent_once_and_keeps_new_child_uses_after_cache_resume() {
            // Real rollouts number every line; the last case is a child line without one.
            for (copies_have_ordinals, own_has_ordinal) in
                [(false, false), (true, true), (true, false)]
            {
                let tmp = tempfile::tempdir().unwrap();
                let home = tmp.path();
                let dir = home.join(CODEX_SESSIONS_DIR);
                let parent = vec![
                    session_meta_line("parent", "/proj"),
                    skill_block_line("2026-09-16T12:00:00Z", "foo"),
                    skill_block_line("2026-09-16T12:01:00Z", "foo"),
                    skill_block_line("2026-09-16T12:02:00Z", "foo"),
                ];
                write_rollout(&dir, "parent.jsonl", &parent);
                let mut header: serde_json::Value =
                    serde_json::from_str(&session_meta_line("child", "/child")).unwrap();
                header["payload"]["forked_from_id"] = "parent".into();
                header["payload"]["parent_thread_id"] = "parent".into();
                header["payload"]["subagent_history_start_ordinal"] = (parent.len() + 1).into();
                if copies_have_ordinals {
                    header["ordinal"] = 0.into();
                }
                let path = write_rollout(&dir, "child.jsonl", &[header.to_string()]);
                let sources = DiscoverySources::default();
                let mut index = SkillInvocationIndex::default();
                index.refresh(home, &sources);
                let cache = home.join("cache.json");
                index.save(&cache).unwrap();
                let mut index = SkillInvocationIndex::load_or_empty(&cache);
                let mut content = fs::read_to_string(&path).unwrap();
                for (i, line) in parent.iter().enumerate() {
                    let mut copy: serde_json::Value = serde_json::from_str(line).unwrap();
                    copy["timestamp"] = "2026-09-16T12:10:00Z".into();
                    if copies_have_ordinals {
                        copy["ordinal"] = (i + 1).into();
                    }
                    content.push_str(&(copy.to_string() + "\n"));
                }
                let mut own: serde_json::Value =
                    serde_json::from_str(&skill_block_line("2026-09-16T12:11:00Z", "foo")).unwrap();
                if own_has_ordinal {
                    own["ordinal"] = (parent.len() + 1).into();
                }
                content.push_str(&(own.to_string() + "\n"));
                fs::write(&path, content).unwrap();
                index.refresh(home, &sources);
                let uses: Vec<_> = index.all_uses().collect();
                assert_eq!(
                    uses.len(),
                    4,
                    "copied parent history must not add three uses"
                );
                assert_eq!(
                    uses.iter()
                        .filter(|u| u.session.as_deref() == Some("child"))
                        .count(),
                    1,
                    "new child uses must keep the child session"
                );
            }
        }

        #[test]
        fn issue_acceptance_user_and_file_read_uses_are_counted() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            write_rollout(
                &home.join(CODEX_SESSIONS_DIR).join("2026/09/16"),
                "a.jsonl",
                &[
                    session_meta_line("sess-a", "/proj-a"),
                    skill_block_line("2026-09-16T12:00:00Z", "foo"),
                    exec_cat_line("2026-09-16T12:00:01Z", "/u/.codex/skills/foo/SKILL.md"),
                ],
            );
            write_rollout(
                &home.join(CODEX_SESSIONS_DIR).join("2026/09/16"),
                "b.jsonl",
                &[
                    session_meta_line("sess-b", "/proj-b"),
                    exec_cat_line("2026-09-16T12:00:00Z", "/u/.codex/skills/bar/SKILL.md"),
                    exec_cat_line("2026-09-16T12:00:01Z", "/x/foo/SKILL.md"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo", "bar"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            let by_skill: BTreeMap<&str, &SkillInvocationStats> =
                stats.iter().map(|s| (s.skill.as_str(), s)).collect();
            assert_eq!(by_skill.len(), 2);
            assert_eq!(by_skill["foo"].last_30_days, 1);
            assert_eq!(by_skill["foo"].by_trigger_30_days.user, 1);
            assert_eq!(by_skill["bar"].last_30_days, 1);
            assert_eq!(by_skill["bar"].by_trigger_30_days.file_read, 1);
        }

        #[test]
        fn append_resumes_and_carries_context_from_the_first_refresh() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let dir = home.join(CODEX_SESSIONS_DIR).join("2026/09/16");
            let path = write_rollout(&dir, "a.jsonl", &[session_meta_line("sess-a", "/proj-a")]);

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);

            let mut content = fs::read_to_string(&path).unwrap();
            content.push_str(&skill_block_line("2026-09-16T12:05:00Z", "foo"));
            content.push('\n');
            let appended_len = content.len() as u64 - fs::metadata(&path).unwrap().len();
            fs::write(&path, &content).unwrap();

            let report = index.refresh(home, &sources);
            assert_eq!(
                report.bytes_read, appended_len,
                "the file must be resumed, not reparsed from 0"
            );
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].skill, "foo");
            assert_eq!(
                stats[0].by_project_30_days.get("/proj-a"),
                Some(&1),
                "expected the session/project from the first refresh's context"
            );
        }

        #[test]
        fn a_rewrite_with_a_different_session_meta_carries_the_new_session() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let dir = home.join(CODEX_SESSIONS_DIR).join("2026/09/16");
            let path = write_rollout(
                &dir,
                "a.jsonl",
                &[
                    session_meta_line("sess-a", "/proj-a"),
                    skill_block_line("2026-09-16T12:00:00Z", "foo"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            assert_eq!(
                stats(&index, &known_skills, &sources)[0]
                    .by_project_30_days
                    .get("/proj-a"),
                Some(&1)
            );

            let mut content = session_meta_line("sess-b", "/proj-b");
            content.push('\n');
            content.push_str(&skill_block_line("2026-09-16T12:00:00Z", "foo"));
            content.push('\n');
            fs::write(&path, content).unwrap();

            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].by_project_30_days.get("/proj-b"), Some(&1));
        }

        #[test]
        fn moving_a_file_from_sessions_to_archived_counts_its_use_once() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let dir = home.join(CODEX_SESSIONS_DIR).join("2026/09/16");
            let path = write_rollout(
                &dir,
                "a.jsonl",
                &[
                    session_meta_line("sess-a", "/proj-a"),
                    skill_block_line("2026-09-16T12:00:00Z", "foo"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 1);

            let archived_dir = home.join(CODEX_ARCHIVED_SESSIONS_DIR);
            fs::create_dir_all(&archived_dir).unwrap();
            fs::rename(&path, archived_dir.join("a.jsonl")).unwrap();

            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].last_30_days, 1, "the use must not be doubled");
        }

        #[test]
        fn switching_codex_off_stops_reads_and_on_resumes_counting() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            write_rollout(
                &home.join(CODEX_SESSIONS_DIR).join("2026/09/16"),
                "a.jsonl",
                &[
                    session_meta_line("sess-a", "/proj-a"),
                    skill_block_line("2026-09-16T12:00:00Z", "foo"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let mut off = DiscoverySources::default();
            off.set(AgentId::CODEX, false);
            index.refresh(home, &off);
            assert!(stats(&index, &known_skills, &off).is_empty());

            let enabled = DiscoverySources::default();
            index.refresh(home, &enabled);
            assert_eq!(stats(&index, &known_skills, &enabled).len(), 1);
        }

        /// `codex_rollout_reader_resumes_from_a_byte_offset_across_archived_sessions_or_names_the_missed_use`:
        /// an archived rollout gets the same resume treatment as a live one -
        /// a second refresh after new lines are appended reads only the new
        /// bytes and counts only the new use, not the whole file again.
        #[test]
        fn codex_rollout_reader_resumes_from_a_byte_offset_across_archived_sessions_or_names_the_missed_use(
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let path = write_rollout(
                &home.join(CODEX_ARCHIVED_SESSIONS_DIR),
                "old.jsonl",
                &[
                    session_meta_line("sess-a", "/proj-a"),
                    skill_block_line("2026-09-16T12:00:00Z", "foo"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            let first = index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 1);

            let mut content = fs::read_to_string(&path).unwrap();
            content.push_str(&skill_block_line("2026-09-16T12:05:00Z", "foo"));
            content.push('\n');
            let appended_len = content.len() as u64 - fs::metadata(&path).unwrap().len();
            fs::write(&path, &content).unwrap();

            let second = index.refresh(home, &sources);
            assert_eq!(
                second.bytes_read, appended_len,
                "the missed use: a full reparse (or no read at all) instead of a byte-offset resume"
            );
            assert_ne!(
                first.bytes_read, 0,
                "sanity: the first pass must have read something"
            );
            assert_eq!(
                index.all_uses().count(),
                2,
                "the appended record must still be read"
            );
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(
                stats[0].last_30_days, 2,
                "the missed use: the appended skill use was not counted"
            );
        }

        #[test]
        fn no_codex_and_no_claude_projects_is_not_incomplete() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let mut index = SkillInvocationIndex::default();
            let sources = DiscoverySources::default();
            let report = index.refresh(home, &sources);
            assert!(!report.incomplete);
        }

        #[test]
        fn a_cache_written_before_context_still_loads() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            write_rollout(
                &home.join(CODEX_SESSIONS_DIR).join("2026/09/16"),
                "a.jsonl",
                &[
                    session_meta_line("sess-a", "/proj-a"),
                    skill_block_line("2026-09-16T12:00:00Z", "foo"),
                ],
            );
            let mut index = SkillInvocationIndex::default();
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let cache_path = tmp.path().join("cache/skill-uses.json");
            index.save(&cache_path).unwrap();

            // Simulate a cache written before this change: drop `context`
            // from every cached file entry.
            let raw = fs::read_to_string(&cache_path).unwrap();
            let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
            if let Some(files) = value.get_mut("files").and_then(|v| v.as_object_mut()) {
                for entry in files.values_mut() {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.remove("context");
                    }
                }
            }
            fs::write(&cache_path, serde_json::to_string(&value).unwrap()).unwrap();

            let loaded = SkillInvocationIndex::load_or_empty(&cache_path);
            let known_skills = known(&["foo"]);
            assert_eq!(stats(&loaded, &known_skills, &sources).len(), 1);
        }
    }

    mod pi_sessions {
        use super::stats_on_fixture_day as stats;
        use super::*;

        fn header_line(id: &str, cwd: &str) -> String {
            format!(
                r#"{{"type":"session","id":"{id}","cwd":"{cwd}","timestamp":"2026-09-16T11:00:00Z","version":"1.0.0"}}"#
            )
        }

        fn user_skill_line(timestamp: &str, name: &str, location: &str) -> String {
            format!(
                r#"{{"type":"message","id":"m1","parentId":null,"timestamp":"{timestamp}","message":{{"role":"user","content":[{{"type":"text","text":"<skill name=\"{name}\" location=\"{location}\">"}}]}}}}"#
            )
        }

        fn read_tool_call_line(timestamp: &str, path: &str) -> String {
            format!(
                r#"{{"type":"message","id":"m2","parentId":"m1","timestamp":"{timestamp}","message":{{"role":"assistant","content":[{{"type":"toolCall","name":"read","arguments":{{"path":"{path}"}}}}]}}}}"#
            )
        }

        fn write_session(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
            fs::create_dir_all(dir).unwrap();
            let path = dir.join(name);
            let mut content = lines.join("\n");
            content.push('\n');
            fs::write(&path, content).unwrap();
            path
        }

        fn known(skills: &[&str]) -> StdBTreeSet<String> {
            skills
                .iter()
                .map(std::string::ToString::to_string)
                .collect()
        }

        #[test]
        fn issue_acceptance_user_and_file_read_uses_are_counted() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            write_session(
                &home.join(PI_SESSIONS_ROOT).join("d"),
                "a.jsonl",
                &[
                    header_line("sess-a", "/proj-a"),
                    user_skill_line("2026-09-16T12:00:00Z", "foo", "/x/skills/foo/SKILL.md"),
                    read_tool_call_line("2026-09-16T12:00:01Z", "/x/skills/bar/SKILL.md"),
                    read_tool_call_line("2026-09-16T12:00:02Z", "/x/baz/SKILL.md"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo", "bar", "baz"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            let by_skill: BTreeMap<&str, &SkillInvocationStats> =
                stats.iter().map(|s| (s.skill.as_str(), s)).collect();
            assert_eq!(by_skill.len(), 2, "baz's read isn't under a skills root");
            assert_eq!(by_skill["foo"].last_30_days, 1);
            assert_eq!(by_skill["foo"].by_trigger_30_days.user, 1);
            assert_eq!(by_skill["foo"].by_project_30_days.get("/proj-a"), Some(&1));
            assert_eq!(by_skill["bar"].last_30_days, 1);
            assert_eq!(by_skill["bar"].by_trigger_30_days.file_read, 1);
            assert_eq!(by_skill["bar"].by_project_30_days.get("/proj-a"), Some(&1));
        }

        #[test]
        fn pi_session_reader_resumes_by_offset_and_reads_the_header_once_or_names_the_reparsed_header(
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let path = write_session(
                &home.join(PI_SESSIONS_ROOT).join("d"),
                "a.jsonl",
                &[header_line("sess-a", "/proj-a")],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);

            let mut content = fs::read_to_string(&path).unwrap();
            content.push_str(&user_skill_line(
                "2026-09-16T12:05:00Z",
                "foo",
                "/x/skills/foo/SKILL.md",
            ));
            content.push('\n');
            let appended_len = content.len() as u64 - fs::metadata(&path).unwrap().len();
            fs::write(&path, &content).unwrap();

            let report = index.refresh(home, &sources);
            assert_eq!(
                report.bytes_read, appended_len,
                "the second refresh must resume from the first refresh's offset, not reparse \
                 the header line from 0"
            );
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(
                stats[0].by_project_30_days.get("/proj-a"),
                Some(&1),
                "the project must come from the header the first refresh already read, since \
                 the second refresh never sees that line again"
            );
        }

        #[test]
        fn switching_pi_off_stops_reads_and_on_resumes_counting() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            write_session(
                &home.join(PI_SESSIONS_ROOT).join("d"),
                "a.jsonl",
                &[
                    header_line("sess-a", "/proj-a"),
                    user_skill_line("2026-09-16T12:00:00Z", "foo", "/x/skills/foo/SKILL.md"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let mut off = DiscoverySources::default();
            off.set(AgentId::PI, false);
            index.refresh(home, &off);
            assert!(stats(&index, &known_skills, &off).is_empty());

            let enabled = DiscoverySources::default();
            index.refresh(home, &enabled);
            assert_eq!(stats(&index, &known_skills, &enabled).len(), 1);
        }
    }

    mod cursor_transcripts {
        use super::*;

        /// Matches `discovery.rs`'s `CURSOR_WORKSPACE_STORAGE_ROOTS[0]`.
        const CURSOR_WORKSPACE_STORAGE_ROOT: &str =
            "Library/Application Support/Cursor/User/workspaceStorage";

        fn write_cursor_workspace(home: &Path, hash: &str, folder: &Path) {
            let dir = home.join(CURSOR_WORKSPACE_STORAGE_ROOT).join(hash);
            fs::create_dir_all(&dir).unwrap();
            let uri = url::Url::from_file_path(folder).unwrap();
            fs::write(
                dir.join("workspace.json"),
                serde_json::json!({ "folder": uri.as_str() }).to_string(),
            )
            .unwrap();
        }

        fn read_line(path: &str) -> String {
            format!(
                r#"{{"role":"assistant","message":{{"content":[{{"type":"tool_use","name":"Read","input":{{"path":"{path}"}}}}]}}}}"#
            )
        }

        fn write_transcript(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
            fs::create_dir_all(dir).unwrap();
            let path = dir.join(name);
            let mut content = lines.join("\n");
            content.push('\n');
            fs::write(&path, content).unwrap();
            path
        }

        fn known(skills: &[&str]) -> StdBTreeSet<String> {
            skills
                .iter()
                .map(std::string::ToString::to_string)
                .collect()
        }

        #[test]
        fn issue_acceptance_a_skill_read_gives_one_file_read_with_session_and_project() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project_folder = home.join("proj");
            write_cursor_workspace(home, "hash1", &project_folder);
            let encoded = cursor_project_dir_name(&project_folder);

            write_transcript(
                &home
                    .join(CURSOR_PROJECTS_ROOT)
                    .join(&encoded)
                    .join("agent-transcripts")
                    .join("s1"),
                "s1.jsonl",
                &[
                    read_line("/x/skills/foo/SKILL.md"),
                    read_line("/x/notes/SKILL.md"),
                ],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1, "the read outside a root must not count");
            assert_eq!(stats[0].skill, "foo");
            assert_eq!(stats[0].last_30_days, 1);
            assert_eq!(
                stats[0]
                    .by_project_30_days
                    .get(&project_folder.to_string_lossy().into_owned()),
                Some(&1)
            );
        }

        #[test]
        fn a_subagent_file_shares_its_parents_session_and_dedupes_with_it() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project_folder = home.join("proj");
            write_cursor_workspace(home, "hash1", &project_folder);
            let encoded = cursor_project_dir_name(&project_folder);
            let session_dir = home
                .join(CURSOR_PROJECTS_ROOT)
                .join(&encoded)
                .join("agent-transcripts")
                .join("s1");

            write_transcript(
                &session_dir,
                "s1.jsonl",
                &[read_line("/x/skills/foo/SKILL.md")],
            );
            write_transcript(
                &session_dir.join("subagents"),
                "sub1.jsonl",
                &[read_line("/x/skills/foo/SKILL.md")],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(
                stats[0].last_30_days, 1,
                "the same session's file-read dedupe must collapse the subagent copy"
            );
            assert!(index
                .all_uses()
                .all(|use_| use_.session.as_deref() == Some("s1")));
            let report = usage(home, &known_skills, Utc::now());
            assert_eq!(report.rows[0].recent_uses, 2);
            assert_eq!(report.rows[0].sessions, 2);
        }

        #[test]
        fn no_matching_workspace_folder_still_counts_the_use_without_a_project_path() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            write_transcript(
                &home
                    .join(CURSOR_PROJECTS_ROOT)
                    .join("unknown-project")
                    .join("agent-transcripts")
                    .join("s1"),
                "s1.jsonl",
                &[read_line("/x/skills/foo/SKILL.md")],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].last_30_days, 1);
            assert!(stats[0].by_project_30_days.is_empty());
        }

        #[test]
        fn a_resumed_session_gives_the_same_uses_from_the_cache_as_from_a_fresh_read() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let session = home
                .join(CURSOR_PROJECTS_ROOT)
                .join("p/agent-transcripts/s1");
            let foo = read_line("/x/skills/foo/SKILL.md");
            let path = write_transcript(&session, "s1.jsonl", std::slice::from_ref(&foo));
            let yesterday = SystemTime::now() - std::time::Duration::from_hours(26);
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(yesterday)
                .unwrap();
            let sources = DiscoverySources::default();
            let mut cached = SkillInvocationIndex::default();
            cached.refresh(home, &sources);

            write_transcript(&session, "s1.jsonl", &[foo, r#"{"role":"user"}"#.into()]);
            cached.refresh(home, &sources);
            let mut fresh = SkillInvocationIndex::default();
            fresh.refresh(home, &sources);

            let times = |index: &SkillInvocationIndex| {
                index.all_uses().map(|use_| use_.at).collect::<Vec<_>>()
            };
            assert_eq!(times(&fresh).len(), 1);
            assert_eq!(times(&cached), times(&fresh));

            // As 0.5.2 saved it.
            for use_ in cached.files.values_mut().flat_map(|entry| &mut entry.uses) {
                use_.at = DateTime::<Utc>::from(yesterday);
            }
            cached.refresh(home, &sources);
            assert_eq!(times(&cached), times(&fresh));
        }

        #[test]
        fn switching_cursor_off_stops_reads_and_on_resumes_counting() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            write_transcript(
                &home
                    .join(CURSOR_PROJECTS_ROOT)
                    .join("unknown-project")
                    .join("agent-transcripts")
                    .join("s1"),
                "s1.jsonl",
                &[read_line("/x/skills/foo/SKILL.md")],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let mut off = DiscoverySources::default();
            off.set(AgentId::CURSOR, false);
            index.refresh(home, &off);
            assert!(stats(&index, &known_skills, &off).is_empty());

            let enabled = DiscoverySources::default();
            index.refresh(home, &enabled);
            assert_eq!(stats(&index, &known_skills, &enabled).len(), 1);
        }

        #[test]
        fn cursor_project_dir_name_replaces_non_alphanumerics_and_strips_the_leading_slash() {
            assert_eq!(
                cursor_project_dir_name(Path::new("/Users/a/src/agent-studio")),
                "Users-a-src-agent-studio"
            );
            assert_eq!(
                cursor_project_dir_name(Path::new("/Users/a/my.app/x_y")),
                "Users-a-my-app-x-y"
            );
        }
    }

    mod grok_sessions {
        use super::*;

        /// Matches `discovery.rs`'s `grok_dirname` test helper: Grok's own
        /// `urlencoding::encode` leaves only the RFC 3986 unreserved
        /// characters as they are.
        const GROK_ENCODED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'-')
            .remove(b'_')
            .remove(b'.')
            .remove(b'~');

        fn grok_dirname(cwd: &Path) -> String {
            percent_encoding::utf8_percent_encode(cwd.to_str().unwrap(), GROK_ENCODED).to_string()
        }

        /// A timestamp a few minutes ago plus `offset_secs`, so tests that
        /// assert on `total`/`by_trigger_30_days` land inside the rolling
        /// windows regardless of when the test runs.
        fn recent_secs(offset_secs: i64) -> i64 {
            (Utc::now() - chrono::Duration::minutes(5)).timestamp() + offset_secs
        }

        fn grok_line(timestamp: i64, update: &serde_json::Value) -> String {
            serde_json::json!({
                "timestamp": timestamp,
                "method": "session/update",
                "params": {"update": update},
            })
            .to_string()
        }

        fn read_update(tool_call_id: &str, path: &str) -> serde_json::Value {
            serde_json::json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": tool_call_id,
                "_meta": {"x.ai/tool": {"kind": "read", "input": {"path": path}}},
            })
        }

        fn skill_update(tool_call_id: &str, name: &str) -> serde_json::Value {
            serde_json::json!({
                "sessionUpdate": "tool_call",
                "toolCallId": tool_call_id,
                "title": format!("Skill: {name}"),
                "kind": "other",
            })
        }

        fn user_chunk_update(text: &str) -> serde_json::Value {
            serde_json::json!({
                "sessionUpdate": "user_message_chunk",
                "content": {"type": "text", "text": text},
            })
        }

        fn write_grok_updates(session_dir: &Path, lines: &[String]) -> PathBuf {
            fs::create_dir_all(session_dir).unwrap();
            let path = session_dir.join("updates.jsonl");
            let mut content = lines.join("\n");
            content.push('\n');
            fs::write(&path, content).unwrap();
            path
        }

        fn write_grok_summary(session_dir: &Path, forked_at: Option<&DateTime<Utc>>) {
            fs::create_dir_all(session_dir).unwrap();
            let mut value = serde_json::json!({});
            if let Some(forked_at) = forked_at {
                value["forked_at"] = serde_json::json!(forked_at.to_rfc3339());
            }
            fs::write(session_dir.join("summary.json"), value.to_string()).unwrap();
        }

        fn known(skills: &[&str]) -> StdBTreeSet<String> {
            skills
                .iter()
                .map(std::string::ToString::to_string)
                .collect()
        }

        #[test]
        fn issue_acceptance_file_read_agent_and_user_uses_carry_session_and_project() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project = home.join("proj");
            let encoded = grok_dirname(&project);
            let session_dir = home.join(GROK_SESSIONS_ROOT).join(&encoded).join("s1");
            write_grok_updates(
                &session_dir,
                &[
                    grok_line(
                        recent_secs(0),
                        &read_update("tc1", "/x/skills/foo/SKILL.md"),
                    ),
                    grok_line(recent_secs(1), &skill_update("tc2", "bar")),
                    grok_line(recent_secs(2), &user_chunk_update("/baz go")),
                ],
            );
            write_grok_summary(&session_dir, None);

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo", "bar", "baz"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            let by_skill: BTreeMap<&str, &SkillInvocationStats> =
                stats.iter().map(|s| (s.skill.as_str(), s)).collect();
            assert_eq!(by_skill["foo"].last_30_days, 1);
            assert_eq!(by_skill["foo"].by_trigger_30_days.file_read, 1);
            assert_eq!(by_skill["bar"].last_30_days, 1);
            assert_eq!(by_skill["bar"].by_trigger_30_days.agent, 1);
            assert_eq!(by_skill["baz"].last_30_days, 1);
            assert_eq!(by_skill["baz"].by_trigger_30_days.user, 1);
            assert_eq!(
                by_skill["foo"]
                    .by_project_30_days
                    .get(&project.to_string_lossy().into_owned()),
                Some(&1),
                "expected the decoded cwd as the project path"
            );
        }

        #[test]
        fn fork_skips_copied_lines_and_counts_each_sessions_new_uses() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project = home.join("proj");
            let encoded = grok_dirname(&project);
            let forked_at = Utc::now() - chrono::Duration::minutes(1);
            let before = forked_at.timestamp() - 5;
            let after = forked_at.timestamp() + 5;

            let s1 = home.join(GROK_SESSIONS_ROOT).join(&encoded).join("s1");
            write_grok_updates(
                &s1,
                &[
                    grok_line(before, &read_update("tc1", "/x/skills/foo/SKILL.md")),
                    grok_line(before, &skill_update("tc2", "bar")),
                    grok_line(before, &user_chunk_update("/baz go")),
                ],
            );
            write_grok_summary(&s1, None);

            let s2 = home.join(GROK_SESSIONS_ROOT).join(&encoded).join("s2");
            write_grok_updates(
                &s2,
                &[
                    grok_line(before, &read_update("tc1", "/x/skills/foo/SKILL.md")),
                    grok_line(before, &skill_update("tc2", "bar")),
                    grok_line(before, &user_chunk_update("/baz go")),
                    grok_line(after, &skill_update("tc3", "bar")),
                ],
            );
            write_grok_summary(&s2, Some(&forked_at));

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo", "bar", "baz"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            let by_skill: BTreeMap<&str, &SkillInvocationStats> =
                stats.iter().map(|s| (s.skill.as_str(), s)).collect();
            assert_eq!(
                by_skill["bar"].last_30_days, 2,
                "one from s1, one from s2's new line"
            );
            assert_eq!(by_skill["foo"].last_30_days, 1);
            assert_eq!(by_skill["baz"].last_30_days, 1);
        }

        #[test]
        fn a_session_without_summary_json_is_not_read_until_it_is_written() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project = home.join("proj");
            let encoded = grok_dirname(&project);
            let session_dir = home.join(GROK_SESSIONS_ROOT).join(&encoded).join("s1");
            write_grok_updates(
                &session_dir,
                &[grok_line(recent_secs(0), &skill_update("tc1", "bar"))],
            );

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["bar"]);
            let sources = DiscoverySources::default();
            let report = index.refresh(home, &sources);
            assert!(!report.incomplete);
            assert!(stats(&index, &known_skills, &sources).is_empty());

            write_grok_summary(&session_dir, None);
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources).len(), 1);
        }

        #[test]
        fn switching_grok_build_off_stops_reads_and_on_resumes_counting() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project = home.join("proj");
            let encoded = grok_dirname(&project);
            let session_dir = home.join(GROK_SESSIONS_ROOT).join(&encoded).join("s1");
            write_grok_updates(
                &session_dir,
                &[grok_line(recent_secs(0), &skill_update("tc1", "bar"))],
            );
            write_grok_summary(&session_dir, None);

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["bar"]);
            let mut off = DiscoverySources::default();
            off.set(AgentId::GROK_BUILD, false);
            index.refresh(home, &off);
            assert!(stats(&index, &known_skills, &off).is_empty());

            let enabled = DiscoverySources::default();
            index.refresh(home, &enabled);
            assert_eq!(stats(&index, &known_skills, &enabled).len(), 1);
        }

        #[test]
        fn resuming_a_file_keeps_counted_calls_and_ignores_a_repeated_id() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project = home.join("proj");
            let encoded = grok_dirname(&project);
            let session_dir = home.join(GROK_SESSIONS_ROOT).join(&encoded).join("s1");
            let path = write_grok_updates(
                &session_dir,
                &[grok_line(recent_secs(0), &skill_update("tc1", "bar"))],
            );
            write_grok_summary(&session_dir, None);

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["bar"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 1);

            let mut content = fs::read_to_string(&path).unwrap();
            content.push_str(&grok_line(recent_secs(1), &skill_update("tc1", "bar")));
            content.push('\n');
            fs::write(&path, &content).unwrap();

            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 1);
        }

        #[test]
        fn deleting_summary_json_drops_the_sessions_cached_uses() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let project = home.join("proj");
            let encoded = grok_dirname(&project);
            let session_dir = home.join(GROK_SESSIONS_ROOT).join(&encoded).join("s1");
            write_grok_updates(
                &session_dir,
                &[grok_line(recent_secs(0), &skill_update("tc1", "bar"))],
            );
            write_grok_summary(&session_dir, None);

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["bar"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources).len(), 1);

            fs::remove_file(session_dir.join("summary.json")).unwrap();
            let report = index.refresh(home, &sources);
            assert_eq!(report.files_dropped, 1);
            assert!(stats(&index, &known_skills, &sources).is_empty());
        }
    }

    mod opencode_databases {
        use super::*;
        use rusqlite::{params, Connection};

        fn opencode_db_path(home: &Path, name: &str) -> PathBuf {
            opencode_root(home).join(name)
        }

        /// A temp `home` with the `OpenCode` data dir created and
        /// `opencode.db`'s path (not yet an actual database file) under it.
        fn temp_opencode_db_home() -> (tempfile::TempDir, PathBuf) {
            let tmp = tempfile::tempdir().unwrap();
            let db_path = opencode_db_path(tmp.path(), "opencode.db");
            fs::create_dir_all(db_path.parent().unwrap()).unwrap();
            (tmp, db_path)
        }

        /// A timestamp within the 30-day rolling window, `offset_ms` after a
        /// fixed point a few minutes ago - tests that assert on
        /// `by_trigger_30_days`/`by_project_30_days` need a real recent
        /// timestamp, not an arbitrary epoch-adjacent one.
        fn recent_ms(offset_ms: i64) -> i64 {
            (Utc::now() - chrono::Duration::minutes(5)).timestamp_millis() + offset_ms
        }

        fn create_message_table(conn: &Connection) {
            conn.execute_batch(
                "CREATE TABLE session_message (
                    id TEXT PRIMARY KEY,
                    session_id TEXT,
                    type TEXT,
                    time_created INTEGER,
                    time_updated INTEGER,
                    data TEXT
                )",
            )
            .unwrap();
        }

        fn create_part_table(conn: &Connection) {
            conn.execute_batch(
                "CREATE TABLE part (
                    id TEXT PRIMARY KEY,
                    session_id TEXT,
                    time_created INTEGER,
                    time_updated INTEGER,
                    data TEXT
                )",
            )
            .unwrap();
        }

        fn create_session_table(conn: &Connection) {
            conn.execute_batch("CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT)")
                .unwrap();
        }

        fn create_session_v2_table(conn: &Connection) {
            conn.execute_batch("CREATE TABLE session_v2 (id TEXT PRIMARY KEY, directory TEXT)")
                .unwrap();
        }

        fn insert_session(conn: &Connection, id: &str, directory: &str) {
            conn.execute(
                "INSERT INTO session (id, directory) VALUES (?1, ?2)",
                params![id, directory],
            )
            .unwrap();
        }

        fn insert_session_v2(conn: &Connection, id: &str, directory: &str) {
            conn.execute(
                "INSERT INTO session_v2 (id, directory) VALUES (?1, ?2)",
                params![id, directory],
            )
            .unwrap();
        }

        fn insert_message(
            conn: &Connection,
            id: &str,
            session_id: &str,
            kind: &str,
            time_created: i64,
            time_updated: i64,
            data: &str,
        ) {
            conn.execute(
                "INSERT INTO session_message (id, session_id, type, time_created, time_updated, data) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, session_id, kind, time_created, time_updated, data],
            )
            .unwrap();
        }

        fn insert_part(
            conn: &Connection,
            id: &str,
            session_id: &str,
            time_created: i64,
            time_updated: i64,
            data: &str,
        ) {
            conn.execute(
                "INSERT INTO part (id, session_id, time_created, time_updated, data) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, session_id, time_created, time_updated, data],
            )
            .unwrap();
        }

        fn skill_tool_message(id: &str, status: &str, skill: &str) -> String {
            format!(
                r#"{{"content":[{{"type":"tool","id":"{id}","name":"skill","state":{{"status":"{status}","input":{{"id":"{skill}"}}}}}}]}}"#
            )
        }

        fn read_tool_message(id: &str, path: &str) -> String {
            format!(
                r#"{{"content":[{{"type":"tool","id":"{id}","name":"read","state":{{"status":"completed","input":{{"path":"{path}"}}}}}}]}}"#
            )
        }

        #[test]
        fn skill_row_gives_one_user_use_with_project_from_session_v2() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                create_session_table(&conn);
                create_session_v2_table(&conn);
                insert_session(&conn, "s1", "/legacy-proj");
                insert_session_v2(&conn, "s1", "/proj-v2");
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    recent_ms(0),
                    recent_ms(0),
                    r#"{"skill":"deploy","name":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].skill, "deploy");
            assert_eq!(stats[0].by_trigger_30_days.user, 1);
            assert_eq!(
                stats[0].by_project_30_days.get("/proj-v2"),
                Some(&1),
                "expected the session_v2 directory, not the session one"
            );
        }

        #[test]
        fn skill_row_without_session_v2_uses_session_directory() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                create_session_table(&conn);
                insert_session(&conn, "s1", "/legacy-proj");
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    recent_ms(0),
                    recent_ms(0),
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].by_project_30_days.get("/legacy-proj"), Some(&1));
        }

        #[test]
        fn opencode_split_tools_count_sibling_uses_and_recheck_changed_parts() {
            let (tmp, db_path) = temp_opencode_db_home();
            let conn = Connection::open(&db_path).unwrap();
            create_message_table(&conn);
            create_session_v2_table(&conn);
            insert_session_v2(&conn, "s1", "/proj");
            let at = recent_ms(0);
            insert_message(&conn, "m1", "s1", "assistant", at, at, r#"{"content":[]}"#);
            // Advance the watermark past the tools, so the next refresh has
            // to notice the changed part even when the message is unchanged.
            insert_message(&conn, "m2", "s1", "user", at + 90_000, at + 90_000, "{}");
            conn.execute_batch(
                "CREATE TABLE session_part (
                    message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT,
                    time_created INTEGER, time_updated INTEGER, data TEXT,
                    PRIMARY KEY (message_id, ordinal)
                )",
            )
            .unwrap();
            for (ordinal, tool) in [
                (
                    1,
                    r#"{"type":"tool","name":"skill","state":{"status":"running","input":{"id":"deploy"}}}"#,
                ),
                (
                    2,
                    r#"{"type":"tool","name":"read","state":{"status":"completed","input":{"path":"/proj/.agents/skills/lint/SKILL.md"}}}"#,
                ),
            ] {
                conn.execute(
                    "INSERT INTO session_part VALUES ('m1', 's1', ?1, 'tool', ?2, ?2, ?3)",
                    params![ordinal, at, tool],
                )
                .unwrap();
            }

            // Previous releases cached the database as read with no uses.
            let old = serde_json::json!({
                "reader_version": USAGE_READER_VERSION, "files": {},
                "databases": {(db_path.to_str().unwrap()): {
                    "stamp": database_stamp(&db_path),
                    "watermarks": {"session_message": at + 90_000}, "rows": {}
                }}
            });
            let mut index: SkillInvocationIndex = serde_json::from_value(old).unwrap();
            let sources = DiscoverySources::default();
            let skills = known(&["deploy", "lint"]);
            index.refresh(tmp.path(), &sources);
            let first = stats(&index, &skills, &sources);
            assert_eq!(first.len(), 2);
            let deploy = first.iter().find(|s| s.skill == "deploy").unwrap();
            let lint = first.iter().find(|s| s.skill == "lint").unwrap();
            assert_eq!(deploy.by_trigger_30_days.agent, 1);
            assert_eq!(lint.by_trigger_30_days.file_read, 1);

            conn.execute(
                "UPDATE session_part SET data = replace(data, 'running', 'error'),
                 time_updated = ?1 WHERE ordinal = 1",
                [at + 120_000],
            )
            .unwrap();
            index.clear_database_stamp(&db_path);
            index.refresh(tmp.path(), &sources);
            let next = stats(&index, &skills, &sources);
            assert_eq!(next.len(), 1);
            assert_eq!(next[0].skill, "lint");
            assert_eq!(next[0].by_project_30_days.get("/proj"), Some(&1));
        }

        #[test]
        fn skill_tool_completed_gives_agent_use_and_error_gives_nothing() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "assistant",
                    recent_ms(0),
                    recent_ms(0),
                    &skill_tool_message("c1", "completed", "deploy"),
                );
                insert_message(
                    &conn,
                    "m2",
                    "s1",
                    "assistant",
                    recent_ms(1),
                    recent_ms(1),
                    &skill_tool_message("c2", "error", "deploy"),
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].last_30_days, 1);
            assert_eq!(stats[0].by_trigger_30_days.agent, 1);
        }

        #[test]
        fn read_tool_on_known_skill_md_path_gives_file_read_others_give_nothing() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "assistant",
                    recent_ms(0),
                    recent_ms(0),
                    &read_tool_message("c1", "/x/.claude/skills/foo/SKILL.md"),
                );
                insert_message(
                    &conn,
                    "m2",
                    "s1",
                    "assistant",
                    recent_ms(1),
                    recent_ms(1),
                    &read_tool_message("c2", "/x/notes.md"),
                );
                insert_message(
                    &conn,
                    "m3",
                    "s1",
                    "assistant",
                    recent_ms(2),
                    recent_ms(2),
                    r#"{"content":[{"type":"tool","id":"c3","name":"shell","state":{"status":"completed","input":{"command":"cat /x/.claude/skills/foo/SKILL.md"}}}]}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].skill, "foo");
            assert_eq!(stats[0].last_30_days, 1);
            assert_eq!(stats[0].by_trigger_30_days.file_read, 1);
        }

        #[test]
        fn part_read_row_with_file_path_uses_session_directory() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_part_table(&conn);
                create_session_table(&conn);
                insert_session(&conn, "s1", "/proj");
                insert_part(
                    &conn,
                    "p1",
                    "s1",
                    recent_ms(0),
                    recent_ms(0),
                    r#"{"type":"tool","tool":"read","callID":"c1","state":{"status":"completed","input":{"filePath":"/x/.claude/skills/foo/SKILL.md"}}}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["foo"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].skill, "foo");
            assert_eq!(stats[0].by_project_30_days.get("/proj"), Some(&1));
        }

        #[test]
        fn second_refresh_with_no_change_reads_no_databases() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    1000,
                    1000,
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let sources = DiscoverySources::default();
            let first = index.refresh(home, &sources);
            assert_eq!(first.databases_read, 1);

            let second = index.refresh(home, &sources);
            assert_eq!(second.databases_read, 0);
        }

        #[test]
        fn a_later_row_is_counted_without_doubling_the_earlier_one() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    1000,
                    1000,
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy", "lint"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 1);

            {
                let conn = Connection::open(&db_path).unwrap();
                insert_message(
                    &conn,
                    "m2",
                    "s1",
                    "skill",
                    2000,
                    2000,
                    r#"{"skill":"lint"}"#,
                );
            }
            index.clear_database_stamp(&db_path);
            let report = index.refresh(home, &sources);
            assert_eq!(report.databases_read, 1);
            let stats = stats(&index, &known_skills, &sources);
            let total: u32 = stats.iter().map(|s| s.last_30_days).sum();
            assert_eq!(total, 2, "old row must not be doubled");
        }

        #[test]
        fn updating_a_row_in_place_gives_exactly_one_use() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "assistant",
                    1000,
                    1000,
                    &skill_tool_message("c1", "running", "deploy"),
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 1);

            {
                let conn = Connection::open(&db_path).unwrap();
                conn.execute(
                    "UPDATE session_message SET data = ?1, time_updated = ?2 WHERE id = 'm1'",
                    params![skill_tool_message("c1", "completed", "deploy"), 2000],
                )
                .unwrap();
            }
            index.clear_database_stamp(&db_path);
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].last_30_days, 1);
        }

        #[test]
        fn deleting_a_row_removes_its_use() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "keep",
                    "s1",
                    "skill",
                    500,
                    500,
                    r#"{"skill":"lint"}"#,
                );
                insert_message(
                    &conn,
                    "del",
                    "s1",
                    "skill",
                    1000,
                    1000,
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy", "lint"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let total: u32 = stats(&index, &known_skills, &sources)
                .iter()
                .map(|s| s.last_30_days)
                .sum();
            assert_eq!(total, 2);

            {
                let conn = Connection::open(&db_path).unwrap();
                conn.execute("DELETE FROM session_message WHERE id = 'del'", [])
                    .unwrap();
            }
            index.clear_database_stamp(&db_path);
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            let names: BTreeSet<&str> = stats.iter().map(|s| s.skill.as_str()).collect();
            assert_eq!(names, BTreeSet::from(["lint"]));
        }

        #[test]
        fn a_forked_session_counts_once_even_after_its_original_is_deleted() {
            let (tmp, db_path) = temp_opencode_db_home();
            let conn = Connection::open(&db_path).unwrap();
            create_message_table(&conn);
            let (used, later) = (recent_ms(-600_000), recent_ms(0));
            let skill = r#"{"skill":"deploy"}"#;
            insert_message(&conn, "m1", "s1", "skill", used, used, skill);
            insert_message(&conn, "m2", "s1", "user", later, later, "{}");
            let mut index = SkillInvocationIndex::default();
            let sources = DiscoverySources::default();
            index.refresh(tmp.path(), &sources);

            // OpenCode copies the history under new IDs and keeps its times.
            insert_message(&conn, "fork_1", "s2", "skill", used, used, skill);
            index.clear_database_stamp(&db_path);
            index.refresh(tmp.path(), &sources);
            let skills = known(&["deploy"]);
            assert_eq!(stats(&index, &skills, &sources)[0].last_30_days, 1);

            conn.execute("DELETE FROM session_message WHERE session_id = 's1'", [])
                .unwrap();
            index.clear_database_stamp(&db_path);
            index.refresh(tmp.path(), &sources);
            assert_eq!(stats(&index, &skills, &sources)[0].last_30_days, 1);
        }

        #[test]
        fn a_database_restored_from_a_backup_is_read_again_in_full() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            let write_database = |skills: &[&str], time: i64| {
                let _ = fs::remove_file(&db_path);
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                for (n, skill) in skills.iter().enumerate() {
                    let data = format!(r#"{{"skill":"{skill}"}}"#);
                    let id = format!("{skill}{n}");
                    insert_message(&conn, &id, "s1", "skill", time, time, &data);
                }
            };
            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy", "lint"]);
            let sources = DiscoverySources::default();
            write_database(&["deploy", "deploy", "deploy"], recent_ms(0));
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources)[0].last_30_days, 3);

            write_database(&["lint", "lint"], recent_ms(-3_600_000));
            index.clear_database_stamp(&db_path);
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(
                (stats[0].skill.as_str(), stats[0].last_30_days),
                ("lint", 2)
            );
        }

        #[test]
        fn same_row_id_in_two_databases_counts_once() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            for name in ["opencode.db", "opencode-next.db"] {
                let db_path = opencode_db_path(home, name);
                fs::create_dir_all(db_path.parent().unwrap()).unwrap();
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    1000,
                    1000,
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            let stats = stats(&index, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].last_30_days, 1);
        }

        #[test]
        fn switched_off_source_reads_nothing_and_keeps_cached_uses() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    1000,
                    1000,
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let enabled = DiscoverySources::default();
            index.refresh(home, &enabled);
            assert_eq!(stats(&index, &known_skills, &enabled).len(), 1);

            let mut off = DiscoverySources::default();
            off.set(AgentId::OPEN_CODE, false);
            let report = index.refresh(home, &off);
            assert_eq!(report.databases_read, 0);
            assert!(stats(&index, &known_skills, &off).is_empty());

            let report = index.refresh(home, &enabled);
            assert_eq!(
                report.databases_read, 0,
                "stamp was never touched while off"
            );
            assert_eq!(stats(&index, &known_skills, &enabled).len(), 1);
        }

        #[test]
        fn deleting_the_database_file_drops_its_entry() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    1000,
                    1000,
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);
            assert_eq!(stats(&index, &known_skills, &sources).len(), 1);

            fs::remove_file(&db_path).unwrap();
            let report = index.refresh(home, &sources);
            assert_eq!(report.files_dropped, 1);
            assert!(stats(&index, &known_skills, &sources).is_empty());
        }

        #[test]
        fn cache_round_trip_keeps_database_uses_and_a_files_only_cache_still_loads() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                insert_message(
                    &conn,
                    "m1",
                    "s1",
                    "skill",
                    1000,
                    1000,
                    r#"{"skill":"deploy"}"#,
                );
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy"]);
            let sources = DiscoverySources::default();
            index.refresh(home, &sources);

            let cache_path = tmp.path().join("cache/skill-uses.json");
            index.save(&cache_path).unwrap();
            let loaded = SkillInvocationIndex::load_or_empty(&cache_path);
            let stats = stats(&loaded, &known_skills, &sources);
            assert_eq!(stats.len(), 1);
            assert_eq!(stats[0].skill, "deploy");

            let files_only = tmp.path().join("files-only.json");
            fs::write(&files_only, r#"{"files":{}}"#).unwrap();
            let loaded = SkillInvocationIndex::load_or_empty(&files_only);
            assert!(loaded.files.is_empty());
            assert!(loaded.databases.is_empty());
        }

        #[test]
        fn a_row_with_a_null_time_created_is_skipped_and_the_other_row_still_counts() {
            let (tmp, db_path) = temp_opencode_db_home();
            let home = tmp.path();
            {
                let conn = Connection::open(&db_path).unwrap();
                create_message_table(&conn);
                create_part_table(&conn);
                conn.execute(
                    "INSERT INTO session_message (id, session_id, type, time_created, \
                     time_updated, data) VALUES ('bad', 's1', 'skill', NULL, 1000, ?1)",
                    params![r#"{"skill":"deploy"}"#],
                )
                .unwrap();
                insert_message(
                    &conn,
                    "good",
                    "s1",
                    "skill",
                    2000,
                    2000,
                    r#"{"skill":"lint"}"#,
                );
                conn.execute(
                    "INSERT INTO part (id, session_id, time_created, time_updated, data) \
                     VALUES ('bad-part', 's1', NULL, 1000, ?1)",
                    params![r#"{"type":"tool","tool":"skill","state":{"status":"completed","input":{"name":"deploy"}}}"#],
                )
                .unwrap();
            }

            let mut index = SkillInvocationIndex::default();
            let known_skills = known(&["deploy", "lint"]);
            let sources = DiscoverySources::default();
            let report = index.refresh(home, &sources);
            assert_eq!(report.databases_read, 1);
            let stats = stats(&index, &known_skills, &sources);
            let names: BTreeSet<&str> = stats.iter().map(|s| s.skill.as_str()).collect();
            assert_eq!(
                names,
                BTreeSet::from(["lint"]),
                "the bad row must not fail the read"
            );
        }

        #[test]
        fn an_unreadable_database_file_reads_nothing_and_never_sets_incomplete() {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            // An existing (empty) Claude Code projects dir, so this test's
            // `incomplete` assertion is about the OpenCode read failure, not
            // an unrelated missing-directory failure on the other source.
            fs::create_dir_all(home.join(CLAUDE_PROJECTS_ROOT)).unwrap();
            let db_path = opencode_db_path(home, "opencode.db");
            fs::create_dir_all(db_path.parent().unwrap()).unwrap();
            fs::write(&db_path, b"not a database").unwrap();

            let mut index = SkillInvocationIndex::default();
            let sources = DiscoverySources::default();
            let report = index.refresh(home, &sources);
            assert_eq!(report.databases_read, 0);
            assert!(
                !report.incomplete,
                "a failed database read must not force a re-run loop"
            );
            assert!(
                index.databases.is_empty(),
                "a failed read must not cache the file's stamp"
            );
        }
    }
}
