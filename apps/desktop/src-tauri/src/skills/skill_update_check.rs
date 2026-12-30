// ============================================================================
// Skills Module - skill_update_check
// One searchable concept: Home's update check. The core's
// `ops::outdated_by_owner` decides each installed copy's currency, the same
// rule the CLI and MCP `outdated` use. This module runs it on a 6 h timer and
// from Home's Check for updates, and saves the results per lifecycle owner at
// `<app data>/skill-studio/update-check.json` so `skill_refresh::build_snapshot`
// can read them without shelling out on every rebuild. It also keeps the
// note that a fork's original repository has newer commits. Read-only GitHub
// access via the user's own `gh` login; the app stores no tokens.
//
// ============================================================================

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use skill_studio_core::dto::ScanRequest;
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::identity::{OwnerId, SourceKind};
use skill_studio_core::ops::OwnerCurrency;
use skill_studio_core::ports::OpContext;
use tauri::{AppHandle, Emitter, Manager};

use super::skill_dto::InstallScope;
use super::skill_ownership::{load_ownership_ledgers, owner_id_for};
use super::skill_refresh;
use skill_studio_core::dotagents_ledger;

/// How often the background loop re-checks for updates.
pub const UPDATE_CHECK_INTERVAL: Duration = Duration::from_hours(6);

/// How long after startup the background loop waits before its first check,
/// so it doesn't compete with the initial skill scan for CPU/network.
const INITIAL_DELAY: Duration = Duration::from_secs(10);

/// How many fork lookups run concurrently.
const LOOKUP_POOL_SIZE: usize = 4;

/// One skill's update-check result, persisted in `UpdateCheckStore`.
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct SkillUpdateState {
    pub installed_commit: Option<String>,
    pub latest_commit: Option<String>,
    pub latest_commit_at: Option<String>,
    pub checked_at: String,
    pub error: Option<String>,
}

/// Result of `gh api ... commits`, or why it couldn't be run.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
#[serde(tag = "kind", content = "message", rename_all = "kebab-case")]
pub enum GhStatus {
    #[default]
    Ok,
    Missing,
    NotLoggedIn,
    Failed(String),
}

/// Everything one update check produced, persisted as-is at
/// `update_check_path`.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UpdateCheckStore {
    #[serde(default = "update_store_version")]
    pub version: u32,
    pub checked_at: Option<String>,
    pub gh_status: GhStatus,
    #[serde(default)]
    pub owners: BTreeMap<String, SkillUpdateState>,
    /// Source repos that are forks whose original has newer commits, keyed by
    /// the fork's `owner/repo`. Informational only; never counted as an update.
    #[serde(default)]
    pub upstream_ahead: BTreeMap<String, UpstreamAhead>,
    /// Checks saved before owners were recorded. A partial write keeps the
    /// entries it did not replace so other pending updates survive a reload.
    #[serde(default, rename = "skills", skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) legacy_skills: BTreeMap<String, SkillUpdateState>,
}

impl Default for UpdateCheckStore {
    fn default() -> Self {
        Self {
            version: update_store_version(),
            checked_at: None,
            gh_status: GhStatus::Ok,
            owners: BTreeMap::new(),
            upstream_ahead: BTreeMap::new(),
            legacy_skills: BTreeMap::new(),
        }
    }
}

/// Version 3: a dotagents copy is compared on its wildcard's `ref`, and a
/// pin that already contains the newest commit is current. Owner results
/// saved by version 2 used the old rule and are dropped on read.
fn update_store_version() -> u32 {
    skill_studio_host::UPDATE_CHECK_VERSION
}

/// A source repo that is a fork whose original repo has commits the fork
/// does not. Shown as a note in the skill detail header; no file changes.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, JsonSchema)]
pub struct UpstreamAhead {
    /// The fork the skill is installed from, `owner/repo`.
    pub repo: String,
    /// The original repo, `owner/repo`.
    pub upstream_repo: String,
    /// Commits the original has that the fork does not.
    pub behind_by: u32,
    /// GitHub page listing those commits.
    pub compare_url: String,
    /// Lifecycle owner ids of every installed skill from this repo, sorted.
    /// The frontend matches a skill's deployments against these, because a
    /// dotagents-only install has no lock-file `source` to compare.
    #[serde(default)]
    pub owner_ids: Vec<String>,
}

/// The `SkillSnapshot.update_check` shape sent to the frontend: a flattened,
/// string-tagged view of `UpdateCheckStore` plus a ready-to-display count.
#[derive(Debug, Serialize, Deserialize, Clone, JsonSchema)]
pub struct UpdateCheckSummary {
    pub checked_at: Option<String>,
    pub gh_status: String, // "ok" | "missing" | "not-logged-in" | "failed"
    pub message: Option<String>,
    pub updates_available: u32,
    #[serde(default)]
    pub upstream_ahead: Vec<UpstreamAhead>,
}

impl Default for UpdateCheckSummary {
    fn default() -> Self {
        Self {
            checked_at: None,
            gh_status: "ok".to_string(),
            message: None,
            updates_available: 0,
            upstream_ahead: Vec::new(),
        }
    }
}

/// `<app data>/skill-studio/update-check.json`.
pub fn update_check_path(app_data: &Path) -> PathBuf {
    skill_studio_host::desktop_update_check_path(app_data)
}

/// Read the persisted store, or a fresh empty one if it doesn't exist yet or
/// fails to parse. `app_data` is the app data dir, not the store file itself;
/// see `read_update_check_store_at` for a caller that already has the exact
/// file path.
pub fn read_update_check_store(app_data: &Path) -> UpdateCheckStore {
    read_update_check_store_at(&update_check_path(app_data))
}

/// Like `read_update_check_store`, but `path` is the exact store file path,
/// not the app data dir - for callers (like `skill_refresh`) that already
/// resolved `update_check_path` once and shouldn't have it joined again.
pub fn read_update_check_store_at(path: &Path) -> UpdateCheckStore {
    let Ok(content) = std::fs::read_to_string(path) else {
        return UpdateCheckStore::default();
    };
    match serde_json::from_str::<UpdateCheckStore>(&content) {
        Ok(mut store) => {
            if store.version == 2 {
                store.owners.clear();
            }
            store.version = store.version.max(update_store_version());
            store
        }
        Err(e) => {
            eprintln!(
                "skill update check: failed to parse {}: {e}",
                path.display()
            );
            UpdateCheckStore::default()
        }
    }
}

/// Held for every read-modify-write of the store: a check's save, the
/// missing-`gh` save and Update's badge clear. Each reads the store while
/// it holds the lock, so none writes over a change it did not read.
static STORE_EDITS: Mutex<()> = Mutex::new(());

fn lock_store_edits() -> std::sync::MutexGuard<'static, ()> {
    STORE_EDITS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keeps each owner state another writer saved while a check ran: `started`
/// is the store as the check began, before it read any installed revision,
/// so a saved state that differs from it is newer than the check's answer.
/// Update's badge clear is that writer: the check read the revision Update
/// replaced, so its result would bring the cleared badge back.
fn keep_states_saved_during_check(
    owners: &mut BTreeMap<String, SkillUpdateState>,
    started: &UpdateCheckStore,
    saved: &UpdateCheckStore,
) {
    for (id, state) in &saved.owners {
        if started.owners.get(id) != Some(state) {
            owners.insert(id.clone(), state.clone());
        }
    }
}

fn write_store(app_data: &Path, store: &UpdateCheckStore) -> Result<(), String> {
    let path = update_check_path(app_data);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(store)
        .map_err(|e| format!("Failed to serialize update check store: {e}"))?;
    crate::atomic_file::replace(&path, json.as_bytes(), None, crate::atomic_file::Sync::None)
        .map_err(|error| format!("Failed to save {}: {error}", path.display()))
}

/// True when `installed_commit` and `latest_commit` are both known and
/// differ.
pub fn has_update(state: &SkillUpdateState) -> bool {
    match (&state.installed_commit, &state.latest_commit) {
        (Some(installed), Some(latest)) => installed != latest,
        _ => false,
    }
}

/// The legacy skill name `owner_id`'s name-keyed fallback would read from
/// `legacy_skills`, or `None` when the fallback doesn't apply: accepted only
/// for the sole matching Global owner, since Project owners never inherit
/// records the old Global-only checker wrote. Shared by `state_for_owner`
/// and `clear_owner_after_update` (N2, review round 3) so the write side
/// can't rewrite an entry the read side would never have served.
fn legacy_fallback_name(owner_id: &str, current_owner_ids: &[String]) -> Option<String> {
    let parsed = super::skill_ownership::parse_owner_id(owner_id)?;
    if parsed.scope != InstallScope::Global {
        return None;
    }
    let mut found = false;
    for id in current_owner_ids {
        if id == owner_id {
            found = true;
        } else if super::skill_ownership::parse_owner_id(id)
            .is_some_and(|other| other.name == parsed.name)
        {
            return None;
        }
    }
    found.then_some(parsed.name)
}

/// Resolve update state for one exact lifecycle owner. A legacy name-keyed
/// state is accepted only for the sole matching Global owner; Project owners
/// never inherit records written by the old Global-only checker.
pub fn state_for_owner<'a>(
    store: &'a UpdateCheckStore,
    owner_id: &str,
    current_owner_ids: &[String],
) -> Option<&'a SkillUpdateState> {
    if let Some(state) = store.owners.get(owner_id) {
        return Some(state);
    }
    let name = legacy_fallback_name(owner_id, current_owner_ids)?;
    store.legacy_skills.get(&name)
}

/// Flatten `store` into the DTO the frontend reads off `SkillSnapshot`.
pub fn summarize(store: &UpdateCheckStore) -> UpdateCheckSummary {
    let (gh_status, message) = match &store.gh_status {
        GhStatus::Ok => ("ok", None),
        GhStatus::Missing => ("missing", None),
        GhStatus::NotLoggedIn => (
            "not-logged-in",
            Some("gh not logged in — run gh auth login".to_string()),
        ),
        GhStatus::Failed(m) => ("failed", Some(m.clone())),
    };
    let updates_available = store.owners.values().filter(|s| has_update(s)).count() as u32;
    UpdateCheckSummary {
        checked_at: store.checked_at.clone(),
        gh_status: gh_status.to_string(),
        message,
        updates_available,
        upstream_ahead: store.upstream_ahead.values().cloned().collect(),
    }
}

/// A repo's fork facts, as `gh api repos/{repo}` reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoForkInfo {
    pub default_branch: String,
    /// The original repo of the fork's whole network (GitHub's `source`, not
    /// the direct `parent`), so a chain A -> B -> C compares C with A.
    /// `None` when the repo is not a fork (or GitHub names no source).
    pub parent: Option<ForkParent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkParent {
    /// `owner/repo` of the original.
    pub full_name: String,
    pub default_branch: String,
}

/// The two GitHub questions the fork note asks, behind a trait so the logic
/// runs without network in tests.
pub trait ForkLookup: Sync {
    fn repo_info(&self, repo: &str) -> Result<RepoForkInfo, String>;

    /// Commit SHA at the tip of `repo`'s `branch`. Asked of the exact fork repo
    /// so two forks with the same owner and branch name stay distinct.
    fn branch_tip(&self, repo: &str, branch: &str) -> Result<String, String>;

    /// Commits `base_repo`'s `base_branch` has that the commit `head_sha`
    /// does not (`behind_by` in GitHub's compare response).
    fn commits_behind(
        &self,
        base_repo: &str,
        base_branch: &str,
        head_sha: &str,
    ) -> Result<u32, String>;
    fn upstream_ahead(&self, repo: &str) -> Result<Option<UpstreamAhead>, String> {
        upstream_ahead_for_repo(repo, self)
    }
}

/// Parses the `@tsv` line `GhForkLookup::repo_info` asks `gh` for:
/// `fork \t default_branch \t source.full_name \t source.default_branch`,
/// the source columns empty when GitHub names none.
fn parse_repo_fork_info(stdout: &str) -> RepoForkInfo {
    let mut parts = stdout.trim_end_matches('\n').splitn(4, '\t');
    let is_fork = parts.next() == Some("true");
    let default_branch = parts.next().unwrap_or_default().to_string();
    let parent_name = parts.next().unwrap_or_default();
    let parent_branch = parts.next().unwrap_or_default();
    let parent =
        (is_fork && !parent_name.is_empty() && !parent_branch.is_empty()).then(|| ForkParent {
            full_name: parent_name.to_string(),
            default_branch: parent_branch.to_string(),
        });
    RepoForkInfo {
        default_branch,
        parent,
    }
}

/// Deadline shared by one repository's fork lookup calls, so a stalled `gh` cannot hold up the
/// owner update checks that wait for the fork lookups.
const FORK_LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);

/// Error text of a fork lookup that hit `FORK_LOOKUP_TIMEOUT`.
const FORK_LOOKUP_TIMED_OUT_MESSAGE: &str = "GitHub fork lookup timed out";

/// Real `ForkLookup` backed by the `gh` CLI.
struct GhForkLookup {
    gh_bin: PathBuf,
    /// Budget for one repository; a timeout is an ordinary failed lookup.
    timeout: Duration,
    control: Option<super::skill_process::AddOperationControl>,
}

impl GhForkLookup {
    fn run(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let control = self.control.clone().unwrap_or_else(|| {
            super::skill_process::AddOperationControl::new(
                Arc::new(AtomicBool::new(false)),
                self.timeout,
            )
        });
        super::gh_cli::run_gh_controlled(&self.gh_bin, args, &control).map_err(|e| {
            let message = e.message();
            if message == super::skill_process::PROCESS_TIMED_OUT_MESSAGE {
                FORK_LOOKUP_TIMED_OUT_MESSAGE.to_string()
            } else {
                message
            }
        })
    }
}

impl ForkLookup for GhForkLookup {
    fn upstream_ahead(&self, repo: &str) -> Result<Option<UpstreamAhead>, String> {
        let scoped = Self {
            gh_bin: self.gh_bin.clone(),
            timeout: self.timeout,
            control: Some(super::skill_process::AddOperationControl::new(
                Arc::new(AtomicBool::new(false)),
                self.timeout,
            )),
        };
        upstream_ahead_for_repo(repo, &scoped)
    }

