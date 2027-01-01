//! Edits to the three numeric skill listing settings exposed by the desktop.
use std::path::{Path, PathBuf};

use serde_json::{Number, Value};

use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventStatus};
use crate::fsops::{FsOpsError, ReadStamp, Root};
use crate::identity::{sha256_hex, AgentId, EventId, Fingerprint, PlanId, SkillName};
use crate::listing_visibility::{chezmoi_source, listing_setting_file};
use crate::ports::{FileKind, Journal, MutationSession, OpContext, PlanStatus, PlanStep, Runtime};

/// `~/.claude.json` holds every project's settings too, so it can be megabytes.
const CONFIG_LIMIT: u64 = 8 * 1024 * 1024;

fn invalid(message: &str) -> CoreError {
    CoreError::new(ErrorCode::InvalidRequest, message)
}

fn stale() -> CoreError {
    CoreError::new(
        ErrorCode::StaleProposal,
        "Configuration changed. Reload from disk before saving.",
    )
}

pub(crate) fn file_contents(rt: &Runtime, file: &Path) -> Result<Option<Vec<u8>>, CoreError> {
    match rt.ports.fs.read_capped(file, CONFIG_LIMIT) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CoreError::io(file, error)),
    }
}

fn revision(file: &Path, bytes: Option<&[u8]>) -> String {
    format!(
        "{}:{}",
        sha256_hex(file.as_os_str().as_encoded_bytes()),
        bytes.map_or_else(|| "absent".into(), sha256_hex)
    )
}

pub(crate) fn client(key: &str) -> Result<AgentId, CoreError> {
    let client = if key == "skills.max_context_tokens" {
        AgentId::CODEX
    } else {
        AgentId::CLAUDE_CODE
    };
    AgentId::parse(client)
}

