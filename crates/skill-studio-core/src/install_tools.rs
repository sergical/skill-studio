//! The programs and access an owner-tool install needs, and the one plain
//! sentence a person sees when one is missing. Single-skill install,
//! update, remove and the pack actions all check here, so each path says
//! the same thing.

use crate::dto::InstallMethod;
use crate::error::{CoreError, ErrorCode};
use crate::ports::{NeverCancel, ProcessSpec, Runtime};
use crate::skills_cli_agents::{node_runs_skills_cli, SKILLS_CLI_MIN_NODE};

/// Shown when `npx skills` or dotagents cannot run.
pub const NODE_MISSING: &str =
    "Node.js is not installed. Install it from nodejs.org, then try again.";

/// Shown when the skills CLI does not support `found`, the Node.js version on this Mac.
pub fn node_too_old(found: &str) -> String {
    let (major, minor) = SKILLS_CLI_MIN_NODE;
    format!(
        "The skills CLI, which adds, updates and removes skills, needs Node.js {major}.{minor} \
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

/// [`require_node`], and fails with [`node_too_old`] when the skills CLI
/// does not support that Node. A Node that does not say its version is left
/// for the CLI's own run to report. A Node that passed is not asked again.
pub(crate) fn require_skills_cli(rt: &Runtime) -> Result<(), CoreError> {
    require_node(rt)?;
    let (Some(tools), Some(spawner)) = (&rt.ports.tools, &rt.ports.spawner) else {
        return Ok(());
    };
    if rt.node_runs_skills_cli.get().is_some() {
        return Ok(());
    }
    let Some(node) = tools.find_binary("node") else {
        return Ok(());
    };
    let spec = ProcessSpec {
        program: node.display().to_string(),
        args: vec!["--version".to_string()],
        cwd: None,
        env: Vec::new(),
        timeout_ms: 10_000,
    };
    let version = spawner
        .run(&spec, &NeverCancel)
        .map(|output| output.stdout)
        .unwrap_or_default();
    match node_runs_skills_cli(&version) {
        Some(false) => {
            let found = version.trim().trim_start_matches('v');
            return Err(CoreError::new(ErrorCode::Unsupported, node_too_old(found)));
        }
        Some(true) => {
            rt.node_runs_skills_cli.get_or_init(|| ());
        }
        None => {}
    }
    Ok(())
}

/// Checks what `method`'s installer needs, before it runs.
pub(crate) fn require_installer(rt: &Runtime, method: InstallMethod) -> Result<(), CoreError> {
    match method {
        InstallMethod::Copy => Ok(()),
        InstallMethod::Dotagents => require_node(rt),
        InstallMethod::SkillsSh => require_skills_cli(rt),
    }
}
