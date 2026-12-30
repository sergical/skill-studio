//! Reads getsentry/dotagents' own bookkeeping files - `agents.lock` (what's
//! actually resolved on disk, including the pinned commit) and `agents.toml`
//! (what the user declared, including an optional ref) - so
//! `skill_update_check` can tell a dotagents-managed skill's installed commit
//! from its declared ref without re-deriving either from the skill directory
//! itself. Pure reads through [`crate::ports::ScopeFs`]: missing files are
//! not an error, just an empty result.
//!
//! Ported from the desktop app's `skills/dotagents_ledger.rs`. Like
//! [`crate::lock_file`], the core never resolves `~/.agents` itself: callers
//! pass the already-normalized `agents_dir`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{CoreError, ErrorCode};
use crate::ports::ScopeFs;

/// Largest `agents.lock` or `agents.toml` the core will read. Larger is
/// treated as corrupt rather than silently truncated.
pub const DOTAGENTS_FILE_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// One skill declared in `agents.lock` (joined with `agents.toml` for its ref).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DotagentsSkill {
    /// Skill name, the `agents.lock`/`agents.toml` table key.
    pub name: String,
    /// Source string as `agents.lock` recorded it (e.g. `"owner/repo"` or a
    /// `"git:https://..."` URL).
    pub source: String,
    /// "owner/repo", when `source` points at a GitHub repo. `None` for other
    /// hosts (or a source shape we don't recognize).
    pub github_repo: Option<String>,
    /// The Git URL dotagents resolved `source` to. It is not GitHub when the
    /// user made another host the default for `owner/repo` sources.
    pub resolved_url: Option<String>,
    /// Resolved install path, relative to the skill's source.
    pub path: String,
    /// Commit `agents.lock` resolved this skill to, if recorded.
    pub installed_commit: Option<String>,
    /// The `ref` declared in `agents.toml` for this skill's `[[skills]]` row.
    /// Includes the pin of a wildcard that supplied the locked skill.
    pub declared_ref: Option<String>,
    /// The `source` of this skill's own `[[skills]]` row. It differs from
    /// `source` when the row changed after the last install.
    pub declared_source: Option<String>,
    /// True when `agents.toml` has a `[[skills]]` row for this name at all -
    /// false for a wildcard (`--all`) entry, which `update_skill` re-installs
    /// with `dotagents install` instead of a per-skill `dotagents add`.
    pub has_manifest_row: bool,
    /// A manifest wildcard includes this locked member at its source and path.
    pub supplied_by_wildcard: bool,
    /// Removing the named row or excluding the first wildcard detaches this skill from its source.
    pub can_detach: bool,
}

#[derive(Debug, Deserialize, Default)]
struct AgentsLock {
    #[serde(default)]
    skills: HashMap<String, LockedSkill>,
}

