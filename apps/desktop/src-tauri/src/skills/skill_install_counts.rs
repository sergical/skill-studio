// ============================================================================
// Skills Module - Install Counts
// skills.sh install counts for installed skills-sh skills, cached on disk for
// 24 h and fetched in the background at a gentle pace. The cache is keyed by
// source + name and holds one number per skill, so any view that wants a
// skill's popularity (the detail header today) reads it from here.
// ============================================================================

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use skill_studio_core::{CoreError, ErrorCode};
use tokio::sync::{OnceCell, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use super::api::{self, SkillsShAccess};
use super::skill_dto::{InstallCount, InstallCountKey};

const CACHE_TTL_SECS: u64 = 24 * 60 * 60;

/// A real machine has hundreds of skills; at most three requests at once
/// across every lookup, each slot held for `REQUEST_SPACING` after its
/// request, keep the proxy's and GitHub's load flat.
const MAX_CONCURRENT_REQUESTS: usize = 3;
pub const REQUEST_SPACING: Duration = Duration::from_millis(250);

/// How long a failed or not-public answer blocks new requests for the same
/// repo or skill. It only ever blocks a call, so it cannot leak anything.
const NEGATIVE_TTL: Duration = Duration::from_hours(1);

/// A hung connection must not hold a lookup open; a timeout is a failed
/// fetch like any other and takes the stale-cache fallback.
const FETCH_TIMEOUT: Duration = Duration::from_secs(8);

/// One safe URL path segment: ASCII letters, digits, `.`, `_`, `-`, and not
/// `.` or `..`. No `%` or `/`, so nothing can encode a traversal or add path
/// levels.
fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Splits a plain `owner/repo` source into its two safe segments. A git URL
/// or local path would leak a private source, so those give `None` and are
/// never looked up.
fn owner_repo(source: &str) -> Option<(&str, &str)> {
    let (owner, repo) = source.split_once('/')?;
    (is_safe_segment(owner) && is_safe_segment(repo)).then_some((owner, repo))
}

/// A key is looked up only when its source and its skill name are all safe
/// segments.
fn is_lookup_key(key: &InstallCountKey) -> bool {
    owner_repo(&key.source).is_some() && is_safe_segment(&key.name)
}

/// What GitHub said about a repo, asked with no credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Visibility {
    Public,
    /// Private, missing, or any answer that is not a confirmed public repo.
    NotPublic,
    /// A 403/429: stop asking for this long.
    RateLimited(Duration),
}

/// Why a skills.sh count request produced no count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallsFailure {
    NotListed,
    /// A 429: stop asking for this long.
    RateLimited(Duration),
    Other(String),
}

/// Fetches one skill's install count, after checking its repo is public.
/// `impl Future + Send` so the Tauri command's future stays `Send`.
pub trait InstallsApi: Send + Sync + 'static {
    /// Whether `source` (`owner/repo`) is a public GitHub repo. Anything but
    /// a confirmed `Public` stops the lookup: a private repo's name and skill
    /// must never reach skills.sh.
    fn is_public_repo(
        &self,
        source: &str,
    ) -> impl Future<Output = Result<Visibility, String>> + Send;

    fn installs(
        &self,
        source: &str,
        name: &str,
    ) -> impl Future<Output = Result<u32, InstallsFailure>> + Send;
}

/// The real `InstallsApi`: skills.sh's details endpoint
/// (`GET /skills/{owner/repo}/{slug}`), which carries `installs`.
pub struct SkillsShInstallsApi {
    pub access: SkillsShAccess,
}

impl InstallsApi for SkillsShInstallsApi {
    /// `GET https://api.github.com/repos/{owner}/{repo}` with no token (not
    /// even `gh`'s): only a 200 with `"private": false` counts as public, so a
    /// 404, rate limit, or parse failure all fail closed. A 403 or 429 also
    /// reports how long to stop asking.
    async fn is_public_repo(&self, source: &str) -> Result<Visibility, String> {
        read_repo_visibility(&format!("https://api.github.com/repos/{source}")).await
    }

