# Skill Studio map

Generated from the code by `crates/skill-studio-core/tests/cli_mcp_parity.rs`. Do not edit it by hand: `pnpm run regen` rewrites it, and CI fails when it is stale. It holds only what the code states; reasons and rules live in the other docs.

## Operations

Each public function in `crates/skill-studio-core/src/ops.rs`, the CLI command (`apps/cli/src/main.rs`) and the MCP tool (`apps/mcp/src`) that run it.

| `ops` function               | CLI command           | MCP tool                     |
| ---------------------------- | --------------------- | ---------------------------- |
| `apply_frontmatter_repair`   | `apply-repair`        | `apply_frontmatter_repair`   |
| `capabilities`               | `capabilities`        | `capabilities`               |
| `diagnose`                   | `diagnose`            | `diagnose`                   |
| `diagnose_conflict`          | `conflicts`           | `diagnose_conflict`          |
| `doctor`                     | `doctor`              | `doctor`                     |
| `extras`                     | `extras`              | `extras`                     |
| `fix_skill`                  | `fix`                 | `fix`                        |
| `harnesses`                  | `harnesses`           | `harnesses`                  |
| `install`                    | `add`                 | `add`                        |
| `install_preferences`        | `install-preferences` | `install_preferences`        |
| `list_events`                | `events`              | `list_events`                |
| `outdated`                   | `outdated`            | `outdated`                   |
| `pack_add`                   | `pack`                | `pack_add`                   |
| `pack_export`                | `pack`                | `pack_export`                |
| `pack_list`                  | `pack`                | `pack_list`                  |
| `pack_remove`                | `pack`                | `pack_remove`                |
| `pack_show`                  | `pack`                | `pack_show`                  |
| `pack_switch_source`         | `pack`                | `pack_switch_source`         |
| `pack_update`                | `pack`                | `pack_update`                |
| `park`                       | `park`                | `park`                       |
| `park_batch`                 | `park`                | `park`                       |
| `park_with_git_warning`      | `park`                | `park`                       |
| `preview_frontmatter_repair` | `preview-repair`      | `preview_frontmatter_repair` |
| `recovery_drop`              | `recovery`            | `recovery_drop`              |
| `recovery_list`              | `recovery`            | `recovery_list`              |
| `remove`                     | `remove`              | `remove`                     |
| `remove_with_request`        | `remove`              | `remove`                     |
| `restore_event`              | `restore`             | `restore_event`              |
| `restore_event_with_request` | `undo`                | `restore_event`              |
| `review`                     | `review`              | `review_set`                 |
| `review_due`                 | `review`              | `review_due`                 |
| `scan`                       | `scan`                | `scan`                       |
| `scan_for_usage`             | `usage`               | `skill_usage`                |
| `split`                      | `split`               | `split`                      |
| `sweep_quarantine`           | `sweep-quarantine`    | `sweep_quarantine`           |
| `unpark`                     | `unpark`              | `unpark`                     |
| `unpark_batch`               | `unpark`              | `unpark`                     |
| `unpark_with_request`        | `unpark`              | `unpark`                     |
| `update`                     | `update`              | `update`                     |
| `update_all`                 | `update`              | `update_all`                 |

Used inside the app only:

