//! Ports: the traits adapters implement so the core can run anywhere.
//!
//! A port never decides policy. It moves bytes, tells the time, hands out
//! ids, holds leases, opens the history store, and reports notices.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::{DeploymentDto, Inventory};
pub use crate::error::LeaseBusy;
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventFilter, EventRecord, EventStatus};
use crate::harness::HarnessCatalog;
use crate::identity::{CorrelationId, DeploymentId, EventId, Fingerprint, PlanId, SkillName};
use crate::scope::{NormalizedScope, RuntimeScope};
use crate::snapshot::Revision;

/// Kind of a directory entry, without following links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// Regular file.
    File,
    /// Directory.
    Dir,
    /// Symbolic link (target may be missing).
    Symlink,
    /// Anything else (socket, device).
    Other,
}

/// `lstat` facts about one path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileFacts {
    /// Kind without following links.
    pub kind: FileKind,
    /// Size in bytes for files; `0` otherwise.
    pub len: u64,
    /// Last modification time, when the platform reports one.
    pub modified: Option<DateTime<Utc>>,
    /// Unix mode bits, when the platform reports them.
    pub mode: Option<u32>,
    /// Last status change time (ctime), when the platform reports one. Any
    /// write sets it to the current time, and user space cannot set it back.
    #[serde(default)]
    pub changed: Option<DateTime<Utc>>,
    /// Inode number, when the platform reports one.
    #[serde(default)]
    pub inode: Option<u64>,
}

/// One entry of a directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DirEntryFacts {
    /// File name (last component only).
    pub name: String,
    /// Kind without following links.
    pub kind: FileKind,
}

/// Whether a directory entry can be a skill folder: a directory or a
/// symlink (never a plain file), and not dot-prefixed. Shared by every root
/// reader (`ops::read_root_entries` and the plugin and harness readers)
/// so "what counts as a skill-shaped entry" has one definition.
pub(crate) fn is_skill_shaped_entry(entry: &DirEntryFacts) -> bool {
    matches!(entry.kind, FileKind::Dir | FileKind::Symlink) && !entry.name.starts_with('.')
}

/// A path proven to lie inside the scope.
///
/// Invariant: only [`confine`] builds one. Every write helper takes a
/// `ScopedPath`, so the core cannot write outside the home and the projects.
/// A real adapter writes through [`Self::root`] and [`Self::in_root`], not
/// through [`Self::as_path`], so a folder swapped for a link after
/// [`confine`] cannot move the write out of the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedPath {
    path: PathBuf,
    root: PathBuf,
    in_root: PathBuf,
}

impl ScopedPath {
    /// The confined path.
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    /// The scope root that holds the path's canonical parent.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The path relative to [`Self::root`], through the canonical parent
    /// that [`confine`] saw.
    pub fn in_root(&self) -> &Path {
        &self.in_root
    }
}

/// Proves that `path` lies under the scope home or one of its projects.
///
/// The check is lexical on the given path and on its parent's canonical
/// form, so a `..` segment or a link that escapes the scope is refused with
/// [`ErrorCode::InvalidRequest`].
pub fn confine(
    scope: &NormalizedScope,
    fs: &dyn ScopeFs,
    path: &Path,
) -> Result<ScopedPath, CoreError> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "path must be absolute without `..`",
        )
        .at(path));
    }
    let parent = path.parent().unwrap_or(path);
    let parent_canonical = fs
        .canonicalize(parent)
        .map_err(|e| CoreError::io(parent, e))?;
    let root = scope
        .root_holding(&parent_canonical)
        .filter(|_| scope.contains(path))
        .ok_or_else(|| {
            CoreError::new(ErrorCode::InvalidRequest, "path lies outside the scope").at(path)
        })?;
    let parent_in_root = parent_canonical.strip_prefix(root).unwrap_or(Path::new(""));
    let in_root = match path.file_name() {
        Some(leaf) => parent_in_root.join(leaf),
        None => parent_in_root.to_path_buf(),
    };
    Ok(ScopedPath {
        path: path.to_path_buf(),
        root: root.to_path_buf(),
        in_root,
    })
}

/// Binds a recorded physical file location. Undo can finish a removal after
/// the user has already removed its parent directory as well.
pub(crate) fn confine_recorded_file(
    scope: &NormalizedScope,
    fs: &dyn ScopeFs,
    path: &Path,
) -> Result<ScopedPath, CoreError> {
    let moved = || {
        CoreError::new(
            ErrorCode::DriftConflict,
            "The invocation file moved. Restore its original location before undoing this change.",
        )
        .at(path)
    };
    let root = scope.root_holding(path).ok_or_else(moved)?;
    let relative = path.strip_prefix(root).map_err(|_| moved())?;
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(moved());
    }
    for ancestor in path.ancestors() {
        match fs.symlink_metadata(ancestor) {
            Ok(facts) => {
                let expected = if ancestor == path {
                    FileKind::File
                } else {
                    FileKind::Dir
                };
                if facts.kind != expected
                    || fs
                        .canonicalize(ancestor)
                        .map_err(|e| CoreError::io(ancestor, e))?
                        != ancestor
                {
                    return Err(moved());
                }
                return Ok(ScopedPath {
                    path: path.into(),
                    root: root.into(),
                    in_root: relative.into(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && ancestor != root => {}
            Err(e) => return Err(CoreError::io(ancestor, e)),
        }
    }
    Err(moved())
}

/// [`confine`] for a file about to be rewritten in place: when `path` is a
/// link (a dotfiles repo linking `~/.claude/settings.json`), the link's
/// resolved file is confined and returned instead, so the write goes
/// through the link and the link survives. A dangling link is refused
/// rather than replaced by a regular file.
pub fn confine_write_through(
    scope: &NormalizedScope,
    fs: &dyn ScopeFs,
    path: &Path,
) -> Result<ScopedPath, CoreError> {
    confine(scope, fs, &resolve_config_link(fs, path)?)
}

/// The file a config path really names: `path` itself, or the file its
/// leaf link resolves to. An op that edits a config file reads, backs up,
/// writes, and fingerprints this path, so its undo restores the real file
/// rather than the link (whose backup would read back the edited bytes).
/// A dangling link is an [`ErrorCode::InvalidRequest`] error.
pub fn resolve_config_link(fs: &dyn ScopeFs, path: &Path) -> Result<PathBuf, CoreError> {
    let is_link = fs
        .symlink_metadata(path)
        .is_ok_and(|facts| facts.kind == FileKind::Symlink);
    if !is_link {
        return Ok(path.to_path_buf());
    }
    fs.canonicalize(path).map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "{} is a link to a file that does not exist; fix or remove the link first",
                path.display()
            ),
        )
        .at(path)
    })
}

/// Shared body for every [`ScopeFs::ancestor_holds`] implementation: walk
/// `start` and its ancestors via `fs.symlink_metadata`, one directory at a
/// time, stopping as soon as `dir.join(name)` resolves or the walk runs out
/// of parents. Never propagates a read error - a missing or unreadable
/// ancestor is the same as "does not hold `name`" - so the result is always
/// `Ok`. Bounding the walk to a scope is the caller's job: wrap `fs` in
/// [`ScopedReads`] first so a directory outside the scope reads as missing
/// rather than reaching the real adapter.
pub fn ancestor_holds(fs: &dyn ScopeFs, start: &Path, name: &str) -> std::io::Result<bool> {
    let mut dir = start.to_path_buf();
    loop {
        if fs.symlink_metadata(&dir.join(name)).is_ok() {
            return Ok(true);
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent.to_path_buf(),
            _ => return Ok(false),
        }
    }
}

/// A [`ScopeFs`] view over `inner` whose reads outside `scope` are reported
/// as missing.
///
/// [`ScopeFs`]'s read methods otherwise take plain, unchecked paths - see the
/// trait's own doc comment - so nothing stops a walk that climbs a path's
/// ancestors, like [`ScopeFs::ancestor_holds`], from reading real directories
/// above the scope's home or projects. Wrapping the adapter in `ScopedReads`
/// before such a walk is what makes it stop at the scope root instead of the
/// filesystem root.
pub struct ScopedReads<'a> {
    inner: &'a dyn ScopeFs,
    scope: &'a NormalizedScope,
}

impl<'a> ScopedReads<'a> {
    /// Wraps `inner`, confining every read to `scope`.
    pub fn new(inner: &'a dyn ScopeFs, scope: &'a NormalizedScope) -> Self {
        ScopedReads { inner, scope }
    }

    fn out_of_scope(_path: &Path) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::NotFound, "path lies outside the scope")
    }
}

impl ScopeFs for ScopedReads<'_> {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        self.inner.canonicalize(path)
    }
    fn symlink_metadata(&self, path: &Path) -> std::io::Result<FileFacts> {
        if !self.scope.contains(path) {
            return Err(Self::out_of_scope(path));
        }
        self.inner.symlink_metadata(path)
    }
    fn read_link(&self, path: &Path) -> std::io::Result<PathBuf> {
        self.inner.read_link(path)
    }
    fn visit_dir(&self, path: &Path, visit: &mut dyn FnMut(DirEntryFacts)) -> std::io::Result<()> {
        self.inner.visit_dir(path, visit)
    }
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntryFacts>> {
        self.inner.read_dir(path)
    }
    fn ancestor_holds(&self, start: &Path, name: &str) -> std::io::Result<bool> {
        ancestor_holds(self, start, name)
    }
    fn read_capped(&self, path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
        self.inner.read_capped(path, max_bytes)
    }
    fn open_file(&self, path: &Path) -> std::io::Result<OpenedFile> {
        self.inner.open_file(path)
    }
    fn read_prefix(&self, path: &Path, limit: u64) -> std::io::Result<(Vec<u8>, bool)> {
        self.inner.read_prefix(path, limit)
    }
    fn write_atomic(
        &self,
        guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> std::io::Result<()> {
        self.inner.write_atomic(guard, path, bytes)
    }
    fn rename(
        &self,
        guard: &ExclusiveGuard,
        from: &ScopedPath,
        to: &ScopedPath,
    ) -> std::io::Result<()> {
        self.inner.rename(guard, from, to)
    }
    fn remove_file(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> std::io::Result<()> {
        self.inner.remove_file(guard, path)
    }
    fn create_dir_all(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> std::io::Result<()> {
        self.inner.create_dir_all(guard, path)
    }
    fn symlink(
        &self,
        guard: &ExclusiveGuard,
        target: &ScopedPath,
        link: &ScopedPath,
    ) -> std::io::Result<()> {
        self.inner.symlink(guard, target, link)
    }
    fn symlink_relative(
        &self,
        guard: &ExclusiveGuard,
        target: &ScopedPath,
        relative_target: &Path,
        link: &ScopedPath,
    ) -> std::io::Result<()> {
        self.inner
            .symlink_relative(guard, target, relative_target, link)
    }
    fn fsops_device_inode(&self, path: &Path) -> std::io::Result<(u64, u64)> {
        self.inner.fsops_device_inode(path)
    }
    fn fsops_fsync_file(&self, path: &Path) -> std::io::Result<()> {
        self.inner.fsops_fsync_file(path)
    }
    fn fsops_fsync_dir(&self, path: &Path) -> std::io::Result<()> {
        self.inner.fsops_fsync_dir(path)
    }
    fn fsops_create_dir(&self, path: &Path) -> std::io::Result<()> {
        self.inner.fsops_create_dir(path)
    }
    fn fsops_write_new_file(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.inner.fsops_write_new_file(path, bytes)
    }
    fn fsops_write_new_file_with_mode(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: u32,
    ) -> std::io::Result<()> {
        self.inner.fsops_write_new_file_with_mode(path, bytes, mode)
    }
    fn fsops_rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.inner.fsops_rename(from, to)
    }
    fn fsops_rename_new(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.inner.fsops_rename_new(from, to)
    }
    fn fsops_symlink(&self, target: &Path, link: &Path) -> std::io::Result<()> {
        self.inner.fsops_symlink(target, link)
    }
    fn fsops_remove_dir(&self, path: &Path) -> std::io::Result<()> {
        self.inner.fsops_remove_dir(path)
    }
    fn fsops_remove_file(&self, path: &Path) -> std::io::Result<()> {
        self.inner.fsops_remove_file(path)
    }
    fn fsops_exchange(&self, a: &Path, b: &Path) -> std::io::Result<()> {
        self.inner.fsops_exchange(a, b)
    }
    fn fsops_bind_root(&self, root: &Path) -> std::io::Result<Option<Box<dyn ScopeFs + '_>>> {
        self.inner.fsops_bind_root(root)
    }
}

