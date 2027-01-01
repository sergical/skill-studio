//! [`ProjectDiscovery`] over the project history each harness keeps under the
//! home directory.
//!
//! The union of Codex's `~/.codex/config.toml` recent projects, the working
//! directories in Claude Code and pi session transcripts, the folders in
//! the Grok Build app's workspace storage, the project worktrees `OpenCode` records, and
//! the working directories Grok Build names its session folders after,
//! filtered to directories that hold a skill dir for one of the first-class
//! agents. A harness switched off in the `discovery` section of
//! `~/.agents/skill-studio.json` is not read.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use skill_studio_core::discovery_sources::DiscoverySources;
use skill_studio_core::error::CoreError;
use skill_studio_core::harness_switch::{folders_with_settings, Look};
use skill_studio_core::identity::AgentId;
use skill_studio_core::ports::ProjectDiscovery;
use skill_studio_core::tracked_projects::SKILL_DIR_MARKERS;

use crate::fs::RealFs;
use crate::opencode_db::{open_opencode_database, opencode_data_dir, opencode_databases};

/// Codex's own directory: `$CODEX_HOME` when set to a non-empty value, else
/// `<home>/.codex` (`docs/agent-skill-conventions.md`, "`CODEX_HOME`
/// overrides `~/.codex` for config, sessions, and the `SQLite` state; every
/// Codex path in the app must honour it"). [`agent_home`] answers.
pub fn codex_home(home: &Path) -> PathBuf {
    agent_home(home, ".codex")
}

/// `path` with each `..` resolved: the scope drops an agent folder spelled
/// with one, and would use the default folder instead.
fn without_parent_steps(path: PathBuf) -> PathBuf {
    if !path.components().any(|part| part == Component::ParentDir) {
        return path;
    }
    path.canonicalize()
        .unwrap_or_else(|_| parent_steps_folded(&path))
}

/// `path` with each `..` removed together with the name before it, as text:
/// what Node's `path.join` returns, so what the skills CLI opens.
fn parent_steps_folded(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut full, part| {
        if part == Component::ParentDir {
            full.pop();
        } else {
            full.push(part);
        }
        full
    })
}

/// `OpenCode`'s config folder by its default path under the home.
const OPENCODE_CONFIG_ROOT: &str = ".config/opencode";

/// The agent folders an environment variable can move, by their default path
/// under the home.
const MOVABLE_AGENT_HOMES: [&str; 5] = [
    ".claude",
    ".pi/agent",
    ".grok",
    ".codex",
    OPENCODE_CONFIG_ROOT,
];

/// Where an environment variable moved the folder whose default place is
/// `<home>/<relative>`; `None` when nothing moves it. The one place that
/// answers this: the scan and the installers get it through
/// [`resolve_agent_homes`], and the desktop's watch through [`agent_path`],
/// so they cannot name different folders. A fixture, or a home other than
/// `$HOME` (a `--home` folder, a test's home), ignores the variables.
fn agent_home_override(home: &Path, relative: &str) -> Option<PathBuf> {
    if std::env::var_os("SKILL_STUDIO_FIXTURE").is_some()
        || std::env::var_os("HOME").as_deref().map(Path::new) != Some(home)
    {
        return None;
    }
    let moved = |variable: &str| {
        let folder = crate::opencode_db::agent_env_var(variable).filter(|v| !v.is_empty())?;
        Some(PathBuf::from(folder))
    };
    let path = match relative {
        ".claude" => moved("CLAUDE_CONFIG_DIR")?,
        ".pi/agent" => moved("PI_CODING_AGENT_DIR")?,
        ".grok" => moved("GROK_HOME")?,
        ".codex" => moved("CODEX_HOME")?,
        // `Flag.OPENCODE_CONFIG_DIR ?? Path.config` in `OpenCode`'s
        // `packages/core/src/global.ts`; see [`opencode_config_dir`].
        OPENCODE_CONFIG_ROOT => match moved("OPENCODE_CONFIG_DIR") {
            Some(folder) => folder,
            None => moved("XDG_CONFIG_HOME")?.join("opencode"),
        },
        skill_studio_core::pack::SKILLS_CLI_STATE_ROOT => moved("XDG_STATE_HOME")?,
        skill_studio_core::scope::COPILOT_HOME_ROOT => moved("COPILOT_HOME")?,
        _ => return None,
    };
    if relative == skill_studio_core::pack::SKILLS_CLI_STATE_ROOT {
        return Some(parent_steps_folded(&path.join("skills")));
    }
    if relative == ".pi/agent" {
        if let Ok(rest) = path.strip_prefix("~") {
            return Some(without_parent_steps(home.join(rest)));
        }
    }
    Some(without_parent_steps(path))
}

