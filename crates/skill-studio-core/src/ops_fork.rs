//! Local skill forks and their recorded upstream Git trees.
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::{InstallFile, Inventory, ScanRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventStatus};
use crate::fsops::StageFile;
use crate::identity::{
    BackingRelationship, DeploymentId, EventId, LifecycleOwnerKind, RootKind, RootScope, SkillName,
};
use crate::ops::Operation;
use crate::ops_install::dotagents::{self, Selection, StagedAdd};
use crate::ports::CancelToken;
use crate::ports::{
    ExclusiveGuard, FileKind, HistoryAccess, HistoryStore, MutationSession, OpContext, ProcessSpec,
    Runtime, ScopeFs,
};
use crate::pulled_dotfiles::dotfiles_steps;
use crate::{dotagents_ledger, fork_note, lock_file, ops, ops_install, ops_remove};

fn path_is_empty(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

/// Which CLI a forked skill was originally managed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum OriginTool {
    /// An entry in the dotagents manifest.
    Dotagents,
    /// A skills.sh lock entry.
    SkillsSh,
}

/// One forked skill's provenance, enough to reinstall it from its origin
/// (`unfork_skill`) or to fetch its upstream at a specific commit
/// (`pull_fork_upstream`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ForkRecord {
    /// Global Universal deployment detached by this fork. Empty only for a
    /// legacy record, which callers must resolve by its exact local path.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub deployment_id: String,
    #[serde(default, skip_serializing_if = "path_is_empty")]
    /// The global shared folder that contains local edits.
    #[schemars(extend("x-untrusted" = true))]
    pub skill_dir: PathBuf,
    /// RFC 3339 creation time.
    pub forked_at: String,
    /// The tool that will reinstall this skill.
    pub origin_tool: OriginTool,
    /// The exact source string the owning CLI would reinstall from -
    /// `agents.lock`'s `source` for dotagents, the lock file's `source` for
    /// skills.sh.
    #[schemars(extend("x-untrusted" = true))]
    pub origin_source: String,
    /// Git source, or a GitHub slug for desktop-created records.
    #[schemars(extend("x-untrusted" = true))]
    pub repo: String,
    /// Skill folder relative to the Git repository root.
    #[schemars(extend("x-untrusted" = true))]
    pub path: String,
    /// The `ref` dotagents had declared for this skill, if any. `None` for
    /// skills.sh forks and unpinned dotagents forks.
    #[schemars(extend("x-untrusted" = true))]
    pub declared_ref: Option<String>,
    /// The commit the local copy was last synced from - the "base"
    /// `pull_fork_upstream` diffs against to tell an edited file from an
    /// untouched one, merging line by line where both sides
    /// changed.
    pub base_commit: String,
    /// When Pull last moved `base_commit`. An update check made before then
    /// compared an older version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulled_at: Option<String>,
    /// True for a skill that no installer manages and that follows this repo.
    /// `origin_tool` then only says which kind of pack lists it, and Un-fork
    /// stops following instead of reinstalling.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked: bool,
}

/// The installed version of a Git folder. Dotagents records the commit directly.
/// The skills CLI records the installed folder's hash and last-update time.
#[derive(Clone, Copy)]
pub enum ForkRevision<'a> {
    /// A full Git object id already recorded for this install.
    Commit(&'a str),
    /// A skills.sh install. The candidate Git tree must match the recorded hash.
    Installed {
        /// Branch or tag, when the installation was pinned.
        reference: Option<&'a str>,
        /// Time the owner last wrote the installation.
        updated_at: &'a str,
        /// The Git tree id or the skills CLI's content hash.
        folder_hash: &'a str,
    },
    /// The current tip of a branch, tag or the default branch.
    Latest {
        /// Branch, tag or the default branch when absent.
        reference: Option<&'a str>,
        /// A current fork needs no file contents.
        since: &'a str,
        /// The folder's Git tree ID at `since`. The same tree at a newer
        /// commit needs no file contents either. Empty reads them.
        since_tree: &'a str,
    },
}

/// A plain skill tree at an exact upstream commit, including binary files and executable modes.
pub struct ForkTree {
    /// Git object ID for the skill directory.
    pub tree_id: String,
    /// The resolved Git commit.
    pub commit: String,
    /// Files relative to the skill folder.
    pub files: Vec<InstallFile>,
}

/// Reads an exact Git tree using the user's existing Git credentials.
pub trait ForkRemote: Send + Sync {
    /// Read the tree ID of a skill directory without checking out file contents.
    fn tree_at(
        &self,
        url: &str,
        path: &str,
        revision: &str,
        cancel: &dyn CancelToken,
    ) -> Result<String, CoreError>;
    /// [`tree_at`](Self::tree_at) for several folders of one commit, in order.
    /// A folder the commit does not have gives an empty ID.
    fn trees_at(
        &self,
        url: &str,
        paths: &[&str],
        revision: &str,
        cancel: &dyn CancelToken,
    ) -> Result<Vec<String>, CoreError> {
        paths
            .iter()
            .map(|path| self.tree_at(url, path, revision, cancel))
            .collect()
    }
    /// Read the committed contents of one upstream skill directory.
    fn fetch_dir(
        &self,
        url: &str,
        path: &str,
        revision: ForkRevision<'_>,
        cancel: &dyn CancelToken,
    ) -> Result<ForkTree, CoreError>;
}

/// Detach a skill in the global Universal folder. Desktop can bind its selection to a deployment.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForkRequest {
    /// Name of the installed skill.
    pub skill: SkillName,
    /// Exact deployment to act on.
    #[serde(default)]
    pub deployment_id: Option<DeploymentId>,
}

/// Make one global skill a fork.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForkFromRequest {
    /// The skill to fork.
    #[serde(flatten)]
    pub fork: ForkRequest,
    /// Only for a skill that no installer manages: the repo it takes updates
    /// from, as `owner/repo/folder` or a GitHub folder link. The folder can be
    /// left out when the skill has the same name there. `#branch` follows that
    /// branch; `#commit` says which version the skill was copied from.
    #[serde(default)]
    pub from: Option<String>,
}

/// Pull a fork's upstream into the local copy.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PullUpstreamRequest {
    /// The fork to pull into.
    #[serde(flatten)]
    pub fork: ForkRequest,
    /// Where edits overlap, keep the local side.
    #[serde(default)]
    pub keep_mine: bool,
}

/// The saved merge base and the Activity event that can undo the fork.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForkOutcome {
    /// Event holding the original files and owner operation for Undo.
    pub event_id: EventId,
    /// Origin and current location, also used by the desktop.
    pub fork: ForkRecord,
}

/// The branch or tag that a fork takes updates from. A full commit ID says
/// which version was installed, and it never moves, so a fork cut from one
/// follows the default branch (`None`).
pub(crate) fn followed_ref(declared: Option<&str>) -> Option<&str> {
    declared.filter(|reference| !is_full_commit(reference))
}

pub(crate) fn is_full_commit(reference: &str) -> bool {
    reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

fn unsupported(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::Unsupported, message)
}

pub(crate) fn scope_git(source: &str) -> Result<String, CoreError> {
    crate::pack::git_url(
        source
            .strip_prefix("git:")
            .filter(|s| !s.starts_with("//"))
            .unwrap_or(source),
    )
    .ok_or_else(|| unsupported(format!("Could not resolve the Git source {source}")))
}

/// Only skills.sh and explicit links use GitHub shorthand unconditionally.
/// A detached dotagents fork has no lock to recover an old short name from.
pub(crate) fn fork_url(
    tool: Option<OriginTool>,
    source: &str,
    repo: &str,
) -> Result<String, CoreError> {
    match tool {
        Some(OriginTool::SkillsSh) => scope_git(repo),
        Some(OriginTool::Dotagents) => {
            use crate::pack::dotagents::{site, split_ref, verified};
            if fork_note::private_address(source) || fork_note::private_address(repo) {
                return Err(unsupported(
                    "Fork needs a repository address without private URL details.",
                ));
            }
            // Older releases also saved a GitHub slug for explicit git: URLs.
            // Accept it only if the declaration itself confirms the host.
            if site(source) || !(repo.contains(':') || split_ref(source).0.contains(':')) {
                return Err(unsupported(dotagents_ledger::UNVERIFIED));
            }
            let url = scope_git(repo)?;
            verified(source, &url).ok_or_else(|| unsupported(dotagents_ledger::UNVERIFIED))?;
            Ok(url)
        }
        None => Err(unsupported(dotagents_ledger::UNVERIFIED)),
    }
}

impl ForkRecord {
    pub(crate) fn git_url(&self) -> Result<String, CoreError> {
        fork_url(Some(self.origin_tool), &self.origin_source, &self.repo)
    }
}