/// One opened file and its length from the same handle.
pub struct OpenedFile {
    /// Length used in the content fingerprint's framing.
    pub len: u64,
    /// The owned byte stream; real hosts do not buffer the whole file.
    pub reader: Box<dyn std::io::Read + Send>,
}

/// Filesystem access. Read calls take plain paths; write calls take a
/// [`ScopedPath`] and an [`ExclusiveGuard`].
pub trait ScopeFs: Send + Sync {
    /// Reads the latest `OpenCode` skill guidance in local session databases. A filesystem without
    /// a database reader supplies no sessions.
    fn opencode_guidance(
        &self,
        _home: &Path,
        _databases: Option<&[PathBuf]>,
        _project: Option<&Path>,
        _since: DateTime<Utc>,
        _limit: usize,
    ) -> Vec<crate::skill_sessions::ParsedSession> {
        Vec::new()
    }
    /// Resolves every symlink. Fails when the path does not exist.
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf>;
    /// `lstat` facts. Fails when the path does not exist.
    fn symlink_metadata(&self, path: &Path) -> std::io::Result<FileFacts>;
    /// Whether operations should model external writes on this preview overlay.
    fn is_dry_run(&self) -> bool {
        false
    }
    /// Checks whether this process may create or remove entries in a directory,
    /// without touching it. In-memory adapters have no operating-system ACLs.
    fn check_dir_write_access(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
    /// Checks whether this process may open an existing file for an in-place
    /// write, without touching it. Dotagents uses `writeFile` on manifests;
    /// [`Self::write_atomic`] only needs the parent directory. In-memory
    /// adapters have no operating-system ACLs.
    fn check_file_write_access(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
    /// Reads a symlink target without resolving it.
    fn read_link(&self, path: &Path) -> std::io::Result<PathBuf>;
    /// Lists a directory. Order is unspecified; callers sort.
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntryFacts>>;
    /// Visits entries without requiring a complete directory listing.
    fn visit_dir(&self, path: &Path, visit: &mut dyn FnMut(DirEntryFacts)) -> std::io::Result<()> {
        for entry in self.read_dir(path)? {
            visit(entry);
        }
        Ok(())
    }
    /// True when `start` or any ancestor of it inside the scope holds an entry
    /// named `name`. Walks up from `start` and stops at the scope root, so a
    /// repository outside the scope is not visible.
    fn ancestor_holds(&self, start: &Path, name: &str) -> std::io::Result<bool>;
    /// Reads at most `max_bytes`. A larger file is an error, not a truncation.
    fn read_capped(&self, path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>>;
    /// Opens a complete file for bounded-memory hashing. The default keeps
    /// fixture adapters compatible; real hosts return an operating-system file.
    fn open_file(&self, path: &Path) -> std::io::Result<OpenedFile> {
        let bytes = self.read_capped(path, u64::MAX)?;
        Ok(OpenedFile {
            len: bytes.len() as u64,
            reader: Box::new(std::io::Cursor::new(bytes)),
        })
    }
    /// Reads at most `limit` bytes and reports whether more bytes followed.
    /// Unlike [`Self::read_capped`], a file over the limit is not an error:
    /// the caller gets the first `limit` bytes and `true`.
    fn read_prefix(&self, path: &Path, limit: u64) -> std::io::Result<(Vec<u8>, bool)>;
    /// Writes `bytes` through a temp file and rename, keeping permissions.
    fn write_atomic(
        &self,
        guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> std::io::Result<()>;
    /// Overwrites an existing file the way `writeFile` does: needs the file
    /// itself writable, not the parent directory. Creates the file when it
    /// is missing (then the parent must be writable). Dotagents edits
    /// manifests this way; [`Self::write_atomic`] models Skill Studio's
    /// rename. The default uses [`Self::write_atomic`].
    fn write_in_place(
        &self,
        guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> std::io::Result<()> {
        self.write_atomic(guard, path, bytes)
    }
    /// Renames inside one filesystem.
    fn rename(
        &self,
        guard: &ExclusiveGuard,
        from: &ScopedPath,
        to: &ScopedPath,
    ) -> std::io::Result<()>;
    /// Removes a file or a symlink, never a directory.
    fn remove_file(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> std::io::Result<()>;
    /// Creates a directory and its parents.
    fn create_dir_all(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> std::io::Result<()>;
    /// Creates a symlink at `link` pointing to `target`.
    ///
    /// `target` is confined too: a link that points outside the scope would
    /// be a scope escape on the next scan, so the core never creates one.
    fn symlink(
        &self,
        guard: &ExclusiveGuard,
        target: &ScopedPath,
        link: &ScopedPath,
    ) -> std::io::Result<()>;
    /// Creates a symlink at `link` that stores `relative_target` (a path
    /// relative to `link`'s parent that resolves to `target`), the way the
    /// `skills` CLI writes its per-harness links. A relative link keeps
    /// working when the scope folder is moved or mounted at another path.
    /// The default stores `target` as is, for a fake filesystem that only
    /// needs the link to resolve.
    fn symlink_relative(
        &self,
        guard: &ExclusiveGuard,
        target: &ScopedPath,
        relative_target: &Path,
        link: &ScopedPath,
    ) -> std::io::Result<()> {
        let _ = relative_target;
        self.symlink(guard, target, link)
    }

    /// Device and inode of the entry at `path`, without following a final
    /// symlink. [`crate::fsops::Root`] rereads this before and after every
    /// step to prove the root it opened was not swapped for something else.
    fn fsops_device_inode(&self, path: &Path) -> std::io::Result<(u64, u64)>;
    /// Flushes a file's contents to durable storage.
    fn fsops_fsync_file(&self, path: &Path) -> std::io::Result<()>;
    /// Flushes a directory's own entry (its listing), so a create, rename,
    /// or removal inside it is durable, not only the thing it named.
    fn fsops_fsync_dir(&self, path: &Path) -> std::io::Result<()>;
    /// Hands a folder's listing to the drive, which on macOS may still hold
    /// it in memory that a power cut clears. It is durable only after a later
    /// [`Self::fsops_fsync_file`] or [`Self::fsops_fsync_dir`] on the same
    /// drive returns, so call one before anything refers to it. The default
    /// flushes in full.
    fn fsops_write_out_dir(&self, path: &Path) -> std::io::Result<()> {
        self.fsops_fsync_dir(path)
    }
    /// Writes a brand-new file and hands it to the drive, with the limits of
    /// [`Self::fsops_write_out_dir`]. `mode` as in
    /// [`Self::fsops_write_new_file_with_mode`]; `None` leaves it to the umask.
    fn fsops_write_out_new_file(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> std::io::Result<()> {
        match mode {
            Some(mode) => self.fsops_write_new_file_with_mode(path, bytes, mode)?,
            None => self.fsops_write_new_file(path, bytes)?,
        }
        self.fsops_fsync_file(path)
    }
    /// Creates one directory. Fails when the parent does not already exist,
    /// unlike [`Self::create_dir_all`].
    fn fsops_create_dir(&self, path: &Path) -> std::io::Result<()>;
    /// Writes a brand-new file (fails if one already exists at `path`).
    /// [`crate::fsops::stage`] uses this to populate a staged folder that
    /// nothing else can see yet; the visible write path is
    /// [`crate::fsops::write_file`], which goes through a temp name and a
    /// rename instead.
    fn fsops_write_new_file(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()>;
    /// [`Self::fsops_write_new_file`] that leaves the file with exactly the
    /// `mode` permission bits, whatever the process umask is.
    fn fsops_write_new_file_with_mode(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: u32,
    ) -> std::io::Result<()>;
    /// Gives a folder exactly the `mode` permission bits. The owner keeps full
    /// access, or nothing could be written in the folder or delete it later.
    /// The default keeps no permissions, for an in-memory fake.
    fn fsops_set_dir_mode(&self, path: &Path, mode: u32) -> std::io::Result<()> {
        let _ = (path, mode);
        Ok(())
    }
    /// Sets the modification date of a file or folder. Undo gives a folder its
    /// old dates back, because a file newer than its install counts as a local
    /// edit. The default keeps no dates, for an in-memory fake.
    fn fsops_set_modified(&self, path: &Path, modified: DateTime<Utc>) -> std::io::Result<()> {
        let _ = (path, modified);
        Ok(())
    }
    /// Renames within one filesystem, confined by the caller's own
    /// [`crate::fsops::Root`] rather than a [`ScopedPath`].
    fn fsops_rename(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// Atomically move an entry only if the destination is absent.
    fn fsops_rename_new(&self, _from: &Path, _to: &Path) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    /// Creates a symlink at `link` pointing at `target`, confined by the
    /// caller's own [`crate::fsops::Root`] rather than a [`ScopedPath`].
    fn fsops_symlink(&self, target: &Path, link: &Path) -> std::io::Result<()>;
    /// Removes an empty directory.
    fn fsops_remove_dir(&self, path: &Path) -> std::io::Result<()>;
    /// Removes a file or a symlink, never a directory.
    fn fsops_remove_file(&self, path: &Path) -> std::io::Result<()>;
    /// Atomically exchanges the entries at `a` and `b`: after this call,
    /// `a` holds what `b` held and `b` holds what `a` held. Both must
    /// already exist. [`crate::fsops::swap`] uses this as its one
    /// crash-critical step, so a process that dies mid-swap leaves the
    /// filesystem showing either the pre-swap or the post-swap pairing,
    /// never a folder that exists at neither or both names.
    fn fsops_exchange(&self, a: &Path, b: &Path) -> std::io::Result<()>;
    /// A view whose `fsops_*` writes stay inside `root`, even when a folder
    /// under it becomes a link after [`crate::fsops::Root::confine`] checked
    /// it. A write that would leave `root` fails. [`crate::fsops::Root`]
    /// sends its writes here. `None` sends them to `self`: only for an
    /// in-memory fake, or a test wrapper that must see each write. A
    /// wrapper over a real filesystem forwards this to its inner one.
    fn fsops_bind_root(&self, root: &Path) -> std::io::Result<Option<Box<dyn ScopeFs + '_>>>;
    /// Opens the folder at `path`, an absolute path with no link in it, one
    /// folder at a time from `/`, and refuses a link at any step: the
    /// handle holds the folder the path names, never one a link points to.
    /// Fails with `NotADirectory` when a step is a link or not a folder.
    /// `None`: this port cannot hold folders open (an in-memory fake).
    fn fsops_open_dir(&self, path: &Path) -> std::io::Result<Option<Box<dyn DirHandle>>> {
        let _ = path;
        Ok(None)
    }
}

/// One folder held open ([`ScopeFs::fsops_open_dir`]). Every call resolves
/// names against the handle, never against a path, so a folder renamed or
/// swapped for a link after the open cannot redirect a read or a write. A
/// name is one path component.
pub trait DirHandle {
    /// Device and inode of the folder.
    fn identity(&self) -> std::io::Result<(u64, u64)>;
    /// The folder's entries, each kind as it is: a link is a link.
    fn entries(&self) -> std::io::Result<Vec<DirEntryFacts>>;
    /// Opens the entry `name`, which must be a folder now: a link or a file
    /// fails with `NotADirectory`, so a kind read from [`Self::entries`]
    /// cannot go stale between the listing and the open.
    fn open_dir(&self, name: &str) -> std::io::Result<Box<dyn DirHandle>>;
    /// Reads the entry `name`, which must be a regular file now: a link, a
    /// folder or a device fails with `InvalidInput`. A file over
    /// `max_bytes` fails with `InvalidData`. Returns the bytes and the
    /// permission bits.
    fn read_file(&self, name: &str, max_bytes: u64) -> std::io::Result<(Vec<u8>, u32)>;
    /// The kind of the entry `name`, without following a link.
    fn kind(&self, name: &str) -> std::io::Result<FileKind>;
    /// The target of the link `name`, as written in the link. An entry that
    /// is not a link fails with `InvalidInput`.
    fn read_link(&self, name: &str) -> std::io::Result<PathBuf>;
    /// Creates the folder `name` and opens it.
    fn create_dir(&self, name: &str) -> std::io::Result<Box<dyn DirHandle>>;
    /// Creates the file `name`, failing when anything is there, even a
    /// link, and writes `bytes` with exactly the `mode` permission bits. Any
    /// failure but `AlreadyExists` may leave a created, partial file.
    fn write_new_file(&self, name: &str, bytes: &[u8], mode: u32) -> std::io::Result<()>;
}

/// Finds the projects a scope covers under [`ProjectSelection::Discover`].
///
/// The desktop reads harness session stores (Claude Code `~/.claude/projects`
/// transcripts) to find them; the CLI may read a preference file instead.
/// The port returns candidate paths only. [`NormalizedScope::normalize_with_discovery`]
/// canonicalizes them, drops the ones that no longer exist, removes the
/// excluded ones, and refuses the home itself.
///
/// [`ProjectSelection::Discover`]: crate::scope::ProjectSelection::Discover
pub trait ProjectDiscovery: Send + Sync {
    /// Absolute candidate project paths for the home at `home_root`. Order
    /// does not matter; the scope sorts them.
    fn discover_projects(&self, home_root: &Path) -> Result<Vec<PathBuf>, CoreError>;
}

/// Resolves an executable name on the adapter's `PATH`.
///
/// The core never reads `PATH` itself. `capabilities` uses this port for
/// harness runner binaries and for the tools an installer needs (`npx`,
/// `dotagents`, `gh`).
pub trait ToolLookup: Send + Sync {
    /// Absolute path of `name`, or `None` when it is not on `PATH`.
    fn find_binary(&self, name: &str) -> Option<PathBuf>;
    /// Whether the resolved invocation path belongs to the probed PATH. Unknown for custom ports.
    fn binary_on_path(&self, _path: &Path) -> Option<bool> {
        None
    }
}

/// Wall clock and monotonic time.
pub trait Clock: Send + Sync {
    /// Current UTC time.
    fn now(&self) -> DateTime<Utc>;
    /// Time since an arbitrary fixed point; used for timings and budgets.
    fn monotonic(&self) -> Duration;
}

/// Source of fresh ids.
pub trait IdSource: Send + Sync {
    /// A new event id. Must sort after every id returned before.
    fn next_event_id(&self) -> EventId;
}

/// One lease key: a canonical physical root.
///
/// Invariant: the lease file lives under the adapter-supplied lease root,
/// never inside a user project. Keys are acquired in sorted order.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct LeaseKey {
    /// Canonical path of the root.
    pub canonical_root: PathBuf,
}

/// Lease mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LeaseMode {
    /// Many readers.
    Shared,
    /// One writer.
    Exclusive,
}

/// A held lease. Dropping it releases the lease.
pub trait LeaseHandle: Send {
    /// Keys this handle holds.
    fn keys(&self) -> &[LeaseKey];
    /// Mode this handle holds.
    fn mode(&self) -> LeaseMode;
}

/// Proof that a shared lease is held for the whole scope.
pub struct SharedGuard(Box<dyn LeaseHandle>);

impl SharedGuard {
    /// Keys the guard holds.
    pub fn keys(&self) -> &[LeaseKey] {
        self.0.keys()
    }
}

/// Proof that an exclusive lease is held for the whole scope.
///
/// Invariant: every write helper and every history append takes a reference
/// to one of these, so no write happens without the lease.
pub struct ExclusiveGuard(Box<dyn LeaseHandle>);

impl ExclusiveGuard {
    /// Keys the guard holds.
    pub fn keys(&self) -> &[LeaseKey] {
        self.0.keys()
    }

    /// Wraps an already-held exclusive [`LeaseHandle`] as proof-of-lease,
    /// without acquiring a new one. For a caller that took its own exclusive
    /// lease over a root through a different entry point (e.g. the desktop's
    /// `WriteLease`) and then needs to call a core write helper that expects
    /// this type - advisory locks don't nest within one process, so a second
    /// `acquire` on the same root would report the caller's own lease as
    /// busy.
    pub fn from_handle(handle: Box<dyn LeaseHandle>) -> Self {
        ExclusiveGuard(handle)
    }
}

/// Acquires and releases leases.
pub trait LeaseProvider: Send + Sync {
    /// Acquires `keys` in the given order, waiting at most `wait`.
    /// Fails with [`ErrorCode::ScopeBusy`] when the budget runs out, with
    /// [`LeaseBusy`] attached through [`CoreError::with_busy`] naming the
    /// current holder's pid and how long it has held the lease.
    fn acquire(
        &self,
        keys: &[LeaseKey],
        mode: LeaseMode,
        wait: Duration,
    ) -> Result<Box<dyn LeaseHandle>, CoreError>;
}

/// Acquires a shared lease over every root of the scope.
pub fn acquire_shared(
    leases: &dyn LeaseProvider,
    scope: &NormalizedScope,
) -> Result<SharedGuard, CoreError> {
    let keys = scope.lease_keys();
    let handle = leases.acquire(&keys, LeaseMode::Shared, scope.raw.read_timeout())?;
    Ok(SharedGuard(handle))
}

/// Acquires an exclusive lease over every root of the scope.
pub fn acquire_exclusive(
    leases: &dyn LeaseProvider,
    scope: &NormalizedScope,
) -> Result<ExclusiveGuard, CoreError> {
    let keys = scope.lease_keys();
    let handle = leases.acquire(&keys, LeaseMode::Exclusive, scope.raw.write_timeout())?;
    Ok(ExclusiveGuard(handle))
}

/// How an operation wants the history store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HistoryAccess {
    /// Open an existing database read-only. Never creates it or changes its schema or journal mode.
    ReadIfExists,
    /// Inspect without writing database sidecars; a busy WAL may be skipped.
    Inspect,
    /// Open or create. Requires an exclusive guard at the call site.
    ReadWrite,
}

/// Opens the history store for a scope.
pub trait HistoryOpener: Send + Sync {
    /// Holds the history format guard before any mutation lease can write files.
    fn guard_data_folder(&self) -> Result<Box<dyn Send>, CoreError> {
        Ok(Box::new(()))
    }

    /// Checks history compatibility without creating or migrating history.
    fn guard_read_data_folder(&self) -> Result<Box<dyn Send>, CoreError> {
        self.guard_data_folder()
    }

    /// Returns `None` for [`HistoryAccess::ReadIfExists`] when no store exists.
    fn open(
        &self,
        scope: &NormalizedScope,
        access: HistoryAccess,
    ) -> Result<Option<Box<dyn HistoryStore>>, CoreError>;
}

/// A target's revert claim that no finished restore holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRestoreClaim {
    /// The id in the target's `reverted_by`: a restore row that did not
    /// finish, or an id that names no row.
    pub restore: EventId,
    /// The row the restore was undoing.
    pub target: EventId,
    /// The target's raw `kind` column.
    pub target_kind: String,
}

/// An agent skills folder that once linked the whole shared skills folder
/// and was converted into a real folder of one link per skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertedRoot {
    /// The agent skills folder.
    pub root: PathBuf,
    /// The agent that reads it.
    pub harness: String,
    /// The shared skills folder its links point into.
    pub shared_root: PathBuf,
    /// The conversion event that created this record.
    pub created_by: Option<String>,
}

fn converted_root_unsupported() -> CoreError {
    CoreError::new(
        ErrorCode::Unsupported,
        "The selected history store cannot record converted agent folders",
    )
}

/// One bounded doctor history page entry.
pub struct DoctorHistoryRow {
    /// `SQLite` traversal key, independent of event time.
    pub rowid: i64,
    /// Event creation time.
    pub ts: chrono::DateTime<chrono::Utc>,
    /// Recorded paths and creation times.
    pub payload: serde_json::Value,
    /// Inverse paths.
    pub inverse: Option<serde_json::Value>,
}

/// The append-only event log and its backups.
///
/// Invariant: the store does not decide recovery. Startup recovery lives in
/// [`crate::events::recover_interrupted`] and takes the exclusive guard.
pub trait HistoryStore: Send {
    /// Pending identifiers only, in rowid order, at most 256 rows.
    fn doctor_pending(&self, _after: i64) -> Result<Vec<(i64, String, String)>, CoreError> {
        Err(CoreError::new(
            crate::error::ErrorCode::Unsupported,
            "The selected history store cannot check pending Activity changes",
        ))
    }
    /// Retention records in rowid order, at most 256 rows.
    fn doctor_retention(&self, _after: i64) -> Result<Vec<DoctorHistoryRow>, CoreError> {
        Err(CoreError::new(
            crate::error::ErrorCode::Unsupported,
            "The selected history store cannot check Activity backup retention",
        ))
    }

    /// Lists events, newest first, honoring the filter.
    fn list(&self, filter: &EventFilter) -> Result<Vec<EventRecord>, CoreError>;
    /// The rows of one group, newest first.
    fn group(
        &self,
        group: crate::events::RowGroup,
        id: &EventId,
    ) -> Result<Vec<EventRecord>, CoreError> {
        const PAGE: u32 = 500;
        let mut rows = Vec::new();
        let mut after = None;
        loop {
            let page = self.list(&EventFilter {
                skill: None,
                limit: PAGE,
                after,
                changes_only: false,
            })?;
            let full = page.len() as u32 == PAGE;
            after = page.last().map(|row| row.id.clone());
            // The group's id sorts before every row of the group.
            let older = page.iter().any(|row| row.id <= *id);
            rows.extend(
                page.into_iter()
                    .filter(|row| row.payload[group.key()].as_str() == Some(&id.0)),
            );
            if older || !full {
                return Ok(rows);
            }
        }
    }
    /// Reads one event.
    fn get(&self, id: &EventId) -> Result<Option<EventRecord>, CoreError>;
    /// Copies `paths` into the backup directory for `id` and returns the
    /// manifest. Runs before the row exists.
    fn backup_paths(
        &mut self,
        guard: &ExclusiveGuard,
        id: &EventId,
        paths: &[PathBuf],
    ) -> Result<crate::events::BackupManifest, CoreError>;
    /// Names the command that every later [`Self::record`] belongs to. A
    /// store that keeps no history may ignore it.
    fn set_command(&mut self, _command: EventId) {}
    /// Inserts a `pending` row.
    fn record(
        &mut self,
        guard: &ExclusiveGuard,
        id: &EventId,
        draft: &EventDraft,
    ) -> Result<(), CoreError>;
    /// Deletes a row that is still `pending` and whose write did not start.
    /// A row in any other state is left as it is, and this returns an error.
    fn forget_pending(&mut self, _guard: &ExclusiveGuard, _id: &EventId) -> Result<(), CoreError> {
        Err(CoreError::new(
            crate::error::ErrorCode::Unsupported,
            "The selected history store cannot drop a pending Activity row",
        ))
    }
    /// Sets the final status and the post-mutation fingerprint.
    fn finish(
        &mut self,
        guard: &ExclusiveGuard,
        id: &EventId,
        status: EventStatus,
        post_fingerprint: Option<Fingerprint>,
    ) -> Result<(), CoreError>;
    /// Compare-and-set claim of `target.reverted_by`. Returns `false` when
    /// another restore already claimed it.
    fn claim_revert(
        &mut self,
        guard: &ExclusiveGuard,
        target: &EventId,
        by: &EventId,
    ) -> Result<bool, CoreError>;
    /// Compare-and-set release of `target.reverted_by`, clearing it only when
    /// it still holds `restore`. Returns `false` when it holds anything else.
    /// A restore that claims the target and then fails before mutating calls
    /// this so the event stays revertible.
    fn release_revert(
        &mut self,
        guard: &ExclusiveGuard,
        target: &EventId,
        restore: &EventId,
    ) -> Result<bool, CoreError>;
    /// Rows still `pending`; only a crash leaves one behind.
    fn pending(&self) -> Result<Vec<EventRecord>, CoreError>;
    /// Marks that no finished undo holds: the row named in `reverted_by`
    /// does not exist, or it is a `restore` row that is not `done`. A crash,
    /// an older desktop build that claimed before it recorded, or a release
    /// that failed before `finish(Failed)` can leave one behind. A mark held
    /// by any other kind of row, such as an `unpark` on its park row, is not
    /// listed. Reads only the ids and the target kind, so a row whose other
    /// columns an older build wrote still lists.
    fn held_restore_claims(&self) -> Result<Vec<HeldRestoreClaim>, CoreError>;
    /// Selects a prior desktop backup for reading if the event has no shared
    /// backup. Held for this restore and excluded from retention.
    fn bind_original_backup(&mut self, _event: &EventRecord) -> Result<bool, CoreError> {
        Ok(false)
    }

    /// Reads back the manifest a prior [`Self::backup_paths`] call wrote for
    /// `backup_dir` (an [`EventRecord::backup_dir`] value). A restore uses
    /// this to find, for the path it is putting back, whether the backup
    /// holds bytes or recorded the path as absent, and the relative name to
    /// pass to [`Self::read_backup_bytes`].
    fn read_manifest(&self, backup_dir: &str) -> Result<crate::events::BackupManifest, CoreError>;
    /// Reads the bytes stored at `relative` inside `backup_dir`, as named by
    /// a present [`crate::events::BackupEntry::relative`] from
    /// [`Self::read_manifest`]. Never called for an absent entry.
    fn read_backup_bytes(&self, backup_dir: &str, relative: &str) -> Result<Vec<u8>, CoreError>;
    /// Lists every regular file under `relative` inside `backup_dir`
    /// (recursively, paths relative to `relative` itself) with its bytes and
    /// permission bits. Used only when [`Self::read_manifest`] names a
    /// directory entry: a restore of a directory reads the whole subtree
    /// this way and replays it with [`crate::fsops::stage_files`]. A symlink
    /// inside the backed-up tree is listed as its target, with
    /// [`crate::fsops::LINK_MODE`].
    fn read_backup_files(
        &self,
        backup_dir: &str,
        relative: &str,
    ) -> Result<Vec<crate::fsops::StageFile>, CoreError>;
    /// The date of each file and folder of a backed-up folder, a folder after
    /// what is in it. The default has none, for a store that keeps no files.
    fn backup_dates(
        &self,
        backup_dir: &str,
        relative: &str,
    ) -> Result<Vec<crate::events::BackupDate>, CoreError> {
        let _ = (backup_dir, relative);
        Ok(Vec::new())
    }
    /// Expires completed backups under the write lease and resumes pending
    /// physical deletion. History rows remain with an explicit expiry marker.
    fn retain_backups(
        &mut self,
        _guard: &ExclusiveGuard,
        _now: DateTime<Utc>,
        _scope: crate::backup_retention::BackupRetentionScope,
    ) -> Result<(), CoreError> {
        Ok(())
    }
    /// Merges `patch`'s top-level keys into an already-recorded event's
    /// payload, leaving every other key as-is. For best-effort follow-up
    /// work a mutation performs after its own row already exists (e.g.
    /// `restore_event` recording that putting back a `.skill-lock.json` row
    /// failed) that must not turn an otherwise-successful mutation into a
    /// failure just to report it. The default no-op is fine for a host that
    /// never calls it.
    fn patch_payload(
        &mut self,
        _guard: &ExclusiveGuard,
        _id: &EventId,
        _patch: serde_json::Value,
    ) -> Result<(), CoreError> {
        Ok(())
    }
    /// Rows of these kinds left `interrupted`, oldest first, that recovery
    /// retries on every write.
    fn interrupted_of_kinds(
        &self,
        _kinds: &[crate::events::EventKind],
    ) -> Result<Vec<EventRecord>, CoreError> {
        Ok(Vec::new())
    }
    /// Rows of `kind` not undone and not failed, newest first.
    fn active_of_kind(
        &self,
        _kind: crate::events::EventKind,
    ) -> Result<Vec<EventRecord>, CoreError> {
        Ok(Vec::new())
    }
    /// The converted-folder record for `root`, if any.
    fn converted_root(&self, _root: &Path) -> Result<Option<ConvertedRoot>, CoreError> {
        Ok(None)
    }
    /// Every converted-folder record.
    fn converted_roots(&self) -> Result<Vec<ConvertedRoot>, CoreError> {
        Ok(Vec::new())
    }
    /// Records (or replaces) the converted-folder record for `root`.
    fn register_converted_root(
        &mut self,
        _guard: &ExclusiveGuard,
        _record: &ConvertedRoot,
    ) -> Result<(), CoreError> {
        Err(converted_root_unsupported())
    }
    /// Drops the converted-folder record for `root` and its turned-off skills.
    fn unregister_converted_root(
        &mut self,
        _guard: &ExclusiveGuard,
        _root: &Path,
    ) -> Result<(), CoreError> {
        Err(converted_root_unsupported())
    }
    /// Retire the original conversion and finish its Undo together. The
    /// imported folder has already stopped maintaining individual links.
    fn finish_conversion_undo(
        &mut self,
        _guard: &ExclusiveGuard,
        _id: &EventId,
        _conversion: &EventId,
        _root: &Path,
        _before_commit: &dyn Fn() -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        Err(converted_root_unsupported())
    }
    /// Marks one skill turned off (or on) inside a converted folder.
    fn set_converted_skill_off(
        &mut self,
        _guard: &ExclusiveGuard,
        _root: &Path,
        _skill: &str,
        _off: bool,
    ) -> Result<(), CoreError> {
        Err(converted_root_unsupported())
    }
    /// Finishes `id` as done and marks `skill` off or on in one commit.
    /// `before_commit` runs after both changes are staged. If it returns an
    /// error, neither is kept. A crash cannot leave the skill's off mark
    /// changed while `id` is still unfinished. Stores that cannot keep both
    /// writes in one commit must leave this default, which refuses.
    fn finish_setting_converted_skill_off(
        &mut self,
        _guard: &ExclusiveGuard,
        _id: &EventId,
        _root: &Path,
        _skill: &str,
        _off: bool,
        _before_commit: &dyn Fn() -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        Err(converted_root_unsupported())
    }
    /// The skills turned off inside the converted folder `root`.
    fn converted_skills_off(&self, _root: &Path) -> Result<Vec<String>, CoreError> {
        Ok(Vec::new())
    }
    /// [`Self::patch_payload`] for the event's inverse: an op records its
    /// inverse before the first write (journal first) and fills in what only
    /// the write can know, such as the fingerprint of each folder it wrote.
    fn patch_inverse(
        &mut self,
        _guard: &ExclusiveGuard,
        _id: &EventId,
        _patch: serde_json::Value,
    ) -> Result<(), CoreError> {
        Ok(())
    }
}

/// Lifecycle state of one journal plan.
///
/// Invariant: a row starts `Pending` (written before the plan's first step)
/// and ends `Done`, `Failed`, `Reversed`, or `Dropped`; `Interrupted` and
/// `Reversed` are the only states [`crate::journal::reconcile`] ever writes,
/// and only for a row it found still `Pending` at startup - `Reversed` when
/// it could undo every recorded step, `Interrupted` when undoing one failed.
/// Only `recovery drop` writes `Dropped`, and only over `Interrupted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    /// The manifest and plan are durable; steps have not all run yet.
    Pending,
    /// Every step ran; the mutation is durable.
    Done,
    /// Found `Pending` at startup with no step recorded, so there was
    /// nothing to undo.
    Failed,
    /// Found `Pending` at startup and every recorded step was undone, in
    /// reverse order, through [`ScopeFs`].
    Reversed,
    /// Found `Pending` at startup - the process died mid-plan - and
    /// undoing at least one recorded step hit an I/O error, so the plan's
    /// on-disk state cannot be trusted as either the pre-plan or the
    /// post-plan shape.
    Interrupted,
    /// The person gave up an `Interrupted` plan. Recovery no longer retries
    /// it, and its files stay as the last attempt left them.
    Dropped,
    /// A status that a newer build wrote and this build does not know.
    /// This build leaves such a plan alone: it does not count it as open,
    /// does not settle or recover it, and keeps its backups, so a journal
    /// from a newer build never blocks writes here.
    #[serde(other)]
    Unknown,
}

impl PlanStatus {
    /// Pending plans may settle. Interrupted recovery may retry and remain
    /// interrupted or finish reversed/failed. Completed plans never reopen.
    pub fn settle(self, to: PlanStatus) -> Result<PlanStatus, CoreError> {
        match (self, to) {
            (_, PlanStatus::Pending) => Err(CoreError::new(
                ErrorCode::Internal,
                "Recovery could not finish a plan with pending status",
            )),
            (_, PlanStatus::Unknown) => Err(CoreError::new(
                ErrorCode::Internal,
                "Recovery could not finish a plan with an unknown status",
            )),
            (PlanStatus::Pending, PlanStatus::Dropped) => Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "only an interrupted plan can be dropped",
            )),
            (PlanStatus::Pending, to) => Ok(to),
            (
                PlanStatus::Interrupted,
                PlanStatus::Reversed
                | PlanStatus::Failed
                | PlanStatus::Interrupted
                | PlanStatus::Dropped,
            ) => Ok(to),
            (from, to) => Err(CoreError::new(
                ErrorCode::Internal,
                format!("a plan already {from:?} cannot become {to:?}"),
            )),
        }
    }
}

/// One `fsops` primitive call recorded against a plan, in the order it ran,
/// carrying whatever [`crate::journal::reconcile`] needs to undo it.
///
/// Every path here is absolute (already resolved by [`crate::fsops::Root`]),
/// not relative to the plan's root, so reversal never has to re-derive it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "primitive", rename_all = "snake_case")]
pub enum PlanStep {
    /// [`crate::fsops::stage`] built a folder under a temp name that
    /// nothing else can see yet. Reverse: remove it - nothing else has
    /// touched it.
    Stage {
        /// The staged folder's temp path.
        staged: PathBuf,
    },
    /// [`crate::fsops::swap`] is about to make `path` show the staged
    /// folder. Recorded before the exchange runs, so every field here is
    /// chosen up front rather than discovered after the fact.
    Swap {
        /// The path that is being swapped into place.
        path: PathBuf,
        /// The staged folder's temp path (the other side of the exchange).
        /// Reversal compares `path`'s current device/inode against
        /// `staged_binding` to tell whether the exchange itself landed,
        /// since a rename/exchange preserves a directory's identity across
        /// a name change.
        staged: PathBuf,
        /// `staged`'s device and inode, captured right before the exchange
        /// - the identity `path` will carry once the exchange lands.
        staged_binding: (u64, u64),
        /// Where `swap` intends to move the folder that sits at `path`
        /// before the exchange, when one is there - `swap` never deletes
        /// it, only relocates it inside the root, so reversal restores from
        /// here rather than a byte-level journal backup. `None` when `path`
        /// does not exist yet (`swap` will create it fresh); reversal then
        /// removes what is at `path` once the exchange has landed.
        quarantined: Option<PathBuf>,
        /// A quarantine parent this step creates and removes on reversal.
        #[serde(default)]
        created_quarantine_dir: Option<PathBuf>,
    },
    /// [`crate::fsops::link`] is about to create or replace a symlink at
    /// `path`. Recorded before the rename that makes it visible.
    Link {
        /// The link's path.
        path: PathBuf,
        /// The target the new symlink will point at once the rename lands.
        /// Reversal compares the live link against this to tell whether
        /// the rename landed.
        target: PathBuf,
        /// What `path` pointed at before this step, when it already
        /// existed as a symlink. `None` when nothing was there.
        previous_target: Option<PathBuf>,
        /// Exact forward and recovery temp name, recorded before creation.
        #[serde(default)]
        temporary: Option<PathBuf>,
    },
    /// [`crate::fsops::write_file`] wrote `path`.
    WriteFile {
        /// The written path.
        path: PathBuf,
        /// The journal-held backup of `path`'s pre-write bytes, when
        /// something was there before this step - written via
        /// [`Journal::write_backup`], read back via [`Journal::read_backup`].
        /// `None` when the file was newly created; reversal then removes
        /// it.
        backup: Option<PlanBackupEntry>,
        /// Exact forward and recovery temp name, recorded before creation.
        #[serde(default)]
        temporary: Option<PathBuf>,
        /// Original raw symlink target, when the write replaced a link.
        #[serde(default)]
        previous_link: Option<PathBuf>,
        /// Original permission bits for a replaced regular file.
        #[serde(default)]
        previous_mode: Option<u32>,
        /// Only these replacement bytes belong to this write during reversal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        written: Option<Fingerprint>,
    },
}

impl PlanStep {
    /// The `fsops` primitive's name, for logs and test assertions.
    pub fn primitive_name(&self) -> &'static str {
        match self {
            PlanStep::Stage { .. } => "stage",
            PlanStep::Swap { .. } => "swap",
            PlanStep::Link { .. } => "link",
            PlanStep::WriteFile { .. } => "write_file",
        }
    }
}

/// One path a plan backed up before mutating it, so trimming can reclaim
/// the bytes without touching the plan row itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanBackupEntry {
    /// Original absolute path the backup preserves.
    pub original: PathBuf,
    /// Path of the backed-up bytes, relative to the plan's backup directory.
    pub relative: String,
    /// Size of the backed-up bytes, for quota accounting.
    pub bytes: u64,
}