    fn repo_info(&self, repo: &str) -> Result<RepoForkInfo, String> {
        let api_path = format!("repos/{repo}");
        let stdout = self.run(&[
            "api",
            &api_path,
            "--jq",
            r#"[.fork, .default_branch, (.source.full_name // ""), (.source.default_branch // "")] | @tsv"#,
        ])?;
        Ok(parse_repo_fork_info(&String::from_utf8_lossy(&stdout)))
    }

    fn branch_tip(&self, repo: &str, branch: &str) -> Result<String, String> {
        // The ref endpoint returns only the SHA (the commits endpoint ships every file patch)
        // and never resolves a same-named tag.
        let api_path = format!("repos/{repo}/git/ref/heads/{branch}");
        let stdout = self.run(&["api", &api_path, "--jq", ".object.sha"])?;
        Ok(String::from_utf8_lossy(&stdout).trim().to_string())
    }

    fn commits_behind(
        &self,
        base_repo: &str,
        base_branch: &str,
        head_sha: &str,
    ) -> Result<u32, String> {
        // `per_page=1` keeps the commit list small; `behind_by` is a total.
        let api_path = format!("repos/{base_repo}/compare/{base_branch}...{head_sha}?per_page=1");
        let stdout = self.run(&["api", &api_path, "--jq", ".behind_by"])?;
        String::from_utf8_lossy(&stdout)
            .trim()
            .parse()
            .map_err(|e| format!("{base_repo}: could not read behind_by: {e}"))
    }
}

/// True for names safe to place in a GitHub API URL path: letters, digits,
/// `.`, `_`, `-`, and (for branches) `/`. Rejects empty names and `..`.
fn is_url_safe_name(name: &str, allow_slash: bool) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && name.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || (allow_slash && c == '/')
        })
}

/// True for a full hex commit id (SHA-1 or SHA-256), safe for a compare URL.
fn is_commit_sha(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.chars().all(|c| c.is_ascii_hexdigit())
}

/// Splits `owner/repo` when both halves are URL-safe.
fn split_safe_repo(repo: &str) -> Option<(&str, &str)> {
    let (owner, name) = repo.split_once('/')?;
    (is_url_safe_name(owner, false) && is_url_safe_name(name, false)).then_some((owner, name))
}

/// One record for `repo` when it is a fork whose original is ahead. `Ok(None)`
/// for a non-fork, an up-to-date fork, or names that are unsafe for a URL.
fn upstream_ahead_for_repo<L: ForkLookup + ?Sized>(
    repo: &str,
    lookup: &L,
) -> Result<Option<UpstreamAhead>, String> {
    if split_safe_repo(repo).is_none() {
        return Ok(None);
    }
    let info = lookup.repo_info(repo)?;
    let Some(parent) = info.parent else {
        return Ok(None);
    };
    let Some((parent_owner, parent_name)) = split_safe_repo(&parent.full_name) else {
        return Ok(None);
    };
    if !is_url_safe_name(&info.default_branch, true)
        || !is_url_safe_name(&parent.default_branch, true)
    {
        return Ok(None);
    }
    let tip = lookup.branch_tip(repo, &info.default_branch)?;
    if !is_commit_sha(&tip) {
        return Err(format!("{repo}: unexpected commit SHA {tip:?}"));
    }
    let behind_by = lookup.commits_behind(&parent.full_name, &parent.default_branch, &tip)?;
    if behind_by == 0 {
        return Ok(None);
    }
    Ok(Some(UpstreamAhead {
        repo: repo.to_string(),
        compare_url: format!(
            "https://github.com/{repo}/compare/{}...{parent_owner}:{parent_name}:{}",
            info.default_branch, parent.default_branch
        ),
        upstream_repo: parent.full_name,
        behind_by,
        owner_ids: Vec::new(),
    }))
}

/// True when a `gh` error says the repo does not exist (deleted, renamed away,
/// or private to this login).
fn is_repo_not_found(message: &str) -> bool {
    message.contains("HTTP 404") || message.contains("Not Found")
}

/// True when a `gh` error says every further call will fail the same way.
fn is_auth_failure(message: &str) -> bool {
    skill_studio_host::is_gh_signed_out(message)
        || message.contains("HTTP 401")
        || message.to_ascii_lowercase().contains("authentication")
}

/// For each distinct source repo among `candidates`, find forks whose original
/// has commits the fork lacks, on a small worker pool. A repo that no longer exists loses its record. Any other failure
/// keeps the record from `previous` (if any), so a rate limit neither hides nor
/// invents a note. After an auth failure or a second timeout the remaining repos are
/// not asked and also keep their previous records. Repos no longer among
/// `candidates` are dropped. Keyed by `normalize_repo_key`.
#[cfg(test)]
fn find_upstream_ahead(
    candidates: &[ForkCandidate],
    lookup: &dyn ForkLookup,
    previous: &BTreeMap<String, UpstreamAhead>,
) -> BTreeMap<String, UpstreamAhead> {
    find_upstream_ahead_with_pool(
        candidates,
        lookup,
        previous,
        LOOKUP_POOL_SIZE,
        &mut Vec::new(),
    )
}

/// `find_upstream_ahead` on `pool_size` workers.
fn find_upstream_ahead_with_pool(
    candidates: &[ForkCandidate],
    lookup: &dyn ForkLookup,
    previous: &BTreeMap<String, UpstreamAhead>,
    pool_size: usize,
    errors: &mut Vec<String>,
) -> BTreeMap<String, UpstreamAhead> {
    // key -> (repo as first seen, owner ids of every skill from it)
    let mut groups: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for candidate in candidates {
        let key = skill_studio_core::skill_update_check::normalize_repo_key(&candidate.repo);
        let group = groups
            .entry(key)
            .or_insert_with(|| (candidate.repo.clone(), Vec::new()));
        group.1.push(candidate.owner_id.clone());
    }
    for (_, owner_ids) in groups.values_mut() {
        owner_ids.sort();
        owner_ids.dedup();
    }

    let queue: Mutex<VecDeque<(&String, &String)>> =
        Mutex::new(groups.iter().map(|(key, (repo, _))| (key, repo)).collect());
    let results: Mutex<BTreeMap<&String, Result<Option<UpstreamAhead>, String>>> =
        Mutex::new(BTreeMap::new());
    let stopped = AtomicBool::new(false);
    // One repo that always times out must not starve the repos after it, so
    // only the second timeout of a run counts as a stalled `gh`.
    let timeouts = AtomicUsize::new(0);

    std::thread::scope(|scope| {
        for _ in 0..pool_size {
            let worker = || loop {
                if stopped.load(Ordering::Relaxed) {
                    break;
                }
                let next = queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pop_front();
                let Some((key, repo)) = next else { break };
                let result = lookup.upstream_ahead(repo);
                if let Err(e) = &result {
                    eprintln!("skill update check: fork lookup for {repo} failed: {e}");
                    // Every further call would fail or stall the same way.
                    if is_auth_failure(e)
                        || (e == FORK_LOOKUP_TIMED_OUT_MESSAGE
                            && timeouts.fetch_add(1, Ordering::Relaxed) >= 1)
                    {
                        stopped.store(true, Ordering::Relaxed);
                    }
                }
                results
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(key, result);
            };
            scope.spawn(skill_studio_host::telemetry::CommandSpan::bind_current(
                worker,
            ));
        }
    });

    let results = results
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    errors.extend(results.iter().filter_map(|(repo, result)| {
        result
            .as_ref()
            .err()
            .map(|error| format!("{repo}: {error}"))
    }));
    let mut found = BTreeMap::new();
    for (key, (_, owner_ids)) in &groups {
        let record = match results.get(key) {
            Some(Ok(record)) => record.clone().map(|mut record| {
                record.owner_ids.clone_from(owner_ids);
                record
            }),
            Some(Err(e)) if is_repo_not_found(e) => None,
            // Failed, or never asked because an auth failure or a timeout
            // stopped the run. Owner ids are name+scope, not repo, so
            // only owners the old record named that still install from this
            // repo keep it.
            _ => previous
                .values()
                .find(|old| {
                    skill_studio_core::skill_update_check::normalize_repo_key(&old.repo) == *key
                })
                .map(|old| UpstreamAhead {
                    owner_ids: old
                        .owner_ids
                        .iter()
                        .filter(|id| owner_ids.contains(id))
                        .cloned()
                        .collect(),
                    ..old.clone()
                }),
        };
        if let Some(record) = record.filter(|record| !record.owner_ids.is_empty()) {
            found.insert(key.clone(), record);
        }
    }
    found
}

/// Keeps each record only for owner ids whose current source repo still
/// equals the record's repo, and drops records left with no owner. Owner ids
/// are name+scope, so a skill reinstalled from another repo keeps its id.
fn prune_upstream_ahead(
    records: &BTreeMap<String, UpstreamAhead>,
    candidates: &[ForkCandidate],
) -> BTreeMap<String, UpstreamAhead> {
    use skill_studio_core::skill_update_check::normalize_repo_key;
    records
        .iter()
        .filter_map(|(key, record)| {
            let record_key = normalize_repo_key(&record.repo);
            let owner_ids: Vec<String> = record
                .owner_ids
                .iter()
                .filter(|id| {
                    candidates
                        .iter()
                        .any(|c| &c.owner_id == *id && normalize_repo_key(&c.repo) == record_key)
                })
                .cloned()
                .collect();
            (!owner_ids.is_empty()).then(|| {
                (
                    key.clone(),
                    UpstreamAhead {
                        owner_ids,
                        ..record.clone()
                    },
                )
            })
        })
        .collect()
}

/// `summarize` with the fork notes filtered against the sources installed now
/// (read from the local lock and ledger files), so a note vanishes as soon as
/// its skill is reinstalled from another repo, without waiting for a check.
pub fn summarize_current(
    store: &UpdateCheckStore,
    home: &Path,
    project_paths: &[PathBuf],
) -> UpdateCheckSummary {
    let mut summary = summarize(store);
    if store.upstream_ahead.is_empty() {
        return summary;
    }
    let sources = build_sources(home, project_paths);
    summary.upstream_ahead = sources
        .pruned_notes(&store.upstream_ahead)
        .into_values()
        .collect();
    summary
}

/// One skill and the repo it installs from, for the fork lookups. A skills.sh
/// skill at the repo root counts too.
#[derive(Clone)]
struct ForkCandidate {
    owner_id: String,
    repo: String,
}

/// Everything `build_sources` read from the local lock and ledger files.
struct Sources {
    /// The fork lookups and the pruning of their notes.
    fork_candidates: Vec<ForkCandidate>,
    /// Owners a readable file names for certain: every fork candidate, plus
    /// every name in a readable dotagents ledger, even one with no GitHub
    /// repo. Rows an unreadable ledger or fork registry might shadow are in
    /// neither.
    resolved_owners: std::collections::BTreeSet<String>,
    /// Owner id prefixes (`owner_id_for` with an empty name) of the roots whose
    /// lock, ledger, or fork registry file exists but could not be read. The
    /// update check cannot see that root's skills, so their saved results and
    /// notes are kept.
    failed_roots: Vec<String>,
    errors: Vec<String>,
}

impl Sources {
    fn in_failed_root(&self, owner_id: &str) -> bool {
        self.failed_roots
            .iter()
            .any(|prefix| owner_id.starts_with(prefix))
    }

    fn is_resolved(&self, owner_id: &str) -> bool {
        self.resolved_owners.contains(owner_id)
    }

    /// Adds back the owners of `previous` notes that live in a root that
    /// failed to read and whose source no readable file names, which `fresh`
    /// cannot know about. An owner with a current repo is handled by the
    /// normal prune and lookup, so a changed source or a lookup that found
    /// nothing behind still removes its note.
    fn keep_failed_root_notes(
        &self,
        mut fresh: BTreeMap<String, UpstreamAhead>,
        previous: &BTreeMap<String, UpstreamAhead>,
    ) -> BTreeMap<String, UpstreamAhead> {
        for old in previous.values() {
            let kept: Vec<String> = old
                .owner_ids
                .iter()
                .filter(|id| self.in_failed_root(id) && !self.is_resolved(id))
                .cloned()
                .collect();
            if kept.is_empty() {
                continue;
            }
            let key = skill_studio_core::skill_update_check::normalize_repo_key(&old.repo);
            match fresh.get_mut(&key) {
                Some(record) => {
                    record.owner_ids.extend(kept);
                    record.owner_ids.sort();
                    record.owner_ids.dedup();
                }
                None => {
                    fresh.insert(
                        key,
                        UpstreamAhead {
                            owner_ids: kept,
                            ..old.clone()
                        },
                    );
                }
            }
        }
        fresh
    }

    /// `previous` pruned against the sources read now, except for roots that
    /// failed to read.
    fn pruned_notes(
        &self,
        previous: &BTreeMap<String, UpstreamAhead>,
    ) -> BTreeMap<String, UpstreamAhead> {
        self.keep_failed_root_notes(
            prune_upstream_ahead(previous, &self.fork_candidates),
            previous,
        )
    }
}

