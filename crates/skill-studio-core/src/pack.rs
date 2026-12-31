//! Packs: each source that ships installed skills, and the state of its
//! skills. Offline unless the caller passes a [`PackRemote`].
mod dotagents;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::Inventory;
use crate::error::{CoreError, ErrorCode};
use crate::identity::{ProjectRef, RootKind, RootScope};
use crate::lock_file::{self, LocalEdits, SkillLockFile};
use crate::ops::{OpStatus, Operation, Outcome};
use crate::ports::{CancelToken, FileKind, OpContext, Runtime, ScopeFs, ScopedReads};
use crate::view::ViewList;

/// `agent_home_roots` key for the folder that holds the skills CLI's global
/// `.skill-lock.json` when `$XDG_STATE_HOME` moves it out of `~/.agents`.
pub const SKILLS_CLI_STATE_ROOT: &str = "skills-cli-state";

const SKILL_FILE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Input for `pack_list`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackListRequest {
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Ask each git source for its newest commit and skills. Off by default:
    /// without it the call reads local files only.
    #[serde(default)]
    pub remote: bool,
}

/// Input for `pack_show`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackShowRequest {
    /// Pack source exactly as `pack_list` reports it.
    pub source: String,
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Ask the git source for its newest commit and skills.
    #[serde(default)]
    pub remote: bool,
}

/// The tool that installed a pack.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PackKind {
    /// `npx skills add` from a git source.
    SkillsSh,
    /// `npx skills experimental_sync` from an npm package (`via` in `skills-lock.json`).
    Npm,
    /// `npx @sentry/dotagents` skills and plugins.
    Dotagents,
    /// A Claude Code or Codex plugin cache.
    Plugin,
}

/// What the remote check found for one pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RemoteState {
    /// The call did not ask for a remote check.
    NotChecked,
    /// The pack has no git source to check.
    NoGitSource,
    /// The pack is pinned to one commit, so upstream cannot move.
    PinnedToCommit,
    /// The source answered.
    Checked {
        /// Upstream commit the check compared against.
        commit: String,
    },
    /// The source did not answer.
    Failed {
        /// Git's own message.
        #[schemars(extend("x-untrusted" = true))]
        reason: String,
    },
}

/// One installed skill of a pack, at one scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackSkill {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Declared dotagents plugin that supplied this copy, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub plugin_name: Option<String>,
    /// Global or one project.
    pub scope: RootScope,
    /// Installed folder, when one is on disk.
    #[schemars(extend("x-untrusted" = true))]
    pub path: Option<PathBuf>,
    /// Agents that load this skill at this scope.
    pub agents: Vec<String>,
    /// The folder differs from the hash its lock recorded. Absent: no hash to compare.
    pub edited: Option<bool>,
    /// Upstream has a different version, or the pack is pinned to a commit
    /// that is not the installed one. Absent: no remote check, or no answer.
    pub behind: Option<bool>,
    /// How the source changed automatic invocation in SKILL.md.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_change: Option<String>,
    /// This local skill follows the pack through a three-way Pull.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forked: bool,
    // A pack action targets a standalone skill by scope and name. Only the
    // entry that actually owns that installation may supply the target.
    #[serde(skip)]
    pub(crate) action_block: Option<&'static str>,
}

/// One source that ships installed skills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Pack {
    /// `owner/repo`, git URL, npm package, or `plugin@marketplace`.
    #[schemars(extend("x-untrusted" = true))]
    pub source: String,
    /// The tool that installed it.
    pub kind: PackKind,
    /// Git URL the remote check uses.
    #[schemars(extend("x-untrusted" = true))]
    pub git_url: Option<String>,
    /// Branch, tag, commit, or plugin version the install is pinned to.
    #[schemars(extend("x-untrusted" = true))]
    pub ref_pin: Option<String>,
    /// A shell command a teammate can use to install this pack. Included in pack details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub install_command: Option<String>,
    /// Commands the owning agent runs to update this pack. Skill Studio does not run them.
    pub update_commands: Vec<String>,
    /// Scopes with at least one skill of this pack.
    pub scopes: Vec<RootScope>,
    /// Installed skills, by scope and name.
    pub skills: Vec<PackSkill>,
    /// Upstream skills that are not installed. Empty without a remote check.
    #[schemars(extend("x-untrusted" = true))]
    pub new_upstream: Vec<String>,
    /// Subagents upstream ships that `npx skills` does not install, for a
    /// skills.sh pack after a remote check. dotagents `[[subagents]]` installs them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub subagents_not_installed: Vec<String>,
    /// Skills with local edits.
    pub edited_count: usize,
    /// Skills behind upstream.
    pub behind_count: usize,
    /// Remote check result.
    pub remote: RemoteState,
    /// The source this pack's skills moved away from with
    /// `pack_switch_source`, such as the repo the pack's source is a fork
    /// of, and how the pack compares with it. Absent for a pack that never
    /// moved.
    pub original: Option<crate::pack_original::PackOriginal>,
    /// One line for a person or agent.
    #[schemars(extend("x-untrusted" = true))]
    pub summary: String,
}

/// Result of `pack_list` and `pack_show`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackReport {
    /// Packs by kind, source, and pin.
    pub packs: Vec<Pack>,
    /// One line for a person or agent.
    pub summary: String,
    /// Whether the scan behind the packs read every skill folder. Not part
    /// of the schema 1 wire shape; the schema 2 `packs` answer says
    /// `partial` from it.
    #[serde(skip)]
    #[schemars(skip)]
    pub completeness: crate::dto::Completeness,
}

fn install_command(
    fs: &dyn ScopeFs,
    key: &PackKey,
    url: Option<&str>,
    entries: &[Entry],
) -> Option<String> {
    use crate::pack_export::{install_line, shell_word};
    let source = &key.source;
    let reference = key.ref_pin.as_deref();
    if reference.is_some_and(|r| r.starts_with('-')) {
        return None;
    }
    let names: BTreeSet<&str> = entries
        .iter()
        .filter(|entry| !entry.forked)
        .map(|e| e.name.as_str())
        .collect();
    if names.is_empty()
        || names
            .iter()
            .any(|name| name.is_empty() || name.starts_with('-'))
    {
        return None;
    }
    match key.kind {
        PackKind::SkillsSh => {
            let url = url?;
            let source = if git_url(source).as_deref() == Some(url)
                && !source.contains("://")
                && !source.starts_with("git@")
            {
                share_git_url(source)?
            } else {
                share_git_url(url)?
            };
            let pinned = reference.map_or_else(|| source.clone(), |r| format!("{source}#{r}"));
            Some(install_line(
                &pinned,
                &names.into_iter().map(String::from).collect::<Vec<_>>(),
            ))
        }
        PackKind::Npm => {
            let valid_part = |part: &str| {
                !part.is_empty()
                    && !part.starts_with(['.', '-'])
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            };
            let valid = source.strip_prefix('@').map_or_else(
                || valid_part(source),
                |scoped| {
                    scoped
                        .split_once('/')
                        .is_some_and(|(scope, name)| valid_part(scope) && valid_part(name))
                },
            );
            if !valid {
                return None;
            }
            let projects: BTreeSet<_> = entries
                .iter()
                .filter_map(|entry| match &entry.scope {
                    RootScope::Project(project) => Some(&project.0),
                    RootScope::Global => None,
                })
                .collect();
            let versions: BTreeSet<_> = projects
                .into_iter()
                .filter_map(|project| {
                    let manifest = project
                        .join("node_modules")
                        .join(source)
                        .join("package.json");
                    let bytes = fs.read_capped(&manifest, 1024 * 1024).ok()?;
                    let package: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
                    let version = package.get("version")?.as_str()?;
                    (version.starts_with(|c: char| c.is_ascii_digit())
                        && version
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b".+-".contains(&byte)))
                    .then(|| version.to_owned())
                })
                .collect();
            let package = match versions.len() {
                0 => source.clone(),
                1 => format!("{source}@{}", versions.first()?),
                _ => return None,
            };
            Some(format!(
                "npm install {} && npx skills sync",
                shell_word(&package)
            ))
        }
        // Even a named dotagents add can refresh wildcard sources and overwrite
        // unrelated handwritten skills. We cannot inspect a teammate's scope.
        PackKind::Dotagents | PackKind::Plugin => None,
    }
}