/// A plan the journal tracks from before its first step to its last.
///
/// Invariant: `steps` only ever grows by append, in the order the steps
/// ran; nothing removes an entry once recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanRecord {
    /// Id, sorting in creation order.
    pub id: PlanId,
    /// When the plan was begun.
    pub created_at: DateTime<Utc>,
    /// Short label naming the operation the plan belongs to, for a person
    /// reading the interrupted list.
    pub label: String,
    /// The `fsops` root the plan's steps run under.
    pub root: PathBuf,
    /// Paths backed up before the plan's mutation, oldest first.
    pub backups: Vec<PlanBackupEntry>,
    /// Backups durably expired before their bytes are removed. The list also
    /// lets startup retry a deletion interrupted after this record landed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expired_backups: Vec<String>,
    /// Steps recorded so far, in the order they ran.
    pub steps: Vec<PlanStep>,
    /// Current status.
    pub status: PlanStatus,
    /// Recovery runs that failed to undo this plan.
    #[serde(default)]
    pub recovery_attempts: u32,
    /// What the last failed recovery run hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_error: Option<String>,
}

/// The crash-safety journal every `fsops` primitive call records against.
///
/// Invariant: [`Self::begin`] writes the backup manifest, then the plan
/// itself, both fsynced, before returning - nothing a caller does after a
/// successful `begin` can be an unrecorded "first step". [`Self::all`]
/// never filters or deletes a row; reconciliation and backup trimming both
/// read every plan the journal has ever begun.
///
/// Only `Send`, not `Sync`: nothing in this workspace stores a `dyn Journal`
/// behind an `Arc` or sends `&dyn Journal` across a thread boundary - a plan
/// is always begun, stepped, and finished from the single thread that holds
/// the `ExclusiveGuard` for its lease.
pub trait Journal: Send {
    /// Durably records `plan` (`status` must be [`PlanStatus::Pending`])
    /// before the caller's first `fsops` step runs.
    fn begin(&self, guard: &ExclusiveGuard, plan: &PlanRecord) -> Result<(), CoreError>;
    /// Appends one step to a plan [`Self::begin`] already recorded.
    fn record_step(
        &self,
        guard: &ExclusiveGuard,
        id: &PlanId,
        step: PlanStep,
    ) -> Result<(), CoreError>;
    /// Sets a plan's final status. Never called with [`PlanStatus::Pending`].
    fn finish(
        &self,
        guard: &ExclusiveGuard,
        id: &PlanId,
        status: PlanStatus,
    ) -> Result<(), CoreError>;
    /// Marks a plan `Interrupted` after a failed recovery run, counts the
    /// run, and keeps `error` for the person who must decide what to do.
    fn record_recovery_failure(
        &self,
        guard: &ExclusiveGuard,
        id: &PlanId,
        error: &str,
    ) -> Result<(), CoreError>;
    /// Every plan the journal holds, oldest first. Never filtered.
    fn all(&self) -> Result<Vec<PlanRecord>, CoreError>;
    /// Visits one plan at a time for inspection.
    fn visit(&self, visit: &mut dyn FnMut(PlanRecord)) -> Result<(), CoreError> {
        for plan in self.all()? {
            visit(plan);
        }
        Ok(())
    }