/// The skills CLI's global lock file, for a caller that has a home and no
/// scope: the desktop's own reads. The core's
/// `lock_file::global_lock_file_path` answers, for the scope
/// [`resolve_agent_homes`] builds from the same home, so the two cannot name
/// different files.
pub fn global_lock_file_path(home: &Path) -> PathBuf {
    let mut scope = resolve_agent_homes(skill_studio_core::RuntimeScope::live(home, home));
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit { paths: Vec::new() };
    skill_studio_core::scope::NormalizedScope::normalize(&scope, &RealFs).map_or_else(
        |_| skill_studio_core::lock_file::lock_file_path_in(&home.join(".agents")),
        |scope| skill_studio_core::lock_file::global_lock_file_path(&scope),
    )
}

/// Resolve an agent directory in the host. Fixture homes ignore ambient overrides.
pub fn agent_home(home: &Path, relative: &str) -> PathBuf {
    agent_home_override(home, relative).unwrap_or_else(|| home.join(relative))
}

/// Where `<home>/<relative>` is on this machine: under the folder a variable
/// moved when `relative` lies in an agent's folder, including Claude's
/// separate global MCP file.
pub fn agent_path(home: &Path, relative: &str) -> PathBuf {
    if relative == ".claude.json" {
        return agent_home_override(home, ".claude")
            .map_or_else(|| home.join(relative), |root| root.join(relative));
    }
    for prefix in MOVABLE_AGENT_HOMES {
        if let Ok(rest) = Path::new(relative).strip_prefix(prefix) {
            return agent_home(home, prefix).join(rest);
        }
    }
    home.join(relative)
}

/// Bind every agent root of a live scope once, before the core normalizes
/// it. Each adapter builds its live scope through here, so the CLI, the MCP
/// server and the app read and write the same folders.
pub fn resolve_agent_homes(
    mut scope: skill_studio_core::RuntimeScope,
) -> skill_studio_core::RuntimeScope {
    if scope.kind == skill_studio_core::scope::ScopeKind::Live {
        if std::env::var_os("SKILL_STUDIO_FIXTURE").is_none()
            && std::env::var_os("HOME").as_deref().map(Path::new) == Some(scope.home_root.as_path())
            && ["XDG_DATA_HOME", "OPENCODE_DB"]
                .iter()
                .any(|key| crate::opencode_db::agent_env_var(key).is_some_and(|v| !v.is_empty()))
        {
            scope.opencode_databases = Some(opencode_databases(&scope.home_root));
        }
        scope.codex_home = Some(codex_home(&scope.home_root));
        scope.opencode_config_root = Some(opencode_config_dir(&scope.home_root));
        for relative in [
            ".claude",
            ".pi/agent",
            ".grok",
            skill_studio_core::pack::SKILLS_CLI_STATE_ROOT,
            skill_studio_core::scope::COPILOT_HOME_ROOT,
        ] {
            if let Some(root) = agent_home_override(&scope.home_root, relative) {
                scope.agent_home_roots.insert(relative.into(), root);
            }
        }
    }
    scope
}

/// Project paths recorded in Codex's `[projects."/abs/path"]` config
/// sections (`~/.codex/config.toml`, or `$CODEX_HOME/config.toml`).
fn codex_project_paths(home: &Path) -> Vec<PathBuf> {
    codex_project_paths_at(&codex_home(home))
}

fn codex_project_paths_at(root: &Path) -> Vec<PathBuf> {
    let Ok(content) = fs::read_to_string(root.join("config.toml")) else {
        return Vec::new();
    };
    let Ok(value) = content.parse::<toml::Table>() else {
        return Vec::new();
    };
    value
        .get("projects")
        .and_then(|v| v.as_table())
        .map(|table| table.keys().map(PathBuf::from).collect())
        .unwrap_or_default()
}

/// Lines examined per transcript file, and the max size of a single line,
/// before giving up on that file and falling back to the next-newest one.
const MAX_TRANSCRIPT_LINES: usize = 200;
const MAX_TRANSCRIPT_LINE_BYTES: usize = 64 * 1024;

