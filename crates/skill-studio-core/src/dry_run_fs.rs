//! The filesystem of a dry run: a copy-on-write layer over the real one.
//!
//! A dry run is the real write on dry-run ports (#952, design note on
//! #833), so its answer is the answer the write would give. [`DryRunFs`]
//! is the filesystem port of that run. Reads see the run's own writes;
//! nothing reaches the disk. [`DryRunFs::changes`] then says what the write
//! would add, remove, move or change.
//!
//! The layer keeps each written path as a node. A folder written by the run
//! (made, moved or swapped in) holds all of its contents in the layer: the
//! real folder under it is hidden. A move copies the moved folder into
//! memory, up to [`MAX_COPIED_BYTES`] for the whole run. A removed path
//! hides what the disk holds there. While the layer is empty, the initial
//! inventory scan reads straight from disk. Once the layer has changes,
//! reads resolve one name at a time in both places, so a link on disk that
//! points into a moved folder reads what the move left there.
//!
//! The layer copies the disk's rules where a write depends on them: a move
//! to another volume fails the way `rename(2)` does, so the write takes its
//! cross-volume path, and a file written over another keeps its mode. On a
//! case-insensitive volume a name matches the sibling stored beside it and
//! keeps that sibling's spelling. A new file or folder takes the mode the
//! process umask would leave; the host reads that mask once and passes it in.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::Bound;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};

use crate::ports::{
    DirEntryFacts, DirHandle, ExclusiveGuard, FileFacts, FileKind, OpenedFile, ScopeFs, ScopedPath,
};

/// Most bytes one dry run copies into memory to move folders.
pub const MAX_COPIED_BYTES: u64 = 256 * 1024 * 1024;

const MAX_LINK_HOPS: usize = 40;
/// Inode numbers of the paths the layer makes start here, far above any a
/// disk hands out, so a new path never shares an identity with a real one.
const FIRST_LAYER_INODE: u64 = 1 << 62;

/// Disk folder listings cached for the life of a dry run.
type DiskLists = HashMap<PathBuf, Option<Arc<[String]>>>;

/// What a dry run would do to one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathChange {
    /// A new file, folder or link.
    Added(PathBuf),
    /// Nothing is left at the path.
    Removed(PathBuf),
    /// Replaced by different contents.
    Changed(PathBuf),
    /// Moved from the first path to the second.
    Moved(PathBuf, PathBuf),
}

/// A path the run wrote. `mode` holds permission bits only.
#[derive(Debug, Clone)]
enum Node {
    /// Nothing here, whatever the disk holds.
    Gone,
    Dir {
        id: (u64, u64),
        mode: u32,
        disk_origin: Option<PathBuf>,
    },
    File {
        id: (u64, u64),
        mode: u32,
        bytes: Arc<Vec<u8>>,
        modified: Option<DateTime<Utc>>,
    },
    Link {
        id: (u64, u64),
        target: PathBuf,
    },
}