    /// Rows awaiting recovery, Pending or Interrupted, oldest first.
    fn pending(&self) -> Result<Vec<PlanRecord>, CoreError>;
    /// Removes one backup's bytes from disk. Never touches the plan row;
    /// used only by [`crate::journal::trim_backups`].
    fn remove_backup(
        &self,
        guard: &ExclusiveGuard,
        id: &PlanId,
        relative: &str,
    ) -> Result<(), CoreError>;
    /// Durably stores `bytes` as plan `id`'s backup named `relative`, for a
    /// [`PlanStep::WriteFile`] step to point [`PlanBackupEntry::relative`]
    /// at. Written before the mutation it backs up.
    fn write_backup(
        &self,
        guard: &ExclusiveGuard,
        id: &PlanId,
        relative: &str,
        bytes: &[u8],
    ) -> Result<(), CoreError>;
    /// Reads back the bytes a prior [`Self::write_backup`] call stored for
    /// plan `id`'s backup named `relative`. Used by
    /// [`crate::journal::reconcile`] to undo a [`PlanStep::WriteFile`] step.
    fn read_backup(&self, id: &PlanId, relative: &str) -> Result<Vec<u8>, CoreError>;
}

/// Lifecycle state of one operation, reported through the sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpState {
    /// The request passed validation.
    Accepted,
    /// The lease is held and work started.
    Running,
    /// The mutation is durable.
    Committed,
    /// The operation failed; history holds a `failed` row when one was recorded.
    Failed,
    /// The caller cancelled before commit.
    Cancelled,
}

