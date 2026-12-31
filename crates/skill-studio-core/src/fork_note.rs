//! `.skill-upstream.json`: where a fork came from, kept in the skill's own
//! folder so it travels with the text, for example through a dotfiles repo.
//!
//! The row in `skill-studio.json` describes this machine: its paths and the
//! upstream copy it saved. The note describes the text beside it, so the note
//! wins where both name an upstream version. Merge the two only to read; a
//! saved merge would claim that this machine's upstream copy is newer than it is.
use std::collections::BTreeMap;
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

/// A note can be shared publicly. Keep URL logins, query strings and
/// account-relative Git paths out of it.
pub(crate) fn private_address(source: &str) -> bool {
    source.contains(['?', '#', '~'])
        || source.split_once("://").is_some_and(|(_, rest)| {
            let authority = rest.split('/').next().unwrap_or_default();
            authority.contains('@') && !authority.starts_with("git@")
        })
}

/// The note to write for `record`. `None` when a source holds a password or
/// token, because the skill folder can end up in a public repo.
pub(crate) fn note_file(record: &ForkRecord) -> Result<Option<StageFile>, CoreError> {
    if private_address(&record.repo) || private_address(&record.origin_source) {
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

/// Every fork as the user has it: this machine's rows, with the notes in the
/// global skills folder merged in. A skill without a row that an installer
/// still lists is no fork: its publisher shipped the note. `global_lock` is
/// the skills CLI's global lock file, wherever the CLI keeps it.
pub fn forks_with_notes(
    fs: &dyn ScopeFs,
    home: &Path,
    global_lock: &Path,
    rows: &BTreeMap<String, ForkRecord>,
) -> BTreeMap<String, ForkRecord> {
    let agents = home.join(".agents");
    let skills = agents.join("skills");
    let mut forks = rows.clone();
    let mut arrived = BTreeMap::new();
    for entry in fs.read_dir(&skills).unwrap_or_default() {
        if entry.kind != FileKind::Dir {
            continue;
        }
        let Some(note) = read_note(fs, &skills.join(&entry.name)) else {
            continue;
        };
        match forks.remove(&entry.name) {
            Some(row) => forks.extend(with_note(Some(row), Some(note)).map(|f| (entry.name, f))),
            None => drop(arrived.insert(entry.name, note)),
        }
    }
    if arrived.is_empty() {
        return forks;
    }
    let dotagents = crate::dotagents_ledger::read_dotagents_ledger(fs, &agents);
    let lock = crate::lock_file::read_lock_file(fs, global_lock);
    if let (Ok(dotagents), Ok(lock)) = (dotagents, lock) {
        arrived.retain(|name, _| {
            !lock.skills.contains_key(name) && !dotagents.iter().any(|row| &row.name == name)
        });
        forks.extend(arrived);
    }
    forks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(repo: &str) -> ForkRecord {
        serde_json::from_value(serde_json::json!({
            "forked_at": "2026-01-01T00:00:00Z", "origin_tool": "skills-sh",
            "origin_source": repo, "repo": repo, "path": "skills/foo",
            "declared_ref": null, "base_commit": "a".repeat(40),
        }))
        .unwrap()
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
