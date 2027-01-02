//! Read a local fork's merge base and new upstream from the same Git transport as Packs.
use std::collections::BTreeSet;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::dto::InstallFile;
use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::ops_fork::{ForkRemote, ForkRevision, ForkTree};
use skill_studio_core::pack::skills_cli_folder_hash;
use skill_studio_core::ports::{CancelToken, ScopeFs};

use crate::pack_remote::PackTree;
use crate::{GitPackRemote, RealFs};

struct Checkout(PathBuf);

/// The object ID in `listed`, the type and ID that `git ls-tree` gives for one
/// path. Empty when the commit has no folder there.
fn tree_id(listed: &str) -> String {
    listed
        .trim()
        .strip_prefix("tree ")
        .unwrap_or_default()
        .to_owned()
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn invalid(message: &str) -> CoreError {
    CoreError::new(ErrorCode::InvalidRequest, message)
}

fn relative(path: &str) -> bool {
    Path::new(path)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

impl GitPackRemote {
    /// Runs one git command in `checkout`, a clone of `url`.
    fn git_in(
        &self,
        checkout: &Checkout,
        url: &str,
        command: &[&str],
        cancel: &dyn CancelToken,
    ) -> Result<String, CoreError> {
        let directory = checkout.0.to_string_lossy();
        let mut args = vec!["-C", directory.as_ref()];
        args.extend_from_slice(command);
        self.git(&args, cancel)
            .map_err(|e| CoreError::new(ErrorCode::ExecutionFailed, e.text(url)))
    }

    /// Fetches `reference` of `url` without file contents into a new
    /// temporary clone, and gives the commit it names.
    fn fetch_commit(
        &self,
        url: &str,
        reference: &str,
        with_history: bool,
        cancel: &dyn CancelToken,
    ) -> Result<(Checkout, String), CoreError> {
        if !(url.starts_with("https://")
            || url.starts_with("http://")
            || url.starts_with("ssh://")
            || url.starts_with("git://")
            || url.starts_with("git@"))
            || reference.starts_with('-')
            || reference.is_empty()
        {
            return Err(invalid("Invalid Git source, skill folder, or ref"));
        }
        let temporary =
            std::env::temp_dir().join(format!("skill-studio-fork-{}", ulid::Ulid::generate()));
        // The repository can be private, and `/tmp` is open to everyone.
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&temporary)
            .map_err(|e| CoreError::io(&temporary, e))?;
        let checkout = Checkout(temporary);
        let git = |command: &[&str]| self.git_in(&checkout, url, command, cancel);
        git(&["init", "--quiet"])?;
        git(&["remote", "add", "origin", url])?;
        git(&["config", "remote.origin.promisor", "true"])?;
        git(&["config", "remote.origin.partialclonefilter", "blob:none"])?;
        let mut args = vec!["fetch", "--quiet", "--no-tags", "--filter=blob:none"];
        if !with_history {
            args.extend(["--depth", "1"]);
        }
        args.extend(["origin", reference]);
        git(&args)?;
        let commit = git(&["rev-parse", "FETCH_HEAD^{commit}"])?
            .trim()
            .to_owned();
        Ok((checkout, commit))
    }

    /// Downloads every file in `listing`, the answer of `git ls-tree -r -z`,
    /// in one request. `git restore` would ask for each missing file on its
    /// own.
    fn fetch_files(
        &self,
        checkout: &Checkout,
        url: &str,
        listing: &str,
        cancel: &dyn CancelToken,
    ) -> Result<(), CoreError> {
        let blobs: BTreeSet<&str> = listing
            .split('\0')
            .filter_map(|entry| {
                let mut fields = entry.split_once('\t')?.0.split(' ').skip(1);
                (fields.next() == Some("blob")).then(|| fields.next())?
            })
            .collect();
        // The options git itself uses to fetch a missing file.
        let mut args = vec![
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--recurse-submodules=no",
            "--filter=blob:none",
            "origin",
        ];
        args.extend(blobs);
        self.git_in(checkout, url, &args, cancel).map(|_| ())
    }

    fn fetch_tree(
        &self,
        url: &str,
        path: &str,
        revision: ForkRevision<'_>,
        cancel: &dyn CancelToken,
        tree_only: bool,
    ) -> Result<ForkTree, CoreError> {
        let path = if path == "." { "" } else { path };
        let reference = match revision {
            ForkRevision::Commit(sha) => sha,
            ForkRevision::Latest { reference, .. } | ForkRevision::Installed { reference, .. } => {
                reference.unwrap_or("HEAD")
            }
        };
        if !relative(path) {
            return Err(invalid("Invalid Git source, skill folder, or ref"));
        }
        let with_history = matches!(revision, ForkRevision::Installed { .. });
        let (checkout, mut commit) = self.fetch_commit(url, reference, with_history, cancel)?;
        let git = |command: &[&str]| self.git_in(&checkout, url, command, cancel);
        if let ForkRevision::Installed { updated_at, .. } = revision {
            if !updated_at.is_empty() {
                let until = format!("--before={updated_at}");
                let at_install = git(&["rev-list", "-1", &until, &commit])?;
                if !at_install.trim().is_empty() {
                    at_install.trim().clone_into(&mut commit);
                }
            }
        }
        let tree = format!("{commit}:{path}");
        if tree_only && !path.is_empty() {
            let listed = git(&[
                "--literal-pathspecs",
                "ls-tree",
                "--format=%(objecttype) %(objectname)",
                &commit,
                "--",
                path,
            ])?;
            return Ok(ForkTree {
                commit,
                tree_id: tree_id(&listed),
                files: Vec::new(),
            });
        }
        if !git(&["cat-file", "-t", &tree]).is_ok_and(|kind| kind.trim() == "tree") {
            let short = commit.get(..7).unwrap_or(&commit);
            return Err(invalid(&format!("{url} has no folder {path} at {short}")));
        }
        let tree_id = git(&["rev-parse", &tree])?.trim().to_owned();
        let unchanged = matches!(revision, ForkRevision::Latest { since, since_tree, .. }
            if since == commit || since_tree == tree_id);
        if tree_only || unchanged {
            return Ok(ForkTree {
                commit,
                tree_id,
                files: Vec::new(),
            });
        }
        let listing = git(&["ls-tree", "-r", "-z", &tree])?;
        self.fetch_files(&checkout, url, &listing, cancel)?;
        let selected = if path.is_empty() { "." } else { path };
        git(&[
            "--literal-pathspecs",
            "restore",
            "--source",
            &commit,
            "--worktree",
            "--",
            selected,
        ])?;
        let skill = checkout.0.join(path);
        let fs = RealFs::new();
        if let ForkRevision::Installed { folder_hash, .. } = revision {
            if tree_id != folder_hash && skills_cli_folder_hash(&fs, &skill)? != folder_hash {
                return Err(CoreError::new(ErrorCode::DriftConflict,
                    "The upstream tree does not match the recorded install. Your local edits are still in place."));
            }
        }
        let mut files = Vec::new();
        for entry in listing.split('\0').filter(|entry| !entry.is_empty()) {
            let (metadata, name) = entry
                .split_once('\t')
                .ok_or_else(|| invalid("Invalid Git tree entry"))?;
            let mode = match metadata.split_whitespace().next() {
                Some("100644") => 0o644,
                Some("100755") => 0o755,
                _ => continue,
            };
            if !relative(name) || name.is_empty() {
                return Err(invalid("Invalid path in upstream skill"));
            }
            let file = skill.join(name);
            files.push(InstallFile {
                relative_path: PathBuf::from(name),
                contents: fs
                    .read_capped(&file, 64 * 1024 * 1024)
                    .map_err(|e| CoreError::io(&file, e))?,
                mode: Some(mode),
            });
        }
        if !files
            .iter()
            .any(|f| f.relative_path == Path::new("SKILL.md"))
        {
            return Err(invalid("The upstream folder has no SKILL.md"));
        }
        Ok(ForkTree {
            commit,
            files,
            tree_id,
        })
    }
}

impl ForkRemote for GitPackRemote {
    fn fetch_dir(
        &self,
        url: &str,
        path: &str,
        revision: ForkRevision<'_>,
        cancel: &dyn CancelToken,
    ) -> Result<ForkTree, CoreError> {
        self.fetch_tree(url, path, revision, cancel, false)
    }
    fn tree_at(
        &self,
        url: &str,
        path: &str,
        revision: &str,
        cancel: &dyn CancelToken,
    ) -> Result<String, CoreError> {
        self.fetch_tree(url, path, ForkRevision::Commit(revision), cancel, true)
            .map(|snapshot| snapshot.tree_id)
    }
    fn trees_at(
        &self,
        url: &str,
        paths: &[&str],
        revision: &str,
        cancel: &dyn CancelToken,
    ) -> Result<Vec<String>, CoreError> {
        let key = (url.to_owned(), revision.to_owned());
        let known = self.commit_trees.lock().ok();
        let known = known.and_then(|known| known.get(&key).cloned());
        let folders = if let Some(folders) = known {
            folders
        } else {
            let (checkout, commit) = self.fetch_commit(url, revision, false, cancel)?;
            let git = |command: &[&str]| self.git_in(&checkout, url, command, cancel);
            let root = git(&["rev-parse", &format!("{commit}^{{tree}}")])?;
            let listing = git(&["ls-tree", "-r", "-t", "-z", "--full-tree", &commit])?;
            let folders = Arc::new(PackTree::parse(&listing, root.trim()).folders);
            if let (true, Ok(mut known)) = (commit == revision, self.commit_trees.lock()) {
                known.insert(key, folders.clone());
            }
            folders
        };
        let id = |path: &&str| {
            let path = path.trim_end_matches('/');
            folders.get(if path == "." { "" } else { path }).cloned()
        };
        Ok(paths
            .iter()
            .map(|path| id(path).unwrap_or_default())
            .collect())
    }
}

/// Binds Git to this runtime's process runner.
pub fn with_remotes(
    mut rt: skill_studio_core::ports::Runtime,
) -> skill_studio_core::ports::Runtime {
    if let Some(spawner) = rt.ports.spawner.clone() {
        let git = Arc::new(GitPackRemote::new(spawner));
        rt.fork_remote = Some(git.clone());
        rt.pack_remote = Some(git);
    }
    rt
}

/// Fork one skill through the shared core using this runtime's Git credentials.
pub fn fork(
    rt: &skill_studio_core::ports::Runtime,
    ctx: &skill_studio_core::ports::OpContext,
    request: &skill_studio_core::ops_fork::ForkFromRequest,
) -> Result<skill_studio_core::ops_fork::ForkOutcome, CoreError> {
    let spawner =
        rt.ports.spawner.clone().ok_or_else(|| {
            CoreError::new(ErrorCode::Unsupported, "Git is unavailable on this host")
        })?;
    skill_studio_core::ops_fork::fork(rt, ctx, request, &GitPackRemote::new(spawner))
}
