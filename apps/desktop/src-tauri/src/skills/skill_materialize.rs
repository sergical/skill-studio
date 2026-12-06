// ============================================================================
// Skills Module - skill_materialize
// The whole-folder conversion step of Make independent copy. Converting,
// converting and turning off one skill, repairing a link, their Undo and
// their recovery are core ops (`skill_studio_core::ops_materialize`); this
// copy stays only until independent copy itself moves to the core, then it
// goes. It must write the same rows and folders as the core op.
// ============================================================================

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::event_store::{
    fingerprint_path, EventDraft, EventRow, EventStatus, EventStore, InverseOp,
};

struct StagingDirectory(PathBuf);

impl StagingDirectory {
    fn persist(self) {
        std::mem::forget(self);
    }
}

impl Drop for StagingDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Validates that `root` is safe for `materialize_harness_root` to explode:
/// a symlink whose canonical target's last two path components are
/// `.agents/skills`. Shared by the command-level validation and its tests -
/// `explode_shared_dir` itself only checks "is a symlink" since its other
/// caller (`set_shared_harness_skill_enabled`, before Part 2) already knows
/// the root is the shared one.
pub fn validate_materialize_root(root: &Path) -> Result<PathBuf, String> {
    let meta = fs::symlink_metadata(root)
        .map_err(|e| format!("Failed to stat {}: {e}", root.display()))?;
    if !meta.file_type().is_symlink() {
        return Err(format!("{} is not a symlink", root.display()));
    }
    let canonical =
        fs::canonicalize(root).map_err(|e| format!("Failed to resolve {}: {e}", root.display()))?;
    let components: Vec<_> = canonical
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    let ends_in_shared_skills = components.len() >= 2
        && components[components.len() - 2] == ".agents"
        && components[components.len() - 1] == "skills";
    if !ends_in_shared_skills {
        return Err(format!(
            "{} does not resolve into a .agents/skills folder",
            root.display()
        ));
    }
    Ok(canonical)
}

/// Converts `root` (a symlink whose canonical target is the shared skills
/// dir) into a real directory containing one absolute per-skill symlink for
/// every skill directory in the shared root. Registers `root` as a
/// materialized root on success. See the module header for the staging
/// order and the choice of absolute targets.
#[cfg(test)]
pub(crate) fn explode_shared_dir(
    store: &EventStore,
    root: &Path,
    harness: &str,
) -> Result<String, String> {
    explode_shared_dir_with_event_id_and_hook(
        store,
        root,
        harness,
        &super::event_store::allocate_id(),
        &|_| Ok(()),
    )
}

