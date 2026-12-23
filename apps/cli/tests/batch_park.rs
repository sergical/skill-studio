#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{json, Value};
#[path = "support/headless.rs"]
mod headless;
use headless::{cli, mcp};

fn skill(home: &std::path::Path, name: &str) {
    let path = home.join(".agents/skills").join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Test skill\n---\nBody\n"),
    )
    .unwrap();
}

/// An MCP schema 2 write answer in the CLI's terms: `status`, and for a
/// refusal each refused item as an `errors` entry with the call's code.
fn mcp_write(home: &std::path::Path, tool: &str, names: &[&str]) -> Value {
    let answer = mcp(home, tool, &json!({"skills": names}))["result"]["structuredContent"].clone();
    let Some(error) = answer.get("error") else {
        let status = if answer.get("failed").is_some() {
            "partial"
        } else {
            "ok"
        };
        return json!({"status": status, "answer": answer});
    };
    let mut entries: Vec<String> = Vec::new();
    for line in error["message"].as_str().unwrap().lines() {
        match entries.last_mut() {
            Some(last) if line.starts_with("  ") => {
                last.push('\n');
                last.push_str(line);
            }
            _ => entries.push(line.to_owned()),
        }
    }
    let errors: Vec<Value> = entries
        .into_iter()
        .map(|message| json!({"code": error["code"], "message": message}))
        .collect();
    json!({"status": "error", "errors": errors})
}

fn park(home: &std::path::Path, surface: &str, names: &[&str]) -> Value {
    if surface == "mcp" {
        mcp_write(home, "park", names)
    } else {
        let mut args = vec![surface];
        args.extend(names);
        cli(home, &args)
    }
}

#[test]
fn batch_park_and_unpark_restore_all_copies_or_name_the_surface() {
    // MCP's schema 2 answers are checked exactly in
    // `apps/mcp/tests/mcp_server.rs::schema_2_park_unpark_and_undo_answer_exactly_and_reverse_the_whole_call`.
    for surface in ["park", "disable"] {
        let home = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta"] {
            skill(home.path(), name);
        }
        let result = park(home.path(), surface, &["alpha", "beta"]);
        assert_eq!(result["status"], "ok", "{surface}: {result}");
        let items = result["data"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{surface}: {result}");
        for (item, name) in items.iter().zip(["alpha", "beta"]) {
            assert!(!home.path().join(".agents/skills").join(name).exists());
            assert!(std::path::Path::new(item["parked_path"].as_str().unwrap())
                .join("SKILL.md")
                .exists());
            assert!(!item["event_id"].as_str().unwrap().is_empty());
        }
        assert_ne!(items[0]["event_id"], items[1]["event_id"]);
        let undone = cli(home.path(), &["undo"]);
        assert_eq!(undone["status"], "ok", "{surface}: {undone}");
        let skills_dir = home.path().join(".agents/skills");
        for name in ["alpha", "beta"] {
            assert!(
                skills_dir.join(name).join("SKILL.md").exists(),
                "{surface}: {name}: {undone}"
            );
        }
        let redone = cli(home.path(), &["undo"]);
        assert_eq!(redone["status"], "ok", "{surface}: {redone}");
        for name in ["alpha", "beta"] {
            assert!(
                !skills_dir.join(name).exists(),
                "{surface}: {name}: {redone}"
            );
        }
        let repeated = park(home.path(), surface, &["alpha", "beta"]);
        assert_eq!(repeated["status"], "ok", "{surface}: {repeated}");
        let repeated_items = repeated["data"]["items"].as_array().unwrap();
        assert_eq!(repeated_items.len(), items.len());
        for (first, retry) in items.iter().zip(repeated_items) {
            assert_eq!(retry["already_parked"], true);
            assert_eq!(retry["parked_path"], first["parked_path"]);
            assert!(retry["event_id"].is_null());
        }
        let restored = cli(
            home.path(),
            &[
                if surface == "disable" {
                    "enable"
                } else {
                    "unpark"
                },
                "alpha",
                "beta",
            ],
        );
        assert_eq!(restored["status"], "ok", "{surface}: {restored}");
        assert_eq!(restored["data"]["items"].as_array().unwrap().len(), 2);
        for name in ["alpha", "beta"] {
            assert!(skills_dir.join(name).join("SKILL.md").exists());
        }
        let undone = cli(home.path(), &["undo"]);
        assert_eq!(undone["status"], "ok", "{surface}: {undone}");
        for name in ["alpha", "beta"] {
            assert!(
                !skills_dir.join(name).exists(),
                "{surface}: {name}: {undone}"
            );
        }
    }
}

