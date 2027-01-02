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
use skill_studio_core::events::{EventKind, EventRecord};
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::identity::{EventId, OwnerId, SourceKind};
use skill_studio_core::ops::OwnerCurrency;
use skill_studio_core::ports::{HistoryAccess, HistoryStore, OpContext, Runtime};
use skill_studio_core::{CoreError, ErrorCode};
use skill_studio_host::NoGhLookup;
use tauri::{AppHandle, Emitter, Manager};

use super::skill_dto::InstallScope;
use super::skill_ownership::{load_ownership_ledgers, owner_id_for};
use super::skill_refresh;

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

/// Version 4 drops checks that could have used a different Git host.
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
            if store.version < update_store_version() {
                store.owners.clear();
                store.upstream_ahead.clear();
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
            skill.github_repo().map(|repo| ForkCandidate {
                owner_id: owner_id(&skill.name),
                repo,
            })
        }));

        for (name, entry) in &ledger.lock.skills {
            if dotagents_names.contains(name) || entry.source_type != "github" {
                continue;
            }
            let Some(repo) = entry.github_repo() else {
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

/// An update saves its copy as current. Undo brings the older version back, so
/// save that one as installed: next to the newest from the last check it is an
/// update again, with no request to GitHub. Undo of that Undo brings the newer
/// one back, and the copy is current again.
pub fn save_installed_after_undo(
    rt: &Runtime,
    app_data: &Path,
    undone: &EventId,
) -> Result<(), CoreError> {
    let history = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)?;
    let Some((update, newer_is_back)) = history
        .map(|rows| undone_update(rows.as_ref(), undone))
        .transpose()?
        .flatten()
    else {
        return Ok(());
    };
    let project = update
        .project_path
        .map(|p| p.to_string_lossy().into_owned());
    let is_its_copy = |owner: &str| {
        super::skill_ownership::parse_owner_id(owner)
            .is_some_and(|id| id.name == update.skill.0 && id.project_path == project)
    };
    let mut installed = BTreeMap::new();
    if !newer_is_back {
        let request = ScanRequest {
            skills: vec![update.skill.clone()],
            ..ScanRequest::default()
        };
        installed = skill_studio_core::ops::outdated_by_owner(
            rt,
            &update_check_context(),
            &request,
            &NoGhLookup,
            &NoGhLookup,
        )?;
    }

    let _edit = lock_store_edits();
    let mut store = read_update_check_store(app_data);
    let mut changed = false;
    for (owner, saved) in &mut store.owners {
        if !is_its_copy(owner) {
            continue;
        }
        let now = if newer_is_back {
            saved.latest_commit.clone()
        } else {
            let found = installed.iter().find(|(id, _)| id.as_str() == owner);
            found.and_then(|(_, copy)| copy.record.installed_commit.clone())
        };
        if now.is_some() && saved.installed_commit != now {
            saved.installed_commit = now;
            changed = true;
        }
    }
    if changed {
        write_store(app_data, &store).map_err(|e| CoreError::new(ErrorCode::Io, e))?;
    }
    Ok(())
}

/// The update that `undone` leads back to through Undos of Undos, and whether
/// undoing `undone` brought its newer version back. `None` for other changes.
fn undone_update(
    history: &dyn HistoryStore,
    undone: &EventId,
) -> Result<Option<(EventRecord, bool)>, CoreError> {
    let mut id = undone.clone();
    for undos in 0..100 {
        let Some(row) = history.get(&id)? else {
            break;
        };
        match (row.kind(), row.payload["target_event"].as_str()) {
            (Some(EventKind::Update), _) => return Ok(Some((row, undos % 2 == 1))),
            (Some(EventKind::Restore), Some(target)) => id = EventId(target.to_owned()),
            _ => break,
        }
    }
    Ok(None)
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
        CommitInfo, CommitLookup as CoreCommitLookup, SourceTreeLookup,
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
        fn failing(message: &str) -> Self {
            Self {
                answer: Err(message.to_string()),
                calls: AtomicUsize::new(0),
            }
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

    impl SourceTreeLookup for Trees {
        fn tree_shas_at_head(&self, repo: &str) -> Result<HashMap<String, String>, CoreError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.trees.get(repo).cloned().unwrap_or_default())
        }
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
            "\n[skills.{name}]\nsource = \"{repo}\"\nresolved_url = \"https://github.com/{repo}.git\"\nresolved_path = \"{path}\"\nresolved_commit = \"{commit}\"\n"
        );
        fs::write(lock, body).unwrap();
    }

    fn project_owner(home: &Path, project: &Path, name: &str) -> String {
        owner_id_for(
            &load_ownership_ledgers(home, &[project.to_path_buf()])[1],
            name,
        )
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
        assert_eq!(persisted["version"], 4);
        assert!(persisted.get("skills").is_none());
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

    #[test]
    fn a_branch_tip_that_is_not_a_commit_sha_is_a_failed_lookup() {
        let mut lookup = FakeForkLookup::new().fork("me/fork", "them/orig", 5);
        lookup
            .tips
            .insert("me/fork".to_string(), "main".to_string());
        assert!(upstream_ahead_for_repo("me/fork", &lookup).is_err());
        assert!(lookup.compare_calls.lock().unwrap().is_empty());
    }
}
