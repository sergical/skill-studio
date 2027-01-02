//! fsops: five primitives for durable, confined writes under one root
//! folder - [`Root`], [`stage`], [`swap`], [`link`], and [`write_file`].
//! See `docs/flows.md` for operation guarantees and flow tests.
//!
//! Every primitive is written against the `fsops_*` methods on
//! [`crate::ports::ScopeFs`], so this module never touches the real
//! filesystem - `skill_studio_host::fs::RealFs` and
//! `crate::testing::FixtureFs` are the two implementations, real disk and
//! in-memory.
//!
//! [`stage`], [`swap`], [`link`], and [`write_file`] each take a
//! [`crate::journal::PlanWriter`] and record their own step against it
//! *before* their mutation runs, with the reversal data (the staged path's
//! identity, the previous link target, the fsynced backup) computed and
//! made durable first - see `docs/flows.md`. The
//! `&PlanWriter` parameter is itself the guarantee that a caller cannot run
//! one of these four without a plan step landing for it: there is no way to
//! call `stage`, `swap`, `link`, or `write_file` without one in scope, and
//! getting one in scope means a plan is already open. That is a
//! compile-time property, not something a test needs to re-check by
//! grepping call sites.

use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::CoreError;
use crate::journal::PlanWriter;
use crate::ports::{FileKind, ScopeFs};