/// Flow: in a home whose path has a space, park two skills together, then a
/// third, and run the `Undo:` command the first call printed. Then park the
/// two again, read the history of one, and undo by the id of its change.
/// Expectation: each undo moves both skills of the batch and leaves the third
/// parked, and the history of one skill says that its undo moves the other.
/// Failure means the printed command does not run, undoes another change, or
/// undoes more than it says.
#[test]
fn the_undo_command_a_park_prints_reverses_that_park_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("my home");
    for name in ["alpha", "beta", "later"] {
        skill(&home, name);
    }
    let text = |args: &[&str]| {
        let run = headless::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), &home)
            .args(args)
            .arg("--home")
            .arg(&home)
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        String::from_utf8(run.stdout).unwrap()
    };
    let live = |name: &str| home.join(".agents/skills").join(name).exists();
    let undo_line = |text: &str| {
        let line = text.lines().find(|line| line.starts_with("Undo"));
        line.unwrap_or_else(|| panic!("no undo command: {text}"))
            .to_owned()
    };

    let parked = text(&["park", "alpha", "beta"]);
    text(&["park", "later"]);
    let undone = headless::run_printed(&home, &undo_line(&parked));
    assert!(live("alpha") && live("beta") && !live("later"), "{undone}");

    text(&["park", "alpha", "beta"]);
    let history = text(&["events", "--skill", "alpha"]);
    assert!(undo_line(&history).contains("beta"), "{history}");
    let undone = headless::run_printed(&home, &undo_line(&history));
    assert!(live("alpha") && live("beta") && !live("later"), "{undone}");

    // Parked again on its own, alpha no longer moves with beta.
    text(&["park", "alpha"]);
    let history = text(&["events", "--skill", "beta"]);
    assert!(!undo_line(&history).contains("alpha"), "{history}");
}

/// Flow: inside a project, make its skill manual with `--project .`, go to
/// another folder, and run the undo command that the change printed. Do it
/// again with the undo command that the history prints.
/// Expectation: the skill's file is back as it was.
/// Failure means a project change saves a path that only works in one folder.
#[test]
fn a_project_change_is_undone_from_another_folder() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let project = home.join("work");
    let file = project.join(".claude/skills/alpha/SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let before = "---\nname: alpha\ndescription: Does alpha.\n---\nBody\n";
    std::fs::write(&file, before).unwrap();
    let run = |folder: &std::path::Path, args: &[&str]| {
        let run = headless::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), &home)
            .args(args)
            .arg("--home")
            .arg(&home)
            .current_dir(folder)
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        String::from_utf8(run.stdout).unwrap()
    };

    let undo = |text: &str| {
        let line = text.lines().find(|line| line.starts_with("Undo"));
        headless::run_printed(&home, line.unwrap_or_else(|| panic!("no undo: {text}")));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "{text}");
    };
    let manual = ["invocation", "alpha", "--manual", "--project", "."];

    let changed = run(&project, &manual);
    assert_ne!(std::fs::read_to_string(&file).unwrap(), before);
    undo(&changed);

    run(&project, &manual);
    assert_ne!(std::fs::read_to_string(&file).unwrap(), before);
    undo(&run(&home, &["events", "--skill", "alpha"]));
}

/// Flow: park two skills, put a new folder where one of them was, and undo.
/// Expectation: the undo moves the other skill back, stops, and prints a
/// command that takes back the part it did.
/// Failure means a half-finished undo leaves the user no way back.
#[test]
fn an_undo_that_stops_part_way_prints_the_command_that_takes_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    for name in ["alpha", "beta"] {
        skill(&home, name);
    }
    let run = |args: &[&str]| {
        let run = headless::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), &home)
            .args(args)
            .arg("--home")
            .arg(&home)
            .output()
            .unwrap();
        (run.status.success(), String::from_utf8(run.stdout).unwrap())
    };
    let beta = home.join(".agents/skills/beta");
    run(&["park", "alpha", "beta"]);
    skill(&home, "alpha");

    let (finished, text) = run(&["undo"]);
    assert!(!finished && beta.exists(), "{text}");
    let line = text.lines().find(|line| line.starts_with("Undo"));
    headless::run_printed(&home, line.unwrap_or_else(|| panic!("no undo: {text}")));
    assert!(!beta.exists(), "{text}");
}

