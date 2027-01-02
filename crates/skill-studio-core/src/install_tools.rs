//! The programs and access an owner-tool install needs, and the one plain
//! sentence a person sees when one is missing. Single-skill install,
//! update, remove and the pack actions all check here, so each path says
//! the same thing.

use std::path::Path;

use crate::dto::InstallMethod;
use crate::error::{CoreError, ErrorCode};
use crate::identity::RootScope;
use crate::ports::{CancelToken, NeverCancel, ProcessSpawner, ProcessSpec, Runtime};
use crate::skills_cli_agents::{node_runs_skills_cli, SKILLS_CLI_MIN_NODE};

/// Shown when `npx skills` or dotagents cannot run.
pub const NODE_MISSING: &str =
    "Node.js is not installed. Install it from nodejs.org, then try again.";

/// Shown when the skills CLI does not support `found`, the Node.js version on this Mac.
pub fn node_too_old(found: &str) -> String {
    let (major, minor) = SKILLS_CLI_MIN_NODE;
    format!(
        "The skills CLI, which adds, updates and removes skills.sh skills, needs Node.js {major}.{minor} \
         or later. Skill Studio found {found}. Update Node.js from nodejs.org, then try again."
    )
}

/// Shown when git cannot run. On macOS, git comes with Apple's command line
/// developer tools.
pub const GIT_MISSING: &str = "Git is not installed. Install Apple's command line developer tools \
     (run xcode-select --install in Terminal), then try again.";

/// Shown when git cannot read `source`: it is private, or it does not exist.
pub fn no_access(source: &str) -> String {
    format!(
        "You don't have access to {source}, or it does not exist. Ask its owner for access, \
         sign in to GitHub on this Mac (GitHub Desktop or gh auth login), then try again."
    )
}

/// Shown when `npx` could not download the tool that `command` runs, because
/// npm could not connect to its registry. npm keeps a downloaded tool, so
/// `npx` starts it later with no connection.
pub fn registry_unreachable(command: &str) -> String {
    format!(
        "{command} did not start: npm could not reach its registry to download the tool. \
         Check your connection, then try again. After one run with a connection, the tool \
         starts without one."
    )
}

/// True when the host's tool lookup finds `npx`, which Node.js installs.
/// False when the host has no tool lookup.
pub(crate) fn node_on_path(rt: &Runtime) -> bool {
    rt.ports
        .tools
        .as_ref()
        .is_some_and(|tools| tools.find_binary("npx").is_some())
}

/// Fails with [`NODE_MISSING`] when the host's tool lookup finds no Node.
/// Enough for dotagents; the skills CLI needs [`require_skills_cli`]. A host
/// with no tool lookup is not checked: its process spawner reports instead.
pub(crate) fn require_node(rt: &Runtime) -> Result<(), CoreError> {
    if rt.ports.tools.is_none() || node_on_path(rt) {
        return Ok(());
    }
    Err(CoreError::new(ErrorCode::Unsupported, NODE_MISSING))
}

/// The version of `node`, such as `22.20.0`, when it runs in `cwd`. `None`
/// when it does not run.
///
/// `cwd` matters: a version manager such as Volta or mise can start another
/// Node in each folder, and the host may answer from its cache without one.
pub(crate) fn node_version(
    spawner: &dyn ProcessSpawner,
    cancel: &dyn CancelToken,
    node: &Path,
    cwd: &Path,
) -> Option<String> {
    let spec = ProcessSpec {
        program: node.display().to_string(),
        args: vec!["--version".to_string()],
        cwd: Some(cwd.to_path_buf()),
        env: Vec::new(),
        timeout_ms: 10_000,
        umask: None,
    };
    let output = spawner.run(&spec, cancel).ok()?;
    (output.status == Some(0)).then(|| output.stdout.trim().trim_start_matches('v').to_string())
}

/// [`require_node`], and fails with [`node_too_old`] when the skills CLI
/// does not support the Node it would run on in `cwd`. A Node that does not
/// say its version is left for the CLI's own run to report. Each folder is
/// asked once, so a batch does not start Node for every skill.
pub(crate) fn require_skills_cli(rt: &Runtime, cwd: &Path) -> Result<(), CoreError> {
    require_node(rt)?;
    let (Some(tools), Some(spawner)) = (&rt.ports.tools, &rt.ports.spawner) else {
        return Ok(());
    };
    let mut asked = rt
        .too_old_node_in
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let too_old = asked.entry(cwd.to_path_buf()).or_insert_with(|| {
        let node = tools.find_binary("node")?;
        node_version(spawner.as_ref(), &NeverCancel, &node, cwd)
            .filter(|version| node_runs_skills_cli(version) == Some(false))
    });
    match too_old {
        Some(found) => Err(CoreError::new(ErrorCode::Unsupported, node_too_old(found))),
        None => Ok(()),
    }
}

/// Checks what `method`'s installer needs, before it runs in `cwd`.
pub(crate) fn require_installer(
    rt: &Runtime,
    method: InstallMethod,
    cwd: &Path,
) -> Result<(), CoreError> {
    match method {
        InstallMethod::Copy => Ok(()),
        InstallMethod::Dotagents => require_node(rt),
        InstallMethod::SkillsSh => require_skills_cli(rt, cwd),
    }
}

/// Where an installer adds a skill: the project, or for a global add the
/// folder Skill Studio was started in.
pub(crate) fn add_cwd(scope: &RootScope) -> &Path {
    match scope {
        RootScope::Global => Path::new("."),
        RootScope::Project(project) => &project.0,
    }
}

/// Where an installer updates or removes a skill: the project, or the home.
pub(crate) fn change_cwd<'a>(rt: &'a Runtime, scope: &'a RootScope) -> &'a Path {
    match scope {
        RootScope::Global => &rt.scope.home.lexical,
        RootScope::Project(project) => &project.0,
    }
}
