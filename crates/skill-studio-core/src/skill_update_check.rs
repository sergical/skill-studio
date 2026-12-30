//! Currency ("update available") per install method.
//!
//! Five rules, one per [`crate::identity::SourceKind`]: skills.sh compares
//! the lock file's `skillFolderHash` against the source repo's tree SHA at
//! HEAD, one [`SourceTreeLookup`] call per repo regardless of how many
//! skills within it are checked; dotagents compares the ledger's pinned
//! commit against the newest commit for the skill's path; plugin compares
//! the locally known cache version against the marketplace manifest; a fork
//! compares the home registry's `base_commit` against the newest commit for
//! its recorded upstream, pinned independently of whatever the ledger says
//! for the same name; manual (and anything else - `InRepo`, or a deployment
//! with no ledger owner) is never a candidate. Ported from the desktop's
//! `skill_update_check.rs`, which this replaces for the skills.sh
//! comparison: that file used to shell one `gh api` commits lookup per
//! skill; this reads the tree once per source repo instead.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dotagents_ledger::{self, DotagentsSkill};
use crate::error::CoreError;
use crate::identity::SourceKind;
use crate::lock_file::{self, SkillLockFile};
use crate::plugin_release::{InstalledPlugin, PluginUpdateVerdict, PublishedRevision};
use crate::ports::ScopeFs;

/// One skill's currency, keyed by name in [`outdated`]'s result. Wire-visible:
/// `ops::outdated`'s CLI subcommand and MCP tool return this map directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Currency {
    /// The installed side matches the newest side.
    UpToDate,
    /// The installed side is behind the newest side.
    UpdateAvailable,
    /// No install method claims this skill: manual, in-repo, an ambiguous
    /// owner, or a fork with no registry row (or no recorded upstream).
    /// Never shown as "update available".
    NotTracked,
    /// A method claims the skill but the check could not run: a missing
    /// lock/ledger entry, a malformed lock file, or a lookup failure.
    /// Distinct from `NotTracked` so the UI can tell "we don't know" from
    /// "there is nothing to know" - and, per the crash test below, a
    /// malformed lock file must resolve every skills.sh skill to `Unknown`,
    /// never silently to `UpToDate` or `UpdateAvailable`.
    Unknown,
    /// A lock file lists the skill, but its folder is missing.
    MissingOnDisk,
}

impl Currency {
    // The CLI and MCP return one row per skill name. Prefer a copy the user can
    // update, and only claim the skill is current when every tracked copy was checked.
    fn action_priority(self) -> u8 {
        match self {
            Self::UpdateAvailable => 0,
            Self::Unknown => 1,
            Self::UpToDate => 2,
            Self::NotTracked => 3,
            Self::MissingOnDisk => 4,
        }
    }
}

/// A commit's identity and when it landed, returned by [`CommitLookup`].
/// `committed_at` is `None` for a skills.sh tree SHA, which carries no date
/// of its own (see [`OutdatedRecord::latest_commit_at`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommitInfo {
    /// The commit's SHA, or a skills.sh tree SHA for that folder.
    pub sha: String,
    /// The commit's committer date, ISO 8601. `None` for a skills.sh tree
    /// SHA (GitHub's tree listing carries no date).
    pub committed_at: Option<String>,
}

/// One skill's full currency result, keyed by name in [`outdated`]'s result.
/// Wire-visible: `ops::outdated`'s CLI subcommand and MCP tool return this
/// map directly. Carries the compared pair alongside [`Currency`] so a
/// caller can show what changed, not just that it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutdatedRecord {
    /// The currency rule's verdict.
    pub currency: Currency,
    /// The installed side: a dotagents pinned commit SHA, or a skills.sh
    /// `skillFolderHash`. `None` when the currency rule never resolved an
    /// installed side (`NotTracked`, or `Unknown` before the lock/ledger
    /// entry was found).
    #[schemars(extend("x-untrusted" = true))]
    pub installed_commit: Option<String>,
    /// The newest side: a dotagents commit SHA, or a skills.sh tree SHA for
    /// that folder. `None` on the same conditions as `installed_commit`, or
    /// when the lookup failed.
    #[schemars(extend("x-untrusted" = true))]
    pub latest_commit: Option<String>,
    /// The newest commit's date, dotagents only - `None` for skills.sh
    /// (tree SHAs carry no date), whenever `latest_commit` is `None`, and when
    /// the installed commit already contains the newest one.
    #[schemars(extend("x-untrusted" = true))]
    pub latest_commit_at: Option<String>,
    /// Why the lookup could not confirm currency, when `currency` is
    /// [`Currency::Unknown`] because of a lookup failure rather than a
    /// missing lock/ledger entry. `None` otherwise.
    #[schemars(extend("x-untrusted" = true))]
    pub error: Option<String>,
}

impl OutdatedRecord {
    /// A currency verdict with no comparison or lookup error.
    pub(crate) fn bare(currency: Currency) -> Self {
        Self {
            currency,
            installed_commit: None,
            latest_commit: None,
            latest_commit_at: None,
            error: None,
        }
    }

    /// `Unknown`, naming why the lookup itself failed.
    fn unknown_with_error(installed_commit: Option<String>, error: String) -> Self {
        Self {
            currency: Currency::Unknown,
            installed_commit,
            latest_commit: None,
            latest_commit_at: None,
            error: Some(error),
        }
    }
}

/// One skill's install-method classification, derived by the caller from a
/// scanned [`crate::dto::Inventory`] (`ops::outdated` does this). A separate
/// input type, rather than [`crate::dto::DeploymentDto`] itself, so this
/// module's tests don't need to build one of those by hand.
pub struct OutdatedTarget {
    /// Skill name - the lock file and dotagents ledger key, and the key
    /// `outdated` returns results under.
    pub name: String,
    /// Which currency rule applies.
    pub source_kind: SourceKind,
    /// Marketplace, plugin, and release recorded for a live Claude Code install.
    /// An install without a recorded version can still have a versioned update.
    pub plugins: Vec<InstalledPlugin>,
    /// Project owning the dotagents or skills.sh install. Global installs use
    /// the home ledger. Project installs use their own ledger and may only
    /// have a compact skills.sh lock that identifies the skill without a tree SHA.
    pub project_path: Option<PathBuf>,
}

/// Looks up every subtree's SHA in a GitHub repo at HEAD, in one call -
/// GitHub's recursive tree listing returns every subdirectory's SHA at once,
/// so N skills sharing one source repo cost one network call, not N. Keyed
/// by path relative to the repo root, matching `skillFolderHash`'s scope.
pub trait SourceTreeLookup: Send + Sync {
    /// `Ok(shas)` on success, keyed by path; a repo that cannot be reached
    /// at all is `Err`, not an empty map (an empty map would read as "no
    /// skill here" for every path, which is not the same failure).
    fn tree_shas_at_head(&self, repo: &str) -> Result<HashMap<String, String>, CoreError>;
}

/// Looks up the newest commit that touched `path` in `repo` - the dotagents
/// currency check shares this result across installs of that path.
pub trait CommitLookup: Send + Sync {
    /// The newest commit reachable from `at` (a branch, tag or commit; the
    /// default branch when `None`) that touched `path`. `Ok(None)` when
    /// `path` has no commits (yet), not an error.
    fn latest_commit(
        &self,
        repo: &str,
        path: &str,
        at: Option<&str>,
    ) -> Result<Option<CommitInfo>, CoreError>;

    /// [`latest_commit`](Self::latest_commit) for several paths of one `repo`
    /// in one request. A path left out of the answer is not known to have no
    /// commits: the caller asks for it with `latest_commit`. The default
    /// leaves out every path.
    fn latest_commits(
        &self,
        repo: &str,
        paths: &[String],
        at: Option<&str>,
    ) -> HashMap<String, CommitInfo> {
        let _ = (repo, paths, at);
        HashMap::new()
    }

