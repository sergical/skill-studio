//! Read-only GitHub CLI lookups for source trees and commits, using the caller's login.

use std::path::PathBuf;
use std::process::{Command, Output};

use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::skill_update_check::{CommitInfo, CommitLookup, SourceTreeLookup};

use skill_studio_core::plugin_release::hosted::{
    CommitLookup as PluginCommitLookup, ManifestFetch, PluginRemote, PublishedPlugins,
};
use skill_studio_core::plugin_release::LocalPluginManifestLookup;
use skill_studio_core::{OpContext, Runtime};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Runs `gh` and returns its raw `Output`, or the `std::io::Error` from
/// failing to spawn it at all. A trait, not a bare fn pointer, so tests can
/// script stdout/stderr/exit code without spawning a real `gh` process.
pub trait GhRunner: Send + Sync {
    fn run(&self, args: &[&str]) -> std::io::Result<Output>;
}

/// [`GhRunner`] backed by a real `gh` binary on disk.
pub struct RealGhRunner {
    pub gh_bin: PathBuf,
    #[cfg(feature = "telemetry")]
    parent: Option<crate::telemetry::CommandSpan>,
}

impl RealGhRunner {
    fn new(gh_bin: PathBuf) -> Self {
        Self {
            gh_bin,
            #[cfg(feature = "telemetry")]
            parent: crate::telemetry::CommandSpan::current(),
        }
    }
}

impl GhRunner for RealGhRunner {
    fn run(&self, args: &[&str]) -> std::io::Result<Output> {
        #[cfg(feature = "telemetry")]
        let mut timing = crate::telemetry::ProcessTiming::with_parent(
            std::path::Path::new("gh"),
            &[],
            self.parent,
        );
        let output = Command::new(&self.gh_bin).args(args).output()?;
        #[cfg(feature = "telemetry")]
        {
            timing.succeeded = output.status.success();
        }
        Ok(output)
    }
}

/// Runs `gh <args>` and returns stdout, or a [`CoreError`] built from
/// stderr (falling back to stdout, then a generic message) on a non-zero
/// exit or a failure to spawn `gh` at all.
fn run_gh(runner: &dyn GhRunner, args: &[&str]) -> Result<Vec<u8>, CoreError> {
    let output = runner
        .run(args)
        .map_err(|e| CoreError::new(ErrorCode::Unsupported, format!("failed to run gh: {e}")))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let message = if !output.stderr.is_empty() {
        String::from_utf8_lossy(&output.stderr).into_owned()
    } else if !output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        format!("gh exited with {:?}", output.status.code())
    };
    Err(CoreError::new(ErrorCode::Unsupported, message))
}

/// Checks installed skills against their registered sources with the caller's scoped tools.
pub fn check_for_updates(
    rt: &Runtime,
    ctx: &OpContext,
    req: &skill_studio_core::dto::ScanRequest,
) -> Result<skill_studio_core::ops::OutdatedReport, CoreError> {
    let Some(binary) = rt
        .ports
        .tools
        .as_ref()
        .and_then(|tools| tools.find_binary("gh"))
    else {
        let local = LocalPluginManifestLookup::for_runtime(rt);
        return skill_studio_core::ops::outdated(
            rt,
            ctx,
            req,
            &crate::NoGhLookup,
            &crate::NoGhLookup,
            &local,
        );
    };
    let remote = GhUpdateLookup::new(&binary, rt, ctx);
    let published = PublishedPlugins::new(rt, &remote);
    skill_studio_core::ops::outdated(rt, ctx, req, &remote, &remote, &published)
}

/// [`check_for_updates`] for each installed copy, keyed by lifecycle owner, so
/// two same-name copies in different scopes keep their own answers. `None`
/// when `gh` is not on the runtime's tool path.
pub fn check_owner_updates(
    rt: &Runtime,
    ctx: &OpContext,
    req: &skill_studio_core::dto::ScanRequest,
) -> Option<
    Result<
        BTreeMap<skill_studio_core::identity::OwnerId, skill_studio_core::ops::OwnerCurrency>,
        CoreError,
    >,
