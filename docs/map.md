# Skill Studio map

Generated from the code by `crates/skill-studio-core/tests/cli_mcp_parity.rs`. Do not edit it by hand: `pnpm run regen` rewrites it, and CI fails when it is stale. It holds only what the code states; reasons and rules live in the other docs.

## Operations

Each public function in `crates/skill-studio-core/src/ops.rs` and the files whose code names it as `ops::name`, by caller: the CLI (`apps/cli/src`), the MCP server (`apps/mcp/src`), the desktop (`apps/desktop/src-tauri/src`) and the crates (`crates`, where `skill-studio-core/src/agent/` holds the MCP agent tools).

| `ops` function                      | CLI       | MCP      | Desktop                                                 | Crates                                                                                                                                                                                                                                                                  |
| ----------------------------------- | --------- | -------- | ------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `apply_frontmatter_repair`          | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `apply_selected_frontmatter_repair` | none      | none     | `skills/skill_frontmatter_repair.rs`                    | none                                                                                                                                                                                                                                                                    |
| `capabilities`                      | `main.rs` | `lib.rs` | none                                                    | none                                                                                                                                                                                                                                                                    |
| `codex_disabled_skill_md_paths`     | none      | none     | none                                                    | `skill-studio-core/src/ops_agent_off.rs`                                                                                                                                                                                                                                |
| `codex_path_form`                   | none      | none     | none                                                    | `skill-studio-core/src/harness_switch.rs`, `skill-studio-core/src/ops_agent_off.rs`, `skill-studio-core/src/ops_agent_switch.rs`, `skill-studio-core/src/ops_install.rs`, `skill-studio-core/src/scope.rs`                                                              |
| `diagnose`                          | `main.rs` | `lib.rs` | none                                                    | `skill-studio-host/src/status_report.rs`                                                                                                                                                                                                                                |
| `diagnose_conflict`                 | `main.rs` | `lib.rs` | none                                                    | none                                                                                                                                                                                                                                                                    |
| `discard`                           | none      | none     | `skills/skill_park.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `doctor`                            | `main.rs` | `lib.rs` | `skills/skill_doctor.rs`                                | none                                                                                                                                                                                                                                                                    |
| `extras`                            | `main.rs` | none     | none                                                    | `skill-studio-host/src/agent_report_reads.rs`                                                                                                                                                                                                                           |
| `fix_skill`                         | `main.rs` | none     | `skills/skill_fix.rs`                                   | `skill-studio-core/src/agent/skill_writes.rs`                                                                                                                                                                                                                           |
| `harnesses`                         | `main.rs` | `lib.rs` | `skills/harness_first_run.rs`                           | none                                                                                                                                                                                                                                                                    |
| `install`                           | `main.rs` | `lib.rs` | `skills/skill_create.rs`                                | none                                                                                                                                                                                                                                                                    |
| `install_batch`                     | none      | none     | `skills/skill_install.rs`                               | `skill-studio-core/src/pack_action.rs`                                                                                                                                                                                                                                  |
| `install_preferences`               | `main.rs` | `lib.rs` | none                                                    | none                                                                                                                                                                                                                                                                    |
| `install_revision_copy`             | none      | none     | `skills/skill_install.rs`                               | none                                                                                                                                                                                                                                                                    |
| `list_events`                       | `main.rs` | `lib.rs` | none                                                    | `skill-studio-host/src/agent_reads.rs`, `skill-studio-host/src/agent_report_reads.rs`                                                                                                                                                                                   |
| `outdated`                          | none      | none     | none                                                    | `skill-studio-host/src/gh_currency.rs`                                                                                                                                                                                                                                  |
| `outdated_by_owner`                 | none      | none     | none                                                    | `skill-studio-host/src/gh_currency.rs`                                                                                                                                                                                                                                  |
| `outdated_owners_in`                | none      | none     | none                                                    | `skill-studio-host/src/gh_currency.rs`                                                                                                                                                                                                                                  |
| `pack_add`                          | `main.rs` | `lib.rs` | `skills/skill_pack.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `pack_export`                       | `main.rs` | `lib.rs` | `skills/skill_pack.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `pack_list`                         | `main.rs` | `lib.rs` | none                                                    | `skill-studio-host/src/agent_report_reads.rs`                                                                                                                                                                                                                           |
| `pack_remove`                       | `main.rs` | `lib.rs` | `skills/skill_pack.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `pack_show`                         | `main.rs` | `lib.rs` | none                                                    | none                                                                                                                                                                                                                                                                    |
| `pack_switch_source`                | `main.rs` | `lib.rs` | `skills/skill_pack.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `pack_update`                       | `main.rs` | none     | `skills/skill_pack.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `park`                              | none      | none     | `skills/skill_park.rs`                                  | `skill-studio-core/src/ops_agent_off.rs`, `skill-studio-core/src/ops_undo_move.rs`                                                                                                                                                                                      |
| `park_batch`                        | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `park_check`                        | none      | none     | `skills/skill_park.rs`                                  | `skill-studio-core/src/ops_agent_off.rs`                                                                                                                                                                                                                                |
| `park_each`                         | none      | none     | `skills/skill_park.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `park_with_git_warning`             | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `preview_frontmatter_repair`        | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `previous_repair_refusal`           | none      | none     | `skills/event_commands.rs`                              | none                                                                                                                                                                                                                                                                    |
| `recovery_drop`                     | `main.rs` | `lib.rs` | none                                                    | none                                                                                                                                                                                                                                                                    |
| `recovery_list`                     | `main.rs` | `lib.rs` | none                                                    | `skill-studio-host/src/agent_report_reads.rs`                                                                                                                                                                                                                           |
| `remove`                            | none      | `lib.rs` | `skills/commands.rs`                                    | none                                                                                                                                                                                                                                                                    |
| `remove_batch`                      | none      | none     | `skills/commands.rs`                                    | `skill-studio-core/src/pack_action.rs`                                                                                                                                                                                                                                  |
| `remove_with_request`               | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `resolve_batch_names`               | none      | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `restore_event`                     | `main.rs` | `lib.rs` | `skills/event_commands.rs`                              | `skill-studio-core/src/agent/writes.rs`                                                                                                                                                                                                                                 |
| `restore_event_and_batch`           | `main.rs` | none     | `skills/event_commands.rs`                              | none                                                                                                                                                                                                                                                                    |
| `restore_moves_each`                | none      | none     | `skills/event_commands.rs`                              | none                                                                                                                                                                                                                                                                    |
| `restore_previous_repair`           | none      | none     | `skills/event_commands.rs`                              | none                                                                                                                                                                                                                                                                    |
| `review`                            | `main.rs` | `lib.rs` | none                                                    | none                                                                                                                                                                                                                                                                    |
| `review_due`                        | none      | none     | none                                                    | `skill-studio-host/src/review.rs`                                                                                                                                                                                                                                       |
| `scan`                              | `main.rs` | `lib.rs` | `skills/skill_invocation.rs`, `skills/skill_refresh.rs` | `skill-studio-core/src/agent/agent_writes.rs`, `skill-studio-core/src/agent/skill_writes.rs`, `skill-studio-core/src/ops_agent_off.rs`, `skill-studio-core/src/ops_invocation.rs`, `skill-studio-core/src/ops_skill_links.rs`, `skill-studio-core/src/ops_undo_move.rs` |
| `scan_for_usage`                    | none      | none     | none                                                    | `skill-studio-host/src/agent_reads.rs`, `skill-studio-host/src/review.rs`, `skill-studio-host/src/usage_report.rs`                                                                                                                                                      |
| `scan_for_usage_counts`             | `main.rs` | `lib.rs` | none                                                    | `skill-studio-host/src/agent_report_reads.rs`                                                                                                                                                                                                                           |
| `skill_content_hash`                | none      | none     | `skills/core_content_hash.rs`                           | `skill-studio-core/src/ops_independent_copy.rs`, `skill-studio-core/src/ops_install.rs`, `skill-studio-core/src/ops_update.rs`                                                                                                                                          |
| `skills_folders`                    | none      | none     | `skills/previous_links.rs`                              | `skill-studio-core/src/agent/agent_writes.rs`, `skill-studio-core/src/ops_agent_switch.rs`                                                                                                                                                                              |
| `split`                             | `main.rs` | none     | `skills/skill_split.rs`                                 | none                                                                                                                                                                                                                                                                    |
| `sweep_quarantine`                  | `main.rs` | `lib.rs` | `skills/skill_refresh.rs`                               | none                                                                                                                                                                                                                                                                    |
| `undo_effects`                      | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `unlist_parked_dotagents`           | none      | none     | `skills/skill_park.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `unpark`                            | none      | none     | `skills/skill_park.rs`                                  | `skill-studio-core/src/agent/agent_writes.rs`, `skill-studio-core/src/ops_agent_off.rs`, `skill-studio-core/src/ops_undo_move.rs`                                                                                                                                       |
| `unpark_batch`                      | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `unpark_each`                       | none      | none     | `skills/skill_park.rs`                                  | none                                                                                                                                                                                                                                                                    |
| `unpark_with_request`               | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `update`                            | `main.rs` | none     | `skills/commands.rs`                                    | none                                                                                                                                                                                                                                                                    |
| `update_all`                        | `main.rs` | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `update_all_unbounded`              | none      | none     | `skills/commands.rs`                                    | none                                                                                                                                                                                                                                                                    |
| `update_losses`                     | none      | none     | `skills/skill_local_edits.rs`                           | none                                                                                                                                                                                                                                                                    |
| `update_replaced_folders`           | none      | none     | none                                                    | none                                                                                                                                                                                                                                                                    |
| `update_split_copies`               | none      | none     | `skills/skill_split_update.rs`                          | none                                                                                                                                                                                                                                                                    |

