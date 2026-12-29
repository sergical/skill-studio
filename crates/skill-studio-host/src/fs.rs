//! [`ScopeFs`] over real `std::fs`.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptionsExt as _, PermissionsExt as _};
use chrono::{DateTime, Utc};
use skill_studio_core::ports::{
    DirEntryFacts, DirHandle, ExclusiveGuard, FileFacts, FileKind, OpenedFile, ScopeFs, ScopedPath,
};

/// A counter mixed into temp file names so concurrent writers on the same
/// process never collide.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `ScopeFs` backed by the real filesystem.
///
/// Writes that take a [`ScopedPath`] open its root as a [`Dir`] and resolve
/// the rest inside it, so a link out of the root fails the write.
/// [`ScopeFs::fsops_bind_root`] returns a [`BoundFs`] that does the same for
/// the `fsops_*` writes.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFs;

impl RealFs {
    /// Builds a new adapter. Holds no state; every call goes straight to the OS.
    pub fn new() -> Self {
        RealFs
    }
}

/// Cached process file-creation mask. [`process_umask`] never clears the
/// real mask; [`set_process_umask`] updates both the process and this cache.
static PROCESS_UMASK: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

/// The process file-creation mask.
///
/// Returns a cached value after the first successful read. On Linux the first
/// read uses `/proc/self/status` and never changes the mask. Elsewhere it
/// creates a temporary directory and infers the mask from the mode `mkdir`
/// left. It never clears the process mask: when the mask cannot be read that
/// way, this returns an error so a dry-run preview can fail closed instead of
/// racing concurrent creates. Pass the value to
/// [`skill_studio_core::dry_run_fs::DryRunFs::new`].
pub fn process_umask() -> io::Result<u32> {
    let mut cached = PROCESS_UMASK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(mask) = *cached {
        return Ok(mask);
    }
    let mask = read_umask_without_clearing()?;
    *cached = Some(mask);
    Ok(mask)
}

/// Sets the process file-creation mask and returns the previous one.
///
/// Updates the cache [`process_umask`] reads so a later dry run sees the new
/// mask. Intended for tests that need creates under a chosen umask.
pub fn set_process_umask(mask: u32) -> u32 {
    let mask = mask & 0o777;
    let mut cached = PROCESS_UMASK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let previous = apply_umask(mask);
    *cached = Some(mask);
    previous
}

fn read_umask_without_clearing() -> io::Result<u32> {
    #[cfg(target_os = "linux")]
    {
        if let Some(mask) = umask_from_proc_status() {
            return Ok(mask);
        }
    }
    infer_umask_via_mkdir()
        .ok_or_else(|| io::Error::other("could not read the process umask without changing it"))
}

/// Drops the cached umask so the next [`process_umask`] read probes again.
#[cfg(test)]
fn clear_process_umask_cache() {
    *PROCESS_UMASK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// Parent directory for the mkdir umask probe. Tests point this at a
/// search-only folder so the probe fails without touching `TMPDIR` (which
/// other tests share).
#[cfg(test)]
static UMASK_PROBE_PARENT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg(target_os = "linux")]
fn umask_from_proc_status() -> Option<u32> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        let Some(value) = line.strip_prefix("Umask:") else {
            continue;
        };
        return u32::from_str_radix(value.trim(), 8).ok();
    }
    None
}

/// Infers the umask from a `mkdir` of mode `0777`, without calling `umask`.
fn infer_umask_via_mkdir() -> Option<u32> {
    #[cfg(test)]
    let parent = UMASK_PROBE_PARENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(not(test))]
    let parent = std::env::temp_dir();
    let name = format!(
        "skill-studio-umask-{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let probe = parent.join(name);
    fs::create_dir(&probe).ok()?;
    let mode = fs::metadata(&probe).ok()?.permissions().mode() & 0o777;
    let _ = fs::remove_dir(&probe);
    Some(0o777 & !mode)
}

fn apply_umask(mask: u32) -> u32 {
    let previous = rustix::process::umask(rustix::fs::Mode::from_bits_truncate(mask as _));
    mode_bits(previous)
}

fn mode_bits(mode: rustix::fs::Mode) -> u32 {
    // `mode_t` is `u16` on macOS and `u32` on Linux.
    #[cfg(target_os = "macos")]
    {
        u32::from(mode.bits())
    }
    #[cfg(not(target_os = "macos"))]
    {
        mode.bits()
    }
}

fn open_root(path: &ScopedPath) -> io::Result<Dir> {
    Dir::open_ambient_dir(path.root(), ambient_authority())
}

/// Hold the already-resolved parent while replacing or deleting its leaf.
/// A directory redirected after scope validation cannot redirect the operation.
fn open_file_parent(path: &ScopedPath) -> io::Result<(Dir, &std::ffi::OsStr)> {
    let (relative_parent, name) = split_leaf(path.in_root())?;
    let parent = open_confined_dir_for(&path.root().join(relative_parent), true)?;
    Ok((parent, name))
}

fn dot_if_empty(path: &Path) -> &Path {
    if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    }
}

