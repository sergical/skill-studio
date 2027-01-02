//! Reads one pack's git source for a remote pack check: a shallow clone
//! without files into a temp folder, then only the files of its skill
//! folders. The folder is removed after they are hashed. Git uses the user's
//! own credential helper or SSH keys; nothing is stored.
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use skill_studio_core::frontmatter::{frontmatter_fields, parse_frontmatter};
use skill_studio_core::pack::{
    skills_cli_folder_hash, PackRemote, RemoteError, RemotePack, RemoteSkill,
};
use skill_studio_core::ports::{CancelToken, ProcessSpawner, ProcessSpec};

use crate::RealFs;

const GIT_TIMEOUT_MS: u64 = 120_000;
const MAX_SKILL_DEPTH: usize = 6;

/// Folder tree IDs by path, for each URL and commit.
type CommitTrees = HashMap<(String, String), Arc<BTreeMap<String, String>>>;

/// [`PackRemote`] over the `git` command line.
pub struct GitPackRemote {
    spawner: Arc<dyn ProcessSpawner>,
    /// What [`trees_at`] read. A commit never changes, so a command that asks
    /// for the same one again does not fetch it again.
    ///
    /// [`trees_at`]: skill_studio_core::ops_fork::ForkRemote::trees_at
    pub(crate) commit_trees: Mutex<CommitTrees>,
}

impl GitPackRemote {
    /// Runs git through `spawner`.
    pub fn new(spawner: Arc<dyn ProcessSpawner>) -> Self {
        Self {
            spawner,
            commit_trees: Mutex::default(),
        }
    }

    pub(crate) fn git(
        &self,
        args: &[&str],
        cancel: &dyn CancelToken,
    ) -> Result<String, RemoteError> {
        let spec = ProcessSpec {
            program: "git".into(),
            args: args.iter().map(ToString::to_string).collect(),
            cwd: None,
            env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
            timeout_ms: GIT_TIMEOUT_MS,
            umask: None,
        };
        let output = self.spawner.run(&spec, cancel).map_err(|e| {
            match e.source.as_ref().map(std::io::Error::kind) {
                Some(std::io::ErrorKind::NotFound) => RemoteError::GitMissing,
                _ => RemoteError::Failed(e.message),
            }
        })?;
        if output.timed_out {
            let command = subcommand(args);
            return Err(RemoteError::Failed(format!("git {command} timed out")));
        }
        if output.status != Some(0) {
            return Err(
                RemoteError::from_git_stderr(&output.stderr).unwrap_or_else(|| {
                    // A checkout that loses the network says why, then ends
                    // with the file it could not fetch.
                    let lines = output.stderr.trim().lines().rev();
                    let mut lines = lines.filter(|line| !line.contains("from promisor remote"));
                    let reason = lines.next().unwrap_or("no message");
                    let command = subcommand(args);
                    RemoteError::Failed(format!("git {command} failed: {reason}"))
                }),
            );
        }
        Ok(output.stdout)
    }
}

/// The git command in `args`, after the options that come before it.
fn subcommand<'a>(args: &[&'a str]) -> &'a str {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "-C" | "-c" => {
                args.next();
            }
            option if option.starts_with('-') => {}
            command => return command,
        }
    }
    ""
}

impl PackRemote for GitPackRemote {
    fn fetch(
        &self,
        url: &str,
        git_ref: Option<&str>,
        cancel: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        let wanted = git_ref.unwrap_or("HEAD");
        if url.starts_with('-') || wanted.starts_with('-') {
            return Err(RemoteError::Failed(format!(
                "refusing git source {url} at {wanted}"
            )));
        }
        let dir =
            std::env::temp_dir().join(format!("skill-studio-pack-{}", ulid::Ulid::generate()));
        let dir_arg = dir.to_string_lossy();
        let mut args = vec![
            "clone",
            "--quiet",
            "--depth",
            "1",
            "--no-tags",
            "--filter=blob:none",
            "--no-checkout",
        ];
        if let Some(git_ref) = git_ref {
            args.extend(["--branch", git_ref]);
        }
        args.extend(["--", url, &dir_arg]);
        let result = self.git(&args, cancel).and_then(|_| {
            let git = |command: &[&str]| self.git(&[&["-C", &dir_arg], command].concat(), cancel);
            let commit = git(&["rev-parse", "HEAD", "HEAD^{tree}"])?;
            let (commit, root) = commit.trim().split_once('\n').unwrap_or_default();
            let listing = git(&["ls-tree", "-r", "-t", "-z", "--full-tree", "HEAD"])?;
            let tree = PackTree::parse(&listing, root);
            let folders = tree.skill_folders();
            // One request for all files. `git restore` with paths would
            // download each file on its own.
            let patterns: String = if tree.links_a_skill_file() {
                only_folder("")
            } else {
                folders.iter().map(|folder| only_folder(folder)).collect()
            };
            let info = dir.join(".git/info");
            std::fs::create_dir_all(&info)
                .and_then(|()| std::fs::write(info.join("sparse-checkout"), patterns))
                .map_err(|e| RemoteError::Failed(e.to_string()))?;
            if !folders.is_empty() {
                git(&[
                    "-c",
                    "core.sparseCheckout=true",
                    "-c",
                    "core.sparseCheckoutCone=false",
                    "checkout",
                    "--quiet",
                ])?;
            }
            let skills = folders
                .into_iter()
                .filter_map(|folder| {
                    let path = dir.join(folder);
                    let stem = folder.rsplit('/').next().filter(|stem| !stem.is_empty());
                    let (name, manual) = skill_header(&path, stem.unwrap_or_else(|| url_stem(url)));
                    Some(RemoteSkill {
                        dir: folder.to_string(),
                        name,
                        manual,
                        tree_hash: tree.folders.get(folder)?.clone(),
                        folder_hash: skills_cli_folder_hash(&RealFs::new(), &path).ok()?,
                    })
                })
                .collect();
            Ok(RemotePack {
                commit: commit.to_string(),
                skills,
                subagents: tree.subagents(),
            })
        });
        let _ = std::fs::remove_dir_all(&dir);
        result
    }
}