#[test]
fn batch_park_refuses_every_bad_name_before_moving_a_valid_copy_on_cli_and_mcp() {
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        skill(home.path(), "alpha");
        skill(home.path(), "helper");
        let result = park(home.path(), surface, &["alpha", "missing", "hepler"]);
        assert_eq!(result["status"], "error", "{surface}: {result}");
        let entries = result["errors"].as_array().unwrap();
        assert_eq!(entries.len(), 2, "{surface}: {result}");
        for (entry, name) in entries.iter().zip(["missing", "hepler"]) {
            assert!(entry["message"].as_str().unwrap().starts_with(name));
            assert_eq!(entry["code"], "not_found");
        }
        // The name the user most likely meant, though the call did not name it.
        assert!(entries[1]["message"].as_str().unwrap().contains("helper"));
        assert!(home.path().join(".agents/skills/alpha/SKILL.md").exists());
        assert!(!home
            .path()
            .join(".agents/skills-parked/universal/alpha")
            .exists());
    }
}

#[test]
fn batch_park_refuses_ambiguous_link_and_plugin_names_before_any_move() {
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        skill(home.path(), "alpha");
        skill(home.path(), "duplicate");
        let other = home.path().join(".codex/skills/duplicate");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::copy(
            home.path().join(".agents/skills/duplicate/SKILL.md"),
            other.join("SKILL.md"),
        )
        .unwrap();
        let external = tempfile::tempdir().unwrap();
        skill(external.path(), "linked");
        std::os::unix::fs::symlink(
            external.path().join(".agents/skills/linked"),
            home.path().join(".codex/skills/linked"),
        )
        .unwrap();
        let plugin_root = home.path().join(".claude/plugins/cache/test/plugin/1.0");
        std::fs::create_dir_all(plugin_root.join(".claude-plugin")).unwrap();
        std::fs::write(
            plugin_root.join(".claude-plugin/plugin.json"),
            r#"{"name":"plugin","version":"1.0"}"#,
        )
        .unwrap();
        let plugin = home
            .path()
            .join(".claude/plugins/cache/test/plugin/1.0/skills/bundled");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("SKILL.md"),
            "---\nname: bundled\ndescription: Test skill\n---\nBody\n",
        )
        .unwrap();
        skill(home.path(), "occupied");
        assert_eq!(cli(home.path(), &["park", "occupied"])["status"], "ok");
        skill(home.path(), "occupied");
        let result = park(
            home.path(),
            surface,
            &["alpha", "duplicate", "linked", "bundled", "occupied"],
        );
        assert_eq!(result["status"], "error", "{surface}: {result}");
        let entries = result["errors"].as_array().unwrap();
        assert_eq!(entries.len(), 4, "{surface}: {result}");
        assert_eq!(entries[0]["code"], "ambiguous_target");
        for (entry, name) in entries
            .iter()
            .zip(["duplicate", "linked", "bundled", "occupied"])
        {
            assert!(entry["message"].as_str().unwrap().starts_with(name));
        }
        assert!(home.path().join(".agents/skills/alpha/SKILL.md").exists());
        assert!(other.join("SKILL.md").exists());
        assert!(plugin.join("SKILL.md").exists());
    }
}

#[test]
fn batch_unpark_refuses_bad_names_before_restoring_any_copy_on_cli_and_mcp() {
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta"] {
            skill(home.path(), name);
        }
        let parked = park(home.path(), surface, &["alpha", "beta"]);
        assert_eq!(parked["status"], "ok", "{parked}");
        let refused = if surface == "mcp" {
            mcp_write(home.path(), "unpark", &["alpha", "missing", "absent"])
        } else {
            cli(home.path(), &["unpark", "alpha", "missing", "absent"])
        };
        assert_eq!(refused["status"], "error", "{refused}");
        for (index, name) in ["missing", "absent"].into_iter().enumerate() {
            assert!(refused["errors"][index]["message"]
                .as_str()
                .unwrap()
                .contains(name));
        }
        for name in ["alpha", "beta"] {
            assert!(!home.path().join(".agents/skills").join(name).exists());
            assert!(home
                .path()
                .join(".agents/skills-parked/universal")
                .join(name)
                .join("SKILL.md")
                .exists());
        }
    }
}

