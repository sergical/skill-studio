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
    use std::path::PathBuf;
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
            codex_reload: None,
        };
        Runtime::new(&RuntimeScope::fixture("/h"), ports).unwrap()
    }

    fn ctx() -> OpContext {
        OpContext::uncancellable(CorrelationId("requirements".into()))
    }

    /// Answers per `program args`: stdout and exit 0, or, for an answer
    /// that starts with `!`, that stderr and exit 1. No answer exits 1.
    struct Machine(BTreeMap<String, String>);

    impl ProcessSpawner for Machine {
        fn run(&self, spec: &ProcessSpec, _: &dyn CancelToken) -> Result<ProcessOutput, CoreError> {
            let key = format!("{} {}", spec.program, spec.args.join(" "));
            let mut answer = self.0.get(&key).map_or("!", String::as_str);
            // Without a folder, the host can answer with the Node of another project.
            if key == "/bin/node --version" && spec.cwd.is_none() {
                answer = "v18.0.0";
            }
            let (status, stdout, stderr) = match answer.strip_prefix('!') {
                Some(stderr) => (1, "", stderr),
                None => (0, answer, ""),
            };
            Ok(ProcessOutput {
                status: Some(status),
                stdout: stdout.to_string(),
                stderr: stderr.to_string(),
                timed_out: false,
            })
        }
    }

    const ALL_TOOLS: &[&str] = &["xcode-select", "node", "npx", "npm", "git", "gh"];

    const EVERYTHING: &[(&str, &str)] = &[
        (
            "/bin/xcode-select -p",
            "/Library/Developer/CommandLineTools",
        ),
        ("/bin/node --version", "v22.20.0\n"),
        ("/bin/npx --version", "10.9.0\n"),
        ("/bin/npm ping", ""),
        ("/bin/git --version", "git version 2.47.1\n"),
        ("/bin/gh auth token", "gho_x\n"),
        ("/bin/gh api rate_limit --silent", ""),
    ];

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

    /// `EVERYTHING`, with each command in `changes` answered differently.
    fn with(changes: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        EVERYTHING
            .iter()
            .map(|(command, out)| {
                changes
                    .iter()
                    .find(|(changed, _)| changed == command)
                    .map_or((*command, *out), |change| *change)
            })
            .collect()
    }

    fn states(checks: &[RequirementCheck]) -> Vec<(RequirementId, RequirementState)> {
        checks.iter().map(|check| (check.id, check.state)).collect()
    }

    #[test]
    fn a_mac_with_every_tool_signed_in_and_online_is_ready_with_versions() {
        let checks = check_on(ALL_TOOLS, EVERYTHING);
        assert!(checks
            .iter()
            .all(|check| check.state == RequirementState::Ready && check.fix.is_none()));
        assert_eq!(checks[0].version.as_deref(), Some("22.20.0"));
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
    fn gh_without_a_saved_sign_in_says_to_run_gh_auth_login_and_github_goes_unchecked() {
        let checks = check_on(
            ALL_TOOLS,
            &with(&[("/bin/gh auth token", "!not logged in")]),
        );
        assert_eq!(checks[2].state, RequirementState::NotSignedIn);
        assert_eq!(
            checks[2].fix.as_deref(),
            Some("Run gh auth login in Terminal.")
        );
        assert_eq!(checks[3].state, RequirementState::NotChecked);
    }

    #[test]
    fn a_token_github_refuses_is_a_sign_in_problem_not_a_network_one() {
        let checks = check_on(
            ALL_TOOLS,
            &with(&[(
                "/bin/gh api rate_limit --silent",
                "!gh: Bad credentials (HTTP 401)",
            )]),
        );
        assert_eq!(checks[2].state, RequirementState::NotSignedIn);
        assert!(checks[2].fix.as_deref().unwrap().contains("unset it first"));
        assert_eq!(checks[3].state, RequirementState::Ready);
    }

    #[test]
    fn node_without_a_working_npx_says_to_reinstall_node() {
        let checks = check_on(
            ALL_TOOLS,
            &with(&[("/bin/npx --version", "!dyld: missing")]),
        );
        assert_eq!(checks[0].state, RequirementState::Missing);
        assert_eq!(checks[0].version.as_deref(), Some("22.20.0"));
        assert!(checks[0]
            .fix
            .as_deref()
            .unwrap()
            .starts_with("npx did not run"));
    }

    #[test]
    fn node_too_old_for_the_skills_cli_says_which_version_it_found() {
        let checks = check_on(ALL_TOOLS, &with(&[("/bin/node --version", "v22.19.0\n")]));
        assert_eq!(checks[0].state, RequirementState::TooOld);
        assert_eq!(checks[0].version.as_deref(), Some("22.19.0"));
        let fix = checks[0].fix.as_deref().unwrap();
        assert!(fix.contains("22.20") && fix.contains("22.19.0"), "{fix}");
        assert_eq!(checks[3].state, RequirementState::Ready, "npm still works");
    }

    #[test]
    fn an_offline_mac_names_the_services_it_could_not_reach() {
        let checks = check_on(
            ALL_TOOLS,
            &with(&[
                ("/bin/npm ping", "!npm error network request failed"),
                (
                    "/bin/gh api rate_limit --silent",
                    "!error connecting to api.github.com",
                ),
            ]),
        );
        assert_eq!(checks[2].state, RequirementState::Ready);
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
