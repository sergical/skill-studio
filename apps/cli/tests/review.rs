#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
#[path = "support/test_home.rs"]
mod test_home;

use std::path::Path;

fn run(home: &Path, args: &[&str]) -> serde_json::Value {
    cli(home, "review", args)
}

fn cli(home: &Path, command: &str, args: &[&str]) -> serde_json::Value {
    let out = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home)
        .arg(command)
        .args(args)
        .args(["--home", home.to_str().unwrap(), "--json"])
        .env("HOME", home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).expect("CLI returns an envelope")
}

#[test]
fn review_set_due_counts_fixture_sessions_and_clear_removes_or_future_dates_leak() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".claude/skills/gamma");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("SKILL.md"),
        "---\nname: gamma\ndescription: Test.\n---\n",
    )
    .unwrap();
    let logs = home.path().join(".claude/projects/work");
    std::fs::create_dir_all(&logs).unwrap();
    let yesterday = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    std::fs::write(logs.join("session.jsonl"), concat!(
        "{\"type\":\"assistant\",\"sessionId\":\"session-1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Skill\",\"input\":{\"skill\":\"gamma\"}}]}}\n",
        "bad json\n").replace("2026-01-01T00:00:00Z", &yesterday)).unwrap();
    assert_eq!(
        run(home.path(), &["set", "gamma", "2000-01-01"])["status"],
        "ok"
    );
    let due = run(home.path(), &["due"]);
    assert_eq!(due["data"]["rows"][0]["skill"], "gamma");
    assert_eq!(due["data"]["rows"][0]["review_date"], "2000-01-01");
    assert_eq!(due["data"]["rows"][0]["sessions"], 1);
    assert_eq!(due["data"]["partial"], true);
    assert!(!due["data"]["observations"].as_array().unwrap().is_empty());
    run(home.path(), &["set", "gamma", "2999-01-01"]);
    assert_eq!(
        run(home.path(), &["due"])["data"]["rows"],
        serde_json::json!([])
    );
    run(home.path(), &["set", "gamma", "2000-01-01"]);
    run(home.path(), &["clear", "gamma"]);
    assert_eq!(
        run(home.path(), &["due"])["data"]["rows"],
        serde_json::json!([])
    );
}

#[test]
fn undoing_one_review_date_preserves_a_later_date_for_another_skill() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    for skill in ["alpha", "bravo"] {
        let path = home.join(".agents/skills").join(skill);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {skill}\ndescription: Example.\n---\n"),
        )
        .unwrap();
    }
    let first = run(home, &["set", "alpha", "2030-05-01"]);
    let original = first["event_id"]
        .as_str()
        .expect("a changed date has an Activity event");
    let repeat = run(home, &["set", "alpha", "2030-05-01"]);
    assert!(repeat["event_id"].is_null(), "{repeat}");
    run(home, &["set", "bravo", "2031-01-02"]);
    let history = cli(home, "events", &["--skill", "alpha", "--check-drift"]);
    let rows = history["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], original);
    assert_eq!(rows[0]["drift"], "clean");
    let restored = cli(home, "restore", &["--event-id", original]);
    assert_eq!(restored["status"], "ok", "{restored}");
    let dates: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join(".agents/review-dates.json")).unwrap())
            .unwrap();
    assert_eq!(dates["dates"], serde_json::json!({"bravo": "2031-01-02"}));
}

#[test]
fn review_unknown_skill_is_refused_instead_of_storing_a_date() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        vec!["set", "missing", "2000-01-01"],
        vec!["clear", "missing"],
    ] {
        let result = run(home.path(), &args);
        assert_eq!(result["errors"][0]["code"], "not_found");
        assert!(result["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("missing"));
    }
}

fn gamma_with_one_session(home: &Path) {
    let root = home.join(".claude/skills/gamma");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("SKILL.md"),
        "---\nname: gamma\ndescription: Test.\n---\n",
    )
    .unwrap();
    let logs = home.join(".claude/projects/work");
    std::fs::create_dir_all(&logs).unwrap();
    let yesterday = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    std::fs::write(logs.join("session.jsonl"), "{\"type\":\"assistant\",\"sessionId\":\"session-1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Skill\",\"input\":{\"skill\":\"gamma\"}}]}}\n".replace("2026-01-01T00:00:00Z", &yesterday)).unwrap();
}

#[test]
fn review_removed_skill_leaves_due_and_can_be_cleared_instead_of_staying_stuck() {
    let home = tempfile::tempdir().unwrap();
    gamma_with_one_session(home.path());
    assert_eq!(
        run(home.path(), &["set", "gamma", "2000-01-01"])["status"],
        "ok"
    );
    std::fs::remove_dir_all(home.path().join(".claude/skills/gamma")).unwrap();
    assert_eq!(
        run(home.path(), &["due"])["data"]["rows"],
        serde_json::json!([])
    );
    assert_eq!(run(home.path(), &["clear", "gamma"])["status"], "ok");
}

#[test]
fn review_due_reuses_the_cli_usage_cache_instead_of_writing_a_second_index() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    gamma_with_one_session(&home);
    let cli = |args: &[&str]| {
        let out = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), &home)
            .args(args)
            .arg("--json")
            .env("HOME", &home)
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .output()
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("envelope")
    };
    cli(&["usage"]);
    let cache = walkdir(&home)
        .into_iter()
        .find(|p| p.file_name().unwrap() == "cli-skill-uses.json")
        .expect("CLI usage cache");
    let epoch = std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH);
    std::fs::File::options()
        .write(true)
        .open(&cache)
        .unwrap()
        .set_times(epoch)
        .unwrap();
    cli(&["review", "set", "gamma", "2000-01-01"]);
    let due = cli(&["review", "due"]);
    assert_eq!(due["data"]["rows"][0]["sessions"], 1, "{due}");
    assert_eq!(
        std::fs::metadata(&cache).unwrap().modified().unwrap(),
        std::time::SystemTime::UNIX_EPOCH
    );
    assert!(!home.join(".agents/review-usage.json").exists());
}

fn walkdir(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walkdir(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn review_sessions_use_log_identities_when_native_ids_are_missing() {
    let home = tempfile::tempdir().unwrap();
    gamma_with_one_session(home.path());
    let logs = home.path().join(".claude/projects/work");
    let parent = logs.join("session.jsonl");
    let mut record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&parent).unwrap()).unwrap();
    record.as_object_mut().unwrap().remove("sessionId");
    let line = record.to_string() + "\n";
    std::fs::write(&parent, line.repeat(2)).unwrap();
    assert_eq!(
        run(home.path(), &["set", "gamma", "2000-01-01"])["status"],
        "ok"
    );
    assert_eq!(run(home.path(), &["due"])["data"]["rows"][0]["sessions"], 1);
    let child = logs.join("session/subagents");
    std::fs::create_dir_all(&child).unwrap();
    record["timestamp"] = (chrono::Utc::now() - chrono::Duration::hours(1))
        .to_rfc3339()
        .into();
    std::fs::write(child.join("child.jsonl"), record.to_string() + "\n").unwrap();
    assert_eq!(run(home.path(), &["due"])["data"]["rows"][0]["sessions"], 2);
}