/// Total bytes read from a single transcript file before giving up on it and
/// falling back to the next-newest one. Bounds worst-case read work per file
/// independently of `MAX_TRANSCRIPT_LINES`, since a file made of many small
/// lines could otherwise still cost an unbounded amount of I/O.
const MAX_TRANSCRIPT_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Total bytes one discovery run may read under one transcript root. This
/// bounds one refresh even when no transcript carries a recognizable `cwd`
/// (e.g. after a transcript schema change).
const MAX_TRANSCRIPT_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// Transcript files one discovery run may try to open under one transcript
/// root. This independently bounds empty and unreadable files, which do not
/// consume the byte budget.
const MAX_TRANSCRIPT_ATTEMPTS: usize = 10_000;

struct TranscriptScanLimits {
    remaining_bytes: u64,
    remaining_attempts: usize,
}

impl TranscriptScanLimits {
    fn new(remaining_bytes: u64, remaining_attempts: usize) -> Self {
        Self {
            remaining_bytes,
            remaining_attempts,
        }
    }

    fn can_attempt_transcript(&self) -> bool {
        self.remaining_bytes > 0 && self.remaining_attempts > 0
    }

    fn begin_transcript_attempt(&mut self) -> Option<u64> {
        if !self.can_attempt_transcript() {
            return None;
        }
        self.remaining_attempts -= 1;
        Some(MAX_TRANSCRIPT_FILE_BYTES.min(self.remaining_bytes))
    }

    fn consume_bytes(&mut self, bytes: u64) {
        self.remaining_bytes = self.remaining_bytes.saturating_sub(bytes);
    }
}

