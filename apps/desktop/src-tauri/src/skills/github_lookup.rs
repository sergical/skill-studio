// ============================================================================
// Skills Module - github_lookup
// Read-only GitHub lookups for installs and split-copy updates, through the
// user's own `gh` login. The update check uses the core's lookups instead.
// ============================================================================

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use super::executable_path::{is_executable_file, pick_executable_line};

/// Looks up the newest commit that touched `path` in `repo`, so the real `gh`
/// implementation and a fake recorder can share one signature in tests.
/// Implementors must be `Sync`: callers share one `&dyn CommitLookup`
/// across threads.
pub trait CommitLookup: Sync {
    /// Returns `(sha, committer date)` for the newest commit touching `path`
    /// in `repo`, at or before `until` when given, or `Ok(None)` when the
    /// path has no commits (yet).
    fn latest_commit(
        &self,
        repo: &str,
        path: &str,
        until: Option<&str>,
    ) -> Result<Option<(String, String)>, String>;

    /// Add-operation lookup. Legacy implementations keep working, while the
    /// real implementation applies the shared cancellation and deadline.
    fn latest_commit_controlled(
        &self,
        repo: &str,
        path: &str,
        until: Option<&str>,
        control: &super::skill_process::AddOperationControl,
    ) -> Result<Option<(String, String)>, String> {
        control.check_message()?;
        let result = self.latest_commit(repo, path, until);
        control.check_message()?;
        result
    }
}

/// Real `CommitLookup` backed by the `gh` CLI.
pub struct GhCommitLookup {
    pub gh_bin: PathBuf,
}

impl CommitLookup for GhCommitLookup {
    fn latest_commit(
        &self,
        repo: &str,
        path: &str,
        until: Option<&str>,
    ) -> Result<Option<(String, String)>, String> {
        let mut api_path = format!(
            "repos/{repo}/commits?path={}&per_page=1",
            urlencoding::encode(path)
        );
        if let Some(until) = until {
            // Writing to a `String` never fails.
            let _ = write!(api_path, "&until={}", urlencoding::encode(until));
        }

        let stdout_bytes = super::gh_cli::run_gh(
            &self.gh_bin,
            &[
                "api",
                &api_path,
                "--jq",
                ".[0] | [.sha, .commit.committer.date] | @tsv",
            ],
            None,
        )
        .map_err(|e| e.message())?;

        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let line = stdout.trim();
        if line.is_empty() {
            return Ok(None);
        }
        let mut parts = line.splitn(2, '\t');
        let sha = parts.next().unwrap_or_default().to_string();
        let date = parts.next().unwrap_or_default().to_string();
        if sha.is_empty() {
            return Ok(None);
        }
        Ok(Some((sha, date)))
    }

    fn latest_commit_controlled(
        &self,
        repo: &str,
        path: &str,
        until: Option<&str>,
        control: &super::skill_process::AddOperationControl,
    ) -> Result<Option<(String, String)>, String> {
        let mut api_path = format!(
            "repos/{repo}/commits?path={}&per_page=1",
            urlencoding::encode(path)
        );
        if let Some(until) = until {
            // Writing to a `String` never fails.
            let _ = write!(api_path, "&until={}", urlencoding::encode(until));
        }
        let stdout = super::gh_cli::run_gh_controlled(
            &self.gh_bin,
            &[
                "api",
                &api_path,
                "--jq",
                ".[0] | [.sha, .commit.committer.date] | @tsv",
            ],
            control,
        )
        .map_err(|error| error.message())?;
        let stdout = String::from_utf8_lossy(&stdout);
        let mut parts = stdout.trim().splitn(2, '\t');
        let sha = parts.next().unwrap_or_default().to_string();
        if sha.is_empty() {
            return Ok(None);
        }
        Ok(Some((sha, parts.next().unwrap_or_default().to_string())))
    }
}

/// Looks up every subtree's SHA at HEAD for a skills.sh source repo, one
/// call per repo rather than one per skill folder in it. Implementors must
/// be `Sync`: callers share one `&dyn TreeLookup` across threads.
pub trait TreeLookup: Sync {
    /// Returns every subtree path in `repo` mapped to its git tree SHA at
    /// HEAD (uncached - the shared `RepositoryCheck` provides the
    /// one-call-per-repo guarantee).
    fn tree_shas_at_head_uncached(&self, repo: &str) -> Result<HashMap<String, String>, String>;
}

/// Real `TreeLookup` backed by the `gh` CLI, over the same
/// `repos/<repo>/git/trees/HEAD?recursive=1` shape as
/// `skill_studio_host::GhSourceTreeLookup`, on the desktop's `gh_cli::run_gh`
/// wrapper so its errors keep the plain `String` shape of `CommitLookup`.
pub struct GhTreeLookup {
    pub gh_bin: PathBuf,
}

impl TreeLookup for GhTreeLookup {
    fn tree_shas_at_head_uncached(&self, repo: &str) -> Result<HashMap<String, String>, String> {
        let api_path = format!("repos/{repo}/git/trees/HEAD?recursive=1");
        // No `--jq` filter here (unlike `GhCommitLookup`): the response must
        // be inspected for `truncated` before its `tree` entries are
        // trusted, and `--jq` would already have thrown that field away.
        let stdout_bytes = super::gh_cli::run_gh(&self.gh_bin, &["api", &api_path], None)
            .map_err(|e| e.message())?;
        skill_studio_host::parse_tree_response(repo, &stdout_bytes).map_err(|error| error.message)
    }
}

/// Resolve `gh` on `$PATH` via a login shell. Returns `None` when
/// `gh` is not installed.
pub(crate) fn resolve_gh_binary() -> Option<PathBuf> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    let output = std::process::Command::new(&shell)
        .arg("-lc")
        .arg("command -v gh")
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    pick_executable_line(&stdout, is_executable_file)
}