## CLI commands

The 63 commands in `apps/cli/src/main.rs`: `add`, `apply-repair`, `capabilities`, `conflicts`, `diagnose`, `doctor`, `events`, `extras`, `feedback`, `fix`, `fork`, `fork pull`, `fork undo`, `harnesses`, `health`, `install-preferences`, `invocation`, `library`, `links`, `listing`, `mcp`, `outdated`, `pack`, `pack add`, `pack export`, `pack list`, `pack remove`, `pack restore`, `pack show`, `pack switch-source`, `pack update`, `park`, `preview-repair`, `recovery`, `recovery drop`, `recovery list`, `remove`, `report-problem`, `restore`, `review`, `review clear`, `review due`, `review set`, `scan`, `schema`, `served-skills`, `sessions`, `show`, `split`, `status`, `sweep-quarantine`, `telemetry`, `telemetry internal`, `telemetry off`, `telemetry on`, `telemetry status`, `turn-off`, `turn-on`, `undo`, `unpark`, `update`, `usage`, `watch`.

## MCP tools

The 50 tools `tools/list` publishes (`apps/mcp/src`): `add`, `check_updates`, `diagnose`, `diagnose_conflict`, `doctor`, `extras`, `fix`, `fork`, `history`, `invocation`, `invocation_mismatches`, `library`, `list_events`, `listing`, `outdated`, `overview`, `pack_add`, `pack_export`, `pack_list`, `pack_remove`, `pack_restore`, `pack_show`, `pack_switch_source`, `packs`, `park`, `pull_upstream`, `recovery_drop`, `recovery_list`, `remove`, `report_problem`, `restore_event`, `review_due`, `scan`, `send_feedback`, `set_mode`, `set_review`, `skill`, `skill_links`, `skill_lists`, `skill_sessions`, `skill_usage`, `skills`, `split`, `turn_off`, `turn_on`, `undo`, `unfork`, `unpark`, `update`, `usage`.