/// Reads which GitHub repo each dotagents and skills.sh skill installs from,
/// for the fork notes. A fork registered by Skill Studio wins over a
/// same-named global ledger row and gets no note.
fn build_sources(home: &Path, project_paths: &[PathBuf]) -> Sources {
    let mut failed_roots: Vec<String> = Vec::new();
    let mut errors = Vec::new();
    let mut registry_failed = false;
    let fork_registry = super::skill_fork_registry::read_fork_registry(home).unwrap_or_else(|e| {
        errors.push(format!("Failed to read update sources: {e}"));
        failed_roots.push("owner:v1/global/".to_string());
        registry_failed = true;
        Default::default()
    });
    let fork_names: std::collections::BTreeSet<String> =
        skill_studio_core::fork_note::forks_with_notes(
            &skill_studio_host::RealFs::new(),
            home,
            &skill_studio_host::global_lock_file_path(home),
            &fork_registry.forks,
        )
        .into_keys()
        .collect();
    let mut candidates: Vec<ForkCandidate> = Vec::new();
    let mut unverified_ids: std::collections::BTreeSet<String> = Default::default();
    let mut ledger_names: std::collections::BTreeSet<String> = Default::default();

    for ledger in load_ownership_ledgers(home, project_paths) {
        if ledger.lock_failed || ledger.ledger_error.is_some() {
            failed_roots.push(owner_id_for(&ledger, ""));
            errors.push(format!(
                "Failed to read update sources under {} (skills lock: {}, ownership ledger: {})",
                ledger.agents_dir.display(),
                ledger.lock_failed,
                ledger.ledger_error.is_some(),
            ));
        }
        let owner_id = |name: &str| owner_id_for(&ledger, name);
        let global_fork = ledger.scope == InstallScope::Global;
        // An unreadable fork registry may shadow any global row, so none of
        // them can resolve an owner or be looked up until it reads again.
        let registry_shadow_unknown = global_fork && registry_failed;
        if registry_shadow_unknown {
            unverified_ids.extend(ledger.dotagents.iter().map(|skill| owner_id(&skill.name)));
        } else {
            ledger_names.extend(ledger.dotagents.iter().map(|skill| owner_id(&skill.name)));
        }
        let mut dotagents_names: std::collections::BTreeSet<String> = ledger
            .dotagents
            .iter()
            .map(|skill| skill.name.clone())
            .collect();
        if global_fork {
            dotagents_names.extend(fork_names.iter().cloned());
        }
        candidates.extend(ledger.dotagents.iter().filter_map(|skill| {
            if global_fork && fork_names.contains(&skill.name) {
                return None;
            }
            skill.github_repo.clone().map(|repo| ForkCandidate {
                owner_id: owner_id(&skill.name),
                repo,
            })
        }));

        for (name, entry) in &ledger.lock.skills {
            if dotagents_names.contains(name) || entry.source_type != "github" {
                continue;
            }
            let Some(repo) = dotagents_ledger::github_repo_from_source(&entry.source) else {
                continue;
            };
            if ledger.ledger_error.is_some() || registry_shadow_unknown {
                unverified_ids.insert(owner_id(name));
            }
            candidates.push(ForkCandidate {
                owner_id: owner_id(name),
                repo,
            });
        }
    }

    let registered_forks: std::collections::BTreeSet<_> = fork_names
        .iter()
        .map(|name| format!("owner:v1/global/{name}"))
        .collect();
    // A row an unreadable ledger or fork registry might shadow is not looked
    // up: a stale row naming another fork would add a second note.
    candidates.retain(|c| {
        !unverified_ids.contains(&c.owner_id) && !registered_forks.contains(&c.owner_id)
    });
    candidates.sort_by(|a, b| a.owner_id.cmp(&b.owner_id));
    let resolved_owners = candidates
        .iter()
        .map(|c| c.owner_id.clone())
        .chain(ledger_names)
        .chain(registered_forks)
        .collect();
    Sources {
        fork_candidates: candidates,
        resolved_owners,
        failed_roots,
        errors,
    }
}

/// The core's per-owner results, or why the check could not run at all.
type OwnerResults = Result<BTreeMap<OwnerId, OwnerCurrency>, String>;

/// One owner's saved state from the core's result. `None` when the core had
/// no installed revision to compare (not tracked, or no pin recorded). When
/// GitHub could not be asked, the newest revision from the last check is kept,
/// but only for the same installed revision: an older answer paired with a
/// newer install could show an update nothing found.
fn owner_state(
    checked: &OwnerCurrency,
    previous: Option<&SkillUpdateState>,
    now: &str,
    signed_out: &mut bool,
) -> Option<SkillUpdateState> {
    let record = &checked.record;
    let installed = record.installed_commit.clone()?;
    let (latest_commit, latest_commit_at, error) = if checked.lookup_failed {
        let (latest, date) = previous
            .filter(|state| state.installed_commit.as_deref() == Some(installed.as_str()))
            .map(|state| (state.latest_commit.clone(), state.latest_commit_at.clone()))
            .unwrap_or_default();
        // A skills.sh tree revision has no date.
        let date = date.filter(|_| checked.source_kind != SourceKind::SkillsSh);
        let error = record.error.clone().filter(|message| {
            let out = skill_studio_host::is_gh_signed_out(message);
            *signed_out |= out;
            !out
        });
        (latest, date, error)
    } else {
        (
            record.latest_commit.clone(),
            record.latest_commit_at.clone(),
            record.error.clone(),
        )
    };
    Some(SkillUpdateState {
        installed_commit: Some(installed),
        latest_commit,
        latest_commit_at,
        checked_at: now.to_string(),
        error,
    })
}

struct UpdateCheckOutcome {
    store: UpdateCheckStore,
    persistence_error: Option<String>,
    fork_errors: Vec<String>,
    source_errors: Vec<String>,
}

/// Saves the core's per-owner results over the saved store. `started` is
/// the store as the check began: an owner state saved since then, such as
/// Update's badge clear, is newer than the check's result and stays. Owners
/// in a root that could not be read keep their saved state. Each result is
/// dated `started_at`, so that a fork pulled during the check is newer.
/// `upstream_ahead` replaces the recorded fork notes when `gh` works;
/// otherwise the previous notes stay.
fn run_update_check_impl(
    home: &Path,
    project_paths: &[PathBuf],
    app_data: &Path,
    started_at: &str,
    started: &UpdateCheckStore,
    checked: OwnerResults,
    upstream_ahead: Option<BTreeMap<String, UpstreamAhead>>,
) -> UpdateCheckOutcome {
    let _edit = lock_store_edits();
    let previous = read_update_check_store(app_data);
    let sources = build_sources(home, project_paths);
    let mut source_errors = sources.errors.clone();
    let checked = checked.map_err(|error| source_errors.push(error)).ok();

    let mut signed_out = false;
    let mut legacy_skills = previous.legacy_skills.clone();
    let mut owners = match &checked {
        Some(checked) => {
            let current_owner_ids: Vec<String> = checked
                .keys()
                .map(|owner| owner.as_str().to_string())
                .collect();
            let mut owners = BTreeMap::new();
            for (owner, result) in checked {
                let id = owner.as_str();
                let legacy_name = legacy_fallback_name(id, &current_owner_ids);
                let previous_state = previous.owners.get(id).or_else(|| {
                    legacy_name
                        .as_ref()
                        .and_then(|name| previous.legacy_skills.get(name))
                });
                if let Some(state) =
                    owner_state(result, previous_state, started_at, &mut signed_out)
                {
                    if let Some(name) = legacy_name {
                        legacy_skills.remove(&name);
                    }
                    owners.insert(id.to_string(), state);
                }
            }
            if source_errors.is_empty() {
                legacy_skills.clear();
            }
            owners
        }
        None => previous.owners.clone(),
    };
    keep_states_saved_during_check(&mut owners, started, &previous);
    for (id, cached) in &previous.owners {
        if sources.in_failed_root(id) {
            owners.entry(id.clone()).or_insert_with(|| cached.clone());
        }
    }

    let gh_status = if signed_out {
        GhStatus::NotLoggedIn
    } else {
        GhStatus::Ok
    };
    let upstream_ahead = match upstream_ahead {
        Some(fresh) if gh_status == GhStatus::Ok => fresh,
        _ => sources.pruned_notes(&previous.upstream_ahead),
    };
    let store = UpdateCheckStore {
        version: update_store_version(),
        checked_at: Some(Utc::now().to_rfc3339()),
        gh_status,
        owners,
        upstream_ahead,
        legacy_skills,
    };
    let persistence_error = write_store(app_data, &store).err();
    UpdateCheckOutcome {
        store,
        persistence_error,
        fork_errors: Vec::new(),
        source_errors,
    }
}

fn update_check_context() -> OpContext {
    OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()))
}

/// The update check over the given lookups instead of GitHub, on a core
/// runtime rooted at `home`: what `run_update_check_now` does, for tests.
#[cfg(test)]
pub(crate) fn run_update_check(
    home: &Path,
    project_paths: &[PathBuf],
    app_data: &Path,
    tree_lookup: &dyn skill_studio_core::skill_update_check::SourceTreeLookup,
    commit_lookup: &dyn skill_studio_core::skill_update_check::CommitLookup,
    upstream_ahead: Option<BTreeMap<String, UpstreamAhead>>,
) -> UpdateCheckStore {
    let started_at = Utc::now().to_rfc3339();
    let started = read_update_check_store(app_data);
    let rt = super::core_runtime::build_runtime_for_projects_at(
        home,
        &app_data.join("core"),
        Vec::new(),
        project_paths,
    )
    .unwrap();
    let checked = skill_studio_core::ops::outdated_by_owner(
        &rt,
        &update_check_context(),
        &ScanRequest::default(),
        tree_lookup,
        commit_lookup,
    )
    .map_err(|error| error.message);
    run_update_check_impl(
        home,
        project_paths,
        app_data,
        &started_at,
        &started,
        checked,
        upstream_ahead,
    )
    .store
}

/// Does the fork lookups first, then the owner check, so the slow GitHub
/// calls finish before the single store write.
fn run_update_check_with_forks(
    home: &Path,
    project_paths: &[PathBuf],
    app_data: &Path,
    check: impl FnOnce() -> OwnerResults,
    fork_lookup: &dyn ForkLookup,
) -> UpdateCheckOutcome {
    let started_at = Utc::now().to_rfc3339();
    let previous = read_update_check_store(app_data);
    // A root with an unreadable lock has incomplete candidates, so its owners
    // keep their previous notes while the other roots are looked up normally.
    let sources = build_sources(home, project_paths);
    let mut fork_errors = Vec::new();
    let upstream_ahead = Some(sources.keep_failed_root_notes(
        find_upstream_ahead_with_pool(
            &sources.fork_candidates,
            fork_lookup,
            &previous.upstream_ahead,
            LOOKUP_POOL_SIZE,
            &mut fork_errors,
        ),
        &previous.upstream_ahead,
    ));
    let mut outcome = run_update_check_impl(
        home,
        project_paths,
        app_data,
        &started_at,
        &previous,
        check(),
        upstream_ahead,
    );
    outcome.fork_errors = fork_errors;
    outcome
}

/// Records `gh_status: Missing` and keeps every previously recorded state,
/// except fork notes whose skill no longer installs from the noted repo.
fn write_gh_missing_store(
    home: &Path,
    project_paths: &[PathBuf],
    app_data: &Path,
) -> UpdateCheckOutcome {
    let _edit = lock_store_edits();
    let previous = read_update_check_store(app_data);
    let sources = build_sources(home, project_paths);
    let upstream_ahead = sources.pruned_notes(&previous.upstream_ahead);
    let store = UpdateCheckStore {
        version: update_store_version(),
        checked_at: Some(Utc::now().to_rfc3339()),
        gh_status: GhStatus::Missing,
        owners: previous.owners,
        upstream_ahead,
        legacy_skills: previous.legacy_skills,
    };
    let persistence_error = write_store(app_data, &store).err();
    UpdateCheckOutcome {
        store,
        persistence_error,
        fork_errors: Vec::new(),
        source_errors: sources.errors,
    }
}

/// The production check that `check_now` runs: the core over Home's projects
/// with the user's `gh`. Without `gh` it records `gh_status: Missing` and
/// keeps every saved state.
fn run_update_check_now(
    home: &Path,
    project_paths: &[PathBuf],
    app_data: &Path,
) -> Result<UpdateCheckOutcome, String> {
    let rt = super::core_runtime::build_runtime_for_projects(project_paths)?;
    let Some(gh_bin) = rt
        .ports
        .tools
        .as_ref()
        .and_then(|tools| tools.find_binary("gh"))
    else {
        return Ok(write_gh_missing_store(home, project_paths, app_data));
    };
    let outcome = run_update_check_with_forks(
        home,
        project_paths,
        app_data,
        || {
            skill_studio_host::check_owner_updates(
                &rt,
                &update_check_context(),
                &ScanRequest::default(),
            )
            .unwrap_or_else(|| {
                Err(skill_studio_core::CoreError::new(
                    skill_studio_core::ErrorCode::Unsupported,
                    "GitHub CLI is missing",
                ))
            })
            .map_err(|error| error.message)
        },
        &GhForkLookup {
            gh_bin: gh_bin.clone(),
            timeout: FORK_LOOKUP_TIMEOUT,
            control: None,
        },
    );
    super::skill_plugin_update::refresh_plugin_versions(
        home,
        project_paths,
        app_data,
        &gh_bin,
        super::skill_process::DEFAULT_ADD_PROCESS_TIMEOUT,
        None,
    );
    Ok(outcome)
}

fn update_check_result(outcome: &UpdateCheckOutcome) -> Result<UpdateCheckSummary, String> {
    let store = &outcome.store;
    let mut errors: Vec<String> = store
        .owners
        .values()
        .filter_map(|owner| owner.error.clone())
        .collect();
    match &store.gh_status {
        GhStatus::Failed(error) => errors.push(error.clone()),
        GhStatus::NotLoggedIn => errors.push("GitHub is not logged in".into()),
        GhStatus::Missing => errors.push("GitHub CLI is missing".into()),
        GhStatus::Ok => {}
    }
    errors.extend(outcome.persistence_error.iter().cloned());
    errors.extend(outcome.fork_errors.iter().cloned());
    errors.extend(outcome.source_errors.iter().cloned());
    errors.sort();
    errors.dedup();
    if errors.is_empty() {
        Ok(summarize(store))
    } else {
        Err(errors.join("; "))
    }
}

/// Shared "a check is already running" guard for the background loop's
/// `check_now` call.
#[derive(Clone, Default)]
pub struct UpdateCheckState {
    in_progress: std::sync::Arc<Mutex<bool>>,
}

impl UpdateCheckState {
    /// Attempts to claim the "in progress" flag; `false` when another check
    /// is already running.
    fn try_begin(&self) -> bool {
        let mut guard = self
            .in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard {
            false
        } else {
            *guard = true;
            true
        }
    }