/// What went wrong running an fsops primitive.
#[derive(Debug, thiserror::Error)]
pub enum FsOpsError {
    /// `name` would resolve outside the root: absolute, a `..` segment, or
    /// a symlink among its existing ancestors whose target lies outside.
    #[error("{name}: escapes the root ({reason})")]
    Escapes {
        /// The name the caller asked for.
        name: PathBuf,
        /// Which check refused it.
        reason: &'static str,
    },
    /// The root's device or inode changed since [`Root::open`] read it, or
    /// since the last step revalidated it.
    #[error("{root}: the root was replaced during the operation")]
    RootMoved {
        /// The root's path.
        root: PathBuf,
    },
    /// [`swap`] found its target already replaced by something other than
    /// the directory it expected to exchange.
    #[error("{path}: was a directory, is now something else; refusing to swap")]
    ReplacedBySymlink {
        /// The path that changed kind between `stage` and `swap`.
        path: PathBuf,
    },
    /// [`link`] found something other than a symlink already at the target
    /// path - a plain rename would silently replace and lose it, and
    /// reversal only ever restores a previous link target, never a file's
    /// bytes.
    #[error("{path}: exists and is not a symlink; refusing to replace it")]
    WouldReplaceFile {
        /// The path `link` refused to write over.
        path: PathBuf,
    },
    /// [`write_file`] found the target had changed since the caller's
    /// [`read_stamp`].
    #[error("{path}: changed since it was read; the write was refused")]
    StaleRead {
        /// The path that changed.
        path: PathBuf,
    },
    /// The underlying `ScopeFs` call failed.
    #[error("{path}: {source}")]
    Io {
        /// The path the failing call was about.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The primitive's mutation itself succeeded, but recording the step
    /// against the plan afterward failed - the mutation is real, but
    /// unjournaled.
    #[error("ran but was not journaled: {0}")]
    Journal(#[source] CoreError),
}

impl FsOpsError {
    fn io(path: &Path, source: std::io::Error) -> Self {
        FsOpsError::Io {
            path: path.to_path_buf(),
            source,
        }
    }

    fn escapes(name: &Path, reason: &'static str) -> Self {
        FsOpsError::Escapes {
            name: name.to_path_buf(),
            reason,
        }
    }
}

/// Tags an I/O `Result` with the path it was about, collapsing the
/// `.map_err(|e| FsOpsError::io(path, e))` this module would otherwise
/// repeat after every `ScopeFs` call.
trait IoResultExt<T> {
    fn fs_err(self, path: &Path) -> Result<T, FsOpsError>;
}

impl<T> IoResultExt<T> for std::io::Result<T> {
    fn fs_err(self, path: &Path) -> Result<T, FsOpsError> {
        self.map_err(|e| FsOpsError::io(path, e))
    }
}

/// A counter mixed into every temp name this module mints, so two calls in
/// the same process never collide even when they land in the same second.
static UNIQUE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Mints `<pid>-<counter>`. `journal.rs`'s `is_link_restore_temp_name`
/// parses exactly this shape to recognise temp links a crashed restore left
/// behind; change the format there too, or the sweep silently stops
/// matching (its tests go red on a mismatch).
pub(crate) fn unique_suffix() -> String {
    let n = UNIQUE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{n}", std::process::id())
}

/// Joins `target` onto `base` (unless `target` is already absolute) and
/// collapses `.`/`..` segments lexically, matching how a real symlink
/// target resolves relative to the directory holding the link.
///
/// `pub(crate)` so other modules can resolve a `read_link` result the same
/// way this module's own `Root::confine` does, instead of re-implementing
/// the collapse.
pub(crate) fn join_lexical(base: &Path, target: &Path) -> PathBuf {
    use std::path::Component;
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        base.join(target)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// A handle confined to one root directory.
///
/// Every primitive that takes a `Root` revalidates its device and inode
/// (via [`ScopeFs::fsops_device_inode`]) before and after each on-disk
/// step: a root swapped for a symlink or another directory mid-operation
/// is refused with [`FsOpsError::RootMoved`], never followed. Writes go
/// through [`ScopeFs::fsops_bind_root`], so a folder under the root swapped
/// for a link after [`Self::confine`] cannot move them out of the root.
pub struct Root<'a> {
    fs: &'a dyn ScopeFs,
    bound: Option<Box<dyn ScopeFs + 'a>>,
    path: PathBuf,
    binding: (u64, u64),
}

impl<'a> Root<'a> {
    /// Opens `path` as a root, capturing its device and inode.
    pub fn open(fs: &'a dyn ScopeFs, path: PathBuf) -> Result<Self, FsOpsError> {
        let binding = fs.fsops_device_inode(&path).fs_err(&path)?;
        let bound = fs.fsops_bind_root(&path).fs_err(&path)?;
        Ok(Root {
            fs,
            bound,
            path,
            binding,
        })
    }

    /// The [`ScopeFs`] for every write under the root. A path from
    /// [`Self::confine`] written through the `fs` given to [`Self::open`]
    /// can follow a folder that became a link after the check; written
    /// here, it cannot leave the root.
    pub fn writer(&self) -> &dyn ScopeFs {
        self.bound.as_deref().unwrap_or(self.fs)
    }

    /// Creates `name` (relative to the root) and each missing folder above
    /// it through [`Self::writer`], fsyncing each new folder and its parent.
    /// Returns the confined path.
    pub fn create_dirs(&self, name: &Path) -> Result<PathBuf, FsOpsError> {
        let target = self.confine(name)?;
        let relative = target.strip_prefix(&self.path).unwrap_or(Path::new(""));
        let mut dir = self.path.clone();
        for component in relative.components() {
            let parent = dir.clone();
            dir.push(component);
            if self.fs.symlink_metadata(&dir).is_ok() {
                continue;
            }
            match self.writer().fsops_create_dir(&dir) {
                Ok(()) => {
                    self.writer().fsops_fsync_dir(&dir).fs_err(&dir)?;
                    self.writer().fsops_fsync_dir(&parent).fs_err(&parent)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(FsOpsError::io(&dir, error)),
            }
        }
        Ok(target)
    }

    /// The root's own path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Re-reads the root's device and inode; fails with
    /// [`FsOpsError::RootMoved`] when they no longer match what
    /// [`Self::open`] captured.
    pub fn revalidate(&self) -> Result<(), FsOpsError> {
        let now = self.fs.fsops_device_inode(&self.path).fs_err(&self.path)?;
        if now != self.binding {
            return Err(FsOpsError::RootMoved {
                root: self.path.clone(),
            });
        }
        Ok(())
    }

    /// Proves `name` (a path relative to the root) stays inside it and
    /// returns the resolved path. Refuses an absolute `name`, a `..`
    /// segment, and a symlink anywhere along `name`'s existing ancestor
    /// chain that resolves outside the root - all before any byte is
    /// written.
    ///
    /// Each ancestor component is followed hop by hop (a symlink may point
    /// at another symlink) until it is not a symlink, re-checking after
    /// every hop that the path stays inside the root; a chain longer than
    /// [`MAX_SYMLINK_HOPS`] is refused rather than looped forever. The
    /// returned path is built from those resolved ancestors, not `name`
    /// joined lexically, so every primitive built on `confine` actually
    /// touches the directories it just validated.
    ///
    /// The leaf itself is not required to exist: [`stage`], [`link`], and
    /// [`write_file`] all confine a name that is about to be created. When
    /// the leaf already exists as a symlink it is not followed here -
    /// every primitive that finally touches it does so by rename, which
    /// replaces the directory entry without dereferencing it.
    pub fn confine(&self, name: &Path) -> Result<PathBuf, FsOpsError> {
        if name.as_os_str().is_empty() {
            return Ok(self.path.clone());
        }
        if name.is_absolute() {
            return Err(FsOpsError::escapes(name, "absolute path"));
        }
        if name
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(FsOpsError::escapes(name, "`..` segment"));
        }
        let components: Vec<_> = name.components().collect();
        let mut resolved = self.path.clone();
        for (i, component) in components.iter().enumerate() {
            resolved.push(component);
            if i + 1 == components.len() {
                break;
            }
            let mut hops = 0;
            while let Ok(facts) = self.fs.symlink_metadata(&resolved) {
                if facts.kind != FileKind::Symlink {
                    break;
                }
                hops += 1;
                if hops > MAX_SYMLINK_HOPS {
                    return Err(FsOpsError::escapes(
                        name,
                        "too many symlink hops resolving an ancestor",
                    ));
                }
                let target = self.fs.read_link(&resolved).fs_err(&resolved)?;
                let parent = resolved
                    .parent()
                    .unwrap_or(resolved.as_path())
                    .to_path_buf();
                resolved = join_lexical(&parent, &target);
                if resolved != self.path && !resolved.starts_with(&self.path) {
                    return Err(FsOpsError::escapes(
                        name,
                        "a symlink resolves outside the root",
                    ));
                }
            }
        }
        Ok(resolved)
    }
}

/// Cap on the symlink hops [`Root::confine`] follows while resolving one
/// ancestor component, so a symlink cycle fails fast instead of looping.
const MAX_SYMLINK_HOPS: usize = 40;

/// Fsyncs `dir`, then its parent, then on up through the root (inclusive) -
/// the durability order a structural change (a create, a rename, or a
/// removal) needs so the directory entry itself, not just the thing it
/// names, survives a crash.
fn fsync_up_to_root(root: &Root, mut dir: PathBuf) -> Result<(), FsOpsError> {
    loop {
        root.writer().fsops_fsync_dir(&dir).fs_err(&dir)?;
        if dir == root.path {
            return Ok(());
        }
        match dir.parent() {
            Some(parent) if parent == root.path || parent.starts_with(&root.path) => {
                dir = parent.to_path_buf();
            }
            _ => return Ok(()),
        }
    }
}

/// A folder built under a temp name next to its final place, fsynced, and
/// not yet visible under any name a scan would find.
pub struct Staged {
    path: PathBuf,
}

impl Staged {
    /// The staged folder's current (temp) path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Builds a folder under a fresh temp name inside `root`, writes every
/// `(relative path, bytes)` pair from `contents` into it, and fsyncs every
/// file and every directory it created - deepest first, then the staged
/// folder itself, then up to the root - before returning. Nothing outside
/// this call sees the folder yet: it sits under a name a scan never
/// matches.
pub fn stage(
    root: &Root,
    plan: &PlanWriter<'_>,
    contents: &[(PathBuf, Vec<u8>)],
) -> Result<Staged, FsOpsError> {
    stage_entries(
        RecordedStage::add(root, plan)?,
        true,
        contents
            .iter()
            .map(|(relative, bytes)| (relative.as_path(), bytes.as_slice(), None)),
    )
}

/// One file to write into a staged folder, with the permission bits it had
/// where it was read from. `mode` is `None` for bytes that never had a file
/// of their own, which get the process default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageFile {
    /// Path inside the staged folder.
    pub relative: PathBuf,
    /// File contents, or a link's target.
    pub bytes: Vec<u8>,
    /// The `0o777` permission bits to give the written file, or [`LINK_MODE`].
    pub mode: Option<u32>,
}

/// The [`StageFile::mode`] of a symbolic link, as in a git tree.
pub const LINK_MODE: u32 = 0o120_000;

/// [`stage`] for files that carry their own permission bits, so a restored
/// or copied `scripts/check.sh` stays executable.
pub fn stage_files(
    root: &Root,
    plan: &PlanWriter<'_>,
    contents: &[StageFile],
) -> Result<Staged, FsOpsError> {
    RecordedStage::add(root, plan)?.files(contents)
}

/// The permission bits of the folder at `path`, which new content for it keeps.
pub(crate) fn dir_mode(fs: &dyn ScopeFs, path: &Path) -> Option<u32> {
    let facts = fs.symlink_metadata(path).ok()?;
    facts.mode.filter(|_| facts.kind == FileKind::Dir)
}

/// [`stage_files`] in a folder that only the owner can open, so nobody else
/// can read a private file while it is put back. The caller gives the folder
/// its own permissions before the swap.
pub(crate) fn stage_private_files(
    root: &Root,
    plan: &PlanWriter<'_>,
    contents: &[StageFile],
) -> Result<Staged, FsOpsError> {
    let mut stage = RecordedStage::add(root, plan)?;
    stage.private = true;
    stage.files(contents)
}

/// A temporary path whose cleanup is already durable. Opening a plan
/// with its first stage avoids writing and syncing an empty plan first.
pub(crate) struct RecordedStage<'r> {
    root: &'r Root<'r>,
    path: PathBuf,
    /// Only the owner can open the folder while it is filled.
    pub(crate) private: bool,
}

impl<'r> RecordedStage<'r> {
    fn path(root: &Root) -> Result<PathBuf, FsOpsError> {
        root.revalidate()?;
        root.confine(Path::new(&format!(
            ".skill-studio-stage-{}",
            unique_suffix()
        )))
    }