    /// Whether `commit` is `ancestor` or has it in its history. The default
    /// answers `false`, so a pin that differs from the newest commit reads as
    /// behind it.
    fn contains(&self, repo: &str, commit: &str, ancestor: &str) -> Result<bool, CoreError> {
        let _ = (repo, commit, ancestor);
        Ok(false)
    }
}

/// Looks up a plugin's current version from its marketplace manifest -
/// Claude Code only, since Codex has no plugin CLI to publish one.
pub trait PluginManifestLookup: Send + Sync {
    /// `Ok(None)` when the marketplace has no version recorded for the
    /// plugin (not an error - it just can't confirm currency).
    fn marketplace_version(
        &self,
        marketplace: &str,
        plugin: &str,
    ) -> Result<Option<String>, CoreError>;

    /// Also returns commit identities for sources with no published version.
    fn marketplace_revision(
        &self,
        marketplace: &str,
        plugin: &str,
    ) -> Result<Option<PublishedRevision>, CoreError> {
        self.marketplace_version(marketplace, plugin)
            .map(|found| found.map(PublishedRevision::Version))
    }
}

struct SkillsShLock {
    full: Result<SkillLockFile, CoreError>,
    compact_names: OnceLock<HashSet<String>>,
}

/// Compares each installed copy with its source using that scope's lock.
/// The one row returned per name shows an available update first, followed by
/// an unresolved check. Both take precedence over a current copy.
#[cfg(test)]
fn outdated(
    fs: &dyn ScopeFs,
    home: &Path,
    targets: &[OutdatedTarget],
    tree_lookup: &dyn SourceTreeLookup,
    commit_lookup: &dyn CommitLookup,
    plugin_lookup: &dyn PluginManifestLookup,
) -> BTreeMap<String, OutdatedRecord> {
    let scope = crate::scope::RuntimeScope::fixture(home);
    let scope = crate::scope::NormalizedScope::normalize(&scope, fs).expect("scope");
    outdated_targets(
        &crate::ports::NeverCancel,
        fs,
        &scope,
        targets,
        tree_lookup,
        commit_lookup,
        plugin_lookup,
    )
    .into_iter()
    .map(|(name, (_, record))| (name, record))
    .collect()
}

/// [`outdated`], with the index in `targets` of the copy that each result is
/// about.
pub(crate) fn outdated_targets(
    cancel: &dyn crate::ports::CancelToken,
    fs: &dyn ScopeFs,
    scope: &crate::scope::NormalizedScope,
    targets: &[OutdatedTarget],
    tree_lookup: &dyn SourceTreeLookup,
    commit_lookup: &dyn CommitLookup,
    plugin_lookup: &dyn PluginManifestLookup,
) -> BTreeMap<String, (usize, OutdatedRecord)> {
    let mut records: Vec<(usize, OutdatedRecord)> = currency_per_target(
        cancel,
        fs,
        scope,
        targets,
        tree_lookup,
        commit_lookup,
        plugin_lookup,
    )
    .into_iter()
    .enumerate()
    .filter_map(|(index, checked)| checked.map(|checked| (index, checked.record)))
    .collect();
    records.sort_unstable_by_key(|(index, record)| {
        (
            record.currency.action_priority(),
            source_precedence(targets[*index].source_kind),
            *index,
        )
    });
    let mut result = BTreeMap::new();
    for (index, record) in records {
        result
            .entry(targets[index].name.clone())
            .or_insert((index, record));
    }
    result
}

/// One target's result from [`currency_per_target`].
pub(crate) struct TargetCurrency {
    pub(crate) record: OutdatedRecord,
    /// A remote lookup failed, so `record` cannot say what the newest revision is.
    pub(crate) lookup_failed: bool,
}

/// One result per target, in `targets` order: the currency of each installed
/// copy before [`outdated`] folds copies with the same name into one row.
/// `None` for a target a cancelled check never reached.
pub(crate) fn currency_per_target(
    cancel: &dyn crate::ports::CancelToken,
    fs: &dyn ScopeFs,
    scope: &crate::scope::NormalizedScope,
    targets: &[OutdatedTarget],
    tree_lookup: &dyn SourceTreeLookup,
    commit_lookup: &dyn CommitLookup,
    plugin_lookup: &dyn PluginManifestLookup,
) -> Vec<Option<TargetCurrency>> {
    let home = scope.home.lexical.as_path();
    let mut locks = HashMap::new();
    for target in targets
        .iter()
        .filter(|target| target.source_kind == SourceKind::SkillsSh)
    {
        locks.entry(target.project_path.clone()).or_insert_with(|| {
            let path = target.project_path.as_deref().map_or_else(
                || lock_file::global_lock_file_path(scope),
                |project| lock_file::lock_file_path_in(&project.join(".agents")),
            );
            SkillsShLock {
                full: lock_file::read_lock_file(fs, &path),
                compact_names: OnceLock::new(),
            }
        });
    }
    // One ledger read per scope, however many dotagents targets share it.
    let mut dotagents_ledgers: HashMap<Option<PathBuf>, Vec<DotagentsSkill>> = HashMap::new();
    let home_registry =
        crate::ownership::read_home_registry_result(fs, home).map(|mut registry| {
            for target in targets.iter().filter(|t| t.source_kind == SourceKind::Fork) {
                let folder = home.join(".agents/skills").join(&target.name);
                if let Some(note) = crate::fork_note::read_note(fs, &folder) {
                    let row = registry.forks.entry(target.name.clone()).or_default();
                    row.repo = note.repo;
                    row.path = note.path;
                    row.declared_ref = note.declared_ref;
                    row.base_commit = note.base_commit;
                }
            }
            registry
        });

    let repositories = RepositoryCheck::default();
    let plugin_cache = LookupCache::default();
    let trees = |repo: &str, path: &str, installed: &str| {
        repositories.folder(repo, path, installed, || {
            tree_lookup.tree_shas_at_head(repo).map_err(|e| e.message)
        })
    };
    let commits = |repo: &str, path: &str, at: Option<&str>, installed: &str| {
        repositories
            .commit(
                repo,
                path,
                at,
                Some(installed),
                || {
                    commit_lookup
                        .latest_commit(repo, path, at)
                        .map_err(|e| e.message)
                },
                |latest| {
                    commit_lookup
                        .contains(repo, installed, latest)
                        .map_err(|e| e.message)
                },
            )?
            .ok_or_else(|| format!("no commits for {path} in {repo}"))
    };
    let plugins = |marketplace: &str, plugin: &str| {
        plugin_cache.get((marketplace.to_string(), plugin.to_string()), || {
            plugin_lookup
                .marketplace_revision(marketplace, plugin)
                .map_err(Arc::new)
        })
    };
    for target in targets
        .iter()
        .filter(|target| target.source_kind == SourceKind::Dotagents)
    {
        dotagents_ledgers
            .entry(target.project_path.clone())
            .or_insert_with(|| {
                let dir = dotagents_ledger::dotagents_dir(home, target.project_path.as_deref());
                dotagents_ledger::read_dotagents_ledger(fs, &dir).unwrap_or_default()
            });
    }
    seed_commits(&repositories, cancel, commit_lookup, |wanted| {
        for target in targets {
            match target.source_kind {
                SourceKind::Dotagents => {
                    let ledger = &dotagents_ledgers[&target.project_path];
                    dotagents_currency(&target.name, ledger, wanted);
                }
                SourceKind::Fork => {
                    fork_currency(&target.name, &home_registry, wanted);
                }
                _ => {}
            }
        }
    });
    run_pooled_by(
        GITHUB_POOL_SIZE,
        targets.iter().collect(),
        cancel,
        |target: &OutdatedTarget| {
            let lookup_failed = std::cell::Cell::new(false);
            let note = |result: Result<OutdatedRecord, String>| {
                lookup_failed.set(lookup_failed.get() || result.is_err());
                result
            };
            let trees =
                |repo: &str, path: &str, installed: &str| note(trees(repo, path, installed));
            let commits = |repo: &str, path: &str, at: Option<&str>, installed: &str| {
                note(commits(repo, path, at, installed))
            };
            let record = match target.source_kind {
                SourceKind::SkillsSh => skills_sh_currency(
                    fs,
                    &target.name,
                    &locks[&target.project_path],
                    target.project_path.as_deref(),
                    &trees,
                ),
                SourceKind::Dotagents => dotagents_currency(
                    &target.name,
                    &dotagents_ledgers[&target.project_path],
                    &commits,
                ),
                SourceKind::Plugin => plugin_currency(target, &plugins),
                SourceKind::Fork => fork_currency(&target.name, &home_registry, &commits),
                SourceKind::InRepo | SourceKind::Manual => {
                    OutdatedRecord::bare(Currency::NotTracked)
                }
            };
            TargetCurrency {
                record,
                lookup_failed: lookup_failed.get(),
            }
        },
    )
}

