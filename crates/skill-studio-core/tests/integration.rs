//! Every test file of this crate, built as one program.
//!
//! Cargo builds one program per file in `tests/`, and each links the whole
//! crate again: 62 times here. `autotests = false` in `Cargo.toml` turns
//! that off, so a new file needs a `mod` line below. Run one file with
//! `cargo test --workspace --all-features <file name>::`.
//!
//! `codex_adapter` sets a process-wide environment variable and `dry_run_fs` the
//! file permission mask, so each stays a program of its own.

#![allow(clippy::unwrap_used)]

mod agent_off;
mod agent_switch;
mod ancestor_holds_scope;
mod architecture;
mod claude_code_skill_overrides;
mod cli_mcp_parity;
mod cli_parity;
mod confine_properties;
mod diagnose_next_action_agreement;
mod diagnosis_golden;
mod discard_copy;
mod doctor;
mod doctor_readonly;
mod dotagents_path_entry_ownership;
mod dotagents_project_scope;
mod fix_and_conflicts;
mod frontmatter_compatibility;
mod frontmatter_repair_properties;
mod fsops;
mod independent_copy;
mod install;
mod invocation_edit_properties;
mod journal;
mod legacy_registry_spelling;
mod local_edits_mtime;
mod lock_file_properties;
mod materialize;
mod name_and_source_properties;
mod native_switches;
mod outdated_fork_precedence;
mod pack_actions;
mod pack_export;
mod pack_list;
mod park_and_unpark;
mod park_any_copy;
mod park_install_aware;
mod real_home_shapes;
mod registry_write;
mod remove;
mod repair_and_restore;
mod review_clock;
mod scan_copy_status;
mod scan_golden;
mod scan_partial_keeps_found_skills;
mod scan_source;
mod scan_timing;
mod scan_work_count;
mod scope_configured_roots;
mod scoped_mutation_scan;
mod sha256_properties;
mod skill_content_hash_cancellation;
mod skill_links_corpus;
mod skill_links_properties;
mod skills_cli_contract;
mod split;
mod split_copy_update;
mod tree_hash_git_parity;
mod unmanaged_universal_source_kind;
mod update;
mod usage_stats_properties;
mod view_paging_properties;
mod write_spawn_count;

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
            let elsewhere: &[&str] = &["codex_adapter", "dry_run_fs", "integration"];
            (!elsewhere.contains(&name.as_str()) && !listed.contains(&format!("mod {name};")))
                .then_some(name)
        })
        .collect();
    assert!(missing.is_empty(), "add `mod` lines for {missing:?}");
}