/// An install line can leave this machine. Keep credentials, signed query strings,
/// local filesystem paths and private transport arguments out of the pasted text.
fn share_git_url(raw: &str) -> Option<String> {
    let (prefix, source) = raw
        .strip_prefix("git:")
        .filter(|value| !value.starts_with("//"))
        .map_or(("", raw), |source| ("git:", source));
    let source = source.split(['#', '?']).next()?;
    if source.starts_with('-') || source.chars().any(char::is_control) {
        return None;
    }
    if source.starts_with("https://") || source.starts_with("http://") {
        let (scheme, rest) = source.split_once("://")?;
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        if host.is_empty() || path.is_empty() {
            return None;
        }
        return Some(format!("{prefix}{scheme}://{host}/{path}"));
    }
    if source.starts_with("git@")
        || source.starts_with("ssh://git@")
        || (git_url(source).is_some() && !source.contains("://"))
    {
        Some(format!("{prefix}{source}"))
    } else {
        None
    }
}

impl Outcome for PackReport {
    const LISTS: &'static [ViewList<'static>] =
        &[ViewList::new("/packs", &["/kind", "/source", "/ref_pin"])
            .with_nested("/skills", &["/scope", "/name"])];

    fn status(&self) -> OpStatus {
        if self
            .packs
            .iter()
            .any(|pack| matches!(pack.remote, RemoteState::Failed { .. }))
        {
            OpStatus::Partial
        } else {
            self.completeness.into()
        }
    }
}

/// One skill folder in an upstream checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSkill {
    /// Folder relative to the repository root, `/`-separated, `""` for the root.
    pub dir: String,
    /// Skill name: the `SKILL.md` frontmatter `name`, else the folder name.
    pub name: String,
    /// Git tree SHA of the folder, as GitHub reports it.
    pub tree_hash: String,
    /// SKILL.md disables automatic invocation. Unknown for unreadable headers.
    pub manual: Option<bool>,
    /// [`skills_cli_folder_hash`] of the folder.
    pub folder_hash: String,
}

/// An upstream checkout at one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePack {
    /// Commit the checkout is at.
    pub commit: String,
    /// Every skill folder in the checkout.
    pub skills: Vec<RemoteSkill>,
    /// Subagents in the checkout's root `agents/*.md`, by file name without
    /// `.md`. `npx skills` does not install them; dotagents `[[subagents]]` does.
    pub subagents: Vec<String>,
}

/// Why a git source could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// Git cannot run on this computer.
    GitMissing,
    /// The source is private or does not exist for this user's git login.
    NoAccess,
    /// Any other failure, in git's own words.
    Failed(String),
}

impl RemoteError {
    /// Classifies a failed git run by its stderr: `None` when the text names
    /// neither a missing git nor a refused or unknown repository.
    pub fn from_git_stderr(stderr: &str) -> Option<RemoteError> {
        let text = stderr.to_ascii_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|needle| text.contains(needle));
        if has(&[
            "no developer tools were found",
            "invalid active developer path",
        ]) {
            Some(RemoteError::GitMissing)
        } else if has(&[
            "repository not found",
            "could not read username",
            "could not read password",
            "saml sso",
            "authentication failed",
            "permission denied (publickey)",
            "returned error: 403",
        ]) || (text.contains("repository '") && text.contains("' not found"))
        {
            Some(RemoteError::NoAccess)
        } else {
            None
        }
    }

    /// One sentence for a person, naming `source` as they typed it.
    pub fn text(&self, source: &str) -> String {
        match self {
            RemoteError::GitMissing => crate::install_tools::GIT_MISSING.to_string(),
            RemoteError::NoAccess => crate::install_tools::no_access(source),
            RemoteError::Failed(reason) => format!("could not read {source}: {reason}"),
        }
    }
}