/// Converts a shared root with the child event id reserved by a parent Make
/// operation. The hook exists for crash-boundary tests.
pub(crate) fn explode_shared_dir_with_event_id_and_hook(
    store: &EventStore,
    root: &Path,
    harness: &str,
    id: &str,
    after_phase: &dyn Fn(&str) -> Result<(), String>,
) -> Result<String, String> {
    let meta = fs::symlink_metadata(root)
        .map_err(|e| format!("Failed to stat {}: {e}", root.display()))?;
    if !meta.file_type().is_symlink() {
        return Err(format!("{} is not a symlink", root.display()));
    }
    let literal_target =
        fs::read_link(root).map_err(|e| format!("Failed to read link {}: {e}", root.display()))?;
    let shared_root =
        fs::canonicalize(root).map_err(|e| format!("Failed to resolve {}: {e}", root.display()))?;
    let parent = root
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", root.display()))?;
    let pre_fingerprint = fingerprint_path(root);

    // Phase 1: build the replacement directory complete, at a temp path in
    // the same parent, before anything at `root` is touched.
    let tmp = parent.join(format!(".skill-studio-materialize-{id}"));
    let staging = StagingDirectory(tmp.clone());
    build_exploded_dir(&tmp, &shared_root)?;
    let staged_fingerprint = fingerprint_path(&tmp);

    let inverse = InverseOp::RecreateSymlink {
        link: root.to_path_buf(),
        target: literal_target.clone(),
        pre_fingerprint,
        post_fingerprint: None,
    };
    store.record(
        id,
        &EventDraft {
            kind: "explode_shared_dir".to_string(),
            skill: String::new(),
            harness: Some(harness.to_string()),
            scope: None,
            project_path: None,
            payload: serde_json::json!({
                "root": root,
                "shared_root": shared_root,
                "staging": tmp,
                "literal_root_target": literal_target,
                "staged_fingerprint": staged_fingerprint,
            }),
            inverse: Some(
                serde_json::to_value(&inverse)
                    .map_err(|e| format!("Failed to serialize inverse: {e}"))?,
            ),
            backup_dir: None,
            restorable: true,
        },
    )?;
    if let Err(error) = after_phase("materialize_staged") {
        staging.persist();
        return Err(error);
    }

    let mutate: Result<(), String> = (|| {
        // Re-resolve the symlink right before replacing it, so a change
        // between the caller's validation (and this function's own initial
        // read above) and this mutation can't slip a different target past
        // the check that ran a moment ago.
        let current = fs::canonicalize(root)
            .map_err(|e| format!("Failed to resolve {}: {e}", root.display()))?;
        if current != shared_root {
            return Err(format!(
                "{} changed since it was validated; aborting",
                root.display()
            ));
        }
        fs::remove_file(root).map_err(|e| format!("Failed to remove {}: {e}", root.display()))?;
        after_phase("materialize_root_removed")?;
        rename_directory_without_replace(&tmp, root)?;
        after_phase("materialize_published")
    })();

    match mutate {
        Ok(()) => {
            let post_fp = fingerprint_path(root);
            let finalize = (|| {
                store.patch_inverse_post_fingerprint(id, &post_fp)?;
                store.register_materialized_root(root, harness, &shared_root, id)?;
                store.finish(id, EventStatus::Done)?;
                Ok(id.to_string())
            })();
            match finalize {
                Ok(event_id) => Ok(event_id),
                Err(error) => {
                    let _ = fs::remove_dir_all(root);
                    let _ = create_symlink(&literal_target, root);
                    let _ = store.unregister_materialized_root(root);
                    let _ = store.finish(id, EventStatus::Failed);
                    Err(error)
                }
            }
        }
        Err(e) => {
            if e.starts_with("injected independent-copy crash") {
                staging.persist();
                return Err(e);
            }
            // Rollback: if the temp dir is still there and `root` is gone,
            // the crash/error landed between removing the link and renaming
            // the temp dir into place - put the original link back so the
            // harness isn't left with nothing.
            if tmp.exists() && fs::symlink_metadata(root).is_err() {
                let _ = create_symlink(&literal_target, root);
            }
            let _ = store.finish(id, EventStatus::Failed);
            Err(e)
        }
    }
}

fn path_c_string(path: &Path) -> Result<CString, String> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("Path contains a null byte: {}", path.display()))
}

/// Moves a staged directory into an absent destination in one operation. It
/// never replaces content that appeared after the caller's last check.
fn rename_directory_without_replace(from: &Path, to: &Path) -> Result<(), String> {
    let from_c = path_c_string(from)?;
    let to_c = path_c_string(to)?;
    #[cfg(target_vendor = "apple")]
    let result = {
        // SAFETY: both pointers remain valid for this call and point to
        // null-terminated path bytes.
        #[allow(unsafe_code)]
        unsafe {
            libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL)
        }
    };
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let result = {
        // SAFETY: both pointers remain valid for this call and AT_FDCWD
        // makes each path absolute or cwd-relative.
        #[allow(unsafe_code)]
        unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from_c.as_ptr(),
                libc::AT_FDCWD,
                to_c.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
    };
    #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
    return Err(
        "Publishing a converted folder link without replacement is unsupported on this platform"
            .to_string(),
    );

    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    if result == 0 {
        Ok(())
    } else {
        Err(format!(
            "Failed to publish staged converted folder link at {} without replacing existing content: {}",
            to.display(),
            std::io::Error::last_os_error()
        ))
    }
}

fn materialize_event_path(event: &EventRow, key: &str) -> Result<PathBuf, String> {
    event
        .payload
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| format!("Interrupted conversion has no {key}"))
}

fn finish_recovered_materialized_root(
    store: &EventStore,
    event: &EventRow,
    root: &Path,
    shared_root: &Path,
) -> Result<(), String> {
    let post_fingerprint = fingerprint_path(root);
    store.patch_inverse_post_fingerprint(&event.id, &post_fingerprint)?;
    store.register_materialized_root(
        root,
        event.harness.as_deref().unwrap_or_default(),
        shared_root,
        &event.id,
    )?;
    store.finish(&event.id, EventStatus::Done)
}

