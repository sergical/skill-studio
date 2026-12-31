//! The agent skills folders skills CLI 1.12.2 clears on `npx skills remove <name>`.
//!
//! The CLI deletes `<agent skills folder>/<name>` for every agent it knows, installed or not.
//! `ops::remove` backs up each of these before the CLI runs, so Undo can bring back a folder or
//! link Skill Studio does not scan.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha512};

use crate::identity::RootScope;
use crate::ports::{FileKind, OpContext, ProcessSpec, Runtime};

/// Pinned CLI whose install, update, and removal behavior this crate supports.
///
/// To change it, set the version in `crates/skill-studio-host/skills-cli/package.json` too and
/// run `npm install --package-lock-only --ignore-scripts` there; a host test compares them.
pub const SKILLS_CLI_PACKAGE: &str = "skills@1.12.2";

/// The oldest Node.js (major, minor) [`SKILLS_CLI_PACKAGE`] declares it runs on.
pub const SKILLS_CLI_MIN_NODE: (u32, u32) = (22, 20);

/// Whether the skills CLI supports this Node.js. `version` is what `node --version` prints, such
/// as `v22.20.0`; `None` when it is not a version.
pub fn node_runs_skills_cli(version: &str) -> Option<bool> {
    let mut parts = version.trim().trim_start_matches('v').split('.');
    let found = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    Some(found >= SKILLS_CLI_MIN_NODE)
}

/// The skills CLI's entry file inside an npm install folder.
pub const SKILLS_CLI_ENTRY: &str = "node_modules/skills/bin/cli.mjs";

/// The skills CLI's compiled code, which the entry file loads.
const SKILLS_CLI_CODE: &str = "node_modules/skills/dist/cli.mjs";

/// Where Skill Studio keeps its own copy of [`SKILLS_CLI_PACKAGE`]. The host builds the copy
/// next to this folder and renames it into place, so a folder at this path is complete.
pub fn own_skills_cli_dir(data_root: &Path) -> PathBuf {
    data_root.join("skills-cli").join(SKILLS_CLI_PACKAGE)
}

/// How often npm asks the registry again after a request failed. Before `npx` starts a tool it
/// asks the registry about the package, also when its cache holds the package. npm reads that
/// cache only once it has given up, and by default it first asks twice more, 10 and 60 seconds
/// later: with no internet every `npx` call took 70 seconds longer. A package that is not in the
/// cache needs the registry, so the first download gets no second try.
pub(crate) const NPX_REGISTRY_RETRIES: (&str, &str) = ("npm_config_fetch_retries", "0");

/// Makes npm read its cache instead of asking the registry. With the retries off, `npx` still
/// asks once, and on a network that takes the connection and never answers that one question
/// waits until the tool's time limit. Set only when [`npx_holds_skills_cli`]: npm then never
/// asks again about a package it has a listing of, so a newer pin than that listing would fail
/// with "No matching version".
const NPX_CACHE_FIRST: (&str, &str) = ("npm_config_prefer_offline", "true");

/// The process that runs an owner tool. `args` start with [`SKILLS_CLI_PACKAGE`] for the skills
/// CLI, or are dotagents' own `npx` arguments. `npx` costs about half a second before the tool
/// starts, so the skills CLI runs from Skill Studio's own copy when there is one. The choice is
/// made here, before the tool runs; a failed run is never repeated the other way.
pub(crate) fn owner_tool_process(
    rt: &Runtime,
    ctx: &OpContext,
    mut args: Vec<String>,
    cwd: Option<PathBuf>,
) -> ProcessSpec {
    let mut program = "npx".to_string();
    let mut env = cli_environment(&rt.scope);
    let skills_cli = args.first().is_some_and(|arg| arg == SKILLS_CLI_PACKAGE);
    if let Some((node, entry)) = skills_cli.then(|| own_skills_cli(rt)).flatten() {
        program = node.display().to_string();
        args[0] = entry.display().to_string();
    } else {
        let cache_first = (skills_cli && npx_holds_skills_cli(rt)).then_some(NPX_CACHE_FIRST);
        for (name, value) in std::iter::once(NPX_REGISTRY_RETRIES).chain(cache_first) {
            env.push((name.to_string(), value.to_string()));
        }
    }
    let mut spec = ProcessSpec {
        program,
        args,
        cwd,
        env,
        timeout_ms: 120_000,
    };
    prefer_cached_dotagents(rt, ctx, &mut spec);
    spec
}