/// Reads one git source. The host runs git with the user's credentials.
/// A pack check asks for several sources at the same time.
pub trait PackRemote: Send + Sync {
    /// Newest commit of `git_ref` (default branch when absent) and its skills.
    fn fetch(
        &self,
        url: &str,
        git_ref: Option<&str>,
        cancel: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError>;
}

/// Lists every installed pack.
pub fn pack_list(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackListRequest,
    remote: Option<&dyn PackRemote>,
) -> Result<PackReport, CoreError> {
    pack_list_with_commands(rt, ctx, req, remote, false)
}

/// Lists packs with install lines when a surface offers a Share action on every row.
pub fn pack_list_with_commands(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackListRequest,
    remote: Option<&dyn PackRemote>,
    include_commands: bool,
) -> Result<PackReport, CoreError> {
    rt.run(Operation::PackList, ctx, || {
        report_only(
            rt,
            ctx,
            req.project_path.as_deref(),
            None,
            requested_remote(req.remote, remote)?.map(Sources::All),
            include_commands,
        )
    })
}

/// Shows the packs with one source.
pub fn pack_show(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackShowRequest,
    remote: Option<&dyn PackRemote>,
) -> Result<PackReport, CoreError> {
    rt.run(Operation::PackShow, ctx, || {
        let report = report_only(
            rt,
            ctx,
            req.project_path.as_deref(),
            Some(&req.source),
            requested_remote(req.remote, remote)?.map(Sources::All),
            true,
        )?;
        if report.packs.is_empty() {
            return Err(no_pack(&req.source));
        }
        Ok(report)
    })
}

pub(crate) fn no_pack(source: &str) -> CoreError {
    CoreError::new(
        ErrorCode::NotFound,
        format!("no installed pack has source {source}; pack list shows the sources"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PackKey {
    kind: PackKind,
    source: String,
    ref_pin: Option<String>,
}

impl PackKey {
    fn identity(&self) -> String {
        if self.kind == PackKind::Dotagents {
            self.source.clone()
        } else {
            source_identity(self.kind, &self.source)
        }
    }
}

pub(crate) fn matches_source(kind: PackKind, shown: &str, pin: Option<&str>, wanted: &str) -> bool {
    // Row actions know the installer. A typed short name must still be
    // checked across all installers before a remote call or write.
    if let Some(source) = wanted.strip_prefix("skills.sh:") {
        return kind == PackKind::SkillsSh
            && source_identity(kind, shown) == source_identity(kind, source);
    }
    if let Some(source) = wanted.strip_prefix("dotagents:") {
        return kind == PackKind::Dotagents && shown == source;
    }
    if kind == PackKind::Dotagents {
        dotagents::matches(wanted, shown, pin)
    } else {
        source_identity(kind, shown) == source_identity(kind, wanted)
    }
}

struct Entry {
    key: PackKey,
    git_url: Option<String>,
    scope: RootScope,
    name: String,
    plugin_name: Option<String>,
    upstream_dir: Option<String>,
    recorded_hash: Option<String>,
    /// The commit the installed files came from, when the tool records it.
    installed_commit: Option<String>,
    /// An update moves the commit this skill is pinned to.
    pin_moves: bool,
    /// The user now names another source for it than the one it came from.
    source_changed: bool,
    unverified: bool,
    path: Option<PathBuf>,
    agents: Vec<String>,
    update_command: Option<String>,
    edited: Option<bool>,
    manual: Option<bool>,
    forked: bool,
}

fn requested_remote(
    wanted: bool,
    remote: Option<&dyn PackRemote>,
) -> Result<Option<&dyn PackRemote>, CoreError> {
    match (wanted, remote) {
        (false, _) => Ok(None),
        (true, Some(remote)) => Ok(Some(remote)),
        (true, None) => Err(CoreError::new(
            ErrorCode::Unsupported,
            "this surface has no git access for a remote check",
        )),
    }
}

/// Sources cloned at once. A clone mostly waits for its server, and an SSH
/// server refuses connections above 10 by default.
pub(crate) const CLONE_POOL_SIZE: usize = 8;

/// The Git sources a pack check reads, and what it reads them with.
#[derive(Clone, Copy)]
pub(crate) enum Sources<'a> {
    /// Each pack's source, and where a copied pack first came from.
    All(&'a dyn PackRemote),
    /// Only the packs that `npx skills` or dotagents can update. `true`
    /// also reads a source reported for malware, which an update otherwise
    /// installs nothing from.
    Updates(&'a dyn PackRemote, bool),
    /// Only the packs whose commit pin an update of `Asked` moves
    /// ([`crate::dotagents_ledger::update_moves_pin`]).
    MovedPins(&'a dyn PackRemote, Asked<'a>),
}

/// Skills requested within the selected packs. Empty means every skill.
#[derive(Clone, Copy)]
pub(crate) struct Asked<'a> {
    pub skills: &'a [String],
    /// Also read a source reported for malware.
    pub listed: bool,
}

impl Asked<'_> {
    fn has(&self, entries: &[Entry]) -> bool {
        self.skills.is_empty() || entries.iter().any(|e| self.skills.contains(&e.name))
    }
}

/// The packs, from a scan that reads only each `SKILL.md`. For answers that
/// change nothing: without folder hashes the scan cannot recognize a copy
/// Skill Studio installed, so remove and switch source use [`build`].
fn report_only(
    rt: &Runtime,
    ctx: &OpContext,
    project_path: Option<&Path>,
    source: Option<&str>,
    sources: Option<Sources<'_>>,
    include_commands: bool,
) -> Result<PackReport, CoreError> {
    let inventory = crate::ops::scan_metadata_for_report(rt, ctx)?;
    installed_from(
        rt,
        ctx,
        inventory,
        selected_scopes(rt, project_path)?,
        source,
    )?
    .report(rt, ctx, sources, include_commands)
    .map(|(report, _)| report)
}

/// The packs and the full scan they came from.
pub(crate) fn build(
    rt: &Runtime,
    ctx: &OpContext,
    project_path: Option<&Path>,
    source: Option<&str>,
    sources: Option<Sources<'_>>,
    include_commands: bool,
) -> Result<(PackReport, Inventory), CoreError> {
    read_installed(rt, ctx, project_path, source)?.report(rt, ctx, sources, include_commands)
}

/// The packs as this machine has them, checked for local edits, before any
/// source is asked.
pub(crate) struct InstalledPacks {
    packs: Vec<(PackKey, Vec<Entry>)>,
    inventory: Inventory,
}

pub(crate) fn read_installed(
    rt: &Runtime,
    ctx: &OpContext,
    project_path: Option<&Path>,
    source: Option<&str>,
) -> Result<InstalledPacks, CoreError> {
    let scopes = selected_scopes(rt, project_path)?;
    installed_from(rt, ctx, scan(rt, ctx)?, scopes, source)
}

/// [`read_installed`] of `scopes` alone, so a broken lock file in another
/// project does not matter.
pub(crate) fn read_installed_in(
    rt: &Runtime,
    ctx: &OpContext,
    scopes: BTreeSet<RootScope>,
) -> Result<InstalledPacks, CoreError> {
    let with_root = |scope| match scope {
        RootScope::Global => (RootScope::Global, None),
        RootScope::Project(project) => {
            let root = project.0.clone();
            (RootScope::Project(project), Some(root))
        }
    };
    let scopes = scopes.into_iter().map(with_root).collect();
    installed_from(rt, ctx, scan(rt, ctx)?, scopes, None)
}

pub(crate) fn installed_from(
    rt: &Runtime,
    ctx: &OpContext,
    inventory: Inventory,
    scopes: Vec<(RootScope, Option<PathBuf>)>,
    source: Option<&str>,
) -> Result<InstalledPacks, CoreError> {
    let fs = ScopedReads::new(rt.ports.fs.as_ref(), &rt.scope);
    let mut entries = Vec::new();
    for (scope, root) in scopes {
        ctx.checkpoint()?;
        let (global_lock, _) = ledger_entries(rt, &fs, &scope, root.as_deref(), &mut entries)?;
        if scope == RootScope::Global {
            local_forks(rt, &fs, &inventory, &mut entries)?;
        }
        for entry in entries.iter_mut().filter(|e| e.scope == scope) {
            if entry.path.is_none() {
                locate(rt, &inventory, entry);
            }
            entry.edited = local_edits(&fs, global_lock.as_ref(), entry);
        }
        plugin_entries(rt, &inventory, &scope, &mut entries);
    }
    let mut grouped: BTreeMap<PackKey, (PackKey, Vec<Entry>)> = BTreeMap::new();
    for entry in entries {
        let identity = PackKey {
            source: entry.key.identity(),
            ..entry.key.clone()
        };
        if source.is_none_or(|wanted| {
            matches_source(
                entry.key.kind,
                &entry.key.source,
                entry.key.ref_pin.as_deref(),
                wanted,
            )
        }) {
            let (shown, members) = grouped
                .entry(identity)
                .or_insert_with(|| (entry.key.clone(), Vec::new()));
            if entry.key.source.len() < shown.source.len() {
                shown.source.clone_from(&entry.key.source);
            }
            members.push(entry);
        }
    }
    if source.is_some()
        && grouped.len() > 1
        && grouped.keys().any(|key| key.kind == PackKind::Dotagents)
    {
        return Err(CoreError::new(ErrorCode::InvalidRequest,
            "More than one pack matches. Prefix the source shown in Packs with skills.sh: or dotagents:, or limit the request with project_path."));
    }
    Ok(InstalledPacks {
        packs: grouped.into_values().collect(),
        inventory,
    })
}

impl InstalledPacks {
    /// Name and scope of each skill that `npx skills` installed.
    pub(crate) fn skills_sh(&self) -> impl Iterator<Item = (&str, &RootScope)> {
        self.packs
            .iter()
            .filter(|(key, _)| key.kind == PackKind::SkillsSh)
            .flat_map(|(_, entries)| entries)
            .map(|entry| (entry.name.as_str(), &entry.scope))
    }

    /// Scope and name of each skill whose files differ from the recorded ones.
    pub(crate) fn edited(&self) -> BTreeSet<(RootScope, String)> {
        self.packs
            .iter()
            .flat_map(|(_, entries)| entries)
            .filter(|entry| entry.edited == Some(true))
            .map(|entry| (entry.scope.clone(), entry.name.clone()))
            .collect()
    }

    /// The report, with what each source has when `sources` can ask it.
    pub(crate) fn report(
        self,
        rt: &Runtime,
        ctx: &OpContext,
        sources: Option<Sources<'_>>,
        include_commands: bool,
    ) -> Result<(PackReport, Inventory), CoreError> {
        let inventory = self.inventory;
        let fs = ScopedReads::new(rt.ports.fs.as_ref(), &rt.scope);
        let records = crate::pack_original::read_records(&fs, &rt.scope.home.lexical);
        // Add installs globally, including when a fork lives outside
        // the selected pack or its original host is unknown.
        let forks: BTreeSet<_> = inventory
            .skills
            .iter()
            .filter(|skill| {
                skill.deployments.iter().any(|d| {
                    d.owner_kind == crate::identity::LifecycleOwnerKind::Fork
                        && d.root.scope == RootScope::Global
                })
            })
            .map(|skill| skill.name.0.as_str())
            .collect();
        // With `remote`, each pack is one small clone: most of the check.
        let packs = crate::skill_update_check::run_pooled_by(
            CLONE_POOL_SIZE,
            self.packs,
            ctx.cancel.as_ref(),
            |(key, entries): (PackKey, Vec<Entry>)| {
                let install_command = if include_commands {
                    install_command(
                        &fs,
                        &key,
                        entries.iter().find_map(|e| e.git_url.as_deref()),
                        &entries,
                    )
                } else {
                    None
                };
                pack(
                    rt,
                    (key, entries),
                    &forks,
                    install_command,
                    &records,
                    sources,
                    ctx.cancel.as_ref(),
                )
            },
        );
        // A cancel leaves packs unchecked or half checked: report the cancel.
        ctx.checkpoint()?;
        let packs: Vec<_> = packs.into_iter().flatten().collect();
        let summary = report_summary(&packs, sources.is_some());
        let completeness = inventory.completeness;
        Ok((
            PackReport {
                packs,
                summary,
                completeness,
            },
            inventory,
        ))
    }
}

pub(crate) fn scan(rt: &Runtime, ctx: &OpContext) -> Result<Inventory, CoreError> {
    crate::ops::scan_for_report(rt, ctx)
}

/// What makes two spellings of one source the same pack. A remote git
/// source drops its scheme, its user, a trailing `/` and `.git`, so
/// `owner/repo`, `https://github.com/Owner/repo.git`, and
/// `git@github.com:owner/repo.git` match; case is ignored only on GitHub.
/// A port stays. Local paths and other kinds match as written.
pub(crate) fn source_identity(kind: PackKind, source: &str) -> String {
    let source = source.trim();
    let local = source.starts_with(['/', '.', '~', '\\'])
        || source.as_bytes().get(1) == Some(&b':') && source.as_bytes()[0].is_ascii_alphabetic();
    if !matches!(kind, PackKind::SkillsSh | PackKind::Dotagents) || local {
        return source.to_string();
    }
    let (url, mut s) = match source.split_once("://") {
        Some((_, rest)) => (true, rest),
        None => (false, source),
    };
    if let Some((user, rest)) = s.split_once('@') {
        if !user.contains('/') {
            s = rest;
        }
    }
    let mut s = match s.split_once(':') {
        Some((host, rest)) if !url && !host.contains('/') => {
            format!("{host}/{}", rest.trim_start_matches('/'))
        }
        _ => s.to_string(),
    };
    s.truncate(s.trim_end_matches('/').len());
    if let Some(stripped) = s.strip_suffix(".git") {
        s = stripped.to_string();
    }
    if let Some((owner, repo)) = s.split_once('/') {
        if !owner.contains(['.', ':']) && !repo.contains('/') {
            s = format!("github.com/{s}");
        }
    }
    if s.to_ascii_lowercase().starts_with("github.com/") {
        s.make_ascii_lowercase();
    }
    s
}

/// The URL `git` takes for a `npx skills add` source, or `None` for a local path.
pub(crate) fn git_url(source: &str) -> Option<String> {
    let source = source.trim();
    if source.contains("://") || source.starts_with("git@") {
        return Some(source.to_string());
    }
    let (owner, repo) = source.split_once('/')?;
    let plain = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    (plain(owner) && plain(repo) && !owner.starts_with('.'))
        .then(|| format!("https://github.com/{owner}/{repo}.git"))
}

pub(crate) fn selected_scopes(
    rt: &Runtime,
    project_path: Option<&Path>,
) -> Result<Vec<(RootScope, Option<PathBuf>)>, CoreError> {
    let projects: Vec<_> = rt
        .scope
        .projects
        .iter()
        .filter(|p| project_path.is_none_or(|wanted| p.lexical == wanted || p.canonical == wanted))
        .map(|p| {
            (
                RootScope::Project(ProjectRef(p.lexical.clone())),
                Some(p.lexical.clone()),
            )
        })
        .collect();
    match project_path {
        None => Ok(std::iter::once((RootScope::Global, None))
            .chain(projects)
            .collect()),
        Some(wanted) if projects.is_empty() => Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "the project is not in this scope",
        )
        .at(wanted)),
        Some(_) => Ok(projects),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectLockEntry {
    source: String,
    #[serde(default)]
    source_type: String,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default, rename = "ref")]
    git_ref: Option<String>,
    #[serde(default)]
    skill_path: Option<String>,
    #[serde(default)]
    computed_hash: Option<String>,
    #[serde(default)]
    via: Option<String>,
}

#[derive(Deserialize, Default)]
struct DotagentsManifest {
    #[serde(rename = "defaultRepositorySource")]
    default_repository_source: Option<String>,
    #[serde(default)]
    skills: Vec<ManifestRow>,
    #[serde(default)]
    plugins: Vec<ManifestRow>,
}

#[derive(Deserialize)]
struct ManifestRow {
    name: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default, rename = "ref")]
    git_ref: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Deserialize, Default)]
