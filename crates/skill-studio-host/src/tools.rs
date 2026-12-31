//! [`ToolLookup`] over the real `PATH`.

use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use skill_studio_core::ports::ToolLookup;

/// `ToolLookup` backed by the process `PATH`.
///
/// Unix semantics only: a name resolves when a directory on the search path
/// holds a regular file with any executable bit set. There is no `PATHEXT`
/// step and no extension guessing.
pub struct PathToolLookup {
    /// Directories searched in order, most preferred first.
    search_dirs: Vec<PathBuf>,
}

impl PathToolLookup {
    /// Builds a lookup over the current process's `PATH` environment
    /// variable. An unset or empty `PATH` searches nothing.
    pub fn new() -> Self {
        let path = std::env::var_os("PATH").unwrap_or_default();
        PathToolLookup {
            search_dirs: std::env::split_paths(&path).collect(),
        }
    }

    /// Builds a lookup over an explicit list of directories, most preferred
    /// first. Intended for tests, which do not want to depend on the real
    /// `PATH`.
    pub fn with_search_dirs(search_dirs: Vec<PathBuf>) -> Self {
        PathToolLookup { search_dirs }
    }
}

impl Default for PathToolLookup {
    fn default() -> Self {
        PathToolLookup::new()
    }
}

/// True when `path` names a regular file with an executable bit set for the
/// owner, group, or others. `pub(crate)` so `harness_detect.rs` can use the
/// same check to resolve a bare program name against its own search dirs.
pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
}

impl ToolLookup for PathToolLookup {
    fn find_binary(&self, name: &str) -> Option<PathBuf> {
        self.search_dirs.iter().find_map(|dir| {
            // Absolute but not canonical: a shim keeps its own name (argv[0]),
            // and a relative PATH entry must not follow the spawn cwd.
            let candidate = std::path::absolute(dir.join(name)).ok()?;
            is_executable_file(&candidate).then_some(candidate)
        })
    }
    fn binary_on_path(&self, _path: &Path) -> Option<bool> {
        Some(true)
    }
}

/// Markers separate requested values from login-shell banners. Startup files
/// can print a banner (`echo Welcome`, nvm's "Now using node ...") before
/// the value the script asked for, so the parser must find the line between
/// these markers rather than assume `PATH` is the first line printed. The
/// end marker also lets the reader thread stop without waiting for the
/// shell to exit; see `run_with_timeout`'s doc comment for why a plain
/// `read_to_string` would hang on some machines (an rc file that leaves a
/// background process holding the pipe open).
const MARKER_START: &str = "__SKILL_STUDIO_ENV_START__";
const MARKER_END: &str = "__SKILL_STUDIO_ENV_END__";
const PATH_MARKER_START: &str = "__skill_studio_path_start__";
const PATH_MARKER_END: &str = "__skill_studio_path_end__";

/// Deadline for the login-shell `PATH` probe. Longer than the two seconds
/// `docs/agent-skill-conventions.md` gives other processes:
/// a `.zshrc` that loads nvm or mise routinely needs more, and a timeout
/// drops the user onto the fallback directories.
const SHELL_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Reads stdout on a helper thread so a login shell's rc files can't hang
/// this forever when a background child retains stdout.
fn run_with_timeout(mut command: Command, end_marker: &str, timeout: Duration) -> Option<String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::harness_detect::spawn_retrying_busy(&mut command).ok()?;

    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let end_marker = end_marker.to_string();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut collected = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let is_end_line = line.contains(&end_marker);
                    collected.push_str(&line);
                    if is_end_line {
                        break;
                    }
                }
            }
        }
        let _ = tx.send(collected);
    });

    let result = rx.recv_timeout(timeout).ok();
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// The variables that move an agent's or a tool's folders, written once:
/// these are kept from the login shell's answer, [`folder_variable`] answers
/// for these, and [`set_folder_variables_for_child`] passes these on. A new one
/// goes here and in "Agent home overrides" of
/// `docs/agent-skill-conventions.md`.
const FOLDER_VARIABLES: [&str; 10] = [
    "XDG_STATE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "OPENCODE_CONFIG_DIR",
    "PI_CODING_AGENT_DIR",
    "GROK_HOME",
    "COPILOT_HOME",
    "CURSOR_CONFIG_DIR",
];

