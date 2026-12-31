//! Per-root scan results owned by one running desktop watcher.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use super::{
    scan_body, CoreError, Inventory, OpContext, Operation, RootKind, RootScope, Runtime, ScanAccum,
    ScanRequest,
};
use crate::harness_switch::SettingsSeen;
use crate::ports::ScopeFs;

type Key = (RootScope, RootKind, PathBuf);

struct RootResult {
    canonical_root: Option<PathBuf>,
    rows: ScanAccum,
}

/// Unfiltered scan results for one watcher's home. A cold scan or full check
/// drops every entry. Watch events refresh the roots that supply their paths.
#[derive(Default)]
pub struct WatchedRoots {
    results: HashMap<Key, RootResult>,
    parked: Option<Vec<super::ScanTarget>>,
    refreshed_names: BTreeSet<String>,
    /// Where the next scan adds each path it looks at for agents' settings.
    pub settings: Option<SettingsSeen>,
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// A deleted target may have dangling components below an existing symlink.
pub(super) fn physical_path(fs: &dyn ScopeFs, path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|parent| {
            let existing = fs.canonicalize(parent).ok()?;
            let rest = path.strip_prefix(parent).ok()?;
            Some(crate::fsops::join_lexical(&existing, rest))
        })
        .unwrap_or_else(|| crate::fsops::join_lexical(Path::new(""), path))
}

/// Remember both where a link points and where it resolves. Replacing a link
/// in the middle of a shared installation changes all agents that follow it.
pub(super) fn remember_links(fs: &dyn ScopeFs, links: &mut BTreeSet<PathBuf>, path: &Path) {
    let mut current = path.to_owned();
    while let Ok(target) = fs.read_link(&current) {
        // Relative targets start in the directory that physically contains
        // the link, even when the entire agent root is a dotfiles symlink.
        let immediate = if target.is_absolute() {
            target
        } else {
            let parent = current.parent().unwrap_or(Path::new(""));
            crate::fsops::join_lexical(&physical_path(fs, parent), &target)
        };
        if !links.insert(immediate.clone()) {
            break;
        }
        let resolved = physical_path(fs, &immediate);
        links.insert(resolved);
        current = immediate;
    }
}

impl WatchedRoots {
    /// Reads an entire snapshot. Pass `None` for a full check, including after
    /// a change to settings, ownership ledgers or the project's watched roots.
    pub fn scan(
        &mut self,
        rt: &Runtime,
        ctx: &OpContext,
        changes: Option<&BTreeSet<PathBuf>>,
    ) -> Result<Inventory, CoreError> {
        self.refreshed_names.clear();
        if let Some(paths) = changes {
            self.invalidate(rt, paths);
        } else {
            self.results.clear();
            self.parked = None;
        }
        let result = rt.run(Operation::Scan, ctx, || {
            scan_body(rt, ctx, &ScanRequest::default(), Some(self))
        });
        if !matches!(&result, Ok(inventory) if inventory.completeness == super::Completeness::Complete)
        {
            self.results.clear();
            self.parked = None;
        }
        result
    }

    /// Names whose roots were read again (including removed names), plus
    /// skills whose health depends on another skill.
    pub fn refreshed_names(&self) -> &BTreeSet<String> {
        &self.refreshed_names
    }

    /// Alternate spellings `FSEvents` can use for a symlinked skill root.
    pub fn root_aliases(&self) -> impl Iterator<Item = (&Path, &Path)> {
        self.results.iter().filter_map(|((_, _, lexical), entry)| {
            Some((entry.canonical_root.as_deref()?, lexical.as_path()))
        })
    }

    pub(super) fn parked_targets(&mut self, rt: &Runtime) -> &[super::ScanTarget] {
        self.parked
            .get_or_insert_with(|| super::parked_scan_targets(rt))
    }

    fn invalidate(&mut self, rt: &Runtime, paths: &BTreeSet<PathBuf>) {
        let mut changed = paths.clone();
        for path in paths {
            changed.insert(physical_path(rt.ports.fs.as_ref(), path));
            if path.ends_with(crate::park_layout::PROJECT_ORIGIN_MARKER) {
                changed.extend(path.parent().map(Path::to_owned));
            }
        }
        if changed.iter().any(|p| {
            overlaps(
                p,
                &rt.scope
                    .home
                    .lexical
                    .join(crate::identity::PARKED_ROOT_RELATIVE),
            )
        }) {
            self.parked = None;
        }
        self.results.retain(|(_, _, root), entry| {
            let dirty = changed.iter().any(|path| {
                overlaps(root, path)
                    || entry
                        .canonical_root
                        .as_ref()
                        .is_some_and(|dir| overlaps(dir, path))
                    || entry
                        .rows
                        .watched_links
                        .iter()
                        .flatten()
                        .any(|target| overlaps(target, path))
            });
            if dirty {
                self.refreshed_names
                    .extend(entry.rows.skills.keys().cloned());
            }
            !dirty
        });
    }

    pub(super) fn collect(
        cache: Option<&mut Self>,
        fs: &dyn ScopeFs,
        scope: &RootScope,
        kind: &RootKind,
        path: &Path,
        accum: &mut ScanAccum,
        walk: impl FnOnce(&mut ScanAccum) -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let Some(cache) = cache else {
            return walk(accum);
        };
        let key = (scope.clone(), kind.clone(), path.to_owned());
        let entry = match cache.results.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let mut rows = ScanAccum::empty();
                rows.watched_links = Some(BTreeSet::new());
                // A canonical skill and a symlink in another dirty root still
                // share one folder read during this scan.
                std::mem::swap(&mut rows.content_cache, &mut accum.content_cache);
                walk(&mut rows)?;
                std::mem::swap(&mut rows.content_cache, &mut accum.content_cache);
                cache.refreshed_names.extend(rows.skills.keys().cloned());
                entry.insert(RootResult {
                    canonical_root: fs.canonicalize(path).ok().filter(|p| p != path),
                    rows,
                })
            }
        };
        let rows = &entry.rows;
        if rows.completeness == super::Completeness::Partial {
            accum.completeness = super::Completeness::Partial;
        }
        accum.observations.extend_from_slice(&rows.observations);
        accum.unread_roots.extend_from_slice(&rows.unread_roots);
        accum.resolved_paths.extend(rows.resolved_paths.clone());
        // Watched scans are unfiltered. A target in another root can
        // change the health of a skill in this cached root.
        accum.skill_refs.extend(rows.skill_refs.clone());
        for (name, skill) in &rows.skills {
            if skill
                .deployments
                .iter()
                .any(|copy| rows.skill_refs.contains_key(&copy.id) || !copy.home_paths.is_empty())
            {
                cache.refreshed_names.insert(name.clone());
            }
            match accum.skills.entry(name.clone()) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(skill.clone());
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    let combined = entry.get_mut();
                    if combined.description.is_none() {
                        combined.description.clone_from(&skill.description);
                    }
                    combined.deployments.extend_from_slice(&skill.deployments);
                }
            }
        }
        Ok(())
    }
}
