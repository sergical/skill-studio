// ============================================================================
// Skills Module - skill_plugin_update
// Detects Claude Code plugin updates the way Claude Code itself decides them:
// the release version is the source's `.claude-plugin/plugin.json` `version`,
// else the marketplace entry's `version`, and only a plugin with neither is
// compared by git sha. The installs come from
// `~/.claude/plugins/installed_plugins.json`, the marketplace copy from
// `~/.claude/plugins/marketplaces/<marketplace>/`. A relative-path source
// reads its manifest locally; a github source's manifest, and the catalog of a
// GitHub-hosted marketplace (Claude Code does not refresh third-party
// checkouts), are fetched by the background update check into
// `plugin-versions.json`, which the snapshot overlay only reads. A missing, unreadable, or malformed file means "no
// claim", never an error.
// ============================================================================

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::gh_cli;
use super::skill_process::AddOperationControl;

/// Owner id a plugin update carries in `InstalledSkill::update_owner_ids`.
pub fn plugin_owner_id(plugin_id: &str) -> String {
    format!("plugin:{plugin_id}")
}

use skill_studio_core::plugin_release::hosted::{
    catalog_plugin_remote, fetch_manifest_version, github_repo, is_resolvable, GithubMarketplace,
};
pub use skill_studio_core::plugin_release::hosted::{
    gh_manifest_api_path, CachedCatalog, CommitLookup, ManifestFetch, PluginRemote,
};
pub use skill_studio_core::plugin_release::{
    manifest_version_from_json, marketplace_release, parse_installs, plugin_update_verdict,
    LocalPluginManifestLookup, ManifestVersion, MarketplaceRelease, PluginInstall, PluginSource,
    PluginUpdateVerdict, RemoteSource,
};

/// One install of a plugin that has an update, for the snapshot overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInstallUpdate {
    pub scope: String,
    pub project_path: Option<String>,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

// ----------------------------------------------------------------------------
// Remote manifest versions: fetched by the background update check, read by
// the snapshot overlay.
// ----------------------------------------------------------------------------

/// One cached lookup. `version: None` records "the manifest has no version",
/// so the sha fallback applies without asking GitHub again.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedPluginVersion {
    pub version: Option<String>,
}

/// `<app data>/skill-studio/plugin-versions.json`. `catalogs` maps a
/// marketplace name to its fetched catalog. `entries` is keyed
/// `"{url}#{path}@{sha}"`: a sha never changes content, so an entry never
/// goes stale. `resolved` maps a source with no pinned sha, keyed
/// `"{url}#{path}@{ref|HEAD}"`, to the commit that ref pointed at during the
/// last check.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginVersionCache {
    pub entries: BTreeMap<String, CachedPluginVersion>,
    pub resolved: BTreeMap<String, String>,
    pub catalogs: BTreeMap<String, CachedCatalog>,
}

pub fn plugin_versions_path(app_data: &Path) -> PathBuf {
    app_data.join("skill-studio").join("plugin-versions.json")
}

/// The cache file that sits next to `update_check_path`.
pub fn read_plugin_versions_beside(update_check_path: &Path) -> PluginVersionCache {
    update_check_path
        .parent()
        .map(|dir| read_plugin_versions(&dir.join("plugin-versions.json")))
        .unwrap_or_default()
}

pub fn read_plugin_versions(path: &Path) -> PluginVersionCache {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|body| serde_json::from_str(&body).ok())
        .unwrap_or_default()
}

