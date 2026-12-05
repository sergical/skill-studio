//! GitHub marketplace registrations and the release at an immutable revision.
use super::{
    manifest_version_from_json, non_empty, LocalPluginManifestLookup, ManifestVersion,
    PluginSource, RemoteSource,
};
use crate::skill_update_check::{LookupCache, PluginManifestLookup};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// A marketplace's `marketplace.json` as fetched from its GitHub repo, with
/// the commit it was read at. Claude Code does not refresh a third-party
/// marketplace checkout by default, so this is the newer view of the catalog.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedCatalog {
    /// GitHub repository URL.
    pub url: String,
    /// The ref `commit` was resolved from; empty in caches written before it was stored.
    #[serde(default)]
    pub git_ref: String,
    /// Relative catalog path when the registration overrides the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_path: Option<String>,
    /// Resolved commit of the fetched marketplace.
    pub commit: String,
    /// Marketplace JSON at that commit.
    pub body: String,
}

/// A branch or tag name safe to put in a `gh api` path.
fn is_safe_ref(git_ref: &str) -> bool {
    !git_ref.is_empty()
        && !git_ref.contains("..")
        && !git_ref.starts_with(['/', '-'])
        && !git_ref.ends_with('/')
        && git_ref
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
}

/// True when a source with no sha can be resolved and fetched through `gh`.
pub fn is_resolvable(remote: &RemoteSource) -> bool {
    let probe = RemoteSource {
        sha: Some("0".to_string()),
        ..remote.clone()
    };
    gh_manifest_api_path(&probe).is_some()
        && non_empty(remote.git_ref.as_deref()).is_none_or(is_safe_ref)
}

fn is_name_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `owner/repo` of a `https://github.com/<owner>/<repo>[.git]` URL, with both
/// halves limited to URL-safe name characters.
pub fn github_repo(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, repo) = rest.split_once('/')?;
    (is_name_part(owner) && is_name_part(repo)).then(|| (owner.to_string(), repo.to_string()))
}

/// The `gh api` path of a remote source's manifest at its pinned sha. `None`
/// for a non-github URL, an unsafe name or path (`..`, odd characters), or a
/// missing sha.
pub fn gh_manifest_api_path(remote: &RemoteSource) -> Option<String> {
    let (owner, repo) = github_repo(&remote.url)?;
    let sha = non_empty(remote.sha.as_deref())?;
    if !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut folder = String::new();
    let path = remote.path.as_deref().unwrap_or("");
    let path = path.strip_prefix("./").unwrap_or(path).trim_matches('/');
    if !path.is_empty() {
        if !path.split('/').all(is_name_part) {
            return None;
        }
        folder = format!("{path}/");
    }
    Some(format!(
        "repos/{owner}/{repo}/contents/{folder}.claude-plugin/plugin.json?ref={sha}"
    ))
}

/// Decodes the standard-alphabet base64 GitHub returns, newlines included.
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// What one GitHub contents lookup came back with.
pub enum ManifestFetch {
    /// The `.content` field, base64.
    Content(String),
    /// GitHub has no manifest at that sha.
    Missing,
    /// Network, auth, or rate-limit trouble: record nothing.
    Failed,
}

/// What one commit lookup came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitLookup {
    /// The resolved commit.
    Sha(String),
    /// GitHub says the repo or ref does not exist (HTTP 404 or 422).
    Gone,
    /// Network, auth, or rate-limit trouble: keep what the last check knew.
    Failed,
}

/// Maximum base64 contents response used for plugin manifests and catalogs.
pub const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;

impl ManifestFetch {
    /// Interprets GitHub CLI output for a contents request.
    pub fn from_gh(output: Result<String, String>) -> Self {
        match output {
            Ok(encoded) if encoded.len() <= MAX_MANIFEST_BYTES => {
                Self::Content(encoded.trim().to_owned())
            }
            Err(message) if message.contains("HTTP 404") => Self::Missing,
            _ => Self::Failed,
        }
    }
}
impl CommitLookup {
    /// Interprets a revision returned by GitHub and distinguishes a deleted ref from temporary unavailability.
    pub fn from_gh(output: Result<String, String>) -> Self {
        match output {
            Ok(value) => {
                let sha = value.trim();
                if sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    Self::Sha(sha.to_owned())
                } else {
                    Self::Failed
                }
            }
            Err(message) if message.contains("HTTP 404") || message.contains("HTTP 422") => {
                Self::Gone
            }
            Err(_) => Self::Failed,
        }
    }
}

/// The GitHub lookups a refresh makes.
pub trait PluginRemote {
    /// The file at `api_path` (see [`gh_manifest_api_path`]); also used for a
    /// marketplace's `marketplace.json`.
    fn manifest(&self, api_path: &str) -> ManifestFetch;
    /// The commit sha `git_ref` points at in `owner/repo`.
    fn commit_sha(&self, owner: &str, repo: &str, git_ref: &str) -> CommitLookup;
}

