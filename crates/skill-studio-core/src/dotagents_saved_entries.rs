//! Change and restore only the dotagents entries owned by one skill, and the lines
//! that `npx skills sync` adds to a project's `.gitignore` for it.

use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, ErrorCode};
use crate::ports::{Runtime, ScopeFs};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SavedEntries {
    files: Vec<SavedEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum EntryKind {
    Manifest,
    Lock,
    Ignore,
    /// The project's own `.gitignore`, where the skills CLI keeps a marked block.
    SkillsCliIgnore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum EntryPostState {
    Unrecorded,
    Recorded(SlotBytes),
    Updated(String),
    Added {
        header: String,
        row: String,
        remove: bool,
    },
    /// Lines in the skills CLI's block. Undo takes them out, Redo puts them back.
    AddedIgnoreLines {
        lines: Vec<String>,
        remove: bool,
    },
}

/// The part of a file that a change replaced. The installer also moves blank lines and
/// headings outside the skill's own entry. While the file is still exactly as the change
/// left it, Undo puts this part back, and with it the exact file from before.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReplacedPart {
    file_after: crate::identity::Fingerprint,
    start: usize,
    before: String,
    after: String,
}

impl ReplacedPart {
    fn between(before: &str, after: &str) -> Self {
        let start: usize = before
            .chars()
            .zip(after.chars())
            .take_while(|(old, new)| old == new)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        let end: usize = before[start..]
            .chars()
            .rev()
            .zip(after[start..].chars().rev())
            .take_while(|(old, new)| old == new)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        Self {
            file_after: crate::events::regular_file_fingerprint(after.as_bytes()),
            start,
            before: before[start..before.len() - end].to_owned(),
            after: after[start..after.len() - end].to_owned(),
        }
    }

    /// The file from before the change, and the same step in the other direction. `None`
    /// when `text` is not the file that the change left.
    fn put_back(&self, text: &str) -> Option<(String, Self)> {
        if crate::events::regular_file_fingerprint(text.as_bytes()) != self.file_after {
            return None;
        }
        let mut restored = text.to_owned();
        restored.replace_range(self.start..self.start + self.after.len(), &self.before);
        let reverse = Self::between(text, &restored);
        Some((restored, reverse))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SlotBytes {
    text: String,
    header_offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedEntry {
    path: PathBuf,
    source: PathBuf,
    kind: EntryKind,
    skill: String,
    previous: SlotBytes,
    shared_prefix: Option<String>,
    previous_file_absent: bool,
    expected: EntryPostState,
    preceding: Option<String>,
    following: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced: Option<ReplacedPart>,
    /// The file before the change, until [`SavedEntries::capture_after`] keeps the part
    /// that the change replaced.
    #[serde(skip)]
    file_before: String,
}

pub(crate) struct PreparedEntries {
    pub files: Vec<(PathBuf, Option<Vec<u8>>)>,
    pub inverse: serde_json::Value,
    pub replacements: Vec<Replacement>,
}

struct Header {
    start: usize,
    raw_start: usize,
    key: String,
    owned: bool,
}

fn invalid(path: &Path, message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidRequest, message).at(path)
}

fn conflict(path: &Path) -> CoreError {
    CoreError::new(
        ErrorCode::DriftConflict,
        "The Dotagents entry changed. It cannot be replaced safely.",
    )
    .at(path)
}

fn read_text(fs: &dyn ScopeFs, path: &Path) -> Result<String, CoreError> {
    match fs.read_capped(path, crate::dotagents_ledger::DOTAGENTS_FILE_MAX_BYTES) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|error| invalid(path, error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(CoreError::io(path, error)),
    }
}

fn header_start(table: &toml_edit::Table, text: &str) -> Option<usize> {
    if table.is_implicit() {
        return None;
    }
    let header = table.span()?;
    let prefix = table.decor().prefix().and_then(toml_edit::RawString::span);
    let mut start = prefix.map_or(header.start, |range| range.start);
    for line in text[start..header.start].split_inclusive('\n') {
        if !line.trim().is_empty() {
            break;
        }
        start += line.len();
    }
    Some(start)
}

fn collect_headers(
    table: &toml_edit::Table,
    text: &str,
    path: &mut Vec<String>,
    owned: bool,
    manifest: bool,
    skill: &str,
    headers: &mut Vec<Header>,
) {
    if let Some(start) = (!path.is_empty())
        .then(|| header_start(table, text))
        .flatten()
    {
        headers.push(Header {
            start,
            raw_start: table.span().map_or(start, |span| span.start),
            key: format!("{path:?}"),
            owned,
        });
    }
    for (key, item) in table {
        path.push(key.to_string());
        if let Some(child) = item.as_table() {
            let own =
                owned || (!manifest && path.len() == 2 && path[0] == "skills" && key == skill);
            collect_headers(child, text, path, own, manifest, skill, headers);
        } else if let Some(children) = item.as_array_of_tables() {
            for (index, child) in children.iter().enumerate() {
                let name = child.get("name").and_then(toml_edit::Item::as_str);
                let own = owned
                    || (manifest && path.len() == 1 && key == "skills" && name == Some(skill));
                let identity = name.map_or_else(|| format!("#{index}"), str::to_string);
                path.push(identity);
                collect_headers(child, text, path, own, manifest, skill, headers);
                path.pop();
            }
        }
        path.pop();
    }
}

fn parse_headers(
    text: &str,
    path: &Path,
    kind: EntryKind,
    skill: &str,
) -> Result<Vec<Header>, CoreError> {
    if matches!(kind, EntryKind::Ignore | EntryKind::SkillsCliIgnore) {
        let mut start = 0;
        return Ok(text
            .split_inclusive('\n')
            .map(|line| {
                let key = line.trim_end_matches(['\r', '\n']).to_string();
                let owned = key == format!("/skills/{skill}") || key == format!("/skills/{skill}/");
                let header = Header {
                    start,
                    raw_start: start,
                    key,
                    owned,
                };
                start += line.len();
                header
            })
            .collect());
    }
    let manifest = kind == EntryKind::Manifest;
    let document =
        toml_edit::Document::parse(text).map_err(|error| invalid(path, error.to_string()))?;
    let mut headers = Vec::new();
    collect_headers(
        document.as_table(),
        text,
        &mut Vec::new(),
        false,
        manifest,
        skill,
        &mut headers,
    );
    headers.sort_by_key(|header| header.start);
    if manifest
        && document
            .get("skills")
            .and_then(toml_edit::Item::as_array_of_tables)
            .is_some_and(|entries| {
                entries
                    .iter()
                    .filter(|entry| {
                        entry.get("name").and_then(toml_edit::Item::as_str) == Some(skill)
                    })
                    .count()
                    > 1
            })
    {
        return Err(conflict(path));
    }
    Ok(headers)
}

fn owned_range(
    headers: &[Header],
    text_len: usize,
    path: &Path,
) -> Result<Option<Range<usize>>, CoreError> {
    let Some(first) = headers.iter().position(|header| header.owned) else {
        return Ok(None);
    };
    let last = headers
        .iter()
        .rposition(|header| header.owned)
        .ok_or_else(|| conflict(path))?;
    if headers[first..=last].iter().any(|header| !header.owned) {
        return Err(conflict(path));
    }
    Ok(Some(
        headers[first].start
            ..headers
                .get(last + 1)
                .map_or(text_len, |header| header.start),
    ))
}

/// A replacement never has to find the gap left by a removal. Keep the
/// surrounding whitespace and the comments on other tables where they are.
fn slot(text: &str, path: &Path, kind: EntryKind, skill: &str) -> Result<Range<usize>, CoreError> {
    let headers = parse_headers(text, path, kind, skill)?;
    let range = owned_range(&headers, text.len(), path)?.ok_or_else(|| conflict(path))?;
    let start = headers
        .iter()
        .find(|h| h.owned)
        .ok_or_else(|| conflict(path))?
        .raw_start;
    Ok(start..start + text[start..range.end].trim_end().len())
}

pub(crate) struct Replacement {
    pub path: PathBuf,
    before: crate::fsops::ReadStamp,
    remove: Option<crate::identity::Fingerprint>,
    bytes: Vec<u8>,
}

impl Replacement {
    fn new(path: &Path, text: &str, range: Range<usize>, replacement: &str) -> Self {
        use sha2::{Digest, Sha256};
        let mut merged = text.to_owned();
        merged.replace_range(range, replacement);
        Self {
            path: path.to_owned(),
            before: crate::fsops::ReadStamp::Present(Sha256::digest(text.as_bytes()).into()),
            remove: None,
            bytes: merged.into_bytes(),
        }
    }

    /// `text` becomes `merged`. A file that the change made goes away again with its last line.
    fn whole_file(path: &Path, text: &str, merged: &str, absent: bool, made: bool) -> Self {
        let mut write = Self::new(path, text, 0..text.len(), merged);
        if merged.is_empty() && made {
            write.remove = Some(crate::events::regular_file_fingerprint(text.as_bytes()));
        } else if absent {
            write.before = crate::fsops::ReadStamp::Absent;
        }
        write
    }

    /// The file's bytes after this write, or `None` when it removes the file.
    fn desired(&self) -> Option<Vec<u8>> {
        self.remove.is_none().then(|| self.bytes.clone())
    }

    pub fn write(&self, rt: &Runtime) -> Result<(), CoreError> {
        let fs = rt.ports.fs.as_ref();
        crate::ports::confine_write_through(&rt.scope, fs, &self.path)?;
        let parent = self.path.parent().ok_or_else(|| conflict(&self.path))?;
        let name = self.path.file_name().ok_or_else(|| conflict(&self.path))?;
        if let Some(expected) = &self.remove {
            let root = crate::fsops::Root::open(fs, parent.to_owned())
                .map_err(|_| conflict(&self.path))?;
            let aside = crate::fsops::retained_file_path(parent, &crate::fsops::unique_suffix());
            crate::fsops::remove_backed_up_file(
                &root,
                Path::new(name),
                &aside,
                Some(expected),
                |_| Ok(()),
            )
            .map_err(|e| CoreError::new(ErrorCode::DriftConflict, e.to_string()).at(&self.path))?;
            return root
                .writer()
                .fsops_remove_file(&aside)
                .map_err(|e| CoreError::io(&aside, e));
        }
        crate::fsops::Root::open(fs, parent.to_owned())
            .and_then(|root| {
                crate::fsops::write_file_unjournaled(
                    &root,
                    Path::new(name),
                    &self.bytes,
                    &self.before,
                )
            })
            .map_err(|error| match error {
                crate::fsops::FsOpsError::StaleRead { .. } => conflict(&self.path),
                _ => CoreError::new(ErrorCode::Io, error.to_string()).at(&self.path),
            })
    }
}

impl SavedEntries {
    /// A failed reattachment may have written only the declaration.
    /// Reuse Undo's guarded merge for just the rows already published.
    pub fn undo_published(&self, rt: &Runtime, count: usize) -> Result<(), CoreError> {
        if count == 0 {
            return Ok(());
        }
        let mut published = self.clone();
        published.files.truncate(count);
        let inverse = serde_json::json!({"dotagents_saved_entries": published});
        for write in prepare(rt.ports.fs.as_ref(), &rt.scope, &inverse, false)?.replacements {
            write.write(rt)?;
        }
        Ok(())
    }

    pub fn for_update(
        rt: &Runtime,
        dir: &Path,
        skill: &str,
        pin: Option<&str>,
    ) -> Result<Self, CoreError> {
        let fs = rt.ports.fs.as_ref();
        let mut files = Vec::new();
        for (file, kind) in [
            ("agents.lock", EntryKind::Lock),
            ("agents.toml", EntryKind::Manifest),
        ] {
            if kind == EntryKind::Manifest && pin.is_none() {
                continue;
            }
            let source = dir.join(file);
            let path = crate::ports::resolve_config_link(fs, &source)?;
            crate::ports::confine_write_through(&rt.scope, fs, &path)?;
            let text = read_text(fs, &path)?;
            let previous = text[slot(&text, &path, kind, skill)?].to_owned();
            let mut next = String::new();
            if kind == EntryKind::Manifest {
                let doc =
                    toml_edit::Document::parse(previous.as_str()).map_err(|_| conflict(&path))?;
                let value = doc["skills"][0]
                    .get("ref")
                    .and_then(toml_edit::Item::span)
                    .ok_or_else(|| conflict(&path))?;
                next.clone_from(&previous);
                next.replace_range(
                    value,
                    &toml_edit::value(pin.unwrap_or_default()).to_string(),
                );
            }
            files.push(SavedEntry {
                path,
                source,
                kind,
                skill: skill.to_owned(),
                previous: SlotBytes {
                    text: previous,
                    header_offset: Some(0),
                },
                expected: EntryPostState::Updated(next),
                shared_prefix: None,
                previous_file_absent: false,
                preceding: None,
                following: None,
                replaced: None,
                file_before: String::new(),
            });
        }
        Ok(Self { files })
    }

    /// Capture the installer's full lock table, including fields unknown to
    /// this version. The live file may already contain earlier batch writes.
    pub fn publish(&mut self, rt: &Runtime, lock: &Path) -> Result<Vec<Replacement>, CoreError> {
        let fs = rt.ports.fs.as_ref();
        let mut writes = Vec::new();
        for entry in &mut self.files {
            if crate::ports::resolve_config_link(fs, &entry.source)? != entry.path {
                return Err(conflict(&entry.source));
            }
            let text = read_text(fs, &entry.path)?;
            let range = slot(&text, &entry.path, entry.kind, &entry.skill)?;
            if text[range.clone()] != entry.previous.text {
                return Err(conflict(&entry.path));
            }
            if entry.kind == EntryKind::Lock {
                let output = read_text(fs, lock)?;
                let row = slot(&output, lock, entry.kind, &entry.skill)?;
                entry.expected = EntryPostState::Updated(output[row].to_string());
            }
            if let EntryPostState::Updated(next) = &entry.expected {
                if *next != entry.previous.text {
                    writes.push(Replacement::new(&entry.path, &text, range, next));
                }
            }
        }
        self.files
            .retain(|e| writes.iter().any(|w| w.path == e.path));
        Ok(writes)
    }
}

impl SavedEntries {
    pub fn backup_paths(&self) -> Vec<PathBuf> {
        self.files.iter().map(|entry| entry.path.clone()).collect()
    }

    pub fn capture(
        rt: &Runtime,
        scope: &crate::identity::RootScope,
        skill: &str,
    ) -> Result<Self, CoreError> {
        let project = match scope {
            crate::identity::RootScope::Global => None,
            crate::identity::RootScope::Project(project) => Some(project.0.as_path()),
        };
        let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
        let mut files = Vec::new();
        let mut paths = vec![
            (dir.join("agents.toml"), EntryKind::Manifest),
            (dir.join("agents.lock"), EntryKind::Lock),
        ];
        if let Some(project) = project {
            paths.push((project.join(".agents/.gitignore"), EntryKind::Ignore));
        }
        for (source, kind) in paths {
            let path = crate::ports::resolve_config_link(rt.ports.fs.as_ref(), &source)?;
            crate::ports::confine_write_through(&rt.scope, rt.ports.fs.as_ref(), &path)?;
            let text = read_text(rt.ports.fs.as_ref(), &path)?;
            let headers = parse_headers(&text, &path, kind, skill)?;
            let range = owned_range(&headers, text.len(), &path)?;
            if kind == EntryKind::Ignore && range.is_none() {
                continue;
            }
            let range = range.ok_or_else(|| {
                invalid(
                    &path,
                    "Dotagents Remove needs the skill's saved declaration and lock entry.",
                )
            })?;
            let preceding = headers
                .iter()
                .rev()
                .find(|header| header.start < range.start)
                .map(|header| header.key.clone());
            let following = headers
                .iter()
                .find(|header| header.start >= range.end)
                .map(|header| header.key.clone());
            files.push(SavedEntry {
                path,
                source,
                kind,
                skill: skill.into(),
                previous: SlotBytes {
                    text: text[range.clone()].to_string(),
                    header_offset: headers
                        .iter()
                        .find(|header| header.owned)
                        .map(|header| header.raw_start - range.start),
                },
                shared_prefix: None,
                previous_file_absent: false,
                expected: EntryPostState::Unrecorded,
                preceding,
                following,
                replaced: None,
                file_before: text,
            });
        }
        Ok(Self { files })
    }
    pub fn capture_after(&mut self, fs: &dyn ScopeFs) -> Result<(), CoreError> {
        for entry in &mut self.files {
            let text = read_text(fs, &entry.path)?;
            let headers = parse_headers(&text, &entry.path, entry.kind, &entry.skill)?;
            let range = owned_range(&headers, text.len(), &entry.path)?;
            let expected = if let Some(range) = range {
                SlotBytes {
                    text: text[range.clone()].to_string(),
                    header_offset: headers
                        .iter()
                        .find(|header| header.owned)
                        .map(|header| header.raw_start - range.start),
                }
            } else {
                let prefix_len = entry.previous.header_offset.unwrap_or(0);
                let prefix = &entry.previous.text[..prefix_len];
                let retained = if prefix.is_empty() {
                    None
                } else {
                    let mut matches = text.match_indices(prefix);
                    matches
                        .next()
                        .filter(|_| matches.next().is_none())
                        .map(|(position, _)| position + prefix.len())
                };
                let gap = if let Some(position) = retained {
                    entry.shared_prefix = Some(prefix.to_string());
                    entry.previous.text.drain(..prefix_len);
                    entry.previous.header_offset = Some(0);
                    text[position..]
                        .chars()
                        .take_while(|ch| ch.is_whitespace())
                        .collect()
                } else {
                    String::new()
                };
                SlotBytes {
                    text: gap,
                    header_offset: None,
                }
            };
            entry.expected = EntryPostState::Recorded(expected);
            entry.replaced = Some(ReplacedPart::between(&entry.file_before, &text));
        }
        Ok(())
    }
}

/// A project's `.gitignore` before `npx skills sync` runs.
pub(crate) struct IgnoreBeforeSync {
    path: PathBuf,
    text: Option<String>,
}

impl IgnoreBeforeSync {
    pub fn read(fs: &dyn ScopeFs, project: &Path) -> Self {
        let path = project.join(EntryKind::SkillsCliIgnore.relative());
        let text = Self::text(fs, &path);
        Self { path, text }
    }

    /// The CLI leaves anything but a regular file alone.
    fn text(fs: &dyn ScopeFs, path: &Path) -> Option<String> {
        fs.symlink_metadata(path)
            .is_ok_and(|facts| facts.kind == crate::ports::FileKind::File)
            .then(|| read_text(fs, path).ok())
            .flatten()
    }

    /// The lines that the CLI added for `skill`, for Undo to take out again.
    pub fn added_for(&self, fs: &dyn ScopeFs, skill: &str) -> Option<SavedEntries> {
        let after = Self::text(fs, &self.path)?;
        let before = self.text.as_deref().unwrap_or_default();
        let known = skills_cli_ignore::lines(before);
        let lines: Vec<_> = skills_cli_ignore::lines(&after)
            .into_iter()
            .filter(|line| line.rsplit('/').next() == Some(skill) && !known.contains(line))
            .collect();
        (!lines.is_empty()).then(|| SavedEntries {
            files: vec![SavedEntry {
                path: self.path.clone(),
                source: self.path.clone(),
                kind: EntryKind::SkillsCliIgnore,
                skill: skill.to_owned(),
                previous: SlotBytes {
                    text: String::new(),
                    header_offset: None,
                },
                shared_prefix: None,
                previous_file_absent: self.text.is_none(),
                expected: EntryPostState::AddedIgnoreLines {
                    lines,
                    remove: true,
                },
                preceding: None,
                following: None,
                replaced: None,
                file_before: String::new(),
            }],
        })
    }
}

/// The block that the skills CLI keeps in a project's `.gitignore`. The CLI has no command
/// that takes one skill's lines out, so this writes the block as its `updateManagedBlock` does.
mod skills_cli_ignore {
    const START: &str = "# skills:start";
    const END: &str = "# skills:end";

    fn block(text: &[&str]) -> Option<(usize, usize)> {
        let start = text.iter().position(|line| line.trim() == START)?;
        let end = text[start..].iter().position(|line| line.trim() == END)?;
        Some((start, start + end))
    }

    pub fn lines(text: &str) -> Vec<String> {
        let text: Vec<_> = text.lines().collect();
        block(&text).map_or_else(Vec::new, |(start, end)| {
            text[start + 1..end]
                .iter()
                .map(|line| line.trim().to_owned())
                .collect()
        })
    }

    /// `text` with `lines` taken out of the block or put into it. `None` when nothing changes.
    pub fn change_lines(text: &str, lines: &[String], remove: bool) -> Option<String> {
        let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let all: Vec<_> = text.lines().collect();
        let found = block(&all);
        if found.is_none() && all.iter().any(|line| line.trim() == START) {
            return None;
        }
        let old = self::lines(text);
        let mut kept: Vec<_> = old.clone();
        if remove {
            kept.retain(|line| !lines.contains(line));
        } else {
            kept.extend(lines.iter().filter(|line| !old.contains(line)).cloned());
            kept.sort();
        }
        if kept == old {
            return None;
        }
        let (start, rest) = found.map_or((all.len(), all.len()), |(start, end)| (start, end + 1));
        let mut before = all[..start].to_vec();
        let mut after = all[rest..].to_vec();
        let blank = |line: Option<&&str>| line.is_none_or(|line| line.trim().is_empty());
        let mut new = Vec::new();
        if kept.is_empty() {
            if after.iter().all(|line| line.trim().is_empty()) {
                after.clear();
                while !before.is_empty() && blank(before.last()) {
                    before.pop();
                }
            } else if blank(before.last()) && blank(after.first()) {
                after.remove(0);
            }
        } else {
            if found.is_none() {
                while !before.is_empty() && blank(before.last()) {
                    before.pop();
                }
                if !before.is_empty() {
                    before.push("");
                }
            }
            new.push(START);
            new.extend(kept.iter().map(String::as_str));
            new.push(END);
        }
        let result = [before, new, after].concat();
        Some(result.iter().flat_map(|line| [*line, eol]).collect())
    }
}

/// The files whose saved Dotagents entries `inverse` puts back. Only the entry counts in
/// such a file (see `saved_entries_changed`): a change elsewhere in it is not a change since.
pub(crate) fn saved_entry_paths(inverse: &serde_json::Value) -> Vec<PathBuf> {
    let saved = inverse.get("dotagents_saved_entries").cloned();
    saved
        .and_then(|saved| serde_json::from_value::<SavedEntries>(saved).ok())
        .map_or_else(Vec::new, |saved| {
            saved.files.into_iter().map(|entry| entry.path).collect()
        })
}

/// This is the policy boundary for native saved-entry Undo. It makes no process calls.
pub(crate) fn prepare_saved_entry_restore(
    rt: &Runtime,
    target: &crate::events::EventRecord,
    force: bool,
) -> Result<PreparedEntries, CoreError> {
    let inverse = target.inverse.as_ref().unwrap_or(&serde_json::Value::Null);
    if target.kind == crate::events::EventKind::Remove.as_str()
        && target
            .payload
            .get("owner_kind")
            .and_then(serde_json::Value::as_str)
            == Some("dotagents")
        && inverse.get("dotagents_saved_entries").is_none()
    {
        return Err(CoreError::new(ErrorCode::Unsupported, "This older Dotagents Remove did not save its declaration and lock entry. Undo cannot restore the exact prior state."));
    }
    prepare(rt.ports.fs.as_ref(), &rt.scope, inverse, force)
}

/// The refusal when a saved Dotagents entry of `inverse` no longer sits where the change left
/// it. Undo refuses over it even when forced.
pub(crate) fn saved_entries_changed(
    fs: &dyn ScopeFs,
    scope: &crate::scope::NormalizedScope,
    inverse: &serde_json::Value,
) -> Result<Option<CoreError>, CoreError> {
    match prepare(fs, scope, inverse, false) {
        Ok(_) => Ok(None),
        Err(error) if error.code == ErrorCode::DriftConflict => Ok(Some(error)),
        Err(error) => Err(error),
    }
}

fn prepare(
    fs: &dyn ScopeFs,
    scope: &crate::scope::NormalizedScope,
    inverse: &serde_json::Value,
    force: bool,
) -> Result<PreparedEntries, CoreError> {
    let Some(saved) = inverse.get("dotagents_saved_entries") else {
        return Ok(PreparedEntries {
            files: Vec::new(),
            inverse: serde_json::Value::Null,
            replacements: Vec::new(),
        });
    };
    let mut saved: SavedEntries = serde_json::from_value(saved.clone())
        .map_err(|error| invalid(Path::new("agents.toml"), error.to_string()))?;
    let mut files = Vec::new();
    let mut replacements = Vec::new();
    for entry in &mut saved.files {
        let resolved = crate::ports::resolve_config_link(fs, &entry.source)
            .map_err(|_| conflict(&entry.source))?;
        if resolved != entry.path {
            return Err(conflict(&entry.source));
        }
        crate::ports::confine_write_through(scope, fs, &entry.path)?;
        let current_absent = match fs.symlink_metadata(&entry.path) {
            Ok(facts) if facts.kind == crate::ports::FileKind::File => false,
            Ok(_) => return Err(conflict(&entry.path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => return Err(CoreError::io(&entry.path, error)),
        };
        let text = read_text(fs, &entry.path)?;
        if let EntryPostState::Updated(expected) = &mut entry.expected {
            let range = slot(&text, &entry.path, entry.kind, &entry.skill)?;
            let now = &text[range.clone()];
            // Publication can stop between the exchange and either ledger write.
            if now == entry.previous.text {
                expected.clone_from(&entry.previous.text);
                continue;
            }
            if now != expected && !force {
                return Err(CoreError::restore_conflict(
                    "This dotagents entry changed since the update. Use force to restore it.",
                )
                .at(&entry.path));
            }
            let write = Replacement::new(&entry.path, &text, range, &entry.previous.text);
            files.push((entry.path.clone(), Some(write.bytes.clone())));
            replacements.push(write);
            *expected = std::mem::replace(&mut entry.previous.text, now.to_string());
            continue;
        }
        if let EntryPostState::AddedIgnoreLines { lines, remove } = &mut entry.expected {
            let Some(merged) = skills_cli_ignore::change_lines(&text, lines, *remove) else {
                continue;
            };
            let write = Replacement::whole_file(
                &entry.path,
                &text,
                &merged,
                current_absent,
                entry.previous_file_absent,
            );
            files.push((entry.path.clone(), write.desired()));
            replacements.push(write);
            *remove = !*remove;
            continue;
        }
        let headers = parse_headers(&text, &entry.path, entry.kind, &entry.skill)?;
        let range = owned_range(&headers, text.len(), &entry.path)?;
        if let EntryPostState::Added {
            header,
            row,
            remove,
        } = &mut entry.expected
        {
            // A crash may leave the folder published but only some rows
            // written. Never take another skill or a later edit back with it.
            let merged = if *remove {
                let Some(range) = range else {
                    continue;
                };
                let start = headers
                    .iter()
                    .find(|h| h.owned)
                    .ok_or_else(|| conflict(&entry.path))?
                    .raw_start;
                if text[start..range.end].trim_end() != row.trim_end() {
                    return Err(conflict(&entry.path));
                }
                let mut merged = text.clone();
                let len = if text[start..].starts_with(row.as_str()) {
                    row.len()
                } else {
                    row.trim_end().len()
                };
                merged.replace_range(start..start + len, "");
                if merged == *header && entry.previous_file_absent {
                    merged.clear();
                } else if header == "\n" && start == merged.len() && merged.ends_with('\n') {
                    merged.pop();
                }
                merged
            } else {
                if range.is_some() {
                    return Err(conflict(&entry.path));
                }
                let mut merged = text.clone();
                if current_absent {
                    merged.push_str(header);
                }
                if !merged.is_empty() && !merged.ends_with('\n') {
                    merged.push('\n');
                }
                merged.push_str(row);
                merged
            };
            parse_headers(&merged, &entry.path, entry.kind, &entry.skill)?;
            let write = Replacement::whole_file(
                &entry.path,
                &text,
                &merged,
                current_absent,
                entry.previous_file_absent,
            );
            files.push((entry.path.clone(), write.desired()));
            replacements.push(write);
            *remove = !*remove;
            continue;
        }
        let EntryPostState::Recorded(expected) = &entry.expected else {
            return Err(CoreError::new(ErrorCode::Incomplete, "Dotagents Remove did not record its final ledger state. Undo cannot safely restore the saved entries.").at(&entry.path));
        };
        let anchor = |key: &str| -> Result<usize, CoreError> {
            let mut matches = headers.iter().filter(|header| header.key == key);
            let first = matches.next().ok_or_else(|| conflict(&entry.path))?;
            if matches.next().is_some() {
                return Err(conflict(&entry.path));
            }
            Ok(first.start)
        };
        let preceding = entry.preceding.as_deref().map(anchor).transpose()?;
        let following = entry.following.as_deref().map(anchor).transpose()?;
        if preceding
            .zip(following)
            .is_some_and(|(before, after)| before >= after)
        {
            return Err(conflict(&entry.path));
        }
        let start = match (range.as_ref(), expected.header_offset) {
            (Some(_), Some(offset)) => headers
                .iter()
                .find(|header| header.owned)
                .and_then(|header| header.raw_start.checked_sub(offset))
                .ok_or_else(|| conflict(&entry.path))?,
            (None, None) => {
                if let Some(prefix) = &entry.shared_prefix {
                    let mut matches = text.match_indices(prefix);
                    let (position, _) = matches.next().ok_or_else(|| conflict(&entry.path))?;
                    if matches.next().is_some() {
                        return Err(conflict(&entry.path));
                    }
                    position + prefix.len()
                } else {
                    following.unwrap_or_else(|| {
                        if preceding.is_some() {
                            text.len()
                        } else {
                            headers
                                .iter()
                                .find(|header| header.key != "[\"skills\"]")
                                .map_or(text.len(), |header| header.start)
                        }
                    })
                }
            }
            _ => return Err(conflict(&entry.path)),
        };
        let end = start
            .checked_add(expected.text.len())
            .ok_or_else(|| conflict(&entry.path))?;
        if text.get(start..end) != Some(expected.text.as_str())
            || range.as_ref().is_some_and(|owned| owned.end > end)
            || preceding.is_some_and(|position| position >= start)
            || following.is_some_and(|position| position < end)
        {
            return Err(conflict(&entry.path));
        }
        let exact = entry.replaced.take().and_then(|part| part.put_back(&text));
        let merged = if let Some((restored, reverse)) = exact {
            entry.replaced = Some(reverse);
            restored
        } else {
            let mut merged = text.clone();
            let replacement = &entry.previous.text;
            if !replacement.is_empty() && start > 0 && !merged[..start].ends_with('\n') {
                return Err(conflict(&entry.path));
            }
            merged.replace_range(start..end, replacement);
            merged
        };
        parse_headers(&merged, &entry.path, entry.kind, &entry.skill)?;
        let desired = if merged.is_empty() && entry.previous_file_absent {
            None
        } else {
            Some(merged.into_bytes())
        };
        files.push((entry.path.clone(), desired));
        entry.previous_file_absent = current_absent;
        let previous = std::mem::replace(&mut entry.previous, expected.clone());
        entry.expected = EntryPostState::Recorded(previous);
    }
    Ok(PreparedEntries {
        files,
        replacements,
        inverse: serde_json::to_value(saved)
            .map_err(|error| invalid(Path::new("agents.toml"), error.to_string()))?,
    })
}

/// Snapshot the live files before starting dotagents. Only the selected
/// declaration is input to Add. Keep trust and source resolution settings.
#[derive(PartialEq)]
pub(crate) struct AddPlan {
    files: Vec<AddFile>,
    pub config: toml::Table,
}

#[derive(PartialEq)]
struct AddFile {
    source: PathBuf,
    path: PathBuf,
    kind: EntryKind,
    before: Option<String>,
}

impl EntryKind {
    fn relative(self) -> &'static str {
        match self {
            Self::Manifest => "agents.toml",
            Self::Lock => "agents.lock",
            Self::Ignore => ".agents/.gitignore",
            Self::SkillsCliIgnore => ".gitignore",
        }
    }
}

impl AddPlan {
    pub fn paths(self) -> Vec<PathBuf> {
        self.files.into_iter().map(|file| file.path).collect()
    }

    pub fn read(rt: &Runtime, dir: &Path, project: bool, skill: &str) -> Result<Self, CoreError> {
        let fs = rt.ports.fs.as_ref();
        let mut files = Vec::new();
        let mut config = toml::Table::new();
        for kind in [EntryKind::Manifest, EntryKind::Lock, EntryKind::Ignore] {
            if !project && kind == EntryKind::Ignore {
                continue;
            }
            let source = dir.join(kind.relative());
            let path = crate::ports::resolve_config_link(fs, &source)?;
            crate::ops_install::confine_planned(rt, fs, &path)?;
            let text = match fs.symlink_metadata(&path) {
                Ok(facts) if facts.kind == crate::ports::FileKind::File => {
                    Some(read_text(fs, &path)?)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                _ => return Err(conflict(&path)),
            };
            let value = text.as_deref().unwrap_or_default();
            parse_headers(value, &path, kind, skill)?;
            if kind == EntryKind::Manifest {
                config = toml::from_str(value).map_err(|e| invalid(&path, e.to_string()))?;
                crate::ops_update::dotagents::strip_unrelated(&mut config);
                config.entry("version").or_insert(1.into());
                if let Some(rows) = config.get_mut("skills") {
                    rows.as_array_mut()
                        .ok_or_else(|| conflict(&path))?
                        .retain(|row| row.get("name").and_then(toml::Value::as_str) == Some(skill));
                    if rows.as_array().is_some_and(Vec::is_empty) {
                        config.remove("skills");
                    }
                }
            }
            files.push(AddFile {
                source,
                path,
                kind,
                before: text,
            });
        }
        Ok(Self { files, config })
    }

    pub fn publish(
        &self,
        rt: &Runtime,
        dir: &Path,
        skill: &str,
    ) -> Result<(SavedEntries, Vec<Replacement>), CoreError> {
        let fs = rt.ports.fs.as_ref();
        let mut files = Vec::new();
        let mut writes = Vec::new();
        for AddFile {
            source,
            path,
            kind,
            before,
        } in &self.files
        {
            let output = dir.join(kind.relative());
            let generated = read_text(fs, &output)?;
            let headers = parse_headers(&generated, &output, *kind, skill)?;
            let Some(range) = owned_range(&headers, generated.len(), &output)? else {
                if *kind == EntryKind::Ignore {
                    continue;
                }
                return Err(invalid(
                    &output,
                    format!("dotagents did not record {skill}"),
                ));
            };
            let text = before.as_deref().unwrap_or_default();
            let live = parse_headers(text, path, *kind, skill)?;
            let (previous, expected, mut write) = if owned_range(&live, text.len(), path)?.is_some()
            {
                // Reinstall of a missing folder. The installer checked the
                // existing declaration. Only the resolved revision can move.
                if *kind != EntryKind::Lock {
                    continue;
                }
                let old = slot(text, path, *kind, skill)?;
                let row = &generated[slot(&generated, &output, *kind, skill)?];
                if text[old.clone()] == *row {
                    continue;
                }
                (
                    text[old.clone()].to_owned(),
                    EntryPostState::Updated(row.to_owned()),
                    Replacement::new(path, text, old, row),
                )
            } else {
                let header = if before.is_none() && *kind != EntryKind::Ignore {
                    generated[..headers.first().map_or(0, |h| h.start)].to_owned()
                } else if !text.is_empty() && !text.ends_with('\n') {
                    "\n".into()
                } else {
                    String::new()
                };
                let row = format!("{}\n", generated[range].trim_end());
                let addition = format!("{header}{row}");
                let write = Replacement::new(path, text, text.len()..text.len(), &addition);
                let merged = format!("{text}{addition}");
                parse_headers(&merged, path, *kind, skill)?;
                (
                    String::new(),
                    EntryPostState::Added {
                        header,
                        row,
                        remove: true,
                    },
                    write,
                )
            };
            if before.is_none() {
                write.before = crate::fsops::ReadStamp::Absent;
            }
            writes.push(write);
            files.push(SavedEntry {
                path: path.clone(),
                source: source.clone(),
                kind: *kind,
                skill: skill.into(),
                previous: SlotBytes {
                    text: previous,
                    header_offset: None,
                },
                shared_prefix: None,
                previous_file_absent: before.is_none(),
                expected,
                preceding: None,
                following: None,
                replaced: None,
                file_before: String::new(),
            });
        }
        Ok((SavedEntries { files }, writes))
    }
}
