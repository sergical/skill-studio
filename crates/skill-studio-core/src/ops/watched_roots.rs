//! Per-root scan results owned by one running desktop watcher.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use super::{
    scan_body, CoreError, Inventory, OpContext, Operation, RootKind, RootScope, Runtime, ScanAccum,
    ScanRequest,
};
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
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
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
        match changes {
            Some(paths) => self.invalidate(rt.ports.fs.as_ref(), paths),
            None => self.results.clear(),
        }
        let result = rt.run(Operation::Scan, ctx, || {
            scan_body(rt, ctx, &ScanRequest::default(), Some(self))
        });
        if !matches!(&result, Ok(inventory) if inventory.completeness == super::Completeness::Complete)
        {
            self.results.clear();
        }
        result
    }

    fn invalidate(&mut self, fs: &dyn ScopeFs, paths: &BTreeSet<PathBuf>) {
        let mut changed = paths.clone();
        for path in paths {
            // Recover the canonical spelling through the closest existing
            // parent even for a just-deleted file or folder.
            if let Some((parent, canonical)) = path
                .ancestors()
                .find_map(|p| fs.canonicalize(p).ok().map(|c| (p, c)))
            {
                if let Ok(rest) = path.strip_prefix(parent) {
                    changed.insert(canonical.join(rest));
                }
            }
        }
        self.results.retain(|(_, _, root), entry| {
            !changed.iter().any(|path| {
                overlaps(root, path)
                    || entry
                        .canonical_root
                        .as_ref()
                        .is_some_and(|dir| overlaps(dir, path))
                    || entry
                        .rows
                        .skills
                        .values()
                        .flat_map(|skill| &skill.deployments)
                        .filter_map(|deployment| deployment.link_target.as_ref())
                        .any(|target| overlaps(target, path))
            })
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
                // A canonical skill and a symlink in another dirty root still
                // share one folder read during this scan.
                std::mem::swap(&mut rows.content_cache, &mut accum.content_cache);
                walk(&mut rows)?;
                std::mem::swap(&mut rows.content_cache, &mut accum.content_cache);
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
        for (name, skill) in &rows.skills {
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