/// One marketplace in `known_marketplaces.json` that lives on GitHub.
pub struct GithubMarketplace {
    owner: String,
    repo: String,
    git_ref: Option<String>,
    catalog_path: String,
}

const DEFAULT_CATALOG: &str = ".claude-plugin/marketplace.json";

/// The path is relative to the checkout even when the catalog lives below its root.
pub(super) fn registered_catalog_path(entry: &Value) -> Option<&str> {
    let source = entry.get("source")?;
    let value = match source.get("path") {
        Some(path) => path.as_str()?,
        None => DEFAULT_CATALOG,
    };
    let path = value.strip_prefix("./").unwrap_or(value);
    (!path.contains(['\\', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | "..")))
        .then_some(path)
}

impl GithubMarketplace {
    fn url(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.repo)
    }

    fn git_ref(&self) -> &str {
        self.git_ref.as_deref().unwrap_or("HEAD")
    }

    /// False once the marketplace name points at another repo or ref, whose
    /// releases the old catalog does not describe.
    pub fn matches(&self, catalog: &CachedCatalog) -> bool {
        catalog.url == self.url()
            && catalog.git_ref == self.git_ref()
            && catalog.catalog_path.as_deref().unwrap_or(DEFAULT_CATALOG) == self.catalog_path
    }

    /// Reads one Claude Code registration, accepting the supported GitHub source forms.
    pub fn from_registration(name: &str, entry: &Value) -> Option<Self> {
        if name.contains(['/', '\\']) || name == ".." {
            return None;
        }
        let source = entry.get("source")?;
        let field = |key: &str| source.get(key).and_then(Value::as_str);
        let (owner, repo) = match field("source")? {
            "github" => {
                let (owner, repo) = field("repo")?.split_once('/')?;
                (is_name_part(owner) && is_name_part(repo))
                    .then(|| (owner.to_string(), repo.to_string()))?
            }
            "git" | "url" => github_repo(field("url")?)?,
            _ => return None,
        };
        let git_ref = non_empty(field("ref")).map(str::to_string);
        if git_ref
            .as_deref()
            .is_some_and(|git_ref| !is_safe_ref(git_ref))
        {
            return None;
        }
        Some(Self {
            owner,
            repo,
            git_ref,
            catalog_path: registered_catalog_path(entry)?.into(),
        })
    }

    /// Checks the ref and fetches its catalog. Transient failures retain a cache for that same ref.
    pub fn catalog(
        &self,
        api: &dyn PluginRemote,
        previous: Option<&CachedCatalog>,
        malformed: impl FnOnce(),
    ) -> Option<CachedCatalog> {
        let previous = previous.filter(|catalog| self.matches(catalog));
        let commit = match api.commit_sha(&self.owner, &self.repo, self.git_ref()) {
            CommitLookup::Sha(sha) => sha,
            CommitLookup::Failed => return previous.cloned(),
            CommitLookup::Gone => return None,
        };
        if previous.is_some_and(|catalog| catalog.commit == commit) {
            return previous.cloned();
        }
        const PATH_ENCODE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'/')
            .remove(b'-')
            .remove(b'.')
            .remove(b'_')
            .remove(b'~');
        let catalog_path = percent_encoding::utf8_percent_encode(&self.catalog_path, PATH_ENCODE);
        let path = format!(
            "repos/{}/{}/contents/{catalog_path}?ref={commit}",
            self.owner, self.repo
        );
        match api.manifest(&path) {
            ManifestFetch::Content(content) => {
                let Some(body) = decode_base64(&content)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .filter(|body| serde_json::from_str::<Value>(body).is_ok())
                else {
                    malformed();
                    return previous.cloned();
                };
                Some(CachedCatalog {
                    url: self.url(),
                    git_ref: self.git_ref().to_string(),
                    catalog_path: (self.catalog_path != DEFAULT_CATALOG)
                        .then(|| self.catalog_path.clone()),
                    commit,
                    body,
                })
            }
            ManifestFetch::Failed => previous.cloned(),
            ManifestFetch::Missing => None,
        }
    }
}

/// The remote source of a relative-path plugin of a fetched catalog: its
/// folder in the marketplace repo, at the commit the catalog was read from.
pub fn catalog_plugin_remote(url: &str, commit: &str, relative: &str) -> RemoteSource {
    RemoteSource {
        url: url.to_owned(),
        path: Some(relative.to_string()),
        sha: Some(commit.to_owned()),
        git_ref: None,
    }
}