Published only with `SKILL_STUDIO_MCP_DEV_TOOLS=1` (`DEV_TOOLS` in `apps/mcp/src/lib.rs`): `capabilities`, `harnesses`, `install_preferences`, `review_clear`, `review_set`, `sweep_quarantine`.

## Desktop commands

The 109 commands the desktop app registers in `apps/desktop/src-tauri/src/lib.rs`, by module.

| Module                             | Commands                                                                                                                                                                                                                                                                                                                                                                                            |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `skills::add_method_defaults`      | `get_add_method_defaults`                                                                                                                                                                                                                                                                                                                                                                           |
| `skills::app_version`              | `app_version`                                                                                                                                                                                                                                                                                                                                                                                       |
| `skills::background_work`          | `get_background_status`, `record_webview_background_failure`                                                                                                                                                                                                                                                                                                                                        |
| `skills::commands`                 | `cancel_update_all`, `get_editor_choices`, `get_install_counts`, `get_installed_skills`, `get_popular_skills`, `get_skill_details`, `open_skill_path`, `read_installed_skill_md`, `remove_skill`, `remove_skills`, `search_skills`, `set_plugin_enabled`, `set_preferred_editor`, `uninstall_plugin`, `update_all_skills`, `update_plugin`, `update_skill`, `write_installed_skill_md_if_unchanged` |
| `skills::data_folder_status`       | `data_folder_status`                                                                                                                                                                                                                                                                                                                                                                                |
| `skills::event_commands`           | `kept_editor_saves`, `list_skill_events`, `make_skill_independent_copy`, `materialize_harness_root`, `materialize_harness_root_then_disable`, `repair_skill_link`, `restore_skill_event`, `restore_skill_events`                                                                                                                                                                                    |
| `skills::github_skill_listing`     | `list_github_skills`                                                                                                                                                                                                                                                                                                                                                                                |
| `skills::harness_first_run`        | `check_requirements`, `detect_harnesses`, `get_harnesses_choice`, `save_harnesses_choice`, `set_harness_enabled`                                                                                                                                                                                                                                                                                    |
| `skills::served_skills`            | `list_served_skills`                                                                                                                                                                                                                                                                                                                                                                                |
| `skills::skill_add_operation`      | `cancel_add_skill_operation`, `confirm_add_skill_trust`, `get_add_skill_operation`, `start_add_skill_operation`, `start_add_skills_operation`                                                                                                                                                                                                                                                       |
| `skills::skill_create`             | `check_pasted_skill`, `create_pasted_skill`                                                                                                                                                                                                                                                                                                                                                         |
| `skills::skill_fix`                | `fix_skill`, `open_conflict_paths`                                                                                                                                                                                                                                                                                                                                                                  |
| `skills::skill_fork`               | `fork_skill`, `pull_fork_upstream`, `unfork_skill`                                                                                                                                                                                                                                                                                                                                                  |
| `skills::skill_frontmatter_repair` | `apply_skill_frontmatter_repair`, `preview_skill_frontmatter_repair`                                                                                                                                                                                                                                                                                                                                |
| `skills::skill_harness_disable`    | `restore_moved_deployment`                                                                                                                                                                                                                                                                                                                                                                          |
| `skills::skill_install`            | `add_skill`                                                                                                                                                                                                                                                                                                                                                                                         |
| `skills::skill_invocation`         | `set_skills_invocation`                                                                                                                                                                                                                                                                                                                                                                             |
| `skills::skill_listing`            | `open_listing_setting`, `save_listing_setting`, `skill_listing`                                                                                                                                                                                                                                                                                                                                     |
| `skills::skill_local_edits`        | `skill_local_edits`                                                                                                                                                                                                                                                                                                                                                                                 |
| `skills::skill_mcp_connect`        | `connect_mcp`, `get_mcp_connections`                                                                                                                                                                                                                                                                                                                                                                |
| `skills::skill_pack`               | `pack_add`, `pack_export`, `pack_list`, `pack_remove`, `pack_restore`, `pack_switch_source`, `pack_update`                                                                                                                                                                                                                                                                                          |
| `skills::skill_park`               | `discard_skill_copy`, `park_check`, `park_skill`, `park_skills`, `unlist_parked_dotagents`, `unpark_skill`, `unpark_skills`                                                                                                                                                                                                                                                                         |
| `skills::skill_project_folders`    | `list_project_folders`                                                                                                                                                                                                                                                                                                                                                                              |
| `skills::skill_refresh`            | `get_discovery_sources`, `get_skill_snapshot`, `get_tracked_projects`, `import_tracked_projects`, `register_skill_projects`, `remove_skill_project`, `request_skill_rescan`, `rescan_skills_now`, `set_discovery_source`, `unregister_skill_project`                                                                                                                                                |
| `skills::skill_sessions`           | `skill_sessions`                                                                                                                                                                                                                                                                                                                                                                                    |
| `skills::skill_split`              | `split_skill`, `split_skill_targets`, `turn_off_check`, `turn_off_for_agent`, `turn_on_for_agent`                                                                                                                                                                                                                                                                                                   |
| `skills::skill_update`             | `check_for_update`, `get_automatic_updates`, `get_update_status`, `install_update`, `set_automatic_updates`                                                                                                                                                                                                                                                                                         |
| `skills::skill_update_check`       | `check_skill_updates_now`                                                                                                                                                                                                                                                                                                                                                                           |
| `skills::skill_usage_compare`      | `skill_usage_compare`                                                                                                                                                                                                                                                                                                                                                                               |
| `skills::telemetry_commands`       | `feedback_available`, `get_saved_telemetry_choice`, `get_telemetry_enabled`, `get_webview_telemetry`, `record_usage_active`, `save_usage_notice_shown`, `send_feedback`, `send_webview_envelope`, `set_telemetry_enabled`, `usage_notice_due`                                                                                                                                                       |