    fn end(&self) {
        *self
            .in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    }
}

/// Run the check now, on the calling thread, then ask `skill_refresh` to
/// rebuild the snapshot so `has_update` reflects the result. Skips the run
/// (returning the last-known summary) when a check is already in flight, or
/// when `data_folder_writable` reports a blocking message - a newer data
/// folder `check_and_migrate` already refused to open must never receive a
/// stray write from the background update-check loop.
pub fn check_now(
    app: &AppHandle,
    state: &UpdateCheckState,
    refresh_state: &skill_refresh::SkillRefreshState,
) -> Result<UpdateCheckSummary, String> {
    let home = dirs::home_dir().ok_or("Could not find home directory")?;
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;

    if !crate::skills::data_folder_status::data_folder_writable(app) {
        return Ok(summarize(&read_update_check_store(&app_data)));
    }
    run_claimed_check(
        state,
        &app_data,
        super::background_work::state(),
        || {
            let project_paths = refresh_state.update_check_projects(&home)?;
            let store = run_update_check_now(&home, &project_paths, &app_data)?;
            skill_refresh::request_snapshot_rebuild(app);
            update_check_result(&store)
        },
        |status| {
            let _ = app.emit(super::background_work::BACKGROUND_EVENT, status);
        },
    )
}

struct UpdateCheckClaim<'a>(&'a UpdateCheckState);

impl Drop for UpdateCheckClaim<'_> {
    fn drop(&mut self) {
        self.0.end();
    }
}

fn run_claimed_check(
    state: &UpdateCheckState,
    app_data: &Path,
    background: &super::background_work::BackgroundState,
    work: impl FnOnce() -> Result<UpdateCheckSummary, String>,
    publish: impl Fn(&super::background_work::BackgroundStatus),
) -> Result<UpdateCheckSummary, String> {
    if !state.try_begin() {
        return Ok(summarize(&read_update_check_store(app_data)));
    }
    let _claim = UpdateCheckClaim(state);
    background.run(
        super::background_work::BackgroundWorker::UpdateCheck,
        work,
        publish,
    )
}

#[tauri::command]
pub async fn check_skill_updates_now(
    trace: crate::timing_log::IpcTrace,
    app: AppHandle,
) -> Result<UpdateCheckSummary, String> {
    let timing_app = app.clone();
    crate::timing_log::time_command_blocking(
        &timing_app,
        trace,
        "check_skill_updates_now",
        move || {
            check_now(
                &app,
                &app.state::<UpdateCheckState>(),
                &app.state::<skill_refresh::SkillRefreshState>(),
            )
        },
    )
    .await
}

/// Write the just-updated commit into `owner_id`'s persisted update-check
/// state right after a successful `ops::update` (B1 - the review round 1
/// fix that replaced the old `check_now_for_owner` re-check; B2 - review
/// round 2's fix, which stopped removing the entry outright). Removing the
/// entry (the round-1 shape) exposed `state_for_owner`'s legacy-name
/// fallback: on a migrated v1 store whose background loop hasn't run
/// against this owner yet, there is no `owners` entry to remove, so the
/// fallback to `legacy_skills[skill_name]` kept serving the pre-update
/// commit pair and the badge came back. Reads the existing state from
/// `owners`, falling back to `legacy_skills` only when `legacy_fallback_name`
/// says `state_for_owner` would have used it too (N2, review round 3 - the
/// round-2 shape fell back on `skill_name` alone, so a Project owner with
/// no `owners` entry could read a Global-scoped legacy record it never
/// wrote), sets `installed_commit` to the already-recorded `latest_commit`
/// (the value `has_update` compares it against, for both a Dotagents
/// commit and a skills.sh tree hash), clears `error` (stale now that the
/// update succeeded), and writes it into `owners[owner_id]` - migrating a
/// legacy record forward so the next lookup finds it directly and the
/// fallback never gets a chance to re-serve the stale pair. A no-op (not
/// an error) when neither map has a record for this owner to update.
pub fn clear_owner_after_update(
    app_data: &Path,
    owner_id: &str,
    current_owner_ids: &[String],
) -> Result<(), String> {
    clear_owners_after_update(app_data, &[owner_id.to_string()], current_owner_ids)
}

/// [`clear_owner_after_update`] for every owner one update rewrote, in one
/// store write.
pub fn clear_owners_after_update(
    app_data: &Path,
    owner_ids: &[String],
    current_owner_ids: &[String],
) -> Result<(), String> {
    let _edit = lock_store_edits();
    let path = update_check_path(app_data);
    let mut store = read_update_check_store_at(&path);
    let mut changed = false;
    for owner_id in owner_ids {
        let existing = store.owners.remove(owner_id).or_else(|| {
            legacy_fallback_name(owner_id, current_owner_ids)
                .and_then(|name| store.legacy_skills.remove(&name))
        });
        if let Some(mut state) = existing {
            state.installed_commit.clone_from(&state.latest_commit);
            state.checked_at = Utc::now().to_rfc3339();
            state.error = None;
            store.owners.insert(owner_id.clone(), state);
            changed = true;
        }
    }
    if changed {
        write_store(app_data, &store)?;
    }
    Ok(())
}