struct DotagentsLock {
    #[serde(default)]
    skills: BTreeMap<String, DotagentsLockRow>,
    #[serde(default)]
    plugins: BTreeMap<String, DotagentsLockRow>,
}

#[derive(Deserialize)]
struct DotagentsLockRow {
    source: String,
    #[serde(default)]
    resolved_url: Option<String>,
    resolved_ref: Option<String>,
    #[serde(default)]
    resolved_path: Option<String>,
    #[serde(default)]
    resolved_commit: Option<String>,
}

/// Appends the skills.sh and dotagents entries of one scope. Returns the
/// global skills.sh lock, which [`local_edits`] needs for its 40-hex hashes.
fn ledger_entries(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    scope: &RootScope,
    project: Option<&Path>,
    entries: &mut Vec<Entry>,
) -> Result<(Option<SkillLockFile>, Vec<String>), CoreError> {
    let home = &rt.scope.home.lexical;
    let mut global_lock = None;
    let skills_sh: Vec<(String, ProjectLockEntry)> = if let Some(project) = project {
        let path = lock_file::project_lock_file_path(project);
        lock_file::read_project_lock_entries(fs, &path)?
            .into_iter()
            .collect()
    } else {
        let path = lock_file::global_lock_file_path(&rt.scope);
        let lock = lock_file::read_lock_file(fs, &path)?;
        let rows = lock
            .skills
            .iter()
            .map(|(name, e)| {
                let text = |key: &str| e.extra.get(key).and_then(|v| v.as_str()).map(String::from);
                let row = ProjectLockEntry {
                    source: e.source.clone(),
                    source_type: e.source_type.clone(),
                    source_url: Some(e.source_url.clone()).filter(|url| !url.is_empty()),
                    git_ref: text("ref"),
                    skill_path: e.skill_path.clone(),
                    computed_hash: Some(e.skill_folder_hash.clone()),
                    via: text("via"),
                };
                (name.clone(), row)
            })
            .collect();
        global_lock = Some(lock);
        rows
    };
    // A skill copied from a folder on this machine (`sourceType: "local"`,
    // or a dotagents `path:` source) has no upstream, so it is not a pack.
    for (name, row) in skills_sh {
        if row.source_type == "local" {
            continue;
        }
        let (kind, source) = match (&row.via, row.source_type.as_str()) {
            (Some(package), _) => (PackKind::Npm, package.clone()),
            (None, "node_modules") => (PackKind::Npm, row.source.clone()),
            (None, _) => (PackKind::SkillsSh, row.source.clone()),
        };
        let git_url = match (kind, row.source_type.as_str()) {
            (PackKind::SkillsSh, "github") => Some(
                row.source_url
                    .clone()
                    .unwrap_or_else(|| format!("https://github.com/{}.git", row.source)),
            ),
            (PackKind::SkillsSh, "gitlab" | "git") => row.source_url.clone(),
            _ => None,
        };
        entries.push(Entry {
            key: PackKey {
                kind,
                source,
                ref_pin: row.git_ref,
            },
            git_url,
            scope: scope.clone(),
            name,
            plugin_name: None,
            upstream_dir: row.skill_path.as_deref().map(skill_dir),
            recorded_hash: row.computed_hash,
            installed_commit: None,
            pin_moves: false,
            source_changed: false,
            unverified: false,
            path: None,
            agents: Vec::new(),
            update_command: None,
            edited: None,
            manual: None,
            forked: false,
        });
    }

    let dir = crate::dotagents_ledger::dotagents_dir(home, project);
    let manifest: DotagentsManifest =
        crate::dotagents_ledger::read_toml(fs, &dir.join("agents.toml"))?.unwrap_or_default();
    let lock: DotagentsLock =
        crate::dotagents_ledger::read_toml(fs, &dir.join("agents.lock"))?.unwrap_or_default();
    let declared_ref = |name: &str, source: &str| {
        let row = manifest
            .skills
            .iter()
            .find(|row| row.name == name)
            .or_else(|| {
                manifest
                    .skills
                    .iter()
                    .find(|row| row.name == "*" && row.source.as_deref() == Some(source))
            });
        row.and_then(|row| row.git_ref.clone())
    };
    for (name, row) in &lock.skills {
        if crate::dotagents_ledger::is_local_path_source(&row.source) {
            continue;
        }
        let mut entry = dotagents_entry(
            scope,
            name.clone(),
            &row.source,
            declared_ref(name, &row.source),
            Some(row),
        );
        let own_row = manifest.skills.iter().find(|own| own.name == *name);
        entry.source_changed = own_row
            .and_then(|declared| declared.source.as_deref())
            .is_some_and(|declared| declared != row.source);
        // dotagents resolves a short declaration again on install. A changed
        // default must not send a named update to a different repository.
        if entry.git_url.is_some() {
            let base = dotagents::split_ref(&row.source).0;
            if !base.contains(':') {
                let default = manifest
                    .default_repository_source
                    .as_deref()
                    .unwrap_or("github");
                entry.source_changed |= !entry.key.source.starts_with(&format!("{default}.com/"));
            }
        }
        entry.pin_moves = crate::dotagents_ledger::update_moves_pin(
            own_row.and_then(|own| own.git_ref.as_deref()),
            row.resolved_commit.as_deref(),
            entry.source_changed,
        );
        entries.push(entry);
    }
    let plugins_root = project
        .map_or_else(|| dir.clone(), |p| p.join(".agents"))
        .join("plugins");
    for row in &manifest.plugins {
        let Some(source) = row
            .source
            .as_deref()
            .filter(|s| !crate::dotagents_ledger::is_local_path_source(s))
        else {
            continue;
        };
        let locked = lock
            .plugins
            .get(&row.name)
            .filter(|locked| locked.source == source);
        let skills_dir = plugins_root.join(&row.name).join("skills");
        for skill in skill_folders(fs, &skills_dir) {
            let mut entry =
                dotagents_entry(scope, skill.clone(), source, row.git_ref.clone(), locked);
            entry.plugin_name = Some(row.name.clone());
            entry.upstream_dir = None;
            entry.path = Some(skills_dir.join(&skill));
            entry.agents.clone_from(&row.targets);
            entries.push(entry);
        }
    }
    let named = manifest
        .skills
        .into_iter()
        .flat_map(|row| {
            if row.name == "*" {
                row.exclude
            } else {
                vec![row.name]
            }
        })
        .collect();
    Ok((global_lock, named))
}