/// A notice the core sends to the adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "notice")]
pub enum CoreNotice {
    /// An operation changed state.
    OpState {
        /// Request the notice belongs to.
        correlation_id: CorrelationId,
        /// New state.
        state: OpState,
    },
    /// Progress inside one operation.
    Progress {
        /// Request the notice belongs to.
        correlation_id: CorrelationId,
        /// Short message for a person.
        message: String,
        /// Units done.
        done: u32,
        /// Units expected, when known.
        total: Option<u32>,
    },
    /// These skills and projects changed on disk; re-read them.
    Invalidated {
        /// Skill names affected.
        skills: Vec<SkillName>,
        /// Projects affected.
        projects: Vec<PathBuf>,
    },
    /// A new snapshot revision is available.
    Revision(Revision),
    /// Startup recovery marked these events interrupted.
    Recovered {
        /// Ids now marked `interrupted`.
        events: Vec<EventId>,
    },
}

/// Receives notices. Must not block.
pub trait EventSink: Send + Sync {
    /// Delivers one notice.
    fn notify(&self, notice: CoreNotice);
}

/// I/O cause of an operation failure, without its message or path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpIoCause {
    /// The portable I/O error kind.
    pub kind: std::io::ErrorKind,
    /// The native OS error number, if the I/O error came from the OS.
    pub raw_os_error: Option<i32>,
}

impl From<&std::io::Error> for OpIoCause {
    fn from(error: &std::io::Error) -> Self {
        let causes =
            std::iter::successors(Some(error as &(dyn std::error::Error + 'static)), |cause| {
                let cause = *cause;
                // io::Error::source can skip the wrapped error itself.
                cause
                    .downcast_ref::<std::io::Error>()
                    .and_then(std::io::Error::get_ref)
                    .map(|inner| inner as &(dyn std::error::Error + 'static))
                    .or_else(|| cause.source())
            });
        let cause = causes
            .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
            .min_by_key(|cause| {
                (
                    cause.raw_os_error().is_none(),
                    cause.kind() == std::io::ErrorKind::Other,
                )
            })
            .unwrap_or(error);
        Self {
            kind: cause.kind(),
            raw_os_error: cause.raw_os_error(),
        }
    }
}

/// Outcome of one op call, as [`OpRecord`] tags it. Carries the stable
/// error code and optional I/O cause without any error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpOutcome {
    /// The op returned `Ok`.
    Ok,
    /// The op returned `Err`; `code` is `CoreError::code`.
    Err {
        /// The error's stable code.
        code: ErrorCode,
        /// The I/O cause, when the core error retained a source.
        io_cause: Option<OpIoCause>,
    },
}

/// One nested `Operation` a top-level op's body called through the same
/// [`OpContext`] (e.g. `doctor` calling `diagnose`, which itself calls
/// `scan`) - reported as a child of the top-level [`OpRecord`] rather than
/// a record of its own, so `doctor` sends one transaction, not three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedOp {
    /// Which operation ran.
    pub operation: crate::ops::Operation,
    /// Whether it succeeded, and the error code if not.
    pub outcome: OpOutcome,
    /// Elapsed time and step timings this nested call filed.
    pub timing: crate::timing::OpTiming,
    /// How many `run` calls this one is nested under: `1` for an op the
    /// top-level op's own body called directly, `2` for one a depth-1 op's
    /// body called, and so on.
    pub depth: usize,
    /// Milliseconds from the top-level run's start to this nested run's
    /// start, from `ports.clock` - what an adapter needs to place this
    /// [`NestedOp`]'s span at its real offset under its real parent instead
    /// of laying every nested op end to end after the root's own steps.
    pub offset_ms: u64,
}

/// What one operation run looked like. Built only from typed fields: no free
/// text can carry a path or a skill name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpRecord {
    /// Which operation ran.
    pub operation: crate::ops::Operation,
    /// The call's correlation id.
    pub correlation_id: CorrelationId,
    /// Whether it succeeded, and the error code if not.
    pub outcome: OpOutcome,
    /// Whether it changed something ([`crate::ops::Outcome::reports_change`]).
    pub changed: bool,
    /// Elapsed time and step timings, as filed through [`OpContext::record_timing`].
    /// Empty `steps` when the op failed before recording them.
    pub timing: crate::timing::OpTiming,
    /// Operations this one called through the same `OpContext`, in call
    /// order.
    pub nested: Vec<NestedOp>,
    /// Inventory counts from this operation and its nested scans.
    pub scanned_skill_counts: Vec<usize>,
}