    fn add(root: &'r Root<'r>, plan: &PlanWriter<'_>) -> Result<Self, FsOpsError> {
        let path = Self::path(root)?;
        plan.record_stage(&path).map_err(FsOpsError::Journal)?;
        Ok(Self {
            root,
            path,
            private: false,
        })
    }

    pub(crate) fn begin<'a>(
        root: &'r Root<'r>,
        journal: &'a dyn crate::ports::Journal,
        guard: &'a crate::ports::ExclusiveGuard,
        id: crate::identity::PlanId,
        now: chrono::DateTime<chrono::Utc>,
        label: String,
    ) -> Result<(PlanWriter<'a>, Self), FsOpsError> {
        let path = Self::path(root)?;
        let plan = PlanWriter::begin_stage(
            journal,
            guard,
            id,
            now,
            label,
            root.path().to_owned(),
            path.clone(),
        )
        .map_err(FsOpsError::Journal)?;
        let stage = Self {
            root,
            path,
            private: false,
        };
        Ok((plan, stage))
    }

    pub(crate) fn files(self, files: &[StageFile]) -> Result<Staged, FsOpsError> {
        self.write(files, true)
    }

    /// Only the cleanup record needs to survive a crash. The disposable
    /// input cannot be passed to swap. The output is synced separately. Only
    /// the owner can open it: it can hold a copy of a private folder.
    pub(crate) fn installer_input(mut self, files: &[StageFile]) -> Result<PathBuf, FsOpsError> {
        self.private = true;
        self.write(files, false).map(|stage| stage.path)
    }