/// Whether `npx` already installed exactly [`SKILLS_CLI_PACKAGE`], so it can start the tool
/// without the registry. npm keeps what `npx <package>` installed in its cache, in `_npx/<first
/// 16 hex digits of the SHA-512 of "<package>">` (`libnpmexec`), so that folder holds no other
/// version. Should npm name the folder another way, this is false and `npx` asks the registry
/// as before. Only npm's default cache folder is read; `--home` points npm at it too.
fn npx_holds_skills_cli(rt: &Runtime) -> bool {
    let entry = rt
        .scope
        .home
        .lexical
        .join(npx_dir(SKILLS_CLI_PACKAGE))
        .join(SKILLS_CLI_ENTRY);
    (rt.ports.fs.symlink_metadata(&entry)).is_ok_and(|facts| facts.kind == FileKind::File)
}

fn npx_dir(package: &str) -> PathBuf {
    let folder = Sha512::digest(package)
        .iter()
        .take(8)
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    Path::new(".npm/_npx").join(folder)
}

const DOTAGENTS: &str = "@sentry/dotagents";

/// `npx -y @sentry/dotagents` checks for updates even on a warm cache. Time out
/// only the read-only lookup. Once npx starts it may already be writing files.
pub(crate) fn prefer_cached_dotagents(rt: &Runtime, ctx: &OpContext, spec: &mut ProcessSpec) {
    if !matches!(spec.args.as_slice(), [yes, package, ..] if yes == "-y" && package == DOTAGENTS)
        || rt.ports.fs.is_dry_run()
    {
        return;
    }
    if let Some(source) = installed_dotagents(rt, ctx, spec) {
        // Use npm's installed bin, in the original working directory. Even an
        // offline package lookup could reinstall from an older cached listing.
        spec.args.splice(
            ..2,
            [
                "--offline".into(),
                "--no".into(),
                match source {
                    DotagentsBin::Global => "--".into(),
                    DotagentsBin::Cached(dir) => format!("--prefix={}", dir.display()),
                },
                "dotagents".into(),
            ],
        );
    }
}

enum DotagentsBin {
    Global,
    Cached(PathBuf),
}

fn cached_dotagents(rt: &Runtime) -> Option<(PathBuf, semver::Version)> {
    let fs = rt.ports.fs.as_ref();
    let relative = npx_dir(DOTAGENTS);
    let dir = rt.scope.home.lexical.join(&relative);
    let modules = dir.join("node_modules");
    let package = modules.join(DOTAGENTS);
    let expected = rt
        .scope
        .home
        .canonical
        .join(relative)
        .join("node_modules")
        .join(DOTAGENTS);
    let bin = fs.canonicalize(&modules.join(".bin/dotagents")).ok()?;
    let manifest = package.join("package.json");
    if !bin.starts_with(&expected)
        || fs.symlink_metadata(&bin).ok()?.kind != FileKind::File
        || fs.canonicalize(&manifest).ok()? != expected.join("package.json")
    {
        return None;
    }
    let bytes = fs.read_capped(&manifest, 64 * 1024).ok()?;
    let manifest: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if manifest["name"] != DOTAGENTS {
        return None;
    }
    let installed = semver::Version::parse(manifest["version"].as_str()?).ok()?;
    Some((dir, installed))
}

