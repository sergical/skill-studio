//! The actual CLI and the same local MCP server used for manual verification.
#![allow(clippy::unwrap_used)]

use std::process::Command;

#[test]
fn lists_only_the_selected_servers_catalog() {
    let status = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/served_skills.py"
        ))
        .arg(env!("CARGO_BIN_EXE_skill-studio"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .status()
        .unwrap();
    assert!(status.success());
}