/// Names and aliases for offline link resolution, read from the same records
/// as the pack list without hashing folders or contacting upstream.
pub(crate) struct LinkRecords {
    pub names: BTreeSet<String>,
    entries: Vec<Entry>,
}

impl LinkRecords {
    pub fn renamed(
        &self,
        target: &str,
        caller: &str,
        caller_scope: &RootScope,
        scope: &RootScope,
        visible: impl Fn(&str, &RootScope) -> bool,
    ) -> bool {
        let Some(origin) = self
            .entries
            .iter()
            .find(|e| e.name == caller && &e.scope == caller_scope)
        else {
            return false;
        };
        self.entries.iter().any(|row| {
            (row.scope == RootScope::Global || &row.scope == scope)
                && row.name != target
                && row.key.kind == origin.key.kind
                && row.key.ref_pin == origin.key.ref_pin
                && row.key.identity() == origin.key.identity()
                && row
                    .upstream_dir
                    .as_deref()
                    .and_then(|dir| Path::new(dir).file_name())
                    .is_some_and(|name| name == target)
                && visible(&row.name, &row.scope)
        })
    }
}

pub(crate) fn link_records(rt: &Runtime, fs: &dyn ScopeFs) -> Result<LinkRecords, CoreError> {
    let mut rows = Vec::new();
    let mut names = BTreeSet::new();
    for (scope, root) in selected_scopes(rt, None)? {
        let (_, declared) = ledger_entries(rt, fs, &scope, root.as_deref(), &mut rows)?;
        names.extend(declared);
    }
    for row in &rows {
        names.insert(row.name.clone());
    }
    Ok(LinkRecords {
        names,
        entries: rows,
    })
}

fn dotagents_entry(
    scope: &RootScope,
    name: String,
    source: &str,
    ref_pin: Option<String>,
    locked: Option<&DotagentsLockRow>,
) -> Entry {
    let ref_pin = ref_pin
        .or_else(|| dotagents::split_ref(source).1.map(str::to_owned))
        .or_else(|| locked?.resolved_ref.clone());
    let resolved = locked.and_then(|row| row.resolved_url.as_ref());
    // A bare HTTPS site has no Git checkout. Match its exact record
    // without exposing a private site path or handing it to Git.
    let site = source.starts_with("https://")
        && !source.starts_with("https://github.com/")
        && !source.starts_with("https://gitlab.com/")
        && resolved.is_some_and(|url| source.trim_end_matches('/') == url)
        && locked.is_some_and(|row| row.resolved_path.is_none());
    let (source, git_url, unverified) = if site {
        (dotagents::redacted(source, true), None, false)
    } else if let Some(repo) = resolved.and_then(|url| dotagents::verified(source, url)) {
        (
            dotagents::selector(repo, ref_pin.as_deref()),
            resolved.cloned(),
            false,
        )
    } else {
        (dotagents::redacted(source, false), None, true)
    };
    Entry {
        key: PackKey {
            kind: PackKind::Dotagents,
            source,
            ref_pin,
        },
        git_url,
        scope: scope.clone(),
        name,
        plugin_name: None,
        upstream_dir: locked
            .and_then(|row| row.resolved_path.as_deref())
            .map(skill_dir),
        recorded_hash: None,
        installed_commit: locked.and_then(|row| row.resolved_commit.clone()),
        pin_moves: false,
        source_changed: false,
        unverified,
        path: None,
        agents: Vec::new(),
        update_command: None,
        edited: None,
        manual: None,
        forked: false,
    }
}