## History database

`history/events.sqlite3` in the app's data folder, as `crates/skill-studio-host/src/history.rs` creates and migrates it.

```mermaid
erDiagram
    backup_targets {
        TEXT event_id PK
        TEXT target
    }
    events {
        TEXT id PK
        TEXT ts
        TEXT kind
        TEXT skill
        TEXT harness
        TEXT scope
        TEXT project_path
        TEXT payload
        TEXT inverse
        TEXT backup_dir
        TEXT status
        TEXT reverted_by FK
        INTEGER restorable
    }
    expired_backups {
        TEXT event_id PK
        TEXT backup_dir
        TEXT target
    }
    imported_link_roots {
        TEXT source PK
        TEXT root_path PK
    }
    materialized_disabled {
        TEXT root_path PK
        TEXT skill PK
    }
    materialized_roots {
        TEXT root_path PK
        TEXT harness
        TEXT shared_root
        TEXT created_by FK
    }
    events |o--o{ events : reverted_by
    materialized_roots ||--o{ materialized_disabled : root_path
    events |o--o{ materialized_roots : created_by
```

`backup_targets`

| Column     | Type | Required | Key     |
| ---------- | ---- | -------- | ------- |
| `event_id` | TEXT | no       | primary |
| `target`   | TEXT | yes      |         |