fn split_leaf(path: &Path) -> io::Result<(&Path, &std::ffi::OsStr)> {
    let leaf = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    Ok((dot_if_empty(path.parent().unwrap_or(Path::new(""))), leaf))
}

fn to_facts(meta: &fs::Metadata) -> FileFacts {
    let kind = if meta.file_type().is_symlink() {
        FileKind::Symlink
    } else if meta.is_dir() {
        FileKind::Dir
    } else if meta.is_file() {
        FileKind::File
    } else {
        FileKind::Other
    };
    let len = if kind == FileKind::File {
        meta.len()
    } else {
        0
    };
    let modified = meta.modified().ok().map(DateTime::<Utc>::from);
    FileFacts {
        kind,
        len,
        modified,
        mode: Some(meta.mode()),
        changed: DateTime::from_timestamp(meta.ctime(), meta.ctime_nsec() as u32),
        inode: Some(meta.ino()),
    }
}

impl ScopeFs for RealFs {
    fn opencode_guidance(
        &self,
        home: &Path,
        databases: Option<&[PathBuf]>,
        project: Option<&Path>,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Vec<skill_studio_core::skill_sessions::ParsedSession> {
        crate::opencode_guidance::read_opencode_guidance(home, databases, project, since, limit)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    fn check_dir_write_access(&self, path: &Path) -> io::Result<()> {
        use rustix::fs::{accessat, Access, AtFlags, CWD};
        accessat(
            CWD,
            path,
            Access::WRITE_OK | Access::EXEC_OK,
            AtFlags::EACCESS,
        )?;
        Ok(())
    }

    fn check_file_write_access(&self, path: &Path) -> io::Result<()> {
        use rustix::fs::{accessat, Access, AtFlags, CWD};
        accessat(CWD, path, Access::WRITE_OK, AtFlags::EACCESS)?;
        Ok(())
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileFacts> {
        fs::symlink_metadata(path).map(|m| to_facts(&m))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    fn ancestor_holds(&self, start: &Path, name: &str) -> io::Result<bool> {
        skill_studio_core::ports::ancestor_holds(self, start, name)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryFacts>> {
        let mut entries = Vec::new();
        self.visit_dir(path, &mut |entry| entries.push(entry))?;
        Ok(entries)
    }

    fn visit_dir(&self, path: &Path, visit: &mut dyn FnMut(DirEntryFacts)) -> io::Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let kind = if file_type.is_symlink() {
                FileKind::Symlink
            } else if file_type.is_dir() {
                FileKind::Dir
            } else if file_type.is_file() {
                FileKind::File
            } else {
                FileKind::Other
            };
            visit(DirEntryFacts {
                name: entry.file_name().to_string_lossy().into_owned(),
                kind,
            });
        }
        Ok(())
    }

    fn open_file(&self, path: &Path) -> io::Result<OpenedFile> {
        let file = fs::File::open(path)?;
        let len = file.metadata()?.len();
        Ok(OpenedFile {
            len,
            reader: Box::new(file),
        })
    }

    fn read_capped(&self, path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        let (bytes, truncated) = self.read_prefix(path, max_bytes)?;
        if truncated {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is over the {max_bytes} byte cap", path.display()),
            ));
        }
        Ok(bytes)
    }

    fn read_prefix(&self, path: &Path, limit: u64) -> io::Result<(Vec<u8>, bool)> {
        use std::io::Read;
        let mut file = fs::File::open(path)?;
        let mut bytes = Vec::new();
        // Read one byte past the limit so truncation can be told apart from
        // "exactly at the limit" without ever buffering more than that.
        file.by_ref()
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)?;
        let truncated = bytes.len() as u64 > limit;
        if truncated {
            bytes.truncate(limit as usize);
        }
        Ok((bytes, truncated))
    }

