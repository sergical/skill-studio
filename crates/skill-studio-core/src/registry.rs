//! The lease-guarded write path for a JSON document an adapter stores
//! directly under a scope home - on the desktop, `~/.agents/skill-studio.json`
//! (see `skill_fork_registry.rs`).
//!
//! All writers persist the same registry document. Desktop commands edit a
//! typed view and keep fields from other versions. The shared writer takes
//! the exclusive home lease, checks the version and publishes a complete file.
//! [`RegistryDocument::write_version`] is distinct from any schema-format version field a document also carries
//! (the desktop's `ForkRegistry.version`, for example, marks a schema
//! migration and is set explicitly by the code that performs it) - this one
//! is checked under the lease. A stale snapshot fails with
//! [`ErrorCode::StaleProposal`]. A successful write advances the stored
//! counter and the caller's counter by one.

use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{CoreError, ErrorCode};
use crate::ports::{
    acquire_exclusive, confine, ExclusiveGuard, LeaseProvider, ScopeFs, ScopedPath,
};
use crate::scope::{
    HistoryBinding, NormalizedScope, ProjectSelection, RuntimeScope, ScopeKind,
    DEFAULT_READ_TIMEOUT_MS, DEFAULT_WRITE_TIMEOUT_MS,
};

/// A JSON document stored directly under a scope home, written only through
/// [`write_registry_document`].
///
/// Invariant: `write_version` is set only by [`write_registry_document`];
/// a caller that sets it by hand loses the "did another writer race past me"
/// signal the field exists for.
pub trait RegistryDocument: Serialize + DeserializeOwned {
    /// The write counter as last read from disk (0 for a document that has
    /// never gone through a lease-guarded write, including one written
    /// before this field existed).
    fn write_version(&self) -> u64;
    /// Sets the write counter. Called only by [`write_registry_document`].
    fn set_write_version(&mut self, version: u64);
}

/// Builds the narrowest [`NormalizedScope`] that covers `home` and nothing
/// else - a registry write never touches a project, so it needs no
/// discovery port, just a home that exists. `pub(crate)` so other
/// home-only, lease-guarded JSON writers (e.g. [`crate::opencode_config`])
/// can share it instead of re-deriving the same scope.
pub(crate) fn home_only_scope(home: &Path, fs: &dyn ScopeFs) -> Result<NormalizedScope, CoreError> {
    let raw = RuntimeScope {
        kind: ScopeKind::Live,
        home_root: home.to_path_buf(),
        projects: ProjectSelection::Explicit { paths: Vec::new() },
        // Unused by this write path (no history store is opened here); a
        // registry write needs only the home root for its lease key.
        history_root: home.to_path_buf(),
        history_binding: HistoryBinding::Default,
        cache_root: None,
        data_root: None,
        opencode_config_root: None,
        opencode_databases: None,
        codex_home: None,
        agent_home_roots: Default::default(),
        read_timeout_ms: DEFAULT_READ_TIMEOUT_MS,
        write_timeout_ms: DEFAULT_WRITE_TIMEOUT_MS,
        scan_budget_ms: None,
    };
    NormalizedScope::normalize(&raw, fs)
}

/// Takes the exclusive lease over `home` and rejects a stale write version.
/// Writes `document` as pretty JSON to `path` under `home`, creating the
/// parent directory if needed. A successful write advances the document's
/// counter by one. An error leaves its input counter unchanged.
pub fn write_registry_document<T: RegistryDocument>(
    leases: &dyn LeaseProvider,
    fs: &dyn ScopeFs,
    home: &Path,
    path: &Path,
    document: &mut T,
) -> Result<(), CoreError> {
    let scope = home_only_scope(home, fs)?;
    let guard = acquire_exclusive(leases, &scope)?;
    write_registry_document_locked(&guard, fs, home, path, document)
}