/// The folders and files of one commit.
pub(crate) struct PackTree {
    /// Each folder's git tree SHA by its `/`-separated path, `""` for the
    /// root: the hash GitHub reports and the skills CLI records as
    /// `skillFolderHash`, committed junk files included.
    pub(crate) folders: BTreeMap<String, String>,
    files: Vec<String>,
    links: Vec<String>,
}

impl PackTree {
    /// Reads `git ls-tree -r -t -z`.
    pub(crate) fn parse(listing: &str, root: &str) -> Self {
        let mut folders = BTreeMap::from([(String::new(), root.to_string())]);
        let (mut files, mut links) = (Vec::new(), Vec::new());
        for (meta, path) in listing.split('\0').filter_map(|row| row.split_once('\t')) {
            let meta: Vec<&str> = meta.split_whitespace().collect();
            match meta[..] {
                [_, "tree", hash] => {
                    folders.insert(path.to_string(), hash.to_string());
                }
                ["120000", "blob", _] => links.push(path.to_string()),
                [_, "blob", _] => files.push(path.to_string()),
                _ => {}
            }
        }
        Self {
            folders,
            files,
            links,
        }
    }

    /// Some `SKILL.md` is a link, so its text can be anywhere in the commit.
    fn links_a_skill_file(&self) -> bool {
        self.links.iter().any(|link| link.ends_with("SKILL.md"))
    }

    /// Every folder with a `SKILL.md`, in path order. One inside another
    /// skill's folder belongs to that skill.
    fn skill_folders(&self) -> Vec<&str> {
        let mut folders: Vec<&str> = self
            .files
            .iter()
            .chain(&self.links)
            .filter_map(|file| match file.rsplit_once('/') {
                Some((folder, "SKILL.md")) => Some(folder),
                None if file == "SKILL.md" => Some(""),
                _ => None,
            })
            .filter(|folder| {
                folder.is_empty()
                    || folder.split('/').count() <= MAX_SKILL_DEPTH
                        && !folder.split('/').any(|part| part == "node_modules")
            })
            .collect();
        folders.sort_by(|a, b| a.split('/').cmp(b.split('/')));
        let mut outer: Vec<&str> = Vec::new();
        for folder in folders {
            let inside = outer.last().is_some_and(|last| {
                last.is_empty()
                    || folder
                        .strip_prefix(last)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
            if !inside {
                outer.push(folder);
            }
        }
        outer
    }

    /// The names of the subagent files in the root `agents/` folder, sorted,
    /// without `.md`.
    fn subagents(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .files
            .iter()
            .filter_map(|file| file.strip_prefix("agents/")?.strip_suffix(".md"))
            .filter(|name| !name.contains('/') && !name.eq_ignore_ascii_case("readme"))
            .map(String::from)
            .collect();
        names.sort();
        names
    }
}

/// The sparse-checkout line for one folder and all below it.
fn only_folder(folder: &str) -> String {
    if folder.is_empty() {
        return "/*\n".to_string();
    }
    let mut pattern = String::from("/");
    for letter in folder.chars() {
        if matches!(letter, '\\' | '*' | '?' | '[') {
            pattern.push('\\');
        }
        pattern.push(letter);
    }
    pattern + "/\n"
}

fn url_stem(url: &str) -> &str {
    let tail = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(url);
    tail.strip_suffix(".git").unwrap_or(tail)
}

/// Read the name and invocation setting from the same checkout.
fn skill_header(dir: &Path, folder: &str) -> (String, Option<bool>) {
    let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) else {
        return (folder.to_owned(), None);
    };
    let parsed = parse_frontmatter(&text);
    let header = parsed.as_frontmatter();
    let name = match header {
        Some(header) => header.name.clone(),
        None => frontmatter_fields(&text).remove("name"),
    }
    .filter(|name| !name.trim().is_empty())
    .unwrap_or_else(|| folder.to_owned());
    let manual = header.map(|header| header.disable_model_invocation.unwrap_or(false));
    (name, manual)
}
