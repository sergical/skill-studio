//! Publish complete desktop-owned files with their final permissions.
use std::fs::{File, Permissions};
use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sync {
    None,
    FileAndDirectory,
}

pub(crate) fn replace(
    path: &Path,
    bytes: &[u8],
    permissions: Option<Permissions>,
    sync: Sync,
) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("File has no parent directory"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    if let Some(permissions) = permissions {
        temp.as_file().set_permissions(permissions)?;
    }
    if sync == Sync::FileAndDirectory {
        temp.as_file().sync_all()?;
    }
    temp.persist(path)?;
    if sync == Sync::FileAndDirectory {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}