> {
    let binary = rt.ports.tools.as_ref()?.find_binary("gh")?;
    let remote = GhUpdateLookup::new(&binary, rt, ctx);
    Some(skill_studio_core::ops::outdated_by_owner(
        rt, ctx, req, &remote, &remote,
    ))
}

/// [`check_owner_updates`] over an inventory the caller already scanned.
/// `None` when `gh` is not on the runtime's tool path.
pub(crate) fn owner_updates_in(
    rt: &Runtime,
    ctx: &OpContext,
    inventory: &skill_studio_core::dto::Inventory,
) -> Option<
    Result<
        BTreeMap<skill_studio_core::identity::OwnerId, skill_studio_core::ops::OwnerCurrency>,
        CoreError,
    >,
> {
    let binary = rt.ports.tools.as_ref()?.find_binary("gh")?;
    let remote = GhUpdateLookup::new(&binary, rt, ctx);
    Some(skill_studio_core::ops::outdated_owners_in(
        rt, ctx, inventory, &remote, &remote,
    ))
}

/// True when `gh` says it has no login; every later call would fail the same way.
pub fn is_gh_signed_out(message: &str) -> bool {
    message.contains("gh auth login")
}

/// The same cancellable process runner serves every source in one update check.
struct GhUpdateLookup<'a> {
    binary: &'a std::path::Path,
    rt: &'a Runtime,
    ctx: &'a OpContext,
    /// When plugin release checks stop. The first one sets it, so other
    /// lookups that run before it do not use up its time.
    plugin_deadline: std::sync::OnceLock<std::time::Duration>,
    /// The first "not logged in" answer. Later lookups return it without running `gh`.
    signed_out: std::sync::OnceLock<String>,
}

impl<'a> GhUpdateLookup<'a> {
    fn new(binary: &'a std::path::Path, rt: &'a Runtime, ctx: &'a OpContext) -> Self {
        Self {
            binary,
            rt,
            ctx,
            plugin_deadline: std::sync::OnceLock::new(),
            signed_out: std::sync::OnceLock::new(),
        }
    }

    fn plugin_query(&self, path: &str, field: &str) -> Result<String, String> {
        let now = self.rt.ports.clock.monotonic();
        let left = self
            .plugin_deadline
            .get_or_init(|| now + std::time::Duration::from_secs(30))
            .saturating_sub(now);
        if left.is_zero() {
            return Err("GitHub check timed out".into());
        }
        self.query(
            &["api", path, "--jq", field, "--hostname", "github.com"],
            left,
        )
        .map_err(|error| error.message)
    }

    fn query(&self, args: &[&str], timeout: std::time::Duration) -> Result<String, CoreError> {
        if let Some(message) = self.signed_out.get() {
            return Err(CoreError::new(ErrorCode::Unsupported, message.clone()));
        }
        let result = self.run_query(args, timeout);
        if let Err(error) = &result {
            if is_gh_signed_out(&error.message) {
                let _ = self.signed_out.set(error.message.clone());
            }
        }
        result
    }

    fn run_query(&self, args: &[&str], timeout: std::time::Duration) -> Result<String, CoreError> {
        self.ctx.checkpoint()?;
        let process =
            self.rt.ports.spawner.as_ref().ok_or_else(|| {
                CoreError::new(ErrorCode::Unsupported, "GitHub CLI is unavailable")
            })?;
        let result = process.run(
            &skill_studio_core::ports::ProcessSpec {
                program: self.binary.to_string_lossy().into_owned(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: Some(self.rt.scope.home.lexical.clone()),
                env: vec![("GH_PROMPT_DISABLED".into(), "1".into())],
                timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            },
            self.ctx.cancel.as_ref(),
        )?;
        if result.timed_out {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                "GitHub check timed out",
            ));
        }
        if result.status == Some(0) {
            return Ok(result.stdout);
        }
        let message = if !result.stderr.is_empty() {
            result.stderr
        } else if !result.stdout.is_empty() {
            result.stdout
        } else {
            format!("gh exited with {:?}", result.status)
        };
        Err(CoreError::new(ErrorCode::Unsupported, message))
    }
}