/// Receives one [`OpRecord`] per op call. Must not block: a telemetry port
/// runs on the same thread as the op it is recording.
pub trait Telemetry: Send + Sync {
    /// Records one op call.
    fn record(&self, record: OpRecord);
}

/// A [`Telemetry`] that does nothing - the default until a host binds a real
/// one.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopTelemetry;

impl Telemetry for NoopTelemetry {
    fn record(&self, _record: OpRecord) {}
}

/// A child process to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessSpec {
    /// Program name or path.
    pub program: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Working directory.
    pub cwd: Option<PathBuf>,
    /// Extra environment; the adapter decides what else is inherited. An
    /// entry with an empty value removes that variable from the child.
    pub env: Vec<(String, String)>,
    /// Hard deadline in milliseconds.
    pub timeout_ms: u64,
}

/// What a child process produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessOutput {
    /// Exit status, `None` when killed by a signal.
    pub status: Option<i32>,
    /// Captured stdout, capped by the adapter.
    pub stdout: String,
    /// Captured stderr tail, capped by the adapter.
    pub stderr: String,
    /// True when the deadline killed the process.
    pub timed_out: bool,
}

/// Runs child processes with cancellation.
pub trait ProcessSpawner: Send + Sync {
    /// Runs to completion, deadline, or cancellation.
    fn run(&self, spec: &ProcessSpec, cancel: &dyn CancelToken)
        -> Result<ProcessOutput, CoreError>;
}

/// Tells open Codex sessions to use the settings now on disk.
pub trait CodexReload: Send + Sync {
    /// Returns true when Codex accepted, so the terminal sessions on its shared
    /// server use `codex_home/config.toml` from their next message. False when there is
    /// no such server, or it refused or did not answer in time. Never starts
    /// a server, and never adds to a conversation.
    fn reload_settings(&self, codex_home: &Path) -> bool;
}

/// Cooperative cancellation.
pub trait CancelToken: Send + Sync {
    /// True once the caller asked to stop.
    fn is_cancelled(&self) -> bool;
}

impl CancelToken for std::sync::atomic::AtomicBool {
    fn is_cancelled(&self) -> bool {
        self.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A token that never cancels; the default for synchronous CLI calls.
#[derive(Debug, Default, Clone, Copy)]
pub struct NeverCancel;

impl CancelToken for NeverCancel {
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Everything the core needs from the outside world.
///
/// Invariant: `catalog` is the only source of harness facts. Adapters may
/// swap it in fixture mode to test unknown-capability paths.
#[derive(Clone)]
pub struct Ports {
    /// Filesystem.
    pub fs: Arc<dyn ScopeFs>,
    /// Time.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
    /// Leases.
    pub leases: Arc<dyn LeaseProvider>,
    /// History store opener.
    pub history: Arc<dyn HistoryOpener>,
    /// Notice sink.
    pub sink: Arc<dyn EventSink>,
    /// Process runner; `None` disables runner-backed operations.
    pub spawner: Option<Arc<dyn ProcessSpawner>>,
    /// Project discovery; `None` makes [`ProjectSelection::Discover`] an
    /// [`ErrorCode::InvalidScope`].
    ///
    /// [`ProjectSelection::Discover`]: crate::scope::ProjectSelection::Discover
    pub discovery: Option<Arc<dyn ProjectDiscovery>>,
    /// `PATH` lookup; `None` disables tool and runner observation.
    pub tools: Option<Arc<dyn ToolLookup>>,
    /// Harness facts.
    pub catalog: Arc<HarnessCatalog>,
    /// Op-call telemetry sink.
    pub telemetry: Arc<dyn Telemetry>,
    /// Skill folder facts kept between scans; `None` reads each folder in
    /// full on each scan. See [`crate::scan_memo`].
    pub scan_memo: Option<Arc<crate::scan_memo::ScanMemo>>,
    /// Reaches open Codex sessions after a settings change; `None` leaves
    /// them to a restart.
    pub codex_reload: Option<Arc<dyn CodexReload>>,
}

/// Per-call context.
pub struct OpContext {
    /// Id the adapter uses to match notices to this request.
    pub correlation_id: CorrelationId,
    /// Cancellation for this request only.
    pub cancel: Arc<dyn CancelToken>,
    /// Where the op function in progress files its [`crate::timing::OpTiming`].
    pub timing: std::sync::Mutex<Option<crate::timing::OpTiming>>,
    /// How many [`Runtime::run`] calls are currently nested through this
    /// context - `0` outside any call, `1` for a top-level op, `2+` for an
    /// op called from inside another op's own body. Not `pub`: only
    /// [`Runtime::run`] may raise or lower it, so nothing outside this
    /// module can desync it from `observations`.
    pub(crate) depth: std::sync::atomic::AtomicUsize,
    /// Telemetry collected by this run and its nested calls.
    observations: std::sync::Mutex<OpObservations>,
    /// The top-level run's `ports.clock.monotonic()` start, set when
    /// `depth` goes `0` -> `1` and cleared when it returns to `0`. A nested
    /// run reads this to compute its own [`NestedOp::offset_ms`].
    pub(crate) root_start: std::sync::Mutex<Option<Duration>>,
    /// Warnings a mutation's commit recorded for the answer, such as a
    /// converted agent folder the reconcile pass could not update.
    warnings: std::sync::Mutex<Vec<String>>,
    /// The park, unpark or undo batch in progress. Each item's history row
    /// records it, so `undo` can reverse the whole batch.
    batch: std::sync::Mutex<Option<EventId>>,
    /// The id every history row of this request records, made by its first
    /// write. An adapter makes one context per command, so it names the command.
    command: std::sync::OnceLock<EventId>,
    /// What git checks in this request already learned, so a batch of
    /// parks asks once per folder instead of once per skill.
    git_probe: std::sync::Mutex<GitProbeMemo>,
}

/// Git facts one request learned. Kept only for the request: a later call
/// asks again, since the user can install tools or create a repository.
#[derive(Default)]
pub(crate) struct GitProbeMemo {
    /// Whether macOS has the command line tools, so `git` is not a stub.
    pub(crate) tools_installed: Option<bool>,
    /// Folders git said are not in a repository.
    pub(crate) outside_repository: std::collections::HashSet<PathBuf>,
}

#[derive(Default)]
struct OpObservations {
    nested: Vec<NestedOp>,
    scanned_skill_counts: Vec<usize>,
}

impl OpContext {
    /// A context that cannot be cancelled.
    pub fn uncancellable(correlation_id: CorrelationId) -> Self {
        OpContext::with_cancel(correlation_id, Arc::new(NeverCancel))
    }

    /// A context cancelled through `cancel`, for a caller that has its own
    /// [`CancelToken`] to bridge (e.g. the desktop's `AddOperationControl`)
    /// rather than [`NeverCancel`]. The struct's fields besides
    /// `correlation_id` and `cancel` are `pub(crate)`, so this - not a
    /// struct literal - is how code outside this crate builds one.
    pub fn with_cancel(correlation_id: CorrelationId, cancel: Arc<dyn CancelToken>) -> Self {
        OpContext {
            correlation_id,
            cancel,
            timing: std::sync::Mutex::new(None),
            depth: std::sync::atomic::AtomicUsize::new(0),
            observations: std::sync::Mutex::new(OpObservations::default()),
            root_start: std::sync::Mutex::new(None),
            warnings: std::sync::Mutex::new(Vec::new()),
            batch: std::sync::Mutex::new(None),
            command: std::sync::OnceLock::new(),
            git_probe: std::sync::Mutex::new(GitProbeMemo::default()),
        }
    }

    /// The id of this command, for the history rows it records.
    fn command(&self, ids: &dyn IdSource) -> EventId {
        self.command.get_or_init(|| ids.next_event_id()).clone()
    }

    /// The batch in progress, if any.
    pub(crate) fn batch(&self) -> Option<EventId> {
        self.batch_slot().clone()
    }

    /// Starts or ends a batch.
    pub(crate) fn set_batch(&self, batch: Option<EventId>) {
        *self.batch_slot() = batch;
    }

    fn batch_slot(&self) -> std::sync::MutexGuard<'_, Option<EventId>> {
        self.batch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The git facts this request already learned.
    pub(crate) fn git_probe(&self) -> std::sync::MutexGuard<'_, GitProbeMemo> {
        self.git_probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records a warning the operation's answer should carry. The write
    /// still succeeded.
    pub(crate) fn note_warning(&self, warning: impl Into<String>) {
        let warning = warning.into();
        let mut warnings = self.warnings();
        if !warnings.iter().any(|existing| existing == &warning) {
            warnings.push(warning);
        }
    }

    /// Takes the warnings [`Self::note_warning`] recorded, leaving none.
    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut *self.warnings())
    }

    fn warnings(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.warnings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Appends one [`NestedOp`] a call nested through this context just
    /// finished.
    fn push_nested(&self, op: NestedOp) {
        self.observations().nested.push(op);
    }

    /// Files the number of distinct skills returned by one inventory scan.
    pub(crate) fn record_scanned_skills(&self, count: usize) {
        self.observations().scanned_skill_counts.push(count);
    }

    fn observations(&self) -> std::sync::MutexGuard<'_, OpObservations> {
        self.observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Fails with [`ErrorCode::Cancelled`] once the token is set.
    pub fn checkpoint(&self) -> Result<(), CoreError> {
        if self.cancel.is_cancelled() {
            Err(CoreError::new(ErrorCode::Cancelled, "operation cancelled"))
        } else {
            Ok(())
        }
    }

    /// Files this call's timing, replacing any timing an op it called
    /// (e.g. `scan` inside `diagnose`) filed first.
    pub fn record_timing(&self, timing: crate::timing::OpTiming) {
        // A poisoned mutex still holds a usable `Option`; a timing record is
        // best-effort telemetry, not worth propagating a panic for.
        let mut guard = self
            .timing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(timing);
    }

    /// Takes the timing the last op function run through this context
    /// filed, leaving `None` behind.
    pub fn take_timing(&self) -> Option<crate::timing::OpTiming> {
        self.timing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// The steps of [`Self::take_timing`], for a caller that lists them with
    /// its own. Empty when nothing filed a timing.
    pub fn take_steps(&self) -> Vec<crate::timing::StepTiming> {
        self.take_timing()
            .map_or_else(Vec::new, |timing| timing.steps)
    }
}

/// A normalized scope bound to its ports.
#[derive(Clone)]
pub struct Runtime {
    /// Git transport for local forks, including Activity Undo.
    pub fork_remote: Option<Arc<dyn crate::ops_fork::ForkRemote>>,
    /// Reads the packs' Git sources, so that updating every pack can leave out
    /// the skills with nothing newer.
    pub pack_remote: Option<Arc<dyn crate::pack::PackRemote>>,
    /// The scope every operation uses.
    pub scope: NormalizedScope,
    /// The ports every operation uses.
    pub ports: Ports,
    /// Per folder already asked, the Node.js version there when it is too
    /// old for the skills CLI, so a batch asks once.
    pub(crate) too_old_node_in:
        Arc<std::sync::Mutex<std::collections::BTreeMap<PathBuf, Option<String>>>>,
}

impl Runtime {
    /// Normalizes `scope` through `ports.fs` and `ports.discovery`, then
    /// binds them. Discovered projects are part of the lease keys from here
    /// on; a later `scan` never widens the scope.
    pub fn new(scope: &RuntimeScope, ports: Ports) -> Result<Self, CoreError> {
        let scope = NormalizedScope::normalize_with_discovery(
            scope,
            ports.fs.as_ref(),
            ports.discovery.as_deref(),
        )?;
        Ok(Runtime {
            scope,
            ports,
            fork_remote: None,
            pack_remote: None,
            too_old_node_in: Arc::default(),
        })
    }

    /// Runs one operation body and records it. Elapsed time comes from
    /// `ports.clock`; the steps come from what the body filed through
    /// `ctx.record_timing`. Every `Operation` in [`crate::ops`] and its
    /// sibling modules runs through this, so a call cannot bypass
    /// telemetry - `set_codex_skill_disabled_with` and `skill_content_hash`
    /// are public helpers, not ops, and call no `Operation` variant, so
    /// they are exempt.
    ///
    /// A `body` may itself call another op through the same `ctx` (`doctor`
    /// calling `diagnose`, which calls `scan`). `ctx.depth` tracks how many
    /// `run` calls are nested right now: the outermost one (`depth` back to
    /// `0` once `body` returns) is the one [`Telemetry::record`] sees, with
    /// every op nested inside it attached as a [`NestedOp`]; an inner one
    /// only appends to `ctx.observations` and records nothing of its own, so
    /// `doctor` sends one transaction, not three.
    pub fn run<T: crate::ops::Outcome>(
        &self,
        operation: crate::ops::Operation,
        ctx: &OpContext,
        body: impl FnOnce() -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let clock = self.ports.clock.as_ref();
        let start = clock.monotonic();
        let depth_before = ctx.depth.load(std::sync::atomic::Ordering::SeqCst);
        if depth_before == 0 {
            *ctx.root_start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(start);
            // Observations an earlier top-level body collected and then lost
            // by panicking must not be attributed to this run.
            *ctx.observations() = OpObservations::default();
        }
        // A timing filed through `ctx` before this call started - either a
        // stale one left by an unrelated earlier op (`depth_before == 0`) or
        // the enclosing body's own timing, filed before it called us
        // (`depth_before > 0`) - must never be attributed to this call.
        // `saved` restores the latter after we're done; the former is
        // simply dropped.
        let saved = ctx.take_timing();
        let depth_guard = DepthGuard::enter(ctx);
        let result = body();
        // Ends `depth_guard`'s raise deterministically here (not at `run`'s
        // natural scope end) so `depth_after` below reflects the drop that
        // already ran - including on the panic path, where `body()` never
        // returns and this line never executes, but the guard's `Drop` still
        // fires while the stack unwinds through this frame.
        drop(depth_guard);
        let depth_after = ctx.depth.load(std::sync::atomic::Ordering::SeqCst);

        // A body can file steps for just its mutation. Target lookup, including
        // any nested scans, still occupies part of this operation's interval.
        let timing = crate::timing::OpTiming {
            op: op_snake_case_name(operation),
            elapsed_ms: clock.monotonic().saturating_sub(start).as_millis() as u64,
            steps: ctx
                .take_timing()
                .map(|timing| timing.steps)
                .unwrap_or_default(),
        };

        let outcome = match &result {
            Ok(_) => OpOutcome::Ok,
            Err(error) => OpOutcome::Err {
                code: error.code,
                io_cause: error.source.as_ref().map(OpIoCause::from),
            },
        };

        if depth_after == 0 {
            let OpObservations {
                nested,
                scanned_skill_counts,
            } = std::mem::take(&mut *ctx.observations());
            self.ports.telemetry.record(OpRecord {
                operation,
                correlation_id: ctx.correlation_id.clone(),
                outcome,
                changed: T::reports_change(&result),
                timing: timing.clone(),
                nested,
                scanned_skill_counts,
            });
            // Leaves the final timing in `ctx` so a caller building a
            // `ResultEnvelope` from this same `ctx` after `run` returns
            // (every CLI/MCP surface) still finds it.
            ctx.record_timing(timing);
        } else {
            let root_start = ctx
                .root_start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .unwrap_or(start);
            ctx.push_nested(NestedOp {
                operation,
                outcome,
                timing,
                depth: depth_before,
                offset_ms: start.saturating_sub(root_start).as_millis() as u64,
            });
            // Puts the enclosing body's own timing (filed before it called
            // us) back, so it survives this nested call the way it would if
            // the call had never happened.
            if let Some(saved) = saved {
                ctx.record_timing(saved);
            }
        }
        result
    }
}

/// Raises [`OpContext::depth`] by one for the lifetime of the guard, and
/// lowers it again - clearing `root_start` too, once it returns to `0` -
/// on drop, whether that drop is [`Runtime::run`] finishing normally or a
/// panic in `body` unwinding through it. Without this, a panicking body
/// would leave `depth` permanently raised, wrongly nesting every later call
/// through the same `ctx`.
struct DepthGuard<'a> {
    ctx: &'a OpContext,
}

impl<'a> DepthGuard<'a> {
    fn enter(ctx: &'a OpContext) -> Self {
        ctx.depth.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        DepthGuard { ctx }
    }
}

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        let depth_after = self
            .ctx
            .depth
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst)
            - 1;
        if depth_after == 0 {
            *self
                .ctx
                .root_start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }
}