fn installed_dotagents(rt: &Runtime, ctx: &OpContext, spec: &ProcessSpec) -> Option<DotagentsBin> {
    let (dir, installed) = cached_dotagents(rt)?;
    let fs = rt.ports.fs.as_ref();
    let spawner = rt.ports.spawner.as_ref()?;
    let npm = |args: &[&str]| {
        spawner
            .run(
                &ProcessSpec {
                    program: "npm".into(),
                    args: args.iter().map(|s| (*s).to_string()).collect(),
                    cwd: spec.cwd.clone(),
                    env: spec.env.clone(),
                    timeout_ms: 3_000,
                },
                ctx.cancel.as_ref(),
            )
            .ok()
    };
    // A bare package name lets npx use the project dependency first, even
    // for a global skill when the caller is inside a project. Keep that
    // command intact. Ask npm for its root only if a parent has the package.
    let cwd = fs
        .canonicalize(spec.cwd.as_deref().unwrap_or(Path::new(".")))
        .ok()?;
    let local = "node_modules/@sentry/dotagents/package.json";
    if fs.symlink_metadata(&cwd.join(local)).is_ok() {
        return None;
    }
    if fs.ancestor_holds(&cwd, local).ok()? {
        let root = npm(&["root", "--workspaces=false"])?;
        if root.status != Some(0)
            || fs
                .symlink_metadata(&Path::new(root.stdout.trim()).join(DOTAGENTS))
                .is_ok()
        {
            return None;
        }
    }

    // Read the active cache and global prefix together, under npx's config.
    let config = npm(&["config", "get", "cache", "prefix", "--workspaces=false"])?;
    let setting = |key: &str| {
        config
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix(key))
    };
    if config.status != Some(0)
        || Path::new(setting("cache=")?) != rt.scope.home.lexical.join(".npm")
    {
        return None;
    }
    // npm looks up the scoped name online before trying the global bin.
    // Request that bin offline only if it belongs to the scoped package
    // and no unrelated local command could shadow it.
    let prefix = Path::new(setting("prefix=")?);
    let global = fs.canonicalize(&prefix.join("bin/dotagents"));
    let package = fs.canonicalize(&prefix.join("lib/node_modules").join(DOTAGENTS));
    if matches!((global, package), (Ok(bin), Ok(pkg)) if bin.starts_with(&pkg)) {
        if fs
            .ancestor_holds(&cwd, "node_modules/.bin/dotagents")
            .ok()?
        {
            return None;
        }
        return Some(DotagentsBin::Global);
    }
    let latest = npm(&[
        "view",
        DOTAGENTS,
        "version",
        "--prefer-online",
        "--json",
        "--workspaces=false",
    ])?;
    if latest.timed_out {
        return Some(DotagentsBin::Cached(dir));
    }
    let reply: serde_json::Value = serde_json::from_str(&latest.stdout).ok()?;
    if latest.status == Some(0) {
        // npm 11 returns a string, npm 12 a one-element array.
        let version = match reply.as_array().map(Vec::as_slice) {
            Some([only]) => only,
            _ => &reply,
        };
        let available = semver::Version::parse(version.as_str()?).ok()?;
        if available.cmp_precedence(&installed).is_gt() {
            return None;
        }
    } else {
        // Respect errors such as a registry refusing access to the package.
        let code = reply["error"]["code"].as_str()?;
        if code != "ENOTCACHED" && !crate::ops_update::NPM_NO_CONNECTION.contains(&code) {
            return None;
        }
    }
    Some(DotagentsBin::Cached(dir))
}

/// `node` and the entry file of Skill Studio's own skills CLI. `None` in a dry run, which only
/// names the command to the user.
fn own_skills_cli(rt: &Runtime) -> Option<(PathBuf, PathBuf)> {
    let fs = rt.ports.fs.as_ref();
    let copy = own_skills_cli_dir(rt.scope.data_root.as_deref()?);
    let entry = copy.join(SKILLS_CLI_ENTRY);
    let is_file = |path: &Path| {
        fs.symlink_metadata(path)
            .is_ok_and(|facts| facts.kind == FileKind::File)
    };
    if fs.is_dry_run() || !is_file(&entry) || !is_file(&copy.join(SKILLS_CLI_CODE)) {
        return None;
    }
    let node = rt.ports.tools.as_ref()?.find_binary("node")?;
    Some((node, entry))
}

/// The folders, relative to the home, where skills CLI 1.12.2 keeps a copy or link of its own
/// for an agent that does not read `~/.agents/skills` (`AGENT_SPECS` in
/// `dist/_chunks/discovery.mjs`). A removal deletes `<folder>/<name>` in each, and an update
/// of an install by copy rewrites a copy there ([`cli_update_targets`]). Folders the CLI reads
/// from an env var (see [`cli_env_pins`]) are listed at their default location: the env we
/// hand the CLI pins them there. It picks one `OpenClaw` home by which of the three exists.
const GLOBAL_FOLDERS: &[&str] = &[
    ".adal/skills",
    ".aider-desk/skills",
    ".astrbot/data/skills",
    ".bob/skills",
    ".claude/skills",
    ".codeartsdoer/skills",
    ".codebuddy/skills",
    ".codemaker/skills",
    ".continue/skills",
    ".gemini/config/skills",
    ".hermes/skills",
    ".inferencesh/skills",
    ".kode/skills",
    ".lingma/skills",
    ".moxby/skills",
    ".neovate/skills",
    ".ona/skills",
    ".openclaw/skills",
    ".clawdbot/skills",
    ".moltbot/skills",
    ".snowflake/cortex/skills",
    ".terramind/skills",
    ".tinycloud/skills",
    ".trae/skills",
    ".trae-cn/skills",
];