/// Workers for file reads, which load this computer.
const LOCAL_POOL_SIZE: usize = 4;

/// Workers for GitHub lookups, which mostly wait for an answer. GitHub refuses
/// more than 100 requests at once, for all of a user's tools together.
pub(crate) const GITHUB_POOL_SIZE: usize = 16;

/// Paths one [`CommitLookup::latest_commits`] request asks for. GitHub walks
/// history for each path, so one request for a whole large repo could time out.
const COMMIT_BATCH_SIZE: usize = 30;

/// Asks for the newest commits of paths that share a repo and ref together,
/// before the per-skill checks run: one `gh` process per path took most of an
/// update check. `collect` runs the currency rules with a lookup that only
/// notes what they ask for. A path without an answer here is looked up on its
/// own by the check that needs it.
fn seed_commits(
    repositories: &RepositoryCheck,
    cancel: &dyn crate::ports::CancelToken,
    commit_lookup: &dyn CommitLookup,
    collect: impl FnOnce(&dyn Fn(&str, &str, Option<&str>, &str) -> Result<OutdatedRecord, String>),
) {
    let wanted = std::cell::RefCell::new(BTreeMap::<_, BTreeSet<String>>::new());
    collect(&|repo, path, at, _| {
        wanted
            .borrow_mut()
            .entry((normalize_repo_key(repo), at.map(str::to_owned)))
            .or_default()
            .insert(path.to_owned());
        Err(String::new())
    });
    let mut batches = Vec::new();
    for (source, paths) in wanted.into_inner() {
        let paths: Vec<String> = paths.into_iter().collect();
        for batch in paths.chunks(COMMIT_BATCH_SIZE).filter(|b| b.len() > 1) {
            batches.push((source.clone(), batch.to_vec()));
        }
    }
    run_pooled_by(GITHUB_POOL_SIZE, batches, cancel, |((repo, at), paths)| {
        for (path, latest) in commit_lookup.latest_commits(&repo, &paths, at.as_deref()) {
            let key = (repo.clone(), path, at.clone());
            let _ = repositories.commits.get(key, || Ok(Some(latest)));
        }
    });
}

/// [`run_pooled_by`] with [`LOCAL_POOL_SIZE`] workers.
pub(crate) fn run_pooled<T: Send, R: Send>(
    items: Vec<T>,
    cancel: &dyn crate::ports::CancelToken,
    work: impl Fn(T) -> R + Sync,
) -> Vec<Option<R>> {
    run_pooled_by(LOCAL_POOL_SIZE, items, cancel, work)
}

/// Runs `work` on every item, at most `workers` at a time, and returns the
/// results in item order. `None` marks an item that a cancel kept from
/// starting.
pub(crate) fn run_pooled_by<T: Send, R: Send>(
    workers: usize,
    items: Vec<T>,
    cancel: &dyn crate::ports::CancelToken,
    work: impl Fn(T) -> R + Sync,
) -> Vec<Option<R>> {
    let mut results: Vec<Option<R>> = items.iter().map(|_| None).collect();
    let workers = workers.min(items.len());
    let pending = Mutex::new(items.into_iter().enumerate());
    let done = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    while !cancel.is_cancelled() {
                        let next = pending
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .next();
                        let Some((index, item)) = next else { break };
                        done.push((index, work(item)));
                    }
                    done
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect::<Vec<_>>()
    });
    for (index, result) in done {
        results[index] = Some(result);
    }
    results
}

pub(crate) struct LookupCache<K, V> {
    entries: Mutex<HashMap<K, Arc<OnceLock<V>>>>,
}

impl<K, V> Default for LookupCache<K, V> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }
}

impl<K: Eq + std::hash::Hash, V: Clone> LookupCache<K, V> {
    pub(crate) fn get(&self, key: K, lookup: impl FnOnce() -> V) -> V {
        let entry = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key)
            .or_default()
            .clone();
        entry.get_or_init(lookup).clone()
    }
}

/// Identifies the same GitHub repository across case, a `github.com/` prefix, and a trailing `.git`.
pub fn normalize_repo_key(repo: &str) -> String {
    let lower = repo.to_ascii_lowercase();
    let stripped = lower.strip_prefix("github.com/").unwrap_or(lower.as_str());
    stripped
        .strip_suffix(".git")
        .unwrap_or(stripped)
        .to_string()
}

/// A fork records its own upstream independently of the original install method.
pub(crate) fn source_precedence(kind: SourceKind) -> (bool, SourceKind) {
    (kind != SourceKind::Fork, kind)
}

/// Repository, path, and the ref a commit lookup read from.
type CommitKey = (String, String, Option<String>);

/// The remote revisions observed during one update check. Owners sharing a source
/// reuse its result, even when their installed revisions differ.
#[derive(Default)]
pub struct RepositoryCheck {
    trees: LookupCache<String, Result<Arc<HashMap<String, String>>, String>>,
    commits: LookupCache<CommitKey, Result<Option<CommitInfo>, String>>,
    /// Keyed by repository, pin and newest commit: the answer is the same for every path.
    contains: LookupCache<(String, String, String), Result<bool, String>>,
}

impl RepositoryCheck {
    /// Looks up the source tree once per repository and compares this skill's folder.
    pub fn folder(
        &self,
        repo: &str,
        path: &str,
        installed: &str,
        fetch: impl FnOnce() -> Result<HashMap<String, String>, String>,
    ) -> Result<OutdatedRecord, String> {
        let tree = self
            .trees
            .get(normalize_repo_key(repo), || fetch().map(Arc::new))?;
        Ok(tree.get(path).map_or_else(
            || {
                OutdatedRecord::unknown_with_error(
                    Some(installed.to_owned()),
                    format!("{path} not found in {repo}'s source tree"),
                )
            },
            |sha| {
                compare_revision(
                    Some(installed),
                    CommitInfo {
                        sha: sha.clone(),
                        committed_at: None,
                    },
                )
            },
        ))
    }

    /// Compares this owner's pin with the latest commit for its source path
    /// on `at` (the default branch when `None`). A successful lookup with no
    /// commits returns `Ok(None)`.
    ///
    /// dotagents records the repository's HEAD, which is often newer than the
    /// last commit that touched `path`. When the two differ, `contains` asks
    /// whether the pin already has that commit; if it does, the copy is current
    /// and the record reports the pin as the newest side, with no date. The
    /// answer is shared by every path whose newest commit is the same.
    pub fn commit(
        &self,
        repo: &str,
        path: &str,
        at: Option<&str>,
        installed: Option<&str>,
        fetch: impl FnOnce() -> Result<Option<CommitInfo>, String>,
        contains: impl FnOnce(&str) -> Result<bool, String>,
    ) -> Result<Option<OutdatedRecord>, String> {
        let repo = normalize_repo_key(repo);
        let Some(latest) = self.commits.get(
            (repo.clone(), path.to_owned(), at.map(str::to_owned)),
            fetch,
        )?
        else {
            return Ok(None);
        };
        if let Some(pin) = installed.filter(|pin| *pin != latest.sha) {
            let current = self
                .contains
                .get((repo, pin.to_owned(), latest.sha.clone()), || {
                    contains(&latest.sha)
                })?;
            if current {
                return Ok(Some(compare_revision(
                    installed,
                    CommitInfo {
                        sha: pin.to_owned(),
                        committed_at: None,
                    },
                )));
            }
        }
        Ok(Some(compare_revision(installed, latest)))
    }
}