/// `operation`'s serde `snake_case` wire name - used as [`crate::timing::OpTiming::op`]
/// when a body files no timing of its own, so the fallback still matches the
/// op it measured.
fn op_snake_case_name(operation: crate::ops::Operation) -> String {
    match serde_json::to_value(operation) {
        Ok(serde_json::Value::String(name)) => name,
        _ => unreachable!("Operation always serializes to a string"),
    }
}

/// Opens history for writing. Every row it records names the command of
/// `ctx`, which is what lets one Undo reverse all that a command changed.
pub(crate) fn open_for_command(
    rt: &Runtime,
    ctx: &OpContext,
) -> Result<Option<Box<dyn HistoryStore>>, CoreError> {
    let mut store = rt.ports.history.open(&rt.scope, HistoryAccess::ReadWrite)?;
    if let Some(store) = &mut store {
        store.set_command(ctx.command(rt.ports.ids.as_ref()));
    }
    Ok(store)
}

/// The locks and writable history every write holds, before any recovery.
///
/// [`MutationSession`] builds on it; `recovery drop` uses it alone, because
/// recovery would refuse on the plan it drops. Fields drop in declaration
/// order, the reverse of [`Self::take`]: keep it when you add one.
pub(crate) struct WriteHold {
    pub store: Box<dyn HistoryStore>,
    pub guard: ExclusiveGuard,
    pub folder_guard: Box<dyn Send>,
}

impl WriteHold {
    pub(crate) fn take(rt: &Runtime, ctx: &OpContext) -> Result<Self, CoreError> {
        ctx.checkpoint()?;
        let folder_guard = rt.ports.history.guard_data_folder()?;
        let guard = acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope)?;
        let Some(store) = open_for_command(rt, ctx)? else {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                "this host build has no history store; mutations are not available",
            ));
        };
        Ok(Self {
            store,
            guard,
            folder_guard,
        })
    }
}

/// What [`MutationSession::begin_inner`] does after recovery, before the
/// caller reads the disk.
#[derive(Clone, Copy)]
enum BeginStep<'a> {
    /// Only recover claims and pending rows in the inactive log.
    PreviousHistory,
    /// Nothing more: `finish` runs the one converted-folder pass.
    RecoverOnly,
    /// Brings converted agent folders in step with the shared folder.
    ReconcileLinks,
    /// The same, then scans the named skills; an empty slice scans them all.
    ReconcileLinksAndScan(&'a [crate::identity::SkillName]),
}

/// The state a mutation holds from lease to commit.
///
/// Invariant: `fresh` was built after the exclusive lease was taken, so a
/// target resolved against it cannot be stale.
pub struct MutationSession {
    /// The exclusive lease.
    pub guard: ExclusiveGuard,
    /// The writable history store.
    pub store: Box<dyn HistoryStore>,
    /// Inventory scanned under the lease.
    pub fresh: Inventory,
    /// Set by a write that changed more than its own skill's folders and
    /// links (it ran an installer, or moved another skill's parked copy), so
    /// `fresh` may be wrong about other skills. [`BatchSession`] then scans
    /// before each item that is left.
    pub(crate) changed_other_skills: bool,
    // Only the active history owns link preferences after a folder switch.
    previous_history: bool,
    _folder_guard: Box<dyn Send>,
}

/// The one write session the items of a batch share: one lease, one history
/// open, one recovery check and one scan of every named skill, instead of
/// one of each per item.
///
/// It opens on the first item, so a batch refused while its names are
/// checked takes no write lease.
pub(crate) struct BatchSession {
    /// The skills the batch names; empty scans every skill.
    skills: Vec<crate::identity::SkillName>,
    /// Skills an earlier item changed: `fresh` is out of date for them.
    changed: std::collections::HashSet<crate::identity::SkillName>,
    /// Set once the one scan may be wrong for the items left. Each of them
    /// then scans its own skill, as it does outside a batch.
    scan_each: bool,
    session: Option<MutationSession>,
}

impl BatchSession {
    /// A session for the copies a batch resolved. An id that names no skill
    /// needs the full scan, as in [`MutationSession::begin_for_deployment`].
    pub(crate) fn new<'a>(ids: impl IntoIterator<Item = &'a DeploymentId>) -> Self {
        let skills: Option<Vec<_>> = ids.into_iter().map(DeploymentId::skill_name).collect();
        Self::for_skills(skills.unwrap_or_default())
    }

    pub(crate) fn for_skills(skills: Vec<crate::identity::SkillName>) -> Self {
        Self {
            skills,
            changed: std::collections::HashSet::new(),
            scan_each: false,
            session: None,
        }
    }

    /// The session for the item that changes `id`, with `fresh` true for
    /// that copy's skill. An item changes its own skill only, so the one
    /// scan stays true for the others, until an item names a skill an
    /// earlier one changed or an item reports
    /// [`MutationSession::changed_other_skills`].
    pub(crate) fn for_item(
        &mut self,
        rt: &Runtime,
        ctx: &OpContext,
        id: &DeploymentId,
    ) -> Result<&mut MutationSession, CoreError> {
        self.for_skill(rt, ctx, id.skill_name())
    }

    /// Undo knows the skill before the scan, but only the scan gives it the copy id.
    pub(crate) fn for_skill(
        &mut self,
        rt: &Runtime,
        ctx: &OpContext,
        skill: Option<crate::identity::SkillName>,
    ) -> Result<&mut MutationSession, CoreError> {
        let changed_before = match &skill {
            Some(name) => !self.changed.insert(name.clone()),
            None => true,
        };
        match &mut self.session {
            closed @ None => Ok(closed.insert(MutationSession::begin_for(rt, ctx, &self.skills)?)),
            Some(session) => {
                self.scan_each |= changed_before || session.changed_other_skills;
                if self.scan_each {
                    session.fresh = crate::ops::scan_inner(
                        rt,
                        ctx,
                        &crate::dto::ScanRequest {
                            skills: skill.into_iter().collect(),
                            timings: false,
                            ..Default::default()
                        },
                    )?;
                }
                Ok(session)
            }
        }
    }

    /// Ends the session as [`MutationSession::finish`] does when `committed`
    /// (an item finished), and only releases the lease when none did.
    pub(crate) fn finish(self, rt: &Runtime, ctx: &OpContext, committed: bool) {
        if let (Some(session), true) = (self.session, committed) {
            session.finish(rt, ctx);
        }
    }
}

