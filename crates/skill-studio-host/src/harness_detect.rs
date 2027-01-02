//! [`ProcessSpawner`] over the real OS process, for the `harnesses` op's
//! `--version` probe and the desktop's `npx`/`git` mutations.

use crate::probe_cache::{ProbeCache, ProbeKey};
use std::ffi::OsString;
use std::io::Read;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use skill_studio_core::ports::{CancelToken, ProcessOutput, ProcessSpawner, ProcessSpec};
use skill_studio_core::CoreError;

use crate::tools::is_executable_file;

/// How often [`RealProcessSpawner::run`] polls a running child for exit
/// while waiting for `ProcessSpec::timeout_ms`'s deadline.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// How long [`broken_node_reason`] lets `node --version` run. It runs on every
/// failed npx run, so a hanging `node` adds at most this long to the failure.
/// A healthy-but-slow start must not hit it either: on a loaded machine, or
/// on the first launch of a just-upgraded binary, a process start measured
/// up to 3.6 s, and a probe that gives up reports no cause.
const NODE_VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// Attempts and pause for [`spawn_retrying_busy`]: about half a second in all.
const BUSY_SPAWN_ATTEMPTS: u32 = 20;
const BUSY_SPAWN_BACKOFF: Duration = Duration::from_millis(25);

/// `command.spawn()`, retried while the program is "Text file busy"
/// (ETXTBSY). On Linux, exec of a file fails that way while any process still
/// holds it open for writing. A thread that has just written an executable
/// (an installer, a script, a test fixture) can have that descriptor copied
/// into a child that another thread forks at the same moment; the copy
/// closes when that child execs, within milliseconds. A real binary is
/// never busy for long, so a bounded retry is harmless and hides the race.
pub fn spawn_retrying_busy(command: &mut std::process::Command) -> std::io::Result<Child> {
    retry_when_busy(|| command.spawn())
}

fn retry_when_busy<T>(mut attempt: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut tries = 1;
    loop {
        match attempt() {
            Err(e)
                if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && tries < BUSY_SPAWN_ATTEMPTS =>
            {
                tries += 1;
                std::thread::sleep(BUSY_SPAWN_BACKOFF);
            }
            result => return result,
        }
    }
}

/// Gives the child its own file-creation mask, without a change to this
/// process, whose other threads create files too.
#[cfg(unix)]
#[allow(unsafe_code)]
fn set_umask(command: &mut Command, umask: u32) {
    use std::os::unix::process::CommandExt;
    let mask = rustix::fs::Mode::from_bits_truncate(umask as rustix::fs::RawMode);
    // SAFETY: the closure makes one `umask` system call, which is safe between fork and exec; it
    // allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(move || {
            rustix::process::umask(mask);
            Ok(())
        });
    }
}

/// Time allowed for EOF after process cleanup before stopping the readers.
const KILLED_READER_GRACE: Duration = Duration::from_millis(250);

/// Runs a child process with `std::process::Command` and waits for it to
/// exit, killing it if it outlives `ProcessSpec::timeout_ms`.
///
pub struct RealProcessSpawner {
    /// Directories searched to resolve a bare `ProcessSpec::program` and
    /// prepended to the child's `PATH`, ahead of this process's own. Empty
    /// for [`RealProcessSpawner::new`]: the CLI and MCP server already run
    /// under a terminal shell's full `PATH`, so they keep spawning exactly
    /// as before. Non-empty for [`RealProcessSpawner::with_search_path`],
    /// which the desktop app uses: launched from Finder, it inherits
    /// `launchd`'s minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`), where
    /// neither `npx` nor the `node` its `#!/usr/bin/env node` shebang needs
    /// can be found.
    search_dirs: Vec<PathBuf>,
    isolated_home: Option<PathBuf>,
    clock: Arc<dyn skill_studio_core::ports::Clock>,
    probes: Mutex<ProbeCache>,
    reader_grace: Duration,
    #[cfg(feature = "telemetry")]
    parent: Option<crate::telemetry::CommandSpan>,
}

