//! Which project a folder counts as. A git worktree counts as its repository:
//! agents work in short-lived worktrees of a few repositories, and a list with
//! one project per worktree never names the repository itself.
//!
//! Only names and counts go through here. A read of one copy and every write
//! keep the folder they were given.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::harness_switch::HARNESS_CONFIG_MAX_BYTES;
use crate::ports::ScopeFs;

/// The folder at or above `folder` that holds `.git`.
pub(crate) fn git_top<'a>(fs: &dyn ScopeFs, folder: &'a Path) -> Option<&'a Path> {
    folder
        .ancestors()
        .find(|folder| fs.symlink_metadata(&folder.join(".git")).is_ok())
}

/// The git folder that `top` shares with its repository, when `top` is the top
/// of a worktree. A submodule has no `commondir`, so it is a project of its own.
pub(crate) fn shared_git_folder(fs: &dyn ScopeFs, top: &Path) -> Option<PathBuf> {
    let read = |file: &Path| {
        let bytes = fs.read_capped(file, HARNESS_CONFIG_MAX_BYTES).ok()?;
        String::from_utf8(bytes).ok()
    };
    let link = read(&top.join(".git"))?;
    let of_worktree = top.join(link.strip_prefix("gitdir:")?.trim());
    let shared = read(&of_worktree.join("commondir"))?;
    fs.canonicalize(&of_worktree.join(shared.trim())).ok()
}

/// The repository of `folder`, when `folder` is in a git worktree.
pub fn worktree_repo(fs: &dyn ScopeFs, folder: &Path) -> Option<PathBuf> {
    let shared = shared_git_folder(fs, git_top(fs, folder)?)?;
    // `app/.git` and `app/.bare` belong to `app`; a bare `app.git` is the repository.
    let hidden = shared.file_name()?.to_string_lossy().starts_with('.');
    Some(if hidden {
        shared.parent()?.to_path_buf()
    } else {
        shared
    })
}

/// The worktrees of `repo` that exist now.
pub fn live_worktrees(fs: &dyn ScopeFs, repo: &Path) -> Vec<PathBuf> {
    let known = repo.join(".git/worktrees");
    let entries = fs.read_dir(&known).unwrap_or_default();
    let worktrees = entries.into_iter().filter_map(|entry| {
        let file = known.join(entry.name).join("gitdir");
        let link = fs.read_capped(&file, HARNESS_CONFIG_MAX_BYTES).ok()?;
        let link = String::from_utf8(link).ok()?;
        Some(Path::new(link.trim()).parent()?.to_path_buf())
    });
    worktrees.collect()
}

/// A folder in one of the places where tools put worktrees.
struct WorktreePlace<'a> {
    /// The folder that holds the worktrees.
    worktrees: PathBuf,
    /// `app` in `app/.claude/worktrees/fix`; `None` for the home's
    /// `~/.t3/worktrees`, which holds worktrees of every repository.
    repo: Option<PathBuf>,
    /// The folder names after `worktrees`.
    names: Vec<&'a str>,
}

impl<'a> WorktreePlace<'a> {
    fn of(home: &Path, folder: &'a Path) -> Option<Self> {
        let worktrees = folder.ancestors().skip(1).find(|above| {
            let named = |path: &Path, test: fn(&str) -> bool| {
                path.file_name()
                    .is_some_and(|name| test(&name.to_string_lossy()))
            };
            named(above, |name| name == ".worktrees")
                || (named(above, |name| name == "worktrees")
                    && above
                        .parent()
                        .is_some_and(|tool| named(tool, |name| name.starts_with('.'))))
        })?;
        let above = worktrees.parent()?;
        let owner = if worktrees.ends_with(".worktrees") {
            above
        } else {
            above.parent()?
        };
        let rest = folder.strip_prefix(worktrees).ok()?;
        Some(Self {
            worktrees: worktrees.to_path_buf(),
            repo: (owner != home).then(|| owner.to_path_buf()),
            names: rest.iter().filter_map(|name| name.to_str()).collect(),
        })
    }

    /// The repository of a worktree that git no longer knows, most often because
    /// it was removed after its work merged: the repository of a worktree beside
    /// it, else the one of `known` with its name, else the folder that holds
    /// that repository's worktrees, which has the repository's name.
    fn repo(&self, fs: &dyn ScopeFs, known: &BTreeSet<PathBuf>) -> Option<PathBuf> {
        if let Some(repo) = &self.repo {
            return Some(worktree_repo(fs, repo).unwrap_or_else(|| repo.clone()));
        }
        let beside = self.worktrees.join(self.names.first()?);
        let entries = fs.read_dir(&beside).unwrap_or_default();
        let mut live = entries.into_iter().filter_map(|entry| {
            let top = beside.join(entry.name);
            fs.symlink_metadata(&top.join(".git")).ok()?;
            worktree_repo(fs, &top)
        });
        if let Some(repo) = live.next() {
            return Some(repo);
        }
        for name in self.names.iter().take(2) {
            let mut named = known.iter().filter(|repo| repo.ends_with(name));
            if let (Some(repo), None) = (named.next(), named.next()) {
                return Some(repo.clone());
            }
        }
        // Codex puts an id first and the repository's name last.
        let by_repo = self.names.len() > 1 && !self.worktrees.ends_with(".codex/worktrees");
        by_repo.then_some(beside)
    }
}

/// The repository of each recorded folder that is, or was, a git worktree.
#[derive(Debug, Clone, Default)]
pub struct ProjectRepos(BTreeMap<String, String>);

impl ProjectRepos {
    /// Looks up each of `folders` once. A folder that is gone is placed by where it was.
    pub fn read<'a>(
        fs: &dyn ScopeFs,
        home: &Path,
        folders: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let folders: BTreeSet<&str> = folders.into_iter().collect();
        let mut repos = BTreeMap::new();
        let mut known = BTreeSet::new();
        let mut gone = Vec::new();
        for folder in folders {
            let path = Path::new(folder);
            if let Some(repo) = worktree_repo(fs, path) {
                known.insert(repo.clone());
                repos.insert(folder, repo);
                continue;
            }
            let top = git_top(fs, path);
            match WorktreePlace::of(home, path) {
                // With a `.git` of its own it is a repository that was put there.
                Some(place) if top.is_none_or(|top| !top.starts_with(&place.worktrees)) => {
                    gone.push((folder, place));
                }
                _ => known.extend(top.filter(|top| *top == path).map(Path::to_path_buf)),
            }
        }
        for (folder, place) in gone {
            if let Some(repo) = place.repo(fs, &known) {
                repos.insert(folder, repo);
            }
        }
        Self(
            repos
                .into_iter()
                .map(|(folder, repo)| (folder.to_owned(), repo.to_string_lossy().into_owned()))
                .collect(),
        )
    }

    /// The project `folder` counts as: its repository, or `folder` itself.
    pub fn project_of<'a>(&'a self, folder: &'a str) -> &'a str {
        self.0.get(folder).map_or(folder, String::as_str)
    }

    /// The repository of `folder`, when `folder` is a worktree.
    pub fn repo_of(&self, folder: &str) -> Option<&str> {
        self.0.get(folder).map(String::as_str)
    }

    /// The repository of each worktree, by the worktree's folder.
    pub fn into_map(self) -> BTreeMap<String, String> {
        self.0
    }

    /// The worktrees that count as `repo`.
    pub fn worktrees_of<'a>(&'a self, repo: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        let of_repo = self.0.iter().filter(move |(_, of)| Path::new(of) == repo);
        of_repo.map(|(folder, _)| PathBuf::from(folder))
    }
}