/// The `cwd` recorded in a single transcript file: the first line (of up to
/// `MAX_TRANSCRIPT_LINES`, each capped at `MAX_TRANSCRIPT_LINE_BYTES`, within
/// a `MAX_TRANSCRIPT_FILE_BYTES` total budget) that mentions `"cwd"` and
/// parses as JSON with an absolute-path `cwd` string. A line that overruns
/// the per-line cap abandons the whole file rather than draining and
/// continuing, so a single pathological line can't be used to keep reading
/// past the file's budget one bounded chunk at a time.
fn cwd_from_transcript(
    path: &Path,
    limits: &mut TranscriptScanLimits,
) -> std::io::Result<Option<PathBuf>> {
    let Some(mut budget) = limits.begin_transcript_attempt() else {
        return Ok(None);
    };
    let file = fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    // Reused across iterations and cleared each time, so memory use is
    // bounded by one line's worth of bytes rather than growing with the
    // number of lines scanned.
    let mut buf: Vec<u8> = Vec::new();
    for _ in 0..MAX_TRANSCRIPT_LINES {
        if budget == 0 {
            break;
        }
        buf.clear();
        // Cap the read at the limit (+1, to distinguish "found the newline
        // right at the cap" from "no newline within the cap") so a
        // pathologically long line is never buffered in full. Also capped by
        // the file's remaining byte budget.
        let line_cap = (MAX_TRANSCRIPT_LINE_BYTES as u64 + 1).min(budget);
        let read = reader.by_ref().take(line_cap).read_until(b'\n', &mut buf);
        match read? {
            0 => break,
            n => {
                budget = budget.saturating_sub(n as u64);
                limits.consume_bytes(n as u64);
            }
        }
        let oversized =
            buf.len() as u64 > MAX_TRANSCRIPT_LINE_BYTES as u64 && buf.last() != Some(&b'\n');
        if oversized {
            // No newline within the limit: abandon this file entirely rather
            // than draining the rest of the offending line, so a
            // pathological line can't be used to keep reading past budget.
            return Ok(None);
        }
        let Ok(trimmed) = std::str::from_utf8(&buf) else {
            continue;
        };
        let trimmed = trimmed.trim_end_matches(['\n', '\r']);
        if !trimmed.contains("\"cwd\"") {
            continue;
        }
        #[derive(serde::Deserialize)]
        struct TranscriptCwd {
            cwd: Option<PathBuf>,
        }
        let Ok(TranscriptCwd { cwd: Some(path) }) = serde_json::from_str(trimmed) else {
            continue;
        };
        if path.is_absolute() {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// The distinct `cwd` values recorded in the transcripts under `root`, which
/// holds one directory of `*.jsonl` files per project. Each encoded project
/// directory can represent more than one real path, so every `*.jsonl` file
/// is scanned newest-first within the total byte budget.
fn transcript_cwds(root: &Path) -> Vec<PathBuf> {
    // One Claude root and one pi root per home. Keep a bounded set across
    // changes of home in a long-lived process.
    static ROOTS: LazyLock<Mutex<HashMap<PathBuf, TranscriptHeaders>>> =
        LazyLock::new(Default::default);
    let mut headers = ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(root)
        .unwrap_or_default();
    let result = transcript_cwds_within(
        root,
        TranscriptScanLimits::new(MAX_TRANSCRIPT_TOTAL_BYTES, MAX_TRANSCRIPT_ATTEMPTS),
        &mut headers,
        cwd_from_transcript,
    );
    let mut roots = ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if roots.len() >= 8 {
        roots.clear();
    }
    if !headers.is_empty() {
        roots.insert(root.to_path_buf(), headers);
    }
    result
}

type TranscriptHeaders = HashMap<PathBuf, TranscriptHeader>;

struct TranscriptHeader {
    device: u64,
    inode: u64,
    len: u64,
    modified: Option<SystemTime>,
    bytes_read: u64,
    cwd: Option<PathBuf>,
}

impl TranscriptHeader {
    fn matches(&self, metadata: &fs::Metadata) -> bool {
        self.device == metadata.dev()
            && self.inode == metadata.ino()
            && metadata.len() == self.len
            && self.modified.is_some()
            && metadata.modified().ok() == self.modified
    }
}

/// Read the bounded header again when a session changes: growth can be an
/// append or an in-place rewrite. A failed read is always retried.
/// Reuse consumes the same byte and attempt budget as the original read.
fn transcript_cwds_within(
    root: &Path,
    mut limits: TranscriptScanLimits,
    headers: &mut TranscriptHeaders,
    mut read_cwd: impl FnMut(&Path, &mut TranscriptScanLimits) -> std::io::Result<Option<PathBuf>>,
) -> Vec<PathBuf> {
    let mut out = BTreeSet::new();
    let mut previous = std::mem::take(headers);

    let Ok(project_dirs) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut project_dirs: Vec<_> = project_dirs.flatten().collect();
    project_dirs.sort_by_key(std::fs::DirEntry::path);
    for project_dir in project_dirs {
        if !limits.can_attempt_transcript() {
            break;
        }
        let dir = project_dir.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut transcripts: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()? != "jsonl" {
                    return None;
                }
                let meta = fs::symlink_metadata(&path).ok()?;
                meta.is_file().then_some((path, meta))
            })
            .collect();
        transcripts.sort_by_cached_key(|(path, meta)| {
            (
                std::cmp::Reverse(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)),
                path.clone(),
            )
        });
        for (path, meta) in transcripts {
            if !limits.can_attempt_transcript() {
                break;
            }
            let header = if let Some(prior) = previous
                .remove(&path)
                .filter(|h| h.matches(&meta) && h.bytes_read <= limits.remaining_bytes)
            {
                limits.remaining_attempts -= 1;
                limits.consume_bytes(prior.bytes_read);
                prior
            } else {
                let before = limits.remaining_bytes;
                let Ok(cwd) = read_cwd(&path, &mut limits) else {
                    continue;
                };
                // A later pass may have enough budget to find a cwd beyond
                // the prefix this pass was able to read.
                if cwd.is_none()
                    && limits.remaining_bytes == 0
                    && before < MAX_TRANSCRIPT_FILE_BYTES
                    && before < meta.len()
                {
                    continue;
                }
                TranscriptHeader {
                    device: meta.dev(),
                    inode: meta.ino(),
                    len: meta.len(),
                    modified: meta.modified().ok(),
                    bytes_read: before - limits.remaining_bytes,
                    cwd,
                }
            };
            out.extend(header.cwd.iter().cloned());
            headers.insert(path, header);
        }
    }
    out.into_iter().collect()
}

/// The Grok Build app inherits VS Code's per-workspace storage: one
/// `<hash>/workspace.json` per opened folder. The Grok Build app does not document the
/// location, so every OS's home-relative VS Code path is tried (macOS, Linux,
/// Windows).
const CURSOR_WORKSPACE_STORAGE_ROOTS: &[&str] = &[
    "Library/Application Support/Cursor/User/workspaceStorage",
    ".config/Cursor/User/workspaceStorage",
    "AppData/Roaming/Cursor/User/workspaceStorage",
];

/// `workspace.json` files one discovery run may try to open.
const MAX_CURSOR_WORKSPACES: usize = 10_000;