impl RealProcessSpawner {
    /// Builds the spawner with an in-memory version-probe cache.
    pub fn new() -> Self {
        RealProcessSpawner {
            search_dirs: Vec::new(),
            isolated_home: None,
            clock: Arc::new(crate::clock::SystemClock::new()),
            probes: Mutex::new(ProbeCache::default()),
            reader_grace: KILLED_READER_GRACE,
            #[cfg(feature = "telemetry")]
            parent: crate::telemetry::CommandSpan::current(),
        }
    }

    /// Builds a production spawner whose cache is confined to the selected home.
    pub fn for_home(home: &Path, search_dirs: Vec<PathBuf>) -> Self {
        Self::with_search_path(search_dirs)
            .with_probe_cache(home.join(".skill-studio/version-probes.json"))
    }

    /// Reuses version probes across instances through an app-owned cache file.
    #[must_use]
    pub fn with_probe_cache(mut self, path: PathBuf) -> Self {
        self.probes = Mutex::new(ProbeCache::load(path));
        self
    }

    /// As [`RealProcessSpawner::new`], but resolving a bare `program` name
    /// against `search_dirs` first and prepending `search_dirs` to every
    /// child's `PATH` (unless `ProcessSpec::env` already sets `PATH`
    /// itself). Pass the same directories a `LoginShellToolLookup` probed,
    /// so the spawn agrees with whatever `find_binary` already promised the
    /// caller was there.
    pub fn with_search_path(search_dirs: Vec<PathBuf>) -> Self {
        RealProcessSpawner {
            search_dirs,
            ..Self::new()
        }
    }

    /// Confines inherited npm and Git configuration to an explicit home scope.
    #[must_use]
    pub fn with_isolated_home(mut self, home: PathBuf) -> Self {
        self.isolated_home = Some(home);
        self
    }