/// Recovers the exact materialization child reserved by a Make operation.
/// Unknown root or staging content remains untouched and interrupted.
pub(crate) fn reconcile_connected_materialize_event(
    store: &EventStore,
    event: &EventRow,
) -> Result<(), String> {
    reconcile_connected_materialize_event_with_hook(store, event, &|| Ok(()))
}

pub(crate) fn reconcile_connected_materialize_event_with_hook(
    store: &EventStore,
    event: &EventRow,
    before_publish: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    if event.kind != "explode_shared_dir" || event.status != "interrupted" {
        return Ok(());
    }
    let root = materialize_event_path(event, "root")?;
    let shared_root = materialize_event_path(event, "shared_root")?;
    let staging = materialize_event_path(event, "staging")?;
    let literal_target = materialize_event_path(event, "literal_root_target")?;
    let staged_fingerprint = event
        .payload
        .get("staged_fingerprint")
        .and_then(serde_json::Value::as_str)
        .ok_or("Interrupted conversion has no staged_fingerprint")?;
    let expected_staging = root
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", root.display()))?
        .join(format!(".skill-studio-materialize-{}", event.id));
    if staging != expected_staging {
        return Err(
            "Interrupted conversion has an inconsistent staging path; preserved the filesystem unchanged"
                .to_string(),
        );
    }
    let staging_is_exact = fs::symlink_metadata(&staging)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
        && fingerprint_path(&staging) == staged_fingerprint;
    let staging_is_absent = fs::symlink_metadata(&staging)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);

    match fs::symlink_metadata(&root) {
        Ok(metadata)
            if metadata.file_type().is_symlink()
                && fs::read_link(&root).ok().as_ref() == Some(&literal_target) =>
        {
            if staging_is_exact {
                fs::remove_dir_all(&staging).map_err(|error| {
                    format!(
                        "Failed to remove recovered materialize staging {}: {error}",
                        staging.display()
                    )
                })?;
            } else if !staging_is_absent {
                return Err(
                    "Interrupted conversion found changed staging content; preserved it unchanged"
                        .to_string(),
                );
            }
            store.finish(&event.id, EventStatus::Failed)
        }
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            if !staging_is_absent || fingerprint_path(&root) != staged_fingerprint {
                return Err(
                    "Interrupted conversion found unknown root content; preserved it unchanged"
                        .to_string(),
                );
            }
            finish_recovered_materialized_root(store, event, &root, &shared_root)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if staging_is_exact {
                before_publish()?;
                rename_directory_without_replace(&staging, &root)?;
                finish_recovered_materialized_root(store, event, &root, &shared_root)
            } else if staging_is_absent {
                create_symlink(&literal_target, &root).map_err(|error| {
                    format!(
                        "Failed to recreate materialized root link at {} without replacing existing content: {error}",
                        root.display()
                    )
                })?;
                store.finish(&event.id, EventStatus::Failed)
            } else {
                Err(
                    "Interrupted conversion found changed staging content; preserved it unchanged"
                        .to_string(),
                )
            }
        }
        Ok(_) => Err(
            "Interrupted conversion found unknown root content; preserved it unchanged".to_string(),
        ),
        Err(error) => Err(format!(
            "Failed to identify interrupted conversion root {}: {error}",
            root.display()
        )),
    }
}

/// Populates `tmp` with one symlink per top-level directory in `shared_root`,
/// named after it, each target written relative to `tmp` itself.
fn build_exploded_dir(tmp: &Path, shared_root: &Path) -> Result<(), String> {
    fs::create_dir_all(tmp).map_err(|e| format!("Failed to create {}: {e}", tmp.display()))?;
    for entry in fs::read_dir(shared_root)
        .map_err(|e| format!("Failed to read {}: {e}", shared_root.display()))?
    {
        let entry = entry.map_err(|e| format!("Failed to read dir entry: {e}"))?;
        let is_dir = entry
            .metadata()
            .map(|m| m.is_dir())
            .map_err(|e| format!("Failed to stat {}: {e}", entry.path().display()))?;
        if !is_dir {
            continue;
        }
        let name = entry.file_name();
        let link = tmp.join(&name);
        create_symlink(&relative_link_target(tmp, &shared_root.join(&name)), &link)?;
    }
    Ok(())
}