impl PluginRemote for GhUpdateLookup<'_> {
    fn manifest(&self, path: &str) -> ManifestFetch {
        ManifestFetch::from_gh(self.plugin_query(path, ".content"))
    }
    fn commit_sha(&self, owner: &str, repo: &str, git_ref: &str) -> PluginCommitLookup {
        PluginCommitLookup::from_gh(
            self.plugin_query(&format!("repos/{owner}/{repo}/commits/{git_ref}"), ".sha"),
        )
    }
}

/// [`SourceTreeLookup`] over `gh api repos/<repo>/git/trees/HEAD?recursive=1`,
/// one call per repo, returning every subtree's SHA at once so a caller
/// checking many skills from the same repo never re-fetches it.
pub struct GhSourceTreeLookup {
    runner: Arc<dyn GhRunner>,
}

impl GhSourceTreeLookup {
    /// A `GhSourceTreeLookup` that shells the real `gh` binary at `gh_bin`.
    pub fn new(gh_bin: PathBuf) -> Self {
        Self {
            runner: Arc::new(RealGhRunner::new(gh_bin)),
        }
    }

    /// For tests: a `GhSourceTreeLookup` over a scripted [`GhRunner`].
    pub fn with_runner(runner: Arc<dyn GhRunner>) -> Self {
        Self { runner }
    }
}

impl SourceTreeLookup for GhSourceTreeLookup {
    fn tree_shas_at_head(&self, repo: &str) -> Result<HashMap<String, String>, CoreError> {
        read_tree(repo, |args| run_gh(self.runner.as_ref(), args))
    }
}

// Tree and commit lookups retain the GitHub client’s timeout. The shared
// marketplace deadline applies only to plugin release checks.
impl SourceTreeLookup for GhUpdateLookup<'_> {
    fn tree_shas_at_head(&self, repo: &str) -> Result<HashMap<String, String>, CoreError> {
        read_tree(repo, |args| {
            self.query(args, std::time::Duration::MAX)
                .map(String::into_bytes)
        })
    }
}

fn read_tree(
    repo: &str,
    fetch: impl FnOnce(&[&str]) -> Result<Vec<u8>, CoreError>,
) -> Result<HashMap<String, String>, CoreError> {
    let api_path = format!("repos/{repo}/git/trees/HEAD?recursive=1");
    // No `--jq` filter here (unlike the other two lookups): the response
    // must be inspected for `truncated` before its `tree` entries are
    // trusted, and `--jq` would already have thrown that field away.
    let stdout = fetch(&["api", &api_path])?;
    parse_tree_response(repo, &stdout)
}

/// Parses a `gh api repos/<repo>/git/trees/HEAD?recursive=1` response body.
/// A `truncated: true` response means GitHub's recursive listing stopped
/// early - the caller cannot tell "not in the tree" from "not fetched yet"
/// for the paths past the cutoff, so this is an error naming the repo
/// rather than a partial (and silently misleading) map.
pub fn parse_tree_response(
    repo: &str,
    stdout: &[u8],
) -> Result<HashMap<String, String>, CoreError> {
    let value: serde_json::Value = serde_json::from_slice(stdout).map_err(|e| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("{repo}: could not parse tree listing: {e}"),
        )
    })?;
    if value.get("truncated").and_then(serde_json::Value::as_bool) == Some(true) {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!("{repo}: tree listing truncated"),
        ));
    }
    let mut shas = HashMap::new();
    for entry in value
        .get("tree")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        if entry.get("type").and_then(serde_json::Value::as_str) != Some("tree") {
            continue;
        }
        let (Some(path), Some(sha)) = (
            entry.get("path").and_then(serde_json::Value::as_str),
            entry.get("sha").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        shas.insert(path.to_string(), sha.to_string());
    }
    Ok(shas)
}