    fn write(self, files: &[StageFile], durable: bool) -> Result<Staged, FsOpsError> {
        stage_entries(
            self,
            durable,
            files
                .iter()
                .map(|f| (f.relative.as_path(), f.bytes.as_slice(), f.mode)),
        )
    }
}

fn stage_entries<'c>(
    RecordedStage {
        root,
        path: tmp_path,
        private,
    }: RecordedStage<'_>,
    durable: bool,
    contents: impl Iterator<Item = (&'c Path, &'c [u8], Option<u32>)>,
) -> Result<Staged, FsOpsError> {
    root.writer()
        .fsops_create_dir(&tmp_path)
        .fs_err(&tmp_path)?;
    if private {
        root.writer()
            .fsops_set_dir_mode(&tmp_path, 0o700)
            .fs_err(&tmp_path)?;
    }

    let mut created_dirs = vec![tmp_path.clone()];
    for (relative, bytes, mode) in contents {
        if relative.is_absolute()
            || relative
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(FsOpsError::escapes(
                relative,
                "staged content path escapes the staged folder",
            ));
        }
        let components: Vec<_> = relative.components().collect();
        let mut dir = tmp_path.clone();
        for component in &components[..components.len().saturating_sub(1)] {
            dir.push(component);
            if root.fs.symlink_metadata(&dir).is_err() {
                root.writer().fsops_create_dir(&dir).fs_err(&dir)?;
                created_dirs.push(dir.clone());
            }
        }
        let file_path = tmp_path.join(relative);
        if mode == Some(LINK_MODE) {
            let target = Path::new(std::ffi::OsStr::from_bytes(bytes));
            root.writer()
                .fsops_symlink(target, &file_path)
                .fs_err(&file_path)?;
            continue;
        }
        match mode {
            Some(mode) => root
                .writer()
                .fsops_write_new_file_with_mode(&file_path, bytes, mode),
            None => root.writer().fsops_write_new_file(&file_path, bytes),
        }
        .fs_err(&file_path)?;
        if durable {
            root.writer()
                .fsops_fsync_file(&file_path)
                .fs_err(&file_path)?;
        }
    }

    if durable {
        created_dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for dir in &created_dirs {
            root.writer().fsops_fsync_dir(dir).fs_err(dir)?;
        }
        fsync_up_to_root(root, tmp_path.clone())?;
    }
    root.revalidate()?;
    Ok(Staged { path: tmp_path })
}

/// Add has no previous folder to replace. A folder created while the
/// installer was running belongs to somebody else, even when it is empty.
pub(crate) fn install_new(
    root: &Root,
    plan: &PlanWriter<'_>,
    name: &Path,
    staged: &Staged,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    let path = root.confine(name)?;
    let binding = root
        .fs
        .fsops_device_inode(&staged.path)
        .fs_err(&staged.path)?;
    plan.record_swap(&path, &staged.path, binding, None)
        .map_err(FsOpsError::Journal)?;
    root.writer()
        .fsops_rename_new(&staged.path, &path)
        .fs_err(&path)?;
    fsync_up_to_root(root, root.path().to_owned())?;
    root.revalidate()
}