    /// Returns false when the deadline expires with the child still running.
    fn wait_for_exit(
        &self,
        child: &Child,
        spec: &ProcessSpec,
        started: Duration,
        cancel: &dyn CancelToken,
    ) -> Result<bool, CoreError> {
        loop {
            if cancel.is_cancelled() {
                return Err(CoreError::new(
                    skill_studio_core::ErrorCode::Cancelled,
                    "process cancelled",
                ));
            }
            // A busy machine can schedule this poll after the child exited.
            if child_exited_unreaped(child)
                .map_err(|e| CoreError::io(Path::new(&spec.program), e))?
            {
                return Ok(true);
            }
            if self.clock.monotonic().saturating_sub(started)
                >= Duration::from_millis(spec.timeout_ms)
            {
                return Ok(false);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    fn isolate_environment(
        &self,
        command: &mut Command,
        spec: &ProcessSpec,
    ) -> Result<(), CoreError> {
        let requested = command
            .get_envs()
            .find(|(key, _)| *key == "HOME")
            .and_then(|(_, value)| value)
            .map(PathBuf::from);
        let isolated = self.isolated_home.is_some();
        let Some(home) = self
            .isolated_home
            .clone()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        else {
            return Ok(());
        };
        let staged = requested
            .as_ref()
            .filter(|path| path.starts_with(home.join(".agents/skill-studio-journal")));
        if let Some(stage) = staged {
            // Only Git and gh switch home, via the launchers in the stage.
            // Keep Node shims working without exposing live installer roots.
            let path = self.effective_path(spec);
            let tools = stage.join(".skill-studio-tools");
            let search =
                std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(&path)))
                    .map_err(|e| CoreError::new(skill_studio_core::ErrorCode::Io, e.to_string()))?;
            let tool_dir = |key, default: &str| {
                crate::tools::folder_variable(key)
                    .filter(|v| !isolated && !v.is_empty())
                    .map_or_else(|| home.join(default), PathBuf::from)
            };
            let config = tool_dir("XDG_CONFIG_HOME", ".config");
            let data = tool_dir("XDG_DATA_HOME", ".local/share");
            // Otherwise the Vite Plus npx shim downloads Node into every stage.
            if data.join("vite-plus/js_runtime/node").is_dir() {
                command.env("XDG_DATA_HOME", &data);
            }
            command
                .env("SKILL_STUDIO_TOOL_HOME", &home)
                .env("SKILL_STUDIO_TOOL_CONFIG", &config)
                .env("SKILL_STUDIO_TOOL_PATH", path)
                .env("PATH", search);
            for (key, dir) in [
                ("VOLTA_HOME", home.join(".volta")),
                ("MISE_DATA_DIR", data.join("mise")),
                ("MISE_CONFIG_DIR", config.join("mise")),
                ("ASDF_DATA_DIR", home.join(".asdf")),
            ] {
                if std::env::var_os(key).is_none() {
                    command.env(key, dir);
                }
            }
            if !isolated {
                for (name, relative) in [
                    ("npm_config_cache", ".npm"),
                    ("npm_config_userconfig", ".npmrc"),
                ] {
                    if std::env::var_os(name).is_none()
                        && std::env::var_os(name.to_ascii_uppercase()).is_none()
                    {
                        command.env(name, home.join(relative));
                    }
                }
            }
        }
        if !isolated {
            return Ok(());
        }
        // The caller's npm and git settings point outside `home`. What the spec
        // set is Skill Studio's own and stays.
        let set_by_spec: Vec<_> = command
            .get_envs()
            .filter_map(|(key, value)| value.map(|_| key.to_os_string()))
            .collect();
        let keys: Vec<_> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| {
                let name = key.to_string_lossy().to_ascii_lowercase();
                !set_by_spec.contains(key)
                    && (name.starts_with("npm_config_")
                        || name == "git_config"
                        || name.starts_with("git_config_"))
            })
            .collect();
        for key in keys {
            command.env_remove(key);
        }
        for (name, path) in [
            ("cache", home.join(".npm")),
            ("userconfig", home.join(".npmrc")),
            ("globalconfig", home.join(".npm-global/etc/npmrc")),
            ("prefix", home.join(".npm-global")),
        ] {
            command
                .env(format!("npm_config_{name}"), &path)
                .env(format!("NPM_CONFIG_{}", name.to_ascii_uppercase()), path);
        }
        command
            .env("HOME", staged.unwrap_or(&home))
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1");
        Ok(())
    }

    /// The `PATH` `run` gives the child for `spec`.
    fn effective_path(&self, spec: &ProcessSpec) -> OsString {
        if let Some((_, value)) = spec.env.iter().find(|(key, _)| key == "PATH") {
            return OsString::from(value);
        }
        if self.search_dirs.is_empty() {
            return std::env::var_os("PATH").unwrap_or_default();
        }
        child_path(&self.search_dirs)
    }

    /// For a failed `npx` or skills CLI run, appends one `Ran:` line naming the program,
    /// its argv, and the `node` on the child's `PATH`, so a wrong Node
    /// (Homebrew's instead of the user's mise) shows in the error. When that
    /// `node` cannot start at all, the output says so instead of passing on
    /// npx's raw dyld text. Never reads environment values or tokens.
    fn describe_failed_installer(
        &self,
        spec: &ProcessSpec,
        program: &Path,
        mut output: ProcessOutput,
    ) -> ProcessOutput {
        let is_installer = Path::new(&spec.program)
            .file_name()
            .is_some_and(|n| n == "npx")
            || crate::own_skills_cli::is_own_skills_cli(&spec.args);
        if !is_installer || output.status == Some(0) {
            return output;
        }
        let path = self.effective_path(spec);
        let node = std::env::split_paths(&path)
            .map(|dir| dir.join("node"))
            .find(|candidate| is_executable_file(candidate));
        if let Some(node) = &node {
            if let Some(broken) = broken_node_reason(node, &path) {
                output.stderr = format!("The Node at {} is broken: {broken}", node.display());
            }
        }
        let node_text = node.map_or_else(|| "not found".to_string(), |n| n.display().to_string());
        let mut line = format!("Ran: {}", program.display());
        for arg in &spec.args {
            line.push(' ');
            line.push_str(arg);
        }
        line.push_str(" (node: ");
        line.push_str(&node_text);
        line.push(')');
        if !output.stderr.is_empty() && !output.stderr.ends_with('\n') {
            output.stderr.push('\n');
        }
        output.stderr.push_str(&line);
        output
    }
}

