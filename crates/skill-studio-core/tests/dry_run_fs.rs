// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The dry run's filesystem layer reads like the disk would after the same
//! writes, and leaves the disk as it was.
//!
//! Each case runs one random sequence of writes twice: through
//! [`DryRunFs`] over a folder, and straight on a copy of that folder. Every
//! write must succeed or fail the same way on both; afterwards the layer
//! must read like the copy, by path and through a folder handle, every path
//! must resolve the same way, the folder under the layer must be unchanged,
//! and [`DryRunFs::changes`] must name each path that differs, with the
//! right kind of change, and nothing else.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use proptest::prelude::*;
use skill_studio_core::dry_run_fs::{DryRunFs, PathChange};
use skill_studio_core::ports::{
    confine, DirHandle, ExclusiveGuard, FileKind, LeaseMode, LeaseProvider, ScopeFs,
};
use skill_studio_core::scope::{NormalizedScope, RuntimeScope};
use skill_studio_core::testing::FakeLease;
use skill_studio_host::{process_umask, set_process_umask, RealFs};

/// The dry-run cases share the process umask. One holds this while it changes
/// the mask so the other does not create a file in the gap.
fn umask_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

struct UmaskRestore(u32);

impl Drop for UmaskRestore {
    fn drop(&mut self) {
        let _ = set_process_umask(self.0);
    }
}

/// One path, with its permission bits.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Dir(u32),
    File(Vec<u8>, u32),
    Link(PathBuf),
}

/// Every path under `base`, read without following links.
fn read_tree(fs: &dyn ScopeFs, base: &Path) -> BTreeMap<PathBuf, Item> {
    let mut tree = BTreeMap::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs.read_dir(&dir).unwrap() {
            // The real `write_atomic` leaves its temp file behind when the
            // final rename fails, as onto a folder.
            if entry.name.starts_with('.') && entry.name.contains(".tmp-") {
                continue;
            }
            let path = dir.join(&entry.name);
            let relative = path.strip_prefix(base).unwrap().to_path_buf();
            let facts = fs.symlink_metadata(&path).unwrap();
            let mode = facts.mode.unwrap() & 0o7777;
            let item = match facts.kind {
                FileKind::Dir => {
                    stack.push(path.clone());
                    Item::Dir(mode)
                }
                FileKind::Symlink => Item::Link(fs.read_link(&path).unwrap()),
                _ => Item::File(fs.read_capped(&path, 1 << 20).unwrap(), mode),
            };
            tree.insert(relative, item);
        }
    }
    tree
}

/// Every path under the folder `dir` holds, read through its handle.
fn read_handle(dir: &dyn DirHandle, relative: &Path, tree: &mut BTreeMap<PathBuf, Item>) {
    for entry in dir.entries().unwrap() {
        let path = relative.join(&entry.name);
        let item = match dir.kind(&entry.name).unwrap() {
            FileKind::Dir => {
                let inner = dir.open_dir(&entry.name).unwrap();
                read_handle(&*inner, &path, tree);
                // A handle reports no folder mode; the tree read by path does.
                Item::Dir(0)
            }
            FileKind::Symlink => Item::Link(dir.read_link(&entry.name).unwrap()),
            _ => {
                let (bytes, mode) = dir.read_file(&entry.name, 1 << 20).unwrap();
                Item::File(bytes, mode)
            }
        };
        tree.insert(path, item);
    }
}

