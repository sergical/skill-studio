//! `tools/random-ops.py` on this build's CLI: random add, update, park, remove
//! and undo with the real `npx skills`. The `skills-cli-contract` CI job runs
//! it through its `skills_cli_contract` name filter.

use std::path::Path;
use std::process::Command;

use crate::undo_fixtures;

#[test]
#[ignore = "requires npm registry access to fetch the pinned skills CLI"]
fn skills_cli_contract_random_ops_keep_user_folders_and_undo_everything() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/random-ops.py");
    let output = Command::new("python3")
        .arg(script)
        .arg("--cli")
        .arg(undo_fixtures::cli_binary())
        .args(["--seconds", "0"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