/// [`GLOBAL_FOLDERS`] for a project, relative to it, with the shared folder.
const PROJECT_FOLDERS: &[&str] = &[
    ".adal/skills",
    ".agents/skills",
    ".aider-desk/skills",
    ".bob/skills",
    ".claude/skills",
    ".codeartsdoer/skills",
    ".codebuddy/skills",
    ".codemaker/skills",
    ".continue/skills",
    ".forge/skills",
    ".inferencesh/skills",
    ".jazz/skills",
    ".kode/skills",
    ".lingma/skills",
    ".moxby/skills",
    ".neovate/skills",
    ".terramind/skills",
    ".tinycloud/skills",
    ".trae/skills",
    "agent/skills",
    "data/skills",
];

/// The folders, relative to the home, of agents that now read the shared folder
/// (`legacyGlobalSkillsDirs`). A removal or an update deletes `<folder>/<name>` in each only
/// when it is a link to the shared copy; a real folder or another link stays.
/// `.config/agents` and `.gemini/config` are here for Amp, Replit and the Antigravity CLI; a
/// removal also clears them whole, for other agents.
const GLOBAL_LINK_FOLDERS: &[&str] = &[
    ".augment/skills",
    ".autohand/skills",
    ".cline/skills",
    ".codeium/windsurf/skills",
    ".codestudio/skills",
    ".codex/skills",
    ".commandcode/skills",
    ".config/agents/skills",
    ".config/crush/skills",
    ".config/devin/skills",
    ".config/goose/skills",
    ".config/kimchi/harness/skills",
    ".config/opencode/skills",
    ".copilot/skills",
    ".cursor/skills",
    ".deepagents/agent/skills",
    ".factory/skills",
    ".firebender/skills",
    ".forge/skills",
    ".gemini/config/skills",
    ".gemini/skills",
    ".grok/skills",
    ".jazz/skills",
    ".junie/skills",
    ".kilo/skills",
    ".kilocode/skills",
    ".kiro/skills",
    ".mcpjam/skills",
    ".minimax/skills",
    ".mux/skills",
    ".openhands/skills",
    ".pi/agent/skills",
    ".pochi/skills",
    ".posit/assistant/skills",
    ".qoder-cn/skills",
    ".qoder/skills",
    ".qwen/skills",
    ".reasonix/skills",
    ".roo/skills",
    ".rovodev/skills",
    ".tabnine/agent/skills",
    ".vibe/skills",
    ".zcode/skills",
    ".zencoder/skills",
];

/// [`GLOBAL_LINK_FOLDERS`] for a project, relative to it (`legacySkillsDirs`).
const PROJECT_LINK_FOLDERS: &[&str] = &[
    ".augment/skills",
    ".autohand/skills",
    ".cline/skills",
    ".codestudio/skills",
    ".codex/skills",
    ".commandcode/skills",
    ".cortex/skills",
    ".crush/skills",
    ".devin/skills",
    ".factory/skills",
    ".github/skills",
    ".goose/skills",
    ".grok/skills",
    ".hermes/skills",
    ".junie/skills",
    ".kilo/skills",
    ".kilocode/skills",
    ".kimchi/skills",
    ".kiro/skills",
    ".mcpjam/skills",
    ".minimax/skills",
    ".mux/skills",
    ".ona/skills",
    ".opencode/skills",
    ".openhands/skills",
    ".pi/skills",
    ".pochi/skills",
    ".posit/assistant/skills",
    ".qoder/skills",
    ".qwen/skills",
    ".reasonix/skills",
    ".roo/skills",
    ".rovodev/skills",
    ".tabnine/agent/skills",
    ".vibe/skills",
    ".windsurf/skills",
    ".zcode/skills",
    ".zencoder/skills",
];

/// Whether `path` is in an `OpenClaw` home the CLI does not pick, so leaves alone: it picks the
/// first of these that exists.
pub(crate) fn in_unpicked_openclaw_home(
    fs: &dyn crate::ports::ScopeFs,
    home: &Path,
    path: &Path,
) -> bool {
    [".openclaw", ".clawdbot", ".moltbot"]
        .map(|name| home.join(name))
        .iter()
        .skip_while(|folder| fs.canonicalize(folder).is_err())
        .skip(1)
        .any(|folder| path.starts_with(folder))
}

