#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use headless::test_home;
use std::io::Write;

#[allow(dead_code)]
#[path = "support/headless.rs"]
mod headless;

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

fn sessions(home: &std::path::Path) -> serde_json::Value {
    let mut cmd = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home);
    cmd.args([
        "sessions",
        "--fixture",
        home.to_str().unwrap(),
        "--json",
        "--limit",
        "1000",
    ])
    .env("HOME", home)
    .env("CODEX_HOME", home.join(".codex"))
    .env("XDG_CONFIG_HOME", home.join(".config"))
    .env("SKILL_STUDIO_TELEMETRY", "0");
    let out = cmd.output().unwrap();
    let envelope = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(envelope["status"], "ok", "{envelope}");
    envelope["data"].clone()
}

fn claude_session(home: &std::path::Path, id: &str, used: Option<&str>) {
    let mut lines = vec![
        serde_json::json!({"type":"attachment","timestamp":"2026-11-19T00:00:00Z","sessionId":id,"cwd":"/work","attachment":{"type":"skill_listing","isInitial":true,"names":["helper","idle"],"content":"- helper\n- idle: Sits in the listing"}}).to_string(),
        serde_json::json!({"type":"user","timestamp":"2026-11-19T00:00:01Z","message":{"content":"do the thing"}}).to_string(),
    ];
    if let Some(skill) = used {
        lines.push(serde_json::json!({"type":"assistant","timestamp":"2026-11-19T00:00:02Z","sessionId":id,"cwd":"/work","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":format!("t{id}"),"name":"Skill","input":{"skill":skill}}]}}).to_string());
    }
    write(
        home,
        &format!(".claude/projects/-work/{id}.jsonl"),
        &(lines.join("\n") + "\n"),
    );
}

fn rollup<'a>(data: &'a serde_json::Value, harness: &str, name: &str) -> &'a serde_json::Value {
    data["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["harness"] == harness && s["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing for {harness}"))
}

