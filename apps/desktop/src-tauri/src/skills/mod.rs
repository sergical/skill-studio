pub mod background_work;
// ============================================================================
// Skills Module
// Skills.sh integration for skill discovery, installation, and management
// ============================================================================

pub mod add_method_defaults;
pub mod agents;
pub mod api;
pub mod app_version;
pub mod commands;
pub mod core_content_hash;
pub mod core_runtime;
pub mod data_folder_status;
pub mod event_commands;
pub mod event_store;
pub(crate) mod executable_path;
pub mod frontmatter;
pub mod gh_cli;
pub mod github_lookup;
pub mod github_skill_listing;
pub mod harness_first_run;
pub(crate) mod previous_links;
pub mod served_skills;
pub mod skill_add_operation;
pub mod skill_assembly;
pub mod skill_create;
pub mod skill_deployment;
pub mod skill_doctor;
pub mod skill_dto;
pub mod skill_editor;
pub mod skill_eval_scores;
pub mod skill_fix;
pub mod skill_fork;
pub mod skill_fork_registry;
pub mod skill_frontmatter_repair;
pub mod skill_fs;
pub mod skill_harness_disable;
pub mod skill_install;
pub mod skill_install_counts;
pub mod skill_invocation;
pub mod skill_lifecycle;
pub mod skill_listing;
pub mod skill_local_edits;
pub mod skill_mcp_connect;
pub mod skill_md_write;
pub mod skill_ownership;
pub mod skill_pack;
pub mod skill_park;
pub(crate) mod skill_path_validation;
pub mod skill_plugin_lifecycle;
pub mod skill_plugin_update;
pub mod skill_process;
pub mod skill_project_folders;
pub mod skill_refresh;
pub mod skill_sessions;
pub mod skill_split;
pub mod skill_split_update;
pub mod skill_trust_policy;
pub mod skill_update;
pub mod skill_update_check;
pub mod skill_usage_compare;
pub mod telemetry_commands;
#[cfg(any(test, feature = "testing"))]
pub mod test_support;
mod undo_files;
pub mod write_lease;

pub use agents::*;
pub use commands::*;
pub use github_skill_listing::{GithubSkillEntry, GithubSkillListing};
pub use skill_dto::*;
pub use skill_refresh::{SkillRefreshState, SkillSnapshot};
pub use skill_studio_core::identity::SourceKind;