/// The repo, folder and ref that `from` names, as in [`ForkFromRequest::from`].
fn upstream_source(from: &str) -> Option<(String, Option<String>, Option<String>)> {
    let (source, mut reference) = match from.trim().split_once('#') {
        Some((source, reference)) => (source, Some(reference.to_owned())),
        None => (from.trim(), None),
    };
    let link = source.strip_prefix("https://github.com/");
    let source = link.unwrap_or(source).trim_end_matches('/');
    if source.contains("://") || source.starts_with("git@") {
        return Some((source.to_owned(), None, reference));
    }
    let mut parts = source.splitn(3, '/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    let mut folder = parts.next();
    let page = folder.filter(|_| link.is_some()).and_then(|rest| {
        let page = rest.strip_prefix("tree/");
        page.or_else(|| rest.strip_prefix("blob/"))
    });
    if let Some(page) = page {
        let (branch, rest) = page.split_once('/').unwrap_or((page, ""));
        reference.get_or_insert(branch.to_owned());
        folder = Some(rest);
    }
    let folder = folder
        .map(|folder| folder.strip_suffix("SKILL.md").unwrap_or(folder))
        .map(|folder| folder.trim_end_matches('/').to_owned())
        .filter(|folder| !folder.is_empty());
    let repo = format!("{owner}/{}", repo.strip_suffix(".git").unwrap_or(repo));
    Some((repo, folder, reference))
}

/// Follows a repo that the skill was not installed from. The saved base is that
/// repo's text, so the next Pull brings only what changes there from now on.
fn linked_origin_and_tree(
    rt: &Runtime,
    ctx: &OpContext,
    name: &str,
    deployment: &crate::dto::DeploymentDto,
    remote: &dyn ForkRemote,
    from: &str,
) -> Result<(ForkRecord, ForkTree), CoreError> {
    let invalid = |message: String| CoreError::new(ErrorCode::InvalidRequest, message);
    match deployment.owner_kind {
        LifecycleOwnerKind::Manual | LifecycleOwnerKind::InRepo => {}
        LifecycleOwnerKind::Fork => {
            return Err(invalid(format!(
                "{name} is already a fork. Un-fork it before it can follow another repo"
            )))
        }
        _ => {
            return Err(invalid(format!(
                "An installer manages {name}. Fork it without a repo to follow the one it came from"
            )))
        }
    }
    let (repo, folder, reference) = upstream_source(from)
        .ok_or_else(|| invalid(format!("Name the repo as owner/repo/folder, not {from}")))?;
    let url = scope_git(&repo)?;
    let path = if let Some(folder) = folder {
        folder
    } else {
        let remote = rt
            .pack_remote
            .as_deref()
            .ok_or_else(|| unsupported("Git is unavailable on this host"))?;
        // Packs are listed by branch or tag, so a commit finds its folder by today's list.
        let branch = reference.as_deref().filter(|r| !is_full_commit(r));
        let pack = remote
            .fetch(&url, branch, ctx.cancel.as_ref())
            .map_err(|e| unsupported(e.text(&repo)))?;
        let same_name: Vec<_> = pack.skills.iter().filter(|s| s.name == name).collect();
        match (same_name.as_slice(), pack.skills.as_slice()) {
            // An empty path reads as "no source recorded"; "." is the repo's root.
            (&[skill], _) | ([], [skill]) if skill.dir.is_empty() => ".".into(),
            (&[skill], _) | ([], [skill]) => skill.dir.clone(),
            _ => {
                let folders: Vec<_> = pack.skills.iter().map(|s| s.dir.as_str()).collect();
                return Err(invalid(format!(
                    "Name the folder to follow, as {repo}/folder. {repo} has these skills: {}",
                    folders.join(", ")
                )));
            }
        }
    };
    let revision = match reference.as_deref() {
        Some(commit) if is_full_commit(commit) => ForkRevision::Commit(commit),
        reference => ForkRevision::Latest {
            reference,
            since: "",
            since_tree: "",
        },
    };
    let tree = remote.fetch_dir(&url, &path, revision, ctx.cancel.as_ref())?;
    Ok((
        ForkRecord {
            deployment_id: deployment.id.as_str().into(),
            skill_dir: deployment.path.clone(),
            forked_at: rt.ports.clock.now().to_rfc3339(),
            origin_tool: OriginTool::SkillsSh,
            origin_source: repo.clone(),
            repo,
            path,
            declared_ref: reference,
            base_commit: tree.commit.clone(),
            pulled_at: None,
            linked: true,
        },
        tree,
    ))
}

fn origin_and_tree(
    rt: &Runtime,
    ctx: &OpContext,
    name: &str,
    deployment: &crate::dto::DeploymentDto,
    remote: &dyn ForkRemote,
) -> Result<(ForkRecord, ForkTree), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let home = &rt.scope.home.lexical;
    let (origin_tool, origin_source, repo, path, declared_ref, tree) = match deployment.owner_kind {
        LifecycleOwnerKind::Dotagents | LifecycleOwnerKind::WildcardDotagents => {
            let locked = dotagents_ledger::read_dotagents_ledger(fs, &home.join(".agents"))?
                .into_iter()
                .find(|s| s.name == name && s.can_detach)
                .ok_or_else(|| {
                    unsupported(format!(
                        "dotagents cannot detach {name} from its current declarations"
                    ))
                })?;
            let commit = locked.installed_commit.as_deref().ok_or_else(|| {
                unsupported("The dotagents lock is missing the installed Git commit")
            })?;
            let url = locked.git_url().ok_or_else(|| unsupported(dotagents_ledger::UNVERIFIED))?;
            if locked.declared_source.as_ref().is_some_and(|s| *s != locked.source) {
                return Err(unsupported("The dotagents declaration changed since installation. Check its source before forking."));
            }
            let repo = fork_url(Some(OriginTool::Dotagents), &locked.source, url)?;
            crate::reported_sources::refuse_reported(Some(&locked.source), false)?;
            crate::reported_sources::refuse_reported(Some(&repo), false)?;
            let tree = remote.fetch_dir(
                &repo,
                &locked.path,
                ForkRevision::Commit(commit),
                ctx.cancel.as_ref(),
            )?;
            (
                OriginTool::Dotagents,
                locked.source,
                repo,
                locked.path,
                locked.declared_ref,
                tree,
            )
        }
        LifecycleOwnerKind::SkillsSh => {
            let mut lock =
                lock_file::read_lock_file(fs, &lock_file::global_lock_file_path(&rt.scope))?;
            let entry = lock.skills.remove(name).ok_or_else(|| {
                unsupported("The skill no longer has an entry in the skills.sh lock")
            })?;
            if !matches!(entry.source_type.as_str(), "git" | "github" | "gitlab") {
                return Err(unsupported("Fork needs a skill installed from Git"));
            }
            let path = Path::new(entry.skill_path.as_deref().unwrap_or(""));
            let path = if path.file_name().is_some_and(|file| file == "SKILL.md") {
                path.parent().unwrap_or(Path::new(""))
            } else {
                path
            };
            let reference = entry
                .extra
                .get("ref")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let repo = if entry.source_type == "github" {
                entry.github_repo().ok_or_else(|| unsupported(dotagents_ledger::UNVERIFIED))?;
                entry.source
            } else {
                entry.source_url
            };
            let tree = remote.fetch_dir(
                &scope_git(&repo)?,
                &path.to_string_lossy(),
                ForkRevision::Installed {
                    reference: reference.as_deref(),
                    updated_at: &entry.updated_at,
                    folder_hash: &entry.skill_folder_hash,
                },
                ctx.cancel.as_ref(),
            )?;
            (
                OriginTool::SkillsSh,
                repo.clone(),
                repo,
                path.to_string_lossy().into_owned(),
                reference,
                tree,
            )
        }
        _ => {
            return Err(unsupported(
                "Only a skill installed through dotagents or skills.sh can be forked.",
            )
            .with_command_hint(
                &" For any other skill, name the repo to follow: `fork <skill> --from owner/repo/folder`",
            ))
        }
    };
    Ok((
        ForkRecord {
            deployment_id: deployment.id.as_str().into(),
            skill_dir: deployment.path.clone(),
            forked_at: rt.ports.clock.now().to_rfc3339(),
            origin_tool,
            origin_source,
            repo,
            path,
            declared_ref,
            base_commit: tree.commit.clone(),
            pulled_at: None,
            linked: false,
        },
        tree,
    ))
}

/// Save the upstream base, then ask the install tool to detach only this skill. A durable
/// backup protects local edits while the tool removes and recreates agent-facing files.
pub fn fork(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ForkFromRequest,
    remote: &dyn ForkRemote,
) -> Result<ForkOutcome, CoreError> {
    rt.run(Operation::Fork, ctx, || {
        let skill = std::slice::from_ref(&req.fork.skill);
        let mut session = MutationSession::begin_for(rt, ctx, skill)?;
        let outcome = fork_selected(
            rt,
            ctx,
            req,
            remote,
            &session.guard,
            session.store.as_mut(),
            &session.fresh,
        )?;
        session.finish(rt, ctx);
        Ok(outcome)
    })
}

/// A repair already holds the home lease and has a pending journal event.
/// Reuse that lease without recovering the repair while it is in progress.
pub fn fork_under_lease(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ForkRequest,
    remote: &dyn ForkRemote,
    guard: &ExclusiveGuard,
) -> Result<ForkOutcome, CoreError> {
    rt.run(Operation::Fork, ctx, || {
        if !guard
            .keys()
            .iter()
            .any(|key| key.canonical_root == rt.scope.home.canonical)
        {
            return Err(CoreError::new(
                ErrorCode::InvalidScope,
                "Fork needs the write lease for this home",
            ));
        }
        let fresh = ops::scan_inner(
            rt,
            ctx,
            &ScanRequest {
                skills: vec![req.skill.clone()],
                ..Default::default()
            },
        )?;
        let mut store = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadWrite)?
            .ok_or_else(|| unsupported("Fork needs a writable Activity history"))?;
        let req = ForkFromRequest {
            fork: req.clone(),
            from: None,
        };
        fork_selected(rt, ctx, &req, remote, guard, store.as_mut(), &fresh)
    })
}

