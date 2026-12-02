//! Ask the installed skills CLI to resolve a project's dependency declarations.
//! Its lock in a disposable project gives us the exact names, pins and hashes for preview.
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::pack_action::PackActionReport;
use skill_studio_core::pack_restore::{self, LockedSkill, PackRestoreRequest};
use skill_studio_core::ports::{OpContext, Runtime};

struct ScratchProject(PathBuf);
impl Drop for ScratchProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MANIFEST_LIMIT: u64 = 1024 * 1024;

fn scoped_existing(rt: &Runtime, path: &Path) -> Result<Option<PathBuf>, CoreError> {
    match rt.ports.fs.canonicalize(path) {
        Ok(resolved) if rt.scope.contains(&resolved) => Ok(Some(resolved)),
        Ok(_) => Err(CoreError::new(
            ErrorCode::InvalidScope,
            "The dependency path points outside this scope",
        )
        .at(path)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(CoreError::io(path, e)),
    }
}

fn read_package(
    rt: &Runtime,
    file: &Path,
) -> Result<Option<(Vec<u8>, serde_json::Value)>, CoreError> {
    let Some(resolved) = scoped_existing(rt, file)? else {
        return Ok(None);
    };
    let bytes = rt
        .ports
        .fs
        .read_capped(&resolved, MANIFEST_LIMIT)
        .map_err(|e| CoreError::io(file, e))?;
    let manifest = serde_json::from_slice(&bytes).map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!("Cannot read package.json: {e}"),
        )
        .at(file)
    })?;
    Ok(Some((bytes, manifest)))
}

type LockEntries = BTreeMap<String, LockedSkill>;

/// The owner treats an open selection as installed once a matching locked skill
/// exists in the project. Named selections can be restored directly from their pins.
fn declarations_locked(
    rt: &Runtime,
    project: &Path,
    package: &str,
    manifest: &serde_json::Value,
    lock: &LockEntries,
) -> bool {
    let Some(field) = manifest.get("skills") else {
        return true;
    };
    let Some(entries) = field.as_array() else {
        return false;
    };
    entries.iter().all(|spec| {
        let Some(source) = spec.as_str().or_else(|| spec["source"].as_str()) else {
            return false;
        };
        if source.starts_with("npm:") {
            return false;
        }
        let (source, embedded_pin) = source
            .split_once('#')
            .map_or((source, None), |(s, r)| (s, Some(r)));
        let explicit_pin = spec.get("ref").and_then(serde_json::Value::as_str);
        if embedded_pin.is_some() && explicit_pin.is_some() {
            return false;
        }
        let matches = |entry: &LockedSkill| {
            entry.is_declared_by(package, source, explicit_pin.or(embedded_pin))
        };
        if let Some(names) = spec.get("skills") {
            let Some(names) = names.as_array() else {
                return false;
            };
            if !names.is_empty() {
                return names.iter().all(|name| {
                    name.as_str()
                        .and_then(|name| lock.get(name))
                        .is_some_and(matches)
                });
            }
        }
        lock.iter().any(|(name, entry)| {
            matches(entry)
                && skill_studio_core::frontmatter::is_valid_skill_name(name)
                && rt
                    .ports
                    .fs
                    .canonicalize(&project.join(".agents/skills").join(name))
                    .is_ok_and(|path| rt.scope.contains(&path))
        })
    })
}

fn bundled_files_locked(
    rt: &Runtime,
    dir: &Path,
    name: &str,
    version: Option<&str>,
    lock: &LockEntries,
) -> Result<bool, CoreError> {
    let covered = |file: &str| lock.values().any(|e| e.is_bundled(name, version, file));
    if scoped_existing(rt, &dir.join("SKILL.md"))?.is_some() {
        return Ok(covered("SKILL.md"));
    }
    for layout in ["skills", "dist/skills"] {
        let Some(root) = scoped_existing(rt, &dir.join(layout))? else {
            continue;
        };
        for child in rt
            .ports
            .fs
            .read_dir(&root)
            .map_err(|e| CoreError::io(&root, e))?
        {
            let relative = format!("{layout}/{}/SKILL.md", child.name);
            if scoped_existing(rt, &dir.join(&relative))?.is_some() && !covered(&relative) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn dependency_entries(
    rt: &Runtime,
    ctx: &OpContext,
    project: &Path,
    lock: &LockEntries,
) -> Result<BTreeMap<String, LockedSkill>, CoreError> {
    let Some((bytes, package)) = read_package(rt, &project.join("package.json"))? else {
        return Ok(BTreeMap::new());
    };
    let dependencies = [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ]
    .iter()
    .filter_map(|key| package.get(key).and_then(serde_json::Value::as_object))
    .flat_map(serde_json::Map::keys);
    // Match the owner's nearest-first lookup, including hoisted dependencies.
    let mut module_dirs = Vec::new();
    for dir in project.ancestors().take_while(|dir| rt.scope.contains(dir)) {
        if let Some(modules) = scoped_existing(rt, &dir.join("node_modules"))? {
            module_dirs.push(modules);
        }
    }
    // Ordinary JS projects need no installer. Only recognize the owner's entry
    // points here; the owner itself resolves every skill name, hash and pin.
    let mut needs_discovery = !declarations_locked(rt, project, ".", &package, lock);
    for name in dependencies {
        if name.contains('\\') || name.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "A dependency has an invalid package name",
            )
            .at(project.join("package.json")));
        }
        for modules in &module_dirs {
            let dir = modules.join(name);
            let Some((_, manifest)) = read_package(rt, &dir.join("package.json"))? else {
                continue;
            };
            let version = manifest.get("version").and_then(serde_json::Value::as_str);
            needs_discovery |= !declarations_locked(rt, project, name, &manifest, lock)
                || !bundled_files_locked(rt, &dir, name, version, lock)?;
            break;
        }
    }
    if !needs_discovery {
        return Ok(BTreeMap::new());
    }
    let root =
        std::env::temp_dir().join(format!("skill-studio-restore-{}", ulid::Ulid::generate()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&root).map_err(|e| CoreError::io(&root, e))?;
    let scratch = ScratchProject(root);
    let mut staged = scratch.0.clone();
    for modules in module_dirs.iter().rev() {
        staged.push("project");
        std::fs::create_dir(&staged).map_err(|e| CoreError::io(&staged, e))?;
        let link = staged.join("node_modules");
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(modules, &link);
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_dir(modules, &link);
        result.map_err(|e| CoreError::io(&link, e))?;
    }
    std::fs::write(staged.join("package.json"), bytes).map_err(|e| CoreError::io(&staged, e))?;
    pack_restore::preview_dependency_lock(rt, ctx, &staged)
}

/// Restore the selected project through the core with npm discovery supplied by the host.
pub fn pack_restore(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackRestoreRequest,
) -> Result<PackActionReport, CoreError> {
    pack_restore::pack_restore(rt, ctx, req, |project, lock| {
        dependency_entries(rt, ctx, project, lock)
    })
}
