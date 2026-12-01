//! What Skill Studio needs on this Mac beyond its own files, checked through
//! the host's [`ToolLookup`] and [`ProcessSpawner`]: Node.js with `npx`, Git,
//! a signed-in GitHub CLI, and network access to npm and GitHub. Each check
//! says what it is needed for and, when it fails, the one line that fixes it.
//! The first-run screen and `doctor` (CLI and MCP) show the same list.
//! `docs/capabilities.md` lists every feature's needs; this list covers the
//! ones a new user is most likely to lack.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::install_tools::{GIT_MISSING, NODE_MISSING};
use crate::ports::{OpContext, ProcessSpawner, ProcessSpec, Runtime, ToolLookup};

/// The oldest Node.js major version `npx skills` and the npm launcher support.
pub const MIN_NODE_MAJOR: u32 = 18;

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
    let network = probe.network(&node, &gh);
    vec![node.check, git, gh.check, network]
}

fn join<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

struct Probe<'a> {
    tools: &'a dyn ToolLookup,
    spawner: &'a dyn ProcessSpawner,
    ctx: &'a OpContext,
}

/// A check plus the binary that a later network check can use.
struct Found {
    check: RequirementCheck,
    binary: Option<PathBuf>,
}

impl Probe<'_> {
    /// Stdout of `program args`, or `None` when it did not exit 0.
    fn run(&self, program: &Path, args: &[&str]) -> Option<String> {
        let spec = ProcessSpec {
            program: program.display().to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            cwd: None,
            env: Vec::new(),
            timeout_ms: PROBE_TIMEOUT_MS,
        };
        let output = self.spawner.run(&spec, self.ctx.cancel.as_ref()).ok()?;
        (output.status == Some(0)).then_some(output.stdout)
    }

    fn node(&self) -> Found {
        let mut check = requirement(
            RequirementId::Node,
            "Node.js",
            "Installing, updating and removing skills, and the MCP server",
        );
        let node = self.tools.find_binary("node");
        let npx = self.tools.find_binary("npx");
        let version = node
            .as_deref()
            .filter(|_| npx.is_some())
            .and_then(|node| self.run(node, &["--version"]))
            .map(|out| out.trim().trim_start_matches('v').to_string());
        let Some(version) = version else {
            return Found {
                check: check.failed(RequirementState::Missing, NODE_MISSING),
                binary: None,
            };
        };
        let major = version
            .split('.')
            .next()
            .and_then(|major| major.parse::<u32>().ok());
        check.version = Some(version);
        if major.is_none_or(|major| major < MIN_NODE_MAJOR) {
            return Found {
                check: check.failed(
                    RequirementState::TooOld,
                    format!("Update Node.js to {MIN_NODE_MAJOR} or later from nodejs.org."),
                ),
                binary: None,
            };
        }
        Found {
            check,
            binary: self.tools.find_binary("npm"),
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
            let tools_installed = self
                .tools
                .find_binary("xcode-select")
                .and_then(|select| self.run(&select, &["-p"]))
                .is_some();
            let git_is_apple_stub = self
                .tools
                .find_binary("git")
                .is_none_or(|git| git == Path::new("/usr/bin/git"));
            if !tools_installed && git_is_apple_stub {
                return check.failed(RequirementState::Missing, GIT_MISSING);
            }
        }
        let version = self
            .tools
            .find_binary("git")
            .and_then(|git| self.run(&git, &["--version"]));
        match version {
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
            return Found {
                check: check.failed(
                    RequirementState::Missing,
                    "Install it with brew install gh, then run gh auth login.",
                ),
                binary: None,
            };
        };
        // `gh auth token` reads the saved sign-in without the network, so
        // an offline Mac shows as offline, not as signed out.
        if self.run(&gh, &["auth", "token"]).is_none() {
            return Found {
                check: check.failed(
                    RequirementState::NotSignedIn,
                    "Run gh auth login in Terminal.",
                ),
                binary: None,
            };
        }
        Found {
            check,
            binary: Some(gh),
        }
    }

    /// Reaches npm and GitHub through the tools that use them, so it checks
    /// the registry and the sign-in those tools are set up with.
    fn network(&self, node: &Found, gh: &Found) -> RequirementCheck {
        let check = requirement(
            RequirementId::Network,
            "Network access to npm and GitHub",
            "Installs, update checks and the Skill Store",
        );
        let npm = node.binary.as_deref();
        let gh = gh.binary.as_deref();
        if npm.is_none() && gh.is_none() {
            return RequirementCheck {
                state: RequirementState::NotChecked,
                ..check
            };
        }
        let (npm_ok, gh_ok) = std::thread::scope(|threads| {
            let npm_ok = threads.spawn(|| npm.map(|npm| self.run(npm, &["ping"]).is_some()));
            let gh_ok = gh.map(|gh| self.run(gh, &["api", "rate_limit", "--silent"]).is_some());
            (join(npm_ok), gh_ok)
        });
        let unreachable: Vec<&str> = [("npm", npm_ok), ("GitHub", gh_ok)]
            .into_iter()
            .filter(|(_, ok)| *ok == Some(false))
            .map(|(host, _)| host)
            .collect();
        if unreachable.is_empty() {
            return check;
        }
        check.failed(
            RequirementState::Unreachable,
            format!(
                "Could not reach {}. Check your connection, or ask whoever runs your network to allow it.",
                unreachable.join(" or ")
            ),
        )
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CoreError;
    use crate::harness::HarnessCatalog;
    use crate::identity::CorrelationId;
    use crate::ports::{CancelToken, Ports, ProcessOutput};
    use crate::scope::RuntimeScope;
    use crate::testing::{
        FakeClock, FakeIds, FakeLease, FakeToolLookup, FixtureBuilder, NoHistory, RecordingSink,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn runtime(
        tools: Option<Arc<dyn ToolLookup>>,
        spawner: Option<Arc<dyn ProcessSpawner>>,
    ) -> Runtime {
        let ports = Ports {
            fs: Arc::new(FixtureBuilder::new().dir("/h").build_fs()),
            clock: Arc::new(FakeClock::at(0)),
            ids: Arc::new(FakeIds::default()),
            leases: Arc::new(FakeLease::default()),
            history: Arc::new(NoHistory),
            sink: Arc::new(RecordingSink::default()),
            spawner,
            discovery: None,
            tools,
            catalog: Arc::new(HarnessCatalog::builtin()),
            telemetry: Arc::new(crate::ports::NoopTelemetry),
            scan_memo: None,
        };
        Runtime::new(&RuntimeScope::fixture("/h"), ports).unwrap()
    }

    fn ctx() -> OpContext {
        OpContext::uncancellable(CorrelationId("requirements".into()))
    }

    /// Canned stdout per `program args`; a missing entry exits 1.
    struct Machine(BTreeMap<String, String>);

    impl ProcessSpawner for Machine {
        fn run(&self, spec: &ProcessSpec, _: &dyn CancelToken) -> Result<ProcessOutput, CoreError> {
            let key = format!("{} {}", spec.program, spec.args.join(" "));
            let stdout = self.0.get(&key);
            Ok(ProcessOutput {
                status: Some(if stdout.is_some() { 0 } else { 1 }),
                stdout: stdout.cloned().unwrap_or_default(),
                stderr: String::new(),
                timed_out: false,
            })
        }
    }

    fn check_on(binaries: &[&str], answers: &[(&str, &str)]) -> Vec<RequirementCheck> {
        let tools = FakeToolLookup {
            binaries: binaries
                .iter()
                .map(|name| (name.to_string(), PathBuf::from(format!("/bin/{name}"))))
                .collect(),
        };
        let machine = Machine(
            answers
                .iter()
                .map(|(command, out)| (command.to_string(), out.to_string()))
                .collect(),
        );
        check(
            &runtime(Some(Arc::new(tools)), Some(Arc::new(machine))),
            &ctx(),
        )
    }

    const EVERYTHING: &[(&str, &str)] = &[
        (
            "/bin/xcode-select -p",
            "/Library/Developer/CommandLineTools",
        ),
        ("/bin/node --version", "v22.11.0\n"),
        ("/bin/git --version", "git version 2.47.1\n"),
        ("/bin/gh auth token", "gho_x\n"),
        ("/bin/npm ping", ""),
        ("/bin/gh api rate_limit --silent", ""),
    ];

    fn states(checks: &[RequirementCheck]) -> Vec<(RequirementId, RequirementState)> {
        checks.iter().map(|check| (check.id, check.state)).collect()
    }

    #[test]
    fn a_mac_with_every_tool_signed_in_and_online_is_ready_with_versions() {
        let checks = check_on(
            &["xcode-select", "node", "npx", "npm", "git", "gh"],
            EVERYTHING,
        );
        assert!(checks
            .iter()
            .all(|check| check.state == RequirementState::Ready && check.fix.is_none()));
        assert_eq!(checks[0].version.as_deref(), Some("22.11.0"));
        assert_eq!(checks[1].version.as_deref(), Some("2.47.1"));
    }

    #[test]
    fn a_new_mac_without_node_or_gh_says_how_to_install_each_and_skips_the_network() {
        let checks = check_on(&["xcode-select", "git"], EVERYTHING);
        assert_eq!(
            states(&checks),
            [
                (RequirementId::Node, RequirementState::Missing),
                (RequirementId::Git, RequirementState::Ready),
                (RequirementId::GithubCli, RequirementState::Missing),
                (RequirementId::Network, RequirementState::NotChecked),
            ]
        );
        assert_eq!(checks[0].fix.as_deref(), Some(NODE_MISSING));
        assert!(checks[2]
            .fix
            .as_deref()
            .unwrap()
            .contains("brew install gh"));
    }

    #[test]
    fn gh_without_a_saved_sign_in_says_to_run_gh_auth_login() {
        let answers: Vec<_> = EVERYTHING
            .iter()
            .copied()
            .filter(|(command, _)| !command.starts_with("/bin/gh"))
            .collect();
        let checks = check_on(
            &["xcode-select", "node", "npx", "npm", "git", "gh"],
            &answers,
        );
        assert_eq!(checks[2].state, RequirementState::NotSignedIn);
        assert_eq!(
            checks[2].fix.as_deref(),
            Some("Run gh auth login in Terminal.")
        );
        assert_eq!(checks[3].state, RequirementState::Ready);
    }

    #[test]
    fn node_older_than_18_is_too_old_and_does_not_count_for_the_network() {
        let mut answers = EVERYTHING.to_vec();
        answers[1] = ("/bin/node --version", "v16.20.2\n");
        let checks = check_on(&["xcode-select", "node", "npx", "npm", "git"], &answers);
        assert_eq!(checks[0].state, RequirementState::TooOld);
        assert_eq!(checks[0].version.as_deref(), Some("16.20.2"));
        assert_eq!(checks[3].state, RequirementState::NotChecked);
    }

    #[test]
    fn an_offline_mac_names_the_hosts_it_could_not_reach() {
        let answers: Vec<_> = EVERYTHING
            .iter()
            .copied()
            .filter(|(command, _)| !command.ends_with("ping") && !command.contains("rate_limit"))
            .collect();
        let checks = check_on(
            &["xcode-select", "node", "npx", "npm", "git", "gh"],
            &answers,
        );
        assert_eq!(checks[3].state, RequirementState::Unreachable);
        assert!(checks[3]
            .fix
            .as_deref()
            .unwrap()
            .starts_with("Could not reach npm or GitHub."));
    }

    #[test]
    fn a_runtime_without_tool_lookup_checks_nothing() {
        assert!(check(&runtime(None, None), &ctx()).is_empty());
    }
}