/// Local folders the Grok Build app has opened. Multi-root workspaces (`workspace`) and
/// remote folders (`vscode-remote://`) name no local project root and are
/// skipped.
pub(crate) fn cursor_workspace_folders(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut remaining = MAX_CURSOR_WORKSPACES;
    for root in CURSOR_WORKSPACE_STORAGE_ROOTS {
        let Ok(entries) = fs::read_dir(home.join(root)) else {
            continue;
        };
        for entry in entries.flatten() {
            if remaining == 0 {
                return out;
            }
            remaining -= 1;
            out.extend(cursor_workspace_folder(
                &entry.path().join("workspace.json"),
            ));
        }
    }
    out
}

fn cursor_workspace_folder(path: &Path) -> Option<PathBuf> {
    let value = read_small_json(path)?;
    let folder = value.get("folder")?.as_str()?;
    url::Url::parse(folder).ok()?.to_file_path().ok()
}

/// `OpenCode`'s config directory (holds `opencode.json`/`opencode.jsonc`):
/// `OPENCODE_CONFIG_DIR` overrides it outright; otherwise
/// `$XDG_CONFIG_HOME/opencode`, or `<home>/.config/opencode` when
/// `XDG_CONFIG_HOME` is unset. Matches `packages/core/src/global.ts`
/// (`anomalyco/opencode`, commit `83452558f70207ddaeaffce68b36ebac77019fae`
/// on `dev`): `Flag.OPENCODE_CONFIG_DIR ?? Path.config`, where `Path.config`
/// joins the `xdg-basedir` package's `xdgConfig` (falls back to `~/.config`)
/// with `"opencode"`. [`agent_home`] answers, so a fixture or a `--home` that
/// is not the person's own home stays under the given root.
pub fn opencode_config_dir(home: &Path) -> PathBuf {
    agent_home(home, OPENCODE_CONFIG_ROOT)
}

/// `OpenCode`'s config directory under an arbitrary `root`, ignoring
/// `XDG_CONFIG_HOME`/`OPENCODE_CONFIG_DIR` entirely: always `<root>/.config/opencode`.
/// For a scope built for an explicit `--home` or a fixture.
pub fn opencode_config_dir_under(root: &Path) -> PathBuf {
    root.join(OPENCODE_CONFIG_ROOT)
}

/// Project rows read per database, and legacy project files read in total.
const MAX_OPENCODE_PROJECTS: usize = 10_000;

/// Worktrees of the projects `OpenCode` has opened, from the database of every
/// channel and from the `storage/project/<id>.json` records that `OpenCode`
/// wrote before it moved to `SQLite`.
fn opencode_worktrees(home: &Path) -> Vec<PathBuf> {
    let root = opencode_data_dir(home);
    let mut out = opencode_legacy_worktrees(&root.join("storage/project"));
    for database in opencode_databases(home) {
        out.extend(opencode_database_worktrees(&database));
    }
    out
}

/// `project.worktree` values from one `OpenCode` database.
fn opencode_database_worktrees(database: &Path) -> Vec<PathBuf> {
    let Some(conn) = open_opencode_database(database) else {
        return Vec::new();
    };
    let Ok(mut statement) = conn.prepare("SELECT worktree FROM project LIMIT ?1") else {
        return Vec::new();
    };
    let limit = i64::try_from(MAX_OPENCODE_PROJECTS).unwrap_or(i64::MAX);
    let Ok(rows) = statement.query_map([limit], |row| row.get::<_, String>(0)) else {
        return Vec::new();
    };
    let worktrees: Vec<PathBuf> = rows
        .flatten()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect();
    worktrees
}

fn opencode_legacy_worktrees(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .take(MAX_OPENCODE_PROJECTS)
        .filter_map(|path| {
            let value = read_small_json(&path)?;
            value.get("worktree")?.as_str().map(PathBuf::from)
        })
        .filter(|path| path.is_absolute())
        .collect()
}

/// Grok Build's session store at its default `$GROK_HOME` location. Each
/// child directory is named for the working directory its sessions ran in,
/// by `encode_cwd_dirname` in Grok's `xai-grok-config/src/paths.rs`.
///
/// Session store entries one discovery run may look at. Shared with
/// `skill_uses.rs`'s `list_grok_sessions`, which walks the same tree.
pub(crate) const MAX_GROK_SESSION_DIRS: usize = 10_000;

fn grok_session_cwds(home: &Path) -> Vec<PathBuf> {
    grok_session_cwds_at(&agent_home(home, ".grok"))
}

