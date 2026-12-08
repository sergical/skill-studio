#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]
#[path = "support/test_home.rs"]
mod test_home;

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
