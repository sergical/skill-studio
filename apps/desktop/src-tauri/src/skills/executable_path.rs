use std::fs;
use std::path::{Path, PathBuf};

pub(crate) fn pick_executable_line(
    stdout: &str,
    is_executable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let last = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    if !last.starts_with('/') {
        return None;
    }
    let path = PathBuf::from(last);
    if is_executable(&path) {
        Some(path)
    } else {
        None
    }
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match fs::metadata(path) {
            Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}