/// What one resolved path holds.
#[derive(Debug, Clone)]
enum Entry {
    Absent,
    Layer(Node),
    Disk(DiskKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DiskKind {
    Dir,
    File,
    Link(PathBuf),
    Other,
}

impl Entry {
    fn kind(&self) -> Option<FileKind> {
        match self {
            Entry::Absent | Entry::Layer(Node::Gone) => None,
            Entry::Layer(Node::Dir { .. }) | Entry::Disk(DiskKind::Dir) => Some(FileKind::Dir),
            Entry::Layer(Node::File { .. }) | Entry::Disk(DiskKind::File) => Some(FileKind::File),
            Entry::Layer(Node::Link { .. }) | Entry::Disk(DiskKind::Link(_)) => {
                Some(FileKind::Symlink)
            }
            Entry::Disk(DiskKind::Other) => Some(FileKind::Other),
        }
    }

    fn link_target(&self) -> Option<&Path> {
        match self {
            Entry::Layer(Node::Link { target, .. }) | Entry::Disk(DiskKind::Link(target)) => {
                Some(target)
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Layer {
    nodes: BTreeMap<PathBuf, Node>,
    /// For each folder above a node, the names in it that lead to a node, each
    /// with how many nodes it leads to. Every path lookup asks for these.
    names: HashMap<PathBuf, BTreeMap<OsString, usize>>,
    /// For a path a move put in place, the path it came from on disk.
    moved_from: BTreeMap<PathBuf, PathBuf>,
    next_inode: u64,
    copied_bytes: u64,
}

impl Layer {
    fn insert(&mut self, path: &Path, node: Node) {
        if self.nodes.insert(path.to_path_buf(), node).is_some() {
            return;
        }
        for at in path.ancestors() {
            if let (Some(parent), Some(name)) = (at.parent(), at.file_name()) {
                *self
                    .names
                    .entry(parent.to_path_buf())
                    .or_default()
                    .entry(name.to_os_string())
                    .or_default() += 1;
            }
        }
    }

    fn remove(&mut self, path: &Path) {
        if self.nodes.remove(path).is_none() {
            return;
        }
        for at in path.ancestors() {
            let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
                continue;
            };
            let Some(names) = self.names.get_mut(parent) else {
                continue;
            };
            if let Some(count) = names.get_mut(name) {
                *count -= 1;
                if *count == 0 {
                    names.remove(name);
                }
            }
        }
    }

    fn names_in(&self, folder: &Path) -> impl Iterator<Item = &OsStr> {
        self.names
            .get(folder)
            .into_iter()
            .flat_map(|names| names.keys().map(OsString::as_os_str))
    }

    /// True when no layer node above `path` hides the disk below it.
    fn disk_visible(&self, path: &Path) -> bool {
        path.ancestors()
            .skip(1)
            .all(|ancestor| !self.nodes.contains_key(ancestor))
    }

    fn below<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = (&'a PathBuf, &'a Node)> + 'a {
        self.nodes
            .range::<Path, _>((Bound::Excluded(path), Bound::Unbounded))
            .take_while(move |(key, _)| key.starts_with(path))
    }
}

/// One path of a folder tree copied out of the view, relative to its top.
type Tree = Vec<(PathBuf, Node)>;

/// A copy-on-write layer over `disk`. See the module doc.
pub struct DryRunFs {
    disk: Arc<dyn ScopeFs>,
    layer: Arc<Mutex<Layer>>,
    /// What the disk holds at a path, read once per dry run.
    disk_kinds: Arc<Mutex<HashMap<PathBuf, DiskKind>>>,
    /// Names the disk lists in a folder, read once per dry run. The run
    /// never writes the disk, so the listing stays true. Shared as `Arc` so
    /// lookups clone the handle, not every sibling name.
    disk_lists: Arc<Mutex<DiskLists>>,
    /// Whether the volume of a device folds case, probed once.
    case_fold: Arc<Mutex<HashMap<u64, bool>>>,
    /// The same answer per folder, so a lookup does not ask the disk again.
    folder_case_fold: Arc<Mutex<HashMap<PathBuf, bool>>>,
    /// Process file-creation mask. New folders are `0o777 & !umask` and new
    /// files are `0o666 & !umask`, which is what `mkdir` and `open` leave.
    umask: u32,
}

impl DryRunFs {
    /// A layer over `disk` that holds no change yet.
    ///
    /// `umask` is the process file-creation mask, read once by the host.
    /// New folders and files take the bits `mkdir` and `open` would leave
    /// under that mask. A mode passed in explicitly is stored as given.
    pub fn new(disk: Arc<dyn ScopeFs>, umask: u32) -> Self {
        DryRunFs {
            disk,
            layer: Arc::new(Mutex::new(Layer::default())),
            disk_kinds: Arc::new(Mutex::new(HashMap::new())),
            disk_lists: Arc::new(Mutex::new(HashMap::new())),
            case_fold: Arc::new(Mutex::new(HashMap::new())),
            folder_case_fold: Arc::new(Mutex::new(HashMap::new())),
            umask: umask & 0o777,
        }
    }

    /// The same layer, for a folder handle to hold.
    fn share(&self) -> DryRunFs {
        DryRunFs {
            disk: Arc::clone(&self.disk),
            layer: Arc::clone(&self.layer),
            disk_kinds: Arc::clone(&self.disk_kinds),
            disk_lists: Arc::clone(&self.disk_lists),
            case_fold: Arc::clone(&self.case_fold),
            folder_case_fold: Arc::clone(&self.folder_case_fold),
            umask: self.umask,
        }
    }

    fn created_dir_mode(&self) -> u32 {
        0o777 & !self.umask
    }

    fn created_file_mode(&self) -> u32 {
        0o666 & !self.umask
    }

    fn layer(&self) -> MutexGuard<'_, Layer> {
        self.layer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the disk holds at `path`, which no link above it redirects.
    /// `None` when nothing is there.
    fn disk_kind(&self, path: &Path) -> io::Result<Option<DiskKind>> {
        if let Some(kind) = self
            .disk_kinds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
        {
            return Ok(Some(kind.clone()));
        }
        let kind = match self.disk.symlink_metadata(path) {
            Ok(facts) => match facts.kind {
                FileKind::Dir => DiskKind::Dir,
                FileKind::File => DiskKind::File,
                FileKind::Symlink => DiskKind::Link(self.disk.read_link(path)?),
                FileKind::Other => DiskKind::Other,
            },
            Err(error) if is_missing(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        self.disk_kinds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_path_buf(), kind.clone());
        Ok(Some(kind))
    }

    /// Names the disk lists in `parent`, or `None` when `parent` is not a folder.
    ///
    /// `PermissionDenied` is returned as-is: a search-only folder can still
    /// be probed by name (see [`Self::disk_listed_name`]) without a listing.
    fn disk_children(&self, parent: &Path) -> io::Result<Option<Arc<[String]>>> {
        if let Some(cached) = self
            .disk_lists
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(parent)
        {
            return Ok(cached.clone());
        }
        let listed = match self.disk.read_dir(parent) {
            Ok(entries) => {
                let names: Arc<[String]> = entries.into_iter().map(|entry| entry.name).collect();
                Some(names)
            }
            Err(error) if is_missing(&error) => None,
            Err(error) => return Err(error),
        };
        self.disk_lists
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(parent.to_path_buf(), listed.clone());
        Ok(listed)
    }

    /// A directory that exists on the disk at `path` or above it, for probing
    /// the volume. The layer is not consulted: the probe is about the disk.
    fn existing_dir(&self, path: &Path) -> io::Result<PathBuf> {
        let mut at = if path.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            path.to_path_buf()
        };
        loop {
            match self.disk.symlink_metadata(&at) {
                Ok(facts) if facts.kind == FileKind::Dir => return Ok(at),
                Ok(_) => {}
                Err(error) if is_missing(&error) => {}
                Err(error) => return Err(error),
            }
            if !at.pop() {
                return Ok(at);
            }
        }
    }

    /// True when the volume that holds `path` treats names that differ only
    /// in case as the same sibling.
    fn folds_case_at(&self, path: &Path) -> io::Result<bool> {
        if let Some(known) = self
            .folder_case_fold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
            .copied()
        {
            return Ok(known);
        }
        let folds = self.volume_folds_case(path)?;
        self.folder_case_fold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_path_buf(), folds);
        Ok(folds)
    }

    fn volume_folds_case(&self, path: &Path) -> io::Result<bool> {
        let anchor = self.existing_dir(path)?;
        let device = self.disk.fsops_device_inode(&anchor)?.0;
        if let Some(known) = self
            .case_fold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&device)
            .copied()
        {
            return Ok(known);
        }
        let folds = self.probe_case_fold(&anchor)?;
        self.case_fold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(device, folds);
        Ok(folds)
    }

    /// True when flipping one letter of a real name still names that entry.
    fn probe_case_fold(&self, dir: &Path) -> io::Result<bool> {
        match self.disk_children(dir) {
            Ok(Some(entries)) => {
                for name in entries.iter() {
                    if let Some(flipped) = flip_ascii_case(name) {
                        return self.same_entry(&dir.join(name), &dir.join(flipped));
                    }
                }
            }
            Ok(None) => {}
            // Search-only ancestors cannot be listed; fall through to the
            // directory's own name in its parent.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
            Err(error) => return Err(error),
        }
        if let Some(name) = dir.file_name().and_then(|name| name.to_str()) {
            if let Some(flipped) = flip_ascii_case(name) {
                if let Some(parent) = dir.parent() {
                    return self.same_entry(dir, &parent.join(flipped));
                }
            }
        }
        Ok(false)
    }

    fn same_entry(&self, left: &Path, right: &Path) -> io::Result<bool> {
        let left_id = match self.disk.fsops_device_inode(left) {
            Ok(id) => id,
            Err(error) if is_missing(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        match self.disk.fsops_device_inode(right) {
            Ok(right_id) => Ok(left_id == right_id),
            Err(error) if is_missing(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The disk's spelling of `name` in `parent`, when the disk's own listing
    /// is still visible and holds that slot.
    fn disk_slot_name(&self, parent: &Path, name: &OsStr) -> io::Result<Option<OsString>> {
        {
            let layer = self.layer();
            // A layer node at `parent`, including a removal, hides the disk
            // folder. `disk_visible` only checks ancestors.
            if !layer.disk_visible(parent) || layer.nodes.contains_key(parent) {
                return Ok(None);
            }
        }
        self.disk_listed_name(parent, name)
    }

    /// The disk's spelling of `name` in `parent`, ignoring what the layer hides.
    fn disk_listed_name(&self, parent: &Path, name: &OsStr) -> io::Result<Option<OsString>> {
        let fold = self.folds_case_at(parent)?;
        match self.disk_children(parent) {
            Ok(None) => Ok(None),
            Ok(Some(entries)) => {
                let mut folded = None;
                for entry in entries.iter() {
                    let child = OsStr::new(entry);
                    if child == name {
                        return Ok(Some(child.to_os_string()));
                    }
                    if fold && eq_ignore_case(child, name) {
                        folded = Some(child.to_os_string());
                    }
                }
                Ok(folded)
            }
            // A search-only parent still lets the volume resolve the name.
            // Prefer a spelling already used under `parent` in the layer so
            // `locked/Demo` and `locked/DEMO` stay one slot when listing is
            // denied; otherwise keep the caller's bytes.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                match self.disk.symlink_metadata(&parent.join(name)) {
                    Ok(_) => {
                        if fold {
                            let layer = self.layer();
                            if let Some(spelling) =
                                layer_descendant_spelling(&layer, parent, name, fold)
                            {
                                return Ok(Some(spelling));
                            }
                        }
                        Ok(Some(name.to_os_string()))
                    }
                    Err(error) if is_missing(&error) => Ok(None),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Spelling of the layer or disk sibling that already occupies `name`.
    /// The caller's spelling when the slot is free.
    fn child_spelling(&self, parent: &Path, name: &OsStr) -> io::Result<OsString> {
        let fold = self.folds_case_at(parent)?;
        let stored = {
            let layer = self.layer();
            layer_slot_key(&layer, parent, name, fold)
                .and_then(|key| key.file_name().map(OsStr::to_os_string))
                .or_else(|| layer_descendant_spelling(&layer, parent, name, fold))
        };
        if let Some(stored) = stored {
            return Ok(stored);
        }
        if !fold {
            return Ok(name.to_os_string());
        }
        if let Some(disk) = self.disk_slot_name(parent, name)? {
            return Ok(disk);
        }
        Ok(name.to_os_string())
    }

    /// `path` with its last name rewritten to the sibling that occupies it.
    fn spelled_leaf(&self, path: &Path) -> io::Result<PathBuf> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(path.to_path_buf());
        };
        Ok(parent.join(self.child_spelling(parent, name)?))
    }

    /// True when `path`'s last name is the spelling of a disk entry in that slot.
    fn disk_name_matches(&self, path: &Path) -> io::Result<bool> {
        let Some(name) = path.file_name() else {
            return Ok(false);
        };
        let parent = path.parent().unwrap_or(Path::new(""));
        // Compare with the disk even when the layer has replaced the parent:
        // a swapped-in folder can still sit where the disk had that name.
        Ok(self.disk_listed_name(parent, name)?.as_deref() == Some(name))
    }

    /// What the view holds at `path`, a path with no link above its last name.
    fn entry(&self, path: &Path) -> io::Result<Entry> {
        let path = self.spelled_leaf(path)?;
        let visible = {
            let layer = self.layer();
            if let Some(node) = layer.nodes.get(&path) {
                return Ok(match node {
                    Node::Gone => Entry::Absent,
                    node => Entry::Layer(node.clone()),
                });
            }
            layer.disk_visible(&path)
        };
        if !visible {
            return Ok(Entry::Absent);
        }
        Ok(self.disk_kind(&path)?.map_or(Entry::Absent, Entry::Disk))
    }

    /// `path` with every link above its last name followed, and the last
    /// one too when `follow_last` is set. A path that does not exist
    /// resolves as far as it can.
    fn resolve(&self, path: &Path, follow_last: bool) -> io::Result<PathBuf> {
        let mut hops = 0;
        self.resolve_with(path, follow_last, &mut hops)
    }

    fn resolve_with(
        &self,
        path: &Path,
        follow_last: bool,
        hops: &mut usize,
    ) -> io::Result<PathBuf> {
        let components: Vec<Component> = path.components().collect();
        let mut out = PathBuf::new();
        for (index, component) in components.iter().enumerate() {
            match component {
                Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => {
                    match self.entry(&out)?.kind() {
                        Some(FileKind::Dir) => {}
                        Some(_) => return Err(not_a_dir(&out)),
                        None => return Err(not_found(&out)),
                    }
                    out.pop();
                }
                Component::Normal(name) => {
                    let spelled = self.child_spelling(&out, name)?;
                    out.push(spelled);
                    if index + 1 == components.len() && !follow_last {
                        break;
                    }
                    if let Some(target) = self.entry(&out)?.link_target().map(Path::to_path_buf) {
                        *hops += 1;
                        if *hops > MAX_LINK_HOPS {
                            return Err(io::Error::other(format!(
                                "{}: too many links",
                                path.display()
                            )));
                        }
                        let parent = out.parent().map(Path::to_path_buf).unwrap_or_default();
                        out = self.resolve_with(&parent.join(target), true, hops)?;
                    }
                }
            }
        }
        Ok(out)
    }

    fn existing(&self, path: &Path) -> io::Result<Entry> {
        match self.entry(path)? {
            Entry::Absent => Err(not_found(path)),
            entry => Ok(entry),
        }
    }

    /// Checks access on the original disk directory even after a simulated move.
    fn writable_parent(&self, path: &Path) -> io::Result<()> {
        let parent = path.parent().ok_or_else(|| not_found(path))?;
        match self.existing(parent)? {
            Entry::Disk(DiskKind::Dir) => self.disk.check_dir_write_access(parent),
            Entry::Layer(Node::Dir {
                disk_origin: Some(origin),
                ..
            }) => self.disk.check_dir_write_access(&origin),
            Entry::Layer(Node::Dir {
                disk_origin: None, ..
            }) => Ok(()),
            _ => Err(not_a_dir(parent)),
        }
    }

    /// The device of the volume that holds `path`, a resolved path.
    fn device(&self, path: &Path) -> io::Result<u64> {
        match self.existing(path)? {
            Entry::Layer(Node::Dir { id, .. } | Node::File { id, .. } | Node::Link { id, .. }) => {
                Ok(id.0)
            }
            _ => Ok(self.disk.fsops_device_inode(path)?.0),
        }
    }

    /// A new identity for `path`, on the volume of the folder that holds it.
    fn fresh_id(&self, path: &Path) -> io::Result<(u64, u64)> {
        self.writable_parent(path)?;
        let device = self.device(path.parent().ok_or_else(|| not_found(path))?)?;
        let mut layer = self.layer();
        layer.next_inode += 1;
        Ok((device, FIRST_LAYER_INODE + layer.next_inode))
    }

    /// The permission bits of what the disk holds at `path`.
    fn disk_mode(&self, path: &Path, default: u32) -> io::Result<u32> {
        Ok(self
            .disk
            .symlink_metadata(path)?
            .mode
            .map_or(default, |mode| mode & 0o7777))
    }

    /// The names in the folder at `dir`, a resolved path.
    fn children(&self, dir: &Path) -> io::Result<Vec<DirEntryFacts>> {
        let entry = self.existing(dir)?;
        let mut names: BTreeMap<String, FileKind> = BTreeMap::new();
        match &entry {
            Entry::Layer(Node::Dir { .. }) => {}
            Entry::Disk(DiskKind::Dir) => {
                for item in self.disk.read_dir(dir)? {
                    names.insert(item.name, item.kind);
                }
            }
            _ => return Err(not_a_dir(dir)),
        }
        let fold = self.folds_case_at(dir)?;
        let layer = self.layer();
        // Removals first, then live nodes: a Gone at `h` must not wipe a
        // later `H` that reuses the slot after a case-insensitive rename.
        let mut removals = Vec::new();
        let mut additions = Vec::new();
        for (path, node) in layer.below(dir) {
            if path.parent() != Some(dir) {
                continue;
            }
            let Some(name) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            match Entry::Layer(node.clone()).kind() {
                Some(kind) => additions.push((name, kind)),
                None => removals.push(name),
            }
        }
        for name in removals {
            if fold {
                names
                    .retain(|existing, _| !eq_ignore_case(OsStr::new(existing), OsStr::new(&name)));
            } else {
                names.remove(&name);
            }
        }
        for (name, kind) in additions {
            if fold {
                // A live spelling replaces every disk sibling that occupies
                // the same case-folded slot.
                names
                    .retain(|existing, _| !eq_ignore_case(OsStr::new(existing), OsStr::new(&name)));
            }
            names.insert(name, kind);
        }
        Ok(names
            .into_iter()
            .map(|(name, kind)| DirEntryFacts { name, kind })
            .collect())
    }

    fn file_bytes(&self, path: &Path) -> io::Result<Option<Arc<Vec<u8>>>> {
        match self.existing(path)? {
            Entry::Layer(Node::File { bytes, .. }) => Ok(Some(bytes)),
            Entry::Disk(DiskKind::File | DiskKind::Other) => Ok(None),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a file", path.display()),
            )),
        }
    }

    /// Copies the tree at `path` (a resolved path) out of the view, keeping
    /// each entry's identity, as a move does.
    fn copy_tree(&self, path: &Path) -> io::Result<Tree> {
        let mut tree = Vec::new();
        self.copy_into(path, Path::new(""), &mut tree)?;
        Ok(tree)
    }

    fn copy_into(&self, path: &Path, relative: &Path, tree: &mut Tree) -> io::Result<()> {
        let node = match self.existing(path)? {
            Entry::Layer(node) => node,
            Entry::Disk(kind) => {
                let facts = self.disk.symlink_metadata(path)?;
                let id = self.disk.fsops_device_inode(path)?;
                match kind {
                    DiskKind::Dir => Node::Dir {
                        id,
                        disk_origin: Some(path.to_owned()),
                        mode: facts.mode.map_or(0o755, |mode| mode & 0o7777),
                    },
                    DiskKind::Link(target) => Node::Link { id, target },
                    DiskKind::File | DiskKind::Other => {
                        let room = {
                            let layer = self.layer();
                            MAX_COPIED_BYTES.saturating_sub(layer.copied_bytes)
                        };
                        let bytes = self.disk.read_capped(path, room).map_err(|error| {
                            if error.kind() == io::ErrorKind::InvalidData {
                                io::Error::other(format!(
                                    "A dry run copies at most {} MB of moved files into memory, and this one needs more.",
                                    MAX_COPIED_BYTES / (1024 * 1024)
                                ))
                            } else {
                                error
                            }
                        })?;
                        self.layer().copied_bytes += bytes.len() as u64;
                        Node::File {
                            id,
                            mode: facts.mode.map_or(0o644, |mode| mode & 0o7777),
                            bytes: Arc::new(bytes),
                            modified: facts.modified,
                        }
                    }
                }
            }
            Entry::Absent => return Err(not_found(path)),
        };
        let is_dir = matches!(node, Node::Dir { .. });
        tree.push((relative.to_path_buf(), node));
        if is_dir {
            for child in self.children(path)? {
                self.copy_into(&path.join(&child.name), &relative.join(&child.name), tree)?;
            }
        }
        Ok(())
    }

    /// Makes `path` hold nothing: drops the layer's nodes in that slot and
    /// below them, and hides what the disk holds there. On a case-insensitive
    /// volume the slot is every sibling whose name matches, and the tombstone
    /// keeps the disk's spelling so a later listing drops that name.
    fn clear(&self, path: &Path) -> io::Result<()> {
        let parent = path.parent().unwrap_or(Path::new(""));
        let Some(name) = path.file_name() else {
            return Err(not_found(path));
        };
        let fold = self.folds_case_at(path)?;
        let disk_name = self.disk_slot_name(parent, name)?;
        let mut layer = self.layer();
        let roots: Vec<PathBuf> = layer
            .nodes
            .keys()
            .filter(|key| {
                key.parent() == Some(parent)
                    && key
                        .file_name()
                        .is_some_and(|child| child == name || (fold && eq_ignore_case(child, name)))
            })
            .cloned()
            .collect();
        // Children of a directory can sit in the layer while the directory
        // itself is still only on disk. Clearing the directory drops those
        // children too, under every spelling of the slot.
        let mut covers = roots;
        covers.push(path.to_path_buf());
        if let Some(name) = disk_name.clone() {
            covers.push(parent.join(name));
        }
        let remove: Vec<PathBuf> = layer
            .nodes
            .keys()
            .filter(|key| covers.iter().any(|root| key.starts_with(root)))
            .cloned()
            .collect();
        for key in remove {
            layer.remove(&key);
            layer.moved_from.remove(&key);
        }
        if let Some(disk_name) = disk_name {
            layer.insert(&parent.join(disk_name), Node::Gone);
        }
        Ok(())
    }

    fn put(&self, path: &Path, node: Node) -> io::Result<()> {
        self.clear(path)?;
        self.layer().insert(path, node);
        Ok(())
    }

    fn put_tree(&self, path: &Path, tree: Tree) -> io::Result<()> {
        self.clear(path)?;
        let mut layer = self.layer();
        for (relative, node) in tree {
            let at = if relative.as_os_str().is_empty() {
                path.to_path_buf()
            } else {
                path.join(relative)
            };
            layer.insert(&at, node);
        }
        Ok(())
    }

    fn new_dir(&self, path: &Path, mode: u32) -> io::Result<()> {
        let id = self.fresh_id(path)?;
        self.put(
            path,
            Node::Dir {
                id,
                mode,
                disk_origin: None,
            },
        )
    }

    fn new_file(&self, path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let id = self.fresh_id(path)?;
        self.put(
            path,
            Node::File {
                id,
                mode,
                bytes: Arc::new(bytes.to_vec()),
                modified: None,
            },
        )
    }

    fn new_link(&self, target: &Path, link: &Path) -> io::Result<()> {
        let resolved = self.resolve(link, false)?;
        if !matches!(self.entry(&resolved)?, Entry::Absent) {
            return Err(already_exists(&resolved));
        }
        let link = with_requested_leaf(resolved, link);
        let id = self.fresh_id(&link)?;
        self.put(
            &link,
            Node::Link {
                id,
                target: target.to_path_buf(),
            },
        )
    }

    /// Moves `from` to `to`, replacing what `to` holds when `replace` is
    /// set, with the checks `rename(2)` makes.
    fn move_entry(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let from_leaf = from.file_name().map(OsStr::to_os_string);
        let to_leaf = to.file_name().map(OsStr::to_os_string);
        let from = self.resolve(from, false)?;
        let folded_to = self.resolve(to, false)?;
        let source = self.existing(&from)?;
        // A free name, including one whose disk entry is only hidden, takes
        // the spelling the caller wrote. Renaming an entry onto itself
        // stores the destination's spelling only when the two paths name it
        // differently (`mv File FILE`); `mv FILE FILE` leaves the stored
        // spelling alone. Replacing a different entry keeps the spelling
        // already stored there.
        let same_entry = from == folded_to;
        let to = if same_entry && from_leaf != to_leaf {
            match to_leaf {
                Some(leaf) => folded_to.with_file_name(leaf),
                None => folded_to,
            }
        } else if same_entry {
            from.clone()
        } else if matches!(self.entry(&folded_to)?, Entry::Absent) {
            match to_leaf {
                Some(leaf) => folded_to.with_file_name(leaf),
                None => folded_to,
            }
        } else {
            folded_to
        };
        self.writable_parent(&from)?;
        self.writable_parent(&to)?;
        if from == to {
            // Linux refuses a no-replace rename onto the same name; macOS
            // takes it as done.
            return if replace || cfg!(target_os = "macos") {
                Ok(())
            } else {
                Err(already_exists(&to))
            };
        }
        let source_is_dir = source.kind() == Some(FileKind::Dir);
        if source_is_dir && to.starts_with(&from) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} cannot move into itself", from.display()),
            ));
        }
        let refused = |kind: io::ErrorKind| Err(io::Error::new(kind, to.display().to_string()));
        if !same_entry {
            match self.entry(&to)?.kind() {
                Some(_) if !replace => return Err(already_exists(&to)),
                Some(FileKind::Dir) if !source_is_dir => {
                    return refused(io::ErrorKind::IsADirectory)
                }
                Some(FileKind::Dir) if !self.children(&to)?.is_empty() => {
                    return refused(io::ErrorKind::DirectoryNotEmpty)
                }
                Some(kind) if source_is_dir && kind != FileKind::Dir => {
                    return refused(io::ErrorKind::NotADirectory)
                }
                _ => {}
            }
        }
        let to_parent = to.parent().ok_or_else(|| not_found(&to))?;
        if self.device(&from)? != self.device(to_parent)? {
            return Err(crosses_devices(&from));
        }
        let tree = self.copy_tree(&from)?;
        let origin = {
            let layer = self.layer();
            layer.moved_from.get(&from).cloned()
        }
        .or_else(|| matches!(source, Entry::Disk(_)).then(|| from.clone()));
        let moved_inside = self.moves_below(&from, &to);
        self.clear(&from)?;
        self.put_tree(&to, tree)?;
        let mut layer = self.layer();
        if let Some(origin) = origin {
            layer.moved_from.insert(to, origin);
        }
        layer.moved_from.extend(moved_inside);
        Ok(())
    }

    /// The moves recorded below `from`, rekeyed below `to`.
    fn moves_below(&self, from: &Path, to: &Path) -> Vec<(PathBuf, PathBuf)> {
        let layer = self.layer();
        layer
            .moved_from
            .range::<Path, _>((Bound::Excluded(from), Bound::Unbounded))
            .take_while(|(key, _)| key.starts_with(from))
            .filter_map(|(key, origin)| {
                key.strip_prefix(from)
                    .ok()
                    .map(|rest| (to.join(rest), origin.clone()))
            })
            .collect()
    }

    fn remove_non_dir(&self, path: &Path) -> io::Result<()> {
        let path = self.resolve(path, false)?;
        if self.existing(&path)?.kind() == Some(FileKind::Dir) {
            return Err(is_a_dir(&path));
        }
        self.writable_parent(&path)?;
        self.clear(&path)
    }

    fn write_new(&self, path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let resolved = self.resolve(path, false)?;
        if !matches!(self.entry(&resolved)?, Entry::Absent) {
            return Err(already_exists(&resolved));
        }
        // The slot is free, so the new entry keeps the caller's spelling
        // rather than the spelling of a name this run already removed.
        self.new_file(&with_requested_leaf(resolved, path), bytes, mode)
    }

    /// Lists every new path. A moved tree is one move, including when
    /// the destination's parent was also created. Sorted by path.
    pub fn changes(&self) -> io::Result<Vec<PathChange>> {
        let (nodes, moves) = {
            let layer = self.layer();
            (layer.nodes.clone(), layer.moved_from.clone())
        };
        let moved_to: HashMap<&PathBuf, &PathBuf> = moves
            .iter()
            .filter(|(to, origin)| {
                nodes.contains_key(*to) && matches!(nodes.get(*origin), Some(Node::Gone))
            })
            .map(|(to, origin)| (origin, to))
            .collect();
        let mut changes = BTreeMap::new();
        let destinations: HashSet<&Path> = moved_to.values().map(|to| to.as_path()).collect();
        let mut new_directories = HashSet::new();
        for (path, node) in &nodes {
            if path.ancestors().any(|at| destinations.contains(at)) {
                continue; // The source's move covers this destination tree.
            }
            // A new directory can replace a symlink. Its children did not
            // exist here, even if the old link's target has the same names.
            // A different spelling is not the disk's entry, even when the
            // volume folds case: that entry belongs to its own key.
            let disk = if path.parent().is_some_and(|p| new_directories.contains(p))
                || !self.disk_name_matches(path)?
            {
                None
            } else {
                self.disk_kind(path)?
            };
            if matches!(node, Node::Dir { .. }) {
                if disk == Some(DiskKind::Dir) {
                    for entry in self.disk.read_dir(path)? {
                        let child = path.join(&entry.name);
                        if !nodes.contains_key(&child) {
                            changes.insert(child.clone(), PathChange::Removed(child));
                        }
                    }
                } else {
                    new_directories.insert(path.as_path());
                }
            }
            let change = match (node, disk) {
                (Node::Gone, _) => match moved_to.get(path) {
                    Some(to) => PathChange::Moved(path.clone(), (*to).clone()),
                    None => PathChange::Removed(path.clone()),
                },
                (_, None) => PathChange::Added(path.clone()),
                (_, Some(disk)) if !self.same_as_disk(path, node, &disk)? => {
                    PathChange::Changed(path.clone())
                }
                _ => continue,
            };
            changes.insert(path.clone(), change);
        }
        Ok(changes.into_values().collect())
    }

    /// Compares this entry. The caller compares directory children individually.
    fn same_as_disk(&self, path: &Path, node: &Node, disk: &DiskKind) -> io::Result<bool> {
        Ok(match (node, disk) {
            (Node::Link { target, .. }, DiskKind::Link(on_disk)) => target == on_disk,
            (Node::File { bytes, mode, .. }, DiskKind::File) => {
                *mode == self.disk_mode(path, 0o644)?
                    && match self.disk.read_capped(path, bytes.len() as u64) {
                        Ok(on_disk) => on_disk == **bytes,
                        Err(error) if error.kind() == io::ErrorKind::InvalidData => false,
                        Err(error) => return Err(error),
                    }
            }
            (Node::Dir { mode, .. }, DiskKind::Dir) => *mode == self.disk_mode(path, 0o755)?,
            _ => false,
        })
    }
}

/// A folder of a [`DryRunFs`] held open. The layer changes only through
/// the dry run's own writes, so the handle keeps the folder's path.
struct LayerDir {
    fs: DryRunFs,
    path: PathBuf,
}

impl LayerDir {
    fn child(&self, name: &str) -> io::Result<PathBuf> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} is not one name"),
            ));
        }
        Ok(self.path.join(name))
    }

    fn open(&self, path: PathBuf) -> Box<dyn DirHandle> {
        Box::new(LayerDir {
            fs: self.fs.share(),
            path,
        })
    }
}