/// The first dyld "Library not loaded" line from `node --version`, when
/// `node` fails to start for that reason. `None` for a working Node or any
/// other failure.
fn broken_node_reason(node: &Path, path: &OsString) -> Option<String> {
    let mut command = std::process::Command::new(node);
    command
        .arg("--version")
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = spawn_retrying_busy(&mut command).ok()?;
    let stderr_reader = child.stderr.take().map(spawn_drain::<ChildStderr>);
    let start = Instant::now();
    let exited = loop {
        match child_exited_unreaped(&child) {
            Ok(true) => break true,
            Ok(false) if start.elapsed() < NODE_VERSION_TIMEOUT => {
                std::thread::sleep(POLL_INTERVAL);
            }
            _ => break false,
        }
    };
    let tree_stopped = stop_leftovers(&child, exited);
    let _ = child.kill();
    let status = child.wait();
    let stderr = join_killed_reader(stderr_reader, KILLED_READER_GRACE);
    if !exited || !tree_stopped {
        return None;
    }
    let status = status.ok()?;
    if status.success() {
        return None;
    }
    String::from_utf8_lossy(&stderr)
        .lines()
        .find(|line| line.contains("Library not loaded"))
        .map(|line| line.trim().to_string())
}

impl Default for RealProcessSpawner {
    fn default() -> Self {
        RealProcessSpawner::new()
    }
}

/// A reader with an explicit stop signal. Must start before the
/// caller polls the child for exit: a child that writes more than the pipe
/// buffer (about 64 KB) and isn't read blocks on that write forever, so
/// `try_wait` would never see it exit and the caller would always hit its
/// deadline instead of its real completion.
struct PipeDrain {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Vec<u8>>,
}

impl PipeDrain {
    fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }
}

fn spawn_drain<R: Read + AsFd + Send + 'static>(mut pipe: R) -> PipeDrain {
    let stop = Arc::new(AtomicBool::new(false));
    let cancelled = stop.clone();
    let handle = std::thread::spawn(move || {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};
        let mut output = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            let mut descriptors = [PollFd::new(&pipe, PollFlags::IN)];
            let timeout = Timespec {
                tv_sec: 0,
                tv_nsec: 10_000_000,
            };
            match poll(&mut descriptors, Some(&timeout)) {
                Ok(0) => {
                    if cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    continue;
                }
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => break,
            }
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
            if cancelled.load(Ordering::Acquire) {
                break;
            }
        }
        output
    });
    PipeDrain { stop, handle }
}

#[cfg(unix)]
fn signal_process_group(pid: u32, signal: rustix::process::Signal) -> bool {
    rustix::process::Pid::from_raw(pid.cast_signed())
        .is_some_and(|pid| rustix::process::kill_process_group(pid, signal).is_ok())
}

#[cfg(unix)]
fn kill_process_group(pid: u32) -> bool {
    signal_process_group(pid, rustix::process::Signal::KILL)
}

/// Stops what `child` left running. Once it has exited, the system has given
/// its children another parent, so only its process group still leads to
/// them. A walk over all processes would find nothing, and it takes about
/// 80 ms with 700 processes running.
fn stop_leftovers(child: &Child, exited: bool) -> bool {
    if exited {
        let _ = kill_process_group(child.id());
        return true;
    }
    kill_process_tree(child.id())
}