/// A detached fork has no installer lock row. Its recorded source joins it
/// to its original pack, while its saved base distinguishes local edits from updates.
fn local_forks(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    inventory: &Inventory,
    entries: &mut Vec<Entry>,
) -> Result<(), CoreError> {
    use crate::identity::LifecycleOwnerKind;
    use crate::ops_fork::{ForkRecord, OriginTool};
    let home = &rt.scope.home.lexical;
    let candidates = inventory.skills.iter().filter(|skill| {
        skill.deployments.iter().any(|d| {
            d.owner_kind == LifecycleOwnerKind::Fork
                && d.root.kind == RootKind::Universal
                && d.root.scope == RootScope::Global
        })
    });
    let mut candidates = candidates.peekable();
    if candidates.peek().is_none() {
        return Ok(());
    }
    let document = crate::ops_install::read_registry_document(fs, home)?;
    let base_root = crate::scope::desktop_fork_storage_root(
        home,
        rt.scope
            .data_root
            .as_deref()
            .unwrap_or(&rt.scope.history_root),
    );
    for skill in candidates {
        let name = &skill.name.0;
        let row = document
            .get("forks")
            .and_then(|rows| rows.get(name))
            .and_then(|row| serde_json::from_value::<ForkRecord>(row.clone()).ok());
        let live = home.join(".agents/skills").join(name);
        let note = crate::fork_note::read_note(fs, &live);
        let saved_commit = row.as_ref().map(|row| row.base_commit.clone());
        let Some(fork) = crate::fork_note::with_note(row, note) else {
            continue;
        };
        // A previous interrupted detach can leave its owner row. Protect it too.
        entries.retain(|entry| {
            entry.scope != RootScope::Global
                || &entry.name != name
                || entry.plugin_name.is_some()
                || !matches!(entry.key.kind, PackKind::Dotagents | PackKind::SkillsSh)
        });
        let kind = match fork.origin_tool {
            OriginTool::SkillsSh => PackKind::SkillsSh,
            OriginTool::Dotagents => PackKind::Dotagents,
        };
        let mut git_url = crate::ops_fork::scope_git(&fork.repo).ok();
        let ref_pin = crate::ops_fork::followed_ref(fork.declared_ref.as_deref());
        // Older dotagents forks saved the same short name for both fields,
        // even on GitLab. scope_git expands that name to GitHub.
        let source = if kind == PackKind::Dotagents {
            let verified = git_url
                .as_deref()
                .filter(|_| fork.repo.contains(':') || fork.origin_source.contains(':'))
                .and_then(|url| dotagents::verified(&fork.origin_source, url));
            if let Some(repo) = verified {
                dotagents::selector(repo, ref_pin)
            } else {
                git_url = None;
                format!(
                    "Unverified fork of {}",
                    dotagents::redacted(&fork.origin_source, false)
                )
            }
        } else {
            fork.origin_source
        };
        let recorded_hash = fs
            .canonicalize(&base_root.join(name).join("base"))
            .ok()
            .filter(|base| rt.scope.contains(base))
            // Another computer can have pulled since this one saved its copy.
            .filter(|_| saved_commit.as_ref() == Some(&fork.base_commit))
            .and_then(|base| skills_cli_folder_hash(fs, &base).ok());
        entries.push(Entry {
            key: PackKey {
                kind,
                source,
                ref_pin: ref_pin.map(str::to_owned),
            },
            unverified: kind == PackKind::Dotagents && git_url.is_none(),
            git_url,
            scope: RootScope::Global,
            name: name.clone(),
            plugin_name: None,
            upstream_dir: Some(skill_dir(&fork.path)),
            recorded_hash,
            installed_commit: Some(fork.base_commit),
            pin_moves: false,
            source_changed: false,
            path: None,
            agents: vec![],
            update_command: None,
            edited: None,
            manual: None,
            forked: true,
        });
    }
    Ok(())
}

/// Fills the folder and agents of a ledger entry from the scan.
fn locate(rt: &Runtime, inventory: &Inventory, entry: &mut Entry) {
    let Some(skill) = inventory.skills.iter().find(|s| s.name.0 == entry.name) else {
        return;
    };
    let deployments: Vec<_> = skill
        .deployments
        .iter()
        .filter(|d| d.root.scope == entry.scope && d.plugin.is_none())
        .collect();
    let agents: BTreeSet<_> = rt
        .ports
        .catalog
        .facts
        .iter()
        .filter(|facts| {
            deployments
                .iter()
                .any(|copy| crate::ops_skill_links::agent_loads_copy(copy, facts))
        })
        .map(|facts| facts.id.to_string())
        .collect();
    entry.agents = agents.into_iter().collect();
    let selected = deployments
        .iter()
        .find(|d| d.root.kind == RootKind::Universal)
        .or_else(|| deployments.iter().find(|d| !d.is_symlink));
    entry.path = selected.map(|d| d.resolved_path.clone().unwrap_or_else(|| d.path.clone()));
    entry.manual = selected
        .and_then(|d| d.frontmatter.as_ref())
        .map(|header| header.disable_model_invocation.unwrap_or(false));
}

fn plugin_entries(
    rt: &Runtime,
    inventory: &Inventory,
    scope: &RootScope,
    entries: &mut Vec<Entry>,
) {
    for skill in &inventory.skills {
        for deployment in skill.deployments.iter().filter(|d| &d.root.scope == scope) {
            let (Some(plugin), RootKind::PluginCache(agent)) =
                (&deployment.plugin, &deployment.root.kind)
            else {
                continue;
            };
            let source = format!("{}@{}", plugin.plugin, plugin.marketplace);
            let update_command = match agent.as_str() {
                "claude-code" => Some(format!("claude plugin update {source}")),
                "codex" => Some("codex plugin marketplace upgrade".to_string()),
                _ => None,
            };
            entries.push(Entry {
                key: PackKey {
                    kind: PackKind::Plugin,
                    source,
                    ref_pin: plugin.version.clone(),
                },
                git_url: None,
                scope: scope.clone(),
                name: skill.name.0.clone(),
                plugin_name: None,
                upstream_dir: None,
                recorded_hash: None,
                installed_commit: None,
                pin_moves: false,
                source_changed: false,
                unverified: false,
                path: Some(deployment.path.clone()),
                agents: (rt.ports.catalog.get(agent).into_iter())
                    .filter(|facts| crate::ops_skill_links::agent_loads_copy(deployment, facts))
                    .map(|facts| facts.id.to_string())
                    .collect(),
                update_command,
                edited: None,
                manual: None,
                forked: false,
            });
        }
    }
}

fn local_edits(
    fs: &dyn ScopeFs,
    global_lock: Option<&SkillLockFile>,
    entry: &Entry,
) -> Option<bool> {
    let hash = entry.recorded_hash.as_deref()?;
    let folder = entry.path.as_deref()?;
    match (hash.len(), global_lock) {
        (40, Some(lock)) => match lock_file::local_edits(fs, lock, &entry.name, folder) {
            LocalEdits::Edited => Some(true),
            LocalEdits::Unedited => Some(false),
            LocalEdits::Unknown => None,
        },
        (64, _) => crate::invocation_setting::is_source_apart_from_setting(fs, folder, hash)
            .ok()
            .map(|same| !same),
        _ => None,
    }
}

/// Report a change only when the installed files match their source. The
/// edit check alone also accepts a personal setting that Update preserves.
fn matches_recorded(rt: &Runtime, entry: &Entry, recorded: &str) -> bool {
    let Some(path) = &entry.path else {
        return false;
    };
    let fs = ScopedReads::new(rt.ports.fs.as_ref(), &rt.scope);
    let hash = match recorded.len() {
        40 => crate::tree_hash::tree_hash_ignoring_junk(&fs, path),
        64 => skills_cli_folder_hash(&fs, path),
        _ => return false,
    };
    hash.is_ok_and(|hash| hash == recorded)
}

/// dotagents records a commit, not a folder hash. A matching Git tree
/// (including file modes) saves a fetch when other parts of the repo change.
/// A mismatch could be a local edit, so compare the two source trees.
/// Return the old tree ID alongside the verdict when we have it. A
/// fallback comparison with local content cannot establish the old ID.
fn differs_from(
    rt: &Runtime,
    entry: &Entry,
    url: &str,
    latest: &str,
    now: &RemoteSkill,
    cancel: &dyn CancelToken,
) -> Option<(bool, Option<String>)> {
    let fs = ScopedReads::new(rt.ports.fs.as_ref(), &rt.scope);
    if let (Some(commit), Some(remote)) = (&entry.installed_commit, &rt.fork_remote) {
        let mut base = None;
        let changed = crate::skill_update_check::source_changed(commit, latest, || {
            if !entry.forked
                && !entry.pin_moves
                && entry.path.as_deref().is_some_and(|path| {
                    crate::tree_hash::tree_hash(&fs, path).is_ok_and(|hash| hash == now.tree_hash)
                })
            {
                return Ok(true);
            }
            remote
                .trees_at(url, &[&now.dir], commit, cancel)
                .map(|then| {
                    base = then.into_iter().next();
                    base.as_ref() == Some(&now.tree_hash)
                })
        });
        if let Ok(changed) = changed {
            return Some((changed, base));
        }
    }
    if entry.forked {
        return None;
    }
    let installed = skills_cli_folder_hash(&fs, entry.path.as_deref()?).ok()?;
    Some((installed != now.folder_hash, None))
}

