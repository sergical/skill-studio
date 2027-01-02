// unwrap/expect/panic are fine in test code; production code must use ?
// or an explicit error.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

//! Skill Studio core.
//!
//! This crate holds the rules that every Skill Studio surface shares: the
//! desktop app, the command line, and the local MCP server. It knows nothing
//! about Tauri, terminals, or sockets. Adapters give it a [`scope::RuntimeScope`]
//! and a set of [`ports::Ports`]; the core returns typed data or a typed error.
//!
//! Invariants that hold for the whole crate:
//!
//! - The core never reads the `HOME` environment variable and never resolves
//!   the user's home directory itself. Every operation takes an explicit
//!   [`scope::RuntimeScope`].
//! - Every public data transfer type derives `serde` and `schemars::JsonSchema`
//!   so TypeScript types and MCP tool schemas are generated from Rust.
//! - Every error carries an [`error::ErrorCode`] with a stable string form and
//!   a fixed exit status.
//! - Harness capability facts live in [`harness::HarnessCatalog`] data, not in
//!   adapter code.
//!
//! See `docs/spec-core-primitives.md` for the design and the migration order.

#![deny(missing_docs)]
// Core stays adapter-free (see above): no FFI, no raw pointers, nothing
// that needs `unsafe`. Unlike the host crate this has no exception to carve
// out.
#![forbid(unsafe_code)]

pub mod agent;
mod agent_settings_entries;
pub mod answers;
pub mod backup_retention;
pub mod discovery_sources;
pub mod doctor;
mod doctor_scope;
pub mod dotagents_ledger;
mod dotagents_saved_entries;
pub mod dry_run;
pub mod dry_run_fs;
pub mod dto;
pub mod error;
pub mod events;
pub mod extras;
pub(crate) mod files_before;
pub mod fork_note;
pub mod frontmatter;
pub mod frontmatter_repair;
pub mod fsops;
pub mod harness;
pub mod harness_switch;
pub mod health;
mod hidden_code;
pub mod identity;
pub mod install_targets;
pub mod install_tools;
pub mod invocation;
pub(crate) mod invocation_setting;
pub mod journal;
pub mod listing_cost;
pub mod listing_setting_edit;
pub mod listing_visibility;
pub mod lock_file;
pub mod mcp_server_entry;
pub mod missing_skill;
pub mod opencode_config;
pub mod ops;
pub mod ops_agent_off;
mod ops_agent_switch;
mod ops_discard;
mod ops_doctor;
pub mod ops_fork;
pub mod ops_independent_copy;
mod ops_install;
mod ops_install_cli;
pub mod ops_invocation;
pub mod ops_materialize;
mod ops_park_dotagents;
pub mod ops_recovery;
mod ops_remove;
pub mod ops_restore_moved;
pub mod ops_skill_links;
pub mod ops_split;
pub mod ops_undo_move;
mod ops_update;
mod ownership;
pub mod pack;
pub mod pack_action;
pub mod pack_export;
pub mod pack_original;
pub mod pack_restore;
mod park_layout;
mod park_move;
pub mod plugin_release;
pub mod ports;
pub mod problem_report;
pub mod project_repo;
mod pulled_dotfiles;
pub mod registry;
pub mod reported_sources;
pub mod requirements;
pub mod review;
pub mod scan_memo;
pub mod scope;
pub mod skill_evals;
pub mod skill_health;
pub mod skill_links;
pub mod skill_sessions;
pub mod skill_update_check;
pub mod skill_uses;
pub mod skills_cli_agents;
pub mod snapshot;
pub mod timing;
pub mod tracked_projects;
pub mod tree_hash;
pub mod usage_window;
pub mod view;
pub mod yaml;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[cfg(any(test, feature = "testing"))]
pub mod testing_shapes;

#[cfg(any(test, feature = "testing"))]
pub mod bench_estate;

/// Version of the wire contract (envelope, DTOs, MCP tool schemas).
///
/// Invariant: this number increases only when a field is removed or its
/// meaning changes. Adding an optional field does not change it.
///
/// 2: `EffectiveScope.projects` left the wire (still seeds page cursors;
/// scan keeps the list on `Inventory.projects`). Schema 1 required that
/// field on every envelope.
pub const SCHEMA_VERSION: u32 = 2;

pub use error::{CoreError, ErrorCode, ErrorEntry, FixCall};
pub use ops::{OpStatus, Outcome, ResultEnvelope};
pub use ops_update::{SplitCopiesOutcome, SplitCopiesUpdate};
pub use ports::{OpContext, Ports, Runtime};
pub use scope::{NormalizedScope, RuntimeScope, ScopeId};

#[cfg(test)]
mod home_free_tests {
    //! Guards the crate-wide invariant documented above: nothing under
    //! `src/` may read `HOME` or call into the `dirs` crate. Every path this
    //! crate touches must come from an explicit [`scope::RuntimeScope`].
    use std::fs;
    use std::path::Path;

    fn walk(dir: &Path, out: &mut Vec<(std::path::PathBuf, String)>) {
        for entry in fs::read_dir(dir).expect("read_dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let content = fs::read_to_string(&path).expect("read source file");
                out.push((path, content));
            }
        }
    }

    #[test]
    fn crate_never_touches_home_env_or_dirs_crate() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk(&src_dir, &mut files);
        assert!(
            !files.is_empty(),
            "expected to find source files under {src_dir:?}"
        );

        // Built from fragments so this test's own source doesn't trip the
        // scan it performs on every other file.
        let forbidden = [
            ["dir", "s::"].concat(),
            ["home", "_dir"].concat(),
            ["std::env::var(\"", "HOME", "\")"].concat(),
        ];
        for (path, content) in &files {
            for needle in &forbidden {
                assert!(
                    !content.contains(needle),
                    "{path:?} contains forbidden token `{needle}`; the core must never read HOME directly"
                );
            }
        }
    }
}

/// Compact shared-library answers.
pub mod library;