/// [`CommitLookup`] over `gh api repos/<repo>/commits?path=<path>&per_page=1`
/// - the same call the desktop's dotagents currency check already made.
pub struct GhCommitLookup {
    runner: Arc<dyn GhRunner>,
}

impl GhCommitLookup {
    /// A `GhCommitLookup` that shells the real `gh` binary at `gh_bin`.
    pub fn new(gh_bin: PathBuf) -> Self {
        Self {
            runner: Arc::new(RealGhRunner::new(gh_bin)),
        }
    }

    /// For tests: a `GhCommitLookup` over a scripted [`GhRunner`].
    pub fn with_runner(runner: Arc<dyn GhRunner>) -> Self {
        Self { runner }
    }
}

impl CommitLookup for GhCommitLookup {
    fn latest_commit(
        &self,
        repo: &str,
        path: &str,
        at: Option<&str>,
    ) -> Result<Option<CommitInfo>, CoreError> {
        read_commit(repo, path, at, |args| run_gh(self.runner.as_ref(), args))
    }

    fn contains(&self, repo: &str, commit: &str, ancestor: &str) -> Result<bool, CoreError> {
        read_contains(repo, commit, ancestor, |args| {
            run_gh(self.runner.as_ref(), args)
        })
    }
}

impl CommitLookup for GhUpdateLookup<'_> {
    fn latest_commit(
        &self,
        repo: &str,
        path: &str,
        at: Option<&str>,
    ) -> Result<Option<CommitInfo>, CoreError> {
        read_commit(repo, path, at, |args| {
            self.query(args, std::time::Duration::MAX)
                .map(String::into_bytes)
        })
    }

    fn latest_commits(
        &self,
        repo: &str,
        paths: &[String],
        at: Option<&str>,
    ) -> HashMap<String, CommitInfo> {
        // Each path of a failed request is asked for on its own.
        read_commits(repo, paths, at, |args| {
            self.query(args, COMMIT_BATCH_TIMEOUT)
        })
        .unwrap_or_default()
    }

    fn contains(&self, repo: &str, commit: &str, ancestor: &str) -> Result<bool, CoreError> {
        read_contains(repo, commit, ancestor, |args| {
            self.query(args, std::time::Duration::MAX)
                .map(String::into_bytes)
        })
    }
}

/// `gh api repos/<repo>/compare/<ancestor>...<commit>`: GitHub reports
/// `ahead` when `ancestor` is in `commit`'s history, `identical` when they
/// are the same commit, and `behind` or `diverged` otherwise.
fn read_contains(
    repo: &str,
    commit: &str,
    ancestor: &str,
    fetch: impl FnOnce(&[&str]) -> Result<Vec<u8>, CoreError>,
) -> Result<bool, CoreError> {
    let encode =
        |value| percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC);
    let api_path = format!(
        "repos/{repo}/compare/{}...{}?per_page=1",
        encode(ancestor),
        encode(commit)
    );
    let stdout = fetch(&["api", &api_path, "--jq", ".status"])?;
    Ok(matches!(
        String::from_utf8_lossy(&stdout).trim(),
        "ahead" | "identical"
    ))
}