impl DirHandle for LayerDir {
    fn identity(&self) -> io::Result<(u64, u64)> {
        match self.fs.existing(&self.path)? {
            Entry::Layer(Node::Dir { id, .. }) => Ok(id),
            Entry::Disk(DiskKind::Dir) => self.fs.disk.fsops_device_inode(&self.path),
            _ => Err(not_a_dir(&self.path)),
        }
    }

    fn entries(&self) -> io::Result<Vec<DirEntryFacts>> {
        self.fs.children(&self.path)
    }

    fn open_dir(&self, name: &str) -> io::Result<Box<dyn DirHandle>> {
        let requested = self.child(name)?;
        // Keep the stored spelling (Scripts after Demo→Scripts), not the
        // caller's (SCRIPTS), so later listings and opens match the layer.
        let path = self.fs.spelled_leaf(&requested)?;
        match self.fs.existing(&path)?.kind() {
            Some(FileKind::Dir) => Ok(self.open(path)),
            _ => Err(not_a_dir(&path)),
        }
    }

    fn read_file(&self, name: &str, max_bytes: u64) -> io::Result<(Vec<u8>, u32)> {
        let path = self.child(name)?;
        let (bytes, mode) = match self.fs.existing(&path)? {
            Entry::Layer(Node::File { bytes, mode, .. }) => (bytes.to_vec(), mode),
            Entry::Disk(DiskKind::File) => (
                self.fs.disk.read_capped(&path, max_bytes)?,
                self.fs.disk_mode(&path, 0o644)?,
            ),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{name} is a link, a folder or a device, not a file"),
                ))
            }
        };
        if bytes.len() as u64 > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{name} is over the {max_bytes} byte cap"),
            ));
        }
        Ok((bytes, mode))
    }

    fn kind(&self, name: &str) -> io::Result<FileKind> {
        let path = self.child(name)?;
        self.fs
            .existing(&path)?
            .kind()
            .ok_or_else(|| not_found(&path))
    }

    fn read_link(&self, name: &str) -> io::Result<PathBuf> {
        let path = self.child(name)?;
        match self.fs.existing(&path)?.link_target() {
            Some(target) => Ok(target.to_path_buf()),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} is not a link"),
            )),
        }
    }

    fn create_dir(&self, name: &str) -> io::Result<Box<dyn DirHandle>> {
        let path = self.child(name)?;
        if !matches!(self.fs.entry(&path)?, Entry::Absent) {
            return Err(already_exists(&path));
        }
        self.fs.new_dir(&path, self.fs.created_dir_mode())?;
        Ok(self.open(path))
    }

    fn write_new_file(&self, name: &str, bytes: &[u8], mode: u32) -> io::Result<()> {
        let path = self.child(name)?;
        if !matches!(self.fs.entry(&path)?, Entry::Absent) {
            return Err(already_exists(&path));
        }
        self.fs.new_file(&path, bytes, mode & 0o7777)
    }
}

