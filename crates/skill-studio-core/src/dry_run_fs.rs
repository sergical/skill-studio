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
//! hides what the disk holds there. Every path is resolved one name at a
//! time, following links in the layer and on disk, so a link on disk that
//! points into a moved folder reads what the move left there.
//!
//! The layer copies the disk's rules where a write depends on them: a move
//! to another volume fails the way `rename(2)` does, so the write takes its
//! cross-volume path, and a file written over another keeps its mode.

use std::collections::{BTreeMap, HashMap, HashSet};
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
    /// For a path a move put in place, the path it came from on disk.
    moved_from: BTreeMap<PathBuf, PathBuf>,
    next_inode: u64,
    copied_bytes: u64,
}

impl Layer {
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
}

impl DryRunFs {
    /// A layer over `disk` that holds no change yet.
    pub fn new(disk: Arc<dyn ScopeFs>) -> Self {
        DryRunFs {
            disk,
            layer: Arc::new(Mutex::new(Layer::default())),
            disk_kinds: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The same layer, for a folder handle to hold.
    fn share(&self) -> DryRunFs {
        DryRunFs {
            disk: Arc::clone(&self.disk),
            layer: Arc::clone(&self.layer),
            disk_kinds: Arc::clone(&self.disk_kinds),
        }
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

    /// What the view holds at `path`, a path with no link above its last name.
    fn entry(&self, path: &Path) -> io::Result<Entry> {
        let visible = {
            let layer = self.layer();
            if let Some(node) = layer.nodes.get(path) {
                return Ok(match node {
                    Node::Gone => Entry::Absent,
                    node => Entry::Layer(node.clone()),
                });
            }
            layer.disk_visible(path)
        };
        if !visible {
            return Ok(Entry::Absent);
        }
        Ok(self.disk_kind(path)?.map_or(Entry::Absent, Entry::Disk))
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
                    out.push(name);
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
        let layer = self.layer();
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
                Some(kind) => names.insert(name, kind),
                None => names.remove(&name),
            };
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

    /// Makes `path` hold nothing: drops the layer's nodes there and below,
    /// and hides what the disk holds there.
    fn clear(&self, path: &Path) -> io::Result<()> {
        let on_disk = {
            let layer = self.layer();
            layer.disk_visible(path)
        } && self.disk_kind(path)?.is_some();
        let mut layer = self.layer();
        let below: Vec<PathBuf> = layer.below(path).map(|(key, _)| key.clone()).collect();
        for key in below {
            layer.nodes.remove(&key);
            layer.moved_from.remove(&key);
        }
        layer.moved_from.remove(path);
        if on_disk {
            layer.nodes.insert(path.to_path_buf(), Node::Gone);
        } else {
            layer.nodes.remove(path);
        }
        Ok(())
    }

    fn put(&self, path: &Path, node: Node) -> io::Result<()> {
        self.clear(path)?;
        self.layer().nodes.insert(path.to_path_buf(), node);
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
            layer.nodes.insert(at, node);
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
        let link = self.resolve(link, false)?;
        if !matches!(self.entry(&link)?, Entry::Absent) {
            return Err(already_exists(&link));
        }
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
        let from = self.resolve(from, false)?;
        let to = self.resolve(to, false)?;
        let source = self.existing(&from)?;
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
        match self.entry(&to)?.kind() {
            Some(_) if !replace => return Err(already_exists(&to)),
            Some(FileKind::Dir) if !source_is_dir => return refused(io::ErrorKind::IsADirectory),
            Some(FileKind::Dir) if !self.children(&to)?.is_empty() => {
                return refused(io::ErrorKind::DirectoryNotEmpty)
            }
            Some(kind) if source_is_dir && kind != FileKind::Dir => {
                return refused(io::ErrorKind::NotADirectory)
            }
            _ => {}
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
        let path = self.resolve(path, false)?;
        if !matches!(self.entry(&path)?, Entry::Absent) {
            return Err(already_exists(&path));
        }
        self.new_file(&path, bytes, mode)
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
            let disk = if path.parent().is_some_and(|p| new_directories.contains(p)) {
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
        let path = self.child(name)?;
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
        self.fs.new_dir(&path, 0o755)?;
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
        let resolved = self.resolve(path, false)?;
        match self.existing(&resolved)? {
            Entry::Layer(node) => Ok(layer_facts(&node)),
            _ => self.disk.symlink_metadata(&resolved),
        }
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let resolved = self.resolve(path, false)?;
        match self.existing(&resolved)?.link_target() {
            Some(target) => Ok(target.to_path_buf()),
            None => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a symlink")),
        }
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryFacts>> {
        self.children(&self.resolve(path, true)?)
    }

    fn ancestor_holds(&self, start: &Path, name: &str) -> io::Result<bool> {
        crate::ports::ancestor_holds(self, start, name)
    }

    fn read_capped(&self, path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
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
            _ => 0o644,
        };
        self.new_file(&resolved, bytes, mode)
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
                None => self.new_dir(&at, 0o755)?,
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
        self.new_dir(&resolved, 0o755)
    }

    fn fsops_write_new_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.write_new(path, bytes, 0o644)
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
        let a = self.resolve(a, false)?;
        let b = self.resolve(b, false)?;
        self.existing(&a)?;
        self.existing(&b)?;
        if a == b {
            return Ok(());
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
                    at.push(name);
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
