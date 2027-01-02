// ============================================================================
// Skills Module - Project Folders
// The Settings "Project folders" card's data: every folder discovery found
// or the user added by hand, each labelled with where it came from, so the
// UI can offer the right action ("Stop tracking" vs. "Remove") and show a
// folder that vanished instead of dropping it silently.
// ============================================================================

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use skill_studio_core::ports::ScopeFs;
use skill_studio_core::project_repo::worktree_repo;
use skill_studio_core::tracked_projects::{self, expand_home, TrackedProjects};

/// Where a [`ProjectFolder`] came from - decides which action the row offers.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ProjectFolderSource {
    /// Found in a harness's own history (Codex config, Claude Code
    /// transcripts, ...). Offers "Stop tracking".
    Discovered,
    /// Added by the user through "Add project…"/"Add folder…". Offers
    /// "Remove".
    Added,
}

/// One row of the Settings "Project folders" card.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct ProjectFolder {
    /// The path as the caller or the file gave it, same as
    /// `SkillSnapshot::projects` - deployments' `project_path` compares
    /// against this exact string.
    pub path: String,
    pub source: ProjectFolderSource,
    /// True when the path no longer exists on disk - shown as "Folder not
    /// found" instead of being dropped, since a folder the user added by
    /// hand shouldn't disappear from the list without a trace.
    pub missing: bool,
    /// How many git worktrees of this folder the row stands for.
    pub worktrees: u32,
    /// `None` for a plain folder; for a `*`-suffixed pattern, how many of
    /// its currently matching folders are in the resolved set. A pattern
    /// gets one row of its own instead of one row per matched folder.
    pub matches: Option<u32>,
}

/// Gives the worktrees discovery found one row: the one of their repository. A
/// worktree that the user added by hand keeps its own.
fn fold_worktrees(fs: &dyn ScopeFs, added: &[PathBuf], rows: &mut Vec<ProjectFolder>) {
    let mut worktrees: BTreeMap<String, u32> = BTreeMap::new();
    rows.retain(|row| {
        let folder = Path::new(&row.path);
        let found = row.source == ProjectFolderSource::Discovered
            && !added.iter().any(|path| path == folder);
        let Some(repo) = found.then(|| worktree_repo(fs, folder)).flatten() else {
            return true;
        };
        *worktrees.entry(repo.display().to_string()).or_default() += 1;
        false
    });
    for (path, count) in worktrees {
        if let Some(row) = rows.iter_mut().find(|row| row.path == path) {
            row.worktrees = count;
        } else {
            rows.push(ProjectFolder {
                path,
                source: ProjectFolderSource::Discovered,
                missing: false,
                worktrees: count,
                matches: None,
            });
        }
    }
    rows.sort_by(|a, b| a.path.cmp(&b.path));
}

/// Builds the card's rows from `discovered` (this run's discovery pass) and
/// `tracked` (the saved added/excluded lists): the folders `tracked.resolve`
/// would hand to a snapshot, labelled by source, one row per `*` pattern
/// instead of one row per folder it matched, plus any plain `tracked.added`
/// path that no longer exists.
pub fn project_folders(
    fs: &dyn ScopeFs,
    home: &Path,
    discovered: Vec<PathBuf>,
    tracked: &TrackedProjects,
) -> Vec<ProjectFolder> {
    let discovered_canonical: Vec<PathBuf> = discovered
        .iter()
        .filter_map(|p| fs.canonicalize(p).ok())
        .collect();

    // Canonical, not lexical: a plain added path reached through a symlink must still match the
    // resolved root's canonical path, or it would lose its row whenever a pattern also matches it.
    let plain_added_canonical: Vec<PathBuf> = tracked
        .added
        .iter()
        .filter(|path| !tracked_projects::is_pattern(path))
        .filter_map(|path| fs.canonicalize(&expand_home(path, home)).ok())
        .collect();

    let pattern_matches = tracked.pattern_matches(fs, home);
    let pattern_child_canonical: Vec<PathBuf> = pattern_matches
        .iter()
        .flat_map(|pm| pm.folders.iter())
        .filter_map(|p| fs.canonicalize(p).ok())
        .collect();

    let resolved = tracked.resolve(fs, home, discovered);
    let mut rows: Vec<ProjectFolder> = resolved
        .iter()
        .filter(|root| {
            let pattern_only = pattern_child_canonical.contains(&root.canonical)
                && !discovered_canonical.contains(&root.canonical)
                && !plain_added_canonical.contains(&root.canonical);
            !pattern_only
        })
        .map(|root| {
            let source = if discovered_canonical.contains(&root.canonical) {
                ProjectFolderSource::Discovered
            } else {
                ProjectFolderSource::Added
            };
            ProjectFolder {
                path: root.lexical.to_string_lossy().to_string(),
                source,
                missing: false,
                worktrees: 0,
                matches: None,
            }
        })
        .collect();
    fold_worktrees(fs, &tracked.added, &mut rows);

    for pm in &pattern_matches {
        let matched = pm
            .folders
            .iter()
            .filter_map(|folder| fs.canonicalize(folder).ok())
            .filter(|canonical| resolved.iter().any(|root| &root.canonical == canonical))
            .count() as u32;
        rows.push(ProjectFolder {
            path: pm.pattern.to_string_lossy().to_string(),
            source: ProjectFolderSource::Added,
            missing: !pm.parent_found,
            worktrees: 0,
            matches: Some(matched),
        });
    }

    rows.extend(
        tracked
            .added
            .iter()
            .filter(|path| !tracked_projects::is_pattern(path))
            .filter(|path| fs.canonicalize(&expand_home(path, home)).is_err())
            .map(|path| ProjectFolder {
                path: path.to_string_lossy().to_string(),
                source: ProjectFolderSource::Added,
                missing: true,
                worktrees: 0,
                matches: None,
            }),
    );
    rows
}

/// The Settings "Project folders" card's rows, freshly discovered - runs a
/// full harness-history scan, so it's spawned off the main thread.
#[tauri::command]
pub async fn list_project_folders(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<Vec<ProjectFolder>, String> {
    crate::timing_log::time_command_async(&app, trace, "list_project_folders", async move {
        tauri::async_runtime::spawn_blocking(move || {
            let home = dirs::home_dir().ok_or("Could not find home directory")?;
            let discovered = skill_studio_host::discover_skill_projects(&home);
            let tracked = TrackedProjects::read(&skill_studio_host::RealFs, &home);
            Ok(project_folders(
                &skill_studio_host::RealFs,
                &home,
                discovered,
                &tracked,
            ))
        })
        .await
        .map_err(|e| format!("Listing project folders failed: {e}"))?
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn home_and_project(name: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join(name);
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&project).unwrap();
        (tmp, home, project)
    }

    #[test]
    fn excluded_discovered_folder_is_absent() {
        let (_tmp, home, project) = home_and_project("proj");
        let tracked = TrackedProjects {
            excluded: vec![project.clone()],
            ..Default::default()
        };
        let rows = project_folders(&skill_studio_host::RealFs, &home, vec![project], &tracked);
        assert!(rows.is_empty());
    }
}