/// Replaces the folder at `final_name` with `staged`. If one already sits
/// at `final_name`, it is moved into `quarantine_dir` (never deleted in
/// place); `staged` becomes `final_name`.
///
/// The one crash-critical step is [`ScopeFs::fsops_exchange`] (an old
/// folder existed - a single atomic swap of the two directory entries) or
/// a single rename (nothing was there before). Either way a process killed
/// at any point during `swap` leaves `final_name` showing the old folder
/// or the new one, never neither and never a mix of both; moving the
/// exchanged-out old folder into `quarantine_dir` afterward is cleanup, not
/// part of that guarantee.
///
/// When an old folder exists, the quarantine directory is confined and
/// created *before* the exchange: a bad quarantine path or a failed create
/// is refused with nothing committed, `final_name` still showing the old
/// folder. A failure *after* the exchange (the final
/// [`fsops_rename`](ScopeFs::fsops_rename) into quarantine) means the
/// opposite: the exchange is committed, `final_name` already shows the new
/// folder, and the old one is left sitting at `staged`'s temp path rather
/// than under `quarantine_dir`.
///
/// Refuses with [`FsOpsError::ReplacedBySymlink`], touching nothing, when
/// `final_name` exists but is not a directory - the shape a directory
/// replaced by a symlink between an earlier [`stage`] and this call would
/// take - and the same error, naming `quarantine_dir`'s resolved path, when
/// that already exists but is not a directory either (for example a
/// symlink pointing outside the root, which [`Root::confine`] would not
/// otherwise catch: it does not follow a name's own leaf).
pub fn swap(
    root: &Root,
    plan: &PlanWriter<'_>,
    final_name: &Path,
    staged: &Staged,
    quarantine_dir: &Path,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    let final_path = root.confine(final_name)?;
    let old_facts = root.fs.symlink_metadata(&final_path).ok();
    // The identity the exchange will give `final_path` once it lands -
    // captured now, before anything moves, so reversal can later tell
    // whether the exchange landed without needing a second fake filesystem
    // snapshot: a rename/exchange carries a directory's identity across the
    // name change, so `final_path`'s device/inode equals this afterward iff
    // the exchange ran.
    let staged_binding = root
        .fs
        .fsops_device_inode(&staged.path)
        .fs_err(&staged.path)?;

    match old_facts {
        None => {
            plan.record_swap(&final_path, &staged.path, staged_binding, None)
                .map_err(FsOpsError::Journal)?;
            root.writer()
                .fsops_rename(&staged.path, &final_path)
                .fs_err(&final_path)?;
        }
        Some(facts) if facts.kind == FileKind::Dir => {
            // Prepare the quarantine target *before* the exchange, so a
            // bad path or a failed create is refused with nothing
            // committed yet, rather than after the old folder has already
            // been swapped out.
            let quarantine_root = root.confine(quarantine_dir)?;
            let created_quarantine_dir = match root.fs.symlink_metadata(&quarantine_root) {
                Ok(existing) if existing.kind != FileKind::Dir => {
                    return Err(FsOpsError::ReplacedBySymlink {
                        path: quarantine_root,
                    });
                }
                Ok(_) => None,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    Some(quarantine_root.clone())
                }
                Err(error) => return Err(FsOpsError::io(&quarantine_root, error)),
            };
            let leaf = final_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("quarantined");
            let quarantine_target = quarantine_root.join(format!("{leaf}-{}", unique_suffix()));

            // The quarantine path is chosen and recorded before the
            // exchange runs: a crash between the exchange and the
            // follow-up move into quarantine still leaves reversal knowing
            // exactly where the old folder must have gone.
            plan.record_swap_with_parent(
                &final_path,
                &staged.path,
                staged_binding,
                Some(quarantine_target.clone()),
                created_quarantine_dir.clone(),
            )
            .map_err(FsOpsError::Journal)?;
            if created_quarantine_dir.is_some() {
                root.writer()
                    .fsops_create_dir(&quarantine_root)
                    .fs_err(&quarantine_root)?;
                fsync_up_to_root(root, quarantine_root.clone())?;
            }
            root.writer()
                .fsops_exchange(&staged.path, &final_path)
                .fs_err(&final_path)?;
            // `final_path` already shows the new content: the exchange
            // above is the commit point. The old content now sits at
            // `staged.path`, under its temp name; moving it into
            // quarantine is durability for the *old* copy, not for this
            // operation's own correctness.
            root.writer()
                .fsops_rename(&staged.path, &quarantine_target)
                .fs_err(&quarantine_target)?;
        }
        Some(_) => {
            return Err(FsOpsError::ReplacedBySymlink { path: final_path });
        }
    }

    let parent = final_path.parent().unwrap_or(root.path()).to_path_buf();
    fsync_up_to_root(root, parent)?;
    root.revalidate()?;
    Ok(())
}

/// Creates a symlink at `name` pointing at `target`, under a temp name
/// first and then renamed into place, so the link only ever appears fully
/// formed.
pub fn link(
    root: &Root,
    plan: &PlanWriter<'_>,
    name: &Path,
    target: &Path,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    let link_path = root.confine(name)?;
    let previous_target = match root.fs.symlink_metadata(&link_path) {
        Ok(facts) if facts.kind == FileKind::Symlink => {
            Some(root.fs.read_link(&link_path).fs_err(&link_path)?)
        }
        // A regular file (or anything else that isn't a symlink) at
        // `link_path` would be silently replaced by the rename below and
        // lost for good - reversal only ever restores a previous *link*
        // target, never a file's bytes. Refuse instead of renaming over it.
        Ok(_) => return Err(FsOpsError::WouldReplaceFile { path: link_path }),
        Err(_) => None,
    };
    let parent = link_path.parent().unwrap_or(root.path()).to_path_buf();
    let leaf = link_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("link");
    let tmp_path = parent.join(format!(".{leaf}-{}", unique_suffix()));

    // Recorded before the rename that makes the new link visible, with the
    // target it will point at so reversal can later tell whether that
    // rename landed.
    plan.record_link_with_temp(&link_path, target, previous_target, Some(tmp_path.clone()))
        .map_err(FsOpsError::Journal)?;
    root.writer()
        .fsops_symlink(target, &tmp_path)
        .fs_err(&tmp_path)?;
    root.writer()
        .fsops_rename(&tmp_path, &link_path)
        .fs_err(&link_path)?;
    fsync_up_to_root(root, parent)?;
    root.revalidate()?;
    Ok(())
}