/// `target` expressed relative to `link_dir`, the directory the symlink will
/// live in. Returns `target` unchanged when the two share no common ancestor
/// or either is relative, since there is then no relative route to write.
fn relative_link_target(link_dir: &Path, target: &Path) -> PathBuf {
    let (Some(from_dir), Some(to_path)) = (resolved_dir(link_dir), resolved_file(target)) else {
        return target.to_path_buf();
    };
    let from: Vec<_> = from_dir.components().collect();
    let to: Vec<_> = to_path.components().collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    // One shared component is the filesystem root alone, which is no
    // relationship at all - a link across two volumes stays absolute.
    if shared < 2 {
        return target.to_path_buf();
    }
    let mut relative = PathBuf::new();
    for _ in shared..from.len() {
        relative.push("..");
    }
    for component in &to[shared..] {
        relative.push(component);
    }
    if relative.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        relative
    }
}

/// `dir` with every symlink in it resolved, so two paths naming one directory
/// through different routes (`/var` and `/private/var` on macOS) compare equal.
fn resolved_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.is_absolute() {
        return None;
    }
    Some(fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()))
}

/// `file` with its parent directory resolved, leaving the final component
/// alone - it names the link's destination and may not exist yet.
fn resolved_file(file: &Path) -> Option<PathBuf> {
    let (parent, name) = (file.parent()?, file.file_name()?);
    Some(resolved_dir(parent)?.join(name))
}

fn create_symlink(target: &Path, link: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
            .map_err(|e| format!("Failed to symlink {}: {e}", link.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link);
        Err("Symlinking is only supported on Unix".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    use super::super::test_support::write_skill;

    fn store(dir: &Path) -> EventStore {
        EventStore::open(&dir.join("app_data")).expect("open store")
    }

    #[test]
    fn validate_materialize_root_refuses_a_real_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".claude/skills");
        fs::create_dir_all(&root).unwrap();

        let err = validate_materialize_root(&root).unwrap_err();
        assert!(err.contains("is not a symlink"), "{err}");
    }

    #[test]
    fn validate_materialize_root_refuses_a_symlink_outside_agents_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        let root = tmp.path().join(".claude/skills");
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        symlink(&target, &root).unwrap();

        let err = validate_materialize_root(&root).unwrap_err();
        assert!(err.contains(".agents/skills"), "{err}");
    }

    #[test]
    fn validate_materialize_root_accepts_a_symlink_into_agents_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let shared = tmp.path().join(".agents/skills");
        fs::create_dir_all(&shared).unwrap();
        let root = tmp.path().join(".claude/skills");
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        symlink(&shared, &root).unwrap();

        let canonical = validate_materialize_root(&root).unwrap();
        assert_eq!(canonical, fs::canonicalize(&shared).unwrap());
    }

    /// `npx skills` v1.5.23 in symlink mode writes each per-skill link as
    /// `../../.agents/skills/<name>`, verified against a real install into a
    /// throwaway HOME. An exploded root has to produce the same shape, or a
    /// moved home directory leaves every link dangling.
    #[test]
    fn exploded_links_are_relative_the_way_the_skills_cli_writes_them() {
        let tmp = tempfile::tempdir().unwrap();
        let store = store(tmp.path());
        let home = tmp.path().join("home");
        write_skill(&home.join(".agents/skills/find-bugs"), "find-bugs");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let root = home.join(".claude/skills");
        symlink(home.join(".agents/skills"), &root).unwrap();

        explode_shared_dir(&store, &root, "claude-code").unwrap();

        assert_eq!(
            fs::read_link(root.join("find-bugs")).unwrap(),
            PathBuf::from("../../.agents/skills/find-bugs")
        );
    }

    #[test]
    fn a_target_on_another_root_keeps_its_absolute_path() {
        let elsewhere = PathBuf::from("/Volumes/other/skills/find-bugs");
        assert_eq!(
            relative_link_target(Path::new("/Users/x/.claude/skills"), &elsewhere),
            elsewhere
        );
    }
}