fn fork_selected(
    rt: &Runtime,
    ctx: &OpContext,
    ForkFromRequest { fork: req, from }: &ForkFromRequest,
    remote: &dyn ForkRemote,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    inventory: &Inventory,
) -> Result<ForkOutcome, CoreError> {
    let skill = inventory
        .skills
        .iter()
        .find(|s| s.name == req.skill)
        .ok_or_else(|| crate::missing_skill::missing_skill(rt, ctx, &req.skill.0))?;
    let deployment = skill
        .deployments
        .iter()
        .find(|d| {
            d.root.scope == RootScope::Global
                && d.root.kind == RootKind::Universal
                && d.backing == BackingRelationship::Canonical
        })
        .ok_or_else(|| unsupported("Fork needs a global Universal folder copy"))?
        .clone();
    if req
        .deployment_id
        .as_ref()
        .is_some_and(|id| id != &deployment.id)
    {
        return Err(CoreError::new(
            ErrorCode::OwnershipChanged,
            "The selected copy changed",
        ));
    }
    let home = &rt.scope.home.lexical;
    let fs = rt.ports.fs.as_ref();
    let name = &req.skill.0;
    let live = &deployment.path;
    crate::ports::confine_write_through(&rt.scope, fs, live)?;
    let owner = if deployment.owner_kind == LifecycleOwnerKind::WildcardDotagents {
        LifecycleOwnerKind::Dotagents
    } else {
        deployment.owner_kind
    };
    // Without an installer, nothing touches the agents' links.
    let links = match from {
        Some(_) => Vec::new(),
        None => fork_links(rt, skill, live, owner)?,
    };
    if let Some(path) = ops_remove::find_nested_symlink(fs, live) {
        return Err(unsupported("Fork cannot preserve a link inside the skill folder").at(path));
    }
    let pre_fetch = crate::events::fingerprint_path(fs, live)?;
    let (record, tree) = match from {
        Some(from) => linked_origin_and_tree(rt, ctx, name, &deployment, remote, from)?,
        None => origin_and_tree(rt, ctx, name, &deployment, remote)?,
    };
    let base = crate::scope::desktop_fork_storage_root(
        home,
        rt.scope
            .data_root
            .as_deref()
            .unwrap_or(&rt.scope.history_root),
    )
    .join(name)
    .join("base");
    ops_install::confine_planned(rt, fs, &base)?;
    let id = rt.ports.ids.next_event_id();
    let backups = store.backup_paths(guard, &id, &[live.clone(), base.clone()])?;
    let saved = backups
        .entries
        .iter()
        .find(|e| &e.original == live)
        .ok_or_else(|| unsupported("Could not back up the live skill"))?;
    if saved.fingerprint.is_none() || saved.fingerprint != pre_fetch {
        return Err(CoreError::new(
            ErrorCode::DriftConflict,
            "The skill changed while fetching upstream. Retry Fork.",
        ));
    }
    let live_files = store.read_backup_files(&backups.backup_dir, &saved.relative)?;
    let live_modes = ops::backup_modes(&*store, &backups.backup_dir, &saved.relative)?;
    let mut document = ops_install::read_registry_document(fs, home)?;
    let forks = document
        .entry("forks")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| unsupported("Invalid forks section in skill-studio.json"))?;
    if forks.contains_key(name) {
        return Err(unsupported("The skill is already forked"));
    }
    let value = serde_json::to_value(&record).map_err(|e| unsupported(e.to_string()))?;
    forks.insert(name.clone(), value.clone());
    let mut inverse = crate::events::restore_backup_inverse(
        live,
        saved.fingerprint.as_ref(),
        saved.fingerprint.as_ref(),
    );
    inverse["registry_undo"] = serde_json::json!([ops_install::guarded_registry_undo(
        home,
        "forks",
        name,
        None,
        Some(&value)
    )]);
    if !record.linked {
        inverse["fork_owner"] = serde_json::json!({"restore_managed":true,"record":record,"links":links,"base_tree":tree.tree_id});
    }
    store.record(
        guard,
        &id,
        &EventDraft {
            kind: EventKind::Fork,
            skill: req.skill.clone(),
            harness: None,
            scope: Some("global".into()),
            project_path: None,
            payload: serde_json::json!({"deployment_id": deployment.id, "base_commit": record.base_commit}),
            inverse: Some(inverse),
            backup_dir: Some(backups.backup_dir.clone()),
        },
    )?;
    let files = stage_files(tree.files);
    let result = (|| {
        ensure_fork_folder(rt, guard, &base)?;
        ops::restore_write_dir(rt, guard, &base, &files)?;
        if crate::events::fingerprint_path(fs, live)? != pre_fetch {
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                "The skill changed before it could be detached",
            ));
        }
        // The provenance must exist before a successful owner removal can be observed.
        // A failed detach keeps the recovery backup of the local files.
        ops_install::write_registry_document(guard, fs, home, document)?;
        let detached = record.set_owner(rt, ctx, name, false, &links);
        // An owner can delete the folder and then fail. Always put its local files back.
        if crate::events::fingerprint_path(fs, live)? != pre_fetch {
            ops::restore_write_dir_dated(rt, guard, live, &live_files, &live_modes)?;
        }
        restore_links(rt, guard, &links)?;
        if let Err(error) = detached {
            let mut current = ops_install::read_registry_document(fs, home)?;
            if let Some(forks) = current
                .get_mut("forks")
                .and_then(serde_json::Value::as_object_mut)
            {
                if forks.get(name) == Some(&value) {
                    forks.remove(name);
                }
            }
            ops_install::write_registry_document(guard, fs, home, current)?;
            store.patch_payload(
                guard,
                &id,
                serde_json::json!({crate::events::ROLLED_BACK_PAYLOAD_KEY:true}),
            )?;
            return Err(error);
        }
        if let Some(note) = fork_note::note_file(&record)? {
            let path = live.join(&note.relative);
            let scoped = crate::ports::confine(&rt.scope, fs, &path)?;
            fs.write_atomic(guard, &scoped, &note.bytes)
                .map_err(|e| CoreError::io(&path, e))?;
        }
        let live_post = crate::events::fingerprint_path(fs, live)?;
        let base_post = crate::events::fingerprint_path(fs, &base);
        store.patch_inverse(
            guard,
            &id,
            crate::events::with_secondary_post(
                crate::events::restore_backup_inverse(
                    live,
                    saved.fingerprint.as_ref(),
                    live_post.as_ref(),
                ),
                &[(base.clone(), base_post)],
            ),
        )?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = store.finish(guard, &id, EventStatus::Failed, None);
        let details = format!(
            "{} The original files are in backup {}.",
            e.text(),
            backups.backup_dir
        );
        return Err(e.with_detail(details));
    }
    store.finish(guard, &id, EventStatus::Done, None)?;
    Ok(ForkOutcome {
        event_id: id,
        fork: record,
    })
}

/// Record every agent link the installer can remove, including links outside scanner roots.
fn fork_links(
    rt: &Runtime,
    skill: &crate::dto::InstalledSkillDto,
    live: &Path,
    owner: LifecycleOwnerKind,
) -> Result<Vec<(PathBuf, PathBuf)>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let name = &skill.name.0;
    if skill.deployments.iter().any(|d| {
        // The installer never touches a plugin's own folder.
        d.root.scope == RootScope::Global
            && d.path != live
            && d.plugin.is_none()
            && d.backing == BackingRelationship::Independent
    }) {
        return Err(unsupported("Fork cannot preserve independent agent copies"));
    }
    let mut links: Vec<_> = ops::find_all_links(skill, live, fs)
        .into_iter()
        .map(|d| {
            fs.read_link(&d.path)
                .map(|target| (d.path.clone(), target))
                .map_err(|e| CoreError::io(&d.path, e))
        })
        .collect::<Result<_, _>>()?;
    if owner == LifecycleOwnerKind::SkillsSh {
        let known: Vec<_> = links.iter().map(|(path, _)| path.clone()).collect();
        let extra = ops_remove::cli_agent_folder_backups(
            &rt.scope,
            fs,
            &RootScope::Global,
            name,
            live,
            &known,
        )?;
        if !extra.folders.is_empty() {
            return Err(unsupported("Fork cannot preserve independent agent copies"));
        }
        links.extend(extra.links);
    }
    Ok(links)
}

fn link_missing(rt: &Runtime, path: &Path, target: &Path) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    match fs.symlink_metadata(path) {
        Ok(facts)
            if facts.kind == FileKind::Symlink
                && fs.read_link(path).ok().as_deref() == Some(target) =>
        {
            Ok(false)
        }
        Ok(_) => Err(CoreError::new(
            ErrorCode::DriftConflict,
            "The agent link changed while switching skill ownership",
        )
        .at(path)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(CoreError::io(path, error)),
    }
}

fn restore_links(
    rt: &Runtime,
    guard: &crate::ports::ExclusiveGuard,
    links: &[(PathBuf, PathBuf)],
) -> Result<(), CoreError> {
    for (path, target) in links {
        if link_missing(rt, path, target)? {
            ops::recreate_link(rt, guard, path, target)?;
        }
    }
    Ok(())
}

impl ops::Outcome for ForkOutcome {
    fn event_id(&self) -> Option<EventId> {
        Some(self.event_id.clone())
    }
}

impl OriginTool {
    fn lifecycle_owner(self) -> LifecycleOwnerKind {
        match self {
            Self::SkillsSh => LifecycleOwnerKind::SkillsSh,
            Self::Dotagents => LifecycleOwnerKind::Dotagents,
        }
    }
}