| `ops` function                      | Why it has no command                                                                                                                                                                      |
| ----------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `apply_selected_frontmatter_repair` | the desktop passes its selected file to the same in-place repair that apply-repair runs by deployment ID                                                                                   |
| `codex_disabled_skill_md_paths`     | a read helper the desktop's scan overlay shares with the core scan, not a request/outcome op                                                                                               |
| `codex_path_form`                   | the path normalization Codex applies before matching a row, shared with the desktop's scan overlay, not a request/outcome op                                                               |
| `discard`                           | the confirmed fix for a parked copy left behind, offered only in the desktop's Locations card and Needs attention list; the CLI and MCP have no such issue                                 |
| `install_batch`                     | several installs in one call for callers that hold a list (the desktop's multi-skill add, `pack add`); the CLI and MCP add a set of skills from one source with `pack add`, which calls it |
| `install_revision_copy`             | the desktop supplies a GitHub fetch callback to Add; CLI Copy reads a local folder and MCP Copy takes the files inline                                                                     |
| `outdated_by_owner`                 | `outdated` per installed copy, for the desktop's saved per-copy badges; the CLI and MCP `outdated` apply the same lookups and rules, one row per name                                      |
| `park_check`                        | a read-only question the desktop asks before its park/remove confirm; the CLI and MCP park without a prompt, so they have nothing to warn before                                           |
| `resolve_batch_names`               | the name-to-id step `park_batch` and `unpark_batch` share; MCP tools that take a `skills` list call it to find one copy's id, not a request/outcome op                                     |
| `skill_content_hash`                | a hashing helper `scan`/`diagnose` call internally, not a request/outcome op                                                                                                               |
| `unlist_parked_dotagents`           | the confirmed fix for a parked copy dotagents still lists, offered only in the desktop's Locations card; the CLI and MCP park through `park`, which already unlists the skill              |
| `update_all_unbounded`              | `update_all` without the batch limit, for a set that comes from saved state (the desktop's "Update all", `pack update`); a request that lists its own skills calls `update_all`            |
| `update_replaced_folders`           | a read helper for a caller that shows the user what an update replaces before they confirm it (the desktop's edit check); the CLI and MCP update in one call, with no confirm step between |
| `update_split_copies`               | takes the new version's files from its caller, and no CLI or MCP surface fetches a skill's files yet                                                                                       |

CLI commands that no `ops` function above names: `disable`, `enable`, `fork`, `health`, `invocation`, `library`, `links`, `listing`, `mcp`, `report-problem`, `schema`, `served-skills`, `sessions`, `turn-off`, `watch`.

MCP tools that no `ops` function above names: `check_updates`, `fork`, `history`, `invocation`, `invocation_mismatches`, `library`, `listing`, `overview`, `pack_restore`, `packs`, `pull_upstream`, `report_problem`, `review_clear`, `set_mode`, `skill`, `skill_links`, `skill_lists`, `skill_sessions`, `skills`, `turn_off`, `turn_on`, `undo`, `unfork`, `usage`.

## Desktop commands

The 99 commands the desktop app registers in `apps/desktop/src-tauri/src/lib.rs`, by module.

| Module                             | Commands                                                                                                                                                                                                                                                                                                                                                                           |
| ---------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `skills::add_method_defaults`      | `get_add_method_defaults`                                                                                                                                                                                                                                                                                                                                                          |
| `skills::app_version`              | `app_version`                                                                                                                                                                                                                                                                                                                                                                      |
| `skills::background_work`          | `get_background_status`, `record_webview_background_failure`                                                                                                                                                                                                                                                                                                                       |
| `skills::commands`                 | `cancel_update_all`, `get_editor_choices`, `get_install_counts`, `get_installed_skills`, `get_popular_skills`, `get_skill_details`, `open_skill_path`, `read_installed_skill_md`, `remove_skill`, `search_skills`, `set_plugin_enabled`, `set_preferred_editor`, `uninstall_plugin`, `update_all_skills`, `update_plugin`, `update_skill`, `write_installed_skill_md_if_unchanged` |
| `skills::data_folder_status`       | `data_folder_status`                                                                                                                                                                                                                                                                                                                                                               |
| `skills::event_commands`           | `kept_editor_saves`, `list_skill_events`, `make_skill_independent_copy`, `materialize_harness_root`, `materialize_harness_root_then_disable`, `repair_skill_link`, `restore_skill_event`                                                                                                                                                                                           |
| `skills::github_skill_listing`     | `list_github_skills`                                                                                                                                                                                                                                                                                                                                                               |
| `skills::harness_first_run`        | `check_requirements`, `detect_harnesses`, `get_harnesses_choice`, `save_harnesses_choice`, `set_harness_enabled`                                                                                                                                                                                                                                                                   |
| `skills::served_skills`            | `list_served_skills`                                                                                                                                                                                                                                                                                                                                                               |
| `skills::skill_add_operation`      | `cancel_add_skill_operation`, `confirm_add_skill_trust`, `get_add_skill_operation`, `start_add_skill_operation`, `start_add_skills_operation`                                                                                                                                                                                                                                      |
| `skills::skill_create`             | `check_pasted_skill`, `create_pasted_skill`                                                                                                                                                                                                                                                                                                                                        |
| `skills::skill_fix`                | `fix_skill`, `open_conflict_paths`                                                                                                                                                                                                                                                                                                                                                 |
| `skills::skill_fork`               | `fork_skill`, `pull_fork_upstream`, `unfork_skill`                                                                                                                                                                                                                                                                                                                                 |
| `skills::skill_frontmatter_repair` | `apply_skill_frontmatter_repair`, `preview_skill_frontmatter_repair`                                                                                                                                                                                                                                                                                                               |
| `skills::skill_harness_disable`    | `restore_moved_deployment`                                                                                                                                                                                                                                                                                                                                                         |
| `skills::skill_install`            | `add_skill`                                                                                                                                                                                                                                                                                                                                                                        |
| `skills::skill_invocation`         | `set_skills_invocation`                                                                                                                                                                                                                                                                                                                                                            |
| `skills::skill_listing`            | `open_listing_setting`, `save_listing_setting`, `skill_listing`                                                                                                                                                                                                                                                                                                                    |
| `skills::skill_local_edits`        | `skill_local_edits`                                                                                                                                                                                                                                                                                                                                                                |
| `skills::skill_mcp_connect`        | `connect_mcp`, `get_mcp_connections`                                                                                                                                                                                                                                                                                                                                               |
| `skills::skill_pack`               | `pack_add`, `pack_export`, `pack_list`, `pack_remove`, `pack_restore`, `pack_switch_source`, `pack_update`                                                                                                                                                                                                                                                                         |
| `skills::skill_park`               | `discard_skill_copy`, `park_check`, `park_skill`, `park_skills`, `unlist_parked_dotagents`, `unpark_skill`, `unpark_skills`                                                                                                                                                                                                                                                        |
| `skills::skill_project_folders`    | `list_project_folders`                                                                                                                                                                                                                                                                                                                                                             |
| `skills::skill_refresh`            | `get_discovery_sources`, `get_skill_snapshot`, `get_tracked_projects`, `import_tracked_projects`, `register_skill_projects`, `remove_skill_project`, `request_skill_rescan`, `rescan_skills_now`, `set_discovery_source`, `unregister_skill_project`                                                                                                                               |
| `skills::skill_sessions`           | `skill_sessions`                                                                                                                                                                                                                                                                                                                                                                   |
| `skills::skill_split`              | `split_skill`, `split_skill_targets`, `turn_off_check`, `turn_off_for_agent`                                                                                                                                                                                                                                                                                                       |
| `skills::skill_update`             | `check_for_update`, `get_automatic_updates`, `get_update_status`, `install_update`, `set_automatic_updates`                                                                                                                                                                                                                                                                        |
| `skills::skill_update_check`       | `check_skill_updates_now`                                                                                                                                                                                                                                                                                                                                                          |
| `skills::telemetry_commands`       | `get_telemetry_enabled`, `get_webview_telemetry`, `send_webview_envelope`, `set_telemetry_enabled`                                                                                                                                                                                                                                                                                 |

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
    events ||--o{ events : reverted_by
    materialized_roots ||--o{ materialized_disabled : root_path
    events ||--o{ materialized_roots : created_by
```

`backup_targets`

| Column     | Type | Required | Key     |
| ---------- | ---- | -------- | ------- |
| `event_id` | TEXT | yes      | primary |
| `target`   | TEXT | yes      |         |

`events`

| Column         | Type    | Required | Key                 |
| -------------- | ------- | -------- | ------------------- |
| `id`           | TEXT    | yes      | primary             |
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
| `event_id`   | TEXT | yes      | primary |
| `backup_dir` | TEXT | yes      |         |
| `target`     | TEXT | yes      |         |

`materialized_disabled`

| Column      | Type | Required | Key     |
| ----------- | ---- | -------- | ------- |
| `root_path` | TEXT | yes      | primary |
| `skill`     | TEXT | yes      | primary |

`materialized_roots`

| Column        | Type | Required | Key                 |
| ------------- | ---- | -------- | ------------------- |
| `root_path`   | TEXT | yes      | primary             |
| `harness`     | TEXT | yes      |                     |
| `shared_root` | TEXT | yes      |                     |
| `created_by`  | TEXT | no       | references `events` |

## Event kinds

Each `EventKind` (`crates/skill-studio-core/src/events.rs`): the name stored in `events.kind`, what it records, and the source files that name it. A kind no file names is never written.

| Kind                          | Records                                                                                                                   | Named in                                                                                                                                                                                                                                            |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `install`                     | Skill installed.                                                                                                          | `crates/skill-studio-core/src/ops_install.rs`, `crates/skill-studio-core/src/ops_update.rs`, `crates/skill-studio-core/src/pack_restore.rs`                                                                                                         |
| `remove`                      | Skill removed.                                                                                                            | `crates/skill-studio-core/src/dotagents_saved_entries.rs`, `crates/skill-studio-core/src/ops_discard.rs`, `crates/skill-studio-core/src/ops_install.rs`, `crates/skill-studio-core/src/ops_remove.rs`, `crates/skill-studio-core/src/ops_update.rs` |
| `update`                      | Skill updated from its source.                                                                                            | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_fork.rs`, `crates/skill-studio-core/src/ops_update.rs`                                                                                                                     |
| `park`                        | Universal skill moved to the parked root.                                                                                 | `crates/skill-studio-core/src/agent/writes.rs`, `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_install.rs`                                                                                                                |
| `unpark`                      | Parked skill moved back.                                                                                                  | `crates/skill-studio-core/src/agent/writes.rs`, `crates/skill-studio-core/src/ops.rs`                                                                                                                                                               |
| `harness_disable`             | Native harness disable written (older builds; kept so old journals load).                                                 | none                                                                                                                                                                                                                                                |
| `harness_enable`              | Native harness disable cleared (older builds; kept so old journals load).                                                 | none                                                                                                                                                                                                                                                |
| `move_aside_disable`          | Folder moved into `.skill-studio-disabled`.                                                                               | none                                                                                                                                                                                                                                                |
| `move_aside_restore`          | Folder moved back out of `.skill-studio-disabled`.                                                                        | `crates/skill-studio-core/src/ops_restore_moved.rs`                                                                                                                                                                                                 |
| `invocation_change`           | Invocation policy rewritten.                                                                                              | `crates/skill-studio-core/src/ops_invocation.rs`                                                                                                                                                                                                    |
| `listing_setting_change`      | A client listing setting changed.                                                                                         | `crates/skill-studio-core/src/listing_setting_edit.rs`                                                                                                                                                                                              |
| `fork`                        | Fork created.                                                                                                             | `crates/skill-studio-core/src/ops_fork.rs`                                                                                                                                                                                                          |
| `unlink_harness`              | Per-skill harness link removed.                                                                                           | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                   |
| `relink_harness`              | Per-skill harness link recreated.                                                                                         | none                                                                                                                                                                                                                                                |
| `explode_shared_dir`          | Whole-dir link replaced by per-skill links.                                                                               | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                   |
| `materialize_then_disable`    | Explode, then unlink one skill.                                                                                           | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                   |
| `reconcile_remove_stale_link` | Reconcile removed a link whose target vanished.                                                                           | `apps/cli/src/main.rs`                                                                                                                                                                                                                              |
| `repair_remove_link`          | Link repair removed a broken link.                                                                                        | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                   |
| `repair_relink_link`          | Link repair pointed a link at a new target.                                                                               | `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                                                                                                                   |
| `make_independent_copy`       | Linked deployment replaced by a copy.                                                                                     | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_independent_copy.rs`, `crates/skill-studio-core/src/ops_materialize.rs`                                                                                                    |
| `repair_skill_frontmatter`    | `SKILL.md` frontmatter rewritten.                                                                                         | `crates/skill-studio-core/src/ops.rs`                                                                                                                                                                                                               |
| `review_date_change`          | A skill review date was set, changed or cleared.                                                                          | `crates/skill-studio-core/src/review.rs`                                                                                                                                                                                                            |
| `restore`                     | Undo of another event; `payload.target_event` names it.                                                                   | `crates/skill-studio-core/src/ops.rs`, `crates/skill-studio-core/src/ops_independent_copy.rs`, `crates/skill-studio-core/src/ops_materialize.rs`, `crates/skill-studio-core/src/review.rs`                                                          |
| `quarantine_prune`            | `ops::remove`'s own quarantine prune; `payload.pruned` names every entry it deleted.                                      | `apps/cli/src/main.rs`, `crates/skill-studio-core/src/ops_remove.rs`                                                                                                                                                                                |
| `split`                       | Universal folder replaced by one copy per chosen harness.                                                                 | `crates/skill-studio-core/src/ops_install.rs`, `crates/skill-studio-core/src/ops_remove.rs`, `crates/skill-studio-core/src/ops_split.rs`, `crates/skill-studio-core/src/ops_update.rs`                                                              |
| `recovery_plan_dropped`       | A stuck recovery plan given up by `recovery drop`; the payload is the plan as it was, with what it may have left on disk. | `apps/cli/src/main.rs`, `crates/skill-studio-core/src/ops_recovery.rs`                                                                                                                                                                              |

## Event row status

Every move `EventStatus::settle` (`crates/skill-studio-core/src/events.rs`) accepts. A move to the same status is not drawn.

```mermaid
stateDiagram-v2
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
    pending --> done
    pending --> failed
    pending --> reversed
    pending --> interrupted
    interrupted --> failed
    interrupted --> reversed
    interrupted --> dropped
```