/// Same write path as [`write_registry_document`], for a caller that already
/// holds the exclusive lease over `home` - a command that took a `WriteLease`
/// before calling several lease-guarded helpers, for instance. Writes under
/// the held lease instead of taking a second, conflicting one; advisory
/// locks don't nest within one process, so a second `acquire` on the same
/// root would report the caller's own lease as busy.
pub fn write_registry_document_locked<T: RegistryDocument>(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    home: &Path,
    path: &Path,
    document: &mut T,
) -> Result<(), CoreError> {
    let (scoped, bytes) = registry_snapshot(guard, fs, home, path)?;
    let current_version = match bytes.as_deref() {
        Some(bytes) => serde_json::from_slice::<T>(bytes)
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidRequest,
                    "registry document is malformed; refusing to overwrite it",
                )
                .at(path)
            })?
            .write_version(),
        None => 0,
    };
    persist_document(guard, fs, &scoped, document, current_version)
}

fn registry_snapshot(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    home: &Path,
    path: &Path,
) -> Result<(ScopedPath, Option<Vec<u8>>), CoreError> {
    let scope = home_only_scope(home, fs)?;
    if let Some(parent) = path.parent() {
        let scoped_parent = confine(&scope, fs, parent)?;
        fs.create_dir_all(guard, &scoped_parent)
            .map_err(|error| CoreError::io(parent, error))?;
    }
    let scoped = confine(&scope, fs, path)?;
    let bytes = match fs.read_capped(path, u64::MAX) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(CoreError::io(path, error)),
    };
    Ok((scoped, bytes))
}

fn persist_document<T: RegistryDocument>(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    scoped: &ScopedPath,
    document: &mut T,
    current_version: u64,
) -> Result<(), CoreError> {
    let path = scoped.as_path();
    let read_version = document.write_version();
    if read_version != current_version {
        return Err(CoreError::new(
            ErrorCode::StaleProposal,
            format!(
                "stale registry write_version {read_version}; current version {current_version}"
            ),
        )
        .at(path));
    }
    let next_version = current_version.checked_add(1).ok_or_else(|| {
        CoreError::new(ErrorCode::InvalidRequest, "registry write_version overflow").at(path)
    })?;
    document.set_write_version(next_version);
    let written = serde_json::to_vec_pretty(&*document)
        .map_err(|error| {
            CoreError::new(
                ErrorCode::Io,
                format!("failed to serialize registry document: {error}"),
            )
            .at(path)
        })
        .and_then(|bytes| {
            fs.write_atomic(guard, scoped, &bytes)
                .map_err(|error| CoreError::io(path, error))
        });
    if written.is_err() {
        document.set_write_version(read_version);
    }
    written
}

/// The Skill Studio registry for a home or project.
pub fn skill_registry_path(root: &Path) -> std::path::PathBuf {
    crate::ownership::skill_studio_json_path(root)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredSkillRegistry {
    #[serde(default)]
    write_version: u64,
    #[serde(flatten)]
    fields: serde_json::Map<String, serde_json::Value>,
}

impl RegistryDocument for StoredSkillRegistry {
    fn write_version(&self) -> u64 {
        self.write_version
    }

    fn set_write_version(&mut self, version: u64) {
        self.write_version = version;
    }
}

/// Reads `<scope_root>/.agents/skill-studio.json` as a JSON object, or an
/// empty one when it is missing - the same "downgrade to nothing recorded"
/// a missing registry gets elsewhere in this crate
/// (`crate::ownership::read_home_registry`). A file that exists but is
/// unreadable or not a JSON object is a different failure: the write-back
/// this seeds would otherwise wipe `added_folders`, `forks`, and the trust
/// list, so that case fails the install before any write instead (R7).
pub fn read_skill_registry(
    fs: &dyn ScopeFs,
    scope_root: &Path,
) -> Result<serde_json::Map<String, serde_json::Value>, CoreError> {
    let path = skill_registry_path(scope_root);
    let bytes = match fs.read_capped(&path, crate::ownership::OWNERSHIP_LEDGER_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::Map::new()),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(map)) => Ok(map),
        Ok(_) => {
            Err(CoreError::new(ErrorCode::Io, "skill-studio.json is not a JSON object").at(&path))
        }
        Err(e) => {
            Err(CoreError::new(ErrorCode::Io, format!("corrupt registry file: {e}")).at(&path))
        }
    }
}