fn write_plugin_versions(path: &Path, cache: &PluginVersionCache) -> Result<(), String> {
    let dir = path.parent().ok_or("plugin-versions.json has no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_string_pretty(cache).map_err(|e| e.to_string())?;
    crate::atomic_file::replace(path, body.as_bytes(), None, crate::atomic_file::Sync::None)
        .map_err(|error| error.to_string())
}

/// Cache key of a remote source. `None` without a sha: nothing pins the
/// release, so there is nothing to look up.
pub fn remote_cache_key(remote: &RemoteSource) -> Option<String> {
    let sha = non_empty(remote.sha.as_deref())?;
    Some(format!(
        "{}#{}@{sha}",
        remote.url,
        remote.path.as_deref().unwrap_or("")
    ))
}

/// Cache key of a source that pins no sha, by the ref it follows.
pub fn unpinned_key(remote: &RemoteSource) -> String {
    format!(
        "{}#{}@{}",
        remote.url,
        remote.path.as_deref().unwrap_or(""),
        non_empty(remote.git_ref.as_deref()).unwrap_or("HEAD")
    )
}

/// `remote` with the sha the last check resolved for it, when it pins none.
fn pinned_remote(remote: &RemoteSource, versions: &PluginVersionCache) -> Option<RemoteSource> {
    if non_empty(remote.sha.as_deref()).is_some() {
        return Some(remote.clone());
    }
    let sha = versions.resolved.get(&unpinned_key(remote))?;
    Some(RemoteSource {
        sha: Some(sha.clone()),
        ..remote.clone()
    })
}

/// The `gh` binary plus one shared deadline for every call of a refresh.
struct GhRemote<'a>(&'a Path, AddOperationControl);

impl PluginRemote for GhRemote<'_> {
    fn manifest(&self, api_path: &str) -> ManifestFetch {
        ManifestFetch::from_gh(
            gh_cli::run_gh_controlled_whole(
                self.0,
                &[
                    "api",
                    api_path,
                    "--jq",
                    ".content",
                    "--hostname",
                    "github.com",
                ],
                &self.1,
                skill_studio_core::plugin_release::hosted::MAX_MANIFEST_BYTES,
            )
            .map(|stdout| String::from_utf8_lossy(&stdout).into_owned())
            .map_err(|error| error.message()),
        )
    }

    fn commit_sha(&self, owner: &str, repo: &str, git_ref: &str) -> CommitLookup {
        let api_path = format!("repos/{owner}/{repo}/commits/{git_ref}");
        CommitLookup::from_gh(
            gh_cli::run_gh_controlled(
                self.0,
                &["api", &api_path, "--jq", ".sha", "--hostname", "github.com"],
                &self.1,
            )
            .map(|stdout| String::from_utf8_lossy(&stdout).into_owned())
            .map_err(|error| error.message()),
        )
    }
}

/// The cached catalogs whose marketplace still points at the repo and ref they
/// were fetched from.
fn current_catalogs(
    plugins_dir: &Path,
    catalogs: &BTreeMap<String, CachedCatalog>,
) -> BTreeMap<String, CachedCatalog> {
    let known = github_marketplaces(plugins_dir);
    catalogs
        .iter()
        .filter(|(name, catalog)| known.get(*name).is_some_and(|m| m.matches(catalog)))
        .map(|(name, catalog)| (name.clone(), catalog.clone()))
        .collect()
}

/// The GitHub-hosted marketplaces Claude Code knows, by name. A source that is
/// not GitHub, or has an unsafe name or ref, is left out and keeps its local
/// checkout.
fn github_marketplaces(plugins_dir: &Path) -> BTreeMap<String, GithubMarketplace> {
    let Ok(body) = std::fs::read_to_string(plugins_dir.join("known_marketplaces.json")) else {
        return BTreeMap::new();
    };
    let Ok(Value::Object(known)) = serde_json::from_str::<Value>(&body) else {
        return BTreeMap::new();
    };
    known
        .iter()
        .filter_map(|(name, entry)| {
            GithubMarketplace::from_registration(name, entry)
                .map(|marketplace| (name.clone(), marketplace))
        })
        .collect()
}

