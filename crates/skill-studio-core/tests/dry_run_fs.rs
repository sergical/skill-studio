// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The dry run's filesystem layer reads like the disk would after the same
//! writes, and leaves the disk as it was.
//!
//! Each case runs one random sequence of writes twice: through
//! [`DryRunFs`] over a folder, and straight on a copy of that folder. Every
//! write must succeed or fail the same way on both; afterwards the layer
//! must read like the copy, the folder under it must be unchanged, and
//! [`DryRunFs::changes`] must cover every path that differs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use proptest::prelude::*;
use skill_studio_core::dry_run_fs::{DryRunFs, PathChange};
use skill_studio_core::ports::{FileKind, ScopeFs};
use skill_studio_host::RealFs;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Dir,
    File(Vec<u8>),
    Link(PathBuf),
}

/// Every path under `base`, read without following links.
fn read_tree(fs: &dyn ScopeFs, base: &Path) -> BTreeMap<PathBuf, Item> {
    let mut tree = BTreeMap::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs.read_dir(&dir).unwrap() {
            let path = dir.join(&entry.name);
            let relative = path.strip_prefix(base).unwrap().to_path_buf();
            let item = match fs.symlink_metadata(&path).unwrap().kind {
                FileKind::Dir => {
                    stack.push(path.clone());
                    Item::Dir
                }
                FileKind::Symlink => Item::Link(fs.read_link(&path).unwrap()),
                _ => Item::File(fs.read_capped(&path, 1 << 20).unwrap()),
            };
            tree.insert(relative, item);
        }
    }
    tree
}

fn seed(base: &Path) {
    std::fs::create_dir_all(base.join("a/b")).unwrap();
    std::fs::create_dir_all(base.join("c")).unwrap();
    std::fs::write(base.join("a/f"), b"f").unwrap();
    std::fs::write(base.join("a/b/g"), b"g").unwrap();
    std::fs::write(base.join("h"), b"h").unwrap();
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
}

fn path() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "a", "a/b", "a/f", "a/b/g", "a/to-c", "a/new", "c", "c/x", "h", "to-a", "to-a/f", "to-a/b",
        "to-a/new", "new", "new/y", "a/to-c/z",
    ])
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
    ]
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

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn a_dry_run_reads_like_the_disk_after_the_same_writes_and_leaves_the_disk_as_it_was(
        writes in prop::collection::vec(write(), 1..8),
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (disk, copy) = (root.join("disk"), root.join("copy"));
        seed(&disk);
        seed(&copy);
        let real: Arc<dyn ScopeFs> = Arc::new(RealFs::new());
        let before = read_tree(real.as_ref(), &disk);
        let layer = DryRunFs::new(real.clone());

        for write in &writes {
            let on_layer = apply(&layer, &disk, write);
            let on_copy = apply(real.as_ref(), &copy, write);
            prop_assert_eq!(on_layer, on_copy, "{:?} succeeded on one side only", write);
        }

        let expected = read_tree(real.as_ref(), &copy);
        prop_assert_eq!(&read_tree(&layer, &disk), &expected);
        prop_assert_eq!(&read_tree(real.as_ref(), &disk), &before);
        let changes = layer.changes().unwrap();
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
