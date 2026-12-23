//! Claude Code plugin release comparisons shared by installed desktop and headless skills.
pub mod hosted;

use crate::ports::ScopeFs;
use crate::skill_update_check::LookupCache;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// One entry of `installed_plugins.json`'s per-id install list.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginInstall {
    /// Install scope reported by Claude Code.
    pub scope: Option<String>,
    /// Project associated with a project or local install.
    pub project_path: Option<String>,
    /// Version recorded in the install or marketplace entry.
    pub version: Option<String>,
    /// Directory that Claude Code loads for this install.
    pub install_path: Option<PathBuf>,
    /// Source revision recorded at installation.
    pub git_commit_sha: Option<String>,
}

impl PluginInstall {
    /// Organization-managed plugins and installs for a deleted project cannot be updated.
    pub fn is_updatable(&self, project_exists: impl FnOnce(&Path) -> bool) -> bool {
        match self.scope.as_deref().unwrap_or("user") {
            "managed" => false,
            "project" | "local" => self
                .project_path
                .as_deref()
                .is_some_and(|path| project_exists(Path::new(path))),
            _ => true,
        }
    }
}

/// Parses `installed_plugins.json` into installs per plugin id, dropping an
/// id whose install list does not parse.
pub fn parse_installs(installed_json: &str) -> BTreeMap<String, Vec<PluginInstall>> {
    let Ok(root) = serde_json::from_str::<Value>(installed_json) else {
        return BTreeMap::new();
    };
    let Some(plugins) = root.get("plugins").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    plugins
        .iter()
        .filter_map(|(id, installs)| {
            let installs = serde_json::from_value::<Vec<PluginInstall>>(installs.clone()).ok()?;
            Some((id.clone(), installs))
        })
        .collect()
}

/// The release metadata Claude Code recorded for a selected installed skill.
#[derive(Debug, Clone, PartialEq, Eq, Ord, PartialOrd)]
pub struct InstalledPlugin {
    /// Registered marketplace.
    pub marketplace: String,
    /// Plugin name in that marketplace.
    pub name: String,
    /// Installed release version.
    pub version: Option<String>,
    /// Installed revision, for an unversioned remote source.
    pub commit: Option<String>,
    /// Install scope reported by Claude Code: `user`, `project` or `local`.
    pub scope: String,
    /// Project of a project or local install. Claude Code finds such an
    /// install only from that folder.
    pub project_path: Option<String>,
}

pub(crate) fn installed_targets(
    rt: &crate::Runtime,
    deployment: &crate::dto::DeploymentDto,
    installs: &std::cell::OnceCell<BTreeMap<String, Vec<PluginInstall>>>,
) -> Vec<InstalledPlugin> {
    let Some(plugin) = deployment.plugin.as_ref() else {
        return Vec::new();
    };
    if !matches!(&deployment.root.kind, crate::identity::RootKind::PluginCache(id) if id.as_str() == "claude-code")
    {
        return Vec::new();
    }
    let fs = rt.ports.fs.as_ref();
    let rows = installs.get_or_init(|| {
        let path = rt
            .scope
            .global_root_path(Path::new(".claude/plugins/installed_plugins.json"));
        fs.canonicalize(&path)
            .ok()
            .filter(|p| rt.scope.contains(p))
            .and_then(|p| read_plugin_json(fs, &p))
            .as_deref()
            .map(parse_installs)
            .unwrap_or_default()
    });
    let id = format!("{}@{}", plugin.plugin, plugin.marketplace);
    let Some(rows) = rows.get(&id) else {
        return Vec::new();
    };
    let Ok(live) = fs.canonicalize(&deployment.path) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|install| {
            install.is_updatable(|path| {
                fs.canonicalize(path)
                    .ok()
                    .filter(|path| rt.scope.contains(path))
                    .and_then(|path| fs.symlink_metadata(&path).ok())
                    .is_some_and(|facts| facts.kind == crate::ports::FileKind::Dir)
            }) && install.install_path.as_ref().is_some_and(|p| {
                live.starts_with(p) || fs.canonicalize(p).is_ok_and(|p| live.starts_with(p))
            })
        })
        .map(|install| InstalledPlugin {
            marketplace: plugin.marketplace.clone(),
            name: plugin.plugin.clone(),
            version: install.version.clone(),
            commit: install.git_commit_sha.clone(),
            scope: install.scope.clone().unwrap_or_else(|| "user".to_string()),
            project_path: install.project_path.clone(),
        })
        .collect()
}