/// Fetches the catalog of every installed plugin's GitHub marketplace at the
/// commit its ref points at. A catalog that cannot be fetched keeps the
/// previous one when the failure may be transient, else falls back to the
/// local checkout (no entry).
fn refresh_catalogs(
    plugins_dir: &Path,
    installed_ids: &[String],
    previous: &PluginVersionCache,
    remote_api: &dyn PluginRemote,
    next: &mut PluginVersionCache,
) {
    for (name, marketplace) in github_marketplaces(plugins_dir) {
        let installed_here = installed_ids
            .iter()
            .any(|id| id.split_once('@').is_some_and(|(_, m)| m == name));
        if !installed_here {
            continue;
        }
        if let Some(catalog) = marketplace.catalog(remote_api, previous.catalogs.get(&name), || eprintln!("plugin versions: catalog of {name} has no readable content; using the previous or local catalog")) {
            next.catalogs.insert(name, catalog);
        }
    }
}

fn local_catalogs<'a>(
    fs: &'a skill_studio_host::RealFs,
    home: &Path,
    plugins: &Path,
    projects: &[PathBuf],
) -> LocalPluginManifestLookup<'a> {
    let roots = [home, plugins]
        .into_iter()
        .chain(projects.iter().map(PathBuf::as_path))
        .filter_map(|path| path.canonicalize().ok())
        .collect::<Vec<_>>();
    LocalPluginManifestLookup::new(fs, plugins.to_path_buf(), move |path| {
        roots.iter().any(|root| path.starts_with(root))
    })
}

fn release_for(
    local: &LocalPluginManifestLookup<'_>,
    marketplace: &str,
    plugin: &str,
    catalogs: &BTreeMap<String, CachedCatalog>,
) -> Option<MarketplaceRelease> {
    match catalogs.get(marketplace) {
        Some(catalog) => marketplace_release(&catalog.body, plugin),
        None => local.release(marketplace, plugin),
    }
}

/// The remote sources of every installed plugin that can be looked up.
fn wanted_remote_sources(
    local: &LocalPluginManifestLookup<'_>,
    installed_ids: &[String],
    catalogs: &BTreeMap<String, CachedCatalog>,
) -> Vec<RemoteSource> {
    let mut wanted: Vec<RemoteSource> = Vec::new();
    for id in installed_ids {
        let Some((plugin, marketplace)) = id.split_once('@') else {
            continue;
        };
        let Some(release) = release_for(local, marketplace, plugin, catalogs) else {
            continue;
        };
        let remote = match (release.source, catalogs.get(marketplace)) {
            (PluginSource::Remote(remote), _) => remote,
            (PluginSource::Relative(relative), Some(catalog)) => {
                catalog_plugin_remote(&catalog.url, &catalog.commit, &relative)
            }
            _ => continue,
        };
        let lookup_ok = if non_empty(remote.sha.as_deref()).is_some() {
            gh_manifest_api_path(&remote).is_some()
        } else {
            is_resolvable(&remote)
        };
        if lookup_ok && !wanted.contains(&remote) {
            wanted.push(remote);
        }
    }
    wanted
}

/// Looks up the manifest version of each installed plugin with a github
/// source (or a relative source in a fetched catalog) that
/// `plugin-versions.json` has no entry for yet, and writes the result. A
/// GitHub marketplace's catalog is fetched first, at the commit its ref points
/// at. A source with no pinned sha first has its ref resolved to a commit on
/// every check. A failed lookup records nothing, so the next check retries it,
/// and a transient failure to resolve a commit keeps what the last check knew;
/// a missing manifest counts as "no version" only when the commit itself is
/// readable, since GitHub also answers 404 for a private repo.
pub fn refresh_plugin_versions_with(home: &Path, app_data: &Path, remote_api: &dyn PluginRemote) {
    refresh_plugin_versions_selected_with(home, &[], app_data, remote_api, None);
}