/// The login shell command that prints `$PATH`, the editor and the shell's
/// exported environment, which holds the folder variables. `env` and not
/// `$NAME`: a variable the profile sets without `export` reaches no program
/// the shell starts, so it must not reach the app either. macOS launches a
/// desktop app with the minimal `launchd` environment, so this asks the
/// user's own login shell instead (`docs/capabilities.md`, and "Agent home
/// overrides" in `docs/agent-skill-conventions.md`).
fn login_shell_path_probe(shell: &str) -> Command {
    let mut command = Command::new(shell);
    command.env_remove("VISUAL").env_remove("EDITOR").arg("-lic").arg(format!(
        "{}echo {PATH_MARKER_START}; echo \"$PATH\"; echo {PATH_MARKER_END}; echo {MARKER_START}; /usr/bin/env; echo \"VISUAL=$VISUAL\"; echo \"EDITOR=$EDITOR\"; echo {MARKER_END}",
        mise_hook_snippet(shell)
    ));
    command
}

/// The folder variables in the probe's answer. A shell profile can print
/// anything and the environment can hold anything, so only a listed name
/// with an absolute path counts, and nothing else is kept.
fn parse_folder_variables(output: &str) -> Vec<(&'static str, PathBuf)> {
    let Some(start) = output.find(MARKER_START) else {
        return Vec::new();
    };
    let body = &output[start + MARKER_START.len()..];
    let body = &body[..body.find(MARKER_END).unwrap_or(body.len())];
    FOLDER_VARIABLES
        .iter()
        .filter_map(|name| {
            let value = body
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))?;
            Path::new(value)
                .is_absolute()
                .then(|| (*name, PathBuf::from(value)))
        })
        .collect()
}

fn parse_terminal_editor(output: &str) -> Option<String> {
    let start = output.find(MARKER_START)?;
    let after_start = &output[start + MARKER_START.len()..];
    let end = after_start.find(MARKER_END).unwrap_or(after_start.len());
    let body = &after_start[..end];

    let mut visual = None;
    let mut editor = None;
    for line in body.lines() {
        if let Some(v) = line.strip_prefix("VISUAL=") {
            if !v.is_empty() {
                visual = Some(v.to_string());
            }
        } else if let Some(e) = line.strip_prefix("EDITOR=") {
            if !e.is_empty() {
                editor = Some(e.to_string());
            }
        }
    }
    visual.or(editor)
}

/// Script prefix that runs mise's prompt hook. `mise activate` puts the
/// managed Node on `PATH` from a precmd/chpwd hook, which never fires in a
/// `-c` shell, so the probe would otherwise print a `PATH` without it. Empty
/// for shells mise has no hook for. Guarded and silent: no mise, or a mise
/// that errors, must leave the probe unchanged.
fn mise_hook_snippet(shell: &str) -> &'static str {
    let name = Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    match name {
        "zsh" => {
            "command -v mise >/dev/null 2>&1 && eval \"$(mise hook-env -s zsh 2>/dev/null)\"; "
        }
        "bash" => {
            "command -v mise >/dev/null 2>&1 && eval \"$(mise hook-env -s bash 2>/dev/null)\"; "
        }
        "fish" => "command -v mise >/dev/null 2>&1 && mise hook-env -s fish 2>/dev/null | source; ",
        _ => "",
    }
}

/// Parses the `$PATH` line between the start and end markers, tolerating
/// any banner text a login shell's rc files print before or after them (an
/// `echo Welcome`, nvm's "Now using node ..."). Returns `None` when the start marker never
/// appears (spawn failure, timeout, or a marker the shell mangled).
fn parse_path_probe_output(stdout: &str) -> Option<String> {
    let start = stdout.find(PATH_MARKER_START)?;
    let after_start = &stdout[start + PATH_MARKER_START.len()..];
    let end = after_start
        .find(PATH_MARKER_END)
        .unwrap_or(after_start.len());
    let body = &after_start[..end];
    body.lines()
        .find(|line| !line.trim().is_empty())
        .map(str::to_string)
}