/// A marketplace entry's `source` that lives in a git repo.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RemoteSource {
    /// Repository holding the plugin source.
    pub url: String,
    /// Folder of the plugin inside the repo (`git-subdir`).
    pub path: Option<String>,
    /// Commit to which the marketplace pins the source.
    pub sha: Option<String>,
    /// Branch or tag the marketplace follows when it pins no `sha`.
    pub git_ref: Option<String>,
}

/// Where a marketplace entry's plugin files live.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum PluginSource {
    /// A folder inside the marketplace checkout (`"./plugins/codex"`).
    Relative(String),
    /// A remotely hosted plugin.
    Remote(RemoteSource),
    /// An unrecognized source, which cannot confirm an update.
    #[default]
    Unsupported,
}

/// What a marketplace entry says about the latest release of a plugin.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MarketplaceRelease {
    /// Version recorded in the install or marketplace entry.
    pub version: Option<String>,
    /// Location of the release named by this entry.
    pub source: PluginSource,
}

/// The `version` of the source's `.claude-plugin/plugin.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestVersion {
    /// The version declared by the plugin itself.
    Version(String),
    /// The manifest is absent or has no `version`.
    NoVersion,
    /// Not readable (yet): no claim can be made.
    Unknown,
}

/// Result of comparing one installed plugin with its release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginUpdateVerdict {
    /// The installed version or commit differs from the release.
    Available,
    /// The installed version or commit matches the release.
    Current,
    /// No version to compare and no sha pair: say nothing.
    NoClaim,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

/// The version (or unversioned source commit) an installed plugin can be checked against.
#[derive(Debug, Clone)]
pub enum PublishedRevision {
    /// The version supplied by the manifest or its marketplace.
    Version(String),
    /// A remote plugin with neither version is identified by its pinned commit.
    Commit(String),
}

impl PublishedRevision {
    fn for_release(manifest: &ManifestVersion, release: &MarketplaceRelease) -> Option<Self> {
        if matches!(manifest, ManifestVersion::Unknown) {
            return None;
        }
        if let Some(version) = release_version(manifest, release) {
            return Some(Self::Version(version.to_owned()));
        }
        match &release.source {
            PluginSource::Remote(remote) => {
                non_empty(remote.sha.as_deref()).map(|sha| Self::Commit(sha.to_owned()))
            }
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Version(value) | Self::Commit(value) => value,
        }
    }

    pub(crate) fn compare<'a>(
        &self,
        version: Option<&'a str>,
        sha: Option<&'a str>,
    ) -> (Option<&'a str>, PluginUpdateVerdict) {
        let (installed, same) = match self {
            Self::Version(latest) => (version, installed_version_matches(version, latest)),
            Self::Commit(latest) => {
                let Some(installed) = non_empty(sha) else {
                    return (None, PluginUpdateVerdict::NoClaim);
                };
                (
                    Some(installed),
                    latest.starts_with(installed) || installed.starts_with(latest),
                )
            }
        };
        (
            installed,
            if same {
                PluginUpdateVerdict::Current
            } else {
                PluginUpdateVerdict::Available
            },
        )
    }
}

/// Compares the manifest version, marketplace version, or pinned source commit in that order.
pub fn plugin_update_verdict(
    install: &PluginInstall,
    manifest: &ManifestVersion,
    release: &MarketplaceRelease,
) -> PluginUpdateVerdict {
    PublishedRevision::for_release(manifest, release).map_or(
        PluginUpdateVerdict::NoClaim,
        |revision| {
            revision
                .compare(
                    install.version.as_deref(),
                    install.git_commit_sha.as_deref(),
                )
                .1
        },
    )
}

fn release_version<'a>(
    manifest: &'a ManifestVersion,
    release: &'a MarketplaceRelease,
) -> Option<&'a str> {
    match manifest {
        ManifestVersion::Version(version) => Some(version),
        ManifestVersion::NoVersion => non_empty(release.version.as_deref()),
        ManifestVersion::Unknown => None,
    }
}

/// An unversioned install precedes a known release. Claude Code records it as "unknown".
pub(crate) fn installed_version_matches(installed: Option<&str>, release: &str) -> bool {
    installed.is_some_and(|value| !value.is_empty() && value != "unknown" && value == release)
}

