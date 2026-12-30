// ============================================================================
// Skills Module - gh_cli
// One place that spawns the `gh` CLI and classifies its failures. Every
// caller (`github_lookup`'s commit lookup, `skill_fork`'s tarball
// fetch) shells out through
// `run_gh` instead of building its own `Command`, so "not logged in" is
// detected the same way everywhere: `gh`'s own error text tells the user to
// run `gh auth login`.
// ============================================================================

use std::path::Path;
use std::process::Command;

use super::skill_process::{
    run_controlled_command_output, AddOperationControl, ControlledProcessError,
    MAX_PROCESS_OUTPUT_BYTES,
};

/// Why a `gh` invocation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhError {
    /// `gh`'s stderr told the user to run `gh auth login`.
    NotLoggedIn,
    /// Any other failure, with `gh`'s own message (stderr, falling back to
    /// stdout, falling back to a "failed to run gh" wrapper).
    Failed(String),
}

impl GhError {
    /// The message to show the user, regardless of which variant this is.
    pub fn message(&self) -> String {
        match self {
            GhError::NotLoggedIn => "Not logged into gh - run `gh auth login` first".to_string(),
            GhError::Failed(message) => message.clone(),
        }
    }
}

/// True when a `gh` error message indicates the user isn't logged in.
fn is_not_logged_in(message: &str) -> bool {
    skill_studio_host::is_gh_signed_out(message)
}

/// Runs `gh_bin <args>`, optionally piping `stdin` to it, and returns raw
/// stdout bytes on success. A non-zero exit is classified into
/// `GhError::NotLoggedIn` or `GhError::Failed` from `gh`'s own stderr (or
/// stdout, when stderr is empty).
pub(crate) fn run_gh(
    gh_bin: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>, GhError> {
    use std::io::Write;
    use std::process::Stdio;

    let mut cmd = Command::new(gh_bin);
    skill_studio_host::set_folder_variables_for_child(&mut cmd);
    cmd.args(args);
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    }
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut timing = skill_studio_host::telemetry::ProcessTiming::start(Path::new("gh"), &[]);
    let mut child = cmd
        .spawn()
        .map_err(|e| GhError::Failed(format!("Failed to run gh: {e}")))?;

    if let Some(input) = stdin {
        if let Some(mut child_stdin) = child.stdin.take() {
            let _ = child_stdin.write_all(input);
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|e| GhError::Failed(format!("Failed to run gh: {e}")))?;

    timing.succeeded = output.status.success();
    if timing.succeeded {
        return Ok(output.stdout);
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let message = if stderr.is_empty() { stdout } else { stderr };
    if is_not_logged_in(&message) {
        Err(GhError::NotLoggedIn)
    } else {
        Err(GhError::Failed(message))
    }
}

/// Runs a read-only `gh` call with Add operation cancellation, deadline, and
/// bounded output. Add's commit lookup uses this instead of `wait_with_output`.
/// Output past the bound is cut to its last bytes, so only use this for
/// output that is short or whose tail is enough.
pub(crate) fn run_gh_controlled(
    gh_bin: &Path,
    args: &[&str],
    control: &AddOperationControl,
) -> Result<Vec<u8>, GhError> {
    run_gh_limited(gh_bin, args, control, MAX_PROCESS_OUTPUT_BYTES)
}

/// As [`run_gh_controlled`] for output that must arrive whole, such as a file
/// from the contents API. Output that reaches `max_output_bytes` is an error,
/// never a truncated success.
pub(crate) fn run_gh_controlled_whole(
    gh_bin: &Path,
    args: &[&str],
    control: &AddOperationControl,
    max_output_bytes: usize,
) -> Result<Vec<u8>, GhError> {
    let stdout = run_gh_limited(gh_bin, args, control, max_output_bytes)?;
    if stdout.len() >= max_output_bytes {
        return Err(GhError::Failed(format!(
            "gh output reached the {max_output_bytes} byte limit"
        )));
    }
    Ok(stdout)
}

fn run_gh_limited(
    gh_bin: &Path,
    args: &[&str],
    control: &AddOperationControl,
    max_output_bytes: usize,
) -> Result<Vec<u8>, GhError> {
    let args = args
        .iter()
        .map(|arg| (*arg).to_string())
        .collect::<Vec<_>>();
    run_controlled_command_output(gh_bin, &args, None, control, max_output_bytes).map_err(|error| {
        match error {
            ControlledProcessError::Cancelled | ControlledProcessError::TimedOut => {
                GhError::Failed(error.into_message())
            }
            ControlledProcessError::Failed(message) if is_not_logged_in(&message) => {
                GhError::NotLoggedIn
            }
            ControlledProcessError::Failed(message) => GhError::Failed(message),
        }
    })
}