    fn write_atomic(
        &self,
        _guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> io::Result<()> {
        let (parent, file_name) = open_file_parent(path)?;
        let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = PathBuf::from(format!(
            ".{}.tmp-{}-{counter}",
            file_name.to_string_lossy(),
            std::process::id()
        ));
        let existing_mode = parent
            .metadata(file_name)
            .ok()
            .map(|m| m.permissions().mode());
        parent.write(&tmp_path, bytes)?;
        if let Some(mode) = existing_mode {
            parent.set_permissions(&tmp_path, cap_std::fs::Permissions::from_mode(mode))?;
        }
        parent.rename(&tmp_path, &parent, file_name)
    }

    fn write_in_place(
        &self,
        guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> io::Result<()> {
        let (parent, file_name) = open_file_parent(path)?;
        let mut options = cap_std::fs::OpenOptions::new();
        options.write(true).truncate(true);
        match parent.open_with(file_name, &options) {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(bytes)?;
                file.sync_all()?;
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.write_atomic(guard, path, bytes),
            Err(e) => Err(e),
        }
    }

    fn rename(
        &self,
        _guard: &ExclusiveGuard,
        from: &ScopedPath,
        to: &ScopedPath,
    ) -> io::Result<()> {
        open_root(from)?.rename(from.in_root(), &open_root(to)?, to.in_root())
    }

    fn remove_file(&self, _guard: &ExclusiveGuard, path: &ScopedPath) -> io::Result<()> {
        let (parent, name) = open_file_parent(path)?;
        parent.remove_file(name)
    }

    fn create_dir_all(&self, _guard: &ExclusiveGuard, path: &ScopedPath) -> io::Result<()> {
        open_root(path)?.create_dir_all(dot_if_empty(path.in_root()))
    }

    fn symlink(
        &self,
        _guard: &ExclusiveGuard,
        target: &ScopedPath,
        link: &ScopedPath,
    ) -> io::Result<()> {
        // `target` is a `ScopedPath`, so it was already proven to lie inside
        // the scope by `confine` before this call was made.
        open_root(link)?.symlink_contents(target.as_path(), link.in_root())
    }

    fn symlink_relative(
        &self,
        _guard: &ExclusiveGuard,
        _target: &ScopedPath,
        relative_target: &Path,
        link: &ScopedPath,
    ) -> io::Result<()> {
        // `relative_target` resolves from `link`'s parent to `_target`,
        // which `confine` already proved lies inside the scope.
        open_root(link)?.symlink_contents(relative_target, link.in_root())
    }

    fn fsops_device_inode(&self, path: &Path) -> io::Result<(u64, u64)> {
        let meta = fs::symlink_metadata(path)?;
        Ok((meta.dev(), meta.ino()))
    }

    fn fsops_fsync_file(&self, path: &Path) -> io::Result<()> {
        fs::File::open(path)?.sync_all()
    }

    fn fsops_fsync_dir(&self, path: &Path) -> io::Result<()> {
        // A directory can be opened read-only and fsynced on Unix, which is
        // how a rename or a create inside it is made durable: the file's
        // own fsync only guarantees its contents, not that its name is
        // findable in the parent after a crash.
        fs::File::open(path)?.sync_all()
    }

    fn fsops_create_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn fsops_write_new_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        use std::io::Write;
        file.write_all(bytes)
    }

    fn fsops_write_new_file_with_mode(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: u32,
    ) -> io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(path)?;
        file.write_all(bytes)?;
        // The umask already masked the create mode above.
        file.set_permissions(fs::Permissions::from_mode(mode))
    }

    fn fsops_rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn fsops_rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            from,
            rustix::fs::CWD,
            to,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(io::Error::from)
    }

    fn fsops_symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    fn fsops_remove_dir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn fsops_remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn fsops_exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        atomic_exchange::exchange(a, b)
    }

    fn fsops_bind_root(&self, root: &Path) -> io::Result<Option<Box<dyn ScopeFs + '_>>> {
        Ok(Some(Box::new(BoundFs {
            path: root.to_path_buf(),
            dir: Dir::open_ambient_dir(root, ambient_authority())?,
        })))
    }

    fn fsops_open_dir(&self, path: &Path) -> io::Result<Option<Box<dyn DirHandle>>> {
        open_confined_dir(path).map(|dir| Some(Box::new(HeldDir(dir)) as Box<dyn DirHandle>))
    }
}

/// Opens an absolute directory component by component, refusing every symlink.
pub fn open_confined_dir(path: &Path) -> io::Result<Dir> {
    open_confined_dir_for(path, false)
}

fn open_confined_dir_for(path: &Path, writing_file: bool) -> io::Result<Dir> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an absolute directory",
        ));
    }
    let mut dir = Dir::open_ambient_dir("/", ambient_authority())?;
    for component in path.components() {
        match component {
            std::path::Component::RootDir => {}
            std::path::Component::Normal(name) => {
                dir = open_confined_child(&dir, name).map_err(|e| {
                    if writing_file
                        && e.kind() == io::ErrorKind::NotADirectory
                        && dir
                            .symlink_metadata(name)
                            .is_ok_and(|m| m.file_type().is_symlink())
                    {
                        io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!("refusing a write through {}", name.display()),
                        )
                    } else {
                        e
                    }
                })?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a plain absolute directory",
                ))
            }
        }
    }
    Ok(dir)
}

/// [`DirHandle`] over one open folder. Every call takes one name and
/// resolves it in the folder without following a link (`openat` with
/// `O_NOFOLLOW`, `fstatat`, `readlinkat`), so the kind a caller read is the
/// kind it gets.
struct HeldDir(Dir);

fn one_name(name: &(impl AsRef<std::ffi::OsStr> + ?Sized)) -> io::Result<&std::ffi::OsStr> {
    let name = name.as_ref();
    let plain =
        !name.is_empty() && name != "." && name != ".." && !name.as_encoded_bytes().contains(&b'/');
    if plain {
        Ok(name)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not one file name", name.display()),
        ))
    }
}

/// Reads an open file, failing when it holds more than `max_bytes`.
fn read_capped_from(file: impl io::Read, what: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is larger than {max_bytes} bytes", what.display()),
        ));
    }
    Ok(bytes)
}