/// What [`read_stamp`] captured about a target before a [`write_file`]
/// call, so the write can be refused if the target changed underneath the
/// caller.
///
/// The stamp is the target's SHA-256 content hash (or that it was absent),
/// not its length plus mtime: a length-plus-mtime stamp can miss a same-
/// second edit that keeps the length unchanged, which a content hash
/// cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadStamp {
    /// Nothing was at the path when it was read.
    Absent,
    /// The path held a file with this SHA-256 hash.
    Present([u8; 32]),
}

/// Reads `path`'s current stamp through `fs`, for a caller to hold and pass
/// back to [`write_file`] once it has decided what to write.
pub fn read_stamp(fs: &dyn ScopeFs, path: &Path) -> Result<ReadStamp, FsOpsError> {
    match fs.symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ReadStamp::Absent),
        Err(error) => return Err(FsOpsError::io(path, error)),
    }
    let bytes = fs
        .read_capped(path, crate::journal::MAX_BACKUP_BYTES)
        .fs_err(path)?;
    Ok(ReadStamp::Present(sha256(&bytes)))
}

/// Whether `path` is still a link whose text hashes the same as `expected`.
///
/// Callers read the link, keep [`crate::events::link_fingerprint`] of that
/// text, and call this again immediately before a remove. The second read
/// uses the open directory that holds the entry
/// ([`ScopeFs::fsops_open_dir`]), so it sees that directory's entry rather
/// than resolving the path from scratch. `Ok(false)` means the entry is
/// missing, not a link, or points somewhere else: leave it and record nothing.
pub(crate) fn link_text_unchanged(
    fs: &dyn ScopeFs,
    path: &Path,
    expected: &Path,
) -> Result<bool, FsOpsError> {
    let Some(live) = read_held_link(fs, path)? else {
        return Ok(false);
    };
    Ok(crate::events::link_fingerprint(&live) == crate::events::link_fingerprint(expected))
}

/// The link text of `path`, read through the directory handle that holds it.
/// `Ok(None)` when nothing there is a link.
fn read_held_link(fs: &dyn ScopeFs, path: &Path) -> Result<Option<PathBuf>, FsOpsError> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return Ok(None);
    };
    let held = match fs.fsops_open_dir(parent) {
        Ok(held) => held,
        Err(error) if changed_entry(&error) => return Ok(None),
        Err(error) => return Err(FsOpsError::io(parent, error)),
    };
    let read = match held {
        Some(dir) => dir.read_link(name),
        None => fs.read_link(path),
    };
    match read {
        Ok(target) => Ok(Some(target)),
        Err(error) if changed_entry(&error) => Ok(None),
        Err(error) => Err(FsOpsError::io(path, error)),
    }
}

fn changed_entry(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound
            | std::io::ErrorKind::InvalidInput
            | std::io::ErrorKind::NotADirectory
    )
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Writes `bytes` to `name` through a temp file, fsync, and rename.
///
/// Refuses with [`FsOpsError::StaleRead`], leaving the current target
/// untouched, when the target's content no longer matches `expected` - the
/// [`ReadStamp`] the caller captured with [`read_stamp`] before deciding
/// what `bytes` should be.
pub fn write_file(
    root: &Root,
    plan: &PlanWriter<'_>,
    name: &Path,
    bytes: &[u8],
    expected: &ReadStamp,
) -> Result<(), FsOpsError> {
    write_file_with_create_mode(root, plan, name, bytes, expected, 0o644)
}