fn compare_revision(installed: Option<&str>, latest: CommitInfo) -> OutdatedRecord {
    let currency = match installed {
        None => Currency::Unknown,
        Some(sha) if sha == latest.sha => Currency::UpToDate,
        Some(_) => Currency::UpdateAvailable,
    };
    OutdatedRecord {
        currency,
        installed_commit: installed.map(str::to_owned),
        latest_commit: Some(latest.sha),
        latest_commit_at: latest.committed_at,
        error: None,
    }
}

fn skills_sh_currency(
    fs: &dyn ScopeFs,
    name: &str,
    lock: &SkillsShLock,
    project_path: Option<&Path>,
    tree_lookup: &impl Fn(&str, &str, &str) -> Result<OutdatedRecord, String>,
) -> OutdatedRecord {
    let Ok(full) = &lock.full else {
        return OutdatedRecord::bare(Currency::Unknown);
    };
    let Some(entry) = full.skills.get(name) else {
        // Project installs recorded only in the compact lock have no comparable tree SHA.
        if let Some(project) = project_path {
            let project_lock = lock_file::project_lock_file_path(project);
            if lock
                .compact_names
                .get_or_init(|| lock_file::read_project_lock_skill_names(fs, &project_lock))
                .contains(name)
            {
                return OutdatedRecord::unknown_with_error(
                    None,
                    format!(
                        "{} tracks this skill, but updates for skills.sh installs in a project are not checked yet",
                        project_lock.display()
                    ),
                );
            }
        }
        return OutdatedRecord::bare(Currency::Unknown);
    };
    let Some(repo) = dotagents_ledger::github_repo_from_source(&entry.source) else {
        return OutdatedRecord::bare(Currency::Unknown);
    };
    let repo = normalize_repo_key(&repo);
    let Some(skill_path) = entry.skill_path.as_deref() else {
        return OutdatedRecord::bare(Currency::Unknown);
    };
    let folder_path = skill_path.strip_suffix("/SKILL.md").unwrap_or(skill_path);

    tree_lookup(&repo, folder_path, &entry.skill_folder_hash).unwrap_or_else(|message| {
        OutdatedRecord::unknown_with_error(Some(entry.skill_folder_hash.clone()), message)
    })
}

fn dotagents_currency(
    name: &str,
    ledger: &[DotagentsSkill],
    commit_lookup: &(impl Fn(&str, &str, Option<&str>, &str) -> Result<OutdatedRecord, String> + ?Sized),
) -> OutdatedRecord {
    let Some(entry) = ledger.iter().find(|skill| skill.name == name) else {
        return OutdatedRecord::bare(Currency::Unknown);
    };
    if entry.is_local_path() {
        return OutdatedRecord::bare(Currency::NotTracked);
    }
    let (Some(repo), Some(installed)) = (&entry.github_repo, &entry.installed_commit) else {
        return OutdatedRecord::bare(Currency::Unknown);
    };
    // `dotagents install` fetches a wildcard member from its wildcard's `ref`.
    // A named entry updates by pinning its own `ref` to the newest
    // default-branch commit, so it is compared with the default branch.
    let at = (!entry.has_manifest_row)
        .then_some(entry.declared_ref.as_deref())
        .flatten();
    commit_lookup(repo, &entry.path, at, installed).unwrap_or_else(|message| {
        OutdatedRecord::unknown_with_error(Some(installed.clone()), message)
    })
}

/// A forked skill's currency: pinned to its `base_commit` rather than
/// whatever the dotagents/skills.sh ledger says for the same name -
/// forking detaches a skill from its ledger, exactly as
/// `classify_owner`'s `LifecycleOwnerKind::Fork` precedence already treats
/// it for ownership. `NotTracked` for a fork with no registry row, or one
/// with no recorded upstream (a legacy record); `Unknown` plus `error` when
/// the registry itself could not be read.
fn fork_currency(
    name: &str,
    home_registry: &Result<crate::ownership::HomeRegistry, CoreError>,
    commit_lookup: &(impl Fn(&str, &str, Option<&str>, &str) -> Result<OutdatedRecord, String> + ?Sized),
) -> OutdatedRecord {
    let home_registry = match home_registry {
        Ok(registry) => registry,
        Err(e) => return OutdatedRecord::unknown_with_error(None, e.message.clone()),
    };
    let Some(record) = home_registry.forks.get(name) else {
        return OutdatedRecord::bare(Currency::NotTracked);
    };
    if record.repo.is_empty() || record.path.is_empty() || record.base_commit.is_empty() {
        return OutdatedRecord::bare(Currency::NotTracked);
    }
    commit_lookup(
        &record.repo,
        &record.path,
        crate::ops_fork::followed_ref(record.declared_ref.as_deref()),
        &record.base_commit,
    )
    .unwrap_or_else(|message| {
        OutdatedRecord::unknown_with_error(Some(record.base_commit.clone()), message)
    })
}

fn plugin_currency(
    target: &OutdatedTarget,
    plugin_lookup: &impl Fn(&str, &str) -> Result<Option<PublishedRevision>, Arc<CoreError>>,
) -> OutdatedRecord {
    let mut best = None;
    for install in &target.plugins {
        let record =
            plugin_version_currency(install, plugin_lookup(&install.marketplace, &install.name));
        if record.currency == Currency::UpdateAvailable {
            return record;
        }
        // One unresolved install prevents a claim that every matching copy is current.
        if best.is_none() || record.currency == Currency::Unknown {
            best = Some(record);
        }
    }
    best.unwrap_or_else(|| OutdatedRecord::bare(Currency::Unknown))
}