pub(crate) fn editable_path(rt: &Runtime, file: &Path) -> Option<()> {
    let root = rt.scope.root_holding(file)?;
    // Project-wide config belongs to the project. Open it in the editor, where
    // the shared change is visible. Personal and project-local config can be saved here.
    if rt.scope.projects.iter().any(|p| {
        [".claude/settings.json", ".codex/config.toml"]
            .iter()
            .any(|path| p.lexical.join(path) == file || p.canonical.join(path) == file)
    }) {
        return None;
    }
    for path in file.ancestors().take_while(|path| *path != root) {
        match rt.ports.fs.symlink_metadata(path) {
            Ok(f) if f.kind == FileKind::Symlink || f.mode.is_some_and(|m| m & 0o222 == 0) => {
                return None
            }
            Ok(f) if path == file && f.kind != FileKind::File => return None,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(())
}

pub(crate) fn editable_revision(rt: &Runtime, file: &Path) -> Option<String> {
    editable_path(rt, file)?;
    let bytes = file_contents(rt, file).ok()?;
    Some(revision(file, bytes.as_deref()))
}

fn edit_contents(
    key: &str,
    raw: Option<&str>,
    original: Option<&[u8]>,
) -> Result<Vec<u8>, CoreError> {
    if key == "skills.max_context_tokens" {
        let text = std::str::from_utf8(original.unwrap_or_default())
            .map_err(|_| invalid("Invalid configuration encoding"))?;
        let mut doc = text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| invalid("Invalid TOML configuration"))?;
        let tokens = raw
            .map(|v| {
                v.parse::<i64>()
                    .ok()
                    .filter(|n| (1..=10_000).contains(n))
                    .ok_or_else(|| invalid("Enter a whole number from 1 to 10,000 tokens."))
            })
            .transpose()?;
        if !doc.contains_key("skills") && tokens.is_some() {
            doc["skills"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        if let Some(item) = doc.get_mut("skills") {
            let table = item
                .as_table_like_mut()
                .ok_or_else(|| invalid("The skills configuration must be a table."))?;
            if let Some(n) = tokens {
                let mut value = toml_edit::Value::from(n);
                if let Some(previous) = table
                    .get("max_context_tokens")
                    .and_then(toml_edit::Item::as_value)
                {
                    *value.decor_mut() = previous.decor().clone();
                }
                table.insert("max_context_tokens", toml_edit::Item::Value(value));
            } else {
                table.remove("max_context_tokens");
            }
        }
        return Ok(doc.to_string().into_bytes());
    }
    let mut document: Value = serde_json::from_slice(original.unwrap_or(b"{}"))
        .map_err(|_| invalid("Invalid JSON configuration"))?;
    let object = document
        .as_object_mut()
        .ok_or_else(|| invalid("Settings must be a JSON object."))?;
    if let Some(v) = raw {
        let number = match key {
            "skillListingBudgetFraction" => v
                .parse::<f64>()
                .ok()
                .filter(|n| *n > 0.0 && *n <= 1.0)
                .and_then(Number::from_f64),
            "skillListingMaxDescChars" => {
                v.parse::<u64>().ok().filter(|n| *n > 0).map(Number::from)
            }
            _ => None,
        }
        .ok_or_else(|| invalid("Enter a valid value for this setting."))?;
        object.insert(key.into(), Value::Number(number));
    } else {
        object.remove(key);
    }
    let mut bytes = serde_json::to_vec_pretty(&document)
        .map_err(|_| invalid("Could not encode configuration"))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Resolve the target again and compare the revision shown in the UI before replacing it.
pub fn save(
    rt: &Runtime,
    ctx: &OpContext,
    project: Option<PathBuf>,
    key: &str,
    value: Option<&str>,
    expected: &str,
) -> Result<Option<EventId>, CoreError> {
    let mut session = MutationSession::begin(rt, ctx)?;
    let file = listing_setting_file(rt, project, key)?;
    if chezmoi_source(rt, &file).is_some() {
        return Err(invalid(
            "This setting is managed by chezmoi. Open its source to edit it.",
        ));
    }
    if editable_path(rt, &file).is_none() {
        return Err(stale());
    }
    let old = file_contents(rt, &file)?;
    if revision(&file, old.as_deref()) != expected {
        return Err(stale());
    }
    let next = edit_contents(key, value, old.as_deref())?;
    if old.as_deref() == Some(next.as_slice()) || (old.is_none() && value.is_none()) {
        return Ok(None);
    }
    let id = write_undoable(
        rt,
        &mut session,
        &file,
        old.as_deref(),
        &next,
        EventDraft {
            kind: EventKind::ListingSettingChange,
            skill: SkillName(key.to_owned()),
            harness: Some(client(key)?),
            scope: None,
            project_path: None,
            payload: serde_json::json!({ "setting": key }),
            inverse: None,
            backup_dir: None,
        },
    )?;
    session.finish(rt, ctx);
    Ok(Some(id))
}

/// Backs up `file`, records `draft` with the backup as its undo, and writes
/// `next` over `old`.
pub(crate) fn write_undoable(
    rt: &Runtime,
    session: &mut MutationSession,
    file: &Path,
    old: Option<&[u8]>,
    next: &[u8],
    mut draft: EventDraft,
) -> Result<EventId, CoreError> {
    let id = rt.ports.ids.next_event_id();
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &[file.to_path_buf()])?;
    let before = manifest
        .entries
        .first()
        .and_then(|entry| entry.fingerprint.as_ref());
    draft.inverse = Some(crate::events::restore_backup_inverse(file, before, None));
    draft.backup_dir = Some(manifest.backup_dir);
    session.store.record(&session.guard, &id, &draft)?;
    write(rt, session, &id, file, old, next)?;
    Ok(id)
}

fn journal(rt: &Runtime) -> crate::journal::FsJournal {
    crate::journal::FsJournal::new(
        crate::ops_install::journal_root(&rt.scope.home.lexical),
        rt.ports.fs.clone(),
    )
}

/// What [`write`] replaced, from the journal it kept.
pub(crate) struct Replaced {
    /// `None` when there was no file.
    pub(crate) before: Option<Vec<u8>>,
    pub(crate) written: Fingerprint,
}

/// What the change `id` replaced; `None` when the journal does not hold it
/// any more.
pub(crate) fn replaced(rt: &Runtime, id: &EventId, file: &Path) -> Option<Replaced> {
    let journal = journal(rt);
    let id = PlanId(id.0.clone());
    let plan = journal.plan(&id).ok()?;
    if plan.id != id || plan.status != PlanStatus::Done || plan.label != "agent_settings" {
        return None;
    }
    plan.steps.into_iter().find_map(|step| match step {
        PlanStep::WriteFile {
            path,
            backup,
            written: Some(written),
            previous_link: None,
            ..
        } if path == file && backup.as_ref().is_none_or(|b| b.original == file) => Some(Replaced {
            before: match backup {
                Some(entry) => Some(journal.read_backup(&id, &entry.relative).ok()?),
                None => None,
            },
            written,
        }),
        _ => None,
    })
}

/// The allowed folder that holds `file`, and the place of `file` in it.
fn within_scope<'a>(rt: &'a Runtime, file: &'a Path) -> Result<(Root<'a>, &'a Path), CoreError> {
    let outside = || invalid("Configuration outside scope");
    let allowed = file
        .parent()
        .and_then(|parent| rt.scope.root_holding(parent))
        .ok_or_else(outside)?;
    let root =
        Root::open(rt.ports.fs.as_ref(), allowed.into()).map_err(|e| invalid(&e.to_string()))?;
    let relative = file.strip_prefix(allowed).map_err(|_| outside())?;
    Ok((root, relative))
}

/// Removes `file`, which held `old`, and finishes the change `id` that the
/// caller recorded. Refuses when the file changed since it was read.
pub(crate) fn remove(
    rt: &Runtime,
    session: &mut MutationSession,
    id: &EventId,
    file: &Path,
    old: &[u8],
) -> Result<(), CoreError> {
    remove_file(rt, id, file, old)?;
    session
        .store
        .finish(&session.guard, id, EventStatus::Done, None)
}

fn remove_file(rt: &Runtime, id: &EventId, file: &Path, old: &[u8]) -> Result<(), CoreError> {
    let (root, relative) = within_scope(rt, file)?;
    let aside = file.with_extension(format!("{}.tmp", id.0));
    crate::fsops::remove_backed_up_file(
        &root,
        relative,
        &aside,
        Some(&crate::events::regular_file_fingerprint(old)),
        |_| Ok(()),
    )
    .map_err(|err| match err {
        FsOpsError::StaleRead { .. } => stale(),
        _ => CoreError::new(ErrorCode::Io, err.to_string()),
    })?;
    root.writer()
        .fsops_remove_file(&aside)
        .map_err(|err| CoreError::io(&aside, err))
}

fn stamp(old: Option<&[u8]>) -> ReadStamp {
    match old {
        None => ReadStamp::Absent,
        Some(bytes) => {
            use sha2::{Digest, Sha256};
            ReadStamp::Present(Sha256::digest(bytes).into())
        }
    }
}

/// Undo has already backed up the current file and owns the history row.
/// Check those same bytes again before publishing the replacement.
pub(crate) fn restore(
    rt: &Runtime,
    id: &EventId,
    file: &Path,
    expected: Option<&str>,
    next: Option<&[u8]>,
) -> Result<(), CoreError> {
    if editable_path(rt, file).is_none() || chezmoi_source(rt, file).is_some() {
        return Err(stale());
    }
    let old = file_contents(rt, file)?;
    let current = old.as_deref().map(crate::events::regular_file_fingerprint);
    if current.as_ref().map(Fingerprint::bare_hex) != expected {
        return Err(stale());
    }
    if old.as_deref() == next {
        return Ok(());
    }
    let Some(bytes) = next else {
        return remove_file(rt, id, file, old.as_deref().ok_or_else(stale)?);
    };
    let (root, relative) = within_scope(rt, file)?;
    crate::fsops::write_file_unjournaled_with_create_mode(
        &root,
        relative,
        bytes,
        &stamp(old.as_deref()),
        0o600,
    )
    .map_err(|err| match err {
        FsOpsError::StaleRead { .. } => stale(),
        _ => CoreError::new(ErrorCode::Io, err.to_string()),
    })
}

/// Writes `next` over `file`, which held `old`, and finishes the change `id`
/// that the caller recorded. Refuses when the file changed since it was read.
pub(crate) fn write(
    rt: &Runtime,
    session: &mut MutationSession,
    id: &EventId,
    file: &Path,
    old: Option<&[u8]>,
    next: &[u8],
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let (root, relative) = within_scope(rt, file)?;
    root.create_dirs(relative.parent().unwrap_or(Path::new("")))
        .map_err(|e| invalid(&e.to_string()))?;
    let stamp = stamp(old);
    crate::ops_install::ensure_journal_root(rt, &session.guard, fs)?;
    let journal = journal(rt);
    let plan = crate::journal::PlanWriter::begin(
        &journal,
        &session.guard,
        PlanId(id.0.clone()),
        rt.ports.clock.now(),
        "agent_settings",
        root.path().to_path_buf(),
        Vec::new(),
    )?;
    crate::fsops::write_file_with_create_mode(&root, &plan, relative, next, &stamp, 0o600)
        .map_err(|err| match err {
            FsOpsError::StaleRead { .. } => stale(),
            _ => CoreError::new(ErrorCode::Io, err.to_string()),
        })?;
    plan.finish(PlanStatus::Done)?;
    session.store.finish(
        &session.guard,
        id,
        EventStatus::Done,
        crate::events::fingerprint_path(fs, file)?,
    )?;
    Ok(())
}
