//! Every test file of this crate, built as one program.
//!
//! Cargo builds one program per file in `tests/`, and each links the whole
//! crate again: 8 times here. `autotests = false` in `Cargo.toml` turns
//! that off, so a new file needs a `mod` line below. Run one file with
//! `cargo test --workspace --all-features <file name>::`.
//!
//! `core_scan_parity` and `park_parity` set process-wide environment variables,
//! so each stays a program of its own.

#![allow(clippy::unwrap_used)]

mod command_registration_parity;
mod content_facts_parity;
mod fingerprint_parity;
mod legacy_event_rows;
mod plain_error_words;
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
            let elsewhere: &[&str] = &["core_scan_parity", "park_parity", "integration"];
            (!elsewhere.contains(&name.as_str()) && !listed.contains(&format!("mod {name};")))
                .then_some(name)
        })
        .collect();
    assert!(missing.is_empty(), "add `mod` lines for {missing:?}");
}
