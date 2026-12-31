//! Whether a tool that failed left every file as it was. Says so only when
//! it is certain: history then offers no Undo for the run.

use std::path::{Path, PathBuf};

use crate::ports::{FileFacts, FileKind, ScopeFs};

/// How closely [`FilesBefore`] compares a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    /// The path and the names in it: what each is, and where a link points.
    Names,
    /// Everything below the path too, with permissions. The caller compares
    /// the contents.
    Tree,
    /// [`Self::Tree`], and that nothing was written, not even the same bytes.
    AnyWrite,
}

type Seen = Vec<(PathBuf, Option<FileFacts>, Option<PathBuf>)>;

/// The files a tool may write, as they were before it ran.
pub(crate) struct FilesBefore {
    watched: Vec<(PathBuf, Look)>,
    /// `None` when they could not all be read.
    seen: Option<Seen>,
}

impl FilesBefore {
    pub fn read(fs: &dyn ScopeFs, watched: Vec<(PathBuf, Look)>) -> Self {
        let seen = look_at_all(fs, &watched).ok();
        Self { watched, seen }
    }

    /// Check the names, modes and link targets of a moved tree. The caller
    /// checks its fingerprint separately, including any additions or removals.
    pub fn matches_moved_tree(&self, fs: &dyn ScopeFs, original: &Path, moved: &Path) -> bool {
        let Some(before) = &self.seen else {
            return false;
        };
        let Ok(after) = look_at_all(fs, &[(moved.to_owned(), Look::Tree)]) else {
            return false;
        };
        let mut saved = before.iter().skip_while(|(path, ..)| path != original);
        after.iter().all(|(path, facts, link)| {
            saved.next().is_some_and(|(old, old_facts, old_link)| {
                old.strip_prefix(original).ok() == path.strip_prefix(moved).ok()
                    && facts == old_facts
                    && link == old_link
            })
        })
    }

    /// `false` also when it is not certain.
    pub fn are_unchanged(&self, fs: &dyn ScopeFs) -> bool {
        self.seen.is_some() && look_at_all(fs, &self.watched).ok() == self.seen
    }
}

fn look_at_all(fs: &dyn ScopeFs, watched: &[(PathBuf, Look)]) -> std::io::Result<Seen> {
    let mut seen = Vec::new();
    for (path, look) in watched {
        let facts = match fs.symlink_metadata(path) {
            Ok(facts) => facts,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                seen.push((path.clone(), None, None));
                continue;
            }
            Err(error) => return Err(error),
        };
        if *look != Look::Names {
            if facts.kind == FileKind::Symlink {
                return Err(std::io::Error::other(
                    "a tool can write through this link, and nothing would show it",
                ));
            }
            look_below(fs, path, facts, *look, &mut seen)?;
            continue;
        }
        let kind = facts.kind;
        push(fs, path, plain(&facts), &mut seen)?;
        let mut entries = match kind {
            FileKind::Dir => fs.read_dir(path)?,
            // A link that points to no folder has no names.
            FileKind::Symlink => fs.read_dir(path).unwrap_or_default(),
            FileKind::File | FileKind::Other => Vec::new(),
        };
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            let named = FileFacts {
                kind: entry.kind,
                len: 0,
                modified: None,
                mode: None,
                changed: None,
                inode: None,
            };
            push(fs, &path.join(entry.name), named, &mut seen)?;
        }
    }
    Ok(seen)
}

fn look_below(
    fs: &dyn ScopeFs,
    path: &Path,
    facts: FileFacts,
    look: Look,
    seen: &mut Seen,
) -> std::io::Result<()> {
    let is_folder = facts.kind == FileKind::Dir;
    let facts = match look {
        Look::AnyWrite => facts,
        Look::Names | Look::Tree => plain(&facts),
    };
    push(fs, path, facts, seen)?;
    if is_folder {
        let mut entries = fs.read_dir(path)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            let below = path.join(entry.name);
            look_below(fs, &below, fs.symlink_metadata(&below)?, look, seen)?;
        }
    }
    Ok(())
}

/// Only what each path is. A write of the same bytes changes the rest.
fn plain(facts: &FileFacts) -> FileFacts {
    FileFacts {
        kind: facts.kind,
        len: 0,
        modified: None,
        mode: facts.mode,
        changed: None,
        inode: None,
    }
}

fn push(fs: &dyn ScopeFs, path: &Path, facts: FileFacts, seen: &mut Seen) -> std::io::Result<()> {
    let is_link = facts.kind == FileKind::Symlink;
    let target = is_link.then(|| fs.read_link(path)).transpose()?;
    seen.push((path.to_path_buf(), Some(facts), target));
    Ok(())
}