/// Fetches the manifest at a pinned commit. A private repository can also return a 404,
/// so a missing manifest is conclusive only after confirming access to the commit.
pub fn fetch_manifest_version(
    api: &dyn PluginRemote,
    remote: &RemoteSource,
    path: &str,
) -> ManifestVersion {
    match api.manifest(path) {
        ManifestFetch::Content(content) => decode_base64(&content)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .map_or(ManifestVersion::Unknown, |body| {
                manifest_version_from_json(&body)
            }),
        ManifestFetch::Missing => {
            if let (Some((owner, repo)), Some(sha)) =
                (github_repo(&remote.url), remote.sha.as_deref())
            {
                if matches!(api.commit_sha(&owner, &repo, sha), CommitLookup::Sha(_)) {
                    return ManifestVersion::NoVersion;
                }
            }
            ManifestVersion::Unknown
        }
        ManifestFetch::Failed => ManifestVersion::Unknown,
    }
}

struct PublishedCatalog {
    url: String,
    commit: String,
    entries: Value,
}

/// Resolves only the plugins selected from the caller's inventory.
pub struct PublishedPlugins<'a> {
    local: LocalPluginManifestLookup<'a>,
    api: &'a (dyn PluginRemote + Sync + Send),
    catalogs: LookupCache<String, Option<Arc<PublishedCatalog>>>,
    refs: LookupCache<(String, String, String), CommitLookup>,
    manifests: LookupCache<String, ManifestVersion>,
}

impl<'a> PublishedPlugins<'a> {
    /// Uses the same registered roots as the skill scan and the caller's GitHub adapter.
    pub fn new(rt: &'a crate::Runtime, api: &'a (dyn PluginRemote + Sync + Send)) -> Self {
        Self {
            local: LocalPluginManifestLookup::for_runtime(rt),
            api,
            catalogs: LookupCache::default(),
            refs: LookupCache::default(),
            manifests: LookupCache::default(),
        }
    }

    fn revision(&self, marketplace: &str, plugin: &str) -> Option<super::PublishedRevision> {
        let registration = self.local.registration(marketplace)?;
        let catalog =
            if let Some(hosted) = GithubMarketplace::from_registration(marketplace, registration) {
                Some(self.catalogs.get(marketplace.to_owned(), || {
                    let source = hosted.catalog(self.api, None, || {})?;
                    let entries = serde_json::from_str(&source.body).ok()?;
                    Some(Arc::new(PublishedCatalog {
                        url: source.url,
                        commit: source.commit,
                        entries,
                    }))
                })?)
            } else {
                None
            };
        let mut release = match &catalog {
            Some(fetched) => super::entry_release(&fetched.entries, plugin)?,
            None => super::entry_release(&self.local.catalog(marketplace, false)?.entries, plugin)?,
        };
        let mut source = match (&release.source, &catalog) {
            (PluginSource::Relative(relative), Some(catalog)) => {
                catalog_plugin_remote(&catalog.url, &catalog.commit, relative)
            }
            (PluginSource::Relative(relative), None) => {
                return super::PublishedRevision::for_release(
                    &self.local.manifest(marketplace, relative),
                    &release,
                );
            }
            (PluginSource::Remote(source), _) => source.clone(),
            (PluginSource::Unsupported, _) => return None,
        };
        if non_empty(source.sha.as_deref()).is_none() {
            if !is_resolvable(&source) {
                return None;
            }
            let (owner, repo) = github_repo(&source.url)?;
            let git_ref = non_empty(source.git_ref.as_deref()).unwrap_or("HEAD");
            let CommitLookup::Sha(sha) = self
                .refs
                .get((owner.clone(), repo.clone(), git_ref.to_owned()), || {
                    self.api.commit_sha(&owner, &repo, git_ref)
                })
            else {
                return None;
            };
            source.sha = Some(sha);
        }
        let api_path = gh_manifest_api_path(&source)?;
        let manifest = self.manifests.get(api_path.clone(), || {
            fetch_manifest_version(self.api, &source, &api_path)
        });
        // Only an explicitly remote plugin source uses a commit as its final fallback.
        if matches!(release.source, PluginSource::Remote(_)) {
            release.source = PluginSource::Remote(source);
        }
        super::PublishedRevision::for_release(&manifest, &release)
    }
}
impl PluginManifestLookup for PublishedPlugins<'_> {
    fn marketplace_version(
        &self,
        marketplace: &str,
        plugin: &str,
    ) -> Result<Option<String>, crate::CoreError> {
        Ok(match self.revision(marketplace, plugin) {
            Some(super::PublishedRevision::Version(version)) => Some(version),
            _ => None,
        })
    }

    fn marketplace_revision(
        &self,
        marketplace: &str,
        plugin: &str,
    ) -> Result<Option<super::PublishedRevision>, crate::CoreError> {
        Ok(self.revision(marketplace, plugin))
    }
}