/// Opens one child directory relative to a bound directory, refusing links.
pub fn open_confined_child(dir: &Dir, name: &std::ffi::OsStr) -> io::Result<Dir> {
    use rustix::fs::{openat, Mode, OFlags};
    let name = one_name(name)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => Ok(Dir::from_std_file(fs::File::from(fd))),
        Err(e) if e == rustix::io::Errno::NOTDIR || e == rustix::io::Errno::LOOP => {
            Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{} is a link or a file, not a folder", name.display()),
            ))
        }
        Err(e) => Err(e.into()),
    }
}

/// Writes and syncs a new file inside a bound directory, refusing any existing entry.
pub fn write_confined_file(dir: &Dir, name: &std::ffi::OsStr, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let mut file = open_new_confined_file(dir, one_name(name)?)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn open_new_confined_file(dir: &Dir, name: &std::ffi::OsStr) -> io::Result<cap_std::fs::File> {
    dir.open_with(
        name,
        cap_std::fs::OpenOptions::new().write(true).create_new(true),
    )
}

/// Copies an entry between bound directories, preserving literal symlinks and file modes.
pub fn copy_confined_entry(
    source: &Dir,
    from: &std::ffi::OsStr,
    destination: &Dir,
    to: &std::ffi::OsStr,
) -> io::Result<()> {
    let from = one_name(from)?;
    let to = one_name(to)?;
    let metadata = source.symlink_metadata(from)?;
    if metadata.is_symlink() {
        destination.symlink_contents(source.read_link_contents(from)?, to)
    } else if metadata.is_dir() {
        let source = open_confined_child(source, from)?;
        destination.create_dir(to)?;
        let destination = open_confined_child(destination, to)?;
        for entry in source.entries()? {
            let name = entry?.file_name();
            copy_confined_entry(&source, &name, &destination, &name)?;
        }
        Ok(())
    } else if metadata.is_file() {
        let mut input = source.open(from)?;
        let mut output = open_new_confined_file(destination, to)?;
        io::copy(&mut input, &mut output)?;
        output.set_permissions(metadata.permissions())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported file type",
        ))
    }
}

impl DirHandle for HeldDir {
    fn identity(&self) -> io::Result<(u64, u64)> {
        use cap_std::fs::MetadataExt as _;
        let meta = self.0.dir_metadata()?;
        Ok((meta.dev(), meta.ino()))
    }

    fn entries(&self) -> io::Result<Vec<DirEntryFacts>> {
        let mut entries = Vec::new();
        for entry in self.0.entries()? {
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|name| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} is not a UTF-8 file name", name.display()),
                )
            })?;
            let file_type = entry.file_type()?;
            let kind = if file_type.is_symlink() {
                FileKind::Symlink
            } else if file_type.is_dir() {
                FileKind::Dir
            } else if file_type.is_file() {
                FileKind::File
            } else {
                FileKind::Other
            };
            entries.push(DirEntryFacts { name, kind });
        }
        Ok(entries)
    }

    fn open_dir(&self, name: &str) -> io::Result<Box<dyn DirHandle>> {
        Ok(Box::new(HeldDir(open_confined_child(
            &self.0,
            name.as_ref(),
        )?)))
    }

    fn read_file(&self, name: &str, max_bytes: u64) -> io::Result<(Vec<u8>, u32)> {
        use rustix::fs::{openat, Mode, OFlags};
        let not_a_file = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} is a link, a folder or a device, not a file"),
            )
        };
        // NONBLOCK: a FIFO swapped in after the listing must not hang the open.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match openat(&self.0, one_name(name)?, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(e) if e == rustix::io::Errno::LOOP => return Err(not_a_file()),
            Err(e) => return Err(e.into()),
        };
        let file = fs::File::from(fd);
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(not_a_file());
        }
        let bytes = read_capped_from(&file, Path::new(name), max_bytes)?;
        Ok((bytes, meta.mode() & 0o7777))
    }

    fn kind(&self, name: &str) -> io::Result<FileKind> {
        let file_type = self.0.symlink_metadata(one_name(name)?)?.file_type();
        Ok(if file_type.is_symlink() {
            FileKind::Symlink
        } else if file_type.is_dir() {
            FileKind::Dir
        } else if file_type.is_file() {
            FileKind::File
        } else {
            FileKind::Other
        })
    }

    fn read_link(&self, name: &str) -> io::Result<PathBuf> {
        use std::os::unix::ffi::OsStringExt as _;
        match rustix::fs::readlinkat(&self.0, one_name(name)?, Vec::new()) {
            Ok(target) => Ok(PathBuf::from(std::ffi::OsString::from_vec(
                target.into_bytes(),
            ))),
            Err(e) if e == rustix::io::Errno::INVAL => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} is not a link"),
            )),
            Err(e) => Err(e.into()),
        }
    }

    fn create_dir(&self, name: &str) -> io::Result<Box<dyn DirHandle>> {
        self.0.create_dir(one_name(name)?)?;
        self.open_dir(name)
    }

    fn write_new_file(&self, name: &str, bytes: &[u8], mode: u32) -> io::Result<()> {
        use rustix::fs::{openat, Mode, OFlags};
        use std::io::Write as _;
        // CREATE | EXCL fails on any entry, a link included.
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(
            &self.0,
            one_name(name)?,
            flags,
            Mode::from_bits_truncate(mode as _),
        )?;
        let mut file = fs::File::from(fd);
        file.write_all(bytes)?;
        // The umask already masked the create mode above.
        file.set_permissions(fs::Permissions::from_mode(mode))
    }
}