/// Start the background loop on its own thread: waits `INITIAL_DELAY`, checks,
/// sleeps `UPDATE_CHECK_INTERVAL`, repeats for the app's lifetime.
pub fn spawn_update_check_loop(app: AppHandle) {
    let state = UpdateCheckState::default();
    app.manage(state.clone());

    std::thread::spawn(move || {
        std::thread::sleep(INITIAL_DELAY);
        loop {
            let refresh_state = app.state::<skill_refresh::SkillRefreshState>();
            let started = std::time::Instant::now();
            if let Err(e) = skill_studio_host::telemetry::Invocation::background_check(
                "check_skill_updates_now",
                || check_now(&app, &state, &refresh_state),
            ) {
                crate::timing_log::record_local_background_failure(
                    &app,
                    "check_skill_updates_now",
                    started.elapsed().as_millis() as u64,
                    &e,
                );
            }
            std::thread::sleep(UPDATE_CHECK_INTERVAL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex as StdMutex;

    use skill_studio_core::skill_update_check::{
        CommitInfo, CommitLookup as CoreCommitLookup, Currency, SourceTreeLookup,
    };
    use skill_studio_core::{CoreError, ErrorCode};
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::sync::atomic::AtomicUsize;

    /// Gives every commit lookup the same answer and counts the calls.
    struct Commits {
        answer: Result<Option<(String, String)>, String>,
        calls: AtomicUsize,
    }

    impl Commits {
        fn latest(sha: &str) -> Self {
            Self {
                answer: Ok(Some((sha.to_string(), "2026-02-01T00:00:00Z".to_string()))),
                calls: AtomicUsize::new(0),
            }
        }

        fn failing(message: &str) -> Self {
            Self {
                answer: Err(message.to_string()),
                calls: AtomicUsize::new(0),
            }
        }

        fn none() -> Self {
            Self {
                answer: Ok(None),
                calls: AtomicUsize::new(0),
            }
        }

        fn call_count(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl CoreCommitLookup for Commits {
        fn latest_commit(
            &self,
            _repo: &str,
            _path: &str,
            _at: Option<&str>,
        ) -> Result<Option<CommitInfo>, CoreError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.answer
                .clone()
                .map(|found| {
                    found.map(|(sha, date)| CommitInfo {
                        sha,
                        committed_at: Some(date),
                    })
                })
                .map_err(|message| CoreError::new(ErrorCode::Unsupported, message))
        }
    }

    /// Answers tree lookups from fixed trees and counts the calls.
    #[derive(Default)]
    struct Trees {
        trees: HashMap<String, HashMap<String, String>>,
        calls: AtomicUsize,
    }

    impl Trees {
        fn with_tree(repo: &str, tree: &[(&str, &str)]) -> Self {
            Self {
                trees: HashMap::from([(
                    repo.to_string(),
                    tree.iter()
                        .map(|(path, sha)| ((*path).to_string(), (*sha).to_string()))
                        .collect(),
                )]),
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl SourceTreeLookup for Trees {
        fn tree_shas_at_head(&self, repo: &str) -> Result<HashMap<String, String>, CoreError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.trees.get(repo).cloned().unwrap_or_default())
        }
    }

    /// The core's per-owner results for `home`, as `run_update_check_now` gets them.
    fn core_check(
        home: &Path,
        projects: &[PathBuf],
        app_data: &Path,
        trees: &dyn SourceTreeLookup,
        commits: &dyn CoreCommitLookup,
    ) -> OwnerResults {
        let rt = super::super::core_runtime::build_runtime_for_projects_at(
            home,
            &app_data.join("core"),
            Vec::new(),
            projects,
        )
        .unwrap();
        skill_studio_core::ops::outdated_by_owner(
            &rt,
            &update_check_context(),
            &ScanRequest::default(),
            trees,
            commits,
        )
        .map_err(|error| error.message)
    }

    fn skill_folder(skills_dir: &Path, name: &str) {
        let dir = skills_dir.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Fixture skill {name}.\n---\nBody.\n"),
        )
        .unwrap();
    }

    /// A dotagents skill installed globally: the ledger row and its folder.
    fn write_agents_lock(home: &Path, name: &str, repo: &str, path: &str, commit: &str) {
        write_agents_lock_in(&home.join(".agents"), name, repo, path, commit);
        skill_folder(&home.join(".agents/skills"), name);
    }

    /// dotagents keeps a project's `agents.lock` in the project root.
    fn write_project_agents_lock(project: &Path, name: &str, repo: &str, path: &str, commit: &str) {
        write_agents_lock_in(project, name, repo, path, commit);
        skill_folder(&project.join(".agents/skills"), name);
    }

    fn write_agents_lock_in(dir: &Path, name: &str, repo: &str, path: &str, commit: &str) {
        fs::create_dir_all(dir).unwrap();
        // Adds to the ledger, replacing an earlier row for the same name.
        let lock = dir.join("agents.lock");
        let existing = fs::read_to_string(&lock).unwrap_or_default();
        let mut body: String = existing
            .split("\n[skills.")
            .filter(|row| !row.starts_with(&format!("{name}]")))
            .collect::<Vec<_>>()
            .join("\n[skills.");
        let _ = write!(
            body,
            "\n[skills.{name}]\nsource = \"{repo}\"\nresolved_path = \"{path}\"\nresolved_commit = \"{commit}\"\n"
        );
        fs::write(lock, body).unwrap();
    }

    /// A skills.sh skill installed globally: the lock row and its folder.
    fn write_skill_lock(
        home: &Path,
        name: &str,
        source: &str,
        skill_path: &str,
        folder_hash: &str,
    ) {
        fs::create_dir_all(home.join(".agents")).unwrap();
        let json = serde_json::json!({
            "version": 3,
            "skills": {
                name: {
                    "source": source,
                    "sourceType": "github",
                    "sourceUrl": format!("https://github.com/{source}"),
                    "skillPath": skill_path,
                    "skillFolderHash": folder_hash,
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                }
            }
        });
        fs::write(
            home.join(".agents/.skill-lock.json"),
            serde_json::to_string(&json).unwrap(),
        )
        .unwrap();
        skill_folder(&home.join(".agents/skills"), name);
    }

    fn project_owner(home: &Path, project: &Path, name: &str) -> String {
        owner_id_for(
            &load_ownership_ledgers(home, &[project.to_path_buf()])[1],
            name,
        )
    }

    fn seeded_owner(installed: &str, latest: &str) -> SkillUpdateState {
        SkillUpdateState {
            installed_commit: Some(installed.to_string()),
            latest_commit: Some(latest.to_string()),
            latest_commit_at: Some("2026-01-01T00:00:00Z".to_string()),
            checked_at: "2026-01-01T00:00:00Z".to_string(),
            error: None,
        }
    }

    fn seed_owners(app_data: &Path, owners: &[(&str, SkillUpdateState)]) {
        let store = UpdateCheckStore {
            checked_at: Some("2026-01-01T00:00:00Z".to_string()),
            owners: owners
                .iter()
                .map(|(id, state)| ((*id).to_string(), state.clone()))
                .collect(),
            ..UpdateCheckStore::default()
        };
        write_store(app_data, &store).unwrap();
    }

    #[test]
    fn manual_check_publishes_running_failure_and_recovery_or_leaves_stale_worker_status() {
        let tmp = tempfile::tempdir().unwrap();
        let state = UpdateCheckState::default();
        let background = super::super::background_work::BackgroundState::default();
        let events = Mutex::new(Vec::new());
        let publish = |status: &super::super::background_work::BackgroundStatus| {
            events.lock().unwrap().push(status.clone());
        };
        let failed = run_claimed_check(
            &state,
            tmp.path(),
            &background,
            || {
                assert!(events.lock().unwrap().last().unwrap().tasks[2].running);
                let count = events.lock().unwrap().len();
                run_claimed_check(
                    &state,
                    tmp.path(),
                    &background,
                    || panic!("overlapping check ran"),
                    publish,
                )
                .unwrap();
                assert_eq!(
                    events.lock().unwrap().len(),
                    count,
                    "skipped check changed worker status"
                );
                Err("manual lookup failed".into())
            },
            publish,
        );
        assert_eq!(failed.unwrap_err(), "manual lookup failed");
        {
            let events = events.lock().unwrap();
            let finished = &events.last().unwrap().tasks[2];
            assert!(!finished.running);
            assert_eq!(finished.last_error.as_deref(), Some("manual lookup failed"));
        }
        run_claimed_check(
            &state,
            tmp.path(),
            &background,
            || {
                assert!(events.lock().unwrap().last().unwrap().tasks[2].running);
                Ok(summarize(&UpdateCheckStore::default()))
            },
            publish,
        )
        .unwrap();
        let events = events.lock().unwrap();
        let finished = &events.last().unwrap().tasks[2];
        assert!(!finished.running);
        assert!(finished.last_error.is_none());
        assert_eq!(events.len(), 4);
    }

    #[test]
    fn manual_check_after_panic_runs_again_or_returns_cached_success_forever() {
        let tmp = tempfile::tempdir().unwrap();
        let state = UpdateCheckState::default();
        let background = super::super::background_work::BackgroundState::default();
        let events = Mutex::new(Vec::new());
        let publish = |status: &super::super::background_work::BackgroundStatus| {
            events.lock().unwrap().push(status.clone());
        };
        let panic = std::panic::catch_unwind(|| {
            let _ = run_claimed_check(
                &state,
                tmp.path(),
                &background,
                || panic!("lookup panicked"),
                publish,
            );
        });
        assert!(panic.is_err());
        {
            let events = events.lock().unwrap();
            let finished = &events.last().unwrap().tasks[2];
            assert!(!finished.running);
            assert_eq!(
                finished.last_error.as_deref(),
                Some("background work panicked")
            );
        }
        let ran = AtomicBool::new(false);
        run_claimed_check(
            &state,
            tmp.path(),
            &background,
            || {
                ran.store(true, Ordering::Relaxed);
                Ok(summarize(&UpdateCheckStore::default()))
            },
            publish,
        )
        .unwrap();
        assert!(
            ran.load(Ordering::Relaxed),
            "check returned cached success after panic"
        );
        assert!(events.lock().unwrap().last().unwrap().tasks[2]
            .last_error
            .is_none());
    }

    #[test]
    fn update_check_with_unwritable_store_publishes_failure_or_reports_success_without_saving() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let app_data = tmp.path().join("blocked");
        std::fs::write(&app_data, "not a directory").unwrap();
        let background = super::super::background_work::BackgroundState::default();
        let events = Mutex::new(Vec::new());
        let result = background.run(
            super::super::background_work::BackgroundWorker::UpdateCheck,
            || {
                update_check_result(&run_update_check_impl(
                    &home,
                    &[],
                    &app_data,
                    &Utc::now().to_rfc3339(),
                    &UpdateCheckStore::default(),
                    Ok(BTreeMap::new()),
                    None,
                ))
            },
            |status| events.lock().unwrap().push(status.clone()),
        );
        assert!(result.is_err());
        let events = events.lock().unwrap();
        let finished = &events.last().unwrap().tasks[2];
        assert!(!finished.running);
        assert!(finished
            .last_error
            .as_ref()
            .unwrap()
            .contains("Failed to create"));
    }

    // Flow: Home checks for updates on a machine with one skill in three
    // places (global and two projects, each pinned to its own commit), a
    // skills.sh skill behind its source, and a skills.sh lock row whose
    // folder was deleted by hand; then the CLI's `outdated` and the MCP
    // server's `overview` run on the same files.
    // Expectation: Home saves one record per installed copy, asks GitHub once
    // for the shared source, and shows an update exactly where `outdated`
    // reports one. The deleted skill gets no Home record; `outdated` calls it
    // missing on disk. `overview` counts the same skills from Home's saved check.
    // A failure means Home and the CLI disagree about which skills can be
    // updated, or Home offers an update for a skill that is not installed.
    #[test]
    fn home_shows_an_update_for_each_copy_the_cli_reports_as_outdated() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project_a = tmp.path().join("project-a");
        let project_b = tmp.path().join("project-b");
        let app_data = tmp.path().join("data");
        let projects = vec![project_a.clone(), project_b.clone()];
        write_agents_lock(&home, "shared", "org/pack", "skills/shared", "old");
        write_project_agents_lock(&project_a, "shared", "org/pack", "skills/shared", "current");
        write_project_agents_lock(&project_b, "shared", "org/pack", "skills/shared", "older");
        write_skill_lock(
            &home,
            "write-tests",
            "obra/tests",
            "skills/write-tests/SKILL.md",
            "stale",
        );
        let mut lock: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(home.join(".agents/.skill-lock.json")).unwrap(),
        )
        .unwrap();
        lock["skills"]["gone"] = lock["skills"]["write-tests"].clone();
        lock["skills"]["gone"]["skillPath"] = "skills/gone/SKILL.md".into();
        fs::write(home.join(".agents/.skill-lock.json"), lock.to_string()).unwrap();
        let trees = Trees::with_tree(
            "obra/tests",
            &[("skills/write-tests", "fresh"), ("skills/gone", "fresh")],
        );
        let commits = Commits::latest("current");

        let store = run_update_check(&home, &projects, &app_data, &trees, &commits, None);

        assert_eq!(commits.call_count(), 1, "one lookup for the shared source");
        let global = &store.owners["owner:v1/global/shared"];
        let a = &store.owners[&project_owner(&home, &project_a, "shared")];
        let b = &store.owners[&project_owner(&home, &project_b, "shared")];
        assert_eq!(
            (
                global.installed_commit.as_deref(),
                a.installed_commit.as_deref(),
                b.installed_commit.as_deref()
            ),
            (Some("old"), Some("current"), Some("older"))
        );
        assert!(has_update(global) && !has_update(a) && has_update(b));
        assert!(has_update(&store.owners["owner:v1/global/write-tests"]));
        assert!(!store.owners.contains_key("owner:v1/global/gone"));
        assert_eq!(store.owners.len(), 4);
        assert_eq!(read_update_check_store(&app_data).owners, store.owners);

        let rt = super::super::core_runtime::build_runtime_for_projects_at(
            &home,
            &app_data.join("core"),
            Vec::new(),
            &projects,
        )
        .unwrap();
        let cli = skill_studio_core::ops::outdated(
            &rt,
            &update_check_context(),
            &ScanRequest::default(),
            &trees,
            &commits,
            &skill_studio_core::plugin_release::LocalPluginManifestLookup::for_runtime(&rt),
        )
        .unwrap()
        .records;
        for (name, record) in &cli {
            let home_update = store.owners.iter().any(|(id, state)| {
                super::super::skill_ownership::parse_owner_id(id).is_some_and(|o| &o.name == name)
                    && has_update(state)
            });
            assert_eq!(
                home_update,
                record.currency == Currency::UpdateAvailable,
                "{name}: Home and the CLI disagree"
            );
        }
        assert_eq!(cli["gone"].currency, Currency::MissingOnDisk);

        let overview = skill_studio_host::agent_reads::overview_answer(
            &rt,
            &update_check_context(),
            skill_studio_core::agent::AnswerDetail::Default,
            Some(&app_data.join("skill-uses.json")),
        )
        .unwrap()
        .needs_attention;
        assert_eq!(
            overview.updates, 2,
            "shared and write-tests, which only the saved check knows"
        );
    }

    // Flow: GitHub is unreachable during a check. One skill is unchanged since
    // the last check found an update; another was updated since then.
    // Expectation: the check reports the failure, the unchanged skill keeps its
    // pending update, and the updated one shows none: the last answer belonged
    // to its older install.
    // A failure means a network error hides pending updates, or invents one.
    #[test]
    fn an_offline_check_keeps_pending_updates_only_for_the_same_install() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        write_agents_lock(&home, "kept", "org/kept", "skills/kept", "a");
        write_agents_lock(&home, "upgraded", "org/upgraded", "skills/upgraded", "c");
        seed_owners(
            &app_data,
            &[
                ("owner:v1/global/kept", seeded_owner("a", "b")),
                ("owner:v1/global/upgraded", seeded_owner("a", "b")),
            ],
        );
        let commits = Commits::failing("network unreachable");
        let started = read_update_check_store(&app_data);
        let checked = core_check(&home, &[], &app_data, &Trees::default(), &commits);

        let background = super::super::background_work::BackgroundState::default();
        let events = Mutex::new(Vec::new());
        let result = background.run(
            super::super::background_work::BackgroundWorker::UpdateCheck,
            || {
                update_check_result(&run_update_check_impl(
                    &home,
                    &[],
                    &app_data,
                    &Utc::now().to_rfc3339(),
                    &started,
                    checked,
                    None,
                ))
            },
            |status| events.lock().unwrap().push(status.clone()),
        );

        assert_eq!(result.unwrap_err(), "network unreachable");
        let events = events.lock().unwrap();
        let finished = &events.last().unwrap().tasks[2];
        assert_eq!(finished.last_error.as_deref(), Some("network unreachable"));
        let store = read_update_check_store(&app_data);
        let kept = &store.owners["owner:v1/global/kept"];
        assert_eq!(kept.latest_commit.as_deref(), Some("b"));
        assert!(has_update(kept));
        assert_eq!(kept.error.as_deref(), Some("network unreachable"));
        let upgraded = &store.owners["owner:v1/global/upgraded"];
        assert_eq!(upgraded.installed_commit.as_deref(), Some("c"));
        assert!(!has_update(upgraded));
    }

    // Flow: the person clicks Update on a copy while a check waits for
    // GitHub, such as the check soon after launch.
    // Expectation: the badge Update cleared stays cleared; the next check
    // reads the new revision.
    #[test]
    fn update_during_a_slow_check_keeps_the_badge_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        let owner = "owner:v1/global/alpha";
        write_agents_lock(&home, "alpha", "org/alpha", "skills/alpha", "a");
        seed_owners(&app_data, &[(owner, seeded_owner("a", "b"))]);

        struct UpdateWhileWaiting<'a> {
            home: &'a Path,
            app_data: &'a Path,
        }
        impl CoreCommitLookup for UpdateWhileWaiting<'_> {
            fn latest_commit(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
            ) -> Result<Option<CommitInfo>, CoreError> {
                write_agents_lock(self.home, "alpha", "org/alpha", "skills/alpha", "b");
                clear_owner_after_update(self.app_data, "owner:v1/global/alpha", &[]).unwrap();
                Ok(Some(CommitInfo {
                    sha: "b".to_string(),
                    committed_at: None,
                }))
            }
        }
        let lookup = UpdateWhileWaiting {
            home: &home,
            app_data: &app_data,
        };
        let store = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || core_check(&home, &[], &app_data, &Trees::default(), &lookup),
            &FakeForkLookup::new(),
        )
        .store;
        assert!(!has_update(&store.owners[owner]), "{:?}", store.owners);
        assert!(!has_update(
            &read_update_check_store(&app_data).owners[owner]
        ));

        let next = run_update_check(
            &home,
            &[],
            &app_data,
            &Trees::default(),
            &Commits::latest("c"),
            None,
        );
        assert_eq!(next.owners[owner].installed_commit.as_deref(), Some("b"));
        assert!(has_update(&next.owners[owner]));
    }

    // Flow: `gh` is installed but signed out when Home checks.
    // Expectation: Home shows the sign-in prompt instead of a lookup error per
    // skill, and a pending update stays.
    #[test]
    fn a_signed_out_gh_shows_the_sign_in_prompt_and_keeps_pending_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        write_agents_lock(
            &home,
            "find-bugs",
            "getsentry/find-bugs",
            "skills/find-bugs",
            "a",
        );
        seed_owners(
            &app_data,
            &[("owner:v1/global/find-bugs", seeded_owner("a", "b"))],
        );
        let commits = Commits::failing("gh: To get started with GitHub CLI, run: gh auth login");

        let store = run_update_check(&home, &[], &app_data, &Trees::default(), &commits, None);

        assert_eq!(store.gh_status, GhStatus::NotLoggedIn);
        let state = &store.owners["owner:v1/global/find-bugs"];
        assert!(state.error.is_none());
        assert!(has_update(state));
    }

    #[test]
    fn unreadable_sources_keep_cached_owners_and_report_failure_or_erase_commits() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        write_agents_lock(
            &home,
            "find-bugs",
            "getsentry/find-bugs",
            "skills/find-bugs",
            "a",
        );

        for source in ["skill-studio.json", "agents.lock"] {
            seed_owners(
                &app_data,
                &[("owner:v1/global/find-bugs", seeded_owner("a", "b"))],
            );
            let source_path = home.join(".agents").join(source);
            let original = std::fs::read(&source_path).ok();
            std::fs::write(&source_path, "malformed").unwrap();
            let started = read_update_check_store(&app_data);
            let checked = core_check(&home, &[], &app_data, &Trees::default(), &Commits::none());
            let result = update_check_result(&run_update_check_impl(
                &home,
                &[],
                &app_data,
                &Utc::now().to_rfc3339(),
                &started,
                checked,
                None,
            ));
            assert!(
                result
                    .unwrap_err()
                    .contains("Failed to read update sources"),
                "{source}"
            );
            let store = read_update_check_store(&app_data);
            let owner = store.owners.get("owner:v1/global/find-bugs").unwrap();
            assert_eq!(owner.latest_commit.as_deref(), Some("b"), "{source}");
            if let Some(original) = original {
                std::fs::write(&source_path, original).unwrap();
            } else {
                std::fs::remove_file(&source_path).unwrap();
            }
        }
    }

    // Flow: the first check after upgrading from a version that saved results
    // by skill name, with GitHub unreachable.
    // Expectation: the one global copy keeps the saved pending update, now
    // saved under its owner; a name shared by a global and a project copy
    // migrates to neither, since the old record cannot say which copy it was.
    #[test]
    fn saved_results_by_name_migrate_only_to_an_unambiguous_global_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        let app_data = tmp.path().join("data");
        write_agents_lock(&home, "find-bugs", "org/global", "skills/find-bugs", "old");
        write_agents_lock(&home, "same", "org/global", "skills/same", "old");
        write_project_agents_lock(&project, "same", "org/project", "skills/same", "old");
        let legacy = |latest: &str| {
            serde_json::json!({
                "repo": "org/global",
                "path": "skills/x",
                "installed_commit": "old",
                "latest_commit": latest,
                "latest_commit_at": null,
                "checked_at": "2026-01-01T00:00:00Z",
                "error": null
            })
        };
        let path = update_check_path(&app_data);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::json!({
                "checked_at": "2026-01-01T00:00:00Z",
                "gh_status": {"kind": "ok"},
                "skills": {"find-bugs": legacy("legacy-latest"), "same": legacy("must-not-migrate")}
            })
            .to_string(),
        )
        .unwrap();

        let store = run_update_check(
            &home,
            std::slice::from_ref(&project),
            &app_data,
            &Trees::default(),
            &Commits::failing("offline"),
            None,
        );

        let state = &store.owners["owner:v1/global/find-bugs"];
        assert_eq!(state.latest_commit.as_deref(), Some("legacy-latest"));
        assert!(store.owners["owner:v1/global/same"].latest_commit.is_none());
        assert!(store.owners[&project_owner(&home, &project, "same")]
            .latest_commit
            .is_none());
        let persisted: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(persisted["version"], 3);
        assert!(persisted.get("skills").is_none());
    }

    #[test]
    fn update_check_state_guard_rejects_second_concurrent_begin() {
        let state = UpdateCheckState::default();
        assert!(state.try_begin());
        assert!(
            !state.try_begin(),
            "a second begin must be rejected while the first is in progress"
        );
        state.end();
        assert!(
            state.try_begin(),
            "begin must succeed again once the first ends"
        );
    }

    #[test]
    fn concurrent_writers_use_distinct_temp_files_and_dont_clobber() {
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path().to_path_buf();

        // Two writers racing `write_store` (e.g. a full check and a
        // per-skill check that both got past the guard) must each get their
        // own temp file, so neither's partial write can land in the other's
        // rename.
        std::thread::scope(|scope| {
            for i in 0..8 {
                let app_data = app_data.clone();
                scope.spawn(move || {
                    let store = UpdateCheckStore {
                        version: update_store_version(),
                        checked_at: Some(format!("run-{i}")),
                        gh_status: GhStatus::Ok,
                        owners: BTreeMap::new(),
                        upstream_ahead: BTreeMap::new(),
                        legacy_skills: BTreeMap::new(),
                    };
                    write_store(&app_data, &store).unwrap();
                });
            }
        });

        // The store file is valid JSON left by whichever writer finished
        // last - not a mix of two half-written payloads.
        let final_store = read_update_check_store(&app_data);
        assert!(final_store
            .checked_at
            .as_deref()
            .is_some_and(|c| c.starts_with("run-")));

        // No leftover temp files: every writer's rename succeeded.
        let files: Vec<_> = std::fs::read_dir(app_data.join("skill-studio"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files, vec![update_check_path(&app_data)]);
    }

    // --- fork note: the original repo is ahead of the fork ----------------

    /// Fake `ForkLookup`: `repos` answers `repo_info`, `behind` answers the
    /// compare; every call is recorded so tests can assert what was (not) asked.
    struct FakeForkLookup {
        repos: HashMap<String, Result<RepoForkInfo, String>>,
        behind: HashMap<String, u32>,
        /// Branch tip SHA per fork repo; unlisted repos share one default tip.
        tips: HashMap<String, String>,
        /// Behind count per head SHA, taking precedence over `behind`.
        behind_by_tip: HashMap<String, u32>,
        info_calls: StdMutex<Vec<String>>,
        compare_calls: StdMutex<Vec<String>>,
    }

    impl FakeForkLookup {
        fn new() -> Self {
            Self {
                repos: HashMap::new(),
                behind: HashMap::new(),
                tips: HashMap::new(),
                behind_by_tip: HashMap::new(),
                info_calls: StdMutex::new(Vec::new()),
                compare_calls: StdMutex::new(Vec::new()),
            }
        }

        fn failing(mut self, repo: &str, message: &str) -> Self {
            self.repos
                .insert(repo.to_string(), Err(message.to_string()));
            self
        }

        fn fork(mut self, repo: &str, parent: &str, behind_by: u32) -> Self {
            self.repos.insert(
                repo.to_string(),
                Ok(RepoForkInfo {
                    default_branch: "main".to_string(),
                    parent: Some(ForkParent {
                        full_name: parent.to_string(),
                        default_branch: "main".to_string(),
                    }),
                }),
            );
            self.behind.insert(parent.to_string(), behind_by);
            self
        }

        /// Like `fork`, with its own branch tip and the behind count GitHub
        /// reports for that tip.
        fn fork_at_tip(mut self, repo: &str, parent: &str, tip: char, behind_by: u32) -> Self {
            let tip = tip.to_string().repeat(40);
            self = self.fork(repo, parent, 0);
            self.tips.insert(repo.to_string(), tip.clone());
            self.behind_by_tip.insert(tip, behind_by);
            self
        }
    }

    impl ForkLookup for FakeForkLookup {
        fn repo_info(&self, repo: &str) -> Result<RepoForkInfo, String> {
            self.info_calls.lock().unwrap().push(repo.to_string());
            self.repos
                .get(repo)
                .cloned()
                .unwrap_or_else(|| Err(format!("{repo}: HTTP 404")))
        }

        fn branch_tip(&self, repo: &str, _branch: &str) -> Result<String, String> {
            Ok(self
                .tips
                .get(repo)
                .cloned()
                .unwrap_or_else(|| "a".repeat(40)))
        }

        fn commits_behind(
            &self,
            base_repo: &str,
            _base_branch: &str,
            head_sha: &str,
        ) -> Result<u32, String> {
            self.compare_calls
                .lock()
                .unwrap()
                .push(base_repo.to_string());
            Ok(self
                .behind_by_tip
                .get(head_sha)
                .or_else(|| self.behind.get(base_repo))
                .copied()
                .unwrap_or(0))
        }
    }

    fn repo_candidate(name: &str, repo: &str) -> ForkCandidate {
        ForkCandidate {
            owner_id: format!("owner:v1/global/{name}"),
            repo: repo.to_string(),
        }
    }

    #[test]
    fn a_fork_behind_its_original_yields_one_record_with_the_exact_compare_url() {
        let lookup =
            FakeForkLookup::new().fork("sergical/mattpocock-skills", "mattpocock/skills", 12);
        let found = find_upstream_ahead(
            &[repo_candidate("tdd", "sergical/mattpocock-skills")],
            &lookup,
            &BTreeMap::new(),
        );
        assert_eq!(
            found.into_values().collect::<Vec<_>>(),
            vec![UpstreamAhead {
                repo: "sergical/mattpocock-skills".to_string(),
                upstream_repo: "mattpocock/skills".to_string(),
                behind_by: 12,
                compare_url:
                    "https://github.com/sergical/mattpocock-skills/compare/main...mattpocock:skills:main"
                        .to_string(),
                owner_ids: vec!["owner:v1/global/tdd".to_string()],
            }]
        );
    }

    #[test]
    fn a_dotagents_candidate_with_no_skills_sh_lock_entry_puts_its_owner_id_in_the_record() {
        let home = tempfile::tempdir().unwrap();
        seed_one_dotagents_skill(home.path(), "me/fork");
        let lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 3);
        let candidates = build_sources(home.path(), &[]).fork_candidates;
        let found = find_upstream_ahead(&candidates, &lookup, &BTreeMap::new());
        assert_eq!(
            found["me/fork"].owner_ids,
            vec![candidates[0].owner_id.clone()]
        );
    }

    #[test]
    fn owner_ids_cover_every_skill_from_the_repo_sorted_and_without_duplicates() {
        let lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 1);
        let found = find_upstream_ahead(
            &[
                repo_candidate("b", "me/fork"),
                repo_candidate("a", "Me/Fork"),
                repo_candidate("b", "me/fork"),
            ],
            &lookup,
            &BTreeMap::new(),
        );
        assert_eq!(
            found["me/fork"].owner_ids,
            vec!["owner:v1/global/a", "owner:v1/global/b"]
        );
    }

    #[test]
    fn a_fork_level_with_its_original_yields_no_record() {
        let lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 0);
        let found =
            find_upstream_ahead(&[repo_candidate("a", "me/fork")], &lookup, &BTreeMap::new());
        assert!(found.is_empty());
    }

    /// Flow: a fork chain A -> B -> C where B equals C but A is ahead; GitHub
    /// reports B as `parent` and A as `source`, and the lookup carries the
    /// source, so B is never asked about.
    /// Expectation: C gets a note naming A (`them/a`) as the upstream.
    /// A failure here means the lookup compared C with its direct parent B,
    /// so the note disappeared while the original was still ahead.
    #[test]
    fn a_nested_fork_is_compared_with_the_original_not_its_direct_parent() {
        let lookup = FakeForkLookup::new().fork("me/c", "them/a", 5);
        let found = find_upstream_ahead(&[repo_candidate("a", "me/c")], &lookup, &BTreeMap::new());
        assert_eq!(found["me/c"].upstream_repo, "them/a");
        assert_eq!(found["me/c"].behind_by, 5);
        assert_eq!(*lookup.compare_calls.lock().unwrap(), vec!["them/a"]);
    }

    #[test]
    fn a_non_fork_yields_no_record_and_makes_no_compare_call() {
        let mut lookup = FakeForkLookup::new();
        lookup.repos.insert(
            "me/plain".to_string(),
            Ok(RepoForkInfo {
                default_branch: "main".to_string(),
                parent: None,
            }),
        );
        let found = find_upstream_ahead(
            &[repo_candidate("a", "me/plain")],
            &lookup,
            &BTreeMap::new(),
        );
        assert!(found.is_empty());
        assert!(lookup.compare_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failing_repo_lookup_is_skipped_while_another_repo_still_gets_its_record() {
        let lookup = FakeForkLookup::new().fork("me/good", "them/orig", 3);
        let found = find_upstream_ahead(
            &[
                repo_candidate("a", "me/gone"),
                repo_candidate("b", "me/good"),
            ],
            &lookup,
            &BTreeMap::new(),
        );
        assert_eq!(found.keys().collect::<Vec<_>>(), vec!["me/good"]);
    }

    #[test]
    fn two_skills_from_the_same_repo_cause_one_lookup() {
        let lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 1);
        let found = find_upstream_ahead(
            &[
                repo_candidate("a", "me/fork"),
                repo_candidate("b", "Me/Fork"),
            ],
            &lookup,
            &BTreeMap::new(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(lookup.info_calls.lock().unwrap().len(), 1);
        assert_eq!(lookup.compare_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_invalid_owner_or_branch_is_skipped_without_a_call() {
        let lookup = FakeForkLookup::new();
        let found = find_upstream_ahead(
            &[
                repo_candidate("a", "bad owner/repo"),
                repo_candidate("b", "me/re?po"),
            ],
            &lookup,
            &BTreeMap::new(),
        );
        assert!(found.is_empty());
        assert!(lookup.info_calls.lock().unwrap().is_empty());

        let mut bad_branch = FakeForkLookup::new().fork("me/fork", "them/orig", 5);
        bad_branch.repos.insert(
            "me/fork".to_string(),
            Ok(RepoForkInfo {
                default_branch: "main?x=1".to_string(),
                parent: Some(ForkParent {
                    full_name: "them/orig".to_string(),
                    default_branch: "main".to_string(),
                }),
            }),
        );
        let found = find_upstream_ahead(
            &[repo_candidate("a", "me/fork")],
            &bad_branch,
            &BTreeMap::new(),
        );
        assert!(found.is_empty());
        assert!(bad_branch.compare_calls.lock().unwrap().is_empty());
    }

    fn previous_record(repo: &str, owner: &str, behind_by: u32) -> UpstreamAhead {
        UpstreamAhead {
            repo: repo.to_string(),
            upstream_repo: "them/orig".to_string(),
            behind_by,
            compare_url: format!("https://github.com/{repo}/compare/old"),
            owner_ids: vec![format!("owner:v1/global/{owner}")],
        }
    }

    fn previous_map(records: &[UpstreamAhead]) -> BTreeMap<String, UpstreamAhead> {
        records
            .iter()
            .map(|r| (r.repo.clone(), r.clone()))
            .collect()
    }

    #[test]
    fn a_failing_lookup_keeps_the_previous_record_for_that_repo() {
        let lookup = FakeForkLookup::new().failing("me/gone", "HTTP 502: Bad Gateway");
        let previous = previous_map(&[previous_record("me/gone", "a", 4)]);
        let found = find_upstream_ahead(&[repo_candidate("a", "me/gone")], &lookup, &previous);
        let mut expected = previous_record("me/gone", "a", 4);
        expected.owner_ids = vec!["owner:v1/global/a".to_string()];
        assert_eq!(found.into_values().collect::<Vec<_>>(), vec![expected]);
    }

    #[test]
    fn a_deleted_or_private_repo_loses_its_previous_record() {
        let lookup = FakeForkLookup::new().failing("me/gone", "gh: Not Found (HTTP 404)");
        let previous = previous_map(&[previous_record("me/gone", "a", 4)]);
        let found = find_upstream_ahead(&[repo_candidate("a", "me/gone")], &lookup, &previous);
        assert!(found.is_empty());
    }

    #[test]
    fn the_previous_record_is_found_by_normalised_repo_key() {
        let lookup = FakeForkLookup::new().failing("Me/Gone", "HTTP 502: Bad Gateway");
        let previous = previous_map(&[previous_record("me/gone", "a", 4)]);
        let found = find_upstream_ahead(&[repo_candidate("a", "Me/Gone")], &lookup, &previous);
        assert_eq!(found["me/gone"].behind_by, 4);
    }

    /// Fails the first repo with an auth error at once; every other repo
    /// waits until that failure was returned, then fails with a transient
    /// error, so the pool is still busy when the auth failure lands.
    struct AuthThenSlowForkLookup {
        calls: StdMutex<Vec<String>>,
        auth_failed: (StdMutex<bool>, std::sync::Condvar),
    }

    impl ForkLookup for AuthThenSlowForkLookup {
        fn repo_info(&self, repo: &str) -> Result<RepoForkInfo, String> {
            self.calls.lock().unwrap().push(repo.to_string());
            let (flag, condvar) = &self.auth_failed;
            if repo == "me/a" {
                *flag.lock().unwrap() = true;
                condvar.notify_all();
                return Err("To get started with GitHub CLI, run: gh auth login".to_string());
            }
            let mut failed = flag.lock().unwrap();
            while !*failed {
                failed = condvar.wait(failed).unwrap();
            }
            Err("HTTP 502: Bad Gateway".to_string())
        }

        fn branch_tip(&self, _: &str, _: &str) -> Result<String, String> {
            unreachable!("repo_info never succeeds")
        }

        fn commits_behind(&self, _: &str, _: &str, _: &str) -> Result<u32, String> {
            unreachable!("repo_info never succeeds")
        }
    }

    #[test]
    fn an_auth_failure_stops_the_remaining_lookups_and_keeps_previous_records() {
        let lookup = AuthThenSlowForkLookup {
            calls: StdMutex::new(Vec::new()),
            auth_failed: (StdMutex::new(false), std::sync::Condvar::new()),
        };
        let candidates: Vec<ForkCandidate> = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]
            .iter()
            .map(|name| repo_candidate(name, &format!("me/{name}")))
            .collect();
        let previous = previous_map(&[
            previous_record("me/j", "j", 4),
            previous_record("me/a", "a", 2),
        ]);
        // One worker asks the repos in order, so the first failure is the
        // only call when the stop works.
        let found =
            find_upstream_ahead_with_pool(&candidates, &lookup, &previous, 1, &mut Vec::new());
        assert_eq!(found.keys().collect::<Vec<_>>(), vec!["me/a", "me/j"]);
        assert_eq!(
            *lookup.calls.lock().unwrap(),
            vec!["me/a".to_string()],
            "an auth failure must stop the remaining lookups"
        );
    }

    #[test]
    fn a_second_timeout_stops_the_remaining_lookups_and_keeps_previous_records() {
        let lookup = FakeForkLookup::new()
            .failing("me/a", FORK_LOOKUP_TIMED_OUT_MESSAGE)
            .failing("me/b", FORK_LOOKUP_TIMED_OUT_MESSAGE);
        let candidates: Vec<ForkCandidate> = ["a", "b", "c"]
            .iter()
            .map(|name| repo_candidate(name, &format!("me/{name}")))
            .collect();
        let previous = previous_map(&[
            previous_record("me/c", "c", 4),
            previous_record("me/a", "a", 2),
        ]);
        let found =
            find_upstream_ahead_with_pool(&candidates, &lookup, &previous, 1, &mut Vec::new());
        assert_eq!(found.keys().collect::<Vec<_>>(), vec!["me/a", "me/c"]);
        assert_eq!(
            *lookup.info_calls.lock().unwrap(),
            vec!["me/a".to_string(), "me/b".to_string()]
        );
    }

    #[test]
    fn one_repo_that_times_out_does_not_starve_the_repos_after_it() {
        let lookup = FakeForkLookup::new()
            .failing("me/a", FORK_LOOKUP_TIMED_OUT_MESSAGE)
            .fork("me/b", "them/orig", 3);
        let candidates = [repo_candidate("a", "me/a"), repo_candidate("b", "me/b")];
        let found = find_upstream_ahead_with_pool(
            &candidates,
            &lookup,
            &BTreeMap::new(),
            1,
            &mut Vec::new(),
        );
        assert_eq!(found.keys().collect::<Vec<_>>(), vec!["me/b"]);
    }

    #[test]
    fn two_forks_in_one_org_are_compared_by_their_own_branch_tip() {
        let lookup = FakeForkLookup::new()
            .fork_at_tip("acme/fork-one", "them/orig", 'b', 2)
            .fork_at_tip("acme/fork-two", "them/orig", 'c', 9);
        let found = find_upstream_ahead(
            &[
                repo_candidate("one", "acme/fork-one"),
                repo_candidate("two", "acme/fork-two"),
            ],
            &lookup,
            &BTreeMap::new(),
        );
        assert_eq!(found["acme/fork-one"].behind_by, 2);
        assert_eq!(found["acme/fork-two"].behind_by, 9);
    }

    #[test]
    fn a_branch_tip_that_is_not_a_commit_sha_is_a_failed_lookup() {
        let mut lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 5);
        lookup
            .tips
            .insert("me/fork".to_string(), "main".to_string());
        assert!(upstream_ahead_for_repo("me/fork", &lookup).is_err());
        assert!(lookup.compare_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_fork_now_level_loses_its_previous_record() {
        let lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 0);
        let previous = previous_map(&[previous_record("me/fork", "a", 4)]);
        let found = find_upstream_ahead(&[repo_candidate("a", "me/fork")], &lookup, &previous);
        assert!(found.is_empty());
    }

    #[test]
    fn a_successful_lookup_replaces_the_previous_record() {
        let lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 9);
        let previous = previous_map(&[previous_record("me/fork", "a", 4)]);
        let found = find_upstream_ahead(&[repo_candidate("a", "me/fork")], &lookup, &previous);
        assert_eq!(found["me/fork"].behind_by, 9);
    }

    #[test]
    fn a_repo_no_longer_installed_loses_its_previous_record() {
        let lookup = FakeForkLookup::new().fork("me/kept", "them/orig", 2);
        let previous = previous_map(&[previous_record("me/removed", "a", 4)]);
        let found = find_upstream_ahead(&[repo_candidate("a", "me/kept")], &lookup, &previous);
        assert_eq!(found.keys().collect::<Vec<_>>(), vec!["me/kept"]);
    }

    #[test]
    fn a_skill_reinstalled_from_another_repo_loses_the_old_note_even_when_the_lookup_fails() {
        let lookup = FakeForkLookup::new().failing("them/orig", "HTTP 502: Bad Gateway");
        let previous = previous_map(&[previous_record("me/fork", "a", 4)]);
        let found = find_upstream_ahead(&[repo_candidate("a", "them/orig")], &lookup, &previous);
        assert!(found.is_empty(), "stale note survived: {found:?}");
    }

    #[test]
    fn a_kept_note_names_only_the_owners_still_installed_from_its_repo() {
        let lookup = FakeForkLookup::new().failing("me/fork", "HTTP 502: Bad Gateway");
        let mut record = previous_record("me/fork", "a", 4);
        record.owner_ids.push("owner:v1/global/b".to_string());
        let previous = previous_map(&[record]);
        let candidates = [
            repo_candidate("a", "me/fork"),
            repo_candidate("b", "them/orig"),
            repo_candidate("c", "me/fork"),
        ];
        let found = find_upstream_ahead(&candidates, &lookup, &previous);
        assert_eq!(
            found["me/fork"].owner_ids,
            vec!["owner:v1/global/a".to_string()]
        );
    }

    #[test]
    fn a_run_with_gh_not_logged_in_drops_the_note_of_a_skill_reinstalled_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_one_dotagents_skill(&home, "them/orig");
        let seeded = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        write_store(&app_data, &seeded).unwrap();
        let lookup = Commits::failing("run: gh auth login");

        let store = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || core_check(&home, &[], &app_data, &Trees::default(), &lookup),
            &FakeForkLookup::new(),
        )
        .store;

        assert_eq!(store.gh_status, GhStatus::NotLoggedIn);
        assert!(store.upstream_ahead.is_empty());
    }

    #[test]
    fn a_run_with_gh_missing_drops_the_note_of_a_skill_reinstalled_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_one_dotagents_skill(&home, "them/orig");
        let seeded = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        write_store(&app_data, &seeded).unwrap();

        let store = write_gh_missing_store(&home, &[], &app_data).store;

        assert_eq!(store.gh_status, GhStatus::Missing);
        assert!(store.upstream_ahead.is_empty());
        assert!(read_update_check_store(&app_data).upstream_ahead.is_empty());
    }

    #[test]
    fn the_summary_hides_a_note_whose_skill_now_installs_from_another_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };

        seed_one_dotagents_skill(&home, "me/fork");
        assert_eq!(
            summarize_current(&store, &home, &[]).upstream_ahead.len(),
            1
        );

        seed_one_dotagents_skill(&home, "them/orig");
        assert!(summarize_current(&store, &home, &[])
            .upstream_ahead
            .is_empty());
    }

    fn write_repo_root_skill_lock(home: &Path, name: &str, source: &str) {
        fs::create_dir_all(home.join(".agents")).unwrap();
        let json = serde_json::json!({
            "version": 3,
            "skills": {
                name: {
                    "source": source,
                    "sourceType": "github",
                    "sourceUrl": format!("https://github.com/{source}"),
                    "skillFolderHash": "abc",
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                }
            }
        });
        fs::write(
            home.join(".agents/.skill-lock.json"),
            serde_json::to_string(&json).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn a_repo_root_skills_sh_skill_without_a_path_is_looked_up_and_keeps_its_note() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        write_repo_root_skill_lock(&home, "tdd", "me/fork");

        let sources = build_sources(&home, &[]);
        let lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 3);
        let found = find_upstream_ahead(&sources.fork_candidates, &lookup, &BTreeMap::new());
        assert_eq!(found["me/fork"].owner_ids, vec!["owner:v1/global/tdd"]);

        let store = UpdateCheckStore {
            upstream_ahead: found,
            ..UpdateCheckStore::default()
        };
        assert_eq!(
            summarize_current(&store, &home, &[]).upstream_ahead.len(),
            1
        );
    }

    #[test]
    fn an_unreadable_lock_keeps_the_notes_instead_of_pruning_them() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".agents")).unwrap();
        fs::write(home.join(".agents/.skill-lock.json"), "{ not json").unwrap();
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };

        assert_eq!(
            summarize_current(&store, &home, &[]).upstream_ahead.len(),
            1
        );

        let app_data = tmp.path().join("data");
        write_store(&app_data, &store).unwrap();
        let written = write_gh_missing_store(&home, &[], &app_data).store;
        assert_eq!(written.upstream_ahead.len(), 1);

        let lookups = FakeForkLookup::new();
        let run = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || core_check(&home, &[], &app_data, &Trees::default(), &Commits::none()),
            &lookups,
        )
        .store;
        assert_eq!(run.upstream_ahead.len(), 1);
        assert!(lookups.info_calls.lock().unwrap().is_empty());
    }

    /// A readable dotagents ledger for `tdd` beside a malformed skills.sh lock
    /// in the same root, plus a note for `other`, which only the lock could
    /// have named.
    fn seed_ledger_with_malformed_lock(home: &Path, tdd_repo: &str) -> UpdateCheckStore {
        seed_one_dotagents_skill(home, tdd_repo);
        fs::write(home.join(".agents/.skill-lock.json"), "{ not json").unwrap();
        UpdateCheckStore {
            upstream_ahead: previous_map(&[
                previous_record("me/fork", "tdd", 4),
                previous_record("me/lock-only", "other", 2),
            ]),
            ..UpdateCheckStore::default()
        }
    }

    #[test]
    fn a_malformed_lock_does_not_keep_a_note_whose_readable_source_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let store = seed_ledger_with_malformed_lock(&home, "them/orig");

        let repos: Vec<_> = summarize_current(&store, &home, &[])
            .upstream_ahead
            .into_iter()
            .map(|n| n.repo)
            .collect();
        assert_eq!(repos, vec!["me/lock-only"]);

        let app_data = tmp.path().join("data");
        write_store(&app_data, &store).unwrap();
        let written = write_gh_missing_store(&home, &[], &app_data).store;
        assert_eq!(
            written.upstream_ahead.keys().collect::<Vec<_>>(),
            vec!["me/lock-only"]
        );
    }

    #[test]
    fn a_malformed_lock_does_not_keep_a_note_whose_lookup_now_finds_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let store = seed_ledger_with_malformed_lock(&home, "me/fork");
        let app_data = tmp.path().join("data");
        write_store(&app_data, &store).unwrap();

        let run = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || {
                core_check(
                    &home,
                    &[],
                    &app_data,
                    &Trees::default(),
                    &Commits::latest(&"b".repeat(40)),
                )
            },
            &FakeForkLookup::new().fork("me/fork", "them/orig", 0),
        )
        .store;

        assert_eq!(
            run.upstream_ahead.keys().collect::<Vec<_>>(),
            vec!["me/lock-only"]
        );
    }

    #[test]
    fn a_malformed_lock_keeps_the_note_of_an_owner_only_that_lock_could_name() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let store = seed_ledger_with_malformed_lock(&home, "me/fork");

        let summary = summarize_current(&store, &home, &[]);
        let mut repos: Vec<_> = summary.upstream_ahead.iter().map(|n| &n.repo).collect();
        repos.sort();
        assert_eq!(repos, vec!["me/fork", "me/lock-only"]);
    }

    /// Flow: a dotagents skill with a note, a stale skills.sh lock entry for
    /// the same name naming another repo, and a malformed `agents.lock`.
    /// Expectation: the note is kept, since the ledger that would shadow the
    /// stale entry is unreadable.
    /// A failure here means the stale lock entry counted as the owner's
    /// source and the note was pruned against the wrong repo.
    #[test]
    fn a_malformed_ledger_keeps_the_note_despite_a_stale_lock_entry_for_the_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".agents")).unwrap();
        fs::write(home.join(".agents/agents.lock"), "{ not toml").unwrap();
        write_skill_lock(&home, "tdd", "stale/other", "skills/tdd", "hash");
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };

        let repos: Vec<_> = summarize_current(&store, &home, &[])
            .upstream_ahead
            .into_iter()
            .map(|n| n.repo)
            .collect();
        assert_eq!(repos, vec!["me/fork"]);
    }

    /// Flow: a malformed `agents.lock`, a stale skills.sh lock entry for a
    /// dotagents skill naming another fork, and a lookup that would find that
    /// fork behind its original.
    /// Expectation: only the previous note survives; the stale fork is never
    /// looked up.
    /// A failure here means the detail page can show an unrelated upstream,
    /// change count, and compare link next to the real note.
    #[test]
    fn a_malformed_ledger_does_not_look_up_a_stale_lock_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".agents")).unwrap();
        fs::write(home.join(".agents/agents.lock"), "{ not toml").unwrap();
        write_skill_lock(&home, "tdd", "stale/other", "skills/tdd", "hash");
        let app_data = tmp.path().join("data");
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        write_store(&app_data, &store).unwrap();

        let run = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || core_check(&home, &[], &app_data, &Trees::default(), &Commits::none()),
            &FakeForkLookup::new().fork("stale/other", "them/orig", 5),
        )
        .store;

        assert_eq!(
            run.upstream_ahead.keys().collect::<Vec<_>>(),
            vec!["me/fork"]
        );
    }

    /// Flow: an unreadable fork registry, a global dotagents row for `tdd`
    /// naming another fork, and a previous note for `tdd` from the fork the
    /// registry recorded.
    /// Expectation: the previous note survives and the ledger's fork is never
    /// looked up.
    /// A failure here means the registry's fork note is replaced by an
    /// unrelated upstream while the registry cannot be read.
    #[test]
    fn an_unreadable_fork_registry_keeps_the_note_its_rows_might_shadow() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        write_agents_lock(&home, "tdd", "stale/other", "skills/tdd", &"a".repeat(40));
        fs::write(
            super::super::skill_fork_registry::fork_registry_path(&home),
            "{ not json",
        )
        .unwrap();
        let app_data = tmp.path().join("data");
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        write_store(&app_data, &store).unwrap();

        let run = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || {
                core_check(
                    &home,
                    &[],
                    &app_data,
                    &Trees::default(),
                    &Commits::latest(&"b".repeat(40)),
                )
            },
            &FakeForkLookup::new().fork("stale/other", "them/orig", 5),
        )
        .store;

        assert_eq!(
            run.upstream_ahead.keys().collect::<Vec<_>>(),
            vec!["me/fork"]
        );
    }

    /// Flow: a dotagents entry with a local (non-GitHub) source and an old
    /// note, beside a malformed skills.sh lock.
    /// Expectation: the note is dropped, because the readable ledger names
    /// the skill and it has no fork repo.
    /// A failure here means an entry with no `github_repo` was not counted as
    /// resolved, so its stale note survived the unreadable lock.
    #[test]
    fn a_malformed_lock_drops_the_note_of_a_local_source_dotagents_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        seed_one_dotagents_skill(&home, "path:../local-skills");
        fs::write(home.join(".agents/.skill-lock.json"), "{ not json").unwrap();
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };

        assert!(summarize_current(&store, &home, &[])
            .upstream_ahead
            .is_empty());
    }

    #[test]
    fn a_broken_project_lock_keeps_only_that_projects_notes_while_global_notes_refresh() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("proj");
        seed_one_dotagents_skill(&home, "me/fork");
        fs::create_dir_all(project.join(".agents")).unwrap();
        fs::write(project.join(".agents/.skill-lock.json"), "{ not json").unwrap();
        let project_owner = format!(
            "owner:v1/project/{}/p",
            super::super::skill_deployment::encode_id_path(&project.to_string_lossy())
        );
        let mut project_note = previous_record("me/proj-fork", "unused", 6);
        project_note.owner_ids = vec![project_owner.clone()];
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[
                previous_record("me/fork", "tdd", 1),
                previous_record("me/gone", "old", 4),
                project_note,
            ]),
            ..UpdateCheckStore::default()
        };

        let summary = summarize_current(&store, &home, std::slice::from_ref(&project));
        let mut repos: Vec<_> = summary.upstream_ahead.iter().map(|n| &n.repo).collect();
        repos.sort();
        assert_eq!(repos, vec!["me/fork", "me/proj-fork"]);

        let app_data = tmp.path().join("data");
        write_store(&app_data, &store).unwrap();
        let lookups = FakeForkLookup::new().fork("me/fork", "them/orig", 3);
        let run = run_update_check_with_forks(
            &home,
            std::slice::from_ref(&project),
            &app_data,
            || {
                core_check(
                    &home,
                    std::slice::from_ref(&project),
                    &app_data,
                    &Trees::default(),
                    &Commits::none(),
                )
            },
            &lookups,
        )
        .store;
        assert_eq!(run.upstream_ahead["me/fork"].behind_by, 3);
        assert_eq!(
            run.upstream_ahead["me/proj-fork"].owner_ids,
            vec![project_owner]
        );
        assert!(!run.upstream_ahead.contains_key("me/gone"));
        assert_eq!(
            *lookups.info_calls.lock().unwrap(),
            vec!["me/fork".to_string()],
            "the healthy global root must still be looked up"
        );
    }

    #[test]
    fn an_absent_lock_still_prunes_the_notes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        assert!(summarize_current(&store, tmp.path(), &[])
            .upstream_ahead
            .is_empty());
    }

    #[test]
    fn a_stalled_fork_lookup_reports_failure_and_persists_owner_checks_or_clears_worker_error() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_one_dotagents_skill(&home, "me/fork");
        let seeded = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        write_store(&app_data, &seeded).unwrap();
        let lookup = Commits::latest(&"b".repeat(40));

        let outcome = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || core_check(&home, &[], &app_data, &Trees::default(), &lookup),
            &FakeForkLookup::new().failing("me/fork", FORK_LOOKUP_TIMED_OUT_MESSAGE),
        );

        assert!(update_check_result(&outcome)
            .unwrap_err()
            .contains(FORK_LOOKUP_TIMED_OUT_MESSAGE));
        let store = outcome.store;

        assert_eq!(store.gh_status, GhStatus::Ok);
        assert_eq!(lookup.call_count(), 1);
        let stored = read_update_check_store(&app_data);
        assert!(stored.checked_at.is_some());
        assert_eq!(stored.owners.len(), 1);
        assert_eq!(stored.upstream_ahead["me/fork"].behind_by, 4);
    }

    #[cfg(unix)]
    #[test]
    fn the_real_fork_lookup_gives_up_on_a_gh_that_never_answers() {
        let tmp = tempfile::tempdir().unwrap();
        let gh_bin = tmp.path().join("gh");
        super::super::test_support::write_fake_executable(&gh_bin, "exec sleep 30");
        let lookup = GhForkLookup {
            gh_bin,
            timeout: Duration::from_millis(200),
            control: None,
        };

        let started = std::time::Instant::now();
        let error = lookup.repo_info("me/fork").unwrap_err();

        assert_eq!(error, FORK_LOOKUP_TIMED_OUT_MESSAGE);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Reads the store while the fork lookups run, to show nothing was
    /// written to it yet.
    struct StoreProbingForkLookup<'a> {
        app_data: &'a Path,
        inner: FakeForkLookup,
        checked_at_seen: StdMutex<Vec<Option<String>>>,
    }

    impl ForkLookup for StoreProbingForkLookup<'_> {
        fn repo_info(&self, repo: &str) -> Result<RepoForkInfo, String> {
            self.checked_at_seen
                .lock()
                .unwrap()
                .push(read_update_check_store(self.app_data).checked_at);
            self.inner.repo_info(repo)
        }

        fn branch_tip(&self, repo: &str, branch: &str) -> Result<String, String> {
            self.inner.branch_tip(repo, branch)
        }

        fn commits_behind(
            &self,
            base_repo: &str,
            base_branch: &str,
            head_sha: &str,
        ) -> Result<u32, String> {
            self.inner.commits_behind(base_repo, base_branch, head_sha)
        }
    }

    fn seed_one_dotagents_skill(home: &Path, repo: &str) {
        write_agents_lock(home, "tdd", repo, "skills/tdd", "a".repeat(40).as_str());
    }

    #[test]
    fn a_run_does_its_fork_lookups_before_its_only_store_write_and_stores_the_notes_in_it() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_one_dotagents_skill(&home, "me/fork");
        let forks = StoreProbingForkLookup {
            app_data: &app_data,
            inner: FakeForkLookup::new().fork("me/fork", "them/orig", 7),
            checked_at_seen: StdMutex::new(Vec::new()),
        };
        let pulled_at = std::cell::Cell::new(None);

        let outcome = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || {
                pulled_at.set(Some(Utc::now()));
                core_check(
                    &home,
                    &[],
                    &app_data,
                    &Trees::default(),
                    &Commits::latest("b"),
                )
            },
            &forks,
        );
        update_check_result(&outcome).expect("the check completes");
        let returned = outcome.store;

        assert_eq!(*forks.checked_at_seen.lock().unwrap(), vec![None]);
        let stored = read_update_check_store(&app_data);
        assert_eq!(stored.upstream_ahead["me/fork"].behind_by, 7);
        assert_eq!(stored.upstream_ahead, returned.upstream_ahead);
        // A pull that finishes during the check is newer than its answer.
        let state = stored.owners.values().next().unwrap();
        let checked_at = chrono::DateTime::parse_from_rfc3339(&state.checked_at).unwrap();
        assert!(checked_at < pulled_at.get().unwrap());
    }

    #[test]
    fn a_run_with_gh_not_logged_in_keeps_the_previous_fork_notes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_one_dotagents_skill(&home, "me/fork");
        let seeded = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        write_store(&app_data, &seeded).unwrap();
        let lookup = Commits::failing("run: gh auth login");

        let store = run_update_check_with_forks(
            &home,
            &[],
            &app_data,
            || core_check(&home, &[], &app_data, &Trees::default(), &lookup),
            &FakeForkLookup::new().fork("me/fork", "them/orig", 9),
        )
        .store;

        assert_eq!(store.gh_status, GhStatus::NotLoggedIn);
        assert_eq!(store.upstream_ahead["me/fork"].behind_by, 4);
        assert_eq!(
            read_update_check_store(&app_data).upstream_ahead["me/fork"].behind_by,
            4
        );
    }

    // `run_update_check_now` reaches this when `resolve_gh_binary` finds no
    // `gh`; that call needs a login shell, so the branch is tested below it.
    #[test]
    fn a_run_with_gh_missing_keeps_the_previous_fork_notes_and_owner_states() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let app_data = tmp.path().join("data");
        seed_one_dotagents_skill(&home, "me/fork");
        let seeded = UpdateCheckStore {
            upstream_ahead: previous_map(&[previous_record("me/fork", "tdd", 4)]),
            ..UpdateCheckStore::default()
        };
        write_store(&app_data, &seeded).unwrap();

        let store = write_gh_missing_store(&home, &[], &app_data).store;

        assert_eq!(store.gh_status, GhStatus::Missing);
        assert_eq!(store.upstream_ahead, seeded.upstream_ahead);
        assert_eq!(
            read_update_check_store(&app_data).upstream_ahead,
            seeded.upstream_ahead
        );
    }

    #[test]
    fn a_fork_tsv_line_yields_the_parent_and_both_default_branches() {
        assert_eq!(
            parse_repo_fork_info("true\tmain\tthem/orig\ttrunk\n"),
            RepoForkInfo {
                default_branch: "main".to_string(),
                parent: Some(ForkParent {
                    full_name: "them/orig".to_string(),
                    default_branch: "trunk".to_string(),
                }),
            }
        );
    }

    #[test]
    fn a_non_fork_tsv_line_yields_no_parent() {
        assert_eq!(
            parse_repo_fork_info("false\tmain\t\t\n"),
            RepoForkInfo {
                default_branch: "main".to_string(),
                parent: None,
            }
        );
    }

    #[test]
    fn a_fork_tsv_line_with_an_empty_parent_yields_no_parent() {
        assert_eq!(parse_repo_fork_info("true\tmain\t\t\n").parent, None);
        assert_eq!(parse_repo_fork_info("true\tmain\n").parent, None);
    }

    /// Flow: the desktop upgrades over a store an older build saved, where a
    /// wildcard pinned to a tag showed an update from the default branch.
    /// Expectation: that owner result is gone until the next check, so Home
    /// does not offer an Update that would change nothing.
    #[test]
    fn owner_results_saved_by_the_old_rule_are_dropped_on_upgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let path = update_check_path(tmp.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{"version":2,"checked_at":"t","gh_status":{"kind":"ok"},"owners":{"owner:v1/global/alpha":{"installed_commit":"aaa","latest_commit":"bbb","latest_commit_at":null,"checked_at":"t","error":null}}}"#,
        )
        .unwrap();
        let store = read_update_check_store(tmp.path());
        assert!(store.owners.is_empty(), "{:?}", store.owners);
        assert_eq!(store.checked_at.as_deref(), Some("t"));
    }

    #[test]
    fn an_old_cache_file_without_upstream_ahead_still_loads() {
        let tmp = tempfile::tempdir().unwrap();
        let path = update_check_path(tmp.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{"version":2,"checked_at":"t","gh_status":{"kind":"ok"},"owners":{}}"#,
        )
        .unwrap();
        let store = read_update_check_store(tmp.path());
        assert_eq!(store.checked_at.as_deref(), Some("t"));
        assert!(store.upstream_ahead.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn one_repo_shares_its_deadline_across_github_calls_or_a_slow_third_call_still_publishes_a_note(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let gh_bin = tmp.path().join("gh");
        super::super::test_support::write_fake_executable(&gh_bin, &format!(
            "sleep 0.3\ncase \"$2\" in\nrepos/me/fork) printf 'true\\tmain\\tthem/orig\\tmain\\n' ;;\n*/git/ref/*) printf '%s\\n' '{}' ;;\n*) printf '1\\n' ;;\nesac", "a".repeat(40)
        ));
        let lookup = GhForkLookup {
            gh_bin,
            timeout: Duration::from_millis(700),
            control: None,
        };
        let found = find_upstream_ahead(
            &[repo_candidate("demo", "me/fork")],
            &lookup,
            &BTreeMap::new(),
        );
        assert!(
            found.is_empty(),
            "one repository must share the deadline across all calls"
        );
    }

    #[test]
    fn unreadable_registry_blocks_note_lookups_or_uses_a_shadowed_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        write_skill_lock(&home, "demo", "me/fork", "skills/demo/SKILL.md", "hash");
        fs::write(
            super::super::skill_fork_registry::fork_registry_path(&home),
            "{ invalid",
        )
        .unwrap();
        let sources = build_sources(&home, &[]);
        assert!(sources.fork_candidates.is_empty());
        assert!(!sources.failed_roots.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn gh_lookup_reads_the_source_repository_fields_or_uses_the_immediate_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let gh_bin = tmp.path().join("gh");
        super::super::test_support::write_fake_executable(
            &gh_bin,
            r#"case "$4" in
          *".source.full_name"*".source.default_branch"*) printf 'true\tmain\toriginal/repo\ttrunk\n' ;;
          *) exit 77 ;;
        esac"#,
        );
        let lookup = GhForkLookup {
            gh_bin,
            timeout: Duration::from_secs(1),
            control: None,
        };
        let info = lookup.repo_info("me/fork").unwrap();
        let source = info.parent.unwrap();
        assert_eq!(source.full_name, "original/repo");
        assert_eq!(source.default_branch, "trunk");
    }
}