/// The env vars skills CLI 1.12.2 reads agent skills folders from, each set to the folder this
/// table assumes: the default under `home`, and Codex's own directory as the adapter resolved
/// it (`codex_home`). `ops::remove` hands these to the CLI, replacing whatever the process
/// inherited, so a `VIBE_HOME` or `XDG_CONFIG_HOME` the user set cannot send the CLI's
/// `rm -rf` to a folder that was not backed up.
pub fn cli_env_pins(home: &Path, codex_home: &Path) -> Vec<(String, String)> {
    [
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("CODEX_HOME", codex_home.to_path_buf()),
        ("CLAUDE_CONFIG_DIR", home.join(".claude")),
        ("VIBE_HOME", home.join(".vibe")),
        ("HERMES_HOME", home.join(".hermes")),
        ("AUTOHAND_HOME", home.join(".autohand")),
        ("GROK_HOME", home.join(".grok")),
        ("REASONIX_HOME", home.join(".reasonix")),
        ("SARVAM_HOME", home.join(".sarvam")),
        ("QWEN_HOME", home.join(".qwen")),
        // Empty means unset: the CLI then picks the OpenClaw home that exists.
        ("OPENCLAW_HOME", PathBuf::new()),
        ("OPENCLAW_STATE_DIR", PathBuf::new()),
        // A `skills` config file can change the scope, skip the lock file or drop agents, so a
        // run would not do what the user chose here.
        ("SKILLS_NO_CONFIG", PathBuf::from("1")),
    ]
    .into_iter()
    .map(|(name, folder)| (name.to_string(), folder.display().to_string()))
    .collect()
}

/// Pins installer and lock paths to the runtime scope for both skills and dotagents.
pub(crate) fn cli_environment(scope: &crate::scope::NormalizedScope) -> Vec<(String, String)> {
    let home = &scope.home.lexical;
    let mut env = cli_env_pins(home, &scope.codex_home);
    for (name, relative) in [
        ("CLAUDE_CONFIG_DIR", ".claude"),
        ("PI_CODING_AGENT_DIR", ".pi/agent"),
        ("GROK_HOME", ".grok"),
    ] {
        env.retain(|(key, _)| key != name);
        env.push((
            name.into(),
            scope
                .global_root_path(Path::new(relative))
                .display()
                .to_string(),
        ));
    }
    env.extend([
        ("HOME".to_string(), home.display().to_string()),
        (
            "COPILOT_HOME".to_string(),
            scope.copilot_home().display().to_string(),
        ),
        (
            "DOTAGENTS_HOME".to_string(),
            home.join(".agents").display().to_string(),
        ),
        (
            "XDG_STATE_HOME".to_string(),
            crate::lock_file::skills_cli_state_home(scope),
        ),
    ]);
    env
}

/// `scope`'s root joined with each of `global` or `project`, and `name`.
fn skill_paths(
    home: &Path,
    scope: &RootScope,
    (global, project): (&[&str], &[&str]),
    name: &str,
) -> Vec<PathBuf> {
    let (root, folders) = match scope {
        RootScope::Global => (home, global),
        RootScope::Project(path) => (path.0.as_path(), project),
    };
    folders
        .iter()
        .map(|folder| root.join(folder).join(name))
        .collect()
}

/// Every `<agent skills folder>/<name>` the CLI deletes for a removal in `scope`, whatever is
/// there. `name` must be the CLI's sanitized folder name.
pub fn cli_removal_targets(home: &Path, scope: &RootScope, name: &str) -> Vec<PathBuf> {
    let mut targets = skill_paths(home, scope, (GLOBAL_FOLDERS, PROJECT_FOLDERS), name);
    if matches!(scope, RootScope::Global) {
        // The shared folder, and the `universal` agent's own.
        for folder in [".agents/skills", ".config/agents/skills"] {
            targets.push(home.join(folder).join(name));
        }
    }
    targets
}

/// Every `<agent skills folder>/<name>` the CLI deletes for a removal in `scope` only when it
/// is a link to the shared copy.
pub fn cli_unlink_targets(home: &Path, scope: &RootScope, name: &str) -> Vec<PathBuf> {
    let folders = (GLOBAL_LINK_FOLDERS, PROJECT_LINK_FOLDERS);
    skill_paths(home, scope, folders, name)
}

