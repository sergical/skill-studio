// ============================================================================
// Skills Module - Test Support
// Fixture helpers shared across the skills module's inline test suites and
// (unlike the rest of this module) the separate `tests/core_scan_parity.rs`
// integration test crate: that crate links `skill_studio_lib` compiled
// without `--cfg test`, so anything it needs (this module, and
// `skill_refresh::build_snapshot`/`BuildPaths`) must be a plain `pub` item,
// not one gated behind `#[cfg(test)]`.
// ============================================================================

use std::path::Path;

/// A writable fixture whose skill roots, journal and locks all live under `home`.
#[cfg(test)]
pub(super) fn fixture_runtime(home: &Path) -> skill_studio_core::Runtime {
    let scope = skill_studio_core::RuntimeScope::fixture(home);
    let ports = skill_studio_host::default_ports_with_history(
        home.join("leases"),
        std::sync::Arc::new(skill_studio_core::harness::HarnessCatalog::builtin()),
        scope.history_root.join("events.sqlite3"),
    );
    skill_studio_core::Runtime::new(&scope, ports).unwrap()
}

// Only `fixture_snapshot_owning` below uses these; gated the same way it is
// (see the module doc) so a non-test build of this always-`pub` module
// doesn't warn about them as unused.
#[cfg(test)]
use std::collections::BTreeMap;

#[cfg(test)]
use chrono::Utc;

#[cfg(test)]
use super::frontmatter::InvocationPolicy;
#[cfg(test)]
use super::skill_dto::{Deployment, InstalledSkill};
#[cfg(test)]
use super::{SkillSnapshot, SourceKind};

/// Writes a minimal spec-valid `SKILL.md` at `dir/SKILL.md`, named `name`.
#[cfg(test)]
pub(crate) fn write_skill(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: test\n---\nBody."),
    )
    .unwrap();
}

/// A minimal `SkillSnapshot` owning one deployment at `dep_dir`, for tests of
/// a guard that checks a path against the current snapshot
/// (`skill_refresh::snapshot_owns_path` and its callers) without a running
/// Tauri app. Mirrors `skill_refresh`'s own private `fixture_snapshot` test
/// helper; kept here (rather than shared with it) because that one is
/// `#[cfg(test)]`-private to its own module and this crate has no
/// `pub(crate)` re-export path into another module's `mod tests`.
#[cfg(test)]
pub(crate) fn fixture_snapshot_owning(dep_dir: &Path) -> SkillSnapshot {
    use skill_studio_core::skill_uses::InvocationHeatmap;

    SkillSnapshot {
        revision: 0,
        skills_revision: 0,
        skills: vec![InstalledSkill {
            name: "foo".to_string(),
            source: "manual".to_string(),
            source_type: "manual".to_string(),
            source_url: None,
            skill_path: None,
            installed_at: Utc::now().to_rfc3339(),
            updated_at: None,
            has_update: false,
            update_owner_ids: Vec::new(),
            update_owners: Vec::new(),
            update_commit: None,
            update_commit_at: None,
            source_kind: SourceKind::Manual,
            exceptions: Vec::new(),
            deployments: vec![Deployment {
                agent: "Claude Code".to_string(),
                scope: "project".to_string(),
                path: dep_dir.to_string_lossy().to_string(),
                is_symlink: false,
                plugin: None,
                ..Default::default()
            }],
            has_spec: false,
            description: None,
            spec_violations: Vec::new(),
            skill_md_tokens: 0,
            description_tokens: 0,
            folder_bytes: 0,
            file_count: 0,
            content_hash: String::new(),
            content_hashes: Vec::new(),
            modified_at: None,
            frontmatter_fields: BTreeMap::new(),
            folder_truncated: false,
            fork: None,
            parked: false,
            parked_at: None,
            invocation: InvocationPolicy::Both,
            health: Default::default(),
        }],
        projects: Vec::new(),
        invocations: Vec::new(),
        agents_with_history: None,
        history_status: Default::default(),
        heatmap: InvocationHeatmap::default(),
        scanned_at: Utc::now().to_rfc3339(),
        update_check: Default::default(),
        opencode_config_kind: None,
        scan_partial: false,
        scan_observations: Vec::new(),
        unread_roots: Vec::new(),
        blocked_folders: Vec::new(),
    }
}