/// Journaled replacement with a private creation mode for new configuration files.
pub(crate) fn write_file_with_create_mode(
    root: &Root,
    plan: &PlanWriter<'_>,
    name: &Path,
    bytes: &[u8],
    expected: &ReadStamp,
    create_mode: u32,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    let target = root.confine(name)?;
    // Captured once, up front: both this call's stale-read check and the
    // journal backup below need the target's pre-write bytes, and reading
    // here yields the backup; replace_checked validates again after syncing the temporary.
    let facts = match root.fs.symlink_metadata(&target) {
        Ok(facts) => Some(facts),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(FsOpsError::io(&target, error)),
    };
    let previous = if facts.is_some() {
        Some(root.fs.read_capped(&target, crate::journal::MAX_BACKUP_BYTES).map_err(|error| {
            FsOpsError::io(&target, std::io::Error::new(error.kind(),
                format!("Could not back up target within the 64 MiB limit; write refused before changing the target: {error}")))
        })?)
    } else {
        None
    };
    let previous_link = if facts
        .as_ref()
        .is_some_and(|facts| facts.kind == FileKind::Symlink)
    {
        Some(root.fs.read_link(&target).fs_err(&target)?)
    } else {
        None
    };
    let previous_mode = facts
        .as_ref()
        .filter(|facts| facts.kind == FileKind::File)
        .and_then(|facts| facts.mode);
    let current = match &previous {
        Some(bytes) => ReadStamp::Present(sha256(bytes)),
        None => ReadStamp::Absent,
    };
    if &current != expected {
        return Err(FsOpsError::StaleRead { path: target });
    }

    let (parent, tmp_path) = temporary_beside(root, &target);

    // Recorded before the rename that puts the new bytes in place: when
    // `previous` is `Some`, this fsyncs it into the plan's own backup store
    // first, so a crash right after the rename below still has somewhere
    // durable to restore from.
    let backup_bytes = if previous_link.is_some() {
        None
    } else {
        previous.as_deref()
    };
    plan.record_write_file_with_state(
        &target,
        backup_bytes,
        Some(tmp_path.clone()),
        previous_link,
        previous_mode,
        Some(crate::events::regular_file_fingerprint(bytes)),
    )
    .map_err(FsOpsError::Journal)?;
    replace_checked(
        root,
        &target,
        &tmp_path,
        bytes,
        previous_mode.unwrap_or(create_mode),
        facts.as_ref().map(|f| f.kind),
        expected,
    )?;
    fsync_up_to_root(root, parent)?;
    root.revalidate()
}

/// The folder that holds `target`, and a new hidden name in it to write through.
fn temporary_beside(root: &Root, target: &Path) -> (PathBuf, PathBuf) {
    let parent = target.parent().unwrap_or(root.path()).to_path_buf();
    let leaf = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("write");
    let temporary = parent.join(format!(".{leaf}-{}.tmp", unique_suffix()));
    (parent, temporary)
}

/// [`write_file`] without the journal backup, for a file that another tool
/// owns and may write at any time: the caller's own record holds what it
/// changes. Refuses with [`FsOpsError::StaleRead`], leaving the file as it
/// is, when it no longer matches `expected`.
pub(crate) fn write_file_unjournaled(
    root: &Root,
    name: &Path,
    bytes: &[u8],
    expected: &ReadStamp,
) -> Result<(), FsOpsError> {
    write_file_unjournaled_with_create_mode(root, name, bytes, expected, 0o644)
}

pub(crate) fn write_file_unjournaled_with_create_mode(
    root: &Root,
    name: &Path,
    bytes: &[u8],
    expected: &ReadStamp,
    create_mode: u32,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    let target = root.confine(name)?;
    let facts = match root.fs.symlink_metadata(&target) {
        Ok(facts) => Some(facts),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(FsOpsError::io(&target, error)),
    };
    let mode = facts
        .as_ref()
        .filter(|facts| facts.kind == FileKind::File)
        .and_then(|facts| facts.mode);
    let (_, temporary) = temporary_beside(root, &target);
    replace_checked(
        root,
        &target,
        &temporary,
        bytes,
        mode.unwrap_or(create_mode),
        facts.map(|facts| facts.kind),
        expected,
    )?;
    root.revalidate()
}

/// A durable fact about a backed-up replacement, recorded in Activity as it happens.
pub(crate) enum Publication {
    /// The staged file's device and inode, before it can reach the live name.
    Prepared((u64, u64)),
    /// The live name now holds the new state. Recorded before the folder sync,
    /// so a later sync error cannot hide a replacement that already happened.
    Published,
}

/// Where Skill Studio keeps a file it displaced: a hidden entry at the top of
/// the write root. Root readers skip dot-prefixed entries, and the file stays
/// out of the skill folder, so copies, hashes and installs never include it.
pub(crate) fn retained_file_path(root: &Path, label: &str) -> PathBuf {
    root.join(format!(".skill-studio-{label}"))
}

