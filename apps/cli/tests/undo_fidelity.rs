#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::undo_fixtures;

use crate::test_home;

use serde_json::Value;
use std::path::Path;

fn cli(home: &Path, arguments: &[&str]) -> Value {
    let output = test_home::command(undo_fixtures::cli_binary(), home)
        .args(arguments)
        .args(["--home", home.to_str().unwrap(), "--json=full"])
        .env("HOME", home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        output.status.success(),
        result["status"] == "ok",
        "{result}"
    );
    result
}

/// Every change, newest first.
fn changes(home: &Path) -> Value {
    let output = test_home::command(undo_fixtures::cli_binary(), home)
        .args(["events", "--since", "1970-01-01", "--detail", "full"])
        .args(["--home", home.to_str().unwrap(), "--json"])
        .env("HOME", home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{answer}");
    answer["changes"].clone()
}

#[test]
fn cli_history_and_two_restores_return_secondary_replacement_bytes_or_leave_the_old_folder() {
    let home = tempfile::tempdir().unwrap();
    let removed = undo_fixtures::removed_with_secondary_replacement(home.path());
    let history = changes(home.path());
    assert_eq!(history[0]["id"], removed.0);
    let first = cli(
        home.path(),
        &["restore", "--event-id", &removed.0, "--force"],
    );
    assert_eq!(first["status"], "ok", "{first}");
    let restore_id = first["data"]["restore_event_id"].as_str().unwrap();
    let history = changes(home.path());
    assert_eq!(history[0]["id"], restore_id);
    assert_eq!(history[0]["restore"]["restorable"], "yes");
    let second = cli(home.path(), &["restore", "--event-id", restore_id]);
    assert_eq!(second["status"], "ok", "{second}");
    undo_fixtures::assert_secondary_replacement(home.path());
}

#[test]
fn cli_history_and_restore_remove_a_created_folder_that_was_unreadable_or_leave_an_unowned_skill() {
    for (first_lock, linked) in [
        (false, false),
        (true, false),
        #[cfg(unix)]
        (true, true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let (updated, config, lock) =
            undo_fixtures::legacy_dotagents_update(home.path(), first_lock);
        let history = changes(home.path());
        assert_eq!(history[0]["id"], updated.0);
        let agents = home.path().join(".agents");
        let moved = agents.join("skills/retired");
        let kept = agents.join("skills/mine");
        for extra in [vec![], vec!["--force"]] {
            let mut args = vec!["restore", "--event-id", &updated.0];
            args.extend(extra);
            let result = cli(home.path(), &args);
            assert_eq!(result["errors"][0]["code"], "drift_conflict", "{result}");
            assert!(std::fs::read_to_string(moved.join("SKILL.md"))
                .unwrap()
                .contains("my own copy"));
        }
        std::fs::rename(&moved, &kept).unwrap();
        let manifest = agents.join("agents.toml");
        let lock_path = agents.join("agents.lock");
        let dotfile = home.path().join("my-settings.toml");
        let mut args = vec!["restore", "--event-id", &updated.0];
        if linked {
            std::fs::write(&dotfile, "my later settings").unwrap();
            #[cfg(unix)]
            for path in [&manifest, &lock_path] {
                std::fs::remove_file(path).unwrap();
                std::os::unix::fs::symlink(&dotfile, path).unwrap();
            }
            args.push("--force");
        }
        let restored = cli(home.path(), &args);
        assert_eq!(restored["status"], "ok", "{restored}");
        assert!(manifest.symlink_metadata().unwrap().is_file());
        assert_eq!(std::fs::read_to_string(manifest).unwrap(), config);
        if linked {
            assert_eq!(
                std::fs::read_to_string(dotfile).unwrap(),
                "my later settings"
            );
        }
        if let Some(bytes) = lock {
            assert_eq!(std::fs::read_to_string(lock_path).unwrap(), bytes);
        } else {
            assert_eq!(
                lock_path.symlink_metadata().unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
        assert!(std::fs::read_to_string(kept.join("SKILL.md"))
            .unwrap()
            .contains("my own copy"));
        assert!(std::fs::read_to_string(moved.join("SKILL.md"))
            .unwrap()
            .contains("from the old pack"));
        assert!(!home.path().join(".agents/skills/gamma").exists());
        assert!(
            std::fs::read_to_string(home.path().join(".agents/skills/alpha/SKILL.md"))
                .unwrap()
                .contains("before update")
        );
    }
}

/// Flow: park (or park then unpark) a skill, then `undo` or `restore` the
/// latest change from the CLI. Expectation: the copy moves back the other
/// way, as MCP `undo` and the desktop Activity page do, and the change then
/// reads as undone. Failure: the CLI refuses with "Use unpark", or the copy
/// stays where the change left it.
#[test]
fn cli_undo_and_restore_move_the_latest_park_or_unpark_back_or_leave_it_where_it_was() {
    for unpark in [false, true] {
        for by_id in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let latest = undo_fixtures::parked_after_install(home.path(), unpark);
            let result = if by_id {
                cli(home.path(), &["restore", "--event-id", &latest.0])
            } else {
                cli(home.path(), &["undo"])
            };
            assert_eq!(result["status"], "ok", "{result}");
            let location = if unpark {
                ".agents/skills-parked/universal/alpha/SKILL.md"
            } else {
                ".agents/skills/alpha/SKILL.md"
            };
            assert!(std::fs::read_to_string(home.path().join(location))
                .unwrap()
                .contains("Keep this skill."));
            let history = changes(home.path());
            let undone = history
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == latest.0.as_str())
                .unwrap();
            assert_eq!(undone["restore"]["restorable"], "reverted", "{history}");
        }
    }
}

/// Older releases split a project skill and parked pi's copy. Recreate
/// those two rows, with and without the later `agent_off_split` marker.
/// Expectation: `restore` on the park row refuses and names the split event;
/// `undo` reverses the whole turn-off: the shared copy is back and pi has
/// no copy of its own, parked or not. Failure: `undo` picks the turn-off's
/// park step alone, which gives pi its copy back and leaves the shared
/// folder split.
#[test]
fn cli_undo_after_a_turn_off_undoes_the_whole_turn_off_or_only_its_park() {
    for legacy_unmarked in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("work");
        let shared = project.join(".agents/skills/alpha");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(
            shared.join("SKILL.md"),
            "---\nname: alpha\ndescription: A project skill.\n---\nKeep this skill.\n",
        )
        .unwrap();
        let cli = |home: &Path, arguments: &[&str]| {
            let scoped = [arguments, &["--project", project.to_str().unwrap()]].concat();
            cli(home, &scoped)
        };
        let deployment = |agent: &str| {
            let scan = cli(home.path(), &["scan"]);
            scan["data"]["skills"][0]["deployments"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|d| d["id"].as_str())
                .find(|id| id.contains(&format!("/{agent}/")))
                .unwrap()
                .to_owned()
        };
        let split = cli(
            home.path(),
            &[
                "split",
                "--ref",
                &deployment("universal"),
                "--agent",
                "codex",
                "--agent",
                "pi",
            ],
        );
        let split_id = split["event_id"].as_str().unwrap();
        cli(home.path(), &["park", "--ref", &deployment("pi")]);
        assert!(!shared.exists());
        let conn =
            rusqlite::Connection::open(home.path().join(".skill-studio/history/events.sqlite3"))
                .unwrap();
        let (park_id, parked): (String, String) = conn
            .query_row(
                "SELECT id, json_extract(payload, '$.to') FROM events WHERE kind = 'park'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        conn.execute("UPDATE events SET harness = 'pi', payload = json_set(payload, '$.agent_off', json_object('agent','pi','parked_to', ?1)) WHERE id = ?2",
            rusqlite::params![parked, split_id]).unwrap();
        if !legacy_unmarked {
            conn.execute("UPDATE events SET payload = json_set(payload, '$.agent_off_split', ?1) WHERE id = ?2",
                rusqlite::params![split_id, park_id]).unwrap();
        }

        let refused = cli(home.path(), &["restore", "--event-id", &park_id]);
        assert_eq!(refused["status"], "error", "{refused}");
        let message = refused["errors"][0]["message"].as_str().unwrap();
        assert!(
            message.contains(split_id) && !message.contains("Use unpark"),
            "legacy={legacy_unmarked}: {refused}"
        );

        let undone = cli(home.path(), &["undo"]);
        assert_eq!(undone["status"], "ok", "legacy={legacy_unmarked}: {undone}");
        assert!(std::fs::read_to_string(shared.join("SKILL.md"))
            .unwrap()
            .contains("Keep this skill."));
        assert!(!project.join(".codex/skills/alpha").exists());
        assert!(!project.join(".pi/skills/alpha").exists());
    }
}

/// Flow: turn a skill off and on a few times, then retry `restore` of the
/// first turn-on. Expectation: it reports the park that undid it, the one
/// `history` names. Failure: it names a later park, whose redo would reverse
/// a newer change.
#[test]
fn cli_restore_of_an_undone_unpark_names_the_park_that_undid_it_or_a_later_one() {
    let home = tempfile::tempdir().unwrap();
    undo_fixtures::parked_after_install(home.path(), false);
    let mut ids = Vec::new();
    for command in ["unpark", "park", "unpark", "park"] {
        let result = cli(home.path(), &[command, "alpha"]);
        ids.push(result["event_id"].as_str().unwrap().to_owned());
    }
    let retry = cli(home.path(), &["restore", "--event-id", &ids[0]]);
    assert_eq!(retry["data"]["already_restored"], true, "{retry}");
    assert_eq!(
        retry["data"]["restore_event_id"],
        ids[1].as_str(),
        "{retry}"
    );
}

/// Flow: park a skill, move its folder back by hand, then `restore` the park.
/// Expectation: the CLI reports it already undone, as MCP `undo` does.
/// Failure: the CLI reports an error for a skill that is already on.
#[test]
fn cli_restore_of_a_park_whose_copy_is_already_back_reports_it_undone_or_fails() {
    let home = tempfile::tempdir().unwrap();
    let parked = undo_fixtures::parked_after_install(home.path(), false);
    std::fs::rename(
        home.path().join(".agents/skills-parked/universal/alpha"),
        home.path().join(".agents/skills/alpha"),
    )
    .unwrap();
    let result = cli(home.path(), &["restore", "--event-id", &parked.0]);
    assert_eq!(result["status"], "ok", "{result}");
    assert_eq!(result["data"]["already_restored"], true, "{result}");
}

#[test]
fn cli_history_and_restore_report_backup_expired_or_offer_a_missing_backup() {
    let home = tempfile::tempdir().unwrap();
    let (expired, live) = undo_fixtures::expired_backup(home.path());
    let history = changes(home.path());
    let row = history
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == expired.0)
        .unwrap();
    assert_eq!(row["restore"]["restorable"], "backup_expired");
    let text = |arguments: &[&str]| {
        let output = test_home::command(undo_fixtures::cli_binary(), home.path())
            .args(arguments)
            .args(["--home", home.path().to_str().unwrap()])
            .env("HOME", home.path())
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    };
    let history = text(&["events", "--limit", "200"]);
    assert!(history.contains("too old to undo"), "{history}");
    assert!(!history.contains(&expired.0), "{history}");
    let refused = text(&["restore", "--event-id", &expired.0]);
    assert!(refused.contains("Backup expired"), "{refused}");
    let restored = cli(home.path(), &["restore", "--event-id", &expired.0]);
    assert_eq!(restored["status"], "error", "{restored}");
    assert_eq!(
        restored["errors"][0]["code"], "backup_expired",
        "{restored}"
    );
    assert!(restored["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("expired"));
    assert_eq!(
        std::fs::read(home.path().join(".agents/skills/alpha/SKILL.md")).unwrap(),
        live
    );
}

#[test]
fn cli_history_and_restore_refuse_unfinished_recovery_or_write_over_an_interrupted_plan() {
    let home = tempfile::tempdir().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    std::fs::write(foreign.path().join("sentinel"), b"foreign bytes stay").unwrap();
    let event = undo_fixtures::interrupted_plan_before_restore(home.path(), foreign.path());
    assert_eq!(changes(home.path())[0]["id"], event.0);
    let result = cli(home.path(), &["restore", "--event-id", &event.0, "--force"]);
    assert_eq!(result["errors"][0]["code"], "recovery_pending", "{result}");
    assert!(
        result["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("Recovery"),
        "{result}"
    );
    undo_fixtures::assert_secondary_replacement(home.path());
    assert!(!home.path().join(".agents/skills/alpha").exists());
    assert_eq!(
        std::fs::read(foreign.path().join("sentinel")).unwrap(),
        b"foreign bytes stay"
    );
    assert_eq!(changes(home.path())[0]["id"], event.0);
}

#[test]
fn cli_history_and_restore_hash_the_whole_large_asset_or_miss_a_tail_edit() {
    for (drift, failed) in [(false, false), (true, false), (false, true), (true, true)] {
        let home = tempfile::tempdir().unwrap();
        let (event, before, mut after) = undo_fixtures::large_asset_update(home.path(), failed);
        let asset = home.path().join(".agents/skills/alpha/asset.bin");
        if drift {
            *after.last_mut().unwrap() = b'c';
            std::fs::write(&asset, &after).unwrap();
        }
        let history = changes(home.path());
        assert_eq!(history[0]["id"], event.0);
        assert_eq!(
            history[0].get("status").and_then(Value::as_str),
            failed.then_some("failed")
        );
        let result = cli(home.path(), &["restore", "--event-id", &event.0]);
        if drift {
            assert_eq!(result["errors"][0]["code"], "drift_conflict", "{result}");
            assert!(
                std::fs::read(&asset).unwrap() == after,
                "refused Restore changed the large asset"
            );
        } else {
            assert_eq!(result["status"], "ok", "{result}");
            assert!(
                std::fs::read(&asset).unwrap() == before,
                "Restore did not recover the complete large asset"
            );
        }
    }
}

#[test]
fn cli_update_restore_and_undo_restore_keep_the_owned_lock_row_or_erase_a_later_skill() {
    for forced in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let (event, trace) = undo_fixtures::recorded_update(home.path());
        let edited = undo_fixtures::edit_recorded_lock(home.path(), forced);
        let history = changes(home.path());
        assert_eq!(history[0]["id"], event.0);
        let mut result = cli(home.path(), &["restore", "--event-id", &event.0]);
        if forced {
            assert_eq!(result["errors"][0]["code"], "drift_conflict", "{result}");
            undo_fixtures::assert_recorded_lock(
                home.path(),
                &edited["skills"]["trace-skill"],
                &edited["skills"]["unrelated"],
            );
            result = cli(home.path(), &["restore", "--event-id", &event.0, "--force"]);
        }
        assert_eq!(result["status"], "ok", "{result}");
        undo_fixtures::assert_recorded_lock(
            home.path(),
            &trace["lock_before"]["skills"]["trace-skill"],
            &edited["skills"]["unrelated"],
        );
        let restored = result["data"]["restore_event_id"].as_str().unwrap();
        let undone = cli(home.path(), &["restore", "--event-id", restored]);
        assert_eq!(undone["status"], "ok", "{undone}");
        undo_fixtures::assert_recorded_lock(
            home.path(),
            &edited["skills"]["trace-skill"],
            &edited["skills"]["unrelated"],
        );
    }
}

/// Kind 5, met in the app: a repo's `metadata.json` is in the lock row's hash
/// but is never installed, so only the file dates say the copy is unedited.
#[test]
fn undo_of_remove_keeps_file_dates_or_an_untouched_skill_counts_as_edited() {
    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join(".agents");
    let skill = agents.join("skills/solo");
    std::fs::create_dir_all(skill.join("rules")).unwrap();
    std::fs::create_dir_all(home.path().join(".claude")).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: solo\ndescription: Test.\n---\nBody\n",
    )
    .unwrap();
    std::fs::write(skill.join("rules/one.md"), "One\n").unwrap();
    let installed = std::time::SystemTime::now() - std::time::Duration::from_hours(2);
    for entry in ["SKILL.md", "rules/one.md", "rules", ""] {
        let file = std::fs::File::open(skill.join(entry)).unwrap();
        file.set_modified(installed).unwrap();
    }
    let at = chrono::DateTime::<chrono::Utc>::from(installed) + chrono::Duration::hours(1);
    let lock = serde_json::json!({"version": 3, "skills": {"solo": {
        "source": "acme/team", "sourceType": "github",
        "sourceUrl": "https://github.com/acme/team.git", "skillPath": "skills/solo/SKILL.md",
        "skillFolderHash": "1".repeat(40), "installedAt": at, "updatedAt": at,
    }}});
    std::fs::write(agents.join(".skill-lock.json"), lock.to_string()).unwrap();
    let edited = || {
        let pack = cli(home.path(), &["pack", "show", "acme/team"]);
        assert_eq!(pack["status"], "ok", "{pack}");
        pack["data"].to_string().contains("\"edited\":true")
    };
    assert!(!edited());
    let removed = cli(home.path(), &["remove", "solo"]);
    assert_eq!(removed["status"], "ok", "{removed}");
    assert!(!skill.exists());
    let undone = cli(home.path(), &["undo"]);
    assert_eq!(undone["status"], "ok", "{undone}");
    assert!(skill.join("rules/one.md").exists());
    assert!(!edited());
}

/// Kind 6, permissions that must not widen: only the owner could open this
/// skill's folders, so nobody else may after a Remove and its Undo.
#[test]
fn undo_of_remove_keeps_a_private_folder_private_or_others_on_the_computer_can_read_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = tempfile::tempdir().unwrap();
    let skill = home.path().join(".agents/skills/private-notes");
    std::fs::create_dir_all(skill.join("notes/empty")).unwrap();
    let text = "---\nname: private-notes\ndescription: Test.\n---\nBody\n";
    std::fs::write(skill.join("SKILL.md"), text).unwrap();
    std::fs::write(skill.join("notes/one.md"), "One\n").unwrap();
    let folders = [("", 0o700), ("notes", 0o750), ("notes/empty", 0o700)];
    for (folder, mode) in folders {
        let only_owner = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(skill.join(folder), only_owner).unwrap();
    }
    let lock = serde_json::json!({"version": 3, "skills": {"private-notes": {
        "source": "acme/team", "sourceType": "github",
        "sourceUrl": "https://github.com/acme/team.git",
        "skillPath": "skills/private-notes/SKILL.md", "skillFolderHash": "1".repeat(40),
        "installedAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-01T00:00:00Z",
    }}});
    std::fs::write(
        home.path().join(".agents/.skill-lock.json"),
        lock.to_string(),
    )
    .unwrap();
    let removed = cli(home.path(), &["remove", "private-notes"]);
    assert_eq!(removed["status"], "ok", "{removed}");
    assert!(!skill.exists());
    let undone = cli(home.path(), &["undo"]);
    assert_eq!(undone["status"], "ok", "{undone}");
    for (folder, mode) in folders {
        let now = skill.join(folder).metadata().unwrap().permissions().mode();
        assert_eq!(now & 0o777, mode, "{folder}");
    }
}