#[cfg(unix)]
fn kill_process_tree(pid: u32) -> bool {
    kill_process_tree_before_collect(pid, || {})
}

fn kill_process_tree_before_collect(pid: u32, before_collect: impl FnOnce()) -> bool {
    let _ = signal_process_group(pid, rustix::process::Signal::STOP);
    before_collect();
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let Ok(mut system) = System::new() else {
        let _ = kill_process_group(pid);
        return false;
    };
    let mut descendants = vec![Pid::from_u32(pid)];
    let mut identities = Vec::new();
    for _ in 0..8 {
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        let previous_count = descendants.len();
        let mut index = 0;
        while index < descendants.len() {
            let parent = descendants[index];
            for process in system.processes().values() {
                if process.parent() == Some(parent) && !descendants.contains(&process.pid()) {
                    descendants.push(process.pid());
                }
            }
            index += 1;
        }
        for pid in &descendants {
            if !identities
                .iter()
                .any(|entry: &ProcessIdentity| entry.pid == *pid)
            {
                if let Some(process) = system.process(*pid) {
                    identities.push(ProcessIdentity {
                        pid: *pid,
                        start: process.start_time(),
                        parent: process.parent(),
                    });
                }
            }
        }
        for identity in identities.iter().skip(1) {
            if process_in_group(identity.pid, pid) {
                continue;
            }
            signal_snapshot_process_with(
                identity,
                &identities,
                &mut system,
                rustix::process::Signal::STOP,
            );
        }
        if descendants.len() == previous_count {
            break;
        }
    }
    for identity in identities.iter().skip(1).rev() {
        if !process_in_group(identity.pid, pid) {
            signal_snapshot_process(identity, &identities, &mut system);
        }
    }
    let _ = kill_process_group(pid);
    for _ in 0..100 {
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        let mut index = 0;
        while index < descendants.len() {
            let parent = descendants[index];
            for process in system.processes().values() {
                if process.parent() == Some(parent) && !descendants.contains(&process.pid()) {
                    descendants.push(process.pid());
                    identities.push(ProcessIdentity {
                        pid: process.pid(),
                        start: process.start_time(),
                        parent: process.parent(),
                    });
                }
            }
            index += 1;
        }
        for identity in identities.iter().skip(1).rev() {
            if !process_in_group(identity.pid, pid) {
                signal_snapshot_process(identity, &identities, &mut system);
            }
        }
        let _ = kill_process_group(pid);
        if descendants.iter().all(|pid| {
            system.process(*pid).is_none_or(|process| {
                matches!(
                    process.status(),
                    sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
                )
            })
        }) {
            return true;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    false
}

fn process_in_group(process: sysinfo::Pid, group: u32) -> bool {
    rustix::process::Pid::from_raw(process.as_u32().cast_signed())
        .and_then(|pid| rustix::process::getpgid(Some(pid)).ok())
        .is_some_and(|pid| pid.as_raw_nonzero().get() as u32 == group)
}

// A descendant can start a new session and retain the write end after a group kill.
// Stop polling and close our read end before joining in that case.
fn join_killed_reader(reader: Option<PipeDrain>, grace: Duration) -> Vec<u8> {
    let Some(reader) = reader else {
        return Vec::new();
    };
    let deadline = Instant::now() + grace;
    while !reader.is_finished() && Instant::now() < deadline {
        std::thread::sleep(POLL_INTERVAL);
    }
    reader.stop.store(true, Ordering::Release);
    reader.handle.join().unwrap_or_default()
}

#[derive(Clone)]
struct ProcessIdentity {
    pid: sysinfo::Pid,
    start: u64,
    parent: Option<sysinfo::Pid>,
}

fn signal_snapshot_process(
    identity: &ProcessIdentity,
    snapshot: &[ProcessIdentity],
    system: &mut sysinfo::System,
) -> bool {
    signal_snapshot_process_with(identity, snapshot, system, rustix::process::Signal::KILL)
}

fn signal_snapshot_process_with(
    identity: &ProcessIdentity,
    snapshot: &[ProcessIdentity],
    system: &mut sysinfo::System,
    signal: rustix::process::Signal,
) -> bool {
    #[cfg(target_os = "linux")]
    let descriptor = {
        use rustix::process::{pidfd_open, Pid, PidfdFlags};
        let Some(pid) = Pid::from_raw(identity.pid.as_u32().cast_signed()) else {
            return false;
        };
        let Ok(fd) = pidfd_open(pid, PidfdFlags::empty()) else {
            return false;
        };
        fd
    };
    let pids: Vec<_> = snapshot.iter().map(|entry| entry.pid).collect();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&pids),
        true,
        sysinfo::ProcessRefreshKind::nothing().without_tasks(),
    );
    if !identity_chain_matches(identity, snapshot, system) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        rustix::process::pidfd_send_signal(&descriptor, signal).is_ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        // macOS has no pidfd. Exit and PID reuse can still occur after this check.
        rustix::process::Pid::from_raw(identity.pid.as_u32().cast_signed())
            .is_some_and(|pid| rustix::process::kill_process(pid, signal).is_ok())
    }
}