/// [`RealFs`] whose `fsops_*` writes resolve inside one open root folder.
/// Every other call goes to [`RealFs`].
#[derive(Debug)]
struct BoundFs {
    path: PathBuf,
    dir: Dir,
}

impl BoundFs {
    fn relative<'p>(&self, path: &'p Path) -> io::Result<&'p Path> {
        let relative = path.strip_prefix(&self.path).map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} lies outside the root {}",
                    path.display(),
                    self.path.display()
                ),
            )
        })?;
        Ok(dot_if_empty(relative))
    }

    fn create_new(&self, path: &Path, mode: Option<u32>) -> io::Result<cap_std::fs::File> {
        let mut options = cap_std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        if let Some(mode) = mode {
            options.mode(mode);
        }
        self.dir.open_with(self.relative(path)?, &options)
    }
}

impl ScopeFs for BoundFs {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        RealFs.canonicalize(path)
    }
    fn symlink_metadata(&self, path: &Path) -> io::Result<FileFacts> {
        RealFs.symlink_metadata(path)
    }
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        RealFs.read_link(path)
    }
    fn ancestor_holds(&self, start: &Path, name: &str) -> io::Result<bool> {
        RealFs.ancestor_holds(start, name)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryFacts>> {
        RealFs.read_dir(path)
    }
    fn visit_dir(&self, path: &Path, visit: &mut dyn FnMut(DirEntryFacts)) -> io::Result<()> {
        RealFs.visit_dir(path, visit)
    }
    fn open_file(&self, path: &Path) -> io::Result<OpenedFile> {
        RealFs.open_file(path)
    }
    fn read_capped(&self, path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        RealFs.read_capped(path, max_bytes)
    }
    fn read_prefix(&self, path: &Path, limit: u64) -> io::Result<(Vec<u8>, bool)> {
        RealFs.read_prefix(path, limit)
    }
    fn write_atomic(
        &self,
        guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> io::Result<()> {
        RealFs.write_atomic(guard, path, bytes)
    }
    fn rename(&self, guard: &ExclusiveGuard, from: &ScopedPath, to: &ScopedPath) -> io::Result<()> {
        RealFs.rename(guard, from, to)
    }
    fn remove_file(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> io::Result<()> {
        RealFs.remove_file(guard, path)
    }
    fn create_dir_all(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> io::Result<()> {
        RealFs.create_dir_all(guard, path)
    }
    fn symlink(
        &self,
        guard: &ExclusiveGuard,
        target: &ScopedPath,
        link: &ScopedPath,
    ) -> io::Result<()> {
        RealFs.symlink(guard, target, link)
    }
    fn symlink_relative(
        &self,
        guard: &ExclusiveGuard,
        target: &ScopedPath,
        relative_target: &Path,
        link: &ScopedPath,
    ) -> io::Result<()> {
        RealFs.symlink_relative(guard, target, relative_target, link)
    }
    fn fsops_device_inode(&self, path: &Path) -> io::Result<(u64, u64)> {
        RealFs.fsops_device_inode(path)
    }
    fn fsops_fsync_file(&self, path: &Path) -> io::Result<()> {
        self.dir.open(self.relative(path)?)?.sync_all()
    }
    fn fsops_fsync_dir(&self, path: &Path) -> io::Result<()> {
        // `open_dir` gives an O_PATH handle on Linux, and fsync on one fails
        // with EBADF.
        self.dir.open(self.relative(path)?)?.sync_all()
    }
    fn fsops_write_out_dir(&self, path: &Path) -> io::Result<()> {
        // `sync_all` sends F_FULLFSYNC on macOS. fcntl(2) says of it: "data
        // that had been fsync'd on the same device before is guaranteed to be
        // persisted when this call returns". On Linux both are `fsync`.
        Ok(rustix::fs::fsync(self.dir.open(self.relative(path)?)?)?)
    }
    fn fsops_write_out_new_file(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> io::Result<()> {
        use std::io::Write;
        let mut file = self.create_new(path, mode)?;
        file.write_all(bytes)?;
        if let Some(mode) = mode {
            // The umask already masked the create mode above.
            file.set_permissions(cap_std::fs::Permissions::from_mode(mode))?;
        }
        // On this descriptor: a failed write can surface only when it closes,
        // where Rust drops the error, and a reopened file may not report it.
        Ok(rustix::fs::fsync(&file)?)
    }
    fn fsops_create_dir(&self, path: &Path) -> io::Result<()> {
        self.dir.create_dir(self.relative(path)?)
    }
    fn fsops_write_new_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.create_new(path, None)?.write_all(bytes)
    }
    fn fsops_write_new_file_with_mode(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: u32,
    ) -> io::Result<()> {
        use std::io::Write;
        let mut file = self.create_new(path, Some(mode))?;
        file.write_all(bytes)?;
        // The umask already masked the create mode above.
        file.set_permissions(cap_std::fs::Permissions::from_mode(mode))
    }
    fn fsops_rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.dir
            .rename(self.relative(from)?, &self.dir, self.relative(to)?)
    }
    fn fsops_symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        self.dir.symlink_contents(target, self.relative(link)?)
    }
    fn fsops_remove_dir(&self, path: &Path) -> io::Result<()> {
        self.dir.remove_dir(self.relative(path)?)
    }
    fn fsops_remove_file(&self, path: &Path) -> io::Result<()> {
        self.dir.remove_file(self.relative(path)?)
    }
    fn fsops_exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        rename_in(&self.dir, self.relative(a)?, self.relative(b)?, false)
    }
    fn fsops_rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        rename_in(&self.dir, self.relative(from)?, self.relative(to)?, true)
    }
    fn fsops_bind_root(&self, root: &Path) -> io::Result<Option<Box<dyn ScopeFs + '_>>> {
        RealFs.fsops_bind_root(root)
    }
}