fn pack(
    rt: &Runtime,
    (key, entries): (PackKey, Vec<Entry>),
    forks: &BTreeSet<&str>,
    install_command: Option<String>,
    records: &crate::pack_original::Records,
    sources: Option<Sources<'_>>,
    cancel: &dyn CancelToken,
) -> Pack {
    let updatable = matches!(key.kind, PackKind::SkillsSh | PackKind::Dotagents);
    // An update moves these skills' pin to the default branch's newest
    // commit, so that branch is what the pack is compared with.
    let pin_moves = !entries.is_empty() && entries.iter().all(|e| e.pin_moves);
    let git_url = entries.iter().find_map(|e| e.git_url.clone());
    let reported = crate::reported_sources::reported_upstream(&key.source, git_url.as_deref());
    let (remote, original_remote) = match sources {
        Some(Sources::All(remote)) => (Some(remote), Some(remote)),
        Some(Sources::Updates(remote, listed)) if updatable && (listed || !reported) => {
            (Some(remote), None)
        }
        Some(Sources::MovedPins(remote, asked))
            if pin_moves && asked.has(&entries) && (asked.listed || !reported) =>
        {
            (Some(remote), None)
        }
        Some(Sources::Updates(..) | Sources::MovedPins(..)) | None => (None, None),
    };
    let original_source = original_source(records, &entries);
    let pinned = !pin_moves
        && key
            .ref_pin
            .as_deref()
            .is_some_and(crate::ops_fork::is_full_commit);
    let followed = key.ref_pin.as_deref().filter(|_| !pin_moves);
    let upstream = match (remote, &git_url) {
        (None, _) => Err(RemoteState::NotChecked),
        (Some(_), None) => Err(RemoteState::NoGitSource),
        (Some(_), Some(_)) if pinned => Err(RemoteState::PinnedToCommit),
        (Some(remote), Some(url)) => {
            remote
                .fetch(url, followed, cancel)
                .map_err(|err| RemoteState::Failed {
                    reason: match err {
                        RemoteError::Failed(reason) => reason,
                        known => known.text(&key.source),
                    },
                })
        }
    };
    let mut matched = BTreeSet::new();
    let mut skills = Vec::new();
    let mut scopes = BTreeSet::new();
    let mut update_commands = BTreeSet::new();
    for entry in entries {
        scopes.insert(entry.scope.clone());
        update_commands.extend(entry.update_command.clone());
        let recorded = entry.recorded_hash.as_deref();
        let behind_pin = || {
            let installed = entry.installed_commit.as_deref().filter(|_| pinned)?;
            remote.map(|_| Some(installed) != key.ref_pin.as_deref())
        };
        let mut invocation_change = None;
        let from_upstream = upstream.as_ref().map_or_else(
            |_| behind_pin(),
            |up| {
                let found = up.skills.iter().position(|s| {
                    entry
                        .upstream_dir
                        .as_deref()
                        .map_or(s.name == entry.name, |dir| s.dir == dir)
                })?;
                matched.insert(found);
                let upstream = &up.skills[found];
                let changed_mode = !entry.forked
                    && !entry.source_changed
                    && matches!((entry.manual, upstream.manual), (Some(a), Some(b)) if a != b);
                let mut old_tree = None;
                let behind = match recorded.map(str::len) {
                    Some(40) => recorded != Some(upstream.tree_hash.as_str()),
                    Some(_) => recorded != Some(upstream.folder_hash.as_str()),
                    None => {
                        let (changed, base) = differs_from(
                            rt,
                            &entry,
                            git_url.as_deref()?,
                            &up.commit,
                            upstream,
                            cancel,
                        )?;
                        old_tree = base;
                        changed
                    }
                };
                if behind
                    && changed_mode
                    && recorded
                        .or(old_tree.as_deref())
                        .is_some_and(|base| matches_recorded(rt, &entry, base))
                {
                    invocation_change = Some(
                        if upstream.manual == Some(true) {
                            "SKILL.md changes from automatic to manual."
                        } else {
                            "SKILL.md changes from manual to automatic."
                        }
                        .to_owned(),
                    );
                }
                Some(behind)
            },
        );
        let behind = if entry.source_changed && remote.is_some() {
            Some(true)
        } else {
            from_upstream
        };
        skills.push(PackSkill {
            name: entry.name,
            scope: entry.scope,
            path: entry.path,
            agents: entry.agents,
            edited: entry.edited,
            forked: entry.forked,
            action_block: if entry.plugin_name.is_some() {
                Some("managed by its dotagents plugin")
            } else if entry.source_changed || entry.unverified {
                Some("cannot verify the installed dotagents repository against its declaration")
            } else {
                None
            },
            plugin_name: entry.plugin_name,
            behind,
            invocation_change,
        });
    }
    skills.sort_by(|a, b| (&a.scope, &a.name).cmp(&(&b.scope, &b.name)));
    let original = original_source.map(|source| {
        let (base, git_ref) = source
            .split_once('#')
            .map_or((source.as_str(), None), |(base, git_ref)| {
                (base, Some(git_ref))
            });
        let fetched = match (original_remote, crate::pack::git_url(base)) {
            (None, _) => Err(RemoteState::NotChecked),
            (Some(_), None) => Err(RemoteState::NoGitSource),
            (Some(remote), Some(url)) => {
                remote
                    .fetch(&url, git_ref, cancel)
                    .map_err(|err| RemoteState::Failed {
                        reason: match err {
                            RemoteError::Failed(reason) => reason,
                            known => known.text(&source),
                        },
                    })
            }
        };
        let installed: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
        let own = upstream.as_ref().map_err(Clone::clone);
        crate::pack_original::compare(source, own, fetched, &installed)
    });
    let (new_upstream, subagents_not_installed, remote) = match upstream {
        Ok(up) => {
            let mut names: Vec<String> = up
                .skills
                .iter()
                .enumerate()
                .filter(|(i, s)| {
                    !matched.contains(i)
                        && !forks.contains(s.name.as_str())
                        && !skills.iter().any(|k| k.name == s.name)
                })
                .map(|(_, s)| s.name.clone())
                .collect();
            names.sort();
            names.dedup();
            let subagents = if key.kind == PackKind::SkillsSh {
                up.subagents
            } else {
                Vec::new()
            };
            (names, subagents, RemoteState::Checked { commit: up.commit })
        }
        Err(state) => (Vec::new(), Vec::new(), state),
    };
    let edited_count = skills.iter().filter(|s| s.edited == Some(true)).count();
    let behind_count = skills.iter().filter(|s| s.behind == Some(true)).count();
    let summary = pack_summary(
        skills.len(),
        edited_count,
        behind_count,
        &new_upstream,
        &remote,
        original.as_ref(),
        &subagents_not_installed,
    );
    Pack {
        source: key.source,
        kind: key.kind,
        git_url,
        ref_pin: key.ref_pin,
        install_command,
        update_commands: update_commands.into_iter().collect(),
        scopes: scopes.into_iter().collect(),
        skills,
        new_upstream,
        subagents_not_installed,
        edited_count,
        behind_count,
        remote,
        original,
        summary,
    }
}