fn not_found(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, path.display().to_string())
}

fn already_exists(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, path.display().to_string())
}

/// True when the relative link `target` never leaves the folder it sits in.
fn stays_inside(target: &Path) -> bool {
    let mut depth = 0usize;
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

fn not_a_dir(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::NotADirectory, path.display().to_string())
}

fn is_a_dir(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::IsADirectory, path.display().to_string())
}

fn crosses_devices(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::CrossesDevices,
        format!("{} is on another volume", path.display()),
    )
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// `resolved` with its last name replaced by the leaf `requested` names.
fn with_requested_leaf(resolved: PathBuf, requested: &Path) -> PathBuf {
    match requested.file_name() {
        Some(leaf) => resolved.with_file_name(leaf),
        None => resolved,
    }
}

/// The layer key of the sibling of `parent` named `name`, preferring a live
/// node over a tombstone. An exact live spelling wins immediately.
fn layer_slot_key(layer: &Layer, parent: &Path, name: &OsStr, fold: bool) -> Option<PathBuf> {
    let mut exact_gone = None;
    let mut folded_live = None;
    let mut folded_gone = None;
    for child in layer.names_in(parent) {
        if child != name && !(fold && eq_ignore_case(child, name)) {
            continue;
        }
        let key = parent.join(child);
        let Some(node) = layer.nodes.get(&key) else {
            continue;
        };
        let gone = matches!(node, Node::Gone);
        if child == name {
            if gone {
                exact_gone = Some(key);
            } else {
                return Some(key);
            }
        } else if gone {
            folded_gone.get_or_insert(key);
        } else {
            folded_live.get_or_insert(key);
        }
    }
    // A removed name can sit beside the new spelling of that slot. A lookup
    // finds the live entry, not the tombstone.
    folded_live.or(exact_gone).or(folded_gone)
}

fn eq_ignore_ascii_case(left: &OsStr, right: &OsStr) -> bool {
    let left = left.as_encoded_bytes();
    let right = right.as_encoded_bytes();
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

/// True when the volume would treat `left` and `right` as the same name.
///
/// ASCII letters compare with the cheap byte fold. Non-ASCII UTF-8 names
/// compare equal when their Latin-NFD lowercase forms match, so a macOS
/// volume that folds `École` / `école` / `e`+U+0301+`cole` does not leave a
/// stale read after a remove under another spelling of the same name.
fn eq_ignore_case(left: &OsStr, right: &OsStr) -> bool {
    if left == right || eq_ignore_ascii_case(left, right) {
        return true;
    }
    match (left.to_str(), right.to_str()) {
        (Some(left), Some(right)) if !left.is_ascii() || !right.is_ascii() => {
            fold_key(left) == fold_key(right)
        }
        _ => false,
    }
}

/// Lowercase NFD form used to compare case-insensitive UTF-8 names.
///
/// Latin letters with diacritics (through Latin Extended Additional) are
/// decomposed so NFC and NFD spellings of the same name match, without a
/// normalizer package. Non-Latin scripts keep their code points and only
/// case-fold.
fn fold_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if let Some(nfd) = latin_canonical_nfd(c) {
            out.push_str(nfd);
        } else {
            out.push(c);
        }
    }
    out.to_lowercase()
}

/// First path component under `parent` that occupies `name`'s slot, taken
/// from any layer key beneath `parent` (including deeper descendants).
fn layer_descendant_spelling(
    layer: &Layer,
    parent: &Path,
    name: &OsStr,
    fold: bool,
) -> Option<OsString> {
    layer
        .names_in(parent)
        .find(|child| *child == name || (fold && eq_ignore_case(child, name)))
        .map(OsStr::to_os_string)
}