/// A batch item either needs to resolve its skill or already did so by
/// path under the lease (Undo). Never scan twice for the same item.
pub(crate) enum SharedSession<'a> {
    Batch(&'a mut BatchSession),
    Ready(&'a mut MutationSession),
}

/// The write session of an operation that can also run as one item of a
/// batch: its own, or the one its batch holds.
pub(crate) enum ItemSession<'a> {
    Own(MutationSession),
    Shared(&'a mut MutationSession),
}

impl<'a> ItemSession<'a> {
    /// Uses the session that resolved this copy, or opens one for `id` alone.
    pub(crate) fn begin(
        rt: &Runtime,
        ctx: &OpContext,
        id: &DeploymentId,
        shared: Option<SharedSession<'a>>,
    ) -> Result<Self, CoreError> {
        Ok(match shared {
            Some(SharedSession::Batch(batch)) => Self::Shared(batch.for_item(rt, ctx, id)?),
            Some(SharedSession::Ready(session)) => Self::Shared(session),
            None => Self::Own(MutationSession::begin_for_deployment(rt, ctx, id)?),
        })
    }

    /// Finishes the operation's own session. A batch finishes the one it
    /// shares after its last item.
    pub(crate) fn finish(self, rt: &Runtime, ctx: &OpContext) {
        if let Self::Own(session) = self {
            session.finish(rt, ctx);
        }
    }
}

impl std::ops::Deref for ItemSession<'_> {
    type Target = MutationSession;

    fn deref(&self) -> &MutationSession {
        match self {
            Self::Own(session) => session,
            Self::Shared(session) => session,
        }
    }
}

impl std::ops::DerefMut for ItemSession<'_> {
    fn deref_mut(&mut self) -> &mut MutationSession {
        match self {
            Self::Own(session) => session,
            Self::Shared(session) => session,
        }
    }
}

impl MutationSession {
    /// Takes the exclusive lease, opens history, recovers interrupted rows,
    /// links split agent folders to the shared folder, and scans a fresh
    /// inventory of every skill.
    ///
    /// Use [`Self::begin_for`] when the op can name the skills it touches.
    pub fn begin(rt: &Runtime, ctx: &OpContext) -> Result<Self, CoreError> {
        Self::begin_for(rt, ctx, &[])
    }

    /// Like [`Self::begin`], but `fresh` holds only the named skills.
    ///
    /// A full scan walks every root, project, and plugin cache, which costs
    /// seconds on a large machine; a write that resolves one skill needs
    /// none of that. An empty `skills` slice, or a recovery or journal
    /// reconcile that repaired anything, scans everything: the repair may
    /// have touched skills the caller did not name.
    pub fn begin_for(
        rt: &Runtime,
        ctx: &OpContext,
        skills: &[crate::identity::SkillName],
    ) -> Result<Self, CoreError> {
        Self::begin_inner(
            rt,
            ctx,
            BeginStep::ReconcileLinksAndScan(skills),
            WriteHold::take(rt, ctx)?,
        )
    }

    /// Recovers and links split agent folders like [`Self::begin`], under a
    /// hold already taken, but scans nothing. For Undo, which finds its files
    /// in the history row; `fresh` is empty and marked partial.
    ///
    /// Undo needs the link pass that [`Self::begin_without_scan`] skips: an
    /// outside `npx skills update` can put back the link a turn-off removed,
    /// and Undo of that turn-off refuses while the link is there.
    pub(crate) fn begin_undo_with_hold(
        rt: &Runtime,
        ctx: &OpContext,
        hold: WriteHold,
    ) -> Result<Self, CoreError> {
        Self::begin_inner(rt, ctx, BeginStep::ReconcileLinks, hold)
    }

    /// Do not run retention or link maintenance from an inactive store.
    pub(crate) fn begin_previous_history(
        rt: &Runtime,
        ctx: &OpContext,
        hold: WriteHold,
    ) -> Result<Self, CoreError> {
        Self::begin_inner(rt, ctx, BeginStep::PreviousHistory, hold)
    }

    /// Takes the lease and recovers like [`Self::begin`] but scans nothing.
    /// For a write that checks its own paths on disk; `fresh` is empty and
    /// marked partial, so nothing can resolve a target against it.
    pub(crate) fn begin_without_scan(rt: &Runtime, ctx: &OpContext) -> Result<Self, CoreError> {
        Self::begin_inner(rt, ctx, BeginStep::RecoverOnly, WriteHold::take(rt, ctx)?)
    }

    fn begin_inner(
        rt: &Runtime,
        ctx: &OpContext,
        step: BeginStep<'_>,
        mut hold: WriteHold,
    ) -> Result<Self, CoreError> {
        let recovery = crate::events::recover_interrupted(
            &hold.guard,
            hold.store.as_mut(),
            rt.ports.fs.as_ref(),
            &rt.scope,
            rt.ports.sink.as_ref(),
        )?;
        if matches!(step, BeginStep::PreviousHistory) {
            return Ok(Self::from_hold(hold, None, true));
        }
        let (converted, _left) = crate::ops_materialize::recover_interrupted_conversions(
            rt,
            &hold.guard,
            hold.store.as_mut(),
        );
        let reconciliation = crate::journal::reconcile_scope_journal(rt, &hold.guard)?;
        hold.store.retain_backups(
            &hold.guard,
            rt.ports.clock.now(),
            crate::backup_retention::BackupRetentionScope::All,
        )?;
        let repaired = converted
            || !recovery.interrupted.is_empty()
            || !recovery.completed.is_empty()
            || !reconciliation.reversed.is_empty()
            || !reconciliation.interrupted.is_empty()
            || !reconciliation.resolved_without_steps.is_empty();
        // `begin_without_scan` callers (desktop refresh, convert) rely on
        // `finish` for the one reconcile pass. Running it here too would
        // walk every converted folder twice.
        if !matches!(step, BeginStep::RecoverOnly) {
            // An outside install into the shared folder is linked into each split
            // agent folder before this write reads the disk. A read-only scan does
            // not do this. `finish` reconciles again for changes this write makes.
            // Folder warnings stay on `ctx` when the write fails before `finish`.
            let (relinked, left) = crate::ops_materialize::reconcile_converted_roots(
                rt,
                &hold.guard,
                hold.store.as_mut(),
            );
            note_reconcile_folder_warnings(rt, ctx, left);
            if !relinked.is_empty() {
                rt.ports.sink.notify(CoreNotice::Invalidated {
                    skills: relinked,
                    projects: Vec::new(),
                });
            }
        }
        let fresh = if let BeginStep::ReconcileLinksAndScan(skills) = step {
            let scanned_skills = if repaired {
                Vec::new()
            } else {
                skills.to_vec()
            };
            // Scan under the exclusive lease already held: `crate::ops::scan`
            // would try to acquire a second (shared) lease over the same keys,
            // and an advisory file lock does not nest within one process.
            Some(crate::ops::scan_inner(
                rt,
                ctx,
                &crate::dto::ScanRequest {
                    skills: scanned_skills,
                    timings: false,
                    ..Default::default()
                },
            )?)
        } else {
            None
        };
        Ok(Self::from_hold(hold, fresh, false))
    }

    fn from_hold(hold: WriteHold, fresh: Option<Inventory>, previous_history: bool) -> Self {
        let fresh = fresh.unwrap_or_else(|| Inventory {
            lock_only: Vec::new(),
            skills: Vec::new(),
            projects: Vec::new(),
            completeness: crate::dto::Completeness::Partial,
            observations: Vec::new(),
            unread_roots: Vec::new(),
            timings: Vec::new(),
        });
        MutationSession {
            guard: hold.guard,
            store: hold.store,
            fresh,
            changed_other_skills: false,
            previous_history,
            _folder_guard: hold.folder_guard,
        }
    }

    /// [`Self::begin_for`] for the skill a deployment id names; a full scan
    /// when the id does not name one.
    pub(crate) fn begin_for_deployment(
        rt: &Runtime,
        ctx: &OpContext,
        id: &DeploymentId,
    ) -> Result<Self, CoreError> {
        let skills: Vec<_> = id.skill_name().into_iter().collect();
        Self::begin_for(rt, ctx, &skills)
    }

    /// Finds exactly one deployment by id in the fresh inventory.
    ///
    /// Returns [`ErrorCode::NotFound`] when the copy is missing and
    /// [`ErrorCode::AmbiguousTarget`] when more than one deployment carries its id.
    pub fn resolve_exact(&self, id: &DeploymentId) -> Result<&DeploymentDto, CoreError> {
        let mut found = self
            .fresh
            .skills
            .iter()
            .flat_map(|s| s.deployments.iter())
            .filter(|d| &d.id == id);
        match (found.next(), found.next()) {
            (Some(one), None) => Ok(one),
            (None, _) => Err(self
                .fresh
                .missing_target(format_args!("copy with ID {}", id.as_str()))),
            (Some(_), Some(_)) => Err(CoreError::new(
                ErrorCode::AmbiguousTarget,
                format!("more than one copy matches {}", id.as_str()),
            )),
        }
    }

    /// In the active history, brings converted agent folders in step with the shared folder
    /// (the write may have added or removed a shared skill), then releases
    /// the lease and reports `Committed`. A folder the pass cannot update
    /// does not fail the write: the answer carries a warning that names it.
    pub fn finish(mut self, rt: &Runtime, ctx: &OpContext) {
        if self.previous_history {
            return self.commit(rt, ctx);
        }
        let (relinked, left) =
            crate::ops_materialize::reconcile_converted_roots(rt, &self.guard, self.store.as_mut());
        note_reconcile_folder_warnings(rt, ctx, left);
        if !relinked.is_empty() {
            rt.ports.sink.notify(CoreNotice::Invalidated {
                skills: relinked,
                projects: Vec::new(),
            });
        }
        self.commit(rt, ctx);
    }

    fn commit(self, rt: &Runtime, ctx: &OpContext) {
        drop(self.store);
        drop(self.guard);
        rt.ports.sink.notify(CoreNotice::OpState {
            correlation_id: ctx.correlation_id.clone(),
            state: OpState::Committed,
        });
    }
}

fn note_reconcile_folder_warnings(
    rt: &Runtime,
    ctx: &OpContext,
    left: Vec<(std::path::PathBuf, CoreError)>,
) {
    for (folder, error) in left {
        let warning = if folder.as_os_str().is_empty() {
            format!("Could not update agent links: {}", error.message)
        } else {
            format!(
                "Could not update the agent links in {}: {}",
                rt.scope.display_path(&folder),
                error.message
            )
        };
        ctx.note_warning(warning);
    }
}