/// Serializes and confines every test that reads or writes `OpenCode`
/// config through `skill_studio_host::opencode_config_dir`/
/// `skill_refresh::opencode_config_root`. Those resolvers check the
/// process-global `XDG_CONFIG_HOME`/`OPENCODE_CONFIG_DIR`/
/// `SKILL_STUDIO_FIXTURE` env vars - unset on a developer machine, but
/// GitHub's `ubuntu-latest` runners export a real `XDG_CONFIG_HOME`
/// (`/home/runner/.config`), so without this guard every OpenCode-touching
/// test read and wrote that one real shared directory instead of its own
/// fixture `home`, racing every other such test running in parallel (and,
/// for `SKILL_STUDIO_FIXTURE`, could leak a fixture run into a developer's
/// real `~/.config/opencode`). Held for the guarded test's whole body
/// (RAII, so a panic mid-test still restores the previous values, unlike
/// the hand-rolled save/restore this replaced) and serialized on a shared
/// lock, mirroring the host crate's `opencode_db::xdg_env_lock`.
pub struct OpencodeHomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_xdg_config_home: Option<std::ffi::OsString>,
    prev_opencode_config_dir: Option<std::ffi::OsString>,
    prev_skill_studio_fixture: Option<std::ffi::OsString>,
}

/// The lock `OpencodeHomeGuard` holds, shared with any other test that
/// touches `SKILL_STUDIO_FIXTURE` directly (without going through the
/// guard) so the two never race: `SKILL_STUDIO_FIXTURE` picks
/// `core_scan_installed_skills`'s fixture-vs-live branch, and a test
/// asserting on the live branch's `CODEX_HOME` handling must not have
/// another parallel test flip it to fixture mid-scan.
pub fn opencode_env_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// Sets `XDG_CONFIG_HOME` to `<home>/.config` and clears
/// `OPENCODE_CONFIG_DIR`, without touching the lock or saving the previous
/// values. Split out of `OpencodeHomeGuard::new` so a test can re-pin the
/// env to `home` after deliberately overwriting it while still holding the
/// guard's lock, instead of racing another guarded test between the
/// overwrite and the guard's own pin.
pub fn pin_opencode_env(home: &Path) {
    // SAFETY: every caller holds `OpencodeHomeGuard`'s lock, which
    // serializes every test that touches these vars.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::remove_var("OPENCODE_CONFIG_DIR");
    }
}

impl OpencodeHomeGuard {
    /// Pins `XDG_CONFIG_HOME`/`OPENCODE_CONFIG_DIR` to `home` (see
    /// [`pin_opencode_env`]) and sets `SKILL_STUDIO_FIXTURE=1`, so every
    /// `OpenCode` config resolver in the desktop app - fixture-aware or
    /// not - agrees on `home/.config/opencode`.
    pub fn new(home: &Path) -> Self {
        let lock = opencode_env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev_xdg_config_home = std::env::var_os("XDG_CONFIG_HOME");
        let prev_opencode_config_dir = std::env::var_os("OPENCODE_CONFIG_DIR");
        let prev_skill_studio_fixture = std::env::var_os("SKILL_STUDIO_FIXTURE");
        pin_opencode_env(home);
        // SAFETY: `lock` above serializes every test that touches this var.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("SKILL_STUDIO_FIXTURE", "1");
        }
        Self {
            _lock: lock,
            prev_xdg_config_home,
            prev_opencode_config_dir,
            prev_skill_studio_fixture,
        }
    }
}

impl Drop for OpencodeHomeGuard {
    fn drop(&mut self) {
        // SAFETY: `self._lock` is still held for the whole body of `drop`,
        // serializing every test that touches these vars.
        #[allow(unsafe_code)]
        unsafe {
            match self.prev_xdg_config_home.take() {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
            match self.prev_opencode_config_dir.take() {
                Some(v) => std::env::set_var("OPENCODE_CONFIG_DIR", v),
                None => std::env::remove_var("OPENCODE_CONFIG_DIR"),
            }
            match self.prev_skill_studio_fixture.take() {
                Some(v) => std::env::set_var("SKILL_STUDIO_FIXTURE", v),
                None => std::env::remove_var("SKILL_STUDIO_FIXTURE"),
            }
        }
    }
}

/// Prepends `dir` to `PATH` for the guarded test's whole body (RAII, so a
/// panic mid-test still restores it), holding the same shared
/// [`opencode_env_lock`] every other process-wide env mutation in this
/// crate's tests serializes on - `PATH` and the `OpenCode` env vars are
/// disjoint, but a shared lock is simpler than a second one and process
/// env mutation is inherently crate-wide regardless of which vars a test
/// touches.
pub struct PathGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_path: Option<std::ffi::OsString>,
}

