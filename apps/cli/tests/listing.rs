#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use crate::test_home;

use crate::headless;

fn write(home: &std::path::Path, path: &str, text: &str) {
    let path = home.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn skill(home: &std::path::Path, root: &str, name: &str, description: &str) {
    write(
        home,
        &format!("{root}/{name}/SKILL.md"),
        &format!("---\nname: {name}\ndescription: {description}\n---\n"),
    );
}

fn listing(home: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let mut cmd = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home);
    cmd.args([
        "listing",
        "--fixture",
        home.to_str().unwrap(),
        "--json=full",
    ])
    .args(args)
    .env("HOME", home)
    .env("CODEX_HOME", home.join(".codex"))
    .env("XDG_CONFIG_HOME", home.join(".config"))
    .env("SKILL_STUDIO_TELEMETRY", "0");
    let out = cmd.output().unwrap();
    let envelope = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    envelope["data"].clone()
}

fn row(data: &serde_json::Value, harness: &str) -> serde_json::Value {
    data["listings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["harness"] == harness && r["scope"]["scope"] == "global")
        .unwrap()
        .clone()
}

fn state(row: &serde_json::Value, name: &str) -> String {
    row["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing from {row}"))["state"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn claude_listing_keeps_descriptions_of_used_skills_at_the_catalog_window_instead_of_a_200k_default(
) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let text = "x".repeat(100);
    for name in ["a", "b", "c"] {
        skill(home, ".claude/skills", name, &text);
    }
    // Manual-only now, but the recorded session still listed it.
    write(
        home,
        ".claude/skills/m/SKILL.md",
        "---\nname: m\ndescription: manual\ndisable-model-invocation: true\n---\n",
    );
    write(
        home,
        ".claude/cache/model-catalog/cc.json",
        r#"{"fetchedAt":1,"catalog":{"config":{"models":[{"id":"claude-opus-5-5","runtime":{"max_input_tokens":1000000}}],"provider_alias_targets":{"opus":{"default":"claude-opus-5-5"}}}}}"#,
    );
    // 1000000 tokens x 3 characters x 0.00006 = 180 characters.
    write(
        home,
        ".claude/settings.json",
        r#"{"model":"opus","skillListingBudgetFraction":0.00006,"skillOverrides":{"dataviz":"off"}}"#,
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    write(
        home,
        ".claude.json",
        &format!(r#"{{"skillUsage":{{"b":{{"usageCount":5,"lastUsedAt":{now}}}}}}}"#),
    );
    // A recorded session: the bundled `dataviz` keeps its description.
    let content = format!(
        "- a\\n- b: {text}\\n- c\\n- m\\n- dataviz: {}",
        "y".repeat(50)
    );
    write(
        home,
        ".claude/projects/-work/s.jsonl",
        &format!(
            "{}\n{}\n",
            format_args!(
                r#"{{"type":"attachment","timestamp":"2026-11-19T00:00:00Z","attachment":{{"type":"skill_listing","isInitial":true,"names":["a","b","c","m","dataviz"],"content":"{content}"}}}}"#
            ),
            r#"{"type":"assistant","message":{"model":"claude-opus-5-5"}}"#
        ),
    );
    write(
        home,
        ".local/share/chezmoi/private_dot_claude/private_settings.json.tmpl",
        "{}",
    );

    let data = listing(home, &[]);
    let claude = row(&data, "claude-code");
    assert_eq!(claude["evidence"], "preview");
    assert_eq!(row(&data, "grok-build")["evidence"], "discovery");
    assert_eq!(claude["budget"], 180);
    assert_eq!(claude["context_window_tokens"], 1_000_000);
    assert_eq!(claude["uses_default_context_window"], false);
    assert_eq!(state(&claude, "b"), "described");
    assert_eq!(state(&claude, "a"), "name_only");
    assert_eq!(state(&claude, "c"), "name_only");
    // Turned off now, so the session's bundled `dataviz` is hidden, not listed.
    let dataviz: Vec<_> = claude["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["name"] == "dataviz")
        .collect();
    assert_eq!(dataviz.len(), 1);
    assert_eq!(dataviz[0]["scanned"], false);
    assert_eq!(dataviz[0]["state"], "hidden");
    assert_eq!(
        claude["entries"][1]["observed"], "described",
        "b, listed second, had a description in the session"
    );
    assert_eq!(claude["observed_session"]["model"], "claude-opus-5-5");
    let m: Vec<_> = claude["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["name"] == "m")
        .collect();
    assert_eq!(
        m.len(),
        1,
        "a hidden skill came back from the session: {m:?}"
    );
    assert_eq!(m[0]["state"], "hidden");
    assert!(claude["setting"]["chezmoi_source"]
        .as_str()
        .unwrap()
        .ends_with("private_dot_claude/private_settings.json.tmpl"));

    let wider = row(&listing(home, &["--claude-fraction", "1"]), "claude-code");
    assert_eq!(state(&wider, "a"), "described");
    assert_eq!(
        wider["setting"]["snippet"],
        "\"skillListingBudgetFraction\": 1"
    );

    let outside = dir.path().join("elsewhere.jsonl");
    std::fs::copy(home.join(".claude/projects/-work/s.jsonl"), &outside).unwrap();
    let mut cmd = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home);
    let out = cmd
        .args([
            "listing",
            "--fixture",
            home.to_str().unwrap(),
            "--json=full",
            "--claude-session",
        ])
        .arg(&outside)
        .env("HOME", home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        envelope["status"], "error",
        "a transcript outside Claude's projects was read"
    );

    let mcp = headless::mcp_with_env(
        home,
        "listing",
        &serde_json::json!({}),
        &[(
            "SKILL_STUDIO_FIXTURE".to_string(),
            home.to_str().unwrap().to_string(),
        )],
    );
    assert_eq!(data, mcp["result"]["structuredContent"]["data"]);
}

#[test]
fn codex_session_comparison_reads_only_rollouts_in_this_homes_session_folders() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let other = tempfile::tempdir().unwrap();
    // Named like a rollout, in a folder named like Codex's, outside this home.
    let foreign = other.path().join(".codex/sessions/rollout-1.jsonl");
    std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
    std::fs::write(&foreign, "").unwrap();
    let mut cmd = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home);
    cmd.args([
        "listing",
        "--fixture",
        home.to_str().unwrap(),
        "--json=full",
    ])
    .args(["--codex-session", foreign.to_str().unwrap()])
    .env("HOME", home)
    .env("CODEX_HOME", home.join(".codex"))
    .env("SKILL_STUDIO_TELEMETRY", "0");
    let out = cmd.output().unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(envelope["status"], "error", "{envelope}");
    assert!(envelope["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("in this home"));
}

#[test]
fn session_actions_keep_private_transcript_and_pr_details_out_of_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let recent = chrono::Utc::now().to_rfc3339();
    write(
        home,
        ".claude/projects/-work/private.jsonl",
        &r#"{"type":"user","message":{"content":"private prompt"}}
{"type":"assistant","timestamp":"RECENT","message":{"content":[{"type":"tool_use","name":"Skill","input":{"skill":"review"}},{"type":"tool_use","name":"Bash","id":"private-call","input":{"command":"cd /work && gh pr create --title private-title --head private-branch 2>&1"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"private-call","content":"Warning: 1 uncommitted change\nhttps://github.com/private/repo/pull/88\nhint: For updates, use this instead of polling:\n    gh event listen --resource https://github.com/private/repo/pull/88 --event private-event\n  - It prints the first event."}]}}
{"type":"assistant","timestamp":"RECENT","message":{"content":[{"type":"tool_use","name":"Bash","id":"private-push","input":{"command":"git push -u origin private-branch"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"private-push","content":"To git@github.com:private/repo.git\n * [new branch] private-branch -> private-branch"}]}}
{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__t3-code__pull_request_create","id":"private-existing","input":{"title":"private-title"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"private-existing","content":[{"type":"text","text":"{\"created\":false,\"url\":\"https://github.com/private/repo/pull/88\"}"}]}]}}
"#.replace("RECENT", &recent),
    );
    write(
        home,
        ".codex/archived_sessions/private.jsonl",
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"private-call","input":"const r = await tools.mcp__t3_code__pull_request_create({title:'private-title'}); text(r)"}}
{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"private-call","output":[{"type":"input_text","text":"Script completed\nWall time: 1 seconds\nOutput:\n"},{"type":"input_text","text":"{\"structuredContent\":{\"created\":true,\"url\":\"https://github.com/private/repo/pull/89\",\"note\":\"private-result\"}}"}]}}
"#,
    );
    let answer = headless::cli(home, &["sessions", "--actions"]);
    assert_eq!(answer["data"]["confirmed"], 2, "{answer}");
    assert_eq!(answer["data"]["failed"], 1, "{answer}");
    assert_eq!(answer["data"]["attempts"][0]["skills_before"][0], "review");
    assert_eq!(answer["data"]["confirmed_by_skill"]["review"], 1);
    let week = headless::cli(home, &["sessions", "--actions", "--days", "7"]);
    assert_eq!(week["data"]["confirmed_by_skill"]["review"], 1);
    assert_eq!(week["data"]["window"]["undated"], 2);
    assert_eq!(week["data"]["pushes"]["confirmed_by_skill"]["review"], 1);
    assert_eq!(week["data"]["attempts"][1]["action"], "push");
    let rpc = headless::mcp(home, "usage", &serde_json::json!({"actions":true,"days":7}));
    let actions = &rpc["result"]["structuredContent"];
    assert_eq!(actions["confirmed_by_skill"]["review"], 1);
    assert_eq!(actions["pushes"]["confirmed_by_skill"]["review"], 1);
    assert_eq!(actions["window"]["undated"], 2);
    let text = &rpc["result"]["content"];
    let data = format!("{} {} {actions} {text}", answer["data"], week["data"]);
    for detail in [
        "private",
        "gh pr create",
        "git push",
        "github.com",
        &recent[..19],
    ] {
        assert!(!data.contains(detail), "{data}");
    }
}