/// Canonical NFD pieces for Latin letters that have them, including
/// Latin Extended Additional (for example Vietnamese `ắ`). Enough for
/// macOS volume case-folding of Latin skill names without a normalizer
/// package.
fn latin_canonical_nfd(c: char) -> Option<&'static str> {
    const TABLE: &[(char, &str)] = &[
        ('\u{00C0}', "A\u{0300}"),
        ('\u{00C1}', "A\u{0301}"),
        ('\u{00C2}', "A\u{0302}"),
        ('\u{00C3}', "A\u{0303}"),
        ('\u{00C4}', "A\u{0308}"),
        ('\u{00C5}', "A\u{030A}"),
        ('\u{00C7}', "C\u{0327}"),
        ('\u{00C8}', "E\u{0300}"),
        ('\u{00C9}', "E\u{0301}"),
        ('\u{00CA}', "E\u{0302}"),
        ('\u{00CB}', "E\u{0308}"),
        ('\u{00CC}', "I\u{0300}"),
        ('\u{00CD}', "I\u{0301}"),
        ('\u{00CE}', "I\u{0302}"),
        ('\u{00CF}', "I\u{0308}"),
        ('\u{00D1}', "N\u{0303}"),
        ('\u{00D2}', "O\u{0300}"),
        ('\u{00D3}', "O\u{0301}"),
        ('\u{00D4}', "O\u{0302}"),
        ('\u{00D5}', "O\u{0303}"),
        ('\u{00D6}', "O\u{0308}"),
        ('\u{00D9}', "U\u{0300}"),
        ('\u{00DA}', "U\u{0301}"),
        ('\u{00DB}', "U\u{0302}"),
        ('\u{00DC}', "U\u{0308}"),
        ('\u{00DD}', "Y\u{0301}"),
        ('\u{00E0}', "a\u{0300}"),
        ('\u{00E1}', "a\u{0301}"),
        ('\u{00E2}', "a\u{0302}"),
        ('\u{00E3}', "a\u{0303}"),
        ('\u{00E4}', "a\u{0308}"),
        ('\u{00E5}', "a\u{030A}"),
        ('\u{00E7}', "c\u{0327}"),
        ('\u{00E8}', "e\u{0300}"),
        ('\u{00E9}', "e\u{0301}"),
        ('\u{00EA}', "e\u{0302}"),
        ('\u{00EB}', "e\u{0308}"),
        ('\u{00EC}', "i\u{0300}"),
        ('\u{00ED}', "i\u{0301}"),
        ('\u{00EE}', "i\u{0302}"),
        ('\u{00EF}', "i\u{0308}"),
        ('\u{00F1}', "n\u{0303}"),
        ('\u{00F2}', "o\u{0300}"),
        ('\u{00F3}', "o\u{0301}"),
        ('\u{00F4}', "o\u{0302}"),
        ('\u{00F5}', "o\u{0303}"),
        ('\u{00F6}', "o\u{0308}"),
        ('\u{00F9}', "u\u{0300}"),
        ('\u{00FA}', "u\u{0301}"),
        ('\u{00FB}', "u\u{0302}"),
        ('\u{00FC}', "u\u{0308}"),
        ('\u{00FD}', "y\u{0301}"),
        ('\u{00FF}', "y\u{0308}"),
        ('\u{0100}', "A\u{0304}"),
        ('\u{0101}', "a\u{0304}"),
        ('\u{0102}', "A\u{0306}"),
        ('\u{0103}', "a\u{0306}"),
        ('\u{0104}', "A\u{0328}"),
        ('\u{0105}', "a\u{0328}"),
        ('\u{0106}', "C\u{0301}"),
        ('\u{0107}', "c\u{0301}"),
        ('\u{0108}', "C\u{0302}"),
        ('\u{0109}', "c\u{0302}"),
        ('\u{010A}', "C\u{0307}"),
        ('\u{010B}', "c\u{0307}"),
        ('\u{010C}', "C\u{030C}"),
        ('\u{010D}', "c\u{030C}"),
        ('\u{010E}', "D\u{030C}"),
        ('\u{010F}', "d\u{030C}"),
        ('\u{0112}', "E\u{0304}"),
        ('\u{0113}', "e\u{0304}"),
        ('\u{0114}', "E\u{0306}"),
        ('\u{0115}', "e\u{0306}"),
        ('\u{0116}', "E\u{0307}"),
        ('\u{0117}', "e\u{0307}"),
        ('\u{0118}', "E\u{0328}"),
        ('\u{0119}', "e\u{0328}"),
        ('\u{011A}', "E\u{030C}"),
        ('\u{011B}', "e\u{030C}"),
        ('\u{011C}', "G\u{0302}"),
        ('\u{011D}', "g\u{0302}"),
        ('\u{011E}', "G\u{0306}"),
        ('\u{011F}', "g\u{0306}"),
        ('\u{0120}', "G\u{0307}"),
        ('\u{0121}', "g\u{0307}"),
        ('\u{0122}', "G\u{0327}"),
        ('\u{0123}', "g\u{0327}"),
        ('\u{0124}', "H\u{0302}"),
        ('\u{0125}', "h\u{0302}"),
        ('\u{0128}', "I\u{0303}"),
        ('\u{0129}', "i\u{0303}"),
        ('\u{012A}', "I\u{0304}"),
        ('\u{012B}', "i\u{0304}"),
        ('\u{012C}', "I\u{0306}"),
        ('\u{012D}', "i\u{0306}"),
        ('\u{012E}', "I\u{0328}"),
        ('\u{012F}', "i\u{0328}"),
        ('\u{0130}', "I\u{0307}"),
        ('\u{0134}', "J\u{0302}"),
        ('\u{0135}', "j\u{0302}"),
        ('\u{0136}', "K\u{0327}"),
        ('\u{0137}', "k\u{0327}"),
        ('\u{0139}', "L\u{0301}"),
        ('\u{013A}', "l\u{0301}"),
        ('\u{013B}', "L\u{0327}"),
        ('\u{013C}', "l\u{0327}"),
        ('\u{013D}', "L\u{030C}"),
        ('\u{013E}', "l\u{030C}"),
        ('\u{0143}', "N\u{0301}"),
        ('\u{0144}', "n\u{0301}"),
        ('\u{0145}', "N\u{0327}"),
        ('\u{0146}', "n\u{0327}"),
        ('\u{0147}', "N\u{030C}"),
        ('\u{0148}', "n\u{030C}"),
        ('\u{014C}', "O\u{0304}"),
        ('\u{014D}', "o\u{0304}"),
        ('\u{014E}', "O\u{0306}"),
        ('\u{014F}', "o\u{0306}"),
        ('\u{0150}', "O\u{030B}"),
        ('\u{0151}', "o\u{030B}"),
        ('\u{0154}', "R\u{0301}"),
        ('\u{0155}', "r\u{0301}"),
        ('\u{0156}', "R\u{0327}"),
        ('\u{0157}', "r\u{0327}"),
        ('\u{0158}', "R\u{030C}"),
        ('\u{0159}', "r\u{030C}"),
        ('\u{015A}', "S\u{0301}"),
        ('\u{015B}', "s\u{0301}"),
        ('\u{015C}', "S\u{0302}"),
        ('\u{015D}', "s\u{0302}"),
        ('\u{015E}', "S\u{0327}"),
        ('\u{015F}', "s\u{0327}"),
        ('\u{0160}', "S\u{030C}"),
        ('\u{0161}', "s\u{030C}"),
        ('\u{0162}', "T\u{0327}"),
        ('\u{0163}', "t\u{0327}"),
        ('\u{0164}', "T\u{030C}"),
        ('\u{0165}', "t\u{030C}"),
        ('\u{0168}', "U\u{0303}"),
        ('\u{0169}', "u\u{0303}"),
        ('\u{016A}', "U\u{0304}"),
        ('\u{016B}', "u\u{0304}"),
        ('\u{016C}', "U\u{0306}"),
        ('\u{016D}', "u\u{0306}"),
        ('\u{016E}', "U\u{030A}"),
        ('\u{016F}', "u\u{030A}"),
        ('\u{0170}', "U\u{030B}"),
        ('\u{0171}', "u\u{030B}"),
        ('\u{0172}', "U\u{0328}"),
        ('\u{0173}', "u\u{0328}"),
        ('\u{0174}', "W\u{0302}"),
        ('\u{0175}', "w\u{0302}"),
        ('\u{0176}', "Y\u{0302}"),
        ('\u{0177}', "y\u{0302}"),
        ('\u{0178}', "Y\u{0308}"),
        ('\u{0179}', "Z\u{0301}"),
        ('\u{017A}', "z\u{0301}"),
        ('\u{017B}', "Z\u{0307}"),
        ('\u{017C}', "z\u{0307}"),
        ('\u{017D}', "Z\u{030C}"),
        ('\u{017E}', "z\u{030C}"),
        ('\u{01A0}', "O\u{031B}"),
        ('\u{01A1}', "o\u{031B}"),
        ('\u{01AF}', "U\u{031B}"),
        ('\u{01B0}', "u\u{031B}"),
        ('\u{01CD}', "A\u{030C}"),
        ('\u{01CE}', "a\u{030C}"),
        ('\u{01CF}', "I\u{030C}"),
        ('\u{01D0}', "i\u{030C}"),
        ('\u{01D1}', "O\u{030C}"),
        ('\u{01D2}', "o\u{030C}"),
        ('\u{01D3}', "U\u{030C}"),
        ('\u{01D4}', "u\u{030C}"),
        ('\u{01D5}', "U\u{0308}\u{0304}"),
        ('\u{01D6}', "u\u{0308}\u{0304}"),
        ('\u{01D7}', "U\u{0308}\u{0301}"),
        ('\u{01D8}', "u\u{0308}\u{0301}"),
        ('\u{01D9}', "U\u{0308}\u{030C}"),
        ('\u{01DA}', "u\u{0308}\u{030C}"),
        ('\u{01DB}', "U\u{0308}\u{0300}"),
        ('\u{01DC}', "u\u{0308}\u{0300}"),
        ('\u{01DE}', "A\u{0308}\u{0304}"),
        ('\u{01DF}', "a\u{0308}\u{0304}"),
        ('\u{01E0}', "A\u{0307}\u{0304}"),
        ('\u{01E1}', "a\u{0307}\u{0304}"),
        ('\u{01E2}', "\u{00C6}\u{0304}"),
        ('\u{01E3}', "\u{00E6}\u{0304}"),
        ('\u{01E6}', "G\u{030C}"),
        ('\u{01E7}', "g\u{030C}"),
        ('\u{01E8}', "K\u{030C}"),
        ('\u{01E9}', "k\u{030C}"),
        ('\u{01EA}', "O\u{0328}"),
        ('\u{01EB}', "o\u{0328}"),
        ('\u{01EC}', "O\u{0328}\u{0304}"),
        ('\u{01ED}', "o\u{0328}\u{0304}"),
        ('\u{01EE}', "\u{01B7}\u{030C}"),
        ('\u{01EF}', "\u{0292}\u{030C}"),
        ('\u{01F0}', "j\u{030C}"),
        ('\u{01F4}', "G\u{0301}"),
        ('\u{01F5}', "g\u{0301}"),
        ('\u{01F8}', "N\u{0300}"),
        ('\u{01F9}', "n\u{0300}"),
        ('\u{01FA}', "A\u{030A}\u{0301}"),
        ('\u{01FB}', "a\u{030A}\u{0301}"),
        ('\u{01FC}', "\u{00C6}\u{0301}"),
        ('\u{01FD}', "\u{00E6}\u{0301}"),
        ('\u{01FE}', "\u{00D8}\u{0301}"),
        ('\u{01FF}', "\u{00F8}\u{0301}"),
        ('\u{0200}', "A\u{030F}"),
        ('\u{0201}', "a\u{030F}"),
        ('\u{0202}', "A\u{0311}"),
        ('\u{0203}', "a\u{0311}"),
        ('\u{0204}', "E\u{030F}"),
        ('\u{0205}', "e\u{030F}"),
        ('\u{0206}', "E\u{0311}"),
        ('\u{0207}', "e\u{0311}"),
        ('\u{0208}', "I\u{030F}"),
        ('\u{0209}', "i\u{030F}"),
        ('\u{020A}', "I\u{0311}"),
        ('\u{020B}', "i\u{0311}"),
        ('\u{020C}', "O\u{030F}"),
        ('\u{020D}', "o\u{030F}"),
        ('\u{020E}', "O\u{0311}"),
        ('\u{020F}', "o\u{0311}"),
        ('\u{0210}', "R\u{030F}"),
        ('\u{0211}', "r\u{030F}"),
        ('\u{0212}', "R\u{0311}"),
        ('\u{0213}', "r\u{0311}"),
        ('\u{0214}', "U\u{030F}"),
        ('\u{0215}', "u\u{030F}"),
        ('\u{0216}', "U\u{0311}"),
        ('\u{0217}', "u\u{0311}"),
        ('\u{0218}', "S\u{0326}"),
        ('\u{0219}', "s\u{0326}"),
        ('\u{021A}', "T\u{0326}"),
        ('\u{021B}', "t\u{0326}"),
        ('\u{021E}', "H\u{030C}"),
        ('\u{021F}', "h\u{030C}"),
        ('\u{0226}', "A\u{0307}"),
        ('\u{0227}', "a\u{0307}"),
        ('\u{0228}', "E\u{0327}"),
        ('\u{0229}', "e\u{0327}"),
        ('\u{022A}', "O\u{0308}\u{0304}"),
        ('\u{022B}', "o\u{0308}\u{0304}"),
        ('\u{022C}', "O\u{0303}\u{0304}"),
        ('\u{022D}', "o\u{0303}\u{0304}"),
        ('\u{022E}', "O\u{0307}"),
        ('\u{022F}', "o\u{0307}"),
        ('\u{0230}', "O\u{0307}\u{0304}"),
        ('\u{0231}', "o\u{0307}\u{0304}"),
        ('\u{0232}', "Y\u{0304}"),
        ('\u{0233}', "y\u{0304}"),
        ('\u{1E00}', "A\u{0325}"),
        ('\u{1E01}', "a\u{0325}"),
        ('\u{1E02}', "B\u{0307}"),
        ('\u{1E03}', "b\u{0307}"),
        ('\u{1E04}', "B\u{0323}"),
        ('\u{1E05}', "b\u{0323}"),
        ('\u{1E06}', "B\u{0331}"),
        ('\u{1E07}', "b\u{0331}"),
        ('\u{1E08}', "C\u{0327}\u{0301}"),
        ('\u{1E09}', "c\u{0327}\u{0301}"),
        ('\u{1E0A}', "D\u{0307}"),
        ('\u{1E0B}', "d\u{0307}"),
        ('\u{1E0C}', "D\u{0323}"),
        ('\u{1E0D}', "d\u{0323}"),
        ('\u{1E0E}', "D\u{0331}"),
        ('\u{1E0F}', "d\u{0331}"),
        ('\u{1E10}', "D\u{0327}"),
        ('\u{1E11}', "d\u{0327}"),
        ('\u{1E12}', "D\u{032D}"),
        ('\u{1E13}', "d\u{032D}"),
        ('\u{1E14}', "E\u{0304}\u{0300}"),
        ('\u{1E15}', "e\u{0304}\u{0300}"),
        ('\u{1E16}', "E\u{0304}\u{0301}"),
        ('\u{1E17}', "e\u{0304}\u{0301}"),
        ('\u{1E18}', "E\u{032D}"),
        ('\u{1E19}', "e\u{032D}"),
        ('\u{1E1A}', "E\u{0330}"),
        ('\u{1E1B}', "e\u{0330}"),
        ('\u{1E1C}', "E\u{0327}\u{0306}"),
        ('\u{1E1D}', "e\u{0327}\u{0306}"),
        ('\u{1E1E}', "F\u{0307}"),
        ('\u{1E1F}', "f\u{0307}"),
        ('\u{1E20}', "G\u{0304}"),
        ('\u{1E21}', "g\u{0304}"),
        ('\u{1E22}', "H\u{0307}"),
        ('\u{1E23}', "h\u{0307}"),
        ('\u{1E24}', "H\u{0323}"),
        ('\u{1E25}', "h\u{0323}"),
        ('\u{1E26}', "H\u{0308}"),
        ('\u{1E27}', "h\u{0308}"),
        ('\u{1E28}', "H\u{0327}"),
        ('\u{1E29}', "h\u{0327}"),
        ('\u{1E2A}', "H\u{032E}"),
        ('\u{1E2B}', "h\u{032E}"),
        ('\u{1E2C}', "I\u{0330}"),
        ('\u{1E2D}', "i\u{0330}"),
        ('\u{1E2E}', "I\u{0308}\u{0301}"),
        ('\u{1E2F}', "i\u{0308}\u{0301}"),
        ('\u{1E30}', "K\u{0301}"),
        ('\u{1E31}', "k\u{0301}"),
        ('\u{1E32}', "K\u{0323}"),
        ('\u{1E33}', "k\u{0323}"),
        ('\u{1E34}', "K\u{0331}"),
        ('\u{1E35}', "k\u{0331}"),
        ('\u{1E36}', "L\u{0323}"),
        ('\u{1E37}', "l\u{0323}"),
        ('\u{1E38}', "L\u{0323}\u{0304}"),
        ('\u{1E39}', "l\u{0323}\u{0304}"),
        ('\u{1E3A}', "L\u{0331}"),
        ('\u{1E3B}', "l\u{0331}"),
        ('\u{1E3C}', "L\u{032D}"),
        ('\u{1E3D}', "l\u{032D}"),
        ('\u{1E3E}', "M\u{0301}"),
        ('\u{1E3F}', "m\u{0301}"),
        ('\u{1E40}', "M\u{0307}"),
        ('\u{1E41}', "m\u{0307}"),
        ('\u{1E42}', "M\u{0323}"),
        ('\u{1E43}', "m\u{0323}"),
        ('\u{1E44}', "N\u{0307}"),
        ('\u{1E45}', "n\u{0307}"),
        ('\u{1E46}', "N\u{0323}"),
        ('\u{1E47}', "n\u{0323}"),
        ('\u{1E48}', "N\u{0331}"),
        ('\u{1E49}', "n\u{0331}"),
        ('\u{1E4A}', "N\u{032D}"),
        ('\u{1E4B}', "n\u{032D}"),
        ('\u{1E4C}', "O\u{0303}\u{0301}"),
        ('\u{1E4D}', "o\u{0303}\u{0301}"),
        ('\u{1E4E}', "O\u{0303}\u{0308}"),
        ('\u{1E4F}', "o\u{0303}\u{0308}"),
        ('\u{1E50}', "O\u{0304}\u{0300}"),
        ('\u{1E51}', "o\u{0304}\u{0300}"),
        ('\u{1E52}', "O\u{0304}\u{0301}"),
        ('\u{1E53}', "o\u{0304}\u{0301}"),
        ('\u{1E54}', "P\u{0301}"),
        ('\u{1E55}', "p\u{0301}"),
        ('\u{1E56}', "P\u{0307}"),
        ('\u{1E57}', "p\u{0307}"),
        ('\u{1E58}', "R\u{0307}"),
        ('\u{1E59}', "r\u{0307}"),
        ('\u{1E5A}', "R\u{0323}"),
        ('\u{1E5B}', "r\u{0323}"),
        ('\u{1E5C}', "R\u{0323}\u{0304}"),
        ('\u{1E5D}', "r\u{0323}\u{0304}"),
        ('\u{1E5E}', "R\u{0331}"),
        ('\u{1E5F}', "r\u{0331}"),
        ('\u{1E60}', "S\u{0307}"),
        ('\u{1E61}', "s\u{0307}"),
        ('\u{1E62}', "S\u{0323}"),
        ('\u{1E63}', "s\u{0323}"),
        ('\u{1E64}', "S\u{0301}\u{0307}"),
        ('\u{1E65}', "s\u{0301}\u{0307}"),
        ('\u{1E66}', "S\u{030C}\u{0307}"),
        ('\u{1E67}', "s\u{030C}\u{0307}"),
        ('\u{1E68}', "S\u{0323}\u{0307}"),
        ('\u{1E69}', "s\u{0323}\u{0307}"),
        ('\u{1E6A}', "T\u{0307}"),
        ('\u{1E6B}', "t\u{0307}"),
        ('\u{1E6C}', "T\u{0323}"),
        ('\u{1E6D}', "t\u{0323}"),
        ('\u{1E6E}', "T\u{0331}"),
        ('\u{1E6F}', "t\u{0331}"),
        ('\u{1E70}', "T\u{032D}"),
        ('\u{1E71}', "t\u{032D}"),
        ('\u{1E72}', "U\u{0324}"),
        ('\u{1E73}', "u\u{0324}"),
        ('\u{1E74}', "U\u{0330}"),
        ('\u{1E75}', "u\u{0330}"),
        ('\u{1E76}', "U\u{032D}"),
        ('\u{1E77}', "u\u{032D}"),
        ('\u{1E78}', "U\u{0303}\u{0301}"),
        ('\u{1E79}', "u\u{0303}\u{0301}"),
        ('\u{1E7A}', "U\u{0304}\u{0308}"),
        ('\u{1E7B}', "u\u{0304}\u{0308}"),
        ('\u{1E7C}', "V\u{0303}"),
        ('\u{1E7D}', "v\u{0303}"),
        ('\u{1E7E}', "V\u{0323}"),
        ('\u{1E7F}', "v\u{0323}"),
        ('\u{1E80}', "W\u{0300}"),
        ('\u{1E81}', "w\u{0300}"),
        ('\u{1E82}', "W\u{0301}"),
        ('\u{1E83}', "w\u{0301}"),
        ('\u{1E84}', "W\u{0308}"),
        ('\u{1E85}', "w\u{0308}"),
        ('\u{1E86}', "W\u{0307}"),
        ('\u{1E87}', "w\u{0307}"),
        ('\u{1E88}', "W\u{0323}"),
        ('\u{1E89}', "w\u{0323}"),
        ('\u{1E8A}', "X\u{0307}"),
        ('\u{1E8B}', "x\u{0307}"),
        ('\u{1E8C}', "X\u{0308}"),
        ('\u{1E8D}', "x\u{0308}"),
        ('\u{1E8E}', "Y\u{0307}"),
        ('\u{1E8F}', "y\u{0307}"),
        ('\u{1E90}', "Z\u{0302}"),
        ('\u{1E91}', "z\u{0302}"),
        ('\u{1E92}', "Z\u{0323}"),
        ('\u{1E93}', "z\u{0323}"),
        ('\u{1E94}', "Z\u{0331}"),
        ('\u{1E95}', "z\u{0331}"),
        ('\u{1E96}', "h\u{0331}"),
        ('\u{1E97}', "t\u{0308}"),
        ('\u{1E98}', "w\u{030A}"),
        ('\u{1E99}', "y\u{030A}"),
        ('\u{1E9B}', "\u{017F}\u{0307}"),
        ('\u{1EA0}', "A\u{0323}"),
        ('\u{1EA1}', "a\u{0323}"),
        ('\u{1EA2}', "A\u{0309}"),
        ('\u{1EA3}', "a\u{0309}"),
        ('\u{1EA4}', "A\u{0302}\u{0301}"),
        ('\u{1EA5}', "a\u{0302}\u{0301}"),
        ('\u{1EA6}', "A\u{0302}\u{0300}"),
        ('\u{1EA7}', "a\u{0302}\u{0300}"),
        ('\u{1EA8}', "A\u{0302}\u{0309}"),
        ('\u{1EA9}', "a\u{0302}\u{0309}"),
        ('\u{1EAA}', "A\u{0302}\u{0303}"),
        ('\u{1EAB}', "a\u{0302}\u{0303}"),
        ('\u{1EAC}', "A\u{0323}\u{0302}"),
        ('\u{1EAD}', "a\u{0323}\u{0302}"),
        ('\u{1EAE}', "A\u{0306}\u{0301}"),
        ('\u{1EAF}', "a\u{0306}\u{0301}"),
        ('\u{1EB0}', "A\u{0306}\u{0300}"),
        ('\u{1EB1}', "a\u{0306}\u{0300}"),
        ('\u{1EB2}', "A\u{0306}\u{0309}"),
        ('\u{1EB3}', "a\u{0306}\u{0309}"),
        ('\u{1EB4}', "A\u{0306}\u{0303}"),
        ('\u{1EB5}', "a\u{0306}\u{0303}"),
        ('\u{1EB6}', "A\u{0323}\u{0306}"),
        ('\u{1EB7}', "a\u{0323}\u{0306}"),
        ('\u{1EB8}', "E\u{0323}"),
        ('\u{1EB9}', "e\u{0323}"),
        ('\u{1EBA}', "E\u{0309}"),
        ('\u{1EBB}', "e\u{0309}"),
        ('\u{1EBC}', "E\u{0303}"),
        ('\u{1EBD}', "e\u{0303}"),
        ('\u{1EBE}', "E\u{0302}\u{0301}"),
        ('\u{1EBF}', "e\u{0302}\u{0301}"),
        ('\u{1EC0}', "E\u{0302}\u{0300}"),
        ('\u{1EC1}', "e\u{0302}\u{0300}"),
        ('\u{1EC2}', "E\u{0302}\u{0309}"),
        ('\u{1EC3}', "e\u{0302}\u{0309}"),
        ('\u{1EC4}', "E\u{0302}\u{0303}"),
        ('\u{1EC5}', "e\u{0302}\u{0303}"),
        ('\u{1EC6}', "E\u{0323}\u{0302}"),
        ('\u{1EC7}', "e\u{0323}\u{0302}"),
        ('\u{1EC8}', "I\u{0309}"),
        ('\u{1EC9}', "i\u{0309}"),
        ('\u{1ECA}', "I\u{0323}"),
        ('\u{1ECB}', "i\u{0323}"),
        ('\u{1ECC}', "O\u{0323}"),
        ('\u{1ECD}', "o\u{0323}"),
        ('\u{1ECE}', "O\u{0309}"),
        ('\u{1ECF}', "o\u{0309}"),
        ('\u{1ED0}', "O\u{0302}\u{0301}"),
        ('\u{1ED1}', "o\u{0302}\u{0301}"),
        ('\u{1ED2}', "O\u{0302}\u{0300}"),
        ('\u{1ED3}', "o\u{0302}\u{0300}"),
        ('\u{1ED4}', "O\u{0302}\u{0309}"),
        ('\u{1ED5}', "o\u{0302}\u{0309}"),
        ('\u{1ED6}', "O\u{0302}\u{0303}"),
        ('\u{1ED7}', "o\u{0302}\u{0303}"),
        ('\u{1ED8}', "O\u{0323}\u{0302}"),
        ('\u{1ED9}', "o\u{0323}\u{0302}"),
        ('\u{1EDA}', "O\u{031B}\u{0301}"),
        ('\u{1EDB}', "o\u{031B}\u{0301}"),
        ('\u{1EDC}', "O\u{031B}\u{0300}"),
        ('\u{1EDD}', "o\u{031B}\u{0300}"),
        ('\u{1EDE}', "O\u{031B}\u{0309}"),
        ('\u{1EDF}', "o\u{031B}\u{0309}"),
        ('\u{1EE0}', "O\u{031B}\u{0303}"),
        ('\u{1EE1}', "o\u{031B}\u{0303}"),
        ('\u{1EE2}', "O\u{031B}\u{0323}"),
        ('\u{1EE3}', "o\u{031B}\u{0323}"),
        ('\u{1EE4}', "U\u{0323}"),
        ('\u{1EE5}', "u\u{0323}"),
        ('\u{1EE6}', "U\u{0309}"),
        ('\u{1EE7}', "u\u{0309}"),
        ('\u{1EE8}', "U\u{031B}\u{0301}"),
        ('\u{1EE9}', "u\u{031B}\u{0301}"),
        ('\u{1EEA}', "U\u{031B}\u{0300}"),
        ('\u{1EEB}', "u\u{031B}\u{0300}"),
        ('\u{1EEC}', "U\u{031B}\u{0309}"),
        ('\u{1EED}', "u\u{031B}\u{0309}"),
        ('\u{1EEE}', "U\u{031B}\u{0303}"),
        ('\u{1EEF}', "u\u{031B}\u{0303}"),
        ('\u{1EF0}', "U\u{031B}\u{0323}"),
        ('\u{1EF1}', "u\u{031B}\u{0323}"),
        ('\u{1EF2}', "Y\u{0300}"),
        ('\u{1EF3}', "y\u{0300}"),
        ('\u{1EF4}', "Y\u{0323}"),
        ('\u{1EF5}', "y\u{0323}"),
        ('\u{1EF6}', "Y\u{0309}"),
        ('\u{1EF7}', "y\u{0309}"),
        ('\u{1EF8}', "Y\u{0303}"),
        ('\u{1EF9}', "y\u{0303}"),
    ];
    TABLE
        .binary_search_by_key(&c, |&(key, _)| key)
        .ok()
        .map(|index| TABLE[index].1)
}