/// The one CLI version whose `update` leaves agents' own copies of a linked install alone
/// ([`updates_the_shared_copy_alone`]). 1.13.0 and 1.13.1 write them again, so under another
/// pin every folder is listed until that version's rule is read.
const UPDATE_KEEPS_OWN_COPIES_IN: &str = "skills@1.12.2";

/// Eve's folder in a project, relative to it. Eve keeps a copy of its own, which an update
/// writes also when the install is by link.
const PROJECT_OWN_COPY_FOLDERS: &[&str] = &["agent/skills"];

/// Every `<agent skills folder>/<name>` `npx skills update` can write in `scope`, besides the
/// shared copy of a global update. A project update also writes the Eve subagents that the
/// skill's `skills-lock.json` row names. An update of an install by link writes no other
/// agent's folder: a real copy there stays as it is.
pub(crate) fn cli_update_targets(
    fs: &dyn crate::ports::ScopeFs,
    runtime_scope: &crate::scope::NormalizedScope,
    scope: &RootScope,
    name: &str,
) -> Vec<PathBuf> {
    let home = &runtime_scope.home.lexical;
    let rows = lock_rows(fs, runtime_scope, scope, name);
    let shared_alone = updates_the_shared_copy_alone(fs, home, scope, name, &rows);
    match scope {
        RootScope::Global if shared_alone => Vec::new(),
        RootScope::Global => GLOBAL_FOLDERS
            .iter()
            .map(|folder| runtime_scope.global_root_path(Path::new(folder)).join(name))
            .collect(),
        RootScope::Project(project) => {
            let folders = if shared_alone {
                PROJECT_OWN_COPY_FOLDERS
            } else {
                PROJECT_FOLDERS
            };
            folders
                .iter()
                .map(|folder| project.0.join(folder))
                .chain(recorded_eve_subagent_folders(&project.0, &rows))
                .map(|folder| folder.join(name))
                .collect()
        }
    }
}

/// The rows for the skill in the folder `name` in the lock the CLI reads for an update in
/// `scope`. A lock that cannot be read gives none: the CLI then refuses to update.
fn lock_rows(
    fs: &dyn crate::ports::ScopeFs,
    runtime_scope: &crate::scope::NormalizedScope,
    scope: &RootScope,
    name: &str,
) -> Vec<serde_json::Value> {
    use crate::{lock_file, ops_remove::cli_sanitize_name};
    let lock = match scope {
        RootScope::Global => lock_file::global_lock_file_path(runtime_scope),
        RootScope::Project(project) => lock_file::project_lock_file_path(&project.0),
    };
    let rows = lock_file::read_project_lock_entries::<serde_json::Value>(fs, &lock);
    rows.unwrap_or_default()
        .into_iter()
        .filter(|(skill, _)| cli_sanitize_name(skill) == name)
        .map(|(_, row)| row)
        .collect()
}

/// Whether skills CLI 1.12.2 updates the skill in the folder `name` as an install by link: it
/// writes the shared copy, and Eve's in a project, and no other agent's folder
/// (`placementResolver` in `dist/_chunks/update.mjs`). That takes a lock row that does not say
/// `installMode: copy` and a shared copy with a `SKILL.md`, both inside the project for a
/// project update. Otherwise it rewrites every real copy it finds in the agents' folders.
fn updates_the_shared_copy_alone(
    fs: &dyn crate::ports::ScopeFs,
    home: &Path,
    scope: &RootScope,
    name: &str,
    rows: &[serde_json::Value],
) -> bool {
    let by_copy = rows.iter().any(|row| row["installMode"] == "copy");
    if SKILLS_CLI_PACKAGE != UPDATE_KEEPS_OWN_COPIES_IN || rows.is_empty() || by_copy {
        return false;
    }
    let root = match scope {
        RootScope::Global => home,
        RootScope::Project(project) => project.0.as_path(),
    };
    let shared_folder = root.join(crate::identity::UNIVERSAL_ROOT_RELATIVE);
    let shared = shared_folder.join(name);
    let skill_md = shared.join("SKILL.md");
    match scope {
        RootScope::Global => fs.canonicalize(&skill_md).is_ok(),
        RootScope::Project(_) => fs.canonicalize(root).is_ok_and(|root| {
            [&shared_folder, &shared, &skill_md].iter().all(|path| {
                let real = fs.canonicalize(path);
                real.is_ok_and(|real| real != root && real.starts_with(&root))
            })
        }),
    }
}