fn refresh_plugin_versions_selected_with(
    home: &Path,
    projects: &[PathBuf],
    app_data: &Path,
    remote_api: &dyn PluginRemote,
    plugin_id: Option<&str>,
) {
    let plugins_dir = skill_studio_host::agent_path(home, ".claude").join("plugins");
    let installed_ids: Vec<String> =
        std::fs::read_to_string(plugins_dir.join("installed_plugins.json"))
            .map(|installed| {
                parse_installs(&installed)
                    .into_keys()
                    .filter(|id| plugin_id.is_none_or(|selected| id == selected))
                    .collect()
            })
            .unwrap_or_default();
    let path = plugin_versions_path(app_data);
    let previous = read_plugin_versions(&path);
    let mut next = if plugin_id.is_some() {
        previous.clone()
    } else {
        PluginVersionCache::default()
    };
    refresh_catalogs(
        &plugins_dir,
        &installed_ids,
        &previous,
        remote_api,
        &mut next,
    );
    let fs = skill_studio_host::RealFs::new();
    let local = local_catalogs(&fs, home, &plugins_dir, projects);
    let wanted = wanted_remote_sources(&local, &installed_ids, &next.catalogs);
    for source in &wanted {
        let Some((owner, repo)) = github_repo(&source.url) else {
            continue;
        };
        let remote = if non_empty(source.sha.as_deref()).is_some() {
            source.clone()
        } else {
            let git_ref = non_empty(source.git_ref.as_deref()).unwrap_or("HEAD");
            let sha = match remote_api.commit_sha(&owner, &repo, git_ref) {
                CommitLookup::Sha(sha) => sha,
                CommitLookup::Gone => continue,
                CommitLookup::Failed => {
                    keep_previous_resolution(source, &previous, &mut next);
                    continue;
                }
            };
            next.resolved.insert(unpinned_key(source), sha.clone());
            RemoteSource {
                sha: Some(sha),
                ..source.clone()
            }
        };
        let (Some(key), Some(api_path)) =
            (remote_cache_key(&remote), gh_manifest_api_path(&remote))
        else {
            continue;
        };
        if let Some(cached) = previous.entries.get(&key) {
            next.entries.insert(key, cached.clone());
            continue;
        }
        let version = match fetch_manifest_version(remote_api, &remote, &api_path) {
            ManifestVersion::Version(version) => Some(Some(version)),
            ManifestVersion::NoVersion => Some(None),
            ManifestVersion::Unknown => None,
        };
        if let Some(version) = version {
            next.entries.insert(key, CachedPluginVersion { version });
        }
    }
    if next != previous {
        if let Err(e) = write_plugin_versions(&path, &next) {
            eprintln!("plugin versions: failed to write cache: {e}");
        }
    }
}

/// Carries the last check's resolution of an unpinned `source`, and the
/// version it found there, over a commit lookup that failed.
fn keep_previous_resolution(
    source: &RemoteSource,
    previous: &PluginVersionCache,
    next: &mut PluginVersionCache,
) {
    let key = unpinned_key(source);
    let Some(sha) = previous.resolved.get(&key) else {
        return;
    };
    next.resolved.insert(key, sha.clone());
    let pinned = RemoteSource {
        sha: Some(sha.clone()),
        ..source.clone()
    };
    if let Some(entry_key) = remote_cache_key(&pinned) {
        if let Some(cached) = previous.entries.get(&entry_key) {
            next.entries.insert(entry_key, cached.clone());
        }
    }
}

// Each refresh reads, fetches, then writes the cache; two overlapping runs
// could let the older one overwrite the newer result.
static REFRESH_LOCK: Mutex<()> = Mutex::new(());

/// [`refresh_plugin_versions_with`] over the `gh` CLI, for every installed
/// plugin or only `plugin_id`. Waits for a refresh that already runs.
/// `timeout` starts after that wait and bounds the whole refresh; calls after
/// it passes fail, and a failed lookup records nothing.
pub fn refresh_plugin_versions(
    home: &Path,
    projects: &[PathBuf],
    app_data: &Path,
    gh_bin: &Path,
    timeout: std::time::Duration,
    plugin_id: Option<&str>,
) {
    let _guard = REFRESH_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let control = AddOperationControl::new(Arc::new(AtomicBool::new(false)), timeout);
    refresh_plugin_versions_selected_with(
        home,
        projects,
        app_data,
        &GhRemote(gh_bin, control),
        plugin_id,
    );
}