fn plugin_version_currency(
    install: &InstalledPlugin,
    latest: Result<Option<PublishedRevision>, Arc<CoreError>>,
) -> OutdatedRecord {
    let installed_commit = install.version.clone();
    match latest {
        Ok(Some(latest)) => {
            let (installed, verdict) =
                latest.compare(install.version.as_deref(), install.commit.as_deref());
            OutdatedRecord {
                currency: match verdict {
                    PluginUpdateVerdict::Available => Currency::UpdateAvailable,
                    PluginUpdateVerdict::Current => Currency::UpToDate,
                    PluginUpdateVerdict::NoClaim => Currency::Unknown,
                },
                installed_commit: installed.map(str::to_owned),
                latest_commit: Some(latest.as_str().to_owned()),
                latest_commit_at: None,
                error: None,
            }
        }
        Ok(None) => OutdatedRecord {
            currency: Currency::Unknown,
            installed_commit,
            latest_commit: None,
            latest_commit_at: None,
            error: None,
        },
        Err(e) => OutdatedRecord::unknown_with_error(installed_commit, e.message.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FixtureBuilder;
    use std::sync::Mutex;

    fn fixture_plugin(marketplace: &str, name: &str, version: &str) -> InstalledPlugin {
        InstalledPlugin {
            marketplace: marketplace.to_owned(),
            name: name.to_owned(),
            version: Some(version.to_owned()),
            commit: None,
            scope: "user".to_owned(),
            project_path: None,
        }
    }

    /// Scripted `SourceTreeLookup`: one answer per repo, and a call counter
    /// so tests can assert "one call per repo" directly.
    #[derive(Default)]
    struct FakeTreeLookup {
        answers: HashMap<String, HashMap<String, String>>,
        calls: Mutex<Vec<String>>,
    }

    impl SourceTreeLookup for FakeTreeLookup {
        fn tree_shas_at_head(&self, repo: &str) -> Result<HashMap<String, String>, CoreError> {
            self.calls.lock().unwrap().push(repo.to_string());
            Ok(self.answers.get(repo).cloned().unwrap_or_default())
        }
    }

    struct NoCommits;
    impl CommitLookup for NoCommits {
        fn latest_commit(
            &self,
            _repo: &str,
            _path: &str,
            _at: Option<&str>,
        ) -> Result<Option<CommitInfo>, CoreError> {
            Ok(None)
        }
    }

    struct NoPlugins;
    impl PluginManifestLookup for NoPlugins {
        fn marketplace_version(
            &self,
            _marketplace: &str,
            _plugin: &str,
        ) -> Result<Option<String>, CoreError> {
            Ok(None)
        }
    }

    #[test]
    fn outdated_runs_distinct_lookups_concurrently_instead_of_one_gh_call_at_a_time() {
        struct ConcurrentPlugins {
            entered: Mutex<usize>,
            ready: std::sync::Condvar,
        }
        impl PluginManifestLookup for ConcurrentPlugins {
            fn marketplace_version(
                &self,
                _marketplace: &str,
                _plugin: &str,
            ) -> Result<Option<String>, CoreError> {
                let mut entered = self.entered.lock().unwrap();
                *entered += 1;
                self.ready.notify_all();
                let (entered, _) = self
                    .ready
                    .wait_timeout_while(entered, std::time::Duration::from_secs(10), |count| {
                        *count < 2
                    })
                    .unwrap();
                assert!(
                    *entered >= 2,
                    "outdated must have at least two distinct lookups in flight"
                );
                Ok(Some("new".into()))
            }
        }
        let fs = FixtureBuilder::new().dir("/home/.agents").build_fs();
        let targets: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|name| OutdatedTarget {
                name: name.into(),
                source_kind: SourceKind::Plugin,
                plugins: vec![fixture_plugin("market", name, "old")],
                project_path: None,
            })
            .collect();
        let lookup = ConcurrentPlugins {
            entered: Mutex::new(0),
            ready: std::sync::Condvar::new(),
        };
        let results = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &NoCommits,
            &lookup,
        );
        assert_eq!(results.len(), 2);
        assert!(results
            .values()
            .all(|record| record.currency == Currency::UpdateAvailable));
    }

    /// Flow: `agents.toml` has `name = "*"` with `ref = "main"`, and
    /// `agents.lock` records main's HEAD, as `dotagents install` writes it.
    /// Expectation: a newer change to the skill on main shows as an update,
    /// whatever the default branch holds; after the install records a newer
    /// HEAD that already contains that change, no update shows.
    #[test]
    fn a_wildcard_that_follows_a_branch_shows_its_update_and_none_after_install() {
        struct Branch;
        impl CommitLookup for Branch {
            fn latest_commit(
                &self,
                repo: &str,
                path: &str,
                at: Option<&str>,
            ) -> Result<Option<CommitInfo>, CoreError> {
                assert_eq!((repo, path), ("o/r", "skills/alpha"));
                // The newest commit that touched skills/alpha, read from `at`.
                let sha = match at {
                    None => "default-branch-change",
                    Some("main") => "alpha-change-2",
                    Some(other) => panic!("unexpected ref {other}"),
                };
                Ok(Some(CommitInfo {
                    sha: sha.into(),
                    committed_at: Some("2026-02-01T00:00:00Z".into()),
                }))
            }
            fn contains(
                &self,
                _repo: &str,
                commit: &str,
                ancestor: &str,
            ) -> Result<bool, CoreError> {
                // main: alpha-change-1, head-1, alpha-change-2, head-2.
                Ok(match commit {
                    "head-1" => ancestor == "alpha-change-1",
                    "head-2" => true,
                    other => panic!("unexpected pin {other}"),
                })
            }
        }
        let check = |head: &str| {
            let fs = FixtureBuilder::new()
                .dir("/home/.agents")
                .file(
                    "/home/.agents/agents.toml",
                    b"[[skills]]\nname = \"*\"\nsource = \"o/r\"\nref = \"main\"\npath = \"skills\"\n",
                )
                .file(
                    "/home/.agents/agents.lock",
                    format!(
                        "[skills.alpha]\nsource = \"o/r\"\nresolved_path = \"skills/alpha\"\nresolved_commit = \"{head}\"\n"
                    )
                    .as_bytes(),
                )
                .build_fs();
            let target = OutdatedTarget {
                name: "alpha".into(),
                source_kind: SourceKind::Dotagents,
                plugins: Vec::new(),
                project_path: None,
            };
            outdated(
                &fs,
                Path::new("/home"),
                &[target],
                &FakeTreeLookup::default(),
                &Branch,
                &NoPlugins,
            )
            .remove("alpha")
            .unwrap()
        };

        let before = check("head-1");
        assert_eq!(before.currency, Currency::UpdateAvailable, "{before:?}");
        assert_eq!(before.latest_commit.as_deref(), Some("alpha-change-2"));

        let after = check("head-2");
        assert_eq!(after.currency, Currency::UpToDate, "{after:?}");
        assert_eq!(after.latest_commit, after.installed_commit);
        // The date belongs to alpha-change-2, not to the installed commit.
        assert_eq!(after.latest_commit_at, None);
    }

    #[test]
    fn outdated_reuses_identical_commit_and_plugin_lookups_instead_of_repeating_calls() {
        #[derive(Default)]
        struct CountedLookups {
            commits: Mutex<usize>,
            plugins: Mutex<usize>,
        }
        impl CommitLookup for CountedLookups {
            fn latest_commit(
                &self,
                _repo: &str,
                _path: &str,
                _at: Option<&str>,
            ) -> Result<Option<CommitInfo>, CoreError> {
                *self.commits.lock().unwrap() += 1;
                Ok(Some(CommitInfo {
                    sha: "new".into(),
                    committed_at: None,
                }))
            }
        }
        impl PluginManifestLookup for CountedLookups {
            fn marketplace_version(
                &self,
                _marketplace: &str,
                _plugin: &str,
            ) -> Result<Option<String>, CoreError> {
                *self.plugins.lock().unwrap() += 1;
                Ok(Some("new".into()))
            }
        }
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/agents.lock",
                br#"
[skills.first]
source = "owner/repo"
resolved_path = "skills/shared"
resolved_commit = "old"
[skills.second]
source = "owner/repo"
resolved_path = "skills/shared"
resolved_commit = "new"
"#,
            )
            .build_fs();
        let mut targets: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|name| OutdatedTarget {
                name: name.into(),
                source_kind: SourceKind::Dotagents,
                plugins: Vec::new(),
                project_path: None,
            })
            .collect();
        targets.extend(
            [("plugin-old", "old"), ("plugin-new", "new")]
                .into_iter()
                .map(|(name, version)| OutdatedTarget {
                    name: name.into(),
                    source_kind: SourceKind::Plugin,
                    plugins: vec![fixture_plugin("market", "shared", version)],
                    project_path: None,
                }),
        );
        // A plugin copy in another scope has the same verdict as the dotagents
        // install. Even when it is scanned first, the response keeps the ledger pin.
        targets.insert(
            0,
            OutdatedTarget {
                name: "first".into(),
                source_kind: SourceKind::Plugin,
                plugins: vec![fixture_plugin("market", "shared", "plugin-pin")],
                project_path: None,
            },
        );
        let lookup = CountedLookups::default();
        let results = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &lookup,
            &lookup,
        );
        assert_eq!(*lookup.commits.lock().unwrap(), 1);
        assert_eq!(*lookup.plugins.lock().unwrap(), 1);
        assert_eq!(results["first"].currency, Currency::UpdateAvailable);
        assert_eq!(results["first"].installed_commit.as_deref(), Some("old"));
        assert_eq!(results["second"].currency, Currency::UpToDate);
        assert_eq!(results["plugin-old"].currency, Currency::UpdateAvailable);
        assert_eq!(results["plugin-new"].currency, Currency::UpToDate);
    }

    /// Flow: three skills of one repo are checked for updates, and GitHub's
    /// answer for the group leaves one path out.
    /// Expectation: one request for the group and one for the path it left
    /// out, and each skill gets the verdict of its own path.
    #[test]
    fn skills_of_one_repo_share_one_commit_request_and_a_left_out_path_is_asked_alone() {
        #[derive(Default)]
        struct Batched {
            batches: Mutex<Vec<Vec<String>>>,
            singles: Mutex<Vec<String>>,
        }
        impl CommitLookup for Batched {
            fn latest_commit(
                &self,
                _repo: &str,
                path: &str,
                _at: Option<&str>,
            ) -> Result<Option<CommitInfo>, CoreError> {
                self.singles.lock().unwrap().push(path.to_owned());
                Ok(Some(CommitInfo {
                    sha: format!("new-{path}"),
                    committed_at: None,
                }))
            }
            fn latest_commits(
                &self,
                repo: &str,
                paths: &[String],
                at: Option<&str>,
            ) -> HashMap<String, CommitInfo> {
                assert_eq!((repo, at), ("o/r", None));
                self.batches.lock().unwrap().push(paths.to_vec());
                [("s/a", "pin"), ("s/b", "new-b")]
                    .into_iter()
                    .map(|(path, sha)| {
                        let committed_at = Some("2026-02-01T00:00:00Z".to_owned());
                        (
                            path.to_owned(),
                            CommitInfo {
                                sha: sha.into(),
                                committed_at,
                            },
                        )
                    })
                    .collect()
            }
        }
        let lock: String = ["a", "b", "c"]
            .map(|name| {
                format!("[skills.{name}]\nsource = \"o/r\"\nresolved_path = \"s/{name}\"\nresolved_commit = \"pin\"\n")
            })
            .concat();
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file("/home/.agents/agents.lock", lock.as_bytes())
            .build_fs();
        let targets = ["a", "b", "c"].map(|name| OutdatedTarget {
            name: name.into(),
            source_kind: SourceKind::Dotagents,
            plugins: Vec::new(),
            project_path: None,
        });
        let lookup = Batched::default();
        let results = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &lookup,
            &NoPlugins,
        );
        assert_eq!(*lookup.batches.lock().unwrap(), [["s/a", "s/b", "s/c"]]);
        assert_eq!(*lookup.singles.lock().unwrap(), ["s/c"]);
        assert_eq!(results["a"].currency, Currency::UpToDate);
        assert_eq!(results["b"].currency, Currency::UpdateAvailable);
        assert_eq!(results["b"].latest_commit.as_deref(), Some("new-b"));
        assert_eq!(results["c"].latest_commit.as_deref(), Some("new-s/c"));
    }

    fn write_skill_lock(fs_builder: FixtureBuilder, name: &str, hash: &str) -> FixtureBuilder {
        let json = serde_json::json!({
            "version": 3,
            "skills": {
                name: {
                    "source": "obra/write-tests",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/obra/write-tests",
                    "skillPath": format!("skills/{name}/SKILL.md"),
                    "skillFolderHash": hash,
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                }
            }
        });
        fs_builder.file(
            "/home/.agents/.skill-lock.json",
            &serde_json::to_string(&json).unwrap().into_bytes(),
        )
    }

    /// Flow: a skills.sh skill whose lock `skillFolderHash` differs from the
    /// source tree's SHA for its path.
    /// Expectation: `Currency::UpdateAvailable`.
    /// A failure here means the hash comparison was dropped in favor of
    /// always trusting the lock file, or names the wrong skill's row.
    #[test]
    fn skills_sh_stale_hash_shows_update_available_or_names_the_missing_row() {
        let fs = write_skill_lock(
            FixtureBuilder::new().dir("/home/.agents"),
            "write-tests",
            "old-hash",
        )
        .build_fs();
        let mut answers = HashMap::new();
        answers.insert(
            "obra/write-tests".to_string(),
            HashMap::from([("skills/write-tests".to_string(), "new-hash".to_string())]),
        );
        let tree_lookup = FakeTreeLookup {
            answers,
            calls: Mutex::new(Vec::new()),
        };
        let targets = vec![OutdatedTarget {
            name: "write-tests".to_string(),
            source_kind: SourceKind::SkillsSh,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &tree_lookup,
            &NoCommits,
            &NoPlugins,
        );
        assert_eq!(result["write-tests"].currency, Currency::UpdateAvailable);
        assert_eq!(
            result["write-tests"].installed_commit.as_deref(),
            Some("old-hash")
        );
        assert_eq!(
            result["write-tests"].latest_commit.as_deref(),
            Some("new-hash")
        );
    }

    /// Flow: a skills.sh skill whose lock hash matches the source tree's SHA.
    /// Expectation: `Currency::UpToDate`, not `UpdateAvailable`.
    /// A failure here means the comparison always reports a mismatch (a
    /// false positive on every check), or names the mismatch it found.
    #[test]
    fn skills_sh_current_hash_shows_nothing_or_names_the_false_positive() {
        let fs = write_skill_lock(
            FixtureBuilder::new().dir("/home/.agents"),
            "write-tests",
            "same-hash",
        )
        .build_fs();
        let mut answers = HashMap::new();
        answers.insert(
            "obra/write-tests".to_string(),
            HashMap::from([("skills/write-tests".to_string(), "same-hash".to_string())]),
        );
        let tree_lookup = FakeTreeLookup {
            answers,
            calls: Mutex::new(Vec::new()),
        };
        let targets = vec![OutdatedTarget {
            name: "write-tests".to_string(),
            source_kind: SourceKind::SkillsSh,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &tree_lookup,
            &NoCommits,
            &NoPlugins,
        );
        assert_eq!(result["write-tests"].currency, Currency::UpToDate);
    }

    /// Flow: a project-scope skills.sh skill absent from the *global*
    /// `.skill-lock.json` (it has no row there - the CLI wrote its
    /// provenance to `<project>/skills-lock.json` instead) but present in
    /// that project lock.
    /// Expectation: `Currency::Unknown` with a non-`None` `error` naming
    /// `<project>/skills-lock.json` - not a bare `Unknown` with `error:
    /// None`, which reads identically to "no lock entry anywhere" and hides
    /// that this skill's currency is real but unchecked.
    #[test]
    fn project_scope_skills_sh_skill_names_the_project_lock_instead_of_a_bare_unknown() {
        let project_lock = serde_json::json!({
            "version": 1,
            "skills": {
                "write-tests": {
                    "source": "obra/write-tests",
                    "sourceType": "github",
                    "computedHash": "some-hash",
                }
            }
        });
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .dir("/proj")
            .file(
                "/proj/skills-lock.json",
                &serde_json::to_string(&project_lock).unwrap().into_bytes(),
            )
            .build_fs();
        let targets = vec![OutdatedTarget {
            name: "write-tests".to_string(),
            source_kind: SourceKind::SkillsSh,
            plugins: Vec::new(),
            project_path: Some(PathBuf::from("/proj")),
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &NoCommits,
            &NoPlugins,
        );
        let record = &result["write-tests"];
        assert_eq!(record.currency, Currency::Unknown);
        let error = record
            .error
            .as_deref()
            .expect("must name the project lock, not a bare Unknown");
        assert!(
            error.contains("/proj/skills-lock.json"),
            "error must name the project lock file: {error}"
        );
    }

    /// Flow: a manual skill, with no owner record in any ledger.
    /// Expectation: `Currency::NotTracked`, never `UpToDate`.
    /// A failure here means a manual skill fell through to a default that
    /// reads as "current" or "outdated" instead of "not tracked".
    #[test]
    fn manual_skill_shows_not_tracked_and_never_up_to_date() {
        let fs = FixtureBuilder::new().dir("/home/.agents").build_fs();
        let targets = vec![OutdatedTarget {
            name: "hand-placed".to_string(),
            source_kind: SourceKind::Manual,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &NoCommits,
            &NoPlugins,
        );
        assert_eq!(result["hand-placed"].currency, Currency::NotTracked);
        assert_ne!(result["hand-placed"].currency, Currency::UpToDate);
    }

    /// Flow: three skills.sh skills installed from the same source repo.
    /// Expectation: exactly one `tree_shas_at_head` call for that repo.
    /// A failure here means the batching cache was dropped and the check
    /// went back to one network call per skill.
    #[test]
    fn the_check_makes_exactly_one_network_call_per_source_repo_not_per_skill() {
        let mut fs_builder = FixtureBuilder::new().dir("/home/.agents");
        let mut skills = serde_json::Map::new();
        for name in ["a", "b", "c"] {
            skills.insert(
                name.to_string(),
                serde_json::json!({
                    "source": "obra/write-tests",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/obra/write-tests",
                    "skillPath": format!("skills/{name}/SKILL.md"),
                    "skillFolderHash": "hash",
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                }),
            );
        }
        let json = serde_json::json!({ "version": 3, "skills": skills });
        fs_builder = fs_builder.file(
            "/home/.agents/.skill-lock.json",
            &serde_json::to_string(&json).unwrap().into_bytes(),
        );
        let fs = fs_builder.build_fs();

        let tree_lookup = FakeTreeLookup::default();
        let targets: Vec<OutdatedTarget> = ["a", "b", "c"]
            .iter()
            .map(|name| OutdatedTarget {
                name: (*name).to_string(),
                source_kind: SourceKind::SkillsSh,
                plugins: Vec::new(),
                project_path: None,
            })
            .collect();
        outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &tree_lookup,
            &NoCommits,
            &NoPlugins,
        );
        assert_eq!(*tree_lookup.calls.lock().unwrap(), vec!["obra/write-tests"]);
    }

    /// Flow: two skills.sh skills whose lock entries name the same GitHub
    /// repo with different spellings (`owner/repo` and
    /// `https://github.com/Owner/Repo.git`, via `git:` sources).
    /// Expectation: exactly one `tree_shas_at_head` call, for the normalized
    /// key.
    /// A failure here means the two spellings landed in different
    /// `tree_cache` entries and the check cost a second network call, or
    /// names the extra repo key it called.
    #[test]
    fn two_spellings_of_one_repo_cost_one_tree_call_or_names_the_second_call() {
        let json = serde_json::json!({
            "version": 3,
            "skills": {
                "a": {
                    "source": "obra/write-tests",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/obra/write-tests",
                    "skillPath": "skills/a/SKILL.md",
                    "skillFolderHash": "hash",
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                },
                "b": {
                    "source": "git:https://github.com/Obra/Write-Tests.git",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/Obra/Write-Tests",
                    "skillPath": "skills/b/SKILL.md",
                    "skillFolderHash": "hash",
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                }
            }
        });
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/.skill-lock.json",
                &serde_json::to_string(&json).unwrap().into_bytes(),
            )
            .build_fs();

        let tree_lookup = FakeTreeLookup::default();
        let targets = vec![
            OutdatedTarget {
                name: "a".to_string(),
                source_kind: SourceKind::SkillsSh,
                plugins: Vec::new(),
                project_path: None,
            },
            OutdatedTarget {
                name: "b".to_string(),
                source_kind: SourceKind::SkillsSh,
                plugins: Vec::new(),
                project_path: None,
            },
        ];
        outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &tree_lookup,
            &NoCommits,
            &NoPlugins,
        );
        assert_eq!(*tree_lookup.calls.lock().unwrap(), vec!["obra/write-tests"]);
    }

    /// Flow: a plugin skill whose locally known cache version differs from
    /// the marketplace manifest's version.
    /// Expectation: `Currency::UpdateAvailable`.
    /// A failure here means the plugin arm was never wired up (plugin skills
    /// stayed uncheckable, matching today's gap) or compared the wrong pair
    /// of versions.
    #[test]
    fn plugin_skill_compares_cache_version_to_marketplace_or_names_the_missing_comparison() {
        struct FakePluginLookup;
        impl PluginManifestLookup for FakePluginLookup {
            fn marketplace_version(
                &self,
                marketplace: &str,
                plugin: &str,
            ) -> Result<Option<String>, CoreError> {
                assert_eq!(marketplace, "anthropic-plugins");
                assert_eq!(plugin, "openai-templates");
                Ok(Some("2.0.0".to_string()))
            }
        }

        let fs = FixtureBuilder::new().dir("/home/.agents").build_fs();
        let targets = vec![OutdatedTarget {
            name: "openai-templates".to_string(),
            source_kind: SourceKind::Plugin,
            plugins: vec![fixture_plugin(
                "anthropic-plugins",
                "openai-templates",
                "1.0.0",
            )],
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &NoCommits,
            &FakePluginLookup,
        );
        assert_eq!(
            result["openai-templates"].currency,
            Currency::UpdateAvailable
        );
    }

    /// Flow: a lock file that fails to parse (the crash/failure case this
    /// unit names).
    /// Expectation: every skills.sh target resolves to `Currency::Unknown`,
    /// and the call does not panic or mark the skill `UpdateAvailable`.
    /// A failure here means a malformed lock file crashes the check, or a
    /// parse error is silently treated as "no entry, so nothing installed
    /// is outdated" - both wrong, since the real state is unknown, not
    /// current.
    #[test]
    fn malformed_lock_file_yields_unknown_for_skills_sh_or_names_the_crash() {
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file("/home/.agents/.skill-lock.json", b"not json")
            .build_fs();
        let targets = vec![OutdatedTarget {
            name: "write-tests".to_string(),
            source_kind: SourceKind::SkillsSh,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &NoCommits,
            &NoPlugins,
        );
        assert_eq!(result["write-tests"].currency, Currency::Unknown);
    }

    /// Flow: a dotagents skill whose `CommitLookup` returns a newer commit
    /// and a committer date.
    /// Expectation: the record carries both the installed and the latest
    /// SHA, plus the latest commit's date.
    /// A failure here means the record dropped the SHA/date pair the desktop
    /// used to compute from its own `CommitLookup`, forcing a caller back to
    /// a second network round trip just to show "as of <date>".
    #[test]
    fn dotagents_newer_commit_carries_installed_and_latest_sha_and_date() {
        struct DatedCommit;
        impl CommitLookup for DatedCommit {
            fn latest_commit(
                &self,
                _repo: &str,
                _path: &str,
                _at: Option<&str>,
            ) -> Result<Option<CommitInfo>, CoreError> {
                Ok(Some(CommitInfo {
                    sha: "new-sha".to_string(),
                    committed_at: Some("2026-02-01T00:00:00Z".to_string()),
                }))
            }
        }

        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/agents.lock",
                br#"
[skills.find-bugs]
source = "getsentry/find-bugs"
resolved_path = "skills/find-bugs"
resolved_commit = "old-sha"
"#,
            )
            .build_fs();
        let targets = vec![OutdatedTarget {
            name: "find-bugs".to_string(),
            source_kind: SourceKind::Dotagents,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &DatedCommit,
            &NoPlugins,
        );
        let record = &result["find-bugs"];
        assert_eq!(record.currency, Currency::UpdateAvailable);
        assert_eq!(record.installed_commit.as_deref(), Some("old-sha"));
        assert_eq!(record.latest_commit.as_deref(), Some("new-sha"));
        assert_eq!(
            record.latest_commit_at.as_deref(),
            Some("2026-02-01T00:00:00Z")
        );
    }

    /// Flow: a skills.sh skill whose lock hash matches the source tree's SHA.
    /// Expectation: the record's `installed_commit` and `latest_commit` both
    /// carry the shared hash, with no `latest_commit_at` - a tree SHA has no
    /// date of its own.
    /// A failure here means the record dropped the skills.sh hash/tree-SHA
    /// pair, or invented a date a tree lookup never returned.
    #[test]
    fn skills_sh_record_carries_hash_and_tree_sha_with_no_date() {
        let fs = write_skill_lock(
            FixtureBuilder::new().dir("/home/.agents"),
            "write-tests",
            "same-hash",
        )
        .build_fs();
        let mut answers = HashMap::new();
        answers.insert(
            "obra/write-tests".to_string(),
            HashMap::from([("skills/write-tests".to_string(), "same-hash".to_string())]),
        );
        let tree_lookup = FakeTreeLookup {
            answers,
            calls: Mutex::new(Vec::new()),
        };
        let targets = vec![OutdatedTarget {
            name: "write-tests".to_string(),
            source_kind: SourceKind::SkillsSh,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &tree_lookup,
            &NoCommits,
            &NoPlugins,
        );
        let record = &result["write-tests"];
        assert_eq!(record.installed_commit.as_deref(), Some("same-hash"));
        assert_eq!(record.latest_commit.as_deref(), Some("same-hash"));
        assert_eq!(record.latest_commit_at, None);
    }

    /// Flow: a dotagents `CommitLookup` fails outright (network error).
    /// Expectation: `Currency::Unknown`, and the record's `error` names the
    /// failure - not silently dropped.
    /// A failure here means a lookup error was swallowed into a bare
    /// `Unknown` with no message, leaving the caller unable to show why the
    /// check could not confirm currency.
    #[test]
    fn a_lookup_error_gives_unknown_with_the_message_or_names_the_swallowed_error() {
        struct FailingCommits;
        impl CommitLookup for FailingCommits {
            fn latest_commit(
                &self,
                _repo: &str,
                _path: &str,
                _at: Option<&str>,
            ) -> Result<Option<CommitInfo>, CoreError> {
                Err(CoreError::new(
                    crate::error::ErrorCode::Unsupported,
                    "network unreachable",
                ))
            }
        }

        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/agents.lock",
                br#"
[skills.find-bugs]
source = "getsentry/find-bugs"
resolved_path = "skills/find-bugs"
resolved_commit = "old-sha"
"#,
            )
            .build_fs();
        let targets = vec![OutdatedTarget {
            name: "find-bugs".to_string(),
            source_kind: SourceKind::Dotagents,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &FailingCommits,
            &NoPlugins,
        );
        let record = &result["find-bugs"];
        assert_eq!(record.currency, Currency::Unknown);
        assert_eq!(record.error.as_deref(), Some("network unreachable"));
    }

    /// Flow: a forked skill, already classified `SourceKind::Fork` (ported
    /// from the desktop's
    /// `forked_skill_is_a_candidate_pinned_to_its_base_commit_and_wins_over_the_ledger`,
    /// minus its dotagents ledger fixture - that fixture's precedence claim
    /// belongs to `ops::outdated_target`'s own test, since this function
    /// never reads the ledger for a target already classified `Fork`).
    /// Expectation: the record is pinned to the registry's `base_commit`.
    /// A failure here means `SourceKind::Fork` fell back to `NotTracked`
    /// (the arm this test's edit replaced) or read something other than the
    /// registry's `base_commit`.
    #[test]
    fn forked_skill_is_pinned_to_its_base_commit() {
        struct DatedCommit;
        impl CommitLookup for DatedCommit {
            fn latest_commit(
                &self,
                _repo: &str,
                _path: &str,
                at: Option<&str>,
            ) -> Result<Option<CommitInfo>, CoreError> {
                assert_eq!(
                    at, None,
                    "a commit pin never moves, so ask the default branch"
                );
                Ok(Some(CommitInfo {
                    sha: "new-sha".to_string(),
                    committed_at: Some("2026-02-01T00:00:00Z".to_string()),
                }))
            }
        }

        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/skill-studio.json",
                br#"{
                    "forks": {
                        "find-bugs": {
                            "deployment_id": "",
                            "skill_dir": "",
                            "repo": "getsentry/find-bugs",
                            "path": "skills/find-bugs",
                            "declared_ref": "6efae364201abc9d9f07443e9caa461f42e51090",
                            "base_commit": "base-sha"
                        }
                    }
                }"#,
            )
            .build_fs();
        let targets = vec![OutdatedTarget {
            name: "find-bugs".to_string(),
            source_kind: SourceKind::Fork,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &DatedCommit,
            &NoPlugins,
        );
        let record = &result["find-bugs"];
        assert_eq!(record.currency, Currency::UpdateAvailable);
        assert_eq!(record.installed_commit.as_deref(), Some("base-sha"));
        assert_eq!(record.latest_commit.as_deref(), Some("new-sha"));
    }

    /// Flow: a skill classified `SourceKind::Fork` with no matching row in
    /// `skill-studio.json`'s `forks` bucket at all (e.g. the registry write
    /// raced with the scan that classified it).
    /// Expectation: `Currency::NotTracked`, the same as a fork with no
    /// upstream recorded - nothing to compare, so no error either.
    /// A failure here means a missing row was read as `Unknown` (as if the
    /// registry itself failed to read) instead of "nothing to check".
    #[test]
    fn fork_without_a_registry_row_is_not_tracked() {
        let fs = FixtureBuilder::new().dir("/home/.agents").build_fs();
        let targets = vec![OutdatedTarget {
            name: "find-bugs".to_string(),
            source_kind: SourceKind::Fork,
            plugins: Vec::new(),
            project_path: None,
        }];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &NoCommits,
            &NoPlugins,
        );
        let record = &result["find-bugs"];
        assert_eq!(record.currency, Currency::NotTracked);
        assert_eq!(record.error, None);
    }

    /// Flow: a dotagents skill and a forked skill both have a
    /// `CommitLookup` that succeeds but reports no commits for the path
    /// (`Ok(None)` - a real path with no history yet, not a failure).
    /// Expectation: both resolve to `Currency::Unknown` with a non-`None`
    /// `error` naming the repo/path that had no commits, not a silent
    /// `Unknown` a caller can't explain.
    /// A failure here means `Ok(None)` was read as "nothing to report"
    /// instead of "the check could not confirm currency", so the UI would
    /// show `Unknown` with no way to tell it apart from a fresh, unchecked
    /// row.
    #[test]
    fn a_commit_lookup_with_no_commits_gives_unknown_with_an_error_naming_the_path() {
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/agents.lock",
                br#"
[skills.find-bugs]
source = "getsentry/find-bugs"
resolved_path = "skills/find-bugs"
resolved_commit = "old-sha"
"#,
            )
            .file(
                "/home/.agents/skill-studio.json",
                br#"{
                    "forks": {
                        "forked-skill": {
                            "deployment_id": "",
                            "skill_dir": "",
                            "repo": "getsentry/forked-skill",
                            "path": "skills/forked-skill",
                            "base_commit": "base-sha"
                        }
                    }
                }"#,
            )
            .build_fs();
        let targets = vec![
            OutdatedTarget {
                name: "find-bugs".to_string(),
                source_kind: SourceKind::Dotagents,
                plugins: Vec::new(),
                project_path: None,
            },
            OutdatedTarget {
                name: "forked-skill".to_string(),
                source_kind: SourceKind::Fork,
                plugins: Vec::new(),
                project_path: None,
            },
        ];
        let result = outdated(
            &fs,
            Path::new("/home"),
            &targets,
            &FakeTreeLookup::default(),
            &NoCommits,
            &NoPlugins,
        );

        let dotagents_record = &result["find-bugs"];
        assert_eq!(dotagents_record.currency, Currency::Unknown);
        assert!(dotagents_record.error.is_some());

        let fork_record = &result["forked-skill"];
        assert_eq!(fork_record.currency, Currency::Unknown);
        assert!(fork_record.error.is_some());
    }
}