fn identity_chain_matches(
    identity: &ProcessIdentity,
    snapshot: &[ProcessIdentity],
    system: &sysinfo::System,
) -> bool {
    let mut current = identity;
    loop {
        if !system.process(current.pid).is_some_and(|process| {
            process.start_time() == current.start && process.parent() == current.parent
        }) {
            return false;
        }
        let Some(parent) = snapshot
            .iter()
            .find(|entry| Some(entry.pid) == current.parent)
        else {
            return true;
        };
        current = parent;
    }
}

fn child_exited_unreaped(child: &Child) -> std::io::Result<bool> {
    use rustix::process::{waitid, Pid, WaitId, WaitIdOptions};
    // WNOWAIT retains the leader PID and PGID until cleanup has signalled the group.
    waitid(
        WaitId::Pid(Pid::from_child(child)),
        WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
    )
    .map(|status| status.is_some())
    .map_err(Into::into)
}

impl ProcessSpawner for RealProcessSpawner {
    fn run(
        &self,
        spec: &ProcessSpec,
        cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::new(
                skill_studio_core::ErrorCode::Cancelled,
                "process cancelled",
            ));
        }
        let program = resolve_program(&spec.program, &self.search_dirs);
        let probe_key = if spec.args == ["--version"] && spec.cwd.is_none() && spec.env.is_empty() {
            let path = if program.is_absolute() {
                Some(program.clone())
            } else {
                std::env::split_paths(&self.effective_path(spec))
                    .map(|dir| dir.join(&program))
                    .find(|path| is_executable_file(path))
            };
            path.and_then(|path| ProbeKey::read_with_path(&path, self.effective_path(spec)))
        } else {
            None
        };
        if let Some(output) = probe_key.as_ref().and_then(|key| {
            self.probes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(key)
        }) {
            return Ok(output);
        }
        let mut command = std::process::Command::new(&program);
        command.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in &spec.env {
            if value.is_empty() {
                command.env_remove(key);
            } else {
                command.env(key, value);
            }
        }
        if !self.search_dirs.is_empty() && !spec.env.iter().any(|(key, _)| key == "PATH") {
            command.env("PATH", child_path(&self.search_dirs));
        }
        crate::tools::set_folder_variables_for_child(&mut command);
        self.isolate_environment(&mut command, spec)?;
        // No stdin: the MCP server's JSON-RPC stream must not reach a child,
        // and a CLI that asks a question then fails instead of waiting.
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
            if let Some(umask) = spec.umask {
                set_umask(&mut command, umask);
            }
        }
        #[cfg(feature = "telemetry")]
        let mut timing = crate::telemetry::ProcessTiming::with_parent(
            Path::new(&spec.program),
            &spec.args,
            self.parent,
        );
        let start = self.clock.monotonic();
        let mut child = spawn_retrying_busy(&mut command)
            .map_err(|e| CoreError::io(Path::new(&spec.program), e))?;

        // Drain both pipes concurrently with the poll loop below, not after
        // it: see `spawn_drain`'s doc comment.
        let stdout_reader: Option<PipeDrain> = child.stdout.take().map(spawn_drain::<ChildStdout>);
        let stderr_reader: Option<PipeDrain> = child.stderr.take().map(spawn_drain::<ChildStderr>);

        let exit_status = self.wait_for_exit(&child, spec, start, cancel);
        let tree_stopped = stop_leftovers(&child, matches!(exit_status, Ok(true)));
        let _ = child.kill();
        let status = child
            .wait()
            .map_err(|e| CoreError::io(Path::new(&spec.program), e))?;
        if !tree_stopped {
            join_killed_reader(stdout_reader, self.reader_grace);
            join_killed_reader(stderr_reader, self.reader_grace);
            return Err(CoreError::new(
                skill_studio_core::ErrorCode::Io,
                "probe process tree did not stop",
            ));
        }
        match exit_status {
            Ok(true) => {}
            stopped => {
                let stdout = join_killed_reader(stdout_reader, self.reader_grace);
                let stderr = join_killed_reader(stderr_reader, self.reader_grace);
                return stopped.map(|_| ProcessOutput {
                    status: None,
                    stdout: String::from_utf8_lossy(&stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&stderr).into_owned(),
                    timed_out: true,
                });
            }
        }
        #[cfg(feature = "telemetry")]
        {
            timing.succeeded = status.success();
        }
        let stdout = join_killed_reader(stdout_reader, self.reader_grace);
        let stderr = join_killed_reader(stderr_reader, self.reader_grace);
        let output = self.describe_failed_installer(
            spec,
            &program,
            ProcessOutput {
                status: status.code(),
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
                timed_out: false,
            },
        );
        if let Some(key) = probe_key {
            // A binary replaced during the probe must not populate the old fingerprint.
            if key.is_current() {
                self.probes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .put(key, &output);
            }
        }
        Ok(output)
    }
}