`events`

| Column         | Type    | Required | Key                 |
| -------------- | ------- | -------- | ------------------- |
| `id`           | TEXT    | no       | primary             |
| `ts`           | TEXT    | yes      |                     |
| `kind`         | TEXT    | yes      |                     |
| `skill`        | TEXT    | yes      |                     |
| `harness`      | TEXT    | no       |                     |
| `scope`        | TEXT    | no       |                     |
| `project_path` | TEXT    | no       |                     |
| `payload`      | TEXT    | yes      |                     |
| `inverse`      | TEXT    | no       |                     |
| `backup_dir`   | TEXT    | no       |                     |
| `status`       | TEXT    | yes      |                     |
| `reverted_by`  | TEXT    | no       | references `events` |
| `restorable`   | INTEGER | yes      |                     |

`expired_backups`

| Column       | Type | Required | Key     |
| ------------ | ---- | -------- | ------- |
| `event_id`   | TEXT | no       | primary |
| `backup_dir` | TEXT | yes      |         |
| `target`     | TEXT | yes      |         |

`imported_link_roots`

| Column      | Type | Required | Key     |
| ----------- | ---- | -------- | ------- |
| `source`    | TEXT | yes      | primary |
| `root_path` | TEXT | yes      | primary |

`materialized_disabled`