#[derive(Debug, Deserialize)]
struct LockedSkill {
    source: String,
    #[serde(default)]
    resolved_url: Option<String>,
    #[serde(default)]
    resolved_path: Option<String>,
    /// Older versions of dotagents wrote it as `commit`.
    #[serde(default, alias = "commit")]
    resolved_commit: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct AgentsManifest {
    #[serde(default)]
    skills: Vec<ManifestSkill>,
}

#[derive(Debug, Deserialize)]
struct ManifestSkill {
    name: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    r#ref: Option<String>,
}

/// `owner/repo` of a hosted URL body such as `owner/repo.git/@ref`; GitLab
/// owners may be nested groups. Mirrors the GITHUB_* and GITLAB_* patterns of
/// dotagents-lib (`sources/repository-source.js`).
fn hosted_owner_repo(rest: &str, nested_groups: bool, trailing_slash: bool) -> Option<String> {
    let base = match rest.split_once('@') {
        Some((_, "")) => return None,
        Some((base, _ref)) => base,
        None => rest,
    };
    let base = if trailing_slash {
        base.strip_suffix('/').unwrap_or(base)
    } else {
        base
    };
    let base = base.strip_suffix(".git").unwrap_or(base);
    let (owner, repo) = if nested_groups {
        base.rsplit_once('/')?
    } else {
        base.split_once('/')?
    };
    let starts_alphanumeric = |part: &str| {
        part.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
    };
    if !starts_alphanumeric(owner) || !starts_alphanumeric(repo) || repo.contains('/') {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// dotagents-lib's `normalizeSource` (over `parseSource`): GitHub and GitLab
/// URLs and `owner/repo@ref` shorthand become `owner/repo`, other https URLs
/// get a lowercase host and no trailing slash, and `git:`, `path:` and
/// anything it cannot parse stay as written.
fn normalize_source(source: &str) -> String {
    if source.starts_with("path:") || source.starts_with("git:") {
        return source.to_string();
    }
    // The GitHub and GitLab patterns are case-sensitive; only the generic
    // `https://` check below ignores case. SSH sources take no trailing `/`.
    let hosts: [(&str, bool, bool); 6] = [
        ("https://github.com/", false, true),
        ("http://github.com/", false, true),
        ("git@github.com:", false, false),
        ("https://gitlab.com/", true, true),
        ("http://gitlab.com/", true, true),
        ("git@gitlab.com:", true, false),
    ];
    for (prefix, nested_groups, trailing_slash) in hosts {
        if let Some(rest) = source.strip_prefix(prefix) {
            if let Some(repo) = hosted_owner_repo(rest, nested_groups, trailing_slash) {
                return repo;
            }
        }
    }
    if source.to_ascii_lowercase().starts_with("https://") {
        let rest = &source["https://".len()..];
        let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (host, tail) = rest.split_at(host_end);
        let path = tail.split(['?', '#']).next().unwrap_or_default();
        return format!(
            "https://{}{}",
            host.to_lowercase(),
            path.trim_end_matches('/')
        );
    }
    let shorthand = source.strip_prefix('@').unwrap_or(source);
    let base = match shorthand.split_once('@') {
        Some((_, "")) => return source.to_string(),
        Some((base, _ref)) => base,
        None => shorthand,
    };
    match base.split('/').collect::<Vec<_>>().as_slice() {
        [owner, repo] if !owner.is_empty() && !repo.is_empty() => format!("{owner}/{repo}"),
        _ => source.to_string(),
    }
}

pub(crate) fn sources_match(a: &str, b: &str) -> bool {
    normalize_source(a) == normalize_source(b)
}

/// `posix.normalize` plus the backslash and trailing-slash handling dotagents
/// applies to a wildcard entry's `path`.
pub(crate) fn normalize_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    match (absolute, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_string(),
        (false, false) => joined,
    }
}

/// Whether a wildcard path covers a locked skill, including legacy lock rows without a path.
fn wildcard_covers_path(wildcard: Option<&str>, resolved: Option<&str>) -> bool {
    let (Some(wildcard), Some(resolved)) = (
        wildcard.filter(|p| !p.is_empty()),
        resolved.filter(|p| !p.is_empty()),
    ) else {
        return true;
    };
    let path = normalize_path(wildcard);
    path == "." || resolved == path || resolved.starts_with(&format!("{path}/"))
}

/// Match the owning tool's source, selected folder and exclusions for a wildcard.
pub(crate) fn wildcard_selects(
    source: &str,
    path: Option<&str>,
    excluded: bool,
    locked_source: &str,
    locked_path: Option<&str>,
) -> bool {
    !excluded && sources_match(source, locked_source) && wildcard_covers_path(path, locked_path)
}

impl ManifestSkill {
    fn selects(&self, name: &str, source: &str, path: Option<&str>) -> bool {
        self.name == "*"
            && wildcard_selects(
                &self.source,
                self.path.as_deref(),
                self.exclude.iter().any(|item| item == name),
                source,
                path,
            )
    }
}

/// Check what a new install would do, even if remove already deleted the original lock row.
pub fn verify_detached(
    fs: &dyn ScopeFs,
    agents_dir: &Path,
    name: &str,
    source: &str,
    path: &str,
) -> Result<(), CoreError> {
    let manifest =
        read_toml::<AgentsManifest>(fs, &agents_dir.join("agents.toml"))?.unwrap_or_default();
    let lock = read_toml::<AgentsLock>(fs, &agents_dir.join("agents.lock"))?.unwrap_or_default();
    if lock.skills.contains_key(name)
        || manifest
            .skills
            .iter()
            .any(|row| row.name == name || row.selects(name, source, Some(path)))
    {
        return Err(CoreError::new(ErrorCode::InvalidRequest,
            format!("dotagents still manages {name}. Check its named entry and wildcard exclusions in agents.toml before retrying Fork.")));
    }
    Ok(())
}

/// True for a `path:` source, the one `dotagents sync` gives an undeclared
/// folder it adopts (`source = "path:skills/<name>"`): the folder is the
/// only copy, so there is no upstream to update from.
pub fn is_local_path_source(source: &str) -> bool {
    source.starts_with("path:")
}

/// The folder a `path:` source names, for the `agents.toml` in `dir`.
pub(crate) fn local_source_folder(source: &str, dir: &Path) -> Option<PathBuf> {
    let path = source.strip_prefix("path:")?;
    Some(normalize_path(&dir.join(path).to_string_lossy()).into())
}

impl DotagentsSkill {
    /// See [`is_local_path_source`].
    pub fn is_local_path(&self) -> bool {
        is_local_path_source(&self.source)
    }

    /// [`update_moves_pin`] for this skill.
    pub fn update_moves_pin(&self) -> bool {
        let own_ref = self
            .declared_ref
            .as_deref()
            .filter(|_| self.has_manifest_row);
        let source_changed = self
            .declared_source
            .as_deref()
            .is_some_and(|declared| !sources_match(declared, &self.source));
        update_moves_pin(own_ref, self.installed_commit.as_deref(), source_changed)
    }

    /// The branch, tag or commit that an update takes this skill from, and
    /// that the update check compares it with; the default branch when `None`.
    pub fn followed_ref(&self) -> Option<&str> {
        self.declared_ref
            .as_deref()
            .filter(|_| !self.update_moves_pin())
    }

    /// The folders that can hold this skill's source, for a `path:` source and
    /// the `agents.toml` in `dir`; empty for any other source. A wildcard's
    /// source holds many skills, and dotagents records which folder it took
    /// only when the wildcard has a `path`.
    pub(crate) fn local_source_folders(&self, dir: &Path) -> Vec<PathBuf> {
        let Some(source) = local_source_folder(&self.source, dir) else {
            return Vec::new();
        };
        if !self.path.is_empty() {
            return vec![source.join(&self.path)];
        }
        let in_collection = [
            source.join(&self.name),
            source.join("skills").join(&self.name),
        ];
        [source].into_iter().chain(in_collection).collect()
    }
}

/// The one rule for what an update does with a `ref`, in the app, the CLI
/// and MCP. A commit ID never moves, so a skill's own `[[skills]]` row that
/// pins the installed commit (`own_ref`) says which version is installed: an
/// update moves that `ref` to the newest commit of the default branch. Every
/// other `ref` stays as written: a branch or tag, the `ref` of a wildcard,
/// which pins its other skills too, and a row whose commit or source a person
/// changed since the install, which gets what it now names.
pub fn update_moves_pin(
    own_ref: Option<&str>,
    installed_commit: Option<&str>,
    source_changed: bool,
) -> bool {
    !source_changed
        && own_ref.is_some_and(crate::ops_fork::is_full_commit)
        && own_ref == installed_commit
}

/// "owner/repo" -> `Some("owner/repo")`; `"git:https://github.com/o/r.git"` ->
/// `Some("o/r")`; any other host (or a source shape that isn't a plain repo
/// slug, such as a `path:` source) -> `None`.
pub fn github_repo_from_source(source: &str) -> Option<String> {
    if is_local_path_source(source) {
        return None;
    }
    if let Some(url) = source.strip_prefix("git:") {
        let url = url.trim_end_matches(".git");
        let after_host = url.split("github.com/").nth(1)?;
        let (owner, repo) = after_host.trim_end_matches('/').split_once('/')?;
        return if owner.is_empty() || repo.is_empty() {
            None
        } else {
            Some(format!("{owner}/{repo}"))
        };
    }

    if source.contains("://") {
        return None; // some other host's URL form, not a plain "owner/repo" slug
    }
    let parts: Vec<&str> = source.split('/').collect();
    if parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty() {
        Some(source.to_string())
    } else {
        None
    }
}

/// The directory holding a scope's `agents.toml` and `agents.lock`, where
/// `dotagents [--project]` itself puts them (`dotagents/dist/scope.js`'s
/// `resolveScope`): `<home>/.agents` globally, and for a project the project
/// root itself - `<project>/agents.toml`, not inside `<project>/.agents`.
/// The skills.sh lock files do not follow this rule.
pub fn dotagents_dir(home: &Path, project: Option<&Path>) -> PathBuf {
    match project {
        Some(project) => project.to_path_buf(),
        None => home.join(".agents"),
    }
}

/// Read `agents.lock` and `agents.toml` from `agents_dir` (normally
/// `~/.agents`) through `fs` and join them by skill name. Either file
/// missing yields an empty `Vec`, not an error - most machines have no
/// dotagents skills at all.
pub fn read_dotagents_ledger(
    fs: &dyn ScopeFs,
    agents_dir: &Path,
) -> Result<Vec<DotagentsSkill>, CoreError> {
    let lock = read_toml::<AgentsLock>(fs, &agents_dir.join("agents.lock"))?.unwrap_or_default();
    let manifest =
        read_toml::<AgentsManifest>(fs, &agents_dir.join("agents.toml"))?.unwrap_or_default();

    let (wildcards, named): (Vec<_>, Vec<_>) = manifest
        .skills
        .into_iter()
        .partition(|entry| entry.name == "*");
    let declared: HashMap<_, _> = named
        .into_iter()
        .map(|entry| (entry.name, (entry.source, entry.r#ref)))
        .collect();

    let mut skills: Vec<DotagentsSkill> = lock
        .skills
        .into_iter()
        .map(|(name, locked)| {
            let github_repo = github_repo_from_source(&locked.source);
            let manifest_row = declared.get(&name);
            let mut same_source = wildcards
                .iter()
                .filter(|row| sources_match(&row.source, &locked.source));
            let first = same_source.next();
            let supplies = |row: &ManifestSkill| {
                row.selects(&name, &locked.source, locked.resolved_path.as_deref())
            };
            let first_supplier = first.filter(|row| supplies(row));
            let later_supplier = same_source.find(|row| supplies(row));
            let wildcard = first_supplier.or(later_supplier);
            // dotagents remove excludes the first wildcard for the source. No other
            // declaration may still select this name on the next install.
            let can_detach = if manifest_row.is_some() {
                wildcard.is_none()
            } else {
                first_supplier.is_some() && later_supplier.is_none()
            };
            let declared_source = manifest_row.map(|(source, _)| source.clone());
            let declared_ref = manifest_row
                .map(|(_, pin)| pin)
                .or_else(|| wildcard.map(|row| &row.r#ref))
                .cloned()
                .flatten();
            let has_manifest_row = manifest_row.is_some();
            DotagentsSkill {
                name,
                source: locked.source,
                github_repo,
                resolved_url: locked.resolved_url,
                path: locked.resolved_path.unwrap_or_default(),
                installed_commit: locked.resolved_commit,
                declared_ref,
                declared_source,
                has_manifest_row,
                supplied_by_wildcard: wildcard.is_some(),
                can_detach,
            }
        })
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}

/// Reads and parses `path` as TOML into `T` through `fs`, or `Ok(None)` when
/// `path` doesn't exist.
pub(crate) fn read_toml<T: for<'de> Deserialize<'de>>(
    fs: &dyn ScopeFs,
    path: &Path,
) -> Result<Option<T>, CoreError> {
    let bytes = match fs.read_capped(path, DOTAGENTS_FILE_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    let text = std::str::from_utf8(&bytes).map_err(|e| {
        CoreError::new(
            ErrorCode::Io,
            format!("{} is not valid UTF-8: {e}", path.display()),
        )
        .at(path)
    })?;
    toml::from_str(text).map(Some).map_err(|e| {
        CoreError::new(ErrorCode::Io, format!("Invalid TOML: {}", e.message())).at(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FixtureBuilder;

    /// Flow: a home with no `agents.toml`/`agents.lock` at all (the common
    /// case - most machines have no dotagents skills).
    /// Expectation: `read_dotagents_ledger` returns an empty `Vec`.
    /// A failure here means a fresh install throws instead of reading as
    /// empty: missing files mean empty, not an error.
    #[test]
    fn dotagents_ledger_missing_files_read_as_empty_not_error_or_names_the_thrown_error() {
        let fs = FixtureBuilder::new().dir("/home/.agents").build_fs();
        let skills = read_dotagents_ledger(&fs, Path::new("/home/.agents")).unwrap();
        assert!(skills.is_empty());
    }

    #[test]
    fn joins_lock_and_manifest_by_name_pinned_and_unpinned() {
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/agents.lock",
                br#"
[skills.agent-browser]
source = "getsentry/agent-browser"
resolved_path = "skills/agent-browser"
resolved_commit = "1111111111111111111111111111111111aaaa"

[skills.find-bugs]
source = "git:https://github.com/getsentry/find-bugs.git"
resolved_path = "skills/find-bugs"
resolved_commit = "2222222222222222222222222222222222bbbb"
"#,
            )
            .file(
                "/home/.agents/agents.toml",
                br#"
[[skills]]
name = "agent-browser"
source = "getsentry/agent-browser"
path = "skills/agent-browser"
ref = "1111111111111111111111111111111111aaaa"

[[skills]]
name = "find-bugs"
source = "git:https://github.com/getsentry/find-bugs.git"
path = "skills/find-bugs"
"#,
            )
            .build_fs();

        let mut skills = read_dotagents_ledger(&fs, Path::new("/home/.agents")).unwrap();
        skills.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "agent-browser");
        assert_eq!(
            skills[0].github_repo,
            Some("getsentry/agent-browser".to_string())
        );
        assert_eq!(
            skills[0].declared_ref,
            Some("1111111111111111111111111111111111aaaa".to_string())
        );
        assert!(skills[0].has_manifest_row);
        assert_eq!(skills[1].name, "find-bugs");
        assert_eq!(
            skills[1].github_repo,
            Some("getsentry/find-bugs".to_string())
        );
        assert_eq!(skills[1].declared_ref, None);
        assert!(skills[1].has_manifest_row);
    }

    #[test]
    fn a_lock_entry_without_a_manifest_has_no_declaration() {
        let fs = FixtureBuilder::new()
            .dir("/home/.agents")
            .file(
                "/home/.agents/agents.lock",
                br#"
[skills.some-wildcard-skill]
source = "getsentry/some-repo"
resolved_path = "skills/some-wildcard-skill"
resolved_commit = "3333333333333333333333333333333333cccc"
"#,
            )
            // The lock can survive a deleted manifest.
            .build_fs();
        let skills = read_dotagents_ledger(&fs, Path::new("/home/.agents")).unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].declared_ref, None);
        assert!(
            !skills[0].has_manifest_row,
            "the missing manifest has no named declaration"
        );
    }
}