const COMMIT_BATCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// [`read_commit`] for many paths in one `gh api graphql` call. The answer
/// holds only the paths GitHub named a commit for. `at` is asked for as a full
/// commit sha or a branch, so a tag gives no answer here.
fn read_commits(
    repo: &str,
    paths: &[String],
    at: Option<&str>,
    fetch: impl FnOnce(&[&str]) -> Result<String, CoreError>,
) -> Result<HashMap<String, CommitInfo>, CoreError> {
    let Some((owner, name)) = repo.split_once('/') else {
        return Ok(HashMap::new());
    };
    let histories = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            // A JSON string is also a valid GraphQL string.
            let path = serde_json::Value::from(path.as_str());
            format!("p{index}:history(first:1,path:{path}){{nodes{{oid committedDate}}}}")
        })
        .collect::<Vec<_>>()
        .join(" ");
    let query = format!(
        "query=query($owner:String!,$name:String!,$at:String!){{repository(owner:$owner,name:$name)\
         {{object(expression:$at){{...on Commit{{{histories}}}}}}}}}"
    );
    let at = match at {
        None => "HEAD".to_owned(),
        Some(sha) if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => {
            sha.to_owned()
        }
        Some(branch) => format!("refs/heads/{branch}"),
    };
    let stdout = fetch(&[
        "api",
        "graphql",
        "-f",
        &query,
        "-f",
        &format!("owner={owner}"),
        "-f",
        &format!("name={name}"),
        "-f",
        &format!("at={at}"),
    ])?;
    let answer: serde_json::Value = serde_json::from_str(&stdout).map_err(|e| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("{repo}: could not parse commit listing: {e}"),
        )
    })?;
    let commits = &answer["data"]["repository"]["object"];
    Ok(paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| {
            let newest = &commits[format!("p{index}")]["nodes"][0];
            Some((
                path.clone(),
                CommitInfo {
                    sha: newest["oid"].as_str()?.to_owned(),
                    committed_at: newest["committedDate"].as_str().map(str::to_owned),
                },
            ))
        })
        .collect())
}