| Column      | Type | Required | Key     |
| ----------- | ---- | -------- | ------- |
| `root_path` | TEXT | yes      | primary |
| `skill`     | TEXT | yes      | primary |

`materialized_roots`

| Column        | Type | Required | Key                 |
| ------------- | ---- | -------- | ------------------- |
| `root_path`   | TEXT | no       | primary             |
| `harness`     | TEXT | yes      |                     |
| `shared_root` | TEXT | yes      |                     |
| `created_by`  | TEXT | no       | references `events` |

## Event kinds

Each `EventKind` (`crates/skill-studio-core/src/events.rs`): the name stored in `events.kind`, what it records, and the source files that name it. A kind no file names is never written.

| Kind                          | Records                                                                                                                   | Named in                                                                                                                                                                                                                                                                                   |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `install`                     | Skill installed.                                                                                                          | `crates/skill-studio-core/src/ops_fork.rs`, `crates/skill-studio-core/src/ops_install.rs`, `crates/skill-studio-core/src/ops_update.rs`, `crates/skill-studio-core/src/pack_restore.rs`                                                                                                    |
| `remove`                      | Skill removed.                                                                                                            | `crates/skill-studio-core/src/dotagents_saved_entries.rs`, `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_discard.rs`, `crates/skill-studio-core/src/ops_install.rs`, `crates/skill-studio-core/src/ops_remove.rs`, `crates/skill-studio-core/src/ops_update.rs` |
| `update`                      | Skill updated from its source.                                                                                            | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_fork.rs`, `crates/skill-studio-core/src/ops_update.rs`, `crates/skill-studio-core/src/pack_action.rs`                                                                                                             |
| `park`                        | Universal skill moved to the parked root.                                                                                 | `apps/cli/src/main.rs`, `crates/skill-studio-core/src/agent/writes.rs`, `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_install.rs`, `crates/skill-studio-core/src/ops_undo_move.rs`                                                                              |
| `unpark`                      | Parked skill moved back.                                                                                                  | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_undo_move.rs`                                                                                                                                                                                                     |
| `harness_disable`             | Native harness disable written (older builds; kept so old journals load).                                                 | none                                                                                                                                                                                                                                                                                       |
| `harness_enable`              | Native harness disable cleared (older builds; kept so old journals load).                                                 | none                                                                                                                                                                                                                                                                                       |
| `move_aside_disable`          | Folder moved into `.skill-studio-disabled`.                                                                               | none                                                                                                                                                                                                                                                                                       |
| `move_aside_restore`          | Folder moved back out of `.skill-studio-disabled`.                                                                        | `crates/skill-studio-core/src/ops_restore_moved.rs`                                                                                                                                                                                                                                        |
| `invocation_change`           | Invocation policy rewritten.                                                                                              | `crates/skill-studio-core/src/invocation_setting.rs`, `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_invocation.rs`                                                                                                                                              |
| `listing_setting_change`      | A client listing setting changed.                                                                                         | `crates/skill-studio-core/src/listing_setting_edit.rs`                                                                                                                                                                                                                                     |
| `agent_switch_off`            | A skill turned off in one agent's own settings.                                                                           | `crates/skill-studio-core/src/agent/writes.rs`, `crates/skill-studio-core/src/ops_agent_switch.rs`                                                                                                                                                                                         |
| `agent_switch_on`             | A skill turned back on in one agent's own settings.                                                                       | `crates/skill-studio-core/src/ops_agent_switch.rs`                                                                                                                                                                                                                                         |
| `fork`                        | Fork created.                                                                                                             | `crates/skill-studio-core/src/ops_fork.rs`                                                                                                                                                                                                                                                 |
| `unlink_harness`              | Per-skill harness link removed.                                                                                           | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                                                          |
| `relink_harness`              | Per-skill harness link recreated.                                                                                         | none                                                                                                                                                                                                                                                                                       |
| `explode_shared_dir`          | Whole-dir link replaced by per-skill links.                                                                               | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                   |
| `materialize_then_disable`    | Explode, then unlink one skill.                                                                                           | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                                                          |
| `reconcile_remove_stale_link` | Reconcile removed a link to a shared skill that is gone or turned off.                                                    | `apps/cli/src/main.rs`, `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                                  |
| `reconcile_add_link`          | Reconcile linked a shared skill into a converted agent folder.                                                            | `apps/cli/src/main.rs`, `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                                  |
| `repair_remove_link`          | Link repair removed a broken link.                                                                                        | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                                                          |
| `repair_relink_link`          | Link repair pointed a link at a new target.                                                                               | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                                                          |
| `make_independent_copy`       | Linked deployment replaced by a copy.                                                                                     | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_independent_copy.rs`, `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                           |
| `repair_skill_frontmatter`    | `SKILL.md` frontmatter rewritten.                                                                                         | `apps/desktop/src-tauri/src/skills/event_commands.rs`, `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops/previous_repair.rs`                                                                                                                                        |
| `review_date_change`          | A skill review date was set, changed or cleared.                                                                          | `crates/skill-studio-core/src/review.rs`                                                                                                                                                                                                                                                   |
| `restore`                     | Undo of another event; `payload.target_event` names it.                                                                   | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops/previous_repair.rs`, `crates/skill-studio-core/src/ops_independent_copy.rs`, `crates/skill-studio-core/src/ops_materialize.rs`, `crates/skill-studio-core/src/review.rs`                                          |
| `quarantine_prune`            | `ops::remove`'s own quarantine prune; `payload.pruned` names every entry it deleted.                                      | `apps/cli/src/main.rs`, `crates/skill-studio-core/src/ops_remove.rs`                                                                                                                                                                                                                       |
| `split`                       | Universal folder replaced by one copy per chosen harness.                                                                 | `crates/skill-studio-core/src/ops_install.rs`, `crates/skill-studio-core/src/ops_remove.rs`, `crates/skill-studio-core/src/ops_split.rs`, `crates/skill-studio-core/src/ops_undo_move.rs`, `crates/skill-studio-core/src/ops_update.rs`                                                    |
| `recovery_plan_dropped`       | A stuck recovery plan given up by `recovery drop`; the payload is the plan as it was, with what it may have left on disk. | `apps/cli/src/main.rs`, `crates/skill-studio-core/src/ops_recovery.rs`                                                                                                                                                                                                                     |

## Event row status

Every move `EventStatus::settle` (`crates/skill-studio-core/src/events.rs`) accepts. A move to the same status is not drawn.

```mermaid
stateDiagram-v2
    pending
    done
    failed
    interrupted
    pending --> done
    pending --> failed
    pending --> interrupted
    interrupted --> done
    interrupted --> failed
```

## Recovery plan status

Every move `PlanStatus::settle` (`crates/skill-studio-core/src/ports.rs`) accepts. A move to the same status is not drawn.

```mermaid
stateDiagram-v2
    pending
    done
    failed
    reversed
    interrupted
    dropped
    unknown
    pending --> done
    pending --> failed
    pending --> reversed
    pending --> interrupted
    interrupted --> failed
    interrupted --> reversed
    interrupted --> dropped
```