fn parse_source(source: &Value) -> PluginSource {
    if let Some(relative) = source.as_str() {
        return PluginSource::Relative(relative.to_string());
    }
    let field = |name: &str| source.get(name).and_then(Value::as_str).map(str::to_string);
    let url = match source.get("source").and_then(Value::as_str) {
        Some("url" | "git-subdir") => field("url"),
        Some("github") => field("repo").map(|repo| format!("https://github.com/{repo}")),
        _ => None,
    };
    match url {
        Some(url) => PluginSource::Remote(RemoteSource {
            url,
            path: field("path"),
            sha: field("sha"),
            git_ref: field("ref"),
        }),
        None => PluginSource::Unsupported,
    }
}

/// Parses the `plugins[]` entry named `plugin` out of a `marketplace.json`
/// body. `None` when the body is not JSON or has no such entry.
pub fn marketplace_release(marketplace_json: &str, plugin: &str) -> Option<MarketplaceRelease> {
    entry_release(&serde_json::from_str(marketplace_json).ok()?, plugin)
}

fn entry_release(root: &Value, plugin: &str) -> Option<MarketplaceRelease> {
    let entry = root
        .get("plugins")?
        .as_array()?
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(plugin))?;
    let plugin_root = root
        .get("metadata")
        .and_then(|metadata| metadata.get("pluginRoot"))
        .and_then(Value::as_str)
        .filter(|root| !root.is_empty());
    let mut source = entry.get("source").map(parse_source).unwrap_or_default();
    // Claude Code prepends `metadata.pluginRoot` to a bare-name relative source.
    if let (PluginSource::Relative(relative), Some(plugin_root)) = (&mut source, plugin_root) {
        if !relative.starts_with("./") {
            *relative = format!("{}/{relative}", plugin_root.trim_end_matches('/'));
        }
    }
    Some(MarketplaceRelease {
        version: entry
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string),
        source,
    })
}

/// Reads the version a plugin declares in its manifest.
pub fn manifest_version_from_json(body: &str) -> ManifestVersion {
    let Ok(manifest) = serde_json::from_str::<Value>(body) else {
        return ManifestVersion::Unknown;
    };
    match manifest.get("version").and_then(Value::as_str) {
        Some(version) if !version.is_empty() => ManifestVersion::Version(version.to_string()),
        _ => ManifestVersion::NoVersion,
    }
}

/// Reads `<marketplace_dir>/<relative>/.claude-plugin/plugin.json`. A path
/// that leaves the marketplace folder, lexically or through a symlink, is
/// `Unknown`, as is a manifest that is not JSON.
pub fn local_manifest_version(
    fs: &dyn ScopeFs,
    marketplace_dir: &Path,
    relative: &str,
) -> ManifestVersion {
    let relative = Path::new(relative);
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return ManifestVersion::Unknown;
    }
    let manifest = marketplace_dir
        .join(relative)
        .join(".claude-plugin")
        .join("plugin.json");
    let Ok(root) = fs.canonicalize(marketplace_dir) else {
        return ManifestVersion::Unknown;
    };
    let resolved = match fs.canonicalize(&manifest) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ManifestVersion::NoVersion
        }
        Err(_) => return ManifestVersion::Unknown,
    };
    if !resolved.starts_with(&root) {
        return ManifestVersion::Unknown;
    }
    read_plugin_json(fs, &resolved)
        .as_deref()
        .map_or(ManifestVersion::Unknown, manifest_version_from_json)
}

fn read_plugin_json(fs: &dyn ScopeFs, path: &Path) -> Option<String> {
    String::from_utf8(
        fs.read_capped(path, crate::ownership::OWNERSHIP_LEDGER_MAX_BYTES)
            .ok()?,
    )
    .ok()
}

struct LocalCatalog {
    root: PathBuf,
    entries: Value,
}

/// Reads Claude Code's registered local catalogs once per check.
pub struct LocalPluginManifestLookup<'a> {
    fs: &'a dyn ScopeFs,
    plugins: PathBuf,
    contains: Box<dyn Fn(&Path) -> bool + Send + Sync + 'a>,
    catalogs: LookupCache<String, Option<Arc<LocalCatalog>>>,
    known: OnceLock<Option<Value>>,
}

