// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! `skill-studio mcp` serves MCP over stdio: stdout carries JSON-RPC and
//! nothing else.

#[allow(dead_code)]
#[path = "support/test_home.rs"]
mod test_home;

use std::io::{BufRead, BufReader, Read, Write};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

/// Flow: spawn `skill-studio mcp`, send `initialize`, `initialized` and
/// `tools/list`, then close stdin.
/// Expectation: the server names itself `skill-studio`, lists
/// `skill_usage`, and every stdout line is a JSON-RPC message.
/// A failure means an agent cannot start the server from the CLI, or
/// stray output breaks the channel.
#[test]
fn mcp_subcommand_answers_initialize_and_tools_list_over_stdio() {
    let home = tempfile::tempdir().unwrap();
    let mut child = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home.path())
        .arg("mcp")
        .env("HOME", home.path())
        .env("SKILL_STUDIO_HOME", home.path())
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn skill-studio mcp");
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();

    let (lines_tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if lines_tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let next = || -> serde_json::Value {
        let line = lines
            .recv_timeout(Duration::from_mins(1))
            .expect("the server should answer within a minute");
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"))
    };

    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"cli-test","version":"0"}}}}}}"#
    )
    .unwrap();
    let init = next();
    assert_eq!(init["id"], 1, "{init}");
    assert_eq!(
        init["result"]["serverInfo"]["name"], "skill-studio",
        "{init}"
    );
    let instructions = init["result"]["instructions"].as_str().unwrap_or("");
    assert!(
        instructions.contains("crash reports"),
        "the server instructions must say what telemetry sends: {init}"
    );
    assert!(
        instructions.contains("SKILL_STUDIO_TELEMETRY=0"),
        "the server instructions must say how to turn telemetry off: {init}"
    );

    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
    let list = next();
    assert_eq!(list["id"], 2, "{list}");
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(
        tools.iter().any(|tool| tool["name"] == "skill_usage"),
        "{list}"
    );

    drop(stdin);
    for _ in 0..600 {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = child.try_wait().unwrap();
    if status.is_none() {
        child.kill().ok();
    }
    assert!(
        status.is_some_and(|s| s.success()),
        "the server should exit 0 when stdin closes, got {status:?}"
    );
    while let Ok(line) = lines.try_recv() {
        serde_json::from_str::<serde_json::Value>(&line)
            .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"));
    }
}

struct UndoMcp {
    child: std::process::Child,
    input: std::process::ChildStdin,
    lines: mpsc::Receiver<String>,
    next_id: u64,
    reader: Option<std::thread::JoinHandle<std::process::ChildStdout>>,
}

impl UndoMcp {
    fn start(home: &std::path::Path, command: std::process::Command) -> Self {
        let mut session = Self::uninitialized(home, command);
        session.rpc("initialize",&serde_json::json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"undo-test","version":"0"}}));
        writeln!(
            session.input,
            "{}",
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        session
    }

    fn uninitialized(home: &std::path::Path, mut command: std::process::Command) -> Self {
        let mut child = command
            .arg("mcp")
            .env("HOME", home)
            .env("SKILL_STUDIO_HOME", home)
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(&mut stdout).lines() {
                if sender.send(line.unwrap()).is_err() {
                    break;
                }
            }
            stdout
        });
        Self {
            child,
            input,
            lines,
            next_id: 1,
            reader: Some(reader),
        }
    }

    fn rpc(&mut self, method: &str, params: &serde_json::Value) -> serde_json::Value {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.input,
            "{}",
            serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_mins(1))
                .expect("MCP must answer the test request");
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            if response["id"] == id {
                assert!(response["error"].is_null(), "{response}");
                return response["result"].clone();
            }
        }
    }
}

impl Drop for UndoMcp {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

#[test]
fn stopping_mcp_before_initialize_exits_while_the_client_keeps_stdin_open() {
    // SIGTERM is a clean stop (0); Ctrl-C is an interrupt, which shells and
    // the npm launcher expect to see as 130.
    for (signal, code) in [("-TERM", 0), ("-INT", 130)] {
        let home = tempfile::tempdir().unwrap();
        let mut server = UndoMcp::uninitialized(
            home.path(),
            test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home.path()),
        );
        // A pre-initialize ping proves the server has entered the handshake and installed its handlers.
        server.rpc("ping", &serde_json::json!({}));
        assert!(test_home::command("/bin/kill", home.path())
            .args([signal, &server.child.id().to_string()])
            .status()
            .unwrap()
            .success());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while server.child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let status = server.child.try_wait().unwrap();
        assert_eq!(
            status.and_then(|status| status.code()),
            Some(code),
            "{signal}: MCP did not stop during initialization with {code}: {status:?}"
        );
    }
}

#[test]
fn stopping_mcp_reaps_the_running_update_check_with_stdin_still_open() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join(".agents");
    let skill = agents.join("skills/sample");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: sample\ndescription: Example\n---\n",
    )
    .unwrap();
    std::fs::write(agents.join(".skill-lock.json"), serde_json::json!({
        "version":3, "skills":{"sample":{"source":"vendor/sample","sourceType":"github",
            "sourceUrl":"https://github.com/vendor/sample","skillPath":"plugins/sample/SKILL.md",
            "skillFolderHash":"0000000000000000000000000000000000000000",
            "installedAt":"2026-11-01T00:00:00Z","updatedAt":"2026-11-01T00:00:00Z"}}
    }).to_string()).unwrap();
    let gh = home.path().join("gh");
    std::fs::write(
        &gh,
        "#!/bin/sh\necho $$ > \"$HOME/gh.pid\"\nexec /bin/sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home.path());
    command.env("PATH", home.path());
    let mut server = UndoMcp::start(home.path(), command);
    writeln!(server.input, "{}", serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"outdated","arguments":{}}})).unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let gh_pid = loop {
        if let Some(pid) = std::fs::read_to_string(home.path().join("gh.pid"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            break pid.to_string();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "GitHub lookup did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let signal = |flag: &str, pid: &str| {
        test_home::command("/bin/kill", home.path())
            .args([flag, pid])
            .output()
            .unwrap()
            .status
            .success()
    };
    // The client stops reading stdout while one request still owns a child.
    drop(std::mem::replace(&mut server.lines, mpsc::channel().1));
    writeln!(
        server.input,
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":3,"method":"ping"})
    )
    .unwrap();
    let mut output = server.reader.take().unwrap().join().unwrap();
    // An echoed ID larger than a stdio pipe keeps the response in flight
    // until the client identifies the reply and disconnects.
    let id = format!("shutdown-ping-{}", "r".repeat(2 * 1024 * 1024));
    writeln!(
        server.input,
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":id,"method":"ping"})
    )
    .unwrap();
    let mut prefix = [0; 128];
    output.read_exact(&mut prefix).unwrap();
    let prefix = std::str::from_utf8(&prefix).unwrap();
    assert!(prefix.contains(r#""id":"shutdown-ping-rrrr"#), "{prefix}");
    assert!(
        signal("-0", &gh_pid),
        "GitHub lookup ended before disconnect"
    );
    drop(output);
    assert!(signal("-TERM", &server.child.id().to_string()));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let alive = signal("-0", &gh_pid);
    if alive {
        signal("-KILL", &gh_pid);
    }
    assert!(!alive, "GitHub lookup survived server shutdown");
    assert!(
        server.child.try_wait().unwrap().is_some(),
        "MCP did not exit while the client kept stdin open"
    );
}
