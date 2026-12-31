//! The schema 2 agent surface: what an agent gets from Skill Studio's MCP
//! tools and, later, the CLI's `--json`. The contract is
//! `docs/spec-agent-surface.md`.
//!
//! Every adapter shares these parts, so an MCP tool and a CLI command give
//! the same answer for the same question:
//!
//! - [`agent_answer`]: builds the answer object (`untrusted` first, the
//!   result's fields, `page` only when a list was cut, `partial` and
//!   `notes` only when needed, or `error`) and its `_meta`, within the
//!   4 KB default size or the 32 KB `detail: "full"` size.
//! - [`untrusted_paths`]: which JSON paths in one answer hold text from
//!   disk, from the `x-untrusted` marks on the answer's schema.
//! - [`copy_ref`]: the 8 hex character `ref` of a copy, and resolving a
//!   ref or full id back to a copy.
//! - [`where_label`]: the `where` of a copy (`global`, `global/codex`,
//!   `project:app`, `project:app/codex`).
//! - [`skill_facts`]: per-skill facts every read shares: which agents read
//!   each copy, Broken and Warnings, copies that differ, and the one rule
//!   for "unused".
//! - [`overview`], [`skills_list`], [`skill_detail`]: the pure builders
//!   behind the `overview`, `skills` and `skill` tools. The host crate
//!   gathers usage, links and history and calls them.
//! - [`skill_lists`], [`extras_list`], [`usage`], [`history`], [`packs`],
//!   [`check_updates`]: the builders behind the other reads, over the
//!   listing estimate, extras, the use index, the event store, local packs
//!   and the update check.
//! - [`usage_compare`]: `usage` with `compare`, each skill by agent with
//!   advice.
//! - [`writes`]: the writes that apply at once (`park`, `unpark`) and
//!   `undo`, with the answer and handle shared by undoable writes.
//! - [`agent_writes`]: the writes for one agent (`turn_off`, `turn_on`)
//!   and `set_mode`, over the same answer.
//! - [`skill_writes`]: the writes on a whole skill (`fix`, `split`,
//!   `set_review`), over the same answer.
//! - [`update_skills`]: `update`, over the same answer.
//! - [`export_pack`]: a new standalone folder with no history event.

pub mod agent_answer;
pub mod agent_writes;
pub mod check_updates;
pub mod copy_ref;
pub mod export_pack;
pub mod extras_list;
pub mod history;
pub mod install_skills;
pub mod overview;
pub mod packs;
pub mod skill_detail;
pub mod skill_facts;
pub mod skill_lists;
pub mod skill_writes;
pub mod skills_list;
pub mod untrusted_paths;
pub mod update_skills;
pub mod usage;
pub mod usage_compare;
pub mod where_label;
pub mod writes;

pub use agent_answer::{AgentAnswer, AnswerDetail, AnswerMeta, AnswerPayload};
pub use copy_ref::{copy_ref, resolve_copy};
pub use where_label::ProjectNames;