fn manifest_version_for(
    local: &LocalPluginManifestLookup<'_>,
    marketplace: &str,
    release: &MarketplaceRelease,
    versions: &PluginVersionCache,
) -> ManifestVersion {
    let cached_version = |remote: Option<RemoteSource>| {
        remote
            .and_then(|remote| remote_cache_key(&remote))
            .and_then(|key| versions.entries.get(&key))
            .map_or(ManifestVersion::Unknown, |cached| match &cached.version {
                Some(version) => ManifestVersion::Version(version.clone()),
                None => ManifestVersion::NoVersion,
            })
    };
    match &release.source {
        PluginSource::Relative(relative) => match versions.catalogs.get(marketplace) {
            Some(catalog) => cached_version(Some(catalog_plugin_remote(
                &catalog.url,
                &catalog.commit,
                relative,
            ))),
            None => local.manifest(marketplace, relative),
        },
        PluginSource::Remote(remote) => cached_version(pinned_remote(remote, versions)),
        PluginSource::Unsupported => ManifestVersion::Unknown,
    }
}

/// Every Claude Code plugin install under `home` with an update available,
/// keyed by `<plugin>@<marketplace>`. Local file reads only.
pub fn read_plugin_updates(
    home: &Path,
    projects: &[PathBuf],
    versions: &PluginVersionCache,
) -> BTreeMap<String, Vec<PluginInstallUpdate>> {
    let plugins_dir = skill_studio_host::agent_path(home, ".claude").join("plugins");
    let Ok(installed) = std::fs::read_to_string(plugins_dir.join("installed_plugins.json")) else {
        return BTreeMap::new();
    };
    let versions = &PluginVersionCache {
        catalogs: current_catalogs(&plugins_dir, &versions.catalogs),
        ..versions.clone()
    };
    let fs = skill_studio_host::RealFs::new();
    let local = local_catalogs(&fs, home, &plugins_dir, projects);
    let mut updates = BTreeMap::new();
    for (id, installs) in parse_installs(&installed) {
        let Some((plugin, marketplace)) = id.split_once('@') else {
            continue;
        };
        let Some(release) = release_for(&local, marketplace, plugin, &versions.catalogs) else {
            continue;
        };
        let manifest = manifest_version_for(&local, marketplace, &release, versions);
        // The sha fallback compares against the commit the ref resolved to.
        let release = match &release.source {
            PluginSource::Remote(remote) => MarketplaceRelease {
                source: PluginSource::Remote(
                    pinned_remote(remote, versions).unwrap_or_else(|| remote.clone()),
                ),
                ..release
            },
            _ => release,
        };
        let outdated: Vec<PluginInstallUpdate> = installs
            .iter()
            .filter(|install| install.is_updatable(Path::is_dir))
            .filter(|install| {
                plugin_update_verdict(install, &manifest, &release)
                    == PluginUpdateVerdict::Available
            })
            .map(|install| PluginInstallUpdate {
                scope: install.scope.clone().unwrap_or_else(|| "user".to_string()),
                project_path: install.project_path.clone(),
            })
            .collect();
        if !outdated.is_empty() {
            updates.insert(id, outdated);
        }
    }
    updates
}