#[test]
fn occupied_park_slot_refuses_all_names_instead_of_parking_alpha() {
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta"] {
            skill(home.path(), name);
        }
        std::fs::create_dir_all(home.path().join(".agents/skills-parked/universal/beta")).unwrap();
        let result = park(home.path(), surface, &["alpha", "beta"]);
        assert_eq!(result["status"], "error", "{result}");
        assert!(result["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("beta"));
        assert!(
            home.path().join(".agents/skills/alpha/SKILL.md").exists(),
            "alpha moved: {result}"
        );
    }
}

#[test]
fn occupied_restore_destination_refuses_all_names_instead_of_restoring_alpha() {
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta"] {
            skill(home.path(), name);
        }
        assert_eq!(
            park(home.path(), surface, &["alpha", "beta"])["status"],
            "ok"
        );
        std::fs::create_dir_all(home.path().join(".agents/skills/beta")).unwrap();
        let result = if surface == "mcp" {
            mcp_write(home.path(), "unpark", &["alpha", "beta"])
        } else {
            cli(home.path(), &["unpark", "alpha", "beta"])
        };
        assert_eq!(result["status"], "error", "{result}");
        assert!(result["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("beta"));
        assert!(
            !home.path().join(".agents/skills/alpha").exists(),
            "alpha restored: {result}"
        );
    }
}

#[test]
fn mid_batch_io_failure_keeps_done_event_and_names_failed_and_untried_items() {
    use std::os::unix::fs::PermissionsExt;
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta", "gamma"] {
            skill(home.path(), name);
        }
        let parent = home.path().join(".codex/skills");
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::rename(home.path().join(".agents/skills/beta"), parent.join("beta")).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = park(home.path(), surface, &["alpha", "beta", "gamma"]);
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result["status"], "partial", "{result}");
        let history = cli(home.path(), &["events", "--skill", "alpha"]);
        if surface == "mcp" {
            // One undo handle reverses what the batch did before it stopped.
            let answer = &result["answer"];
            assert_eq!(answer["changed"][0]["skill"], "alpha", "{result}");
            assert_eq!(answer["undo"], history["data"][0]["id"], "{result}");
            assert_eq!(answer["failed"]["skill"], "beta");
            assert_eq!(answer["not_tried"], json!(["gamma"]));
        } else {
            assert_eq!(
                history["data"][0]["id"],
                result["data"]["items"][0]["event_id"]
            );
            assert_eq!(result["data"]["failure"]["skill"], "beta");
            assert_eq!(result["data"]["not_tried"], json!(["gamma"]));
            let undone = cli(home.path(), &["undo"]);
            assert_eq!(undone["status"], "ok", "{undone}");
            assert!(
                home.path().join(".agents/skills/alpha/SKILL.md").exists(),
                "{undone}"
            );
        }
        assert!(home.path().join(".agents/skills/gamma/SKILL.md").exists());
    }
}

/// Flow: park one name that has two real copies. Expectation: the CLI and the
/// MCP both return `ambiguous_target`; the CLI lists the id of each copy and
/// the MCP points to `skill`, which lists each copy's ref. Failure means the
/// caller cannot pick one copy.
#[test]
fn one_ambiguous_name_returns_the_same_code_and_copy_ids_on_cli_and_mcp() {
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        skill(home.path(), "alpha");
        let other = home.path().join(".codex/skills/alpha");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::copy(
            home.path().join(".agents/skills/alpha/SKILL.md"),
            other.join("SKILL.md"),
        )
        .unwrap();
        let result = park(home.path(), surface, &["alpha"]);
        assert_eq!(
            result["errors"][0]["code"], "ambiguous_target",
            "{surface}: {result}"
        );
        let message = result["errors"][0]["message"].as_str().unwrap();
        if surface == "mcp" {
            // The agent reads the copies' short refs with `skill`.
            assert!(message.contains("Pass the ref of one"), "{result}");
        } else {
            assert_eq!(message.matches(" id ").count(), 2, "{surface}: {result}");
        }
        assert!(other.join("SKILL.md").exists());
        assert!(home.path().join(".agents/skills/alpha/SKILL.md").exists());
    }
}