    async fn installs(&self, source: &str, name: &str) -> Result<u32, InstallsFailure> {
        let (owner, repo) = owner_repo(source)
            .ok_or_else(|| InstallsFailure::Other("not an owner/repo source".to_string()))?;
        match api::get_skill_installs(&self.access, owner, repo, name).await {
            Ok(installs) => Ok(installs),
            Err(failure) => Err(match failure.rate_limit_wait {
                Some(wait) => InstallsFailure::RateLimited(wait),
                None if failure.status == Some(reqwest::StatusCode::NOT_FOUND) => {
                    InstallsFailure::NotListed
                }
                None => InstallsFailure::Other(failure.message),
            }),
        }
    }
}

pub(super) async fn read_repo_visibility(url: &str) -> Result<Visibility, String> {
    let response = reqwest::Client::new()
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            concat!("SkillStudio/", env!("CARGO_PKG_VERSION")),
        )
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return Ok(Visibility::RateLimited(api::rate_limit_wait(
            response.headers(),
        )));
    }
    if status.is_server_error() {
        return Err(format!(
            "GitHub could not check repository visibility: {status}"
        ));
    }
    if status != reqwest::StatusCode::OK {
        return Ok(Visibility::NotPublic);
    }
    let body: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
    Ok(
        if body.get("private") == Some(&serde_json::Value::Bool(false)) {
            Visibility::Public
        } else {
            Visibility::NotPublic
        },
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    installs: u32,
    fetched_at: u64,
}

type Cache = HashMap<String, CacheEntry>;

/// Serializes the read-merge-write of the cache file across concurrent
/// lookups; held only for the file I/O, never across a request.
static CACHE_FILE_LOCK: Mutex<()> = Mutex::new(());

fn cache_key(key: &InstallCountKey) -> String {
    format!("{}/{}", key.source, key.name)
}

/// A missing or unreadable cache is an empty one: the counts are a courtesy,
/// so a damaged file just costs a refetch.
fn load_cache(path: &Path) -> Cache {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_fresh_entries(path: &Path, fresh: Cache) -> std::io::Result<()> {
    if fresh.is_empty() {
        return Ok(());
    }
    let _guard = CACHE_FILE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut cache = load_cache(path);
    cache.extend(fresh);
    let text = serde_json::to_vec(&cache)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::atomic_file::replace(path, &text, None, crate::atomic_file::Sync::None)
}

fn is_fresh(entry: &CacheEntry, now: u64) -> bool {
    // An entry stamped in the future (clock moved back) cannot be trusted.
    entry.fetched_at <= now && now - entry.fetched_at < CACHE_TTL_SECS
}

/// Concurrent callers of the same key share one run of the work and its
/// result; the entry is dropped when the work finishes, so a later call runs
/// the work again.
struct Inflight<T> {
    cells: Mutex<HashMap<String, Arc<OnceCell<T>>>>,
}

impl<T: Clone> Inflight<T> {
    fn new() -> Self {
        Self {
            cells: Mutex::new(HashMap::new()),
        }
    }

    async fn run(&self, key: &str, work: impl Future<Output = T>) -> T {
        let cell = Arc::clone(
            self.cells
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(key.to_string())
                .or_default(),
        );
        let value = cell.get_or_init(|| work).await.clone();
        let mut cells = self
            .cells
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cells.get(key).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
            cells.remove(key);
        }
        value
    }
}

#[derive(Default)]
struct SchedulerState {
    github_blocked_until: Option<Instant>,
    skills_blocked_until: Option<Instant>,
    /// "not public", failed or no-count answers, by key, with their expiry.
    /// A public verdict is never stored: a repo can turn private.
    negative: HashMap<String, Instant>,
}

/// The one process-wide gate in front of GitHub and skills.sh, all in memory:
/// every lookup shares its concurrency limit, in-flight requests, rate-limit
/// cooldowns and negative answers, so reopening skill pages over and over
/// cannot drain GitHub's anonymous 60 requests an hour.
pub struct InstallScheduler {
    spacing: Duration,
    permits: Arc<Semaphore>,
    state: Mutex<SchedulerState>,
    count_inflight: Inflight<Result<Option<u32>, String>>,
}

