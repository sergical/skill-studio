#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]
#[path = "support/test_home.rs"]
mod test_home;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[test]
fn feedback_refuses_when_telemetry_is_off() {
    let home = tempfile::tempdir().unwrap();
    let out = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home.path())
        .args([
            "feedback",
            "--task",
            "The scan failed",
            "--kind",
            "broken",
            "--impact",
            "blocked",
            "--description",
            "Scan returned nothing and I expected the skill list.",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("Telemetry is off, so feedback is not sent."),
        "{stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// Flow: CLI feedback with telemetry on against a loopback Sentry.
/// Expectation: JSON prints the event id that arrives in the envelope.
#[test]
fn feedback_delivers_a_report_over_loopback() {
    assert!(
        skill_studio_host::telemetry::compiled_dsn().is_none(),
        "this test needs a CLI built without SKILL_STUDIO_SENTRY_DSN; a compiled destination would receive the report instead of the local receiver"
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header_end = header_end + 4;
                        let headers = String::from_utf8_lossy(&buf[..header_end]);
                        let content_length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                if name.eq_ignore_ascii_case("content-length") {
                                    value.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        while buf.len() < header_end + content_length {
                            let n = stream.read(&mut chunk).unwrap_or(0);
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        let body = buf[header_end..header_end + content_length].to_vec();
                        let _ = tx.send(body);
                        break;
                    }
                }
            }
        }
        let body = b"{\"id\":\"ok\"}";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            String::from_utf8_lossy(body)
        );
        let _ = stream.write_all(response.as_bytes());
    });

    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".agents")).unwrap();
    std::fs::write(
        home.path().join(".agents/skill-studio.json"),
        r#"{"telemetry_enabled":true}"#,
    )
    .unwrap();
    let dsn = format!("http://public@127.0.0.1:{port}/1");
    let out = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home.path())
        .env("SKILL_STUDIO_TELEMETRY", "1")
        .env("SKILL_STUDIO_SENTRY_DSN", &dsn)
        .args([
            "feedback",
            "--task",
            "The scan failed",
            "--kind",
            "broken",
            "--impact",
            "blocked",
            "--description",
            "Scan returned nothing and I expected the skill list.",
            "--tool",
            "scan",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={} stdout={}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let printed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let feedback_id = printed["feedback_id"].as_str().expect("feedback_id");
    assert!(!feedback_id.is_empty(), "{printed}");

    let body = rx.recv_timeout(Duration::from_secs(3)).expect("POST body");
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("\"type\":\"feedback\""), "{text}");
    let event_id = text
        .split('\n')
        .find_map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).ok()?;
            value
                .get("event_id")
                .and_then(|id| id.as_str())
                .map(str::to_owned)
        })
        .expect("envelope event_id");
    assert_eq!(event_id, feedback_id, "{text}");
    assert!(text.contains("\"source\":\"cli\""), "{text}");
    assert!(text.contains("The scan failed"), "{text}");
    assert!(text.contains("\"feedback.tool\":\"scan\""), "{text}");
    assert!(
        text.contains("Scan returned nothing and I expected the skill list."),
        "{text}"
    );
}
