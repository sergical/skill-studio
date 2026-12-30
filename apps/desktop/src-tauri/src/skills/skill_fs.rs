// ============================================================================
// Skills Module - skill_fs
// One shared directory-copy routine, reused everywhere a skill's files need
// to become a second, independent copy: `skill_fork`'s fork/pull snapshots
// and `skill_add`'s "Copy" method.
// ============================================================================

use std::fs;
use std::io::{Read, Write};
use std::path::Path;

/// Recursively copies `src` into `dst`, creating `dst` if needed. Symlinks
/// are skipped so the result is a plain, self-contained tree.
pub(crate) fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    copy_skill_tree_with_check(src, dst, &mut || Ok(()))
}

/// Recursively copies a plain skill tree and checks the Add operation before
/// each filesystem entry.
pub(crate) fn copy_dir_all_controlled(
    src: &Path,
    dst: &Path,
    control: &super::skill_process::AddOperationControl,
) -> Result<(), String> {
    copy_skill_tree_with_check(src, dst, &mut || control.check_message())
}

fn copy_skill_tree_with_check(
    src: &Path,
    dst: &Path,
    check: &mut dyn FnMut() -> Result<(), String>,
) -> Result<(), String> {
    check()?;
    fs::create_dir_all(dst).map_err(|e| format!("Failed to create {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| format!("Failed to read {}: {e}", src.display()))? {
        check()?;
        let entry = entry.map_err(|e| format!("Failed to read a directory entry: {e}"))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("Failed to stat {}: {e}", entry.path().display()))?;
        let dest_path = dst.join(entry.file_name());
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            copy_skill_tree_with_check(&entry.path(), &dest_path, check)?;
        } else if file_type.is_file() {
            copy_file_with_check(&entry.path(), &dest_path, check)?;
        } else {
            return Err(format!(
                "Refused to copy unsupported special file: {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

fn copy_file_with_check(
    source: &Path,
    destination: &Path,
    check: &mut dyn FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let mut input = fs::File::open(source)
        .map_err(|error| format!("Failed to open {}: {error}", source.display()))?;
    let mut output = fs::File::create(destination)
        .map_err(|error| format!("Failed to create {}: {error}", destination.display()))?;
    // Heap-allocated: a 64 KiB stack array is flagged as an oversized local.
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        check()?;
        let count = input
            .read(&mut buffer)
            .map_err(|error| format!("Failed to read {}: {error}", source.display()))?;
        if count == 0 {
            break;
        }
        output
            .write_all(&buffer[..count])
            .map_err(|error| format!("Failed to write {}: {error}", destination.display()))?;
    }
    let permissions = fs::metadata(source)
        .map_err(|error| format!("Failed to stat {}: {error}", source.display()))?
        .permissions();
    fs::set_permissions(destination, permissions).map_err(|error| {
        format!(
            "Failed to set permissions on {}: {error}",
            destination.display()
        )
    })
}