/// Writes a complete registry under its existing lease, preserving the input's
/// version until the caller wins the version check.
pub fn write_skill_registry_locked(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    root: &Path,
    mut fields: Map<String, Value>,
) -> Result<(), CoreError> {
    let write_version = fields
        .shift_remove("write_version")
        .map(|value| {
            value.as_u64().ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidRequest,
                    "skill-studio.json has an invalid write_version",
                )
                .at(skill_registry_path(root))
            })
        })
        .transpose()?
        .unwrap_or_default();
    let mut stored = StoredSkillRegistry {
        write_version,
        fields,
    };
    write_registry_document_locked(guard, fs, root, &skill_registry_path(root), &mut stored)
}

/// Persists a typed view of the registry without losing fields this build
/// cannot decode, including fields nested in another version's records.
pub fn write_skill_registry_view<T: RegistryDocument>(
    leases: &dyn LeaseProvider,
    fs: &dyn ScopeFs,
    home: &Path,
    view: &mut T,
    migrate: fn(&mut Map<String, Value>) -> bool,
) -> Result<(), CoreError> {
    let scope = home_only_scope(home, fs)?;
    let guard = acquire_exclusive(leases, &scope)?;
    write_skill_registry_view_locked(&guard, fs, home, view, migrate)
}

/// The same edit when a mutation already holds the exclusive home lease.
pub fn write_skill_registry_view_locked<T: RegistryDocument>(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    home: &Path,
    view: &mut T,
    migrate: fn(&mut Map<String, Value>) -> bool,
) -> Result<(), CoreError> {
    let path = skill_registry_path(home);
    let invalid = |error: serde_json::Error| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!("cannot read the registry fields: {error}"),
        )
        .at(&path)
    };
    let (scoped, bytes) = registry_snapshot(guard, fs, home, &path)?;
    let bytes = bytes.as_deref().unwrap_or(b"{}");
    // A map alone accepts duplicate keys, which would silently overwrite
    // a malformed registry that the desktop reader refuses.
    let existing: T = serde_json::from_slice(bytes).map_err(invalid)?;
    let mut fields: Map<String, Value> = serde_json::from_slice(bytes).map_err(invalid)?;
    let current_version = existing.write_version();
    let migrated = migrate(&mut fields);
    let before = if migrated {
        serde_json::from_value(Value::Object(fields.clone())).map_err(invalid)?
    } else {
        existing
    };
    let Value::Object(mut after) = serde_json::to_value(&*view).map_err(invalid)? else {
        return Err(
            CoreError::new(ErrorCode::InvalidRequest, "registry must be a JSON object").at(&path),
        );
    };
    preserve_unrecognized(
        fields,
        &serde_json::to_value(before).map_err(invalid)?,
        &mut after,
    );
    after.shift_remove("write_version");
    let mut stored = StoredSkillRegistry {
        write_version: view.write_version(),
        fields: after,
    };
    persist_document(guard, fs, &scoped, &mut stored, current_version)?;
    view.set_write_version(stored.write_version);
    Ok(())
}

// An older view can skip an entire section when all its known fields are empty.
// Keep the stored fields unless the typed edit explicitly removed their record.
fn preserve_unrecognized(raw: Map<String, Value>, before: &Value, after: &mut Map<String, Value>) {
    for (key, original) in raw {
        let previous = before.get(&key);
        match after.get_mut(&key) {
            Some(new) if previous == Some(new) => *new = original,
            Some(Value::Object(new)) => {
                if let Value::Object(fields) = original {
                    preserve_unrecognized(fields, previous.unwrap_or(&Value::Null), new);
                }
            }
            None if previous.is_none() => {
                after.insert(key, original);
            }
            _ => {}
        }
    }
}