impl ForkRecord {
    fn needs_owner_change(
        &self,
        rt: &Runtime,
        name: &str,
        managed: bool,
        links: &[(PathBuf, PathBuf)],
    ) -> Result<bool, CoreError> {
        let home = &rt.scope.home.lexical;
        let fs = rt.ports.fs.as_ref();
        let expected_path = home.join(".agents/skills").join(name);
        if name.starts_with('-')
            || name.is_empty()
            || Path::new(name).file_name().and_then(|s| s.to_str()) != Some(name)
            || self.skill_dir != expected_path
        {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "Invalid local fork target",
            ));
        }
        let dotagents = dotagents_ledger::read_dotagents_ledger(fs, &home.join(".agents"))?
            .into_iter()
            .find(|e| e.name == name);
        let lock = lock_file::read_lock_file(fs, &lock_file::global_lock_file_path(&rt.scope))?;
        let skills_row = lock.skills.get(name);
        let selected = match (self.origin_tool, &dotagents) {
            (OriginTool::Dotagents, Some(e)) => {
                // Older forks can spell the same GitHub address with a .git suffix.
                let url = self.git_url()?;
                let repository = crate::pack::dotagents::verified(&self.origin_source, &url);
                e.source == self.origin_source
                    && e.can_detach
                    && repository.is_some()
                    && e.repository == repository
            }
            (OriginTool::Dotagents, None) => false,
            (OriginTool::SkillsSh, _) => skills_row.is_some_and(|e| {
                e.source == self.origin_source || e.source_url == self.origin_source
            }),
        };
        if managed && selected {
            return Ok(false);
        }
        if !managed && dotagents.is_none() && skills_row.is_none() {
            return match self.origin_tool {
                OriginTool::Dotagents => dotagents_ledger::verify_detached(
                    fs,
                    &home.join(".agents"),
                    name,
                    &self.origin_source,
                    &self.path,
                ),
                OriginTool::SkillsSh => Ok(()),
            }
            .map(|()| false);
        }
        if managed && (dotagents.is_some() || skills_row.is_some()) || !managed && !selected {
            return Err(CoreError::new(
                ErrorCode::OwnershipChanged,
                "The skill's install source changed. Check its owner before continuing.",
            ));
        }
        if !managed && self.origin_tool == OriginTool::SkillsSh {
            let found = ops_remove::cli_agent_folder_backups(
                &rt.scope,
                fs,
                &RootScope::Global,
                name,
                &expected_path,
                &[],
            )?;
            let live = fs.canonicalize(&expected_path).ok();
            if let Some(path) = found.folders.first() {
                return Err(unsupported(
                    "Move the independent agent copy before detaching this skill",
                )
                .at(path));
            }
            for (path, target) in found.links {
                if live
                    .as_ref()
                    .is_some_and(|root| fs.canonicalize(&path).as_ref().ok() == Some(root))
                    || links.iter().any(|(saved_path, saved_target)| {
                        saved_path == &path && saved_target == &target
                    })
                {
                    continue;
                }
                return Err(CoreError::new(
                    ErrorCode::DriftConflict,
                    "An agent link changed. Move it aside before detaching this skill.",
                )
                .at(path));
            }
        }
        Ok(true)
    }

    fn stage_owner(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        guard: &ExclusiveGuard,
        skill: &SkillName,
        links: &[(PathBuf, PathBuf)],
    ) -> Result<Option<StagedAdd>, CoreError> {
        if self.linked
            || self.origin_tool != OriginTool::Dotagents
            || !self.needs_owner_change(rt, &skill.0, true, links)?
        {
            return Ok(None);
        }
        let source = &self.origin_source;
        if source.starts_with('-')
            || source.is_empty()
            || dotagents_ledger::is_local_path_source(source)
        {
            return Err(unsupported("The fork has no valid repository source"));
        }
        crate::install_tools::require_node(rt)?;
        let initial = crate::dotagents_saved_entries::AddPlan::read(
            rt,
            &rt.scope.home.lexical.join(".agents"),
            false,
            &skill.0,
        )?;
        let repository =
            dotagents_ledger::check_installer(source, &self.git_url()?, &initial.config)?;
        let stage = dotagents::stage(
            rt,
            ctx,
            guard,
            Selection {
                scope: &RootScope::Global,
                skill,
                source,
                destination: &self.skill_dir,
                reference: self.declared_ref.as_deref(),
                repository: Some(&repository),
            },
            &initial,
        )?;
        if !self.needs_owner_change(rt, &skill.0, true, links)? {
            return Err(unsupported(
                "The skill already changed owners during reinstall.",
            ));
        }
        for (path, target) in links {
            link_missing(rt, path, target)?;
        }
        Ok(Some(stage))
    }

    fn set_owner(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        name: &str,
        managed: bool,
        links: &[(PathBuf, PathBuf)],
    ) -> Result<(), CoreError> {
        let home = &rt.scope.home.lexical;
        let fs = rt.ports.fs.as_ref();
        if self.linked || !self.needs_owner_change(rt, name, managed, links)? {
            return Ok(());
        }
        let owner_kind = self.origin_tool.lifecycle_owner();
        let mut args = if managed {
            if self.origin_source.starts_with('-') || self.origin_source.is_empty() {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "The fork has no valid install source",
                ));
            }
            if self.origin_tool == OriginTool::Dotagents {
                return Err(unsupported(
                    "Restoring dotagents ownership requires a staged install",
                ));
            }
            let mut source = self.origin_source.clone();
            if let Some(reference) = &self.declared_ref {
                if !source.contains('#') {
                    source.push('#');
                    source.push_str(reference);
                }
            }
            crate::ops_install_cli::cli_args_and_cwd(
                crate::dto::InstallMethod::SkillsSh,
                &source,
                &[SkillName(name.into())],
                &RootScope::Global,
                &[],
                crate::dto::InstallLinkMode::Link,
            )
            .0
        } else {
            ops_remove::remove_cli_args_and_cwd(owner_kind, &[name], &RootScope::Global, home).0
        };
        if !managed && self.origin_tool == OriginTool::Dotagents {
            args.push("-y".into());
        }
        match self.origin_tool {
            OriginTool::SkillsSh => crate::install_tools::require_skills_cli(rt, home)?,
            OriginTool::Dotagents => crate::install_tools::require_node(rt)?,
        }
        let spawner = rt
            .ports
            .spawner
            .as_ref()
            .ok_or_else(|| unsupported("Fork needs the install tool on this host"))?;
        let mut process =
            crate::skills_cli_agents::owner_tool_process(rt, ctx, args, Some(home.clone()));
        let live = home.join(".agents/skills").join(name);
        // What it creates is open no wider than the folder it replaces.
        process.umask = crate::fsops::dir_mode(fs, &live)
            .filter(|mode| managed && mode & 0o055 != 0o055)
            .map(|mode| !mode & 0o077);
        let output = spawner.run(&process, ctx.cancel.as_ref())?;
        if output.status != Some(0) || output.timed_out {
            return Err(crate::ops_update::cli_failure("The install tool", &output));
        }
        match self.origin_tool {
            OriginTool::Dotagents if !managed => dotagents_ledger::verify_detached(
                fs,
                &home.join(".agents"),
                name,
                &self.origin_source,
                &self.path,
            ),
            OriginTool::Dotagents => {
                let attached = dotagents_ledger::read_dotagents_ledger(fs, &home.join(".agents"))?
                    .into_iter()
                    .any(|e| e.name == name && e.source == self.origin_source);
                if attached {
                    Ok(())
                } else {
                    Err(unsupported(format!(
                        "dotagents did not reinstall {name} from its recorded source"
                    )))
                }
            }
            OriginTool::SkillsSh => {
                let lock =
                    lock_file::read_lock_file(fs, &lock_file::global_lock_file_path(&rt.scope))?;
                let row = lock.skills.get(name);
                let correct = if managed {
                    row.is_some_and(|e| {
                        e.source == self.origin_source || e.source_url == self.origin_source
                    })
                } else {
                    row.is_none()
                };
                if correct {
                    Ok(())
                } else {
                    Err(unsupported(format!(
                        "The skills.sh lock does not reflect the requested ownership of {name}"
                    )))
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ForkOwnerUndo {
    #[serde(skip)]
    staged: Option<StagedAdd>,
    restore_managed: bool,
    #[serde(default)]
    base_tree: Option<String>,
    record: ForkRecord,
    links: Vec<(PathBuf, PathBuf)>,
}

impl ForkOwnerUndo {
    pub(crate) fn read(inverse: &serde_json::Value) -> Result<Option<Self>, CoreError> {
        inverse
            .get("fork_owner")
            .map(|value| {
                serde_json::from_value(value.clone()).map_err(|e| {
                    CoreError::new(
                        ErrorCode::InvalidRequest,
                        format!("Invalid fork Undo data: {e}"),
                    )
                })
            })
            .transpose()
    }
    pub(crate) fn mirror(&self) -> serde_json::Value {
        serde_json::json!({"restore_managed":!self.restore_managed,"record":self.record,"links":self.links,"base_tree":self.base_tree})
    }
    pub(crate) fn prepare_restore(
        &mut self,
        rt: &Runtime,
        ctx: &OpContext,
        skill: &SkillName,
        guard: &ExclusiveGuard,
        live: &mut ops::LivePaths<'_>,
        targets: &[PathBuf],
    ) -> Result<Option<String>, CoreError> {
        self.record
            .needs_owner_change(rt, &skill.0, self.restore_managed, &self.links)?;
        if !self.restore_managed {
            return Ok(None);
        }
        let record = &mut self.record;
        // The installer and Git use separate addresses saved in the Fork event.
        crate::reported_sources::refuse_reported(Some(&record.origin_source), false)?;
        crate::reported_sources::refuse_reported(Some(&record.repo), false)?;
        let url = record.git_url()?;
        let mut pinned = None;
        let reference = record.declared_ref.as_deref().unwrap_or("HEAD");
        // Even forced Restore must keep a save made during Git or the installer.
        for path in targets {
            live.hex(path)?;
        }
        let mut unchanged = || {
            let mut current = ops::LivePaths::new(rt);
            for path in targets {
                if current.hex(path)? != live.hex(path)? {
                    return Err(CoreError::restore_conflict(
                        "The skill file changed during Undo. Review the latest edit before retrying.",
                    ).at(path));
                }
            }
            Ok(())
        };
        if reference != record.base_commit {
            // The ref may have moved because a sibling skill changed.
            let spawner = rt
                .ports
                .spawner
                .as_ref()
                .ok_or_else(|| unsupported("Undo Fork needs Git"))?;
            let mut env = crate::skills_cli_agents::cli_environment(&rt.scope);
            env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
            let listed = spawner.run(
                &ProcessSpec {
                    program: "git".into(),
                    args: vec![
                        "ls-remote".into(),
                        "--".into(),
                        url.clone(),
                        reference.into(),
                        format!("{reference}^{{}}"),
                    ],
                    cwd: Some(rt.scope.home.lexical.clone()),
                    env,
                    timeout_ms: 30_000,
                    umask: None,
                },
                ctx.cancel.as_ref(),
            )?;
            if listed.status != Some(0) || listed.timed_out {
                return Err(crate::ops_update::cli_failure("git ls-remote", &listed));
            }
            if !listed
                .stdout
                .lines()
                .any(|line| line.split_whitespace().next() == Some(record.base_commit.as_str()))
            {
                let remote = rt.fork_remote.as_deref().ok_or_else(|| {
                    unsupported("This host cannot inspect the upstream skill folder")
                })?;
                let base = match &self.base_tree {
                    Some(tree) => tree.clone(),
                    None => remote.tree_at(
                        &url,
                        &record.path,
                        &record.base_commit,
                        ctx.cancel.as_ref(),
                    )?,
                };
                // A deleted or renamed ref can still be restored from the saved commit.
                let tip = listed
                    .stdout
                    .lines()
                    .filter_map(|line| line.split_whitespace().next())
                    .next_back();
                let current = tip
                    .map(|tip| remote.tree_at(&url, &record.path, tip, ctx.cancel.as_ref()))
                    .transpose()?;
                if current.as_ref() != Some(&base) {
                    pinned = Some(record.base_commit.clone());
                    record.declared_ref.clone_from(&pinned);
                }
            }
            unchanged()?;
        }
        if record.origin_tool == OriginTool::Dotagents {
            self.staged = record.stage_owner(rt, ctx, guard, skill, &self.links)?;
            unchanged()?;
        }
        Ok(pinned)
    }
    pub(crate) fn staged(&self) -> bool {
        self.staged.is_some()
    }

    pub(crate) fn rollback_entries(&self, rt: &Runtime) -> Result<(), CoreError> {
        self.staged
            .as_ref()
            .map_or(Ok(()), |stage| stage.rollback_entries(rt))
    }

    pub(crate) fn apply(
        &mut self,
        rt: &Runtime,
        ctx: &OpContext,
        skill: &SkillName,
    ) -> Result<(), CoreError> {
        if let Some(stage) = &mut self.staged {
            // Undo restores the archived folder, including local edits.
            return stage.publish_entries(rt);
        }
        self.record
            .set_owner(rt, ctx, &skill.0, self.restore_managed, &self.links)
    }
    pub(crate) fn restore_links(
        &self,
        rt: &Runtime,
        guard: &crate::ports::ExclusiveGuard,
    ) -> Result<(), CoreError> {
        restore_links(rt, guard, &self.links)
    }
}

/// What changed when the saved fork, local edits and upstream were compared.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PullResult {
    /// Undo event. A pull at the current base writes no event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<EventId>,
    /// Previous upstream revision.
    pub from_commit: String,
    /// Newly checked upstream revision.
    pub to_commit: String,
    /// Files that received an upstream edit.
    #[schemars(extend("x-untrusted" = true))]
    pub merged: Vec<String>,
    /// Relative files to resolve: in `draft` when it is set, otherwise files
    /// both sides changed that Pull could not fully merge, such as an image or
    /// one where `keep_mine` chose the local lines.
    #[schemars(extend("x-untrusted" = true))]
    pub conflicts: Vec<String>,
    /// Files introduced upstream.
    #[schemars(extend("x-untrusted" = true))]
    pub added: Vec<String>,
    /// Unedited files removed upstream.
    #[schemars(extend("x-untrusted" = true))]
    pub removed: Vec<String>,
    /// Count of files whose local and upstream contents agree.
    pub unchanged: usize,
    /// Set when edits overlap. The skill is unchanged until the draft is
    /// resolved and pulled again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<PullDraft>,
    /// Set when the skill changed and chezmoi keeps it: the commands that bring
    /// the update into its source, and the templates to edit by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub dotfiles_steps: Option<String>,
    /// An already-current result, what `keep_mine` did, or a desktop editor error.
    pub message: Option<String>,
}

/// The three versions to resolve a pull from.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PullDraft {
    /// The merged skill. Resolve the conflict markers in this folder.
    #[schemars(extend("x-untrusted" = true))]
    pub folder: PathBuf,
    /// Upstream as this fork last took it.
    #[schemars(extend("x-untrusted" = true))]
    pub old_upstream: PathBuf,
    /// Upstream now.
    #[schemars(extend("x-untrusted" = true))]
    pub new_upstream: PathBuf,
    /// Instructions for the agent or person who resolves the draft.
    pub how_to_resolve: String,
}

/// An agent that did not make the edits resolves the draft from this text and
/// the folders beside it.
const HOW_TO_RESOLVE: &str = "Edit only the draft folder. Each conflict shows the local text (mine), upstream before and upstream now. \
The local edit is only what differs between mine and upstream before; the rest of mine is old upstream text. \
In each conflict, start from the upstream now block, put the local edit back in, and leave out what upstream removed. Delete the marker lines. \
A listed file without markers is a SKILL.md whose header does not parse: fix the header. \
Then pull again without keep_mine to apply the draft, and tell the user what you kept and what upstream changed. \
If the edit and upstream contradict each other, ask the user. \
To keep each mine block whole, old upstream text included, leave the draft alone and pull with keep_mine (--keep-mine in the CLI).";

impl ops::Outcome for PullResult {
    /// A pull that finds nothing newer writes no event, and it is an update.
    fn changed(&self) -> bool {
        true
    }

    fn event_id(&self) -> Option<EventId> {
        self.event_id.clone()
    }
}

struct RecordedFork {
    record: ForkRecord,
    /// This machine's row, which names the upstream version saved in `base`.
    /// A fork that arrived with its folder has none before its first pull.
    original: Option<serde_json::Value>,
    live: PathBuf,
    base: PathBuf,
}

fn recorded_fork(
    rt: &Runtime,
    ctx: &OpContext,
    session: &MutationSession,
    req: &ForkRequest,
) -> Result<RecordedFork, CoreError> {
    let name = &req.skill.0;
    let home = &rt.scope.home.lexical;
    let fs = rt.ports.fs.as_ref();
    let live = home.join(".agents/skills").join(name);
    let mut installed = session.fresh.skills.iter();
    let skill = installed
        .find(|skill| skill.name == req.skill)
        .ok_or_else(|| crate::missing_skill::missing_skill(rt, ctx, name))?;
    let deployment = skill
        .deployments
        .iter()
        .find(|d| {
            d.root.scope == RootScope::Global
                && d.root.kind == RootKind::Universal
                && d.path == live
                && d.backing == BackingRelationship::Canonical
        })
        .ok_or_else(|| unsupported("This action needs the forked global Universal skill folder"))?;
    let document = ops_install::read_registry_document(fs, home)?;
    let original = document
        .get("forks")
        .and_then(|rows| rows.get(name))
        .cloned();
    let row = original
        .clone()
        .map(serde_json::from_value::<ForkRecord>)
        .transpose()
        .map_err(|e| unsupported(format!("Cannot read the fork: {e}")))?;
    let note = Some(LifecycleOwnerKind::Fork)
        .filter(|fork| deployment.owner_kind == *fork)
        .and_then(|_| fork_note::read_note(fs, &live));
    let mut record = fork_note::with_note(row, note)
        .ok_or_else(|| unsupported(format!("{name} is not forked")))?;
    if (!record.skill_dir.as_os_str().is_empty() && record.skill_dir != live)
        || (!record.deployment_id.is_empty() && record.deployment_id != deployment.id.as_str())
        || req
            .deployment_id
            .as_ref()
            .is_some_and(|id| id != &deployment.id)
    {
        return Err(CoreError::new(
            ErrorCode::OwnershipChanged,
            "The selected fork folder changed",
        )
        .at(&live));
    }
    record.skill_dir.clone_from(&live);
    let base = crate::scope::desktop_fork_storage_root(
        home,
        rt.scope
            .data_root
            .as_deref()
            .unwrap_or(&rt.scope.history_root),
    )
    .join(name)
    .join("base");
    for dir in [&live, &base] {
        ops_install::confine_planned(rt, fs, dir)?;
        if dir == &base
            && fs
                .symlink_metadata(dir)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            continue;
        }
        if fs
            .symlink_metadata(dir)
            .map_err(|e| CoreError::io(dir, e))?
            .kind
            != FileKind::Dir
        {
            return Err(
                unsupported("The fork needs a real folder and its saved upstream base").at(dir),
            );
        }
        if let Some(link) = ops_remove::find_nested_symlink(fs, dir) {
            return Err(
                unsupported("This folder contains a link that cannot be safely replaced").at(link),
            );
        }
    }
    Ok(RecordedFork {
        record,
        original,
        live,
        base,
    })
}