/// `name` with its first ASCII letter's case flipped, when it has one.
fn flip_ascii_case(name: &str) -> Option<String> {
    let mut chars: Vec<char> = name.chars().collect();
    let index = chars.iter().position(char::is_ascii_alphabetic)?;
    chars[index] = if chars[index].is_ascii_uppercase() {
        chars[index].to_ascii_lowercase()
    } else {
        chars[index].to_ascii_uppercase()
    };
    Some(chars.into_iter().collect())
}

/// What `lstat` reports for a layer path. `mode` carries the type bits, as
/// on disk.
fn layer_facts(node: &Node) -> FileFacts {
    let (kind, len, mode, inode, modified) = match node {
        Node::Dir { id, mode, .. } => (FileKind::Dir, 0, Some(0o040_000 | *mode), id.1, None),
        Node::File {
            id,
            mode,
            bytes,
            modified,
        } => (
            FileKind::File,
            bytes.len() as u64,
            Some(0o100_000 | *mode),
            id.1,
            *modified,
        ),
        Node::Link { id, .. } => (FileKind::Symlink, 0, Some(0o120_777), id.1, None),
        Node::Gone => (FileKind::Other, 0, None, 0, None),
    };
    FileFacts {
        kind,
        len,
        modified,
        mode,
        changed: None,
        inode: Some(inode),
    }
}

