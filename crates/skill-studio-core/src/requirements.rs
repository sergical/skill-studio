//! What Skill Studio needs on this Mac beyond its own files, checked through
//! the host's [`ToolLookup`] and [`ProcessSpawner`]: Node.js with `npx`, Git,
//! a signed-in GitHub CLI, and network access to npm and GitHub. Each check
//! says what it is needed for and, when it fails, the one line that fixes it.
//! The first-run screen and `doctor` (CLI and MCP) show the same list.
//! `docs/capabilities.md` lists every feature's needs; this list covers the
//! ones a new user is most likely to lack.

use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::install_tools::{node_too_old, node_version, GIT_MISSING, NODE_MISSING};
use crate::ports::{OpContext, ProcessSpawner, ProcessSpec, Runtime, ToolLookup};
use crate::skills_cli_agents::node_runs_skills_cli;

const PROBE_TIMEOUT_MS: u64 = 10_000;

/// One thing Skill Studio needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequirementId {
    /// Node.js with `npx`.
    Node,
    /// Git.
    Git,
    /// The GitHub CLI, signed in.
    GithubCli,
    /// Network access to npm and GitHub.
    Network,
}

/// Whether a requirement is met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequirementState {
    /// Present and working.
    Ready,
    /// Not installed.
    Missing,
    /// Installed, but older than Skill Studio needs.
    TooOld,
    /// Installed, but not signed in.
    NotSignedIn,
    /// npm or GitHub did not answer.
    Unreachable,
    /// Not checked: the tools that reach the network are missing.
    NotChecked,
}

/// The answer for one requirement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RequirementCheck {
    /// Which requirement.
    pub id: RequirementId,
    /// Its name for a person.
    pub label: String,
    /// The features that need it.
    pub needed_for: String,
    /// Whether it is met.
    pub state: RequirementState,
    /// The version found, when the tool reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub version: Option<String>,
    /// One line that says how to fix it. `None` when it is met.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl RequirementCheck {
    /// The user has something to fix. A check that did not run says nothing.
    pub fn is_unmet(&self) -> bool {
        !matches!(
            self.state,
            RequirementState::Ready | RequirementState::NotChecked
        )
    }
}

/// Checks every requirement. Returns an empty list when the host has no
/// tool lookup or process spawner, so a fixture runtime never probes the
/// machine.
pub fn check(rt: &Runtime, ctx: &OpContext) -> Vec<RequirementCheck> {
    let (Some(tools), Some(spawner)) = (rt.ports.tools.as_deref(), rt.ports.spawner.as_deref())
    else {
        return Vec::new();
    };
    let probe = Probe {
        tools,
        spawner,
        ctx,
    };
    let (node, git, gh) = std::thread::scope(|threads| {
        let node = threads.spawn(|| probe.node());
        let git = threads.spawn(|| probe.git());
        let gh = probe.gh();
        (join(node), join(git), gh)
    });
    let network = network(node.reached, gh.reached);
    vec![node.check, git, gh.check, network]
}

pub(crate) fn join<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

struct Probe<'a> {
    tools: &'a dyn ToolLookup,
    spawner: &'a dyn ProcessSpawner,
    ctx: &'a OpContext,
}

/// A tool's check, and whether that tool reached its service: `None` when
/// the tool could not try.
struct Found {
    check: RequirementCheck,
    reached: Option<bool>,
}

impl Found {
    fn without_network(check: RequirementCheck) -> Self {
        Found {
            check,
            reached: None,
        }
    }
}