fn stage_files(files: Vec<InstallFile>) -> Vec<StageFile> {
    files
        .into_iter()
        .map(|file| StageFile {
            relative: file.relative_path,
            bytes: file.contents,
            mode: file.mode,
        })
        .collect()
}

/// Makes the saved upstream copy match the version the skill's text was last
/// synced from, and returns this machine's row for it. Another machine can
/// have pulled a newer version since, or this one never had a copy.
fn save_base(
    rt: &Runtime,
    ctx: &OpContext,
    session: &MutationSession,
    name: &str,
    target: &mut RecordedFork,
    url: &str,
) -> Result<serde_json::Value, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let saved = target
        .original
        .clone()
        .and_then(|row| serde_json::from_value::<ForkRecord>(row).ok())
        .map(|row| ForkRecord {
            skill_dir: target.live.clone(),
            ..row
        });
    let current = saved.as_ref() == Some(&target.record)
        && fs
            .symlink_metadata(&target.base)
            .is_ok_and(|facts| facts.kind == FileKind::Dir);
    if let (true, Some(row)) = (current, &target.original) {
        return Ok(row.clone());
    }
    let remote = rt
        .fork_remote
        .as_deref()
        .ok_or_else(|| unsupported("Git is unavailable on this host"))?;
    let tree = remote.fetch_dir(
        url,
        &target.record.path,
        ForkRevision::Commit(&target.record.base_commit),
        ctx.cancel.as_ref(),
    )?;
    ensure_fork_folder(rt, &session.guard, &target.base)?;
    ops::restore_write_dir(rt, &session.guard, &target.base, &stage_files(tree.files))?;
    let mut row = target
        .original
        .clone()
        .unwrap_or_else(|| serde_json::json!({}));
    let record = serde_json::to_value(&target.record).map_err(|e| unsupported(e.to_string()))?;
    if let (Some(row), serde_json::Value::Object(record)) = (row.as_object_mut(), record) {
        row.extend(record);
    }
    replace_fork_record(rt, session, name, target.original.as_ref(), Some(&row))?;
    target.original = Some(row.clone());
    Ok(row)
}

fn replace_fork_record(
    rt: &Runtime,
    session: &MutationSession,
    name: &str,
    previous: Option<&serde_json::Value>,
    next: Option<&serde_json::Value>,
) -> Result<(), CoreError> {
    let home = &rt.scope.home.lexical;
    let fs = rt.ports.fs.as_ref();
    let mut document = ops_install::read_registry_document(fs, home)?;
    let forks = document
        .entry("forks")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| unsupported("Invalid forks section in skill-studio.json"))?;
    if forks.get(name) != previous {
        return Err(CoreError::new(
            ErrorCode::DriftConflict,
            "The fork record changed. Check the skill again.",
        ));
    }
    match next {
        Some(next) => {
            forks.insert(name.into(), next.clone());
        }
        None => {
            forks.remove(name);
        }
    }
    ops_install::write_registry_document(&session.guard, fs, home, document)
}

/// How many conflict marker characters a line starts with.
fn marker_run(line: &str) -> usize {
    line.chars()
        .next()
        .filter(|first| "<|=>".contains(*first))
        .map_or(0, |first| line.chars().take_while(|c| *c == first).count())
}

/// Longer than any marker-like line in the texts, such as a Markdown heading
/// underlined with `=======`, so a line of this length is always Pull's own.
fn marker_size(texts: [&str; 3]) -> usize {
    let longest = texts.into_iter().flat_map(str::lines).map(marker_run).max();
    longest.unwrap_or(0).max(6) + 1
}

/// Merges both sides line by line. An overlap keeps mine, the old upstream
/// text and the new one between conflict markers.
fn merge_text(base: &str, mine: &str, theirs: &str) -> (String, bool) {
    let mut merge = similar::TextMerge::from_lines(base, mine, theirs);
    merge
        .conflict_style(similar::ConflictStyle::Diff3)
        .conflict_marker_size(marker_size([base, mine, theirs]))
        .labels("upstream before", "mine", "upstream now");
    (merge.to_string(), merge.is_conflicted())
}

/// Merges both sides line by line. An overlap keeps only my lines.
fn merge_text_keeping_mine(base: &str, mine: &str, theirs: &str) -> (String, bool) {
    let merge = similar::TextMerge::from_lines(base, mine, theirs);
    let mut text = String::new();
    for region in merge.regions() {
        let lines: Vec<&str> = if region.resolution() == similar::MergeResolution::Theirs {
            let range = region.theirs_range();
            range.filter_map(|line| merge.theirs_line(line)).collect()
        } else {
            let range = region.ours_range();
            range.filter_map(|line| merge.ours_line(line)).collect()
        };
        for line in lines {
            // The last line of either file can lack its line ending.
            if !text.is_empty() && !text.ends_with(['\n', '\r']) {
                text.push('\n');
            }
            text.push_str(line);
        }
    }
    (text, merge.is_conflicted())
}