#[test]
fn blocked_recorded_link_refuses_batch_unpark_before_restoring_any_copy_on_cli_and_mcp() {
    for surface in ["park", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta"] {
            skill(home.path(), name);
        }
        let link = home.path().join(".claude/skills/beta");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("../../.agents/skills/beta", &link).unwrap();
        assert_eq!(
            park(home.path(), surface, &["alpha", "beta"])["status"],
            "ok"
        );
        assert!(!link.exists());
        std::fs::write(&link, b"keep this file").unwrap();
        let result = if surface == "mcp" {
            mcp_write(home.path(), "unpark", &["alpha", "beta"])
        } else {
            cli(home.path(), &["unpark", "alpha", "beta"])
        };
        assert_eq!(result["status"], "error", "{result}");
        assert!(result["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("beta"));
        for name in ["alpha", "beta"] {
            assert!(
                !home.path().join(".agents/skills").join(name).exists(),
                "{name} restored: {result}"
            );
            assert!(home
                .path()
                .join(".agents/skills-parked/universal")
                .join(name)
                .join("SKILL.md")
                .exists());
        }
        assert_eq!(std::fs::read(&link).unwrap(), b"keep this file");
    }
}

#[test]
fn batch_unpark_recreates_a_removed_skills_folder_and_link_instead_of_refusing_in_the_precheck() {
    let home = tempfile::tempdir().unwrap();
    for name in ["alpha", "beta"] {
        skill(home.path(), name);
    }
    let link = home.path().join(".claude/skills/beta");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../../.agents/skills/beta", &link).unwrap();
    assert_eq!(
        park(home.path(), "park", &["alpha", "beta"])["status"],
        "ok"
    );
    std::fs::remove_dir(home.path().join(".agents/skills")).unwrap();
    let result = cli(home.path(), &["unpark", "alpha", "beta"]);
    assert_eq!(result["status"], "ok", "{result}");
    assert!(link.join("SKILL.md").exists(), "{result}");
}

#[test]
fn batches_over_the_size_limit_are_refused_alike_on_cli_and_mcp_before_any_item_runs() {
    let names: Vec<String> = (0..=skill_studio_core::ops::MAX_BATCH_ITEMS)
        .map(|i| format!("s{i}"))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut messages = Vec::new();
    for surface in ["park", "unpark", "mcp-park", "mcp-unpark"] {
        let home = tempfile::tempdir().unwrap();
        for name in &names {
            skill(home.path(), name);
        }
        let result = match surface {
            "mcp-park" => park(home.path(), "mcp", &names),
            "mcp-unpark" => mcp_write(home.path(), "unpark", &names),
            cli_surface => park(home.path(), cli_surface, &names),
        };
        assert_eq!(result["status"], "error", "{surface}: {result}");
        assert_eq!(result["errors"][0]["code"], "invalid_request", "{surface}");
        messages.push(result["errors"][0]["message"].clone());
        assert!(home.path().join(".agents/skills/s0/SKILL.md").exists());
    }
    let home = tempfile::tempdir().unwrap();
    let mut args = vec!["update", "--method", "skills-sh"];
    for name in &names {
        args.extend(["--skill", name]);
    }
    let requests: Vec<_> = names
        .iter()
        .map(|name| json!({"skill": name, "method": "skills_sh", "scope": {"scope": "global"}}))
        .collect();
    for result in [
        cli(home.path(), &args),
        mcp(home.path(), "update_all", &json!({"requests": requests}))["result"]
            ["structuredContent"]
            .clone(),
    ] {
        assert_eq!(result["status"], "error", "update: {result}");
        assert_eq!(result["errors"][0]["code"], "invalid_request", "update");
        messages.push(result["errors"][0]["message"].clone());
    }
    let expected = format!(
        "This batch has {} skills. One call takes at most {}; split the rest into another call.",
        names.len(),
        skill_studio_core::ops::MAX_BATCH_ITEMS
    );
    for message in messages {
        assert_eq!(message, expected);
    }
}