/// Resolves `program` to an absolute path under `search_dirs` when it is
/// a bare name (no `/`); falls back to `program` unchanged otherwise, or
/// when no `search_dirs` entry has it (`std::process::Command` then
/// resolves it against the child's own `PATH`, set below).
pub fn resolve_program(program: &str, search_dirs: &[PathBuf]) -> PathBuf {
    if program.contains('/') {
        return PathBuf::from(program);
    }
    search_dirs
        .iter()
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable_file(candidate))
        .unwrap_or_else(|| PathBuf::from(program))
}

/// `search_dirs` joined with this process's own `PATH`, for a child that
/// needs to resolve a second binary itself (`npx`'s `#!/usr/bin/env
/// node` shebang needs `node` on the child's `PATH`, not just its own
/// `argv[0]` resolved).
pub fn child_path(search_dirs: &[PathBuf]) -> OsString {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    // A dir containing the PATH separator can't be represented in a
    // joined PATH string. Skip just that dir instead of letting
    // `join_paths` fail and falling back to `inherited` alone, which
    // would silently drop every other `search_dirs` entry too.
    let search_dirs = search_dirs
        .iter()
        .filter(|dir| !dir.as_os_str().to_string_lossy().contains(':'))
        .cloned();
    // An empty (unset or "") inherited PATH must contribute nothing, not
    // an empty path segment: `split_paths` on "" yields one empty
    // component, which `Command` resolves as the child's cwd - for
    // `npx` that is a project folder, not a directory to trust bare
    // names from.
    let inherited_dirs: Vec<PathBuf> = if inherited.is_empty() {
        Vec::new()
    } else {
        std::env::split_paths(&inherited).collect()
    };
    std::env::join_paths(search_dirs.chain(inherited_dirs)).unwrap_or(inherited)
}