#[test]
fn cli_history_and_dotagents_remove_undo_restore_exact_saved_entries_or_erase_a_later_skill() {
    for later in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let event = undo_fixtures::removed_dotagents(home.path(), later);
        let history = changes(home.path());
        assert_eq!(history[0]["id"], event.0);
        let result = cli(home.path(), &["restore", "--event-id", &event.0]);
        assert_eq!(result["status"], "ok", "{result}");
        undo_fixtures::assert_dotagents_saved_entries(home.path(), later, true);
        let restored = result["data"]["restore_event_id"].as_str().unwrap();
        let history = changes(home.path());
        assert_eq!(history[0]["id"], restored);
        let undone = cli(home.path(), &["restore", "--event-id", restored]);
        assert_eq!(undone["status"], "ok", "{undone}");
        undo_fixtures::assert_dotagents_saved_entries(home.path(), later, false);
    }
}

#[test]
fn cli_dotagents_remove_undo_refuses_a_changed_slot_when_forced_or_replaces_another_entry() {
    for (lock, link, original_link) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (false, true, true),
        (true, true, true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let event = undo_fixtures::removed_dotagents_with_link(
            home.path(),
            true,
            original_link.then_some(lock),
        );
        let (path, newer) = undo_fixtures::conflict_dotagents_slot(home.path(), lock, link);
        for force in [false, true] {
            let mut args = vec!["restore", "--event-id", &event.0];
            if force {
                args.push("--force");
            }
            let result = cli(home.path(), &args);
            assert_eq!(result["errors"][0]["code"], "drift_conflict", "{result}");
            assert!(
                result["errors"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Dotagents"),
                "{result}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
            assert_eq!(
                std::fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                link
            );
            assert!(!home.path().join(".agents/skills/alpha").exists());
        }
    }
}

/// Writes the home that Skill Studio 0.5.6 left in
/// `fixtures/home-written-by-0.5.6.json`, with its paths moved to `home`.
fn write_home_of_0_5_6(home: &Path) {
    let plain = home.to_str().unwrap();
    let encoded = plain.replace('/', "%2F");
    let saved: Value = serde_json::from_str(
        &include_str!("../../../fixtures/home-written-by-0.5.6.json")
            .replace("{home}", plain)
            .replace("{home_encoded}", &encoded),
    )
    .unwrap();
    for (path, text) in saved["files"].as_object().unwrap() {
        let path = home.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.as_str().unwrap()).unwrap();
    }
    let sql: Vec<&str> = saved["events_sql"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect();
    rusqlite::Connection::open(home.join(".skill-studio/history/events.sqlite3"))
        .unwrap()
        .execute_batch(&sql.join("\n"))
        .unwrap();
}

/// Version 0.5.6 saved `cursor` as an agent in its history, its copy list and
/// its parked folders. All of it is Grok Build's.
#[test]
fn a_home_of_0_5_6_that_names_cursor_reads_as_grok_build_and_its_changes_undo() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    write_home_of_0_5_6(home);

    let scan = cli(home, &["scan"]);
    let text = scan.to_string();
    assert!(!text.contains(r#""harness":"cursor""#), "{scan}");
    let team = scan["data"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|skill| skill["deployments"].as_array().unwrap())
        .find(|copy| {
            copy["path"]
                .as_str()
                .unwrap()
                .ends_with(".cursor/skills/team")
        })
        .unwrap();
    assert_eq!(team["harness"], "grok-build");
    let id = team["id"].as_str().unwrap();
    assert!(
        id.starts_with("dep:v1/global/cursor/per-harness/team/"),
        "{id}"
    );

    cli(home, &["unpark", "solo"]);
    assert!(home.join(".cursor/skills/solo/SKILL.md").is_file());
    assert!(!home.join(".agents/skills-parked/cursor/solo").exists());

    // The split gave `cursor`, `codex` and `grok-build` a copy each.
    let split = "01MB976DRMKQNN8VMH3VJ145YG";
    let undone = cli(home, &["restore", "--event-id", split]);
    assert_eq!(undone["status"], "ok", "{undone}");
    assert!(home.join(".agents/skills/team/SKILL.md").is_file());
    for copy in [".cursor", ".codex", ".grok"] {
        assert!(!home.join(copy).join("skills/team").exists(), "{copy}");
    }
}