/// The skills folder of each Eve subagent recorded in `rows`, a skill's lock rows. The CLI
/// records the root agent as an empty name; its folder is in [`PROJECT_OWN_COPY_FOLDERS`].
fn recorded_eve_subagent_folders(project: &Path, rows: &[serde_json::Value]) -> Vec<PathBuf> {
    rows.iter()
        .filter_map(|row| row["subagents"].as_array())
        .flatten()
        .filter_map(|subagent| subagent.as_str().filter(|subagent| !subagent.is_empty()))
        .map(|subagent| {
            let folder = project.join("agent/subagents");
            let subagent = crate::ops_remove::cli_sanitize_name(subagent);
            folder.join(subagent).join("skills")
        })
        .collect()
}

/// A header value; every number is a float, since the CLI writes `1.0` back as `1`.
#[derive(PartialEq, serde::Deserialize)]
#[serde(untagged)]
enum HeaderValue {
    Null,
    Bool(bool),
    #[serde(deserialize_with = "exact_number")]
    Number(f64),
    Text(String),
    List(Vec<Self>),
    Map(BTreeMap<String, Self>),
}

/// Fails for a number so large that two different ones are the same float.
fn exact_number<'de, D: serde::Deserializer<'de>>(value: D) -> Result<f64, D::Error> {
    let number = <f64 as serde::Deserialize>::deserialize(value)?;
    if number.abs() < 9_007_199_254_740_992.0 {
        Ok(number)
    } else {
        Err(serde::de::Error::custom("not an exact number"))
    }
}

/// `Some(true)` when `copy` is an Eve folder's copy of `shared` as the CLI wrote it. For Eve it
/// keeps six header keys of `SKILL.md`, writes them again as YAML, and drops one blank line
/// before the body (`stripIgnoredEveFrontmatter` in skills CLI 1.12.2).
pub(crate) fn is_untouched_eve_copy(
    fs: &dyn crate::ports::ScopeFs,
    shared: &Path,
    copy: &Path,
) -> Option<bool> {
    let project = shared.ancestors().nth(3)?;
    let folder = copy.parent()?.strip_prefix(project).ok()?.to_str()?;
    let folder: Vec<&str> = folder.split('/').collect();
    if !matches!(
        folder[..],
        ["agent", "skills"] | ["agent", "subagents", _, "skills"]
    ) {
        return None;
    }
    let without_line = |text: &str| {
        let rest = text.strip_prefix("\r\n").or(text.strip_prefix('\n'));
        rest.unwrap_or(text).to_string()
    };
    let read = |dir: &Path| {
        let bytes = fs.read_capped(&dir.join("SKILL.md"), crate::ops::SKILL_MD_MAX_BYTES);
        let text = String::from_utf8(bytes.ok()?).ok()?;
        let fenced = text.trim_start_matches('\u{feff}').strip_prefix("---");
        let fenced = fenced.filter(|rest| rest.starts_with('\n') || rest.starts_with("\r\n"));
        let Some((header, body)) = fenced.and_then(|rest| rest.split_once("\n---")) else {
            return Some((BTreeMap::new(), text));
        };
        let header: Option<BTreeMap<String, HeaderValue>> =
            crate::yaml::from_str_as_skills_cli(header).ok()?;
        Some((header.unwrap_or_default(), without_line(body)))
    };
    let (mut header, body) = read(shared)?;
    header.retain(|key, value| match key.as_str() {
        "name" | "description" | "license" => matches!(value, HeaderValue::Text(_)),
        "version" => matches!(value, HeaderValue::Text(_) | HeaderValue::Number(_)),
        "metadata" => matches!(value, HeaderValue::Map(_)),
        key => key == "compatibility",
    });
    // The CLI writes the file anew, so it never runs.
    let mode = fs.symlink_metadata(&copy.join("SKILL.md")).ok()?.mode;
    if mode.is_some_and(|mode| mode & 0o111 != 0) {
        return Some(false);
    }
    let no_skill_md = [("SKILL.md".into(), None)].into();
    let others = |dir| crate::tree_hash::tree_hash_with_stand_ins(fs, dir, &no_skill_md).ok();
    Some(read(copy)? == (header, without_line(&body)) && others(shared)? == others(copy)?)
}
