#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]
use crate::test_home;

use std::net::TcpListener;

#[test]
fn feedback_refuses_when_telemetry_is_off() {
    assert!(skill_studio_host::telemetry::compiled_dsn().is_none());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".agents")).unwrap();
    std::fs::write(
        home.path().join(".agents/skill-studio.json"),
        r#"{"telemetry_enabled":false}"#,
    )
    .unwrap();
    let out = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home.path())
        .env_remove("SKILL_STUDIO_TELEMETRY")
        .env(
            "SKILL_STUDIO_SENTRY_DSN",
            format!("http://public@127.0.0.1:{port}/1"),
        )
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
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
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