/// Publishes a regular file whose previous state is already backed up in Activity.
pub(crate) fn replace_backed_up_file(
    root: &Root,
    name: &Path,
    temporary: &Path,
    bytes: &[u8],
    expected: Option<&crate::identity::Fingerprint>,
    mut record: impl FnMut(Publication) -> Result<(), CoreError>,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    let path = root.confine(name)?;
    let (kind, mode) = match root.fs.symlink_metadata(&path) {
        Ok(facts) if facts.kind == FileKind::File => {
            (Some(FileKind::File), facts.mode.unwrap_or(0o644))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && expected.is_none() => {
            (None, 0o644)
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(FsOpsError::io(&path, error))
        }
        _ => return Err(FsOpsError::StaleRead { path }),
    };
    let writer = root.writer();
    writer
        .fsops_write_new_file_with_mode(temporary, bytes, mode)
        .fs_err(temporary)?;
    let mut publish = || {
        writer.fsops_fsync_file(temporary).fs_err(temporary)?;
        writer.fsops_fsync_dir(root.path()).fs_err(root.path())?;
        let identity = writer.fsops_device_inode(temporary).fs_err(temporary)?;
        record(Publication::Prepared(identity)).map_err(FsOpsError::Journal)?;
        check_backed_up_file(root, &path, expected)?;
        if kind.is_some() {
            writer.fsops_exchange(temporary, &path)
        } else {
            writer.fsops_rename_new(temporary, &path)
        }
        .map_err(|error| publication_error(&path, error))
    };
    if let Err(error) = publish() {
        writer.fsops_remove_file(temporary).fs_err(temporary)?;
        return Err(error);
    }
    if kind.is_some() {
        // Put back an intervening save observed on the displaced inode.
        if let Err(conflict) = check_backed_up_file(root, temporary, expected) {
            writer.fsops_exchange(temporary, &path).fs_err(temporary)?;
            let ours = crate::events::regular_file_fingerprint(bytes);
            if check_backed_up_file(root, temporary, Some(&ours)).is_err() {
                return Err(preserved_edit(temporary));
            }
            // An editor may still hold the inode that briefly occupied the live name.
            return Err(match conflict {
                FsOpsError::StaleRead { .. } => FsOpsError::StaleRead { path },
                error => error,
            });
        }
    }
    record(Publication::Published).map_err(FsOpsError::Journal)?;
    fsync_up_to_root(root, path.parent().unwrap_or(root.path()).to_owned())?;
    root.revalidate()
}

fn publication_error(path: &Path, error: std::io::Error) -> FsOpsError {
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists => FsOpsError::StaleRead {
            path: path.to_owned(),
        },
        _ => FsOpsError::io(path, error),
    }
}

fn preserved_edit(path: &Path) -> FsOpsError {
    FsOpsError::io(
        path,
        std::io::Error::other("a concurrent edit was preserved here; review it before retrying"),
    )
}

/// Moves the file aside before validating its bytes so a concurrent save is
/// kept even if it arrives between the last read and the removal.
pub(crate) fn remove_backed_up_file(
    root: &Root,
    name: &Path,
    temporary: &Path,
    expected: Option<&crate::identity::Fingerprint>,
    mut record: impl FnMut(Publication) -> Result<(), CoreError>,
) -> Result<(), FsOpsError> {
    let target = root.confine(name)?;
    if expected.is_none() {
        return check_backed_up_file(root, &target, expected);
    }
    check_backed_up_file(root, &target, expected)?;
    let writer = root.writer();
    writer
        .fsops_rename_new(&target, temporary)
        .map_err(|error| publication_error(&target, error))?;
    if check_backed_up_file(root, temporary, expected).is_err() {
        writer
            .fsops_rename_new(temporary, &target)
            .map_err(|_| preserved_edit(temporary))?;
        return Err(FsOpsError::StaleRead { path: target });
    }
    record(Publication::Published).map_err(FsOpsError::Journal)?;
    fsync_up_to_root(root, target.parent().unwrap_or(root.path()).to_owned())?;
    root.revalidate()
}

fn check_backed_up_file(
    root: &Root,
    path: &Path,
    expected: Option<&crate::identity::Fingerprint>,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    match root.fs.symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && expected.is_none() => {
            return Ok(())
        }
        Ok(facts) if facts.kind == FileKind::File && expected.is_some() => {
            let bytes = root
                .fs
                .read_capped(path, crate::journal::MAX_BACKUP_BYTES)
                .fs_err(path)?;
            if Some(&crate::events::regular_file_fingerprint(&bytes)) == expected {
                return Ok(());
            }
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(FsOpsError::io(path, error))
        }
        _ => {}
    }
    Err(FsOpsError::StaleRead {
        path: path.to_owned(),
    })
}

fn check_file_unchanged(
    root: &Root,
    target: &Path,
    kind: Option<FileKind>,
    expected: &ReadStamp,
) -> Result<(), FsOpsError> {
    root.revalidate()?;
    let live_kind = match root.fs.symlink_metadata(target) {
        Ok(facts) => Some(facts.kind),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(FsOpsError::io(target, error)),
    };
    if live_kind != kind || &read_stamp(root.fs, target)? != expected {
        return Err(FsOpsError::StaleRead {
            path: target.to_owned(),
        });
    }
    Ok(())
}

fn replace_checked(
    root: &Root,
    target: &Path,
    temporary: &Path,
    bytes: &[u8],
    mode: u32,
    kind: Option<FileKind>,
    expected: &ReadStamp,
) -> Result<(), FsOpsError> {
    let writer = root.writer();
    writer
        .fsops_write_new_file_with_mode(temporary, bytes, mode)
        .fs_err(temporary)?;
    let commit = || {
        writer.fsops_fsync_file(temporary).fs_err(temporary)?;
        check_file_unchanged(root, target, kind, expected)?;
        writer.fsops_rename(temporary, target).fs_err(target)
    };
    let result = commit();
    if result.is_err() {
        writer.fsops_remove_file(temporary).fs_err(temporary)?;
    }
    result
}