#[derive(Default)]
struct ShellEnvironment {
    path_dirs: Vec<PathBuf>,
    editor: Option<String>,
    folder_variables: Vec<(&'static str, PathBuf)>,
}
fn probe_shell_environment(server_home: Option<&Path>) -> ShellEnvironment {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    let mut command = login_shell_path_probe(&shell);
    if let Some(home) = server_home {
        command.current_dir(home);
        // Interactive zsh can take the MCP client's foreground terminal via
        // /dev/tty even with piped stdio. Start the probe in its own session.
        // SAFETY: the child only calls async-signal-safe setsid and converts
        // its errno to an OS error without allocating or taking locks.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(|| rustix::process::setsid().map(|_| ()).map_err(Into::into));
        }
    }
    let output = run_with_timeout(command, MARKER_END, SHELL_PROBE_TIMEOUT);
    ShellEnvironment {
        path_dirs: output
            .as_deref()
            .and_then(parse_path_probe_output)
            .map(|line| std::env::split_paths(&line).collect())
            .unwrap_or_default(),
        editor: output.as_deref().and_then(parse_terminal_editor),
        folder_variables: output
            .as_deref()
            .map(parse_folder_variables)
            .unwrap_or_default(),
    }
}

static ENVIRONMENT: OnceLock<ShellEnvironment> = OnceLock::new();

fn shell_environment() -> &'static ShellEnvironment {
    ENVIRONMENT.get_or_init(|| probe_shell_environment(None))
}

/// The editor and PATH come from the same login shell, once per app launch.
pub fn terminal_editor_command() -> Option<String> {
    shell_environment().editor.clone()
}

/// Opt in only for processes that can start without the shell’s variables.
static FOLDER_VARIABLES_FROM_LOGIN_SHELL: AtomicBool = AtomicBool::new(false);

/// From now on a folder variable that this process lacks is read from the
/// login shell: the same answer that gives `PATH`, so no second shell starts.
/// The desktop app starts the shell on its own thread: the app needs [`data_root`] to
/// open its history before the window loads, and should wait for the shell
/// as little as it can.
pub fn fill_folder_variables_from_login_shell() {
    FOLDER_VARIABLES_FROM_LOGIN_SHELL.store(true, Ordering::Relaxed);
    std::thread::spawn(shell_environment);
}

/// The same lookup for a server started by a GUI client. Run profile hooks
/// in the home directory, away from the client's current project. Wait for
/// the result before resolving any folders for the first tool call.
pub fn load_login_shell_folders(home: &Path) {
    ENVIRONMENT.get_or_init(|| probe_shell_environment(Some(home)));
    FOLDER_VARIABLES_FROM_LOGIN_SHELL.store(true, Ordering::Relaxed);
}

fn login_shell_folder_variables() -> &'static [(&'static str, PathBuf)] {
    if FOLDER_VARIABLES_FROM_LOGIN_SHELL.load(Ordering::Relaxed) {
        &shell_environment().folder_variables
    } else {
        &[]
    }
}

/// A variable that moves an agent's or a tool's folders, such as
/// `CODEX_HOME`. The one place that reads them. The process's own value
/// wins, an empty one too: it is what the person set for this start, and
/// what the CLI started the same way reads. The login shell fills only a
/// variable that the process lacks.
pub(crate) fn folder_variable(name: &str) -> Option<OsString> {
    std::env::var_os(name).or_else(|| {
        login_shell_folder_variables()
            .iter()
            .find(|(listed, _)| *listed == name)
            .map(|(_, folder)| folder.clone().into_os_string())
    })
}

/// Skill Studio's own data folder: the history behind Activity and Undo, the
/// `leases` locks that keep two writers off one skills folder, and its
/// caches. `$XDG_DATA_HOME/skill-studio`, else [`default_data_root`], with
/// the variable read as [`folder_variable`] reads every folder variable. The
/// CLI, the MCP server and the app all ask here: with a copy of this each,
/// the app started from the Dock kept a second history and second locks.
pub fn data_root(home: &Path) -> PathBuf {
    match folder_variable("XDG_DATA_HOME") {
        Some(folder) if !folder.is_empty() => PathBuf::from(folder).join("skill-studio"),
        _ => default_data_root(home),
    }
}