impl Probe<'_> {
    /// Stdout of `program args` when it exits 0, else its stderr.
    fn run(&self, program: &Path, args: &[&str]) -> Result<String, String> {
        let spec = ProcessSpec {
            program: program.display().to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            cwd: None,
            env: Vec::new(),
            timeout_ms: PROBE_TIMEOUT_MS,
            umask: None,
        };
        let output = self
            .spawner
            .run(&spec, self.ctx.cancel.as_ref())
            .map_err(|error| error.message)?;
        if output.status == Some(0) {
            Ok(output.stdout)
        } else {
            Err(output.stderr)
        }
    }

    fn run_found(&self, name: &str, args: &[&str]) -> Option<String> {
        let binary = self.tools.find_binary(name)?;
        self.run(&binary, args).ok()
    }

    fn node(&self) -> Found {
        let mut check = requirement(
            RequirementId::Node,
            "Node.js",
            "Installing, updating and removing skills, and the MCP server",
        );
        let Some(version) = self.tools.find_binary("node").and_then(|node| {
            node_version(
                self.spawner,
                self.ctx.cancel.as_ref(),
                &node,
                Path::new("."),
            )
        }) else {
            return Found::without_network(check.failed(RequirementState::Missing, NODE_MISSING));
        };
        let too_old =
            (node_runs_skills_cli(&version) != Some(true)).then(|| node_too_old(&version));
        check.version = Some(version);
        if self.run_found("npx", &["--version"]).is_none() {
            return Found::without_network(check.failed(
                RequirementState::Missing,
                "npx did not run. Install Node.js again from nodejs.org; it includes npx.",
            ));
        }
        if let Some(fix) = too_old {
            // The MCP server and dotagents run on an older Node.
            check.needed_for = "Installing, updating and removing skills.sh skills".to_string();
            check = check.failed(RequirementState::TooOld, fix);
        }
        // `npm ping` uses the registry npm is set up with, the one npx uses.
        Found {
            check,
            reached: self
                .tools
                .find_binary("npm")
                .map(|npm| self.run(&npm, &["ping"]).is_ok()),
        }
    }

    fn git(&self) -> RequirementCheck {
        let check = requirement(
            RequirementId::Git,
            "Git",
            "Packs, and seeing what changed upstream",
        );
        // On macOS without the command line tools, /usr/bin/git opens an
        // install dialog instead of running.
        if cfg!(target_os = "macos") {
            let tools_installed = self.run_found("xcode-select", &["-p"]).is_some();
            let git_is_apple_stub = self
                .tools
                .find_binary("git")
                .is_none_or(|git| git == Path::new("/usr/bin/git"));
            if !tools_installed && git_is_apple_stub {
                return check.failed(RequirementState::Missing, GIT_MISSING);
            }
        }
        match self.run_found("git", &["--version"]) {
            Some(out) => RequirementCheck {
                version: out.split_whitespace().nth(2).map(str::to_string),
                ..check
            },
            None => check.failed(RequirementState::Missing, GIT_MISSING),
        }
    }

    fn gh(&self) -> Found {
        let check = requirement(
            RequirementId::GithubCli,
            "GitHub CLI (gh)",
            "Update checks, and Fork and Pull upstream",
        );
        let Some(gh) = self.tools.find_binary("gh") else {
            return Found::without_network(check.failed(
                RequirementState::Missing,
                "Install it with brew install gh, then run gh auth login.",
            ));
        };
        if self.run(&gh, &["auth", "token"]).is_err() {
            return Found::without_network(check.failed(
                RequirementState::NotSignedIn,
                "Run gh auth login in Terminal.",
            ));
        }
        match self.run(&gh, &["api", "rate_limit", "--silent"]) {
            Ok(_) => Found {
                check,
                reached: Some(true),
            },
            // GitHub answered and refused the saved token.
            Err(stderr) if stderr.contains("HTTP 401") => Found {
                check: check.failed(
                    RequirementState::NotSignedIn,
                    "GitHub no longer accepts your gh sign-in. Run gh auth login in Terminal; \
                     if GH_TOKEN or GITHUB_TOKEN is set, replace or unset it first.",
                ),
                reached: Some(true),
            },
            Err(_) => Found {
                check,
                reached: Some(false),
            },
        }
    }
}

/// Ready only when both npm and GitHub answered: a service that no tool
/// could try is not known to be reachable.
fn network(npm: Option<bool>, github: Option<bool>) -> RequirementCheck {
    let check = requirement(
        RequirementId::Network,
        "Network access to npm and GitHub",
        "Installs, update checks and the Skill Store",
    );
    let services = [("npm", npm), ("GitHub", github)];
    let unreachable: Vec<&str> = services
        .iter()
        .filter(|(_, reached)| *reached == Some(false))
        .map(|(service, _)| *service)
        .collect();
    if !unreachable.is_empty() {
        return check.failed(
            RequirementState::Unreachable,
            format!(
                "Could not reach {}. Check your connection, or ask whoever runs your network to allow it.",
                unreachable.join(" or ")
            ),
        );
    }
    if services.iter().any(|(_, reached)| reached.is_none()) {
        return RequirementCheck {
            state: RequirementState::NotChecked,
            ..check
        };
    }
    check
}

fn requirement(id: RequirementId, label: &str, needed_for: &str) -> RequirementCheck {
    RequirementCheck {
        id,
        label: label.to_string(),
        needed_for: needed_for.to_string(),
        state: RequirementState::Ready,
        version: None,
        fix: None,
    }
}

impl RequirementCheck {
    fn failed(self, state: RequirementState, fix: impl Into<String>) -> Self {
        RequirementCheck {
            state,
            fix: Some(fix.into()),
            ..self
        }
    }
}