fn grok_session_cwds_at(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root.join("sessions")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .take(MAX_GROK_SESSION_DIRS)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| grok_session_cwd(&entry.path()))
        .filter(|path| path.is_absolute())
        .collect()
}

/// Grok names the directory by the percent-encoded cwd while that fits in
/// 255 bytes. A longer cwd gets a `<slug>-<hash>` name and a `.cwd` file
/// that holds the path. A slug never decodes to an absolute path, which is
/// how Grok's own `decode_cwd_from_dirname` tells the two apart.
pub(crate) fn grok_session_cwd(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?.to_str()?;
    if let Ok(decoded) = percent_encoding::percent_decode_str(name).decode_utf8() {
        let path = PathBuf::from(decoded.into_owned());
        if path.is_absolute() {
            return Some(path);
        }
    }
    read_small_file(&dir.join(".cwd")).map(|cwd| PathBuf::from(cwd.trim()))
}

/// Grok Build app workspace records, `OpenCode` project records, and Grok `.cwd` files
/// each hold one path and a few fields.
const MAX_SMALL_FILE_BYTES: u64 = 64 * 1024;

fn read_small_file(path: &Path) -> Option<String> {
    if !is_regular_file(path) {
        return None;
    }
    let mut content = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_SMALL_FILE_BYTES)
        .read_to_string(&mut content)
        .ok()?;
    Some(content)
}

fn read_small_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&read_small_file(path)?).ok()
}

/// Opening a FIFO blocks, and a symlink can point anywhere, so history files
/// are read only when they are regular files.
fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// True when `path` is inside Skill Studio's own scratch root - the
/// assistant's Test and Audit runs create a throwaway project there and
/// Claude Code records a transcript for it, which would otherwise be adopted
/// as one of the user's projects.
fn is_studio_scratch_path(home: &Path, path: &Path) -> bool {
    path.starts_with(home.join("Library/Caches/com.skillstudio.app"))
        || path.starts_with(home.join(".cache/com.skillstudio.app"))
}

/// True when `path` is the home root itself. A session run from the home
/// directory records `cwd` as the home, and the home has a skill dir by
/// definition, so it would otherwise be adopted as one of the user's own
/// projects. `NormalizedScope` rejects that scope outright, which would
/// leave the default `scan` failing on any machine where Claude Code has
/// ever been started from the home directory.
fn is_home_root(home: &Path, path: &Path) -> bool {
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canonical(path) == canonical(home)
}

fn claude_transcript_cwds(home: &Path) -> Vec<PathBuf> {
    transcript_cwds(&agent_home(home, ".claude").join("projects"))
}

fn pi_transcript_cwds(home: &Path) -> Vec<PathBuf> {
    transcript_cwds(&agent_home(home, ".pi/agent").join("sessions"))
}

/// The folders that both programs of Grok Build have opened.
fn grok_build_folders(home: &Path) -> Vec<PathBuf> {
    let mut folders = cursor_workspace_folders(home);
    folders.extend(grok_session_cwds(home));
    folders
}

type HistorySource = fn(&Path) -> Vec<PathBuf>;

/// Each harness whose history discovery reads, in the order a settings
/// screen lists them, with the reader for that history.
const HISTORY_SOURCES: &[(&str, HistorySource)] = &[
    (AgentId::CLAUDE_CODE, claude_transcript_cwds),
    (AgentId::CODEX, codex_project_paths),
    (AgentId::OPEN_CODE, opencode_worktrees),
    (AgentId::PI, pi_transcript_cwds),
    (AgentId::GROK_BUILD, grok_build_folders),
];

/// Ids of the harnesses whose history discovery can read, which are the
/// keys of [`DiscoverySources`] that have an effect.
pub fn discovery_harnesses() -> impl Iterator<Item = &'static str> {
    HISTORY_SOURCES.iter().map(|(harness, _)| *harness)
}

/// [`discover_skill_projects_from`] with the switches saved under `home`.
pub fn discover_skill_projects(home: &Path) -> Vec<PathBuf> {
    discover_skill_projects_looking(home, &mut |_| {})
}

/// [`discover_skill_projects`], which tells `look` each path where a setting
/// makes, or would make, a folder without skills one of them.
pub fn discover_skill_projects_looking(home: &Path, look: Look<'_>) -> Vec<PathBuf> {
    discover_skill_projects_from(home, &DiscoverySources::read(&RealFs, home), look)
}