#[test]
fn sessions_flag_a_skill_used_while_name_only_and_one_listed_every_time_but_never_used() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    skill(home, ".claude/skills", "helper", "Helps");
    skill(home, ".claude/skills", "idle", "Sits in the listing");
    // Codex reads .agents/skills, not .claude/skills.
    skill(
        home,
        ".agents/skills",
        "shared-only",
        "Only in the shared folder",
    );
    claude_session(home, "s1", Some("helper"));
    claude_session(home, "s2", None);
    claude_session(home, "s3", None);
    // The newest session is the largest, so its read most likely ends last.
    let now = std::time::SystemTime::now();
    for (hours_ago, id) in ["s3", "s1", "s2"].into_iter().enumerate() {
        let file = home.join(format!(".claude/projects/-work/{id}.jsonl"));
        let mut file = std::fs::File::options().append(true).open(file).unwrap();
        if hours_ago == 0 {
            file.write_all("{\"type\":\"progress\"}\n".repeat(200_000).as_bytes())
                .unwrap();
        }
        file.set_modified(now - std::time::Duration::from_secs(3600 * hours_ago as u64))
            .unwrap();
    }

    let data = sessions(home);
    let newest_first: Vec<_> = data["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].clone())
        .collect();
    assert_eq!(newest_first, ["s3", "s1", "s2"]);
    let claude = data["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["harness"] == "claude-code")
        .unwrap();
    assert_eq!(claude["sessions_read"], 3, "{claude}");
    assert_eq!(claude["sessions_with_use"], 1, "{claude}");

    let helper = rollup(&data, "claude-code", "helper");
    assert_eq!(helper["name_only"], 3, "{helper}");
    assert_eq!(helper["used_name_only"], 1, "{helper}");
    assert!(helper["flags"]
        .as_array()
        .unwrap()
        .contains(&"used_while_name_only".into()));

    let idle = rollup(&data, "claude-code", "idle");
    assert_eq!(idle["described"], 3, "{idle}");
    assert!(idle["flags"]
        .as_array()
        .unwrap()
        .contains(&"listed_never_used".into()));

    let unreachable = rollup(&data, "claude-code", "shared-only");
    assert_eq!(unreachable["flags"], serde_json::json!(["not_reachable"]));
    assert_eq!(unreachable["reach"], "Not in a folder Claude Code reads.");

    let cursor = data["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["harness"] == "cursor")
        .unwrap();
    assert_eq!(cursor["records"], "uses_only", "{cursor}");
}

#[test]
fn pi_saved_section_follows_the_branch_and_explicit_removal() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let file = ".pi/agent/sessions/project/turns.jsonl";
    let header = serde_json::json!({"type":"session","version":3,"id":"s1","cwd":home});
    let message = |id, parent, sections| serde_json::json!({"type":"message","id":id,"parentId":parent,"message":{"role":"system","content":"","sections":sections}});
    let first = message(
        "a",
        None,
        serde_json::json!({"skills":"<skills>\nSkills\n<available_skills>\n  <skill>\n    <name>tags</name>\n    <description>A &amp; B</description>\n    <location>/project/tags/SKILL.md</location>\n  </skill>\n</available_skills>\n</skills>"}),
    );
    let removed = message("b", Some("a"), serde_json::json!({"skills":null}));
    let branch = message("c", Some("a"), serde_json::json!({"cwd":"new folder"}));
    let transcript = format!("{header}\n{first}\n{removed}\n");
    let result = |text: &str| {
        write(home, file, text);
        let data = sessions(home);
        let session = &data["sessions"][0];
        assert_eq!(session["listing_recorded"], true);
        (
            session["entries"].clone(),
            data["agents"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["harness"] == "pi")
                .unwrap()["captured_descriptions"]
                .clone(),
        )
    };
    let baseline = message(
        "baseline",
        None,
        serde_json::json!({"preamble":"You are pi."}),
    );
    assert_eq!(
        result(&format!("{header}\n{baseline}\n")).0,
        serde_json::json!([])
    );
    assert_eq!(result(&transcript).0, serde_json::json!([]));
    let (entries, descriptions) = result(&format!("{transcript}{branch}\n"));
    assert_eq!(entries[0]["locator"], "/project/tags/SKILL.md");
    assert_eq!(descriptions, serde_json::json!(["A & B"]));
}

/// Flow: an agent reads `listing` and `sessions` on a home where one row
/// alone is over the 32 KB answer limit, and follows every cursor.
/// Expectation: each answer fits, and each skill, session entry and
/// description comes back once. A failure means one call floods the
/// agent's context.
#[test]
fn listing_and_sessions_answers_fit_and_their_nested_lists_page() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let names: Vec<_> = (0..100).map(|i| format!("skill-{i:03}")).collect();
    let describe = |name: &str| format!("{name} {}", "words ".repeat(80).trim_end());
    for name in &names {
        for root in [".claude/skills", ".agents/skills"] {
            skill(home, root, name, &describe(name));
        }
    }
    // One description is alone over the limit. Claude Code keeps the
    // descriptions of the skills used most.
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
    let uses = format!(r#"{{"skillUsage":{{"long":{{"usageCount":5,"lastUsedAt":{now}}}}}}}"#);
    write(home, ".claude.json", &uses);
    let long = format!("Long {}", "words ".repeat(7_000).trim_end());
    skill(home, ".claude/skills", "long", &long);
    let content: Vec<_> = names
        .iter()
        .map(|name| format!("- {name}: {}", describe(name)))
        .collect();
    let recorded = serde_json::json!({"type":"attachment","timestamp":"2026-11-19T00:00:00Z","sessionId":"s1","cwd":"/work","attachment":{"type":"skill_listing","isInitial":true,"names":names,"content":content.join("\n")}});
    write(
        home,
        ".claude/projects/-work/s1.jsonl",
        &format!("{recorded}\n"),
    );
    // pi saves each skill's file, so 200 skills are 40 KB in one session.
    let saved: Vec<_> = (0..200)
        .map(|i| {
            format!(
                "  <skill>\n    <name>pi-skill-{i:03}</name>\n    <description>Short.</description>\n    <location>/{}/pi-skill-{i:03}/SKILL.md</location>\n  </skill>\n",
                "long-folder-name/".repeat(7).trim_end_matches('/')
            )
        })
        .collect();
    let header = serde_json::json!({"type":"session","version":3,"id":"pi1","cwd":home});
    let message = serde_json::json!({"type":"message","id":"a","parentId":null,"message":{"role":"system","content":"","sections":{"skills":format!("<skills>\nSkills\n<available_skills>\n{}</available_skills>\n</skills>", saved.concat())}}});
    write(
        home,
        ".pi/agent/sessions/project/turns.jsonl",
        &format!("{header}\n{message}\n"),
    );

    let read = |command: &str, args: &[&str]| {
        let out = test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home)
            .args([command, "--fixture", home.to_str().unwrap(), "--json"])
            .args(args)
            .env("HOME", home)
            .env("CODEX_HOME", home.join(".codex"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .output()
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(answer["status"], "ok", "{command}: {}", answer["errors"]);
        // The output ends with a newline the limit does not count.
        (out.stdout.len() - 1, answer)
    };
    let notes_followed = std::cell::Cell::new(0);
    // Every answer from the first one through every cursor.
    let walk = |command: &str, args: &[&str]| {
        let mut answers = Vec::new();
        let mut cursors = vec![None::<String>];
        while let Some(cursor) = cursors.pop() {
            let mut args = args.to_vec();
            args.extend(cursor.iter().flat_map(|c| ["--cursor", c.as_str()]));
            let (bytes, answer) = read(command, &args);
            assert!(bytes <= 32 * 1024, "{command} {args:?}: {bytes} bytes");
            let page = &answer["page"];
            let also = page["also"].as_array().into_iter().flatten();
            cursors.extend(
                std::iter::once(page)
                    .chain(also)
                    .filter_map(|page| page["next_cursor"].as_str())
                    .map(|next| Some(next.to_owned())),
            );
            answers.push(answer["data"].clone());
            assert!(answers.len() < 100, "{command}: the cursors never end");
            // The note on a cut description names a request that works.
            if let Some(entry) = page["list"].as_str().and_then(|list| {
                let entry = &answer["data"].pointer(list)?[0];
                entry["description_preview"]
                    .to_string()
                    .contains("with fields description_preview alone")
                    .then_some(entry)
            }) {
                args.extend(["--fields", "description_preview"]);
                let (bytes, more) = read(command, &args);
                assert!(bytes <= 32 * 1024, "{command} {args:?}: {bytes} bytes");
                let list = more["page"]["list"].as_str().unwrap();
                let preview = &more["data"].pointer(list).unwrap()[0]["description_preview"];
                let bytes = |preview: &serde_json::Value| preview.to_string().len();
                assert_eq!(entry["name"], "long");
                assert!(
                    bytes(preview) > 4 * bytes(&entry["description_preview"]),
                    "{preview}"
                );
                notes_followed.set(notes_followed.get() + 1);
            }
        }
        answers
    };
    let rows = |answers: &[serde_json::Value], list: &str, harness: &str, nested: &str| {
        answers
            .iter()
            .flat_map(|data| data[list].as_array().unwrap())
            .filter(|row| row["harness"] == harness)
            .flat_map(|row| row[nested].as_array().cloned().unwrap_or_default())
            .map(|row| row.to_string())
            .collect::<Vec<_>>()
    };
    let assert_each_once = |rows: Vec<String>, expected: usize| {
        let unique: std::collections::BTreeSet<_> = rows.iter().collect();
        assert_eq!((rows.len(), unique.len()), (expected, expected));
    };

    let listing = walk("listing", &[]);
    assert_each_once(rows(&listing, "listings", "claude-code", "entries"), 101);
    assert_eq!(notes_followed.get(), 1);
    assert_each_once(rows(&listing, "listings", "pi", "entries"), 100);
    let sessions = walk("sessions", &[]);
    let summaries = sessions
        .iter()
        .flat_map(|data| data["skills"].as_array().unwrap())
        .map(|row| format!("{} {}", row["harness"], row["name"]))
        .collect::<Vec<_>>();
    let pi = |row: &String| row.contains("pi-skill-");
    assert_each_once(summaries.into_iter().filter(pi).collect(), 200);
    assert_each_once(rows(&sessions, "sessions", "pi", "entries"), 200);
    let descriptions = rows(&sessions, "agents", "claude-code", "captured_descriptions");
    assert_each_once(descriptions, 100);
    // A script that asks for every row gets every row in one answer.
    let (_, answer) = read("sessions", &["--limit", "10000"]);
    let page = &answer["page"];
    assert_eq!(page["returned"], page["total"], "{page}");
    assert!(page["total"].as_u64().unwrap() >= 200, "{page}");

    // pi's rendered prompt is one text over the limit. Asked for alone, it
    // comes in parts, and the parts give the whole text.
    let longest = |answers: &[serde_json::Value]| answers.iter().map(prompt_bytes).max().unwrap();
    assert!(longest(&listing) < 1_000);
    let cut = walk("listing", &["--fields", "harness,base_prompt_skills"]);
    assert!(longest(&cut) < 1_000);
    let parts = walk("listing", &["--fields", "base_prompt_skills"]);
    let whole: String = parts
        .iter()
        .flat_map(|data| data["listings"].as_array().unwrap())
        .filter_map(|row| row["base_prompt_skills"].as_str())
        .collect();
    assert!(whole.len() > 32 * 1024, "{} bytes", whole.len());
    assert!(
        whole.ends_with("</available_skills>\n</skills>"),
        "{}",
        &whole[whole.len() - 200..]
    );
    assert_eq!(whole.matches("<skill>").count(), 100);
}

/// Bytes of the longest rendered prompt in an answer's `data`.
fn prompt_bytes(data: &serde_json::Value) -> usize {
    data["listings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| Some(row["base_prompt_skills"].as_str()?.len()))
        .max()
        .unwrap_or(0)
}