/// Rename with exclusive destination or exchange semantics. Each parent
/// folder is opened through `dir`, so neither can be a link out of it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn rename_in(dir: &Dir, a: &Path, b: &Path, no_replace: bool) -> io::Result<()> {
    let (a_parent, a_leaf) = split_leaf(a)?;
    let (b_parent, b_leaf) = split_leaf(b)?;
    rustix::fs::renameat_with(
        dir.open_dir(a_parent)?,
        a_leaf,
        dir.open_dir(b_parent)?,
        b_leaf,
        if no_replace {
            rustix::fs::RenameFlags::NOREPLACE
        } else {
            rustix::fs::RenameFlags::EXCHANGE
        },
    )
    .map_err(io::Error::from)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rename_in(_dir: &Dir, a: &Path, b: &Path, no_replace: bool) -> io::Result<()> {
    if no_replace {
        return Err(io::ErrorKind::Unsupported.into());
    }
    atomic_exchange::exchange(a, b)
}

/// Atomically exchanges two paths on the real filesystem: [`crate::fs`]'s
/// only `unsafe` code, kept to this one FFI call so [`fsops::swap`]
/// (`skill_studio_core::fsops`) has one crash-critical step instead of the
/// two ordinary renames a "move old aside, then move new in" sequence would
/// need - a process killed between those two renames would leave neither
/// the old nor the new folder at the final name.
///
/// [`fsops::swap`]: skill_studio_core::fsops::swap
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod atomic_exchange {
    use std::ffi::CString;
    use std::io;
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    /// From `<sys/fcntl.h>`: swap the two paths' directory entries.
    const RENAME_SWAP: c_uint = 0x0000_0002;

    extern "C" {
        // macOS-only libc entry point (10.12+); not part of the `std`
        // surface, so it is declared by hand instead of pulling in `libc`
        // for one function.
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }

    fn to_cstring(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
    }

    pub(super) fn exchange(a: &Path, b: &Path) -> io::Result<()> {
        let a = to_cstring(a)?;
        let b = to_cstring(b)?;
        // SAFETY: `a` and `b` are NUL-terminated `CString`s kept alive for
        // the duration of the call; `renamex_np` only reads them and
        // returns a plain `c_int` status, matching the C prototype above.
        let rc = unsafe { renamex_np(a.as_ptr(), b.as_ptr(), RENAME_SWAP) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod atomic_exchange {
    use std::ffi::CString;
    use std::io;
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const AT_FDCWD: c_int = -100;
    const RENAME_EXCHANGE: c_uint = 2;

    extern "C" {
        fn renameat2(
            old_dir: c_int,
            old_path: *const c_char,
            new_dir: c_int,
            new_path: *const c_char,
            flags: c_uint,
        ) -> c_int;
    }

    pub(super) fn exchange(a: &Path, b: &Path) -> io::Result<()> {
        let a = CString::new(a.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
        let b = CString::new(b.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
        // SAFETY: the live CStrings are NUL-terminated. AT_FDCWD selects the
        // process cwd for relative paths; renameat2 atomically exchanges the entries.
        let result =
            unsafe { renameat2(AT_FDCWD, a.as_ptr(), AT_FDCWD, b.as_ptr(), RENAME_EXCHANGE) };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod atomic_exchange {
    use std::io;
    use std::path::Path;

    pub(super) fn exchange(_a: &Path, _b: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this platform has no atomic exchange adapter",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::ports::confine;
    use skill_studio_core::scope::{NormalizedScope, RuntimeScope};

    fn scope_for(root: &Path) -> NormalizedScope {
        let raw = RuntimeScope::fixture(root);
        NormalizedScope::normalize_with_discovery(&raw, &RealFs::new(), None).unwrap()
    }

    /// Serializes tests that change the umask probe parent or cache.
    fn umask_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn process_umask_does_not_clear_the_mask_for_creates() {
        let _lock = umask_test_lock();
        let dir = tempfile::tempdir().unwrap();
        let before_path = dir.path().join("before");
        fs::create_dir(&before_path).unwrap();
        let before = fs::metadata(&before_path).unwrap().permissions().mode() & 0o777;
        let mask = process_umask().unwrap();
        let after_path = dir.path().join("after");
        fs::create_dir(&after_path).unwrap();
        let after = fs::metadata(&after_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            before, after,
            "process_umask must not leave the process mask cleared; before={before:#o} after={after:#o} mask={mask:#o}"
        );
        assert_eq!(
            process_umask().unwrap(),
            mask,
            "a second read must return the same cached mask"
        );
        assert_eq!(
            after,
            0o777 & !mask,
            "mkdir mode must match 0777 masked by the reported umask"
        );
    }

    #[test]
    fn process_umask_fails_closed_when_the_probe_cannot_run() {
        let _lock = umask_test_lock();
        // Force the mkdir probe to fail and assert we error instead of
        // clearing the process mask. On Linux `/proc/self/status` still
        // answers, so skip there.
        if cfg!(target_os = "linux") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("no-create");
        fs::create_dir(&locked).unwrap();
        let mut perms = fs::metadata(&locked).unwrap().permissions();
        perms.set_mode(0o555);
        fs::set_permissions(&locked, perms).unwrap();

        // Known restrictive mask: a cleared mask (0) would widen create modes.
        let _restore = {
            struct Restore(u32);
            impl Drop for Restore {
                fn drop(&mut self) {
                    let _ = set_process_umask(self.0);
                }
            }
            Restore(set_process_umask(0o077))
        };
        clear_process_umask_cache();
        let before_path = dir.path().join("before");
        fs::create_dir(&before_path).unwrap();
        let before = fs::metadata(&before_path).unwrap().permissions().mode() & 0o777;

        *UMASK_PROBE_PARENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(locked);
        clear_process_umask_cache();
        let result = process_umask();
        *UMASK_PROBE_PARENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let after_path = dir.path().join("after");
        fs::create_dir(&after_path).unwrap();
        let after = fs::metadata(&after_path).unwrap().permissions().mode() & 0o777;

        let error = result.expect_err("probe failure must not clear the umask");
        assert!(
            error
                .to_string()
                .contains("could not read the process umask without changing it"),
            "unexpected error: {error}"
        );
        assert_eq!(
            before, after,
            "a failed probe must leave the process mask alone; before={before:#o} after={after:#o}"
        );
        assert_eq!(before, 0o700, "setup must have applied umask 077");
        clear_process_umask_cache();
    }

    #[test]
    fn exchange_missing_second_path_keeps_the_first_entry_or_moves_it_to_an_unowned_temp() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        fs::write(&first, b"complete before bytes").unwrap();
        let error = RealFs::new()
            .fsops_exchange(&first, &dir.path().join("missing"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read(&first).unwrap(), b"complete before bytes");
        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("first")]);
    }

    #[test]
    fn round_trips_a_file_through_write_atomic_and_read_capped() {
        let dir = tempfile::tempdir().unwrap();
        let fs_adapter = RealFs::new();
        let scope = scope_for(dir.path());
        let target = dir.path().join("skill.md");
        let scoped = confine(&scope, &fs_adapter, &target).unwrap();

        // Reuse a fake guard: write_atomic never inspects it, only requires
        // one exist as proof the caller holds the exclusive lease.
        let guard = crate::lease::FileLease::new(dir.path().join("leases"));
        let held = skill_studio_core::ports::acquire_exclusive(&guard, &scope).unwrap();

        fs_adapter
            .write_atomic(&held, &scoped, b"---\nname: demo\n---\nbody")
            .unwrap();
        let bytes = fs_adapter.read_capped(&target, 4096).unwrap();
        assert_eq!(bytes, b"---\nname: demo\n---\nbody");
    }

    #[test]
    fn read_capped_rejects_a_file_over_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        fs::write(&path, vec![0u8; 16]).unwrap();
        let err = RealFs::new().read_capped(&path, 4).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn read_capped_with_no_cap_returns_the_whole_file_or_overflows_to_an_empty_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stamp");
        fs::write(&path, b"backup bytes").unwrap();
        let bytes = RealFs::new().read_capped(&path, u64::MAX).unwrap();
        assert_eq!(bytes, b"backup bytes");
    }

    #[test]
    fn read_capped_stops_at_the_cap_when_a_file_grows_after_its_size_check_or_buffers_the_whole_file(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("growing");
        // A FIFO reports size 0 to metadata and then delivers more bytes, which
        // is the same order of events as a file that grows after the check.
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let writer_path = path.clone();
        let writer = std::thread::spawn(move || {
            let _ = fs::write(&writer_path, vec![0u8; 16]);
        });
        let err = RealFs::new().read_capped(&path, 4).unwrap_err();
        writer.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    /// The core's fake `read_link` mirrors this kind so the journal's
    /// "never replace a regular file at the link path" reversal check is
    /// exercised against the same error the real adapter raises.
    #[test]
    fn read_link_on_a_regular_file_reports_invalid_input_or_names_the_kind_it_returned() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plain.txt");
        fs::write(&file, b"x").unwrap();
        let err = RealFs::new().read_link(&file).unwrap_err();
        assert_eq!(
            err.kind(),
            io::ErrorKind::InvalidInput,
            "read_link on a regular file must report InvalidInput, not {err:?}"
        );
    }

    #[test]
    fn symlink_metadata_reports_symlink_without_following() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, b"x").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let facts = RealFs::new().symlink_metadata(&link).unwrap();
        assert_eq!(facts.kind, FileKind::Symlink);
    }

    #[test]
    fn read_prefix_truncates_a_file_over_the_limit_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        fs::write(&path, vec![b'x'; 16]).unwrap();
        let (bytes, truncated) = RealFs::new().read_prefix(&path, 4).unwrap();
        assert_eq!(bytes, vec![b'x'; 4]);
        assert!(truncated);
    }

    #[test]
    fn read_prefix_reports_no_truncation_for_a_file_at_or_under_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("small.txt");
        fs::write(&path, b"hello").unwrap();
        let (bytes, truncated) = RealFs::new().read_prefix(&path, 5).unwrap();
        assert_eq!(bytes, b"hello");
        assert!(!truncated);
    }

    #[test]
    fn read_dir_lists_entries() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"a").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let mut entries = RealFs::new().read_dir(dir.path()).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "a.txt");
        assert_eq!(entries[0].kind, FileKind::File);
        assert_eq!(entries[1].name, "sub");
        assert_eq!(entries[1].kind, FileKind::Dir);
    }
    #[test]
    fn rename_moves_the_file_on_disk_or_leaves_the_original_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let fs_adapter = RealFs::new();
        let scope = scope_for(dir.path());
        let from_path = dir.path().join("old.md");
        let to_path = dir.path().join("new.md");
        fs::write(&from_path, b"payload").unwrap();
        let from = confine(&scope, &fs_adapter, &from_path).unwrap();
        let to = confine(&scope, &fs_adapter, &to_path).unwrap();

        let guard = crate::lease::FileLease::new(dir.path().join("leases"));
        let held = skill_studio_core::ports::acquire_exclusive(&guard, &scope).unwrap();

        fs_adapter.rename(&held, &from, &to).unwrap();

        assert!(
            !from_path.exists(),
            "rename must move the file, not leave the original in place"
        );
        assert_eq!(
            fs::read(&to_path).unwrap(),
            b"payload",
            "rename must move the file's real bytes to the new path, not return Ok without \
             moving anything"
        );
    }

    #[test]
    fn create_dir_all_makes_every_missing_ancestor_or_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fs_adapter = RealFs::new();
        let scope = scope_for(dir.path());
        // `confine` canonicalizes the target's immediate parent, so that one
        // must already exist; `create_dir_all` is what creates the target
        // itself (and would create further missing levels beneath an
        // existing parent too - `fs::create_dir_all` handles that, this
        // adapter only forwards to it).
        fs::create_dir_all(dir.path().join("a")).unwrap();
        let nested = dir.path().join("a").join("b");
        let scoped = confine(&scope, &fs_adapter, &nested).unwrap();

        let guard = crate::lease::FileLease::new(dir.path().join("leases"));
        let held = skill_studio_core::ports::acquire_exclusive(&guard, &scope).unwrap();

        fs_adapter.create_dir_all(&held, &scoped).unwrap();

        assert!(
            nested.is_dir(),
            "create_dir_all must create every missing ancestor directory, not return Ok \
             without creating anything"
        );
    }

    #[test]
    fn symlink_creates_a_real_link_pointing_at_the_target_or_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fs_adapter = RealFs::new();
        let scope = scope_for(dir.path());
        let target_path = dir.path().join("target.md");
        fs::write(&target_path, b"x").unwrap();
        let link_path = dir.path().join("link.md");
        let target = confine(&scope, &fs_adapter, &target_path).unwrap();
        let link = confine(&scope, &fs_adapter, &link_path).unwrap();

        let guard = crate::lease::FileLease::new(dir.path().join("leases"));
        let held = skill_studio_core::ports::acquire_exclusive(&guard, &scope).unwrap();

        fs_adapter.symlink(&held, &target, &link).unwrap();

        let read_back = fs::read_link(&link_path).unwrap();
        assert_eq!(
            read_back, target_path,
            "symlink must create a real link pointing at the target, not return Ok without \
             creating anything"
        );
    }

    /// `fsops_symlink` is the unguarded, journal-facing primitive used
    /// internally by `fsops`, distinct from the guarded `symlink` above.
    #[test]
    fn fsops_symlink_creates_a_real_link_or_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fs_adapter = RealFs::new();
        let target_path = dir.path().join("target.md");
        fs::write(&target_path, b"x").unwrap();
        let link_path = dir.path().join("link.md");

        fs_adapter.fsops_symlink(&target_path, &link_path).unwrap();

        let read_back = fs::read_link(&link_path).unwrap();
        assert_eq!(
            read_back, target_path,
            "fsops_symlink must create a real link pointing at the target, not return Ok \
             without creating anything"
        );
    }
}