/// Union of every project directory nominated by an enabled harness's
/// history (Codex config, Claude Code and pi transcripts, Grok Build app workspace
/// storage, `OpenCode`'s project records, and Grok Build's session folders),
/// filtered to directories that exist and have at least one first-class
/// agent's skill dir, or a setting about skills that counts there. Sorted and
/// deduped.
fn discover_skill_projects_from(
    home: &Path,
    sources: &DiscoverySources,
    look: Look<'_>,
) -> Vec<PathBuf> {
    discover_with_roots(home, sources, None, look)
}

fn discover_with_roots(
    home: &Path,
    sources: &DiscoverySources,
    roots: Option<&std::collections::BTreeMap<String, PathBuf>>,
    look: Look<'_>,
) -> Vec<PathBuf> {
    let mut paths: BTreeSet<PathBuf> = BTreeSet::new();
    for (harness, read_history) in HISTORY_SOURCES {
        if !sources.is_enabled(harness) {
            continue;
        }
        let root = |name: &str| {
            roots
                .and_then(|roots| roots.get(name))
                .cloned()
                .unwrap_or_else(|| home.join(name))
        };
        let discovered = match (*harness, roots) {
            (AgentId::CODEX, Some(_)) => codex_project_paths_at(&root(".codex")),
            (AgentId::CLAUDE_CODE, Some(_)) => transcript_cwds(&root(".claude").join("projects")),
            (AgentId::PI, Some(_)) => transcript_cwds(&root(".pi/agent").join("sessions")),
            (AgentId::GROK_BUILD, Some(_)) => {
                let mut folders = cursor_workspace_folders(home);
                folders.extend(grok_session_cwds_at(&root(".grok")));
                folders
            }
            _ => read_history(home),
        };
        paths.extend(discovered);
    }

    let (mut found, others): (Vec<_>, Vec<_>) = paths
        .into_iter()
        .filter(|p| p.exists() && !is_studio_scratch_path(home, p) && !is_home_root(home, p))
        .partition(|p| {
            SKILL_DIR_MARKERS
                .iter()
                .any(|marker| p.join(marker).exists())
        });
    found.extend(folders_with_settings(&RealFs, home, &others, look));
    found.sort();
    found
}

/// `ProjectDiscovery` backed by the harness project histories under the home
/// directory ([`ports::ProjectDiscovery`](ProjectDiscovery)).
pub struct HostProjectDiscovery {
    roots: Option<std::collections::BTreeMap<String, PathBuf>>,
}

impl HostProjectDiscovery {
    /// Use the same resolved agent homes as scan and extras, including explicit scopes.
    pub fn for_scope(scope: &skill_studio_core::RuntimeScope) -> Self {
        Self {
            roots: Some({
                let mut roots = scope.agent_home_roots.clone();
                roots.insert(".codex".into(), scope.codex_home_or_default());
                roots
            }),
        }
    }

    /// Builds an adapter with ambient roots. Every call re-reads the
    /// discovery switches and the harness histories under the given home, so
    /// a long-running server sees a changed switch on its next call.
    pub fn new() -> Self {
        HostProjectDiscovery { roots: None }
    }
}

impl Default for HostProjectDiscovery {
    fn default() -> Self {
        HostProjectDiscovery::new()
    }
}

