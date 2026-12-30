//! Every test file of this crate, built as one program.
//!
//! Cargo builds one program per file in `tests/`, and each links the whole
//! crate again: 30 times here. `autotests = false` in `Cargo.toml` turns
//! that off, so a new file needs a `mod` line below. Run one file with
//! `cargo test --workspace --all-features <file name>::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

// Helpers that several files share.
#[path = "support/headless.rs"]
mod headless;
#[path = "support/park_display.rs"]
mod park_display_fixture;
#[path = "support/park_dotagents.rs"]
mod park_dotagents;
#[path = "support/test_home.rs"]
mod test_home;
#[path = "support/undo_fixtures.rs"]
mod undo_fixtures;

mod agent_home_env;
mod batch_park;
mod closed_pipe;
mod doctor_scope;
mod envelope;
mod extras;
mod feedback;
mod flow_parity;
mod help;
mod installer_environment;
mod invocation_parity;
mod library;
mod links;
mod listing;
mod listing_cost;
mod mcp_stdio;
mod pack;
mod park_display;
mod process_scope;
mod random_ops;
mod review;
mod served_skills;
mod sessions;
mod short_answers;
mod surface_parity;
mod target_by_name;
mod telemetry;
mod undo_fidelity;
mod usage;
mod version;
mod write_contention;

/// A file without a `mod` line is not compiled, so its tests never run.
#[test]
fn every_test_file_is_listed() {
    let listed = include_str!("integration.rs");
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let missing: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let name = name.strip_suffix(".rs")?.to_owned();
            (name != "integration" && !listed.contains(&format!("mod {name};"))).then_some(name)
        })
        .collect();
    assert!(missing.is_empty(), "add `mod` lines for {missing:?}");
}