/// What to tell a person about the subagents a pack ships, which
/// `npx skills` leaves behind. `None` when it ships none.
pub(crate) fn subagents_note(subagents: &[String]) -> Option<String> {
    (!subagents.is_empty()).then(|| {
        format!(
            "ships {} that skills.sh skips. Look for agents/<name>.md in the pack. dotagents manages these through [[subagents]] in agents.toml",
            plural(subagents.len(), "subagent"),
        )
    })
}

/// The original most of a pack's skills moved away from, when any of them
/// has a current record.
fn original_source(records: &crate::pack_original::Records, entries: &[Entry]) -> Option<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in entries {
        if let Some(original) = records.original(&entry.scope, &entry.name, &entry.key.source) {
            *counts.entry(original).or_default() += 1;
        }
    }
    let most = counts.values().copied().max()?;
    counts
        .into_iter()
        .find(|(_, count)| *count == most)
        .map(|(original, _)| original.to_string())
}

pub(crate) fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

fn pack_summary(
    skills: usize,
    edited: usize,
    behind: usize,
    new_upstream: &[String],
    remote: &RemoteState,
    original: Option<&crate::pack_original::PackOriginal>,
    subagents: &[String],
) -> String {
    let mut parts = vec![plural(skills, "skill")];
    if edited > 0 {
        parts.push(format!("{edited} edited locally"));
    }
    parts.push(match remote {
        RemoteState::NotChecked => "upstream not checked".to_string(),
        RemoteState::NoGitSource => "no git source to check".to_string(),
        RemoteState::PinnedToCommit => "pinned to a commit".to_string(),
        RemoteState::Failed { reason } => format!("upstream check failed: {reason}"),
        RemoteState::Checked { .. } if behind == 0 && new_upstream.is_empty() => {
            "up to date".to_string()
        }
        RemoteState::Checked { .. } => format!("{behind} behind upstream"),
    });
    if !new_upstream.is_empty() {
        parts.push(format!("new upstream: {}", new_upstream.join(", ")));
    }
    if let Some(original) = original {
        parts.push(match &original.remote {
            RemoteState::Checked { .. } => format!(
                "moved from {}: {} differ, {} only there",
                original.source,
                original.differs.len(),
                original.not_in_source.len()
            ),
            RemoteState::Failed { reason } => {
                format!("moved from {}; not compared: {reason}", original.source)
            }
            _ => format!("moved from {}", original.source),
        });
    }
    if let Some(note) = subagents_note(subagents) {
        parts.push(note);
    }
    parts.join(", ")
}

fn report_summary(packs: &[Pack], remote: bool) -> String {
    let skills: usize = packs.iter().map(|p| p.skills.len()).sum();
    let edited: usize = packs.iter().map(|p| p.edited_count).sum();
    let behind: usize = packs.iter().map(|p| p.behind_count).sum();
    let new: usize = packs.iter().map(|p| p.new_upstream.len()).sum();
    let failed = packs
        .iter()
        .filter(|p| matches!(p.remote, RemoteState::Failed { .. }))
        .count();
    let mut parts = vec![plural(packs.len(), "pack"), plural(skills, "skill")];
    if edited > 0 {
        parts.push(format!("{edited} edited locally"));
    }
    if !remote {
        parts.push("upstream not checked (pass remote to check)".to_string());
        return parts.join(", ");
    }
    parts.push(format!("{behind} behind upstream"));
    parts.push(format!("{new} new upstream"));
    if failed > 0 {
        parts.push(format!("{} could not be checked", plural(failed, "pack")));
    }
    parts.join(", ")
}

/// `skills/foo/SKILL.md` or `skills/foo/` to `skills/foo`, and `.` to the
/// empty path that [`PackRemote`] gives the repo's root.
fn skill_dir(path: &str) -> String {
    let path = if path == "." { "" } else { path };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix("SKILL.md").unwrap_or(path);
    path.trim_end_matches('/').to_string()
}

fn skill_folders(fs: &dyn ScopeFs, dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs
        .read_dir(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| {
            e.kind == FileKind::Dir
                && fs
                    .symlink_metadata(&dir.join(&e.name).join("SKILL.md"))
                    .is_ok()
        })
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

/// The skills CLI's `computedHash` of a skill folder: SHA-256 over each
/// file's `/`-separated path, a NUL, its byte length, a NUL, and its bytes,
/// in path order. CRLF reads as LF in text files. `.git`, `__pycache__`,
/// `__pypackages__`, and `metadata.json` are skipped; a link is followed
/// only when its target is inside the folder, and a folder already open on
/// the current path is skipped, so a link loop ends.
pub fn skills_cli_folder_hash(fs: &dyn ScopeFs, dir: &Path) -> Result<String, CoreError> {
    skills_cli_folder_hash_with_stand_ins(fs, dir, &crate::tree_hash::StandIns::new())
}

/// [`skills_cli_folder_hash`] of `dir` as it would be with `stand_ins`.
pub(crate) fn skills_cli_folder_hash_with_stand_ins(
    fs: &dyn ScopeFs,
    dir: &Path,
    stand_ins: &crate::tree_hash::StandIns,
) -> Result<String, CoreError> {
    let root = fs.canonicalize(dir).map_err(|e| CoreError::io(dir, e))?;
    let mut files = Vec::new();
    collect_files(fs, &root, &root, "", &mut files, &mut vec![root.clone()])?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut data = Vec::new();
    for (relative, path) in files {
        let mut bytes = match stand_ins.get(Path::new(&relative)) {
            Some(None) => continue,
            Some(Some(bytes)) => bytes.clone(),
            None => fs
                .read_capped(&path, SKILL_FILE_MAX_BYTES)
                .map_err(|e| CoreError::io(&path, e))?,
        };
        if !bytes.contains(&0) && bytes.windows(2).any(|w| w == b"\r\n") {
            let mut normalized = Vec::with_capacity(bytes.len());
            let mut iter = bytes.iter().peekable();
            while let Some(&byte) = iter.next() {
                if !(byte == b'\r' && iter.peek() == Some(&&b'\n')) {
                    normalized.push(byte);
                }
            }
            bytes = normalized;
        }
        data.extend_from_slice(relative.as_bytes());
        data.push(0);
        data.extend_from_slice(bytes.len().to_string().as_bytes());
        data.push(0);
        data.extend_from_slice(&bytes);
    }
    Ok(crate::identity::sha256_hex(&data))
}

fn collect_files(
    fs: &dyn ScopeFs,
    root: &Path,
    dir: &Path,
    prefix: &str,
    files: &mut Vec<(String, PathBuf)>,
    ancestors: &mut Vec<PathBuf>,
) -> Result<(), CoreError> {
    for entry in fs.read_dir(dir).map_err(|e| CoreError::io(dir, e))? {
        let path = dir.join(&entry.name);
        let relative = format!("{prefix}{}", entry.name);
        let kind = if entry.kind == FileKind::Symlink {
            match fs.canonicalize(&path) {
                Ok(target) if target.starts_with(root) => fs
                    .symlink_metadata(&target)
                    .map_or(FileKind::Other, |f| f.kind),
                _ => continue,
            }
        } else {
            entry.kind
        };
        match kind {
            FileKind::Dir
                if !matches!(
                    entry.name.as_str(),
                    ".git" | "__pycache__" | "__pypackages__"
                ) =>
            {
                let real = fs
                    .canonicalize(&path)
                    .map_err(|e| CoreError::io(&path, e))?;
                if !ancestors.contains(&real) {
                    ancestors.push(real);
                    collect_files(fs, root, &path, &format!("{relative}/"), files, ancestors)?;
                    ancestors.pop();
                }
            }
            FileKind::File if entry.name != "metadata.json" => files.push((relative, path)),
            _ => {}
        }
    }
    Ok(())
}