/// The scheduler the Tauri command uses.
pub fn shared_scheduler() -> Arc<InstallScheduler> {
    static SCHEDULER: OnceLock<Arc<InstallScheduler>> = OnceLock::new();
    Arc::clone(SCHEDULER.get_or_init(|| Arc::new(InstallScheduler::new(REQUEST_SPACING))))
}

impl InstallScheduler {
    pub fn new(spacing: Duration) -> Self {
        Self {
            spacing,
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS)),
            state: Mutex::new(SchedulerState::default()),
            count_inflight: Inflight::new(),
        }
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut SchedulerState) -> R) -> R {
        f(&mut self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn is_negative(&self, id: &str) -> bool {
        self.with_state(|state| match state.negative.get(id) {
            Some(expires) if Instant::now() < *expires => true,
            Some(_) => {
                state.negative.remove(id);
                false
            }
            None => false,
        })
    }

    fn remember_negative(&self, id: &str) {
        self.with_state(|state| {
            state
                .negative
                .insert(id.to_string(), Instant::now() + NEGATIVE_TTL);
        });
    }

    fn github_blocked(&self) -> bool {
        self.with_state(|state| state.github_blocked_until)
            .is_some_and(|until| Instant::now() < until)
    }

    fn skills_blocked(&self) -> bool {
        self.with_state(|state| state.skills_blocked_until)
            .is_some_and(|until| Instant::now() < until)
    }

    async fn acquire(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.permits).acquire_owned().await.ok()
    }

    /// Frees the slot `spacing` after the request, without making the caller
    /// wait for it.
    fn release_after_spacing(&self, permit: OwnedSemaphorePermit) {
        let spacing = self.spacing;
        tokio::spawn(async move {
            tokio::time::sleep(spacing).await;
            drop(permit);
        });
    }

    /// Whether a request for `id` (a skill of `repo_id`) may still go out:
    /// nothing remembered or cooling down says no.
    fn may_request(&self, id: &str, repo_id: &str) -> bool {
        !(self.is_negative(id)
            || self.is_negative(repo_id)
            || self.github_blocked()
            || self.skills_blocked())
    }

    /// One skill's count, or `None` when it cannot be asked for or answered.
    /// Each request takes one slot and holds it through its own GitHub
    /// visibility check and the skills.sh call: a verdict is never shared,
    /// because a repo can turn private between two requests. Only callers
    /// asking for the very same skill share one run and its count.
    async fn installs<A: InstallsApi>(
        &self,
        api: &A,
        key: &InstallCountKey,
    ) -> Result<Option<u32>, String> {
        let id = format!("skill:{}", cache_key(key));
        let repo_id = format!("repo:{}", key.source);
        if !self.may_request(&id, &repo_id) {
            return Ok(None);
        }
        self.count_inflight
            .run(&id, async {
                let Some(permit) = self.acquire().await else {
                    return Ok(None);
                };
                // Queuing for a slot can outlast a cooldown or another
                // task's NotPublic answer.
                if !self.may_request(&id, &repo_id) {
                    return Ok(None);
                }
                let verdict =
                    tokio::time::timeout(FETCH_TIMEOUT, api.is_public_repo(&key.source)).await;
                match verdict {
                    Ok(Ok(Visibility::Public)) => {}
                    Ok(Ok(Visibility::RateLimited(wait))) => {
                        self.release_after_spacing(permit);
                        self.with_state(|state| {
                            state.github_blocked_until = Some(Instant::now() + wait);
                        });
                        return Ok(None);
                    }
                    failed => {
                        self.release_after_spacing(permit);
                        self.remember_negative(&repo_id);
                        return match failed {
                            Ok(Err(message)) => Err(message),
                            Err(timeout) => {
                                Err(format!("GitHub visibility check timed out: {timeout}"))
                            }
                            _ => Ok(None),
                        };
                    }
                }
                // Another task may have recorded a newer answer meanwhile.
                if !self.may_request(&id, &repo_id) {
                    return Ok(None);
                }
                let result =
                    tokio::time::timeout(FETCH_TIMEOUT, api.installs(&key.source, &key.name)).await;
                self.release_after_spacing(permit);
                match result {
                    Ok(Ok(installs)) => Ok(Some(installs)),
                    Ok(Err(InstallsFailure::RateLimited(wait))) => {
                        self.with_state(|state| {
                            state.skills_blocked_until = Some(Instant::now() + wait);
                        });
                        Ok(None)
                    }
                    Ok(Err(InstallsFailure::NotListed)) => {
                        self.remember_negative(&id);
                        Ok(None)
                    }
                    Ok(Err(InstallsFailure::Other(message))) => {
                        self.remember_negative(&id);
                        Err(message)
                    }
                    Err(timeout) => {
                        self.remember_negative(&id);
                        Err(format!("Catalog count request timed out: {timeout}"))
                    }
                }
            })
            .await
    }
}