impl PathGuard {
    /// Prepends `dir` to the current `PATH`.
    pub fn new(dir: &Path) -> Self {
        let lock = opencode_env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev_path = std::env::var_os("PATH");
        let new_path = match &prev_path {
            Some(p) => {
                let mut joined = std::ffi::OsString::from(dir);
                joined.push(":");
                joined.push(p);
                joined
            }
            None => dir.as_os_str().to_owned(),
        };
        // SAFETY: `lock` above serializes every test that touches `PATH`.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("PATH", new_path);
        }
        Self {
            _lock: lock,
            prev_path,
        }
    }
}

impl Drop for PathGuard {
    fn drop(&mut self) {
        // SAFETY: `self._lock` is still held for the whole body of `drop`.
        #[allow(unsafe_code)]
        unsafe {
            match self.prev_path.take() {
                Some(v) => std::env::set_var("PATH", v),
                None => std::env::remove_var("PATH"),
            }
        }
    }
}

/// Pins `HOME` to `dir` for the guarded test's whole body (RAII), holding
/// the same shared [`opencode_env_lock`] as `PathGuard` - a test that
/// resolves `dirs::home_dir()` (e.g. `build_update_request`'s Dotagents
/// branch) needs `HOME` pinned to its tempdir, and a shared lock is simpler
/// than a second one.
pub struct HomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_home: Option<std::ffi::OsString>,
}

impl HomeGuard {
    pub fn new(dir: &Path) -> Self {
        let lock = opencode_env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev_home = std::env::var_os("HOME");
        // SAFETY: `lock` above serializes every test that touches `HOME`.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("HOME", dir);
        }
        Self {
            _lock: lock,
            prev_home,
        }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        // SAFETY: `self._lock` is still held for the whole body of `drop`.
        #[allow(unsafe_code)]
        unsafe {
            match self.prev_home.take() {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }
}

/// Pins `CODEX_HOME` to `codex_home` and unsets `SKILL_STUDIO_FIXTURE` for
/// the guarded test's whole body (RAII, so a panic mid-test still restores
/// both), so `core_scan_installed_skills` takes its live branch and reads
/// Codex from `codex_home`. Holds the shared [`opencode_env_lock`], like
/// every other env guard here.
pub struct LiveCodexHomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_codex_home: Option<std::ffi::OsString>,
    prev_skill_studio_fixture: Option<std::ffi::OsString>,
}

impl LiveCodexHomeGuard {
    pub fn new(codex_home: &Path) -> Self {
        let lock = opencode_env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev_codex_home = std::env::var_os("CODEX_HOME");
        let prev_skill_studio_fixture = std::env::var_os("SKILL_STUDIO_FIXTURE");
        // SAFETY: `lock` above serializes every test that touches these vars.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("CODEX_HOME", codex_home);
            std::env::remove_var("SKILL_STUDIO_FIXTURE");
        }
        Self {
            _lock: lock,
            prev_codex_home,
            prev_skill_studio_fixture,
        }
    }
}

impl Drop for LiveCodexHomeGuard {
    fn drop(&mut self) {
        // SAFETY: `self._lock` is still held for the whole body of `drop`.
        #[allow(unsafe_code)]
        unsafe {
            match self.prev_codex_home.take() {
                Some(v) => std::env::set_var("CODEX_HOME", v),
                None => std::env::remove_var("CODEX_HOME"),
            }
            match self.prev_skill_studio_fixture.take() {
                Some(v) => std::env::set_var("SKILL_STUDIO_FIXTURE", v),
                None => std::env::remove_var("SKILL_STUDIO_FIXTURE"),
            }
        }
    }
}