fn seed(base: &Path) {
    std::fs::create_dir_all(base.join("a/b")).unwrap();
    std::fs::create_dir_all(base.join("c")).unwrap();
    std::fs::write(base.join("a/f"), b"f").unwrap();
    std::fs::write(base.join("a/b/g"), b"g").unwrap();
    std::fs::write(base.join("h"), b"h").unwrap();
    // A skill's script: a move must keep it executable.
    std::fs::set_permissions(base.join("a/b/g"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("a", base.join("to-a")).unwrap();
    std::os::unix::fs::symlink("../c", base.join("a/to-c")).unwrap();
}

#[derive(Debug, Clone)]
enum Write {
    CreateDir(&'static str),
    NewFile(&'static str, u8),
    Rename(&'static str, &'static str),
    RenameNew(&'static str, &'static str),
    RemoveFile(&'static str),
    RemoveDir(&'static str),
    Link(&'static str, &'static str),
    Exchange(&'static str, &'static str),
    Atomic(&'static str, u8),
    CreateAll(&'static str),
}

const PATHS: [&str; 27] = [
    "a",
    "a/b",
    "a/f",
    "a/b/g",
    "a/to-c",
    "a/new",
    "c",
    "c/x",
    "h",
    "to-a",
    "to-a/f",
    "to-a/b",
    "to-a/new",
    "new",
    "new/y",
    "a/to-c/z",
    "to-a/../h",
    "new/../h",
    "a/to-c/../a",
    // The same names in another case. On a case-insensitive volume these are
    // the names above; on a case-sensitive one they are different entries.
    "A",
    "A/F",
    "a/F",
    "a/b/G",
    "C",
    "H",
    "To-a",
    "a/New",
];

fn path() -> impl Strategy<Value = &'static str> {
    prop::sample::select(PATHS.to_vec())
}

fn link_target() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["a", "../a", "c", "missing", "b"])
}

fn write() -> impl Strategy<Value = Write> {
    prop_oneof![
        path().prop_map(Write::CreateDir),
        (path(), any::<u8>()).prop_map(|(p, b)| Write::NewFile(p, b)),
        (path(), path()).prop_map(|(a, b)| Write::Rename(a, b)),
        (path(), path()).prop_map(|(a, b)| Write::RenameNew(a, b)),
        path().prop_map(Write::RemoveFile),
        path().prop_map(Write::RemoveDir),
        (link_target(), path()).prop_map(|(t, p)| Write::Link(t, p)),
        (path(), path()).prop_map(|(a, b)| Write::Exchange(a, b)),
        (path(), any::<u8>()).prop_map(|(p, b)| Write::Atomic(p, b)),
        path().prop_map(Write::CreateAll),
    ]
}

/// One side of a case: a filesystem over the folder `base`, and what its
/// scoped writes need.
struct Side<'a> {
    fs: &'a dyn ScopeFs,
    base: &'a Path,
    scope: NormalizedScope,
    guard: ExclusiveGuard,
}

impl<'a> Side<'a> {
    fn new(fs: &'a dyn ScopeFs, base: &'a Path) -> Self {
        let scope = NormalizedScope::normalize(&RuntimeScope::fixture(base), fs).unwrap();
        let handle = FakeLease::default()
            .acquire(&[], LeaseMode::Exclusive, Duration::from_secs(0))
            .unwrap();
        Side {
            fs,
            base,
            scope,
            guard: ExclusiveGuard::from_handle(handle),
        }
    }

    /// Where `path` resolves, relative to the base, or `None` when it
    /// does not exist.
    fn canonical(&self, path: &str) -> Option<PathBuf> {
        let resolved = self.fs.canonicalize(&self.base.join(path)).ok()?;
        Some(resolved.strip_prefix(self.base).unwrap().to_path_buf())
    }

    fn apply(&self, write: &Write) -> bool {
        let (fs, base) = (self.fs, self.base);
        let at = |p: &str| base.join(p);
        let scoped = |p: &str| confine(&self.scope, fs, &at(p)).map_err(|_| ());
        match write {
            Write::Atomic(p, byte) => {
                return scoped(p)
                    .and_then(|path| {
                        fs.write_atomic(&self.guard, &path, &[*byte])
                            .map_err(|_| ())
                    })
                    .is_ok()
            }
            Write::CreateAll(p) => {
                return scoped(p)
                    .and_then(|path| fs.create_dir_all(&self.guard, &path).map_err(|_| ()))
                    .is_ok()
            }
            _ => {}
        }
        apply(fs, base, write)
    }
}

fn apply(fs: &dyn ScopeFs, base: &Path, write: &Write) -> bool {
    let at = |p: &str| base.join(p);
    match write {
        Write::CreateDir(p) => fs.fsops_create_dir(&at(p)),
        Write::NewFile(p, byte) => fs.fsops_write_new_file(&at(p), &[*byte]),
        Write::Rename(a, b) => fs.fsops_rename(&at(a), &at(b)),
        Write::RenameNew(a, b) => fs.fsops_rename_new(&at(a), &at(b)),
        Write::RemoveFile(p) => fs.fsops_remove_file(&at(p)),
        Write::RemoveDir(p) => fs.fsops_remove_dir(&at(p)),
        Write::Link(target, p) => fs.fsops_symlink(Path::new(target), &at(p)),
        Write::Exchange(a, b) => fs.fsops_exchange(&at(a), &at(b)),
        Write::Atomic(..) | Write::CreateAll(_) => unreachable!("scoped writes go through Side"),
    }
    .is_ok()
}

fn covered(changes: &[PathChange], base: &Path, relative: &Path) -> bool {
    let path = base.join(relative);
    changes.iter().any(|change| match change {
        PathChange::Added(top) | PathChange::Removed(top) | PathChange::Changed(top) => {
            path.starts_with(top)
        }
        PathChange::Moved(from, to) => path.starts_with(from) || path.starts_with(to),
    })
}

/// Why `change` does not describe what happened between `before` and
/// `after`, if it does not.
fn wrong(
    change: &PathChange,
    base: &Path,
    before: &BTreeMap<PathBuf, Item>,
    after: &BTreeMap<PathBuf, Item>,
) -> Option<String> {
    let relative = |path: &Path| path.strip_prefix(base).unwrap().to_path_buf();
    let differs_under = |top: &Path| {
        before
            .keys()
            .chain(after.keys())
            .any(|path| path.starts_with(top) && before.get(path) != after.get(path))
    };
    let ok = match change {
        PathChange::Added(path) => {
            let path = relative(path);
            !before.contains_key(&path) && after.contains_key(&path)
        }
        PathChange::Removed(path) => {
            let path = relative(path);
            before.contains_key(&path) && !after.contains_key(&path)
        }
        PathChange::Changed(path) => {
            let path = relative(path);
            before.contains_key(&path) && after.contains_key(&path) && differs_under(&path)
        }
        PathChange::Moved(from, to) => {
            let (from, to) = (relative(from), relative(to));
            before.contains_key(&from) && !after.contains_key(&from) && after.contains_key(&to)
        }
    };
    (!ok).then(|| format!("{change:?} is not what happened"))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn a_dry_run_reads_like_the_disk_after_the_same_writes_and_leaves_the_disk_as_it_was(
        writes in prop::collection::vec(write(), 1..8),
    ) {
        let _lock = umask_lock();
        // `077` is not the mask these trees are usually created under, so a
        // layer that always stores `0755` and `0644` disagrees with the copy.
        let _restore = UmaskRestore(set_process_umask(0o077));
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (disk, copy) = (root.join("disk"), root.join("copy"));
        seed(&disk);
        seed(&copy);
        let real: Arc<dyn ScopeFs> = Arc::new(RealFs::new());
        let before = read_tree(real.as_ref(), &disk);
        let layer = DryRunFs::new(real.clone(), process_umask().unwrap());
        let dry = Side::new(&layer, &disk);
        let wet = Side::new(real.as_ref(), &copy);

        for write in &writes {
            let on_layer = dry.apply(write);
            let on_copy = wet.apply(write);
            prop_assert_eq!(on_layer, on_copy, "{:?} succeeded on one side only", write);
        }

        let expected = read_tree(real.as_ref(), &copy);
        prop_assert_eq!(&read_tree(&layer, &disk), &expected);
        let mut through_handle = BTreeMap::new();
        let handle = layer.fsops_open_dir(&disk).unwrap().unwrap();
        read_handle(&*handle, Path::new(""), &mut through_handle);
        let without_folder_modes: BTreeMap<PathBuf, Item> = expected
            .iter()
            .map(|(path, item)| match item {
                Item::Dir(_) => (path.clone(), Item::Dir(0)),
                item => (path.clone(), item.clone()),
            })
            .collect();
        prop_assert_eq!(&through_handle, &without_folder_modes);
        // macOS `realpath` takes a file before `..` as a folder, where the
        // kernel refuses it; the writes above cover `..` the kernel's way.
        for path in PATHS.iter().filter(|path| !path.contains("..")) {
            prop_assert_eq!(dry.canonical(path), wet.canonical(path), "{} resolves differently", path);
        }
        prop_assert_eq!(&read_tree(real.as_ref(), &disk), &before);
        let changes = layer.changes().unwrap();
        for change in &changes {
            prop_assert!(wrong(change, &disk, &before, &expected).is_none(), "{:?} in {:?}", change, changes);
        }
        for relative in before.keys().chain(expected.keys()) {
            if before.get(relative) != expected.get(relative) {
                prop_assert!(
                    covered(&changes, &disk, relative),
                    "{} differs but no change covers it: {:?}",
                    relative.display(),
                    changes
                );
            }
        }
    }
}

/// A renamed skill folder shows as one move, not a removal and an addition:
/// the answer of a dry-run park says where each skill went.
#[test]
fn a_renamed_folder_shows_as_one_move() {
    let _lock = umask_lock();
    let temp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(temp.path()).unwrap();
    seed(&base);
    let layer = DryRunFs::new(Arc::new(RealFs::new()), process_umask().unwrap());
    layer
        .fsops_rename(&base.join("a/b"), &base.join("c/b"))
        .unwrap();
    assert_eq!(
        layer.changes().unwrap(),
        vec![PathChange::Moved(base.join("a/b"), base.join("c/b"))]
    );
}

/// True when `dir`'s volume treats `Name` and `name` as the same entry.
fn volume_folds_case(dir: &Path) -> bool {
    let marker = dir.join("CaseFoldProbe");
    std::fs::create_dir(&marker).unwrap();
    let folds = dir.join("casefoldprobe").exists();
    let _ = std::fs::remove_dir(&marker);
    folds
}

/// After Demo→Scripts, opening SCRIPTS must use the stored spelling so a
/// listing through that handle still sees the folder's files.
#[test]
fn opening_a_renamed_folder_by_another_case_lists_its_files() {
    let _lock = umask_lock();
    let temp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(temp.path()).unwrap();
    if !volume_folds_case(&base) {
        return;
    }
    let demo = base.join("Demo");
    std::fs::create_dir(&demo).unwrap();
    std::fs::write(demo.join("skill.md"), b"hi").unwrap();
    let layer = DryRunFs::new(Arc::new(RealFs::new()), process_umask().unwrap());
    layer
        .fsops_rename(&base.join("Demo"), &base.join("Scripts"))
        .unwrap();
    let root = layer.fsops_open_dir(&base).unwrap().unwrap();
    let scripts = root.open_dir("SCRIPTS").unwrap();
    let names: Vec<_> = scripts
        .entries()
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(names, vec!["skill.md".to_string()]);
    let (bytes, _) = scripts.read_file("skill.md", 64).unwrap();
    assert_eq!(bytes, b"hi");
}

/// Removing École must hide école too on a case-insensitive volume, or a
/// dry-run preview still shows the old file bytes.
#[test]
fn removing_a_non_ascii_name_hides_its_folded_spelling() {
    let _lock = umask_lock();
    let temp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(temp.path()).unwrap();
    if !volume_folds_case(&base) {
        return;
    }
    std::fs::write(base.join("École"), b"old").unwrap();
    // The volume must fold these two spellings; otherwise this is not the bug.
    if std::fs::read(base.join("école")).ok().as_deref() != Some(b"old".as_slice()) {
        return;
    }
    let layer = DryRunFs::new(Arc::new(RealFs::new()), process_umask().unwrap());
    layer.fsops_remove_file(&base.join("École")).unwrap();
    assert!(
        layer.read_capped(&base.join("école"), 64).is_err(),
        "école must not still read the removed École file"
    );
}

/// Removing the composed spelling must also hide the decomposed one on a
/// case-insensitive volume (macOS stores NFD; callers may pass NFC).
#[test]
fn removing_composed_hides_decomposed_spelling() {
    let _lock = umask_lock();
    let temp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(temp.path()).unwrap();
    if !volume_folds_case(&base) {
        return;
    }
    let cases = [
        // Latin-1 acute
        ("École", "e\u{0301}cole"),
        // Latin Extended Additional breve+acute (Vietnamese ắ), which the
        // first local table missed.
        ("Đắk", "đa\u{0306}\u{0301}k"),
    ];
    for (composed, decomposed) in cases {
        std::fs::write(base.join(composed), b"old").unwrap();
        if std::fs::read(base.join(decomposed)).ok().as_deref() != Some(b"old".as_slice()) {
            let _ = std::fs::remove_file(base.join(composed));
            continue;
        }
        let layer = DryRunFs::new(Arc::new(RealFs::new()), process_umask().unwrap());
        layer.fsops_remove_file(&base.join(composed)).unwrap();
        assert!(
            layer.read_capped(&base.join(decomposed), 64).is_err(),
            "{decomposed} must not still read the removed {composed} file"
        );
        let _ = std::fs::remove_file(base.join(composed));
    }
}