impl ProjectDiscovery for HostProjectDiscovery {
    fn discover_projects(&self, home_root: &Path) -> Result<Vec<PathBuf>, CoreError> {
        Ok(discover_with_roots(
            home_root,
            &DiscoverySources::read(&RealFs, home_root),
            self.roots.as_ref(),
            &mut |_| {},
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opencode_db::{run_with_env_in_child, OPENCODE_DATA_ROOT};
    use rusqlite::Connection;

    /// A WAL-mode OpenCode-shaped database that never checkpoints on its own,
    /// so rows stay in the `-wal` file while the connection is open. Dropping
    /// the connection checkpoints and removes the `-wal` and `-shm` files.
    fn opencode_db(path: &Path, worktrees: &[&Path]) -> Connection {
        let conn = Connection::open(path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        conn.execute_batch(
            "PRAGMA wal_autocheckpoint=0;
             CREATE TABLE project (id TEXT PRIMARY KEY, worktree TEXT NOT NULL);",
        )
        .unwrap();
        for worktree in worktrees {
            insert_opencode_project(&conn, worktree);
        }
        conn
    }

    fn insert_opencode_project(conn: &Connection, worktree: &Path) {
        conn.execute(
            "INSERT INTO project (id, worktree) VALUES (?1, ?2)",
            (worktree.to_str().unwrap(), worktree.to_str().unwrap()),
        )
        .unwrap();
    }

    fn opencode_root(home: &Path) -> PathBuf {
        let root = home.join(OPENCODE_DATA_ROOT);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn opencode_project(home: &Path, name: &str) -> PathBuf {
        let project = home.join(name);
        fs::create_dir_all(project.join(".opencode/skills")).unwrap();
        project
    }

    fn write_legacy_opencode_project(root: &Path, id: &str, worktree: &Path) {
        let dir = root.join("storage/project");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{id}.json")),
            serde_json::json!({ "id": id, "worktree": worktree, "vcs": "git" }).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn legacy_opencode_project_json_is_discovered_without_a_database() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let root = opencode_root(home);
        let project = opencode_project(home, "legacy");
        write_legacy_opencode_project(&root, "abc123", &project);
        write_legacy_opencode_project(&root, "global", Path::new("relative/path"));

        assert_eq!(discover_skill_projects(home), vec![project]);
    }

    #[test]
    fn opencode_project_in_database_and_legacy_json_is_reported_once() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let root = opencode_root(home);
        let project = opencode_project(home, "both");
        drop(opencode_db(&root.join("opencode.db"), &[&project]));
        write_legacy_opencode_project(&root, "abc123", &project);

        assert_eq!(opencode_worktrees(home).len(), 2);
        assert_eq!(discover_skill_projects(home), vec![project]);
    }

    /// Flow: `XDG_CONFIG_HOME` and `OPENCODE_CONFIG_DIR` are both set to temp
    /// directories unrelated to the fixture `home`.
    /// Expectation: `opencode_config_dir_under(fixture)` still resolves to
    /// `<fixture>/.config/opencode` and starts with neither env value.
    /// Failure here would mean a `--fixture` scan reads or writes the real
    /// user's `OpenCode` config instead of staying under the fixture.
    #[test]
    fn a_fixture_scope_keeps_opencode_config_under_the_fixture_or_names_the_real_directory_it_would_write(
    ) {
        run_with_env_in_child(
            module_path!(),
            "a_fixture_scope_keeps_opencode_config_under_the_fixture_or_names_the_real_directory_it_would_write",
            |root| {
                vec![
                    ("XDG_CONFIG_HOME", root.join("xdg-config")),
                    ("OPENCODE_CONFIG_DIR", root.join("opencode-config-dir-env")),
                ]
            },
            |root| {
                let fixture = root.join("fixture-home");
                let resolved = opencode_config_dir_under(&fixture);
                assert_eq!(resolved, fixture.join(".config").join("opencode"));
                assert!(!resolved.starts_with(root.join("xdg-config")));
                assert!(!resolved.starts_with(root.join("opencode-config-dir-env")));
            },
        );
    }

    /// Flow: `XDG_DATA_HOME` points at a temp directory that is not `home`,
    /// and `OpenCode`'s database lives under it.
    /// Expectation: `opencode_worktrees` (the project-worktree scan) and
    /// `skill_use_watch_paths` (the `OpenCode` disk watch) both resolve to the
    /// XDG override, matching `opencode_databases`; the default
    /// `home`-relative data dir stays untouched.
    /// Failure here would mean a user who sets `XDG_DATA_HOME` gets projects
    /// discovered from the wrong `OpenCode` install, or a watch that never
    /// fires when the real database changes.
    #[test]
    fn opencode_worktrees_and_watches_follow_xdg_data_home_or_names_the_legacy_path() {
        run_with_env_in_child(
            module_path!(),
            "opencode_worktrees_and_watches_follow_xdg_data_home_or_names_the_legacy_path",
            |root| vec![("XDG_DATA_HOME", root.join("xdg-data"))],
            |home| {
                let data_root = home.join("xdg-data").join("opencode");
                fs::create_dir_all(&data_root).unwrap();
                let project = opencode_project(home, "xdg-watch");
                drop(opencode_db(&data_root.join("opencode.db"), &[&project]));

                assert_eq!(opencode_worktrees(home), vec![project.clone()]);
                let watch_paths = crate::skill_uses::skill_use_watch_paths(home);
                assert!(watch_paths.iter().any(|w| w.path == data_root));
                assert!(!watch_paths
                    .iter()
                    .any(|w| w.path == home.join(OPENCODE_DATA_ROOT)));
                assert!(!home.join(OPENCODE_DATA_ROOT).exists());
            },
        );
    }
}