/// Refuses an update for an install `installed_plugins.json` does not list:
/// the command's arguments come from the webview, and this keeps them to
/// installs Claude Code itself recorded.
pub fn require_plugin_install(
    home: &Path,
    plugin_id: &str,
    scope: &str,
    project_path: Option<&str>,
) -> Result<(), String> {
    let installed = std::fs::read_to_string(
        skill_studio_host::agent_path(home, ".claude")
            .join("plugins")
            .join("installed_plugins.json"),
    )
    .unwrap_or_default();
    let found = parse_installs(&installed)
        .get(plugin_id)
        .is_some_and(|installs| {
            installs.iter().any(|install| {
                install.scope.as_deref().unwrap_or("user") == scope
                    && (scope == "user" || install.project_path.as_deref() == project_path)
            })
        });
    if found {
        Ok(())
    } else {
        Err("This plugin install was not found.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    fn remote(sha: Option<&str>) -> RemoteSource {
        RemoteSource {
            url: "https://github.com/getsentry/sentry-for-claude".to_string(),
            path: None,
            sha: sha.map(str::to_string),
            git_ref: None,
        }
    }

    #[test]
    fn unsafe_or_unpinned_remote_sources_build_no_gh_call() {
        let base = remote(Some("abcd"));
        assert!(gh_manifest_api_path(&base).is_some());
        let with = |edit: &dyn Fn(&mut RemoteSource)| {
            let mut source = base.clone();
            edit(&mut source);
            gh_manifest_api_path(&source)
        };
        assert_eq!(with(&|s| s.sha = None), None);
        assert_eq!(with(&|s| s.sha = Some("abc;rm".to_string())), None);
        assert_eq!(with(&|s| s.path = Some("../etc".to_string())), None);
        assert_eq!(with(&|s| s.path = Some("a/../b".to_string())), None);
        assert_eq!(with(&|s| s.path = Some("a b".to_string())), None);
        assert_eq!(
            with(&|s| s.url = "https://gitlab.com/o/r".to_string()),
            None
        );
        assert_eq!(
            with(&|s| s.url = "https://github.com/../r".to_string()),
            None
        );
        assert_eq!(
            with(&|s| s.url = "https://github.com/o/r?x=1".to_string()),
            None
        );
    }

    /// Flow: a marketplace entry's relative source walks out of the
    /// marketplace folder, by `..` or by a symlink.
    /// Expectation: the manifest outside is never read (Unknown).
    #[test]
    fn a_relative_source_that_escapes_the_marketplace_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let market = dir.path().join("market");
        fs::create_dir_all(&market).unwrap();
        let outside = dir.path().join("outside/.claude-plugin");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("plugin.json"), r#"{"version":"6.6.6"}"#).unwrap();

        assert_eq!(
            skill_studio_core::plugin_release::local_manifest_version(
                &skill_studio_host::RealFs,
                &market,
                "../outside"
            ),
            ManifestVersion::Unknown
        );
        assert_eq!(
            skill_studio_core::plugin_release::local_manifest_version(
                &skill_studio_host::RealFs,
                &market,
                dir.path().join("outside").to_str().unwrap()
            ),
            ManifestVersion::Unknown
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("outside"), market.join("link")).unwrap();
            assert_eq!(
                skill_studio_core::plugin_release::local_manifest_version(
                    &skill_studio_host::RealFs,
                    &market,
                    "./link"
                ),
                ManifestVersion::Unknown
            );
        }
    }

    fn write_fixture(home: &Path, installed: &str, marketplace: Option<&str>) {
        let plugins = home.join(".claude/plugins");
        fs::create_dir_all(&plugins).unwrap();
        fs::write(plugins.join("installed_plugins.json"), installed).unwrap();
        if let Some(body) = marketplace {
            let dir = plugins.join("marketplaces/claude-plugins-official/.claude-plugin");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("marketplace.json"), body).unwrap();
        }
    }

    fn write_manifest(home: &Path, relative: &str, body: &str) {
        let dir = home
            .join(".claude/plugins/marketplaces/claude-plugins-official")
            .join(relative)
            .join(".claude-plugin");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plugin.json"), body).unwrap();
    }

    const MARKETPLACE: &str = r#"{"plugins":[
        {"name":"sentry","version":null,"source":{"source":"url","url":"https://github.com/getsentry/sentry-for-claude","sha":"73e53541"}},
        {"name":"codex","version":"1.0.6","source":"./plugins/codex"},
        {"name":"plugin-dev","source":"./plugin-dev"}]}"#;

    #[test]
    fn managed_and_missing_project_installs_are_skipped() {
        let home = tempfile::tempdir().unwrap();
        let gone = home.path().join("deleted-project");
        write_fixture(
            home.path(),
            &format!(
                r#"{{"plugins":{{"codex@claude-plugins-official":[
                    {{"scope":"managed","version":"1.0.0"}},
                    {{"scope":"project","version":"1.0.0"}},
                    {{"scope":"project","projectPath":"{}","version":"1.0.0"}},
                    {{"scope":"local","projectPath":"{}","version":"1.0.0"}}]}}}}"#,
                gone.display(),
                home.path().display()
            ),
            Some(MARKETPLACE),
        );
        let updates = read_plugin_updates(home.path(), &[], &PluginVersionCache::default());
        assert_eq!(
            updates.get("codex@claude-plugins-official"),
            Some(&vec![PluginInstallUpdate {
                scope: "local".to_string(),
                project_path: Some(home.path().display().to_string())
            }])
        );
    }

    #[test]
    fn update_requires_an_install_that_installed_plugins_lists() {
        let home = tempfile::tempdir().unwrap();
        write_fixture(
            home.path(),
            r#"{"plugins":{"codex@claude-plugins-official":[
                {"scope":"user","version":"1.0.0"},
                {"scope":"project","projectPath":"/p/a","version":"1.0.0"}]}}"#,
            None,
        );
        let id = "codex@claude-plugins-official";
        assert!(require_plugin_install(home.path(), id, "user", None).is_ok());
        assert!(require_plugin_install(home.path(), id, "project", Some("/p/a")).is_ok());
        let refused = "This plugin install was not found.";
        for (id, scope, path) in [
            ("other@claude-plugins-official", "user", None),
            (id, "project", Some("/p/b")),
            (id, "project", None),
            (id, "local", Some("/p/a")),
        ] {
            assert_eq!(
                require_plugin_install(home.path(), id, scope, path),
                Err(refused.to_string()),
                "{id} {scope} {path:?}"
            );
        }
        let empty = tempfile::tempdir().unwrap();
        assert!(require_plugin_install(empty.path(), id, "user", None).is_err());
    }

    /// Flow: the marketplace sets `metadata.pluginRoot` and lists a bare name.
    /// Expectation: the manifest is read under the root; an escaping root is
    /// still rejected. A failure means those plugins never report updates.
    #[test]
    fn plugin_root_is_prepended_to_bare_relative_sources() {
        let body = r#"{"metadata":{"pluginRoot":"./plugins"},"plugins":[
            {"name":"fmt","source":"formatter"},
            {"name":"dot","source":"./other"},
            {"name":"up","source":"../escape"}]}"#;
        let source = |name| marketplace_release(body, name).unwrap().source;
        assert_eq!(
            source("fmt"),
            PluginSource::Relative("./plugins/formatter".to_string())
        );
        assert_eq!(source("dot"), PluginSource::Relative("./other".to_string()));

        let home = tempfile::tempdir().unwrap();
        write_fixture(
            home.path(),
            r#"{"plugins":{
                "fmt@claude-plugins-official":[{"scope":"user","version":"1.0.0"}],
                "up@claude-plugins-official":[{"scope":"user","version":"1.0.0"}]}}"#,
            Some(body),
        );
        write_manifest(home.path(), "plugins/formatter", r#"{"version":"1.1.0"}"#);
        let updates = read_plugin_updates(home.path(), &[], &PluginVersionCache::default());
        assert!(updates.contains_key("fmt@claude-plugins-official"));
        assert!(!updates.contains_key("up@claude-plugins-official"));
    }
}