/// A pull that waits for someone to resolve it. It sits beside the saved
/// upstream base, so the skill that agents load stays as it was.
#[derive(PartialEq, Serialize, Deserialize)]
struct DraftNote {
    from_commit: String,
    to_commit: String,
    /// The live folder the draft was made from.
    live: Option<crate::identity::Fingerprint>,
    /// The merged files as Pull wrote them.
    written: String,
    /// Conflicts that have no markers: the draft holds the local file.
    kept: Vec<String>,
}

const DRAFT_NOTE: &str = "draft.json";
const DRAFT_MERGED: &str = "merged";
const DRAFT_UPSTREAM: &str = "upstream";

fn digest(files: &[StageFile]) -> String {
    // Finder writes this file when someone opens the folder.
    let mut files: Vec<_> = files
        .iter()
        .filter(|f| !f.relative.ends_with(".DS_Store"))
        .collect();
    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    let hashes: Vec<_> = files
        .iter()
        .map(|f| (&f.relative, crate::identity::sha256_hex(&f.bytes)))
        .collect();
    crate::identity::sha256_hex(format!("{hashes:?}").as_bytes())
}

/// Reads a folder that `recorded_fork` or Pull itself checked for links.
fn read_files(fs: &dyn ScopeFs, dir: &Path) -> Result<Vec<StageFile>, CoreError> {
    read_folder(fs, dir, false)
}

pub(crate) fn read_installer_files(
    fs: &dyn ScopeFs,
    dir: &Path,
) -> Result<Vec<StageFile>, CoreError> {
    read_folder(fs, dir, true)
}