fn read_commit(
    repo: &str,
    path: &str,
    at: Option<&str>,
    fetch: impl FnOnce(&[&str]) -> Result<Vec<u8>, CoreError>,
) -> Result<Option<CommitInfo>, CoreError> {
    let encode =
        |value| percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC);
    let sha = at
        .map(|at| format!("&sha={}", encode(at)))
        .unwrap_or_default();
    let api_path = format!("repos/{repo}/commits?path={}&per_page=1{sha}", encode(path));
    // `@tsv` over `[.sha, .commit.committer.date]`, the same query the
    // desktop's own `GhCommitLookup` used before this ported it: one
    // call gets both the sha and the date, rather than a second lookup
    // just for "as of <date>".
    let stdout = fetch(&[
        "api",
        &api_path,
        "--jq",
        ".[0] | [.sha, .commit.committer.date] | @tsv",
    ])?;
    let stdout = String::from_utf8_lossy(&stdout);
    // Only the trailing newline `gh` appends is stripped here, not a
    // full `trim()`: an empty sha with a date still present (`.[0]` had
    // no `sha` but did have a `commit.committer.date`, an edge case
    // `gh`'s `--jq` can produce) leaves a leading tab that `splitn`
    // below relies on to land the date in the second field rather than
    // the first - a plain `trim()` would eat that tab too and shift the
    // date into the sha slot, reporting a bogus "update available".
    let line = stdout.trim_end_matches(['\n', '\r']);
    if line.is_empty() {
        return Ok(None);
    }
    let mut parts = line.splitn(2, '\t');
    let sha = parts.next().unwrap_or_default().to_string();
    let committed_at = parts.next().map(str::to_string);
    if sha.is_empty() {
        Ok(None)
    } else {
        Ok(Some(CommitInfo { sha, committed_at }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;
    use std::sync::Mutex;

    fn output(status: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(status << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    /// Flow: skills from many repos take 31 seconds to look up, and only
    /// then does the same check ask for its first plugin release.
    /// Expectation: the plugin check still gets its own 30 seconds, and only
    /// a plugin check that starts after those stops without an answer.
    /// A failure here means a slow run reports every plugin as unknown.
    #[test]
    fn plugin_checks_get_their_full_time_after_slow_skill_lookups() {
        use skill_studio_core::ports::{CancelToken, ProcessOutput, ProcessSpawner, ProcessSpec};
        use skill_studio_core::testing::{golden, FakeClock, FakeLease};
        struct SlowGh(Arc<FakeClock>);
        impl ProcessSpawner for SlowGh {
            fn run(
                &self,
                _: &ProcessSpec,
                _: &dyn CancelToken,
            ) -> Result<ProcessOutput, CoreError> {
                self.0.advance(std::time::Duration::from_secs(31));
                Ok(ProcessOutput {
                    status: Some(0),
                    stdout: "abc123".into(),
                    stderr: String::new(),
                    timed_out: false,
                })
            }
        }
        let home = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::at(0));
        let mut ports =
            golden::materialized_ports(Arc::new(crate::RealFs), Arc::new(FakeLease::default()));
        ports.clock = clock.clone();
        ports.spawner = Some(Arc::new(SlowGh(clock)));
        let rt = Runtime::new(&golden::scope_for("home", home.path()), ports).unwrap();
        let ctx = golden::ctx();
        let lookup = GhUpdateLookup::new(std::path::Path::new("gh"), &rt, &ctx);
        let release = || lookup.plugin_query("repos/o/r/commits/main", ".sha");

        lookup.latest_commit("o/skills", "a", None).unwrap();

        assert_eq!(release().as_deref(), Ok("abc123"));
        assert_eq!(release().unwrap_err(), "GitHub check timed out");
    }

    /// Scripted `GhRunner`: one queued `Output` per call, in order, and a
    /// record of the `args` each call received.
    struct ScriptedGhRunner {
        outputs: Mutex<Vec<Output>>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl ScriptedGhRunner {
        fn new(outputs: Vec<Output>) -> Self {
            Self {
                outputs: Mutex::new(outputs.into_iter().rev().collect()),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl GhRunner for ScriptedGhRunner {
        fn run(&self, args: &[&str]) -> std::io::Result<Output> {
            self.calls
                .lock()
                .unwrap()
                .push(args.iter().map(|s| (*s).to_string()).collect());
            Ok(self
                .outputs
                .lock()
                .unwrap()
                .pop()
                .expect("test script ran out of queued gh outputs"))
        }
    }

    /// Flow: `gh api` exits non-zero with a 403 rate-limit body on stderr.
    /// Expectation: `Err` whose message is neither "up to date" nor "update
    /// available" wording - a lookup failure must read as unknown, not as
    /// either currency state.
    /// A failure here means a non-zero exit was swallowed into `Ok`, or the
    /// error text leaked one of the currency labels.
    #[test]
    fn a_403_response_maps_to_an_error_or_names_the_leaked_currency_label() {
        let runner = ScriptedGhRunner::new(vec![output(
            1,
            "",
            r#"{"message":"API rate limit exceeded"}"#,
        )]);
        let lookup = GhSourceTreeLookup::with_runner(Arc::new(runner));
        let err = lookup.tree_shas_at_head("obra/write-tests").unwrap_err();
        assert!(err.message.contains("rate limit"));
        assert!(!err.message.to_lowercase().contains("up to date"));
        assert!(!err.message.to_lowercase().contains("update available"));
    }

    /// Flow: `gh` itself fails to spawn (offline, not installed).
    /// Expectation: the same `Err` shape as an API-level failure - the
    /// caller (`skills_sh_currency`) treats both as `Currency::Unknown`.
    /// A failure here means a spawn failure panics or is treated
    /// differently from an API error, instead of mapping to the same
    /// `CoreError`.
    #[test]
    fn a_spawn_failure_maps_to_the_same_error_shape_as_an_api_failure_or_names_the_difference() {
        struct FailingRunner;
        impl GhRunner for FailingRunner {
            fn run(&self, _args: &[&str]) -> std::io::Result<Output> {
                Err(std::io::Error::other("gh: command not found"))
            }
        }
        let lookup = GhSourceTreeLookup::with_runner(Arc::new(FailingRunner));
        let err = lookup.tree_shas_at_head("obra/write-tests").unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert!(err.message.contains("gh: command not found"));
    }

    /// Flow: `GhCommitLookup` against a path with no commits, where `gh`'s
    /// `@tsv` rendering of `[null, null]` is an empty (tab-only) line.
    /// Expectation: `Ok(None)`, not `Ok(Some(CommitInfo { sha: "", .. }))`.
    /// A failure here means an empty sha was treated as a real commit.
    #[test]
    fn commit_lookup_empty_sha_reads_as_no_commits_or_names_the_fake_sha() {
        let runner = ScriptedGhRunner::new(vec![output(0, "\t\n", "")]);
        let lookup = GhCommitLookup::with_runner(Arc::new(runner));
        let result = lookup
            .latest_commit("obra/write-tests", "skills/x", None)
            .unwrap();
        assert_eq!(result, None);
    }

    /// Flow: `gh`'s `@tsv` rendering of `[null, "<date>"]` - an empty sha
    /// column followed by a populated date column, the shape `.[0]` produces
    /// when a commit exists for the date field alone but `sha` came back
    /// null (an edge case a plain `trim()` mishandles: it would eat the
    /// leading tab along with the trailing newline, leaving one token that
    /// `splitn` reads as a non-empty sha).
    /// Expectation: `Ok(None)` - the same "no commits" result as an
    /// all-empty line, not `Ok(Some(CommitInfo { sha: "<date>", .. }))`.
    /// A failure here means the date shifted into the sha slot, which
    /// `dotagents_currency`/`fork_currency` would then compare against the
    /// installed commit and report a false "update available".
    #[test]
    fn commit_lookup_empty_sha_with_a_date_reads_as_no_commits_or_names_the_shifted_date() {
        let runner = ScriptedGhRunner::new(vec![output(0, "\t2026-02-01T00:00:00Z\n", "")]);
        let lookup = GhCommitLookup::with_runner(Arc::new(runner));
        let result = lookup
            .latest_commit("obra/write-tests", "skills/x", None)
            .unwrap();
        assert_eq!(result, None);
    }

    /// Flow: `GhCommitLookup` against a path with a real commit - `gh`'s
    /// `@tsv` line carries the sha and the committer date.
    /// Expectation: `Ok(Some(CommitInfo { sha, committed_at: Some(date) }))` -
    /// the date travels with the sha in one call, not a second lookup.
    /// A failure here means the date column was dropped or swapped with the
    /// sha.
    #[test]
    fn commit_lookup_reads_sha_and_committer_date_from_one_tsv_line() {
        let runner = ScriptedGhRunner::new(vec![output(0, "abc123\t2026-02-01T00:00:00Z\n", "")]);
        let lookup = GhCommitLookup::with_runner(Arc::new(runner));
        let result = lookup
            .latest_commit("obra/write-tests", "skills/x", None)
            .unwrap()
            .unwrap();
        assert_eq!(result.sha, "abc123");
        assert_eq!(result.committed_at.as_deref(), Some("2026-02-01T00:00:00Z"));
    }

    /// Flow: a wildcard follows `feature/x`, and its lock commit differs
    /// from the newest commit for the skill.
    /// Expectation: the commit lookup reads that branch, and the compare
    /// answer `ahead` means the lock commit already has the newest one.
    #[test]
    fn a_branch_lookup_reads_the_branch_and_compare_answers_containment() {
        let runner = Arc::new(ScriptedGhRunner::new(vec![
            output(0, "new\t2026-02-01T00:00:00Z\n", ""),
            output(0, "ahead\n", ""),
            output(0, "diverged\n", ""),
        ]));
        let lookup = GhCommitLookup::with_runner(runner.clone());
        lookup
            .latest_commit("o/r", "skills/x", Some("feature/x"))
            .unwrap();
        assert!(lookup.contains("o/r", "head", "new").unwrap());
        assert!(!lookup.contains("o/r", "old", "new").unwrap());
        let calls = runner.calls.lock().unwrap();
        assert!(calls[0][1].contains("path=skills%2Fx"), "{:?}", calls[0]);
        assert!(calls[0][1].contains("sha=feature%2Fx"), "{:?}", calls[0]);
        assert!(calls[1][1].contains("compare/new...head"), "{:?}", calls[1]);
    }

    /// Flow: two skills of one repo follow `main`; GitHub names a commit for
    /// one path and none for the other.
    /// Expectation: one `gh` call that asks for the branch, and an answer
    /// that leaves out the path with no commit, so it is not read as current.
    #[test]
    fn a_batched_commit_lookup_answers_only_the_paths_github_names_a_commit_for() {
        let calls = Mutex::new(Vec::new());
        let paths = ["skills/x".to_owned(), "skills/\"y".to_owned()];
        let found = read_commits("o/r", &paths, Some("main"), |args| {
            calls.lock().unwrap().push(args.join(" "));
            Ok(r#"{"data":{"repository":{"object":{
                "p0":{"nodes":[{"oid":"abc","committedDate":"2026-02-01T00:00:00Z"}]},
                "p1":{"nodes":[]}}}}}"#
                .to_owned())
        })
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found["skills/x"].sha, "abc");
        let calls = calls.into_inner().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].contains("at=refs/heads/main"), "{}", calls[0]);
        assert!(calls[0].contains(r#"path:"skills/\"y""#), "{}", calls[0]);
    }

    /// Flow: the tree endpoint's real JSON shape, `tree[]` entries plus a
    /// two-column parse of path and sha.
    /// Expectation: every `"tree"`-typed entry is keyed by path, `"blob"`
    /// entries are skipped.
    /// A failure here means a blob (file) entry leaked into the map, or a
    /// path/sha pair was dropped or swapped.
    #[test]
    fn tree_response_parses_tree_entries_by_path_or_names_the_dropped_entry() {
        let body = serde_json::json!({
            "sha": "head-sha",
            "truncated": false,
            "tree": [
                {"path": "skills/a", "type": "tree", "sha": "sha-a"},
                {"path": "skills/a/SKILL.md", "type": "blob", "sha": "sha-blob"},
                {"path": "skills/b", "type": "tree", "sha": "sha-b"},
            ]
        });
        let runner = ScriptedGhRunner::new(vec![output(0, &body.to_string(), "")]);
        let lookup = GhSourceTreeLookup::with_runner(Arc::new(runner));
        let shas = lookup.tree_shas_at_head("obra/write-tests").unwrap();
        assert_eq!(shas.get("skills/a"), Some(&"sha-a".to_string()));
        assert_eq!(shas.get("skills/b"), Some(&"sha-b".to_string()));
        assert_eq!(shas.len(), 2);
    }

    /// Flow: the tree endpoint reports `truncated: true` (a repo with more
    /// subtrees than one recursive listing covers).
    /// Expectation: `Err` naming the repo and "truncated", not an empty or
    /// partial map that would read as "no skill folder here".
    /// A failure here means truncation was ignored and a real skill folder
    /// past the cutoff silently read as `Currency::Unknown` with no error
    /// on record, or names the wrong repo.
    #[test]
    fn truncated_tree_response_is_an_error_or_names_the_silent_truncation() {
        let body = serde_json::json!({
            "sha": "head-sha",
            "truncated": true,
            "tree": [{"path": "skills/a", "type": "tree", "sha": "sha-a"}]
        });
        let runner = ScriptedGhRunner::new(vec![output(0, &body.to_string(), "")]);
        let lookup = GhSourceTreeLookup::with_runner(Arc::new(runner));
        let err = lookup.tree_shas_at_head("obra/write-tests").unwrap_err();
        assert!(err.message.contains("obra/write-tests"));
        assert!(err.message.contains("truncated"));
    }
}