/// [`data_root`] when no `XDG_DATA_HOME` is set.
pub fn default_data_root(home: &Path) -> PathBuf {
    home.join(".local/share/skill-studio")
}

/// Gives a child the folder variables [`folder_variable`] answers with, so
/// the tool it starts (`npx skills`, `gh`) uses the same folders as the app.
/// A variable the command already sets or removes stays as it is.
pub fn set_folder_variables_for_child(command: &mut Command) {
    for (name, folder) in login_shell_folder_variables() {
        let decided = command.get_envs().any(|(key, _)| key == *name);
        if !decided && std::env::var_os(name).is_none() {
            command.env(name, folder);
        }
    }
}

/// Fallback directories checked when the login-shell `PATH` probe fails.
fn default_fallback_dirs() -> Vec<PathBuf> {
    fallback_dirs(
        std::env::var_os("HOME").map(PathBuf::from).as_deref(),
        std::env::var_os("MISE_DATA_DIR").map(PathBuf::from),
        std::env::var_os("FNM_DIR").map(PathBuf::from),
    )
}

/// Order: mise shims, Homebrew and `/usr/local`, then version-manager
/// installs. A shim with no version set falls through to the next `node` on
/// `PATH`, so it is safe first. Real installs come after Homebrew so that a
/// stale nvm Node does not beat a working system Node; the login-shell probe,
/// not this list, handles users whose Homebrew `node` is broken. fnm's
/// `fnm_multishells` symlinks are per shell session, so only its installed
/// versions are listed.
fn fallback_dirs(
    home: Option<&Path>,
    mise_data_dir: Option<PathBuf>,
    fnm_dir: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mise = mise_data_dir.or_else(|| home.map(|h| h.join(".local/share/mise")));
    if let Some(mise) = &mise {
        dirs.push(mise.join("shims"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    if let Some(home) = home {
        dirs.push(home.join(".volta/bin"));
    }
    let fnm_roots = match (fnm_dir, home) {
        (Some(fnm), _) => vec![fnm],
        (None, Some(home)) => vec![
            home.join(".local/share/fnm"),
            home.join("Library/Application Support/fnm"),
        ],
        (None, None) => Vec::new(),
    };
    for root in fnm_roots {
        dirs.extend(versioned_bin_dirs(
            &root.join("node-versions"),
            "installation/bin",
        ));
    }
    if let Some(home) = home {
        dirs.extend(nvm_node_bin_dirs(&home.join(".nvm/versions/node")));
    }
    if let Some(mise) = &mise {
        dirs.extend(versioned_bin_dirs(&mise.join("installs/node"), "bin"));
    }
    if let Some(home) = home {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".npm-global/bin"));
        dirs.push(home.join(".bun/bin"));
    }
    dirs
}

/// `<nvm_node_versions>/*/bin` for every version directory that exists,
/// newest first: nvm has no single
/// "current" symlink guaranteed to exist, so every installed version's `bin`
/// is a candidate. Returns nothing when `nvm_node_versions` itself doesn't
/// exist (no nvm installed).
fn nvm_node_bin_dirs(nvm_node_versions: &Path) -> Vec<PathBuf> {
    versioned_bin_dirs(nvm_node_versions, "bin")
}

/// `<root>/<version>/<bin_subpath>` for every version directory under
/// `root`, newest version first, so the first Node found on the fallback
/// list is the latest the manager installed.
fn versioned_bin_dirs(root: &Path, bin_subpath: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut versions: Vec<(Vec<u64>, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let key = version_key(&entry.file_name().to_string_lossy());
            (key, entry.path().join(bin_subpath))
        })
        .collect();
    // Names with no numeric part (mise's `lts` alias) key to an empty list
    // and sort last.
    versions.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    versions.into_iter().map(|(_, dir)| dir).collect()
}

/// Numeric components of a version directory name: `v20.11.0` -> `[20, 11, 0]`.
fn version_key(name: &str) -> Vec<u64> {
    name.trim_start_matches('v')
        .split('.')
        .map_while(|part| part.parse().ok())
        .collect()
}

