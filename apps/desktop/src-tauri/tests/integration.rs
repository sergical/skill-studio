//! Every test file of this crate, built as one program.
//!
//! Cargo builds one program per file in `tests/`, and each links the whole
//! crate again: 8 times here. `autotests = false` in `Cargo.toml` turns
//! that off, so a new file needs a `mod` line below. Run one file with
//! `cargo test --workspace --all-features <file name>::`.

#![allow(clippy::unwrap_used)]

mod command_registration_parity;
mod core_scan_parity;
mod legacy_event_rows;
mod restore_parity;
mod undo_activity_history;
mod wire_id_properties;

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
