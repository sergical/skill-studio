use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use skill_studio_host::{copy_confined_entry, open_confined_child, open_confined_dir, ConfinedDir};

// Resolve only the configured scope anchor, never the skill or backup root.
// Recorded paths may use either spelling (for instance /var or /private/var).
// A recorded outside alias is valid only for a link in the root's own
// directory chain. The part below the root must resolve without redirection.
/// Resolves the nearest existing Undo parent and keeps any missing suffix.
pub(super) fn canonical_undo_parent(parent: &Path) -> io::Result<PathBuf> {
    match parent.canonicalize() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let ancestor = parent.parent().ok_or(error)?;
            Ok(canonical_undo_parent(ancestor)?.join(parent.file_name().unwrap_or_default()))
        }
        result => result,
    }
}

/// An entry relative to a held directory. Missing parents are created only
/// through that handle, with every new component opened without following links.
pub(super) struct UndoPath {
    directory: ConfinedDir,
    missing: PathBuf,
    name: OsString,
}

impl UndoPath {
    pub(super) fn bind(path: &Path) -> io::Result<Self> {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "path has no file name"))?
            .to_owned();
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "path has no parent"))?;
        let mut ancestor = parent;
        let directory = loop {
            match open_confined_dir(ancestor) {
                Ok(directory) => break directory,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    ancestor = ancestor.parent().ok_or(error)?;
                }
                Err(error) => return Err(error),
            }
        };
        let missing = parent
            .strip_prefix(ancestor)
            .map_err(io::Error::other)?
            .to_path_buf();
        if missing.iter().any(|part| part == "..") {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "expected a plain absolute path",
            ));
        }
        Ok(Self {
            directory,
            missing,
            name,
        })
    }

    pub(super) fn parent(&self, create: bool) -> io::Result<ConfinedDir> {
        let mut directory = self.directory.try_clone()?;
        for name in &self.missing {
            directory = match open_confined_child(&directory, name) {
                Err(error) if create && error.kind() == ErrorKind::NotFound => {
                    match directory.create_dir(name) {
                        Err(error) if error.kind() != ErrorKind::AlreadyExists => {
                            return Err(error)
                        }
                        _ => {}
                    }
                    open_confined_child(&directory, name)?
                }
                result => result?,
            };
        }
        Ok(directory)
    }

    pub(super) fn backup_to(&self, dir: &ConfinedDir, name: &str) -> io::Result<()> {
        copy_confined_entry(&self.parent(false)?, &self.name, dir, name.as_ref())
    }
}