fn cached_login_shell_path() -> Vec<PathBuf> {
    shell_environment().path_dirs.clone()
}

/// `ToolLookup` that resolves against the user's login-shell `PATH`
/// instead of the process's own (minimal, under `launchd`) `PATH`. Intended
/// for the desktop app; the CLI and MCP server keep using
/// [`PathToolLookup`], which uses the inherited `PATH`.
///
/// [`LoginShellToolLookup::new`] reads a process-wide environment cache: the shell spawns at most once per launch no matter how many
/// `Runtime`s (and so `LoginShellToolLookup` instances) the app builds.
/// [`LoginShellToolLookup::with_probe`] bypasses that cache entirely, so a
/// test that constructs its own fake probe can neither leak into another
/// test's real probe nor be forced to spawn a real shell.
pub struct LoginShellToolLookup {
    search_dirs: OnceLock<Vec<PathBuf>>,
    effective_dirs: OnceLock<Vec<PathBuf>>,
    probe: Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    fallback_dirs: Vec<PathBuf>,
}

impl LoginShellToolLookup {
    /// Builds a lookup that reads the process-wide login-shell `PATH`
    /// cache, probing the real login shell only on this process's first
    /// call to it.
    pub fn new() -> Self {
        let mut lookup = Self::with_probe(cached_login_shell_path);
        lookup.fallback_dirs = default_fallback_dirs();
        let mut applications = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            applications.insert(0, PathBuf::from(home).join("Applications"));
        }
        lookup
            .fallback_dirs
            .extend(application_resource_dirs(&applications));
        lookup
    }

    /// As [`LoginShellToolLookup::new`], with `probe` standing in for the
    /// real login-shell spawn. Not `pub`: only `new` and this module's
    /// tests construct a lookup with a chosen probe.
    fn with_probe(probe: impl Fn() -> Vec<PathBuf> + Send + Sync + 'static) -> Self {
        LoginShellToolLookup {
            search_dirs: OnceLock::new(),
            effective_dirs: OnceLock::new(),
            probe: Box::new(probe),
            fallback_dirs: Vec::new(),
        }
    }

    fn search_dirs(&self) -> &[PathBuf] {
        self.search_dirs.get_or_init(|| (self.probe)())
    }

    /// The probed login-shell `PATH` directories, running the probe on first
    /// call and reusing the cached result after. `pub` so a caller that also
    /// needs to spawn a child (`RealProcessSpawner::with_search_path`) can
    /// give that spawner the same directories this lookup resolved `npx`
    /// against, instead of probing the login shell a second time.
    pub fn dirs(&self) -> &[PathBuf] {
        self.effective_dirs.get_or_init(|| {
            let mut dirs = self.search_dirs().to_vec();
            for fallback in &self.fallback_dirs {
                if !dirs.contains(fallback) {
                    dirs.push(fallback.clone());
                }
            }
            dirs
        })
    }
}

impl Default for LoginShellToolLookup {
    fn default() -> Self {
        LoginShellToolLookup::new()
    }
}

impl ToolLookup for LoginShellToolLookup {
    fn find_binary(&self, name: &str) -> Option<PathBuf> {
        PathToolLookup::with_search_dirs(self.search_dirs().to_vec())
            .find_binary(name)
            .or_else(|| {
                PathToolLookup::with_search_dirs(self.fallback_dirs.clone()).find_binary(name)
            })
    }
    fn binary_on_path(&self, path: &Path) -> Option<bool> {
        Some(self.search_dirs().iter().any(|dir| {
            std::path::absolute(dir.join(path.file_name().unwrap_or_default()))
                .is_ok_and(|candidate| candidate == path)
        }))
    }
}

fn application_resource_dirs(applications: &[PathBuf]) -> Vec<PathBuf> {
    let mut bundles: Vec<_> = applications
        .iter()
        .flat_map(|root| {
            std::fs::read_dir(root)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
        })
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        })
        .collect();
    bundles.sort();
    bundles
        .into_iter()
        .flat_map(|bundle| {
            let resources = bundle.join("Contents/Resources");
            [
                resources.clone(),
                resources.join("bin"),
                resources.join("app/bin"),
            ]
        })
        .collect()
}