/// Writes an executable at `path` that runs the shell `body`, without
/// writing a new executable file: `path` is a hard link to one runner script
/// made once per test process, and `body` sits beside it as `<path>.body`
/// for the runner to source. On macOS hosts that scan new executables,
/// running a freshly written script can stall for 10 s to minutes, which
/// trips process timeouts in unrelated tests; a new link to an
/// already-run file does not. Falls back to a plain script if the link
/// fails (a temp dir on another filesystem).
#[cfg(all(test, unix))]
pub fn write_fake_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    static RUNNER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let runner = RUNNER.get_or_init(|| {
        let runner = tempfile::tempdir().unwrap().keep().join("runner");
        std::fs::write(&runner, "#!/bin/sh\n. \"$0.body\"\n").unwrap();
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Pay the first-run stall here, outside any test's process deadline.
        let mut warm_body = runner.as_os_str().to_owned();
        warm_body.push(".body");
        std::fs::write(warm_body, ":\n").unwrap();
        assert!(std::process::Command::new(&runner)
            .status()
            .unwrap()
            .success());
        runner
    });
    if std::fs::hard_link(runner, path).is_ok() {
        let mut body_path = path.as_os_str().to_owned();
        body_path.push(".body");
        std::fs::write(body_path, body).unwrap();
    } else {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Removes `link` and records the row an older desktop wrote for "Repair
/// this location > Remove": kind `repair_remove_link` with a
/// `recreate_symlink` inverse. Activity and Undo must keep handling these
/// rows; the core writes new ones (`ops_materialize::repair_link`).
pub fn record_legacy_link_removal(
    store: &super::event_store::EventStore,
    link: &Path,
    skill: &str,
    harness: &str,
) -> Result<String, String> {
    use super::event_store::{allocate_id, fingerprint_path, EventDraft, EventStatus};
    let target = std::fs::read_link(link).map_err(|e| e.to_string())?;
    let id = allocate_id();
    store.record(
        &id,
        &EventDraft {
            kind: "repair_remove_link".to_string(),
            skill: skill.to_string(),
            harness: Some(harness.to_string()),
            scope: None,
            project_path: None,
            payload: serde_json::json!({ "link": link }),
            inverse: Some(serde_json::json!({
                "op": "recreate_symlink",
                "link": link,
                "target": target,
                "pre_fingerprint": fingerprint_path(link),
                "post_fingerprint": null,
            })),
            backup_dir: None,
            restorable: true,
        },
    )?;
    std::fs::remove_file(link).map_err(|e| e.to_string())?;
    store.patch_inverse_post_fingerprint(&id, &fingerprint_path(link))?;
    store.finish(&id, EventStatus::Done)?;
    Ok(id)
}

/// Converts the whole-folder link at `root` and turns `skill` off in it the
/// way the desktop did before the core owned these writes, leaving the same
/// rows and converted-folder records. Returns the conversion and turn-off
/// row ids.
pub fn record_legacy_conversion_and_turn_off(
    store: &super::event_store::EventStore,
    root: &Path,
    skill: &str,
    harness: &str,
) -> Result<(String, String), String> {
    use super::event_store::{allocate_id, fingerprint_path, EventDraft, EventStatus};
    let conversion = record_legacy_conversion(store, root, harness)?;
    let link = root.join(skill);
    let id = allocate_id();
    store.record(
        &id,
        &EventDraft {
            kind: "unlink_harness".to_string(),
            skill: skill.to_string(),
            harness: Some(harness.to_string()),
            scope: None,
            project_path: None,
            payload: serde_json::json!({ "root": root }),
            inverse: Some(serde_json::json!({
                "op": "recreate_symlink",
                "link": link,
                "target": std::fs::read_link(&link).map_err(|e| e.to_string())?,
                "pre_fingerprint": fingerprint_path(&link),
                "post_fingerprint": null,
            })),
            backup_dir: None,
            restorable: true,
        },
    )?;
    std::fs::remove_file(&link).map_err(|e| e.to_string())?;
    store.patch_inverse_post_fingerprint(&id, &fingerprint_path(&link))?;
    store.finish(&id, EventStatus::Done)?;
    store.set_materialized_disabled(root, skill, true)?;
    Ok((conversion, id))
}

/// Converts the whole-folder link at `root` into one relative link per
/// shared skill the way the desktop did: the same `explode_shared_dir` row
/// and converted-folder record. Returns the row id.
fn record_legacy_conversion(
    store: &super::event_store::EventStore,
    root: &Path,
    harness: &str,
) -> Result<String, String> {
    use super::event_store::{allocate_id, fingerprint_path, EventDraft, EventStatus};
    let error = |e: std::io::Error| e.to_string();
    let literal = std::fs::read_link(root).map_err(error)?;
    let shared_root = std::fs::canonicalize(root).map_err(error)?;
    let pre = fingerprint_path(root);
    let id = allocate_id();
    let staging = root.with_file_name(format!(".skill-studio-materialize-{id}"));
    std::fs::create_dir(&staging).map_err(error)?;
    for entry in std::fs::read_dir(&shared_root).map_err(error)? {
        let name = entry.map_err(error)?.file_name();
        if shared_root.join(&name).is_dir() {
            // Relative to the folder, the way `npx skills` writes links.
            let folder = std::fs::canonicalize(root.parent().ok_or("no parent")?)
                .map_err(error)?
                .join(root.file_name().ok_or("no name")?);
            let to = shared_root.join(&name);
            let shared = folder
                .components()
                .zip(to.components())
                .take_while(|(a, b)| a == b)
                .count();
            let mut target = std::path::PathBuf::new();
            for _ in shared..folder.components().count() {
                target.push("..");
            }
            target.extend(to.components().skip(shared));
            std::os::unix::fs::symlink(target, staging.join(&name)).map_err(error)?;
        }
    }
    let staged = fingerprint_path(&staging);
    store.record(
        &id,
        &EventDraft {
            kind: "explode_shared_dir".to_string(),
            skill: String::new(),
            harness: Some(harness.to_string()),
            scope: None,
            project_path: None,
            payload: serde_json::json!({
                "root": root,
                "shared_root": shared_root,
                "staging": staging,
                "literal_root_target": literal,
                "staged_fingerprint": staged,
            }),
            inverse: Some(serde_json::json!({
                "op": "recreate_symlink",
                "link": root,
                "target": literal,
                "pre_fingerprint": pre,
                "post_fingerprint": null,
            })),
            backup_dir: None,
            restorable: true,
        },
    )?;
    std::fs::remove_file(root).map_err(error)?;
    std::fs::rename(&staging, root).map_err(error)?;
    store.patch_inverse_post_fingerprint(&id, &fingerprint_path(root))?;
    store.register_materialized_root(root, harness, &shared_root, &id)?;
    store.finish(&id, EventStatus::Done)?;
    Ok(id)
}

/// Makes the link at `link` an independent copy the way the desktop did
/// before the core owned this write: the copy folder, its ownership entry in
/// `skill-studio.json`, and a done `make_independent_copy` row with the same
/// payload and inverse. Returns the row id.
pub fn record_legacy_independent_copy(
    store: &super::event_store::EventStore,
    home: &Path,
    link: &Path,
    skill: &str,
    harness: &str,
    slot: &str,
) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;

    use super::event_store::{allocate_id, fingerprint_path, EventDraft, EventStatus};
    let error = |e: std::io::Error| e.to_string();
    let parent = link.parent().ok_or("The link has no folder")?;
    let literal = std::fs::read_link(link).map_err(error)?;
    let source = std::fs::canonicalize(link).map_err(error)?;
    let pre = fingerprint_path(link);
    let id = allocate_id();
    let copy_id = super::skill_deployment::deployment_id(
        skill,
        "global",
        super::skill_deployment::SkillDestination::PerHarness,
        slot,
        None,
        link,
    );
    std::fs::remove_file(link).map_err(error)?;
    super::skill_fs::copy_dir_all(&source, link)?;
    let staged = fingerprint_path(link);
    let record = serde_json::json!({
        "deployment_id": copy_id,
        "name": skill,
        "path": link,
        "scope": "global",
        "destination": "per_harness",
        "slot": slot,
        "project_path": null,
        "content_hash": super::core_content_hash::live_skill_content_hash(link)?,
        "disabled": false,
    });
    let registry_path = home.join(".agents/skill-studio.json");
    let mut registry: serde_json::Value = std::fs::read(&registry_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({ "version": 3 }));
    registry["copies"][&copy_id] = record.clone();
    std::fs::write(&registry_path, registry.to_string()).map_err(error)?;
    let root_facts = std::fs::symlink_metadata(parent).map_err(error)?;
    store.record(
        &id,
        &EventDraft {
            kind: "make_independent_copy".to_string(),
            skill: skill.to_string(),
            harness: Some(harness.to_string()),
            scope: Some("global".to_string()),
            project_path: None,
            payload: serde_json::json!({
                "deployment_path": link,
                "copy_deployment_id": copy_id,
                "source": source,
                "expected_root": parent,
                "staging": parent.join(format!(".skill-studio-independent-{id}")),
                "saved_link": parent.join(format!(".skill-studio-linked-{id}")),
                "convert_whole_root": false,
                "materialize_event_id": null,
                "expected_real_root": std::fs::canonicalize(parent).map_err(error)?,
                "root_device": root_facts.dev(),
                "root_inode": root_facts.ino(),
                "original_link_target": literal,
                "staged_fingerprint": staged,
                "copy_record": record,
            }),
            inverse: Some(serde_json::json!({
                "op": "recreate_symlink",
                "link": link,
                "target": literal,
                "pre_fingerprint": pre,
                "post_fingerprint": staged,
            })),
            backup_dir: None,
            restorable: true,
        },
    )?;
    store.finish(&id, EventStatus::Done)?;
    Ok(id)
}
