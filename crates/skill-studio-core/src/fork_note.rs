//! `.skill-upstream.json`: where a fork came from, kept in the skill's own
//! folder so it travels with the text, for example through a dotfiles repo.
//!
//! The row in `skill-studio.json` describes this machine: its paths and the
//! upstream copy it saved. The note describes the text beside it, so the note
//! wins where both name an upstream version. Merge the two only to read; a
//! saved merge would claim that this machine's upstream copy is newer than it is.
use std::path::{Path, PathBuf};

use crate::error::{CoreError, ErrorCode};
use crate::fsops::StageFile;
use crate::ops_fork::ForkRecord;
use crate::ports::{FileKind, ScopeFs};

pub(crate) const FORK_NOTE: &str = ".skill-upstream.json";
const VERSION: u64 = 1;
const MAX_BYTES: u64 = 64 * 1024;

/// Reads the note in one skill folder. A note that is missing, malformed or
/// from a newer version is no note.
pub(crate) fn read_note(fs: &dyn ScopeFs, skill_dir: &Path) -> Option<ForkRecord> {
    let bytes = fs.read_capped(&skill_dir.join(FORK_NOTE), MAX_BYTES).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if value.get("version")?.as_u64()? != VERSION {
        return None;
    }
    let mut record: ForkRecord = serde_json::from_value(value).ok()?;
    record.deployment_id = String::new();
    record.skill_dir = PathBuf::new();
    record.pulled_at = None;
    Some(record)
}

/// The note to write for `record`. `None` when a source holds a password or
/// token, because the skill folder can end up in a public repo.
pub(crate) fn note_file(record: &ForkRecord) -> Result<Option<StageFile>, CoreError> {
    let has_login = |source: &str| {
        source
            .split_once("://")
            .and_then(|(_, rest)| rest.split('/').next())
            .is_some_and(|host| host.contains('@') && !host.starts_with("git@"))
    };
    if has_login(&record.repo) || has_login(&record.origin_source) {
        return Ok(None);
    }
    let shared = ForkRecord {
        deployment_id: String::new(),
        skill_dir: PathBuf::new(),
        pulled_at: None,
        ..record.clone()
    };
    let json = |e: serde_json::Error| CoreError::new(ErrorCode::Io, e.to_string());
    let mut note = serde_json::Map::from_iter([("version".to_owned(), VERSION.into())]);
    if let serde_json::Value::Object(fields) = serde_json::to_value(shared).map_err(json)? {
        note.extend(fields);
    }
    let mut bytes = serde_json::to_vec_pretty(&note).map_err(json)?;
    bytes.push(b'\n');
    Ok(Some(StageFile {
        relative: FORK_NOTE.into(),
        bytes,
        mode: None,
    }))
}

/// This machine's row with the note's upstream.
pub(crate) fn with_note(row: Option<ForkRecord>, note: Option<ForkRecord>) -> Option<ForkRecord> {
    match (row, note) {
        (Some(row), Some(note)) => Some(ForkRecord {
            deployment_id: row.deployment_id,
            skill_dir: row.skill_dir,
            pulled_at: row.pulled_at,
            ..note
        }),
        (row, note) => row.or(note),
    }
}

/// The notes in the global skills folder, by skill name. A skill without a row
/// that an installer still lists is no fork: its publisher shipped the note.
pub fn read_notes(
    fs: &dyn ScopeFs,
    home: &Path,
    has_row: &dyn Fn(&str) -> bool,
) -> Vec<(String, ForkRecord)> {
    let agents = home.join(".agents");
    let skills = agents.join("skills");
    let Ok(entries) = fs.read_dir(&skills) else {
        return Vec::new();
    };
    let mut notes: Vec<_> = entries
        .into_iter()
        .filter(|entry| entry.kind == FileKind::Dir)
        .filter_map(|entry| {
            let note = read_note(fs, &skills.join(&entry.name))?;
            Some((entry.name, note))
        })
        .collect();
    if notes.iter().all(|(name, _)| has_row(name)) {
        return notes;
    }
    let dotagents = crate::dotagents_ledger::read_dotagents_ledger(fs, &agents);
    let lock = crate::lock_file::read_lock_file(fs, &crate::lock_file::lock_file_path(home));
    let (Ok(dotagents), Ok(lock)) = (dotagents, lock) else {
        notes.retain(|(name, _)| has_row(name));
        return notes;
    };
    notes.retain(|(name, _)| {
        has_row(name)
            || !(lock.skills.contains_key(name) || dotagents.iter().any(|row| &row.name == name))
    });
    notes
}

/// Every fork as the user has it: this machine's rows, with the notes merged in.
pub fn forks_with_notes(
    fs: &dyn ScopeFs,
    home: &Path,
    rows: &std::collections::BTreeMap<String, ForkRecord>,
) -> std::collections::BTreeMap<String, ForkRecord> {
    let mut forks = rows.clone();
    for (name, note) in read_notes(fs, home, &|name| rows.contains_key(name)) {
        let merged = with_note(forks.remove(&name), Some(note));
        forks.extend(merged.map(|record| (name, record)));
    }
    forks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FixtureBuilder;

    fn record(repo: &str) -> ForkRecord {
        serde_json::from_value(serde_json::json!({
            "forked_at": "2026-01-01T00:00:00Z", "origin_tool": "skills-sh",
            "origin_source": repo, "repo": repo, "path": "skills/foo",
            "declared_ref": null, "base_commit": "a".repeat(40),
        }))
        .unwrap()
    }

    /// Someone can install a skill from a repo that publishes its own fork.
    #[test]
    fn a_published_note_does_not_turn_an_installed_skill_into_a_fork() {
        let note = note_file(&record("them/skills")).unwrap().unwrap();
        let notes = |lock: &str| {
            let fs = FixtureBuilder::new()
                .file("/home/.agents/skills/foo/.skill-upstream.json", &note.bytes)
                .file("/home/.agents/.skill-lock.json", lock.as_bytes())
                .build_fs();
            read_notes(&fs, Path::new("/home"), &|_| false).len()
        };
        assert_eq!(notes(r#"{"version":3,"skills":{}}"#), 1);
        let installed = r#"{"version":3,"skills":{"foo":{"source":"me/skills","sourceType":"github",
            "sourceUrl":"https://github.com/me/skills","skillPath":"foo/SKILL.md",
            "skillFolderHash":"h","installedAt":"t","updatedAt":"t"}}}"#;
        assert_eq!(notes(installed), 0);
    }

    #[test]
    fn a_source_with_a_login_in_its_address_is_not_written_to_the_skill_folder() {
        let written = |repo: &str| note_file(&record(repo)).unwrap().is_some();
        assert!(!written("https://me:token@git.example.com/skills.git"));
        assert!(!written("https://token@github.com/me/skills.git"));
        assert!(written("ssh://git@github.com/me/skills.git"));
        assert!(written("git@github.com:me/skills.git"));
        assert!(written("me/skills"));
    }
}