/// Looks up each key's install count: a cache entry younger than 24 h is
/// used as-is; the rest go through `scheduler`, which shares its pacing,
/// in-flight requests, cooldowns and negative answers with every other call.
/// Before any skills.sh request, GitHub must confirm the repo is public right
/// now (never cached, since a repo can turn private); otherwise nothing is
/// sent. A failed fetch (offline, unknown skill, private repo, rate limit)
/// falls back to a stale cached count, else `None` - never an error. Results
/// keep the order of `keys`.
pub async fn lookup_install_counts<A: InstallsApi>(
    api: Arc<A>,
    scheduler: Arc<InstallScheduler>,
    cache_path: &Path,
    keys: Vec<InstallCountKey>,
    now: u64,
) -> Vec<InstallCount> {
    lookup_install_counts_with_report(api, scheduler, cache_path, keys, now, |_, _| {}).await
}

/// Reports the first lookup failure in a batch and any failure to persist successful counts.
pub async fn lookup_install_counts_with_report<A: InstallsApi>(
    api: Arc<A>,
    scheduler: Arc<InstallScheduler>,
    cache_path: &Path,
    keys: Vec<InstallCountKey>,
    now: u64,
    mut report: impl FnMut(&'static str, CoreError),
) -> Vec<InstallCount> {
    let cache = load_cache(cache_path);
    let mut counts: HashMap<String, Option<u32>> = HashMap::new();
    let mut queue: Vec<InstallCountKey> = Vec::new();
    for key in &keys {
        let id = cache_key(key);
        if counts.contains_key(&id) {
            continue;
        }
        if !is_lookup_key(key) {
            counts.insert(id, None);
            continue;
        }
        match cache.get(&id) {
            Some(entry) if is_fresh(entry, now) => {
                counts.insert(id, Some(entry.installs));
            }
            _ => {
                counts.insert(id, None);
                queue.push(key.clone());
            }
        }
    }

    let mut lookups = tokio::task::JoinSet::new();
    for key in queue {
        let api = Arc::clone(&api);
        let scheduler = Arc::clone(&scheduler);
        lookups.spawn(async move {
            let installs = scheduler.installs(&*api, &key).await;
            (key, installs)
        });
    }

    let mut fresh = Cache::new();
    let mut lookup_error = None;
    while let Some(joined) = lookups.join_next().await {
        let (key, result) = match joined {
            Ok(value) => value,
            Err(error) => {
                lookup_error.get_or_insert_with(|| error.to_string());
                continue;
            }
        };
        let id = cache_key(&key);
        let installs = result.unwrap_or_else(|error| {
            lookup_error.get_or_insert(error);
            None
        });
        match installs {
            Some(installs) => {
                fresh.insert(
                    id.clone(),
                    CacheEntry {
                        installs,
                        fetched_at: now,
                    },
                );
                counts.insert(id, Some(installs));
            }
            None => {
                counts.insert(id.clone(), cache.get(&id).map(|e| e.installs));
            }
        }
    }
    if let Some(message) = lookup_error {
        report(
            "lookup_install_counts",
            CoreError::new(ErrorCode::Io, message),
        );
    }
    if let Err(error) = save_fresh_entries(cache_path, fresh) {
        report("save_install_counts", CoreError::io(cache_path, error));
    }

    keys.into_iter()
        .map(|key| {
            let installs = counts.get(&cache_key(&key)).copied().flatten();
            InstallCount {
                source: key.source,
                name: key.name,
                installs,
            }
        })
        .collect()
}
