// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `skill-studio scan --json | head` once panicked when `head` closed the
//! pipe first, and the panic went to Sentry as a crash. The reader here has
//! closed the pipe before the CLI starts, so its first write fails.

#[path = "support/test_home.rs"]
mod test_home;

#[test]
fn output_to_a_closed_pipe_ends_quietly_with_the_sigpipe_status() {
    let home = test_home::TestHome::default();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = home
        .command(env!("CARGO_BIN_EXE_skill-studio"))
        .args(["scan", "--json"])
        .stdout(writer)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.is_empty(), "stderr: {stderr}");
    // 141 is what a shell reports for a process SIGPIPE ended, so either is
    // the quiet ending a reader of `| head` expects.
    let ended_by_sigpipe =
        std::os::unix::process::ExitStatusExt::signal(&output.status) == Some(13);
    assert!(
        output.status.code() == Some(141) || ended_by_sigpipe,
        "status: {:?}",
        output.status
    );
}