impl<'a> LocalPluginManifestLookup<'a> {
    /// Restricts catalog reads to the same roots as the inventory.
    pub fn for_runtime(rt: &'a crate::Runtime) -> Self {
        Self::new(
            rt.ports.fs.as_ref(),
            rt.scope.global_root_path(Path::new(".claude/plugins")),
            |path| rt.scope.contains(path),
        )
    }

    /// The adapter supplies the Claude plugins directory and its permitted canonical paths.
    pub fn new(
        fs: &'a dyn ScopeFs,
        plugins: PathBuf,
        contains: impl Fn(&Path) -> bool + Send + Sync + 'a,
    ) -> Self {
        Self {
            fs,
            plugins,
            contains: Box::new(contains),
            catalogs: LookupCache::default(),
            known: OnceLock::new(),
        }
    }

    fn read_json(&self, path: &Path) -> Option<Value> {
        let resolved = self.fs.canonicalize(path).ok()?;
        if !(self.contains)(&resolved) {
            return None;
        }
        serde_json::from_str(&read_plugin_json(self.fs, &resolved)?).ok()
    }

    fn registration(&self, marketplace: &str) -> Option<&Value> {
        self.known
            .get_or_init(|| self.read_json(&self.plugins.join("known_marketplaces.json")))
            .as_ref()?
            .get(marketplace)
    }

    fn catalog(&self, marketplace: &str, allow_cached_checkout: bool) -> Option<Arc<LocalCatalog>> {
        let entry = self.registration(marketplace);
        let source = entry
            .and_then(|entry| entry.pointer("/source/source"))
            .and_then(Value::as_str);
        let registered_local = matches!(source, Some("directory" | "file"));
        // A hosted or unregistered checkout cannot establish the current release by itself.
        if !registered_local && !allow_cached_checkout {
            return None;
        }
        self.catalogs.get(marketplace.to_owned(), || {
            let mut components = Path::new(marketplace).components();
            if !matches!(components.next(), Some(Component::Normal(_)))
                || components.next().is_some()
            {
                return None;
            }
            let location = if registered_local
                || entry.is_some_and(|row| row.get("installLocation").is_some())
            {
                PathBuf::from(entry?.get("installLocation")?.as_str()?)
            } else {
                self.plugins.join("marketplaces").join(marketplace)
            };
            if !location.is_absolute() {
                return None;
            }
            let root = self.fs.canonicalize(&location).ok()?;
            if !(self.contains)(&root) {
                return None;
            }
            let file = if source == Some("file") {
                PathBuf::from(entry?.pointer("/source/path")?.as_str()?)
            } else if matches!(source, Some("github" | "git")) {
                root.join(hosted::registered_catalog_path(entry?)?)
            } else {
                root.join(".claude-plugin/marketplace.json")
            };
            let file = self.fs.canonicalize(&file).ok()?;
            if !file.starts_with(&root) {
                return None;
            }
            let entries = serde_json::from_str(&read_plugin_json(self.fs, &file)?).ok()?;
            Some(Arc::new(LocalCatalog { root, entries }))
        })
    }

    /// The release described by the local catalog, including a hosted marketplace's checkout.
    pub fn release(&self, marketplace: &str, plugin: &str) -> Option<MarketplaceRelease> {
        entry_release(&self.catalog(marketplace, true)?.entries, plugin)
    }

    /// The manifest under the same registered root that supplied the catalog.
    pub fn manifest(&self, marketplace: &str, relative: &str) -> ManifestVersion {
        self.catalog(marketplace, true)
            .map_or(ManifestVersion::Unknown, |catalog| {
                local_manifest_version(self.fs, &catalog.root, relative)
            })
    }
}

impl crate::skill_update_check::PluginManifestLookup for LocalPluginManifestLookup<'_> {
    fn marketplace_version(
        &self,
        marketplace: &str,
        plugin: &str,
    ) -> Result<Option<String>, crate::CoreError> {
        let Some(catalog) = self.catalog(marketplace, false) else {
            return Ok(None);
        };
        let Some(release) = entry_release(&catalog.entries, plugin) else {
            return Ok(None);
        };
        let PluginSource::Relative(relative) = &release.source else {
            return Ok(None);
        };
        let manifest = local_manifest_version(self.fs, &catalog.root, relative);
        Ok(release_version(&manifest, &release).map(str::to_owned))
    }
}