impl ScopeFs for DryRunFs {
    fn is_dry_run(&self) -> bool {
        true
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        if self.layer().nodes.is_empty() {
            return self.disk.canonicalize(path);
        }
        let resolved = self.resolve(path, true)?;
        match self.existing(&resolved)? {
            // A case-insensitive disk spells the path its own way.
            Entry::Disk(_) => self.disk.canonicalize(&resolved),
            Entry::Layer(_) | Entry::Absent => Ok(resolved),
        }
    }

    fn check_file_write_access(&self, path: &Path) -> io::Result<()> {
        let resolved = self.resolve(path, true)?;
        match self.existing(&resolved)? {
            Entry::Disk(DiskKind::File) => self.disk.check_file_write_access(&resolved),
            Entry::Layer(Node::File { mode, .. }) => {
                if mode & 0o222 == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("Permission denied: {}", path.display()),
                    ));
                }
                Ok(())
            }
            Entry::Absent => Err(not_found(&resolved)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a file", path.display()),
            )),
        }
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileFacts> {
        if self.layer().nodes.is_empty() {
            return self.disk.symlink_metadata(path);
        }
        let resolved = self.resolve(path, false)?;
        match self.existing(&resolved)? {
            Entry::Layer(node) => Ok(layer_facts(&node)),
            _ => self.disk.symlink_metadata(&resolved),
        }
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        if self.layer().nodes.is_empty() {
            return self.disk.read_link(path);
        }
        let resolved = self.resolve(path, false)?;
        match self.existing(&resolved)?.link_target() {
            Some(target) => Ok(target.to_path_buf()),
            None => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a symlink")),
        }
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryFacts>> {
        if self.layer().nodes.is_empty() {
            return self.disk.read_dir(path);
        }
        self.children(&self.resolve(path, true)?)
    }

    fn ancestor_holds(&self, start: &Path, name: &str) -> io::Result<bool> {
        crate::ports::ancestor_holds(self, start, name)
    }

    fn read_capped(&self, path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        if self.layer().nodes.is_empty() {
            return self.disk.read_capped(path, max_bytes);
        }
        let resolved = self.resolve(path, true)?;
        match self.file_bytes(&resolved)? {
            Some(bytes) if bytes.len() as u64 > max_bytes => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is over the {max_bytes} byte cap", path.display()),
            )),
            Some(bytes) => Ok(bytes.to_vec()),
            None => self.disk.read_capped(&resolved, max_bytes),
        }
    }

    fn open_file(&self, path: &Path) -> io::Result<OpenedFile> {
        if self.layer().nodes.is_empty() {
            return self.disk.open_file(path);
        }
        let resolved = self.resolve(path, true)?;
        match self.file_bytes(&resolved)? {
            Some(bytes) => Ok(OpenedFile {
                len: bytes.len() as u64,
                reader: Box::new(io::Cursor::new(bytes.to_vec())),
            }),
            None => self.disk.open_file(&resolved),
        }
    }

    fn read_prefix(&self, path: &Path, limit: u64) -> io::Result<(Vec<u8>, bool)> {
        if self.layer().nodes.is_empty() {
            return self.disk.read_prefix(path, limit);
        }
        let resolved = self.resolve(path, true)?;
        match self.file_bytes(&resolved)? {
            Some(bytes) => {
                let more = bytes.len() as u64 > limit;
                let end = if more { limit as usize } else { bytes.len() };
                Ok((bytes[..end].to_vec(), more))
            }
            None => self.disk.read_prefix(&resolved, limit),
        }
    }

    fn write_atomic(
        &self,
        _guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> io::Result<()> {
        let resolved = self.resolve(path.as_path(), false)?;
        let entry = self.entry(&resolved)?;
        if entry.kind() == Some(FileKind::Dir) {
            return Err(is_a_dir(&resolved));
        }
        // The new file replaces a link. The real write keeps the mode of
        // what the link points to, but reads it only inside the folder.
        let followed = match entry.link_target() {
            Some(target) if stays_inside(target) => self.resolve(path.as_path(), true).ok(),
            Some(_) => None,
            None => Some(resolved.clone()),
        };
        let mode = match followed.as_deref().map(|at| (at, self.entry(at))) {
            Some((_, Ok(Entry::Layer(Node::File { mode, .. } | Node::Dir { mode, .. })))) => mode,
            Some((at, Ok(Entry::Disk(DiskKind::File | DiskKind::Dir | DiskKind::Other)))) => {
                self.disk_mode(at, 0o644)?
            }
            _ => self.created_file_mode(),
        };
        let dest = if entry.kind().is_none() {
            with_requested_leaf(resolved, path.as_path())
        } else {
            resolved
        };
        self.new_file(&dest, bytes, mode)
    }

    fn write_in_place(
        &self,
        guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> io::Result<()> {
        let resolved = self.resolve(path.as_path(), true)?;
        match self.entry(&resolved)? {
            Entry::Disk(DiskKind::File) | Entry::Layer(Node::File { .. }) => {
                self.check_file_write_access(path.as_path())?;
                let (id, mode) = match self.existing(&resolved)? {
                    Entry::Layer(Node::File { id, mode, .. }) => (id, mode),
                    Entry::Disk(DiskKind::File) => (
                        self.disk.fsops_device_inode(&resolved)?,
                        self.disk_mode(&resolved, 0o644)?,
                    ),
                    _ => unreachable!(),
                };
                // Keep the inode: writeFile overwrites bytes, it does not
                // replace the file through a new temp name.
                self.put(
                    &resolved,
                    Node::File {
                        id,
                        mode,
                        bytes: Arc::new(bytes.to_vec()),
                        modified: None,
                    },
                )
            }
            Entry::Absent => self.write_atomic(guard, path, bytes),
            Entry::Disk(DiskKind::Dir) | Entry::Layer(Node::Dir { .. }) => Err(is_a_dir(&resolved)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a file", path.as_path().display()),
            )),
        }
    }

    fn rename(
        &self,
        _guard: &ExclusiveGuard,
        from: &ScopedPath,
        to: &ScopedPath,
    ) -> io::Result<()> {
        self.move_entry(from.as_path(), to.as_path(), true)
    }

    fn remove_file(&self, _guard: &ExclusiveGuard, path: &ScopedPath) -> io::Result<()> {
        self.remove_non_dir(path.as_path())
    }

    fn create_dir_all(&self, _guard: &ExclusiveGuard, path: &ScopedPath) -> io::Result<()> {
        let mut prefix = PathBuf::new();
        for component in path.as_path().components() {
            prefix.push(component);
            if !matches!(component, Component::Normal(_)) {
                continue;
            }
            let at = self.resolve(&prefix, false)?;
            let entry = self.entry(&at)?;
            match entry.kind() {
                None => self.new_dir(&with_requested_leaf(at, &prefix), self.created_dir_mode())?,
                Some(FileKind::Dir) => {}
                // A link counts when it leads to a folder; a dangling one
                // fails, as on disk.
                Some(FileKind::Symlink)
                    if self.entry(&self.resolve(&prefix, true)?)?.kind() == Some(FileKind::Dir) => {
                }
                Some(_) => return Err(already_exists(&at)),
            }
        }
        Ok(())
    }

    fn symlink(
        &self,
        _guard: &ExclusiveGuard,
        target: &ScopedPath,
        link: &ScopedPath,
    ) -> io::Result<()> {
        self.new_link(target.as_path(), link.as_path())
    }

    fn symlink_relative(
        &self,
        _guard: &ExclusiveGuard,
        _target: &ScopedPath,
        relative_target: &Path,
        link: &ScopedPath,
    ) -> io::Result<()> {
        self.new_link(relative_target, link.as_path())
    }

    fn fsops_device_inode(&self, path: &Path) -> io::Result<(u64, u64)> {
        let resolved = self.resolve(path, false)?;
        match self.existing(&resolved)? {
            Entry::Layer(Node::Dir { id, .. } | Node::File { id, .. } | Node::Link { id, .. }) => {
                Ok(id)
            }
            _ => self.disk.fsops_device_inode(&resolved),
        }
    }

    fn fsops_fsync_file(&self, path: &Path) -> io::Result<()> {
        self.existing(&self.resolve(path, true)?).map(|_| ())
    }

    fn fsops_fsync_dir(&self, path: &Path) -> io::Result<()> {
        self.existing(&self.resolve(path, true)?).map(|_| ())
    }

    fn fsops_create_dir(&self, path: &Path) -> io::Result<()> {
        let resolved = self.resolve(path, false)?;
        if !matches!(self.entry(&resolved)?, Entry::Absent) {
            return Err(already_exists(&resolved));
        }
        self.new_dir(
            &with_requested_leaf(resolved, path),
            self.created_dir_mode(),
        )
    }

    fn fsops_write_new_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.write_new(path, bytes, self.created_file_mode())
    }

    fn fsops_write_new_file_with_mode(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: u32,
    ) -> io::Result<()> {
        self.write_new(path, bytes, mode)
    }

    fn fsops_rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.move_entry(from, to, true)
    }

    fn fsops_rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.move_entry(from, to, false)
    }

    fn fsops_symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        self.new_link(target, link)
    }

    fn fsops_remove_dir(&self, path: &Path) -> io::Result<()> {
        let resolved = self.resolve(path, false)?;
        if self.existing(&resolved)?.kind() != Some(FileKind::Dir) {
            return Err(not_a_dir(&resolved));
        }
        if !self.children(&resolved)?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::DirectoryNotEmpty,
                resolved.display().to_string(),
            ));
        }
        self.writable_parent(&resolved)?;
        self.clear(&resolved)
    }

    fn fsops_remove_file(&self, path: &Path) -> io::Result<()> {
        self.remove_non_dir(path)
    }

    fn fsops_exchange(&self, a: &Path, b: &Path) -> io::Result<()> {
        let a_leaf = a.file_name().map(OsStr::to_os_string);
        let b_leaf = b.file_name().map(OsStr::to_os_string);
        let a = self.resolve(a, false)?;
        let b = self.resolve(b, false)?;
        self.existing(&a)?;
        self.existing(&b)?;
        if a == b {
            // Swapping one entry with itself is a no-op when both paths name
            // it the same way. A second path that differs only in case fails
            // the way `RENAME_SWAP` does: the name is not a second entry.
            return if a_leaf == b_leaf {
                Ok(())
            } else {
                Err(not_found(&b))
            };
        }
        if a.starts_with(&b) || b.starts_with(&a) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot swap a folder with one inside it",
            ));
        }
        if self.device(&a)? != self.device(&b)? {
            return Err(crosses_devices(&a));
        }
        self.writable_parent(&a)?;
        self.writable_parent(&b)?;
        let tree_a = self.copy_tree(&a)?;
        let tree_b = self.copy_tree(&b)?;
        self.put_tree(&a, tree_b)?;
        self.put_tree(&b, tree_a)
    }

    fn fsops_bind_root(&self, _root: &Path) -> io::Result<Option<Box<dyn ScopeFs + '_>>> {
        Ok(None)
    }

    fn fsops_open_dir(&self, path: &Path) -> io::Result<Option<Box<dyn DirHandle>>> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not absolute", path.display()),
            ));
        }
        let mut at = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => at.push(component.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{} holds `..`", path.display()),
                    ))
                }
                Component::Normal(name) => {
                    let spelled = self.child_spelling(&at, name)?;
                    at.push(spelled);
                    match self.entry(&at)?.kind() {
                        Some(FileKind::Dir) => {}
                        Some(_) => return Err(not_a_dir(&at)),
                        None => return Err(not_found(&at)),
                    }
                }
            }
        }
        Ok(Some(Box::new(LayerDir {
            fs: self.share(),
            path: at,
        })))
    }
}
