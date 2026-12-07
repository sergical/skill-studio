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

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::ops::Bound;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};

use crate::ports::{
    DirEntryFacts, ExclusiveGuard, FileFacts, FileKind, OpenedFile, ScopeFs, ScopedPath,
};

/// Most bytes one dry run copies into memory to move folders.
pub const MAX_COPIED_BYTES: u64 = 256 * 1024 * 1024;

const MAX_LINK_HOPS: usize = 40;
/// The device number of a path the layer made; no disk reports it.
const LAYER_DEVICE: u64 = u64::MAX;

/// What a dry run would do to one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathChange {
    /// A new file, folder or link.
    Added(PathBuf),
    /// Removed.
    Removed(PathBuf),
    /// Replaced by different contents.
    Changed(PathBuf),
    /// Moved from the first path to the second.
    Moved(PathBuf, PathBuf),
}

#[derive(Debug, Clone)]
enum Node {
    /// Nothing here, whatever the disk holds.
    Gone,
    Dir {
        id: (u64, u64),
        mode: u32,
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
    fn fresh_id(&mut self) -> (u64, u64) {
        self.next_inode += 1;
        (LAYER_DEVICE, self.next_inode)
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
    layer: Mutex<Layer>,
    /// What the disk holds at a path, read once per dry run.
    disk_kinds: Mutex<HashMap<PathBuf, DiskKind>>,
}

impl DryRunFs {
    /// A layer over `disk` that holds no change yet.
    pub fn new(disk: Arc<dyn ScopeFs>) -> Self {
        DryRunFs {
            disk,
            layer: Mutex::new(Layer::default()),
            disk_kinds: Mutex::new(HashMap::new()),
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

    /// Fails unless the folder that holds `path` exists.
    fn parent_dir(&self, path: &Path) -> io::Result<()> {
        let parent = path.parent().ok_or_else(|| not_found(path))?;
        match self.entry(parent)?.kind() {
            Some(FileKind::Dir) => Ok(()),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                parent.display().to_string(),
            )),
            None => Err(not_found(parent)),
        }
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
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    dir.display().to_string(),
                ))
            }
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
                        mode: facts.mode.unwrap_or(0o755),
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
                            mode: facts.mode.unwrap_or(0o644),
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
        let id = self.layer().fresh_id();
        self.put(path, Node::Dir { id, mode })
    }

    fn new_file(&self, path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let id = self.layer().fresh_id();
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
        self.parent_dir(&link)?;
        if !matches!(self.entry(&link)?, Entry::Absent) {
            return Err(already_exists(&link));
        }
        let id = self.layer().fresh_id();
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
        self.parent_dir(&to)?;
        if from == to {
            return Ok(());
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
        match self.existing(&path)?.kind() {
            Some(FileKind::Dir) => Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                path.display().to_string(),
            )),
            _ => self.clear(&path),
        }
    }

    fn write_new(&self, path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let path = self.resolve(path, false)?;
        self.parent_dir(&path)?;
        if !matches!(self.entry(&path)?, Entry::Absent) {
            return Err(already_exists(&path));
        }
        self.new_file(&path, bytes, mode)
    }

    /// What this dry run would do to the disk, top paths only: a new
    /// folder is one `Added`, not one per file in it. Sorted by path.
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
        let mut changes = Vec::new();
        for (path, node) in &nodes {
            if path
                .ancestors()
                .skip(1)
                .any(|ancestor| nodes.contains_key(ancestor))
            {
                continue;
            }
            match node {
                Node::Gone => changes.push(match moved_to.get(path) {
                    Some(to) => PathChange::Moved(path.clone(), (*to).clone()),
                    None => PathChange::Removed(path.clone()),
                }),
                node => {
                    if moves
                        .get(path)
                        .is_some_and(|origin| moved_to.contains_key(origin))
                    {
                        continue;
                    }
                    match self.disk_kind(path)? {
                        None => changes.push(PathChange::Added(path.clone())),
                        Some(disk) if !self.same_as_disk(path, node, &disk)? => {
                            changes.push(PathChange::Changed(path.clone()));
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        Ok(changes)
    }

    fn same_as_disk(&self, path: &Path, node: &Node, disk: &DiskKind) -> io::Result<bool> {
        Ok(match (node, disk) {
            (Node::Link { target, .. }, DiskKind::Link(on_disk)) => target == on_disk,
            (Node::File { bytes, .. }, DiskKind::File) => {
                match self.disk.read_capped(path, bytes.len() as u64) {
                    Ok(on_disk) => on_disk == **bytes,
                    Err(error) if error.kind() == io::ErrorKind::InvalidData => false,
                    Err(error) => return Err(error),
                }
            }
            _ => false,
        })
    }
}

fn not_found(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, path.display().to_string())
}

fn already_exists(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, path.display().to_string())
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn layer_facts(node: &Node) -> FileFacts {
    let (kind, len, mode, inode, modified) = match node {
        Node::Dir { id, mode } => (FileKind::Dir, 0, Some(*mode), id.1, None),
        Node::File {
            id,
            mode,
            bytes,
            modified,
        } => (
            FileKind::File,
            bytes.len() as u64,
            Some(*mode),
            id.1,
            *modified,
        ),
        Node::Link { id, .. } => (FileKind::Symlink, 0, Some(0o777), id.1, None),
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
    fn opencode_guidance(
        &self,
        home: &Path,
        databases: Option<&[PathBuf]>,
        project: Option<&Path>,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Vec<crate::skill_sessions::ParsedSession> {
        self.disk
            .opencode_guidance(home, databases, project, since, limit)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let resolved = self.resolve(path, true)?;
        self.existing(&resolved)?;
        Ok(resolved)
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
        self.parent_dir(&resolved)?;
        let mode = match self.entry(&resolved)? {
            Entry::Layer(Node::Dir { .. }) | Entry::Disk(DiskKind::Dir) => {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    resolved.display().to_string(),
                ))
            }
            Entry::Layer(Node::File { mode, .. }) => mode,
            Entry::Disk(DiskKind::File) => {
                self.disk.symlink_metadata(&resolved)?.mode.unwrap_or(0o644)
            }
            _ => 0o644,
        };
        self.new_file(&resolved, bytes, mode)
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
        let resolved = self.resolve(path.as_path(), true)?;
        let mut missing = Vec::new();
        for ancestor in resolved.ancestors() {
            match self.entry(ancestor)?.kind() {
                Some(FileKind::Dir) => break,
                Some(_) => return Err(already_exists(ancestor)),
                None => missing.push(ancestor.to_path_buf()),
            }
        }
        for dir in missing.into_iter().rev() {
            self.new_dir(&dir, 0o755)?;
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
        self.parent_dir(&resolved)?;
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
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                resolved.display().to_string(),
            ));
        }
        if !self.children(&resolved)?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::DirectoryNotEmpty,
                resolved.display().to_string(),
            ));
        }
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
        let tree_a = self.copy_tree(&a)?;
        let tree_b = self.copy_tree(&b)?;
        self.put_tree(&a, tree_b)?;
        self.put_tree(&b, tree_a)
    }

    fn fsops_bind_root(&self, _root: &Path) -> io::Result<Option<Box<dyn ScopeFs + '_>>> {
        Ok(None)
    }
}