fn read_folder(fs: &dyn ScopeFs, dir: &Path, links: bool) -> Result<Vec<StageFile>, CoreError> {
    fn walk(
        fs: &dyn ScopeFs,
        root: &Path,
        dir: &Path,
        files: &mut Vec<StageFile>,
        links: bool,
    ) -> Result<(), CoreError> {
        for entry in fs.read_dir(dir).map_err(|e| CoreError::io(dir, e))? {
            let path = dir.join(&entry.name);
            match entry.kind {
                FileKind::Dir => walk(fs, root, &path, files, links)?,
                FileKind::File => files.push(StageFile {
                    relative: path.strip_prefix(root).unwrap_or(&path).to_path_buf(),
                    bytes: fs
                        .read_capped(&path, crate::journal::MAX_BACKUP_BYTES)
                        .map_err(|e| CoreError::io(&path, e))?,
                    mode: fs
                        .symlink_metadata(&path)
                        .map_err(|e| CoreError::io(&path, e))?
                        .mode
                        .map(|mode| mode & 0o777),
                }),
                FileKind::Symlink if links => files.push(StageFile {
                    relative: path.strip_prefix(root).unwrap_or(&path).to_path_buf(),
                    bytes: fs
                        .read_link(&path)
                        .map_err(|e| CoreError::io(&path, e))?
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec(),
                    mode: Some(crate::fsops::LINK_MODE),
                }),
                FileKind::Symlink | FileKind::Other => {
                    return Err(unsupported("Pull reads only files and folders").at(path));
                }
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(fs, dir, dir, &mut files, links)?;
    Ok(files)
}

/// The files that still need work before agents can load `merged`: one of
/// Pull's markers is left, or the `SKILL.md` header no longer parses.
fn unresolved(
    base: &[StageFile],
    local: &[StageFile],
    upstream: &[StageFile],
    merged: &[StageFile],
) -> Vec<String> {
    let readable = |files: &[StageFile]| {
        files
            .iter()
            .find(|f| f.relative == Path::new("SKILL.md"))
            .is_some_and(|f| {
                matches!(
                    crate::frontmatter::parse_frontmatter(&String::from_utf8_lossy(&f.bytes)),
                    crate::frontmatter::FrontmatterParseResult::Valid(_)
                )
            })
    };
    let text = |files: &[StageFile], path: &Path| {
        files
            .iter()
            .find(|file| file.relative == path)
            .map_or_else(String::new, |file| {
                String::from_utf8_lossy(&file.bytes).into_owned()
            })
    };
    let mut open: Vec<_> = merged
        .iter()
        .filter(|file| {
            let [base, local, upstream] =
                [base, local, upstream].map(|side| text(side, &file.relative));
            let size = marker_size([&base, &local, &upstream]);
            String::from_utf8_lossy(&file.bytes)
                .lines()
                .any(|line| marker_run(line) == size)
        })
        .map(|file| file.relative.to_string_lossy().into_owned())
        .collect();
    if readable(local) && !readable(merged) && !open.iter().any(|name| name == "SKILL.md") {
        open.push("SKILL.md".into());
    }
    open
}

fn merge_files(
    base: &[StageFile],
    mine: &[StageFile],
    theirs: &[StageFile],
    keep_mine: bool,
    result: &mut PullResult,
) -> Vec<StageFile> {
    use std::collections::BTreeMap;
    let mut paths = BTreeMap::new();
    for (side, files) in [base, mine, theirs].into_iter().enumerate() {
        for file in files {
            paths.entry(&file.relative).or_insert([None; 3])[side] = Some(file);
        }
    }
    let mut merged = Vec::new();
    for (path, [base, mine, theirs]) in paths {
        let name = path.to_string_lossy().into_owned();
        let selected = match (base, mine, theirs) {
            (_, Some(local), Some(upstream)) if local.bytes == upstream.bytes => {
                result.unchanged += 1;
                Some(local)
            }
            (None, None, Some(upstream)) => {
                result.added.push(name);
                Some(upstream)
            }
            (Some(original), Some(local), None) if local.bytes == original.bytes => {
                result.removed.push(name);
                None
            }
            (Some(original), Some(local), Some(upstream)) if original.bytes == local.bytes => {
                result.merged.push(name);
                Some(upstream)
            }
            (Some(original), local, Some(upstream)) if original.bytes == upstream.bytes => local,
            (None, Some(local), None) => Some(local),
            (Some(_), None, None) => None,
            (_, Some(local), Some(upstream)) => {
                let text = |file: &StageFile| {
                    std::str::from_utf8(&file.bytes)
                        .ok()
                        .filter(|text| !text.contains('\0'))
                        .map(str::to_owned)
                };
                let original = base.map_or_else(|| Some(String::new()), text);
                if let (Some(original), Some(mine), Some(theirs)) =
                    (original, text(local), text(upstream))
                {
                    let merge = if keep_mine {
                        merge_text_keeping_mine
                    } else {
                        merge_text
                    };
                    let (text, overlaps) = merge(&original, &mine, &theirs);
                    if keep_mine && overlaps {
                        result.conflicts.push(name.clone());
                    }
                    if text != mine {
                        result.merged.push(name);
                    }
                    merged.push(StageFile {
                        relative: local.relative.clone(),
                        bytes: text.into_bytes(),
                        mode: local.mode,
                    });
                    None
                } else {
                    result.conflicts.push(name);
                    Some(local)
                }
            }
            (_, local, upstream) => {
                result.conflicts.push(name);
                local.or(upstream.filter(|_| !keep_mine))
            }
        };
        if let Some(file) = selected {
            merged.push(file.clone());
        }
    }
    merged
}

/// Where a fork's unfinished pull waits.
fn draft_dir(base: &Path) -> PathBuf {
    base.with_file_name("draft")
}

/// The merged files of a waiting draft and its note. `None` means there is no
/// draft; one that cannot be read is an error, because it can hold edits.
fn read_draft(
    fs: &dyn ScopeFs,
    dir: &Path,
) -> Result<Option<(Vec<StageFile>, DraftNote)>, CoreError> {
    let merged = dir.join(DRAFT_MERGED);
    if fs
        .symlink_metadata(&merged)
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let read = || {
        let path = dir.join(DRAFT_NOTE);
        let note = fs
            .read_capped(&path, ops::SKILL_MD_MAX_BYTES)
            .map_err(|e| CoreError::io(&path, e))?;
        let note = serde_json::from_slice(&note)
            .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(&path))?;
        Ok((read_files(fs, &merged)?, note))
    };
    read().map(Some).map_err(|mut error: CoreError| {
        error.message = format!(
            "Pull could not read the draft, so nothing changed: {}. Pull again. If that fails, copy what you need from the draft and delete its folder.",
            error.message
        );
        error
    })
}

/// Makes the folder that holds a fork's saved upstream and its drafts, which
/// only the owner can open: the skill's own folder can be private.
fn ensure_fork_folder(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    content: &Path,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let folder = content
        .parent()
        .ok_or_else(|| unsupported("Invalid fork snapshot path"))?;
    ops::ensure_dir_all_locked(rt, guard, fs, folder)?;
    let root = crate::fsops::Root::open(fs, folder.to_path_buf())
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(folder))?;
    (root.writer().fsops_set_dir_mode(folder, 0o700)).map_err(|e| CoreError::io(folder, e))
}

/// Saves the merged skill and the new upstream for someone to resolve.
fn write_draft(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    dir: &Path,
    note: &DraftNote,
    merged: &[StageFile],
    upstream: &[StageFile],
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    ops_install::confine_planned(rt, fs, dir)?;
    let mut files = vec![StageFile {
        relative: DRAFT_NOTE.into(),
        bytes: serde_json::to_vec_pretty(note)
            .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?,
        mode: None,
    }];
    for (folder, side) in [(DRAFT_MERGED, merged), (DRAFT_UPSTREAM, upstream)] {
        files.extend(side.iter().map(|file| StageFile {
            relative: Path::new(folder).join(&file.relative),
            ..file.clone()
        }));
    }
    ensure_fork_folder(rt, guard, dir)?;
    ops::restore_write_dir(rt, guard, dir, &files)
}

/// Pull the latest version of a fork's upstream and keep both local and upstream changes.
///
/// When edits overlap, the skill stays as it is and the merge waits in a
/// draft folder. A pull after the markers are gone applies the draft.
/// `keep_mine` settles every overlap for the local side instead.
pub fn pull_upstream(
    rt: &Runtime,
    ctx: &OpContext,
    request: &PullUpstreamRequest,
) -> Result<PullResult, CoreError> {
    pull_upstream_with_approval(rt, ctx, request, false)
}

/// Only a single confirmed pull or an explicitly allowed update can fetch a reported upstream.
pub fn pull_upstream_with_approval(
    rt: &Runtime,
    ctx: &OpContext,
    request: &PullUpstreamRequest,
    allow_reported_source: bool,
) -> Result<PullResult, CoreError> {
    let PullUpstreamRequest {
        fork: req,
        keep_mine,
    } = request;
    rt.run(Operation::PullUpstream, ctx, || {
        let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&req.skill))?;
        let mut target = recorded_fork(rt, ctx, &session, req)?;
        if !allow_reported_source
            && crate::reported_sources::reported_upstream(
                &target.record.origin_source,
                Some(&target.record.repo),
            )
        {
            return Err(crate::reported_sources::update_refused());
        }
        let url = target.record.git_url()?;
        let original = save_base(rt, ctx, &session, &req.skill.0, &mut target, &url)?;
        let fs = rt.ports.fs.as_ref();
        let paths = [target.live.clone(), target.base.clone()];
        let before = paths
            .iter()
            .map(|p| crate::events::fingerprint_path(fs, p))
            .collect::<Result<Vec<_>, _>>()?;
        let live_files = read_files(fs, &target.live)?;
        // The note is this machine's to write. Upstream can ship one when it is a fork too.
        let without_note = |mut files: Vec<StageFile>| {
            files.retain(|file| file.relative != Path::new(fork_note::FORK_NOTE));
            files
        };
        let local = without_note(live_files.clone());
        let base_files = read_files(fs, &target.base)?;
        let base = without_note(base_files.clone());
        let draft = draft_dir(&target.base);
        let merged_dir = draft.join(DRAFT_MERGED);
        let hold = |to_commit: &str, conflicts: Vec<String>| PullResult {
            from_commit: target.record.base_commit.clone(),
            to_commit: to_commit.into(),
            conflicts,
            draft: Some(PullDraft {
                folder: merged_dir.clone(),
                old_upstream: target.base.clone(),
                new_upstream: draft.join(DRAFT_UPSTREAM),
                how_to_resolve: HOW_TO_RESOLVE.into(),
            }),
            ..PullResult::default()
        };
        let mut result = PullResult {
            from_commit: target.record.base_commit.clone(),
            ..PullResult::default()
        };
        let saved = read_draft(fs, &draft)?;
        let read = saved.as_ref().map(|(files, _)| digest(files));
        // Someone can save the draft at any time. Pull deletes only what it read.
        let draft_still_as_read = || {
            if read_draft(fs, &draft)?.map(|(files, _)| digest(&files)) == read {
                return Ok(());
            }
            Err(CoreError::new(
                ErrorCode::DriftConflict,
                "The draft was edited during the pull. Pull again to use it.",
            )
            .at(&merged_dir))
        };
        let (edited, untouched) = match saved {
            Some((_, note)) if read.as_ref() == Some(&note.written) => (None, Some(note)),
            saved => (saved, None),
        };
        let (mut merged, upstream) = if let Some((files, note)) = edited {
            if *keep_mine {
                return Err(CoreError::new(
                    ErrorCode::DriftConflict,
                    "The draft has edits that keep mine would skip. Pull without it to use them, or delete the draft folder first.",
                )
                .at(&draft));
            }
            if note.live != before[0] || note.from_commit != target.record.base_commit {
                return Err(CoreError::new(
                    ErrorCode::DriftConflict,
                    "The skill changed after this draft was made. Copy what you need from the draft, delete its folder, then pull again.",
                )
                .at(&draft));
            }
            let upstream = read_files(fs, &draft.join(DRAFT_UPSTREAM))?;
            let open = unresolved(&base, &local, &without_note(upstream.clone()), &files);
            if !open.is_empty() {
                return Ok(hold(&note.to_commit, open));
            }
            let held = |files: &[StageFile], file: &StageFile| {
                files
                    .iter()
                    .find(|f| f.relative == file.relative)
                    .map(|f| f.bytes == file.bytes)
            };
            for file in &files {
                let name = file.relative.to_string_lossy().into_owned();
                match held(&local, file) {
                    Some(true) => result.unchanged += 1,
                    Some(false) => result.merged.push(name),
                    None => result.added.push(name),
                }
            }
            result.removed = local
                .iter()
                .filter(|file| held(&files, file).is_none())
                .map(|file| file.relative.to_string_lossy().into_owned())
                .collect();
            result.conflicts = note.kept;
            result.to_commit = note.to_commit;
            (files, upstream)
        } else {
            let remote = rt
                .fork_remote
                .as_deref()
                .ok_or_else(|| unsupported("Git is unavailable on this host"))?;
            // The merge below still has to replace a draft from an earlier pull.
            let base_tree = match untouched {
                Some(_) => String::new(),
                None => crate::tree_hash::tree_hash(fs, &target.base)?,
            };
            let tree = remote.fetch_dir(
                &url,
                &target.record.path,
                ForkRevision::Latest {
                    reference: followed_ref(target.record.declared_ref.as_deref()),
                    since: &target.record.base_commit,
                    since_tree: &base_tree,
                },
                ctx.cancel.as_ref(),
            )?;
            result.to_commit.clone_from(&tree.commit);
            // A newer commit can be about another folder in the repo.
            if result.from_commit == result.to_commit || tree.tree_id == base_tree {
                result.message = Some("Already up to date".into());
                return Ok(result);
            }
            // Packs compare the saved copy with upstream, so it keeps upstream's own note.
            let upstream = stage_files(tree.files);
            let theirs = without_note(upstream.clone());
            let merged = merge_files(&base, &local, &theirs, *keep_mine, &mut result);
            if *keep_mine && !result.conflicts.is_empty() {
                result.message = Some("Kept the local side where both changed.".into());
            }
            let open = unresolved(&base, &local, &theirs, &merged);
            draft_still_as_read()?;
            if !open.is_empty() {
                let note = DraftNote {
                    from_commit: result.from_commit,
                    to_commit: tree.commit,
                    live: before[0].clone(),
                    written: digest(&merged),
                    kept: result.conflicts,
                };
                if untouched.as_ref() != Some(&note) {
                    // This moves an older draft to quarantine, so a late edit is kept.
                    write_draft(rt, &session.guard, &draft, &note, &merged, &upstream)?;
                }
                return Ok(hold(&note.to_commit, open));
            }
            (merged, upstream)
        };
        let id = rt.ports.ids.next_event_id();
        let manifest = session.store.backup_paths(&session.guard, &id, &paths)?;
        if paths.iter().zip(&before).any(|(path, expected)| {
            !manifest.entries.iter().any(|e| {
                &e.original == path && e.fingerprint.is_some() && &e.fingerprint == expected
            })
        }) {
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                "The fork changed while fetching upstream",
            )
            .at(&target.live));
        }
        let mut next = original.clone();
        next["base_commit"] = serde_json::json!(result.to_commit);
        next["pulled_at"] = serde_json::json!(rt.ports.clock.now().to_rfc3339());
        // Un-fork reinstalls at this pin, so it must not go back to an older version.
        if target
            .record
            .declared_ref
            .as_deref()
            .is_some_and(is_full_commit)
        {
            next["declared_ref"] = serde_json::json!(result.to_commit);
        }
        let record: ForkRecord = serde_json::from_value(next.clone())
            .map_err(|e| unsupported(format!("Cannot save the fork: {e}")))?;
        merged.extend(fork_note::note_file(&record)?);
        let mut inverse =
            crate::events::restore_backup_inverse(&target.live, before[0].as_ref(), None);
        let registry = ops_install::guarded_registry_undo(
            &rt.scope.home.lexical,
            "forks",
            &req.skill.0,
            Some(&original),
            Some(&next),
        );
        inverse["registry_undo"] = serde_json::json!([registry]);
        session.store.record(
            &session.guard,
            &id,
            &EventDraft {
                kind: EventKind::Update,
                skill: req.skill.clone(),
                harness: None,
                scope: Some("global".into()),
                project_path: None,
                payload: serde_json::json!({
                    "method": "fork",
                    "from_commit": result.from_commit,
                    "to_commit": result.to_commit,
                    "conflicts": result.conflicts,
                }),
                inverse: Some(inverse),
                backup_dir: Some(manifest.backup_dir.clone()),
            },
        )?;
        let mut swapped = 0;
        let change = (|| {
            ensure_fork_folder(rt, &session.guard, &target.base)?;
            for ((path, expected), files) in paths.iter().zip(&before).zip([&merged, &upstream]) {
                if crate::events::fingerprint_path(fs, path)? != *expected {
                    return Err(CoreError::new(
                        ErrorCode::DriftConflict,
                        "The fork changed before the pull could be applied",
                    )
                    .at(path));
                }
                ops::restore_write_dir(rt, &session.guard, path, files)?;
                swapped += 1;
            }
            let primary = crate::events::fingerprint_path(fs, &target.live)?;
            let secondary = crate::events::fingerprint_path(fs, &target.base)?;
            let patch = crate::events::with_secondary_post(
                crate::events::restore_backup_inverse(
                    &target.live,
                    before[0].as_ref(),
                    primary.as_ref(),
                ),
                &[(target.base.clone(), Ok(secondary))],
            );
            session.store.patch_inverse(&session.guard, &id, patch)?;
            replace_fork_record(rt, &session, &req.skill.0, Some(&original), Some(&next))?;
            Ok::<_, CoreError>(primary)
        })();
        let primary = match change {
            Ok(hash) => hash,
            Err(error) => {
                for (path, files) in paths.iter().zip([&live_files, &base_files]).take(swapped).rev() {
                    if let Err(rollback) = ops::restore_write_dir(rt, &session.guard, path, files) {
                        let _ =
                            session
                                .store
                                .finish(&session.guard, &id, EventStatus::Failed, None);
                        return Err(rollback.with_detail(format!(
                            "Pull failed: {}. Your original files are in {}.",
                            error.text(),
                            manifest.backup_dir
                        )));
                    }
                }
                session.store.patch_payload(
                    &session.guard,
                    &id,
                    serde_json::json!({crate::events::ROLLED_BACK_PAYLOAD_KEY:true}),
                )?;
                session
                    .store
                    .finish(&session.guard, &id, EventStatus::Failed, None)?;
                return Err(error);
            }
        };
        session
            .store
            .finish(&session.guard, &id, EventStatus::Done, primary)?;
        if draft_still_as_read().is_ok() {
            // Moved, not deleted: an open editor can still save into it. The
            // swap of the saved upstream above created this folder.
            let quarantine = draft.with_file_name(crate::doctor::QUARANTINE_DIR_NAME);
            let _ = fs.fsops_rename_new(&draft, &quarantine.join(format!("draft-{}", id.0)));
        }
        session.finish(rt, ctx);
        result.event_id = Some(id);
        result.dotfiles_steps = dotfiles_steps(rt, &target.live, &live_files, &merged);
        Ok(result)
    })
}

#[cfg(test)]
mod pull_tests {
    use super::*;
    use proptest::prelude::*;

