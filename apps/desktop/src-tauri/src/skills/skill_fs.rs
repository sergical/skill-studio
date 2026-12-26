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

/// Recursive-copy check seam used to make mid-copy cancellation deterministic
/// in tests.
#[cfg(test)]
pub(crate) fn copy_dir_all_with_check(
    src: &Path,
    dst: &Path,
    check: &mut dyn FnMut() -> Result<(), String>,
) -> Result<(), String> {
    copy_skill_tree_with_check(src, dst, check)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn copies_files_and_skips_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("SKILL.md"), "hello").unwrap();
        fs::write(src.join("sub/file.txt"), "world").unwrap();
        #[cfg(unix)]
        symlink("SKILL.md", src.join("link.md")).unwrap();

        let dst = tmp.path().join("dst");
        copy_dir_all(&src, &dst).unwrap();

        assert_eq!(fs::read_to_string(dst.join("SKILL.md")).unwrap(), "hello");
        assert_eq!(
            fs::read_to_string(dst.join("sub/file.txt")).unwrap(),
            "world"
        );
        assert!(!dst.join("link.md").exists());
    }

    #[test]
    fn recursive_copy_stops_at_injected_cancellation() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("first"), "one").unwrap();
        fs::write(src.join("nested/second"), "two").unwrap();
        let mut checks = 0;
        let error = copy_dir_all_with_check(&src, &tmp.path().join("dst"), &mut || {
            checks += 1;
            if checks >= 3 {
                Err(super::super::skill_process::PROCESS_CANCELLED_MESSAGE.to_string())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(
            error,
            super::super::skill_process::PROCESS_CANCELLED_MESSAGE
        );
        assert!(checks >= 3);
    }

    #[test]
    fn recursive_copy_checks_cancellation_between_file_chunks() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("large"), vec![7_u8; 192 * 1024]).unwrap();
        let dst = tmp.path().join("dst");
        let mut checks = 0;
        let error = copy_dir_all_with_check(&src, &dst, &mut || {
            checks += 1;
            if checks >= 4 {
                Err(super::super::skill_process::PROCESS_CANCELLED_MESSAGE.to_string())
            } else {
                Ok(())
            }
        })
        .unwrap_err();

        assert_eq!(
            error,
            super::super::skill_process::PROCESS_CANCELLED_MESSAGE
        );
        assert_eq!(fs::metadata(dst.join("large")).unwrap().len(), 64 * 1024);
    }

    #[cfg(unix)]
    #[test]
    fn copy_refuses_unix_socket() {
        use std::os::unix::net::UnixListener;

        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        let socket_path = src.join("special.socket");
        let _listener = UnixListener::bind(&socket_path).unwrap();

        let error = copy_dir_all(&src, &tmp.path().join("dst")).unwrap_err();

        assert!(error.contains("Refused to copy unsupported special file"));
        assert!(error.contains("special.socket"));
    }
}