    /// Skill text whose own lines can look like conflict markers.
    fn text() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            prop_oneof![
                Just("Install"),
                Just("# Install"),
                Just("======="),
                Just("=========="),
                Just("<<<<<<< mine"),
                Just(">>>>>>> upstream now"),
                Just("a"),
                Just("b"),
                Just("c"),
            ],
            0..8,
        )
        .prop_map(|lines| lines.join("\n"))
    }

    proptest! {
        /// A draft with any one of Pull's markers left in it is never applied,
        /// and either side's own text always is.
        #[test]
        fn a_draft_waits_exactly_while_one_of_pulls_markers_is_left(
            base in text(), mine in text(), theirs in text()
        ) {
            let file = |text: &str| [StageFile {
                relative: PathBuf::from("guide"),
                bytes: text.as_bytes().to_vec(),
                mode: None,
            }];
            let waits = |draft: &str| {
                !unresolved(&file(&base), &file(&mine), &file(&theirs), &file(draft)).is_empty()
            };
            prop_assert!(!waits(&mine) && !waits(&theirs));
            let (merged, conflicted) = merge_text(&base, &mine, &theirs);
            let own: Vec<_> = [&base, &mine, &theirs].iter().flat_map(|t| t.lines()).collect();
            let markers: Vec<_> = merged.lines().filter(|line| !own.contains(line)).collect();
            prop_assert_eq!(markers.is_empty(), !conflicted);
            let (kept, _) = merge_text_keeping_mine(&base, &mine, &theirs);
            prop_assert!(!waits(&kept), "{}", kept);
            prop_assert!(conflicted || kept == merged);
            for marker in markers {
                prop_assert!(waits(&format!("# Install\n{marker}\n")), "{}", marker);
            }
        }
    }
}

/// The change that can be undone to recover the user's editable copy.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UnforkOutcome {
    /// Activity event that can put the fork and local files back.
    pub event_id: EventId,
    /// The installed skill.
    pub skill: SkillName,
    /// The installer that manages the skill again. Absent for a skill that only
    /// followed a repo: it keeps its text and takes no more updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<OriginTool>,
}

impl ops::Outcome for UnforkOutcome {
    fn event_id(&self) -> Option<EventId> {
        Some(self.event_id.clone())
    }
}

/// Reinstall a local fork through its original tool, with its saved source and ref.
/// A skill that no installer manages keeps its text and stops following its repo.
pub fn unfork(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ForkRequest,
) -> Result<UnforkOutcome, CoreError> {
    rt.run(Operation::Unfork, ctx, || reinstall_fork(rt, ctx, req))
}

fn reinstall_fork(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ForkRequest,
) -> Result<UnforkOutcome, CoreError> {
    let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&req.skill))?;
    let target = recorded_fork(rt, ctx, &session, req)?;
    // A linked skill only stops following its upstream. Other forks reinstall from the note.
    if !target.record.linked {
        crate::reported_sources::refuse_reported(Some(&target.record.origin_source), false)?;
        crate::reported_sources::refuse_reported(Some(&target.record.repo), false)?;
        target.record.git_url()?;
    }
    let fs = rt.ports.fs.as_ref();
    let name = &req.skill.0;
    let skill = session
        .fresh
        .skills
        .iter()
        .find(|s| &s.name.0 == name)
        .ok_or_else(|| unsupported("The local fork is no longer installed"))?;
    let linked = target.record.linked;
    let owner = target.record.origin_tool.lifecycle_owner();
    let links = if linked {
        Vec::new()
    } else {
        fork_links(rt, skill, &target.live, owner)?
    };
    let before = crate::events::fingerprint_path(fs, &target.live)?;
    let mut staged = target
        .record
        .stage_owner(rt, ctx, &session.guard, &req.skill, &links)?;
    let id = rt.ports.ids.next_event_id();
    let manifest = session.store.backup_paths(
        &session.guard,
        &id,
        &[target.live.clone(), target.base.clone()],
    )?;
    let saved = manifest
        .entries
        .iter()
        .find(|entry| entry.original == target.live && entry.fingerprint.is_some())
        .ok_or_else(|| unsupported("Could not back up the local fork"))?;
    if before != saved.fingerprint {
        return Err(CoreError::new(
            ErrorCode::DriftConflict,
            "The fork changed while preparing the reinstall. Retry Un-fork.",
        ));
    }
    let live_files = session
        .store
        .read_backup_files(&manifest.backup_dir, &saved.relative)?;
    let live_modes = ops::backup_modes(&*session.store, &manifest.backup_dir, &saved.relative)?;
    let mut published = None;
    let mut inverse =
        crate::events::restore_backup_inverse(&target.live, saved.fingerprint.as_ref(), None);
    let registry = ops_install::guarded_registry_undo(
        &rt.scope.home.lexical,
        "forks",
        name,
        target.original.as_ref(),
        None,
    );
    inverse["registry_undo"] = serde_json::json!([registry]);
    if !linked {
        inverse["fork_owner"] = serde_json::json!({
            "restore_managed": false, "record": target.record, "links": links
        });
    }
    let draft = EventDraft {
        kind: EventKind::Install,
        skill: req.skill.clone(),
        harness: None,
        scope: Some("global".into()),
        project_path: None,
        payload: serde_json::json!({
            "method": "unfork",
            "source": target.record.origin_source,
            "ref": target.record.declared_ref
        }),
        inverse: Some(inverse),
        backup_dir: Some(manifest.backup_dir.clone()),
    };
    session.store.record(&session.guard, &id, &draft)?;
    let retired = target.base.with_file_name(format!("retired-base-{}", id.0));
    let mut moved_base = false;
    let mut attempted_owner = false;
    let change = (|| {
        if crate::events::fingerprint_path(fs, &target.live)? != saved.fingerprint {
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                "The local fork changed before reinstall. Retry Un-fork.",
            ));
        }
        if manifest
            .entries
            .iter()
            .any(|e| e.original == target.base && e.fingerprint.is_some())
        {
            ensure_fork_folder(rt, &session.guard, &target.base)?;
            let from = crate::ports::confine(&rt.scope, fs, &target.base)?;
            let to = crate::ports::confine(&rt.scope, fs, &retired)?;
            fs.rename(&session.guard, &from, &to)
                .map_err(|e| CoreError::io(&target.base, e))?;
            moved_base = true;
        }
        if let Some(stage) = &mut staged {
            stage.publish_entries(rt)?;
            let parent = target
                .live
                .parent()
                .ok_or_else(|| unsupported("Missing skill root"))?;
            crate::ops_update::replace_folder(
                rt,
                &session.guard,
                parent,
                Path::new(name),
                &stage.files,
                Path::new(crate::doctor::QUARANTINE_DIR_NAME),
                |folder, _| {
                    published = crate::events::fingerprint_path(fs, folder)?;
                    if published.is_none()
                        || crate::events::fingerprint_path(fs, &target.live)? != saved.fingerprint
                    {
                        return Err(CoreError::new(
                            ErrorCode::DriftConflict,
                            "The fork changed during reinstall. Retry Un-fork.",
                        ));
                    }
                    Ok(())
                },
            )?;
        } else {
            attempted_owner = true;
            target.record.set_owner(rt, ctx, name, true, &links)?;
        }
        if linked {
            let mut kept = live_files.clone();
            kept.retain(|file| file.relative != Path::new(fork_note::FORK_NOTE));
            ops::restore_write_dir(rt, &session.guard, &target.live, &kept)?;
        }
        let post = crate::events::fingerprint_path(fs, &target.live)?
            .ok_or_else(|| unsupported("The installer did not restore the skill folder"))?;
        if !fs
            .symlink_metadata(&target.live.join("SKILL.md"))
            .is_ok_and(|info| info.kind == FileKind::File)
        {
            return Err(unsupported("The installer did not restore SKILL.md"));
        }
        restore_links(rt, &session.guard, &links)?;
        let primary = crate::events::restore_backup_inverse(
            &target.live,
            saved.fingerprint.as_ref(),
            Some(&post),
        );
        let patch = crate::events::with_secondary_post(primary, &[(target.base.clone(), Ok(None))]);
        session.store.patch_inverse(&session.guard, &id, patch)?;
        replace_fork_record(rt, &session, name, target.original.as_ref(), None)?;
        Ok::<_, CoreError>(post)
    })();
    let post = match change {
        Ok(post) => post,
        Err(error) => {
            let mut recovery = Vec::new();
            if let Some(stage) = &staged {
                if let Err(e) = stage.rollback_entries(rt) {
                    recovery.push(e.text());
                }
                if let Some(expected) = published {
                    match crate::events::fingerprint_path(fs, &target.live) {
                        Ok(Some(now)) if now == expected => {
                            if let Err(e) = ops::restore_write_dir_dated(
                                rt,
                                &session.guard,
                                &target.live,
                                &live_files,
                                &live_modes,
                            ) {
                                recovery.push(e.text());
                            }
                        }
                        Ok(now) if now == saved.fingerprint => {}
                        _ => recovery
                            .push("The folder changed. Its newer contents were kept.".to_owned()),
                    }
                }
            } else if attempted_owner {
                if let Err(e) = target.record.set_owner(rt, ctx, name, false, &links) {
                    recovery.push(e.text());
                }
                if let Err(e) = ops::restore_write_dir_dated(
                    rt,
                    &session.guard,
                    &target.live,
                    &live_files,
                    &live_modes,
                ) {
                    recovery.push(e.text());
                }
                if let Err(e) = restore_links(rt, &session.guard, &links) {
                    recovery.push(e.text());
                }
            }
            if moved_base {
                let undo = (|| {
                    let from = crate::ports::confine(&rt.scope, fs, &retired)?;
                    let to = crate::ports::confine(&rt.scope, fs, &target.base)?;
                    fs.rename(&session.guard, &from, &to)
                        .map_err(|e| CoreError::io(&retired, e))
                })();
                if let Err(e) = undo {
                    recovery.push(e.text());
                }
            }
            session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, None)?;
            if recovery.is_empty() {
                session.store.patch_payload(
                    &session.guard,
                    &id,
                    serde_json::json!({crate::events::ROLLED_BACK_PAYLOAD_KEY:true}),
                )?;
                return Err(error);
            }
            let detail = format!(
                "{}. Recovery: {}. The original files are in {}.",
                error.text(),
                recovery.join(". "),
                manifest.backup_dir
            );
            return Err(error.with_detail(detail));
        }
    };
    session
        .store
        .finish(&session.guard, &id, EventStatus::Done, Some(post))?;
    if moved_base {
        ops_remove::remove_tree_best_effort(fs, &retired);
    }
    session.finish(rt, ctx);
    Ok(UnforkOutcome {
        event_id: id,
        skill: req.skill.clone(),
        owner: (!linked).then_some(target.record.origin_tool),
    })
}
