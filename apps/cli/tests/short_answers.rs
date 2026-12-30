#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Short answers: one call gives an agent the answer, not the raw data to
//! filter. The CLI and the MCP server must return the same answer.

use crate::headless;
use headless::run_printed;

use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;

fn write_skill(dir: &Path, name: &str, body: &str) {
    let skill = dir.join(name);
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: A pack skill.\n---\n{body}\n"),
    )
    .unwrap();
}

/// Flow: `invocation --mismatches` and the MCP `invocation_mismatches` tool
/// on a home where Claude Code reads a skill as manual and Codex as auto,
/// and a second skill is auto everywhere.
/// Expectation: both list only the first skill, with the agents on each side.
/// Failure means an agent must read every copy's mode to find one mismatch.
#[test]
fn invocation_mismatches_list_only_the_skills_that_disagree() {
    let home = tempfile::tempdir().unwrap();
    for root in [".claude/skills", ".codex/skills"] {
        write_skill(&home.path().join(root), "same", "Body.");
        write_skill(&home.path().join(root), "split", "Body.");
    }
    std::fs::write(
        home.path().join(".claude/skills/split/SKILL.md"),
        "---\nname: split\ndescription: A pack skill.\ndisable-model-invocation: true\n---\nBody.\n",
    )
    .unwrap();

    let cli = headless::cli(home.path(), &["invocation", "--mismatches"]);
    let mcp = headless::mcp(home.path(), "invocation_mismatches", &json!({}));

    assert_eq!(
        cli["data"], mcp["result"]["structuredContent"]["data"],
        "cli: {cli}\nmcp: {mcp}"
    );
    assert_eq!(
        cli["data"],
        json!({"skills": [{
            "skill": "split",
            "manual": ["claude-code", "cursor", "grok-build", "opencode"],
            "auto": ["codex", "cursor"],
        }]}),
    );
}

fn claude_skill_line(skill: &str, at: &str) -> String {
    format!(
        r#"{{"type":"assistant","sessionId":"{at}","timestamp":"{at}","cwd":"/work","message":{{"content":[{{"type":"tool_use","name":"Skill","input":{{"skill":"{skill}"}}}}]}}}}"#
    )
}

/// A UTC day `days` before today, as `YYYY-MM-DD`.
fn day_ago(days: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::days(days))
        .format("%Y-%m-%d")
        .to_string()
}

/// Noon UTC on the day `days` before today, as RFC 3339.
fn noon_ago(days: i64) -> String {
    format!("{}T12:00:00Z", day_ago(days))
}

/// Flow: `usage --since --until --top` and the MCP `skill_usage` tool with
/// the same `since`, `until` and `top`, on a home with uses 25 to 15 days
/// ago and 5 to 3 days ago.
/// Expectation: both count only the older uses, keep the one most used
/// skill, and echo the window.
/// Failure means "my top skill two weeks ago" needs a date filter by hand,
/// or the two surfaces disagree on the window.
#[test]
fn usage_window_and_top_match_on_the_cli_and_mcp() {
    let home = tempfile::tempdir().unwrap();
    for name in ["often", "once", "later"] {
        write_skill(&home.path().join(".claude/skills"), name, "Body.");
    }
    let transcripts = home.path().join(".claude/projects/-work");
    std::fs::create_dir_all(&transcripts).unwrap();
    let lines = [
        claude_skill_line("often", &noon_ago(25)),
        claude_skill_line("often", &noon_ago(15)),
        claude_skill_line("once", &noon_ago(20)),
        claude_skill_line("later", &noon_ago(5)),
        claude_skill_line("later", &noon_ago(4)),
        claude_skill_line("later", &noon_ago(3)),
    ];
    let (since, until) = (day_ago(28), day_ago(10));
    std::fs::write(
        transcripts.join("session.jsonl"),
        format!("{}\n", lines.join("\n")),
    )
    .unwrap();

    let cli = headless::cli(
        home.path(),
        &["usage", "--since", &since, "--until", &until, "--top", "1"],
    );
    let mcp = headless::mcp(
        home.path(),
        "skill_usage",
        &json!({"since": since, "until": until, "top": 1}),
    );

    assert_eq!(
        cli["data"], mcp["result"]["structuredContent"]["data"],
        "cli: {cli}\nmcp: {mcp}"
    );
    let data = &cli["data"];
    assert_eq!(data["since"], format!("{since}T00:00:00+00:00"), "{cli}");
    assert_eq!(data["until"], format!("{until}T00:00:00+00:00"), "{cli}");
    let rows = data["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{cli}");
    assert_eq!(rows[0]["skill"], "often");
    assert_eq!(rows[0]["recent_uses"], 2);
}

/// Flow: `usage` and the MCP `skill_usage` tool with `since` after `until`,
/// with `since` in the future, with `since` 60 days ago, and with 31 days.
/// Expectation: both refuse with `invalid_request` and no rows.
/// Failure means an empty window reports every skill as unused, or a window
/// older than the 30-day history reports uses that are not counted.
#[test]
fn an_empty_or_too_old_usage_window_is_refused_on_the_cli_and_mcp() {
    let home = tempfile::tempdir().unwrap();
    write_skill(&home.path().join(".claude/skills"), "often", "Body.");
    let (recent, older, old) = (day_ago(5), day_ago(10), day_ago(60));

    let cases = [
        (
            vec!["usage", "--since", &recent, "--until", &older],
            json!({"since": recent, "until": older}),
        ),
        (
            vec!["usage", "--since", "2999-01-01"],
            json!({"since": "2999-01-01"}),
        ),
        (vec!["usage", "--since", &old], json!({"since": old})),
        (vec!["usage", "--days", "31"], json!({"days": 31})),
    ];
    for (args, params) in cases {
        let cli = headless::cli(home.path(), &args);
        let mcp = headless::mcp(home.path(), "skill_usage", &params);
        let mcp = &mcp["result"]["structuredContent"];

        for (surface, envelope) in [("cli", &cli), ("mcp", mcp)] {
            assert_eq!(
                envelope["errors"][0]["code"], "invalid_request",
                "{surface} {params}: {envelope}"
            );
            assert!(envelope["data"].is_null(), "{surface}: {envelope}");
        }
    }
}

/// Flow: `library` with `--limit`, `--cursor`, `--fields`, `--count-by` and
/// `--mode` on the CLI, and the same arguments to the MCP `library` tool, on
/// a library of three skills where only `beta` is manual in Claude Code.
/// Expectation: both surfaces return the same rows and the same `page`.
/// Failure means an agent must fetch every row to count, page or project.
#[test]
fn library_views_page_project_and_count_the_same_on_the_cli_and_mcp() {
    let home = tempfile::tempdir().unwrap();
    for name in ["alpha", "beta", "gamma"] {
        write_skill(&home.path().join(".agents/skills"), name, "Body.");
    }
    std::fs::create_dir_all(home.path().join(".claude/skills/beta")).unwrap();
    std::fs::write(
        home.path().join(".claude/skills/beta/SKILL.md"),
        "---\nname: beta\ndescription: A pack skill.\ndisable-model-invocation: true\n---\nBody.\n",
    )
    .unwrap();

    for (args, params, rows, page) in [
        (
            vec!["--limit", "1"],
            json!({"limit": 1}),
            json!(["alpha"]),
            json!({"list": "/rows", "total": 3, "returned": 1}),
        ),
        (
            vec!["--fields", "name", "--count-by", "source"],
            json!({"fields": ["name"], "count_by": "source"}),
            json!(["alpha", "beta", "gamma"]),
            json!({"list": "/rows", "total": 3, "returned": 3, "counts": {"null": 3}}),
        ),
        (
            vec!["--mode", "claude-code=manual", "--mode", "codex=auto"],
            json!({"modes": {"claude-code": "manual", "codex": "auto"}}),
            json!(["beta"]),
            serde_json::Value::Null,
        ),
    ] {
        let cli = headless::cli(home.path(), &[&["library"], &args[..]].concat());
        let mcp = headless::mcp(home.path(), "library", &params);
        let mcp = &mcp["result"]["structuredContent"];
        for (surface, envelope) in [("cli", &cli), ("mcp", mcp)] {
            let names: Vec<_> = envelope["data"]["rows"]
                .as_array()
                .unwrap_or_else(|| panic!("{surface} {args:?}: {envelope}"))
                .iter()
                .map(|row| row["name"].clone())
                .collect();
            assert_eq!(json!(names), rows, "{surface} {args:?}: {envelope}");
            let mut actual_page = envelope["page"].clone();
            if args[0] == "--limit" {
                assert!(actual_page
                    .as_object_mut()
                    .unwrap()
                    .remove("next_cursor")
                    .and_then(|cursor| cursor.as_str().map(str::to_owned))
                    .is_some());
            }
            assert_eq!(actual_page, page, "{surface} {args:?}: {envelope}");
        }
        assert_eq!(cli["data"], mcp["data"], "{args:?}");
        if args[0] == "--fields" {
            assert_eq!(cli["data"]["rows"][0], json!({"name": "alpha"}));
        }
    }
}

/// A continuation must return every skill once, or tell the caller to restart.
#[test]
fn library_cursor_rejects_changed_filters_and_rows_on_the_cli_and_mcp() {
    for surface in ["cli", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        let skills = home.path().join(".agents/skills");
        for name in ["bravo", "charlie", "delta"] {
            write_skill(&skills, name, "Body.");
        }
        let call = |cursor: Option<&str>, manual: bool| {
            if surface == "cli" {
                let mut args = vec!["library", "--limit", "1"];
                if let Some(cursor) = cursor {
                    args.extend(["--cursor", cursor]);
                }
                if manual {
                    args.extend(["--source", "manual"]);
                }
                headless::cli(home.path(), &args)
            } else {
                let mut args = json!({"limit": 1});
                if let Some(cursor) = cursor {
                    args["cursor"] = json!(cursor);
                }
                if manual {
                    args["source"] = json!("manual");
                }
                headless::mcp_envelope(&headless::mcp(home.path(), "library", &args))
            }
        };

        let first = call(None, false);
        let first_cursor = first["page"]["next_cursor"].as_str().unwrap();
        let second = call(Some(first_cursor), false);
        let third = call(second["page"]["next_cursor"].as_str(), false);
        assert_eq!(
            [&first, &second, &third].map(|page| page["data"]["rows"][0]["name"].as_str()),
            [Some("bravo"), Some("charlie"), Some("delta")],
            "{surface}"
        );
        assert!(third["page"]["next_cursor"].is_null(), "{surface}");

        let assert_restart = |envelope: serde_json::Value, case: &str| {
            assert_eq!(
                envelope["errors"][0]["code"], "invalid_request",
                "{surface} {case}: expected invalid_request, got {envelope}"
            );
            assert!(
                envelope["errors"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("without a cursor"),
                "{surface} {case}"
            );
        };

        // All three rows are manual, so the filter changes the request alone.
        let filtered = call(None, true);
        assert_eq!(first["data"], filtered["data"], "{surface}");
        assert_eq!(filtered["page"]["total"], 3, "{surface}");
        assert_restart(call(Some(first_cursor), true), "changed filter");
        let project = home.path().join("empty-project");
        std::fs::create_dir(&project).unwrap();
        let new_scope = if surface == "cli" {
            headless::cli(
                home.path(),
                &[
                    "library",
                    "--limit",
                    "1",
                    "--cursor",
                    first_cursor,
                    "--project",
                    project.to_str().unwrap(),
                ],
            )
        } else {
            headless::mcp_envelope(&headless::mcp(
                home.path(),
                "library",
                &json!({"limit": 1, "cursor": first_cursor, "project_path": project}),
            ))
        };
        // Scope id ignores projects; the cursor seed still sees the change.
        assert_restart(new_scope, "changed scope");

        let changed_offset = first_cursor.replacen("@1@", "@2@", 1);
        assert_ne!(changed_offset, first_cursor);
        assert_restart(call(Some(&changed_offset), false), "edited offset");

        write_skill(&skills, "alpha", "Body.");
        std::fs::remove_dir_all(skills.join("delta")).unwrap();
        assert_eq!(call(None, false)["page"]["total"], 3, "{surface}");
        assert_restart(call(Some(first_cursor), false), "changed rows");
        assert_restart(call(Some("1"), false), "legacy cursor");
    }
}

#[test]
fn scan_cursor_survives_changed_deployment_details() {
    assert_skill_cursor_survives_row_updates("scan", "scan", "skills", "name", "description");
}

#[test]
fn usage_cursor_survives_changed_counts_and_dates() {
    assert_skill_cursor_survives_row_updates(
        "usage",
        "skill_usage",
        "rows",
        "skill",
        "recent_uses",
    );
}

#[test]
fn library_cursor_survives_changed_use_counts() {
    assert_skill_cursor_survives_row_updates("library", "library", "rows", "name", "uses");
}

fn assert_skill_cursor_survives_row_updates(
    command: &str,
    tool: &str,
    list: &str,
    name_key: &str,
    changed_key: &str,
) {
    for surface in ["cli", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        let skills = home.path().join(".agents/skills");
        for name in ["bravo", "charlie", "delta"] {
            write_skill(&skills, name, "Body.");
        }
        let transcript = home.path().join(".claude/projects/-work/session.jsonl");
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let mut uses = [
            ("bravo", 2),
            ("bravo", 3),
            ("bravo", 4),
            ("bravo", 5),
            ("charlie", 6),
            ("charlie", 7),
            ("delta", 8),
        ]
        .map(|(skill, day)| claude_skill_line(skill, &noon_ago(day)))
        .join("\n");
        uses.push('\n');
        std::fs::write(&transcript, &uses).unwrap();

        let call = |limit: &str, cursor: Option<&str>| {
            if surface == "cli" {
                let mut args = vec![command, "--limit", limit];
                if let Some(cursor) = cursor {
                    args.extend(["--cursor", cursor]);
                }
                headless::cli(home.path(), &args)
            } else {
                let mut args = json!({"limit": limit.parse::<usize>().unwrap()});
                if let Some(cursor) = cursor {
                    args["cursor"] = json!(cursor);
                }
                headless::mcp_envelope(&headless::mcp(home.path(), tool, &args))
            }
        };
        let first = call("1", None);
        let cursor = first["page"]["next_cursor"].as_str().unwrap();
        let assert_pages = |next: &serde_json::Value| {
            assert_eq!(
                next["status"], "ok",
                "{surface} {command}: {}",
                next["errors"]
            );
            let names: Vec<_> = [&first, next]
                .iter()
                .flat_map(|page| {
                    page["data"][list]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|row| row[name_key].as_str().unwrap())
                })
                .collect();
            assert_eq!(names, ["bravo", "charlie", "delta"], "{surface} {command}");
            assert!(next["page"]["next_cursor"].is_null(), "{surface} {command}");
        };
        let before = call("2", Some(cursor));
        assert_pages(&before);

        std::fs::write(
            skills.join("charlie/SKILL.md"),
            "---\nname: charlie\ndescription: Edited skill.\nmetadata:\n  a: one\n  z: two\n---\nBody.",
        ).unwrap();
        uses.push_str(&claude_skill_line("charlie", &noon_ago(1)));
        uses.push('\n');
        std::fs::write(&transcript, uses).unwrap();

        let after = call("2", Some(cursor));
        assert_pages(&after);
        assert_ne!(
            before["data"][list][0][changed_key], after["data"][list][0][changed_key],
            "{surface} {command}: fixture must change {changed_key}"
        );
        if command == "usage" {
            assert_ne!(
                before["data"][list][0]["last_used"],
                after["data"][list][0]["last_used"]
            );
        }

        write_skill(&skills, "alpha", "Body.");
        let inserted = call("2", Some(cursor));
        assert_eq!(
            inserted["errors"][0]["code"], "invalid_request",
            "{surface} {command}: {inserted}"
        );
    }
}

/// Flow: `library --fields nope` on the CLI and the MCP `library` tool.
/// Expectation: an `invalid_request` error that names the row fields, with
/// exit status 2 on the CLI and `isError` on MCP.
/// Failure means a typo returns every field or an empty list as an answer.
#[test]
fn an_unknown_view_field_is_refused_on_the_cli_and_mcp() {
    let home = tempfile::tempdir().unwrap();
    write_skill(&home.path().join(".agents/skills"), "alpha", "Body.");

    let output = crate::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home.path())
        .args(["library", "--fields", "nope", "--json", "--home"])
        .arg(home.path())
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    let cli: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mcp = headless::mcp(home.path(), "library", &json!({"fields": ["nope"]}));

    assert_eq!(output.status.code(), Some(2), "{cli}");
    assert_eq!(mcp["result"]["isError"], true, "{mcp}");
    let mcp = &mcp["result"]["structuredContent"];
    assert_eq!(cli["errors"], mcp["errors"]);
    assert_eq!(cli["errors"][0]["code"], "invalid_request");
    let message = cli["errors"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("`nope`") && message.contains("name"),
        "{message}"
    );
    assert!(cli["data"].is_null());
}

/// Flow: every read call with no view arguments, on the CLI and MCP, over a
/// home with 500 skills.
/// Expectation: each envelope fits the 32 KB answer budget, MCP labels included, and its `page` says how many
/// rows exist and how many it returned.
/// Failure means one call can fill an agent's context (2.9 MB before).
#[test]
fn default_read_answers_stay_bounded_at_500_skills() {
    let home = tempfile::tempdir().unwrap();
    let description =
        "Reviews a change for one narrow concern and reports each finding. ".repeat(4);
    for i in 0..500 {
        let skill = home.path().join(format!(".agents/skills/skill-{i:03}"));
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            format!("---\nname: skill-{i:03}\ndescription: {description}\n---\nBody.\n"),
        )
        .unwrap();
    }

    for (command, tool, list) in [
        ("scan", "scan", "/skills"),
        ("diagnose", "diagnose", "/inventory/skills"),
        ("library", "library", "/rows"),
        ("invocation", "invocation", "/skills"),
    ] {
        let cli = headless::cli(home.path(), &[command]);
        let mcp = headless::mcp(home.path(), tool, &json!({}));
        let bytes = mcp["result"].to_string().len();
        assert!(bytes < 80 * 1024, "mcp {command}: {bytes} bytes");
        let mcp = &mcp["result"]["structuredContent"];
        for (surface, envelope) in [("cli", &cli), ("mcp", mcp)] {
            let bytes = envelope.to_string().len();
            assert!(
                bytes <= skill_studio_core::view::ANSWER_BYTES,
                "{surface} {command}: {bytes} bytes"
            );
            let page = &envelope["page"];
            let cut = std::iter::once(page)
                .chain(page["also"].as_array().into_iter().flatten())
                .find(|page| page["list"] == list)
                .unwrap_or_else(|| panic!("{surface} {command}: {page}"));
            assert!(
                cut["returned"].as_u64() < cut["total"].as_u64(),
                "{surface} {command}: {cut}"
            );
            assert!(
                cut["total"].as_u64() >= Some(500),
                "{surface} {command}: {cut}"
            );
        }
    }
}

/// Flow: the MCP `invocation` and `invocation_mismatches` tools with
/// `limit: 0`, on a home where one skill is manual in Claude Code only.
/// Expectation: each tool takes the view and answers with a `page`.
/// Failure means a cut invocation answer hands out a cursor that its tool
/// cannot take back.
#[test]
fn invocation_tools_take_the_view_that_pages_their_answer() {
    let home = tempfile::tempdir().unwrap();
    write_skill(&home.path().join(".agents/skills"), "alpha", "Body.");
    std::fs::create_dir_all(home.path().join(".claude/skills/alpha")).unwrap();
    std::fs::write(
        home.path().join(".claude/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: A skill.\ndisable-model-invocation: true\n---\nBody.\n",
    )
    .unwrap();

    for tool in ["invocation", "invocation_mismatches"] {
        let mcp = headless::mcp(home.path(), tool, &json!({"limit": 0}));
        let envelope = &mcp["result"]["structuredContent"];
        assert_eq!(envelope["page"]["list"], "/skills", "{tool}: {envelope}");
        assert_eq!(envelope["page"]["returned"], 0, "{tool}: {envelope}");
    }
}

/// Flow: `doctor`, `conflicts` and `extras` with no view arguments, then
/// with the cursor they hand out, on the CLI and MCP, over a home with 300
/// skills whose Claude Code and Codex copies differ, 300 MCP servers, and
/// 20 projects.
/// Expectation: each envelope fits the 32 KB answer budget, its `page` cuts
/// the big list, and the cursor returns the next rows on both surfaces.
/// Failure means one call can fill an agent's context (295 KB `doctor`,
/// 343 KB `conflicts` and 140 KB `extras` on a real home).
#[test]
fn doctor_conflicts_and_extras_answers_stay_bounded() {
    let home = tempfile::tempdir().unwrap();
    for i in 0..300 {
        for (root, body) in [
            (".claude/skills", "Claude body."),
            (".codex/skills", "Codex body."),
        ] {
            write_skill(&home.path().join(root), &format!("skill-{i:03}"), body);
        }
    }
    let servers: serde_json::Map<_, _> = (0..300)
        .map(|i| (format!("server-{i:03}"), json!({"command": "server"})))
        .collect();
    std::fs::write(
        home.path().join(".claude.json"),
        json!({"mcpServers": servers}).to_string(),
    )
    .unwrap();
    let projects: Vec<String> = (0..20)
        .map(|i| {
            let project = home.path().join(format!("work/project-{i:02}"));
            write_skill(
                &project.join(".claude/skills"),
                &format!("local-{i:02}"),
                "Body.",
            );
            project.to_str().unwrap().to_owned()
        })
        .collect();
    let project_env = [("SKILL_STUDIO_PROJECT".to_owned(), projects.join(":"))];

    for (command, tool, list) in [
        ("doctor", "doctor", "/listing_cost"),
        ("conflicts", "diagnose_conflict", "/conflicts"),
        ("extras", "extras", "/entries"),
    ] {
        let call = |surface: &str, cursor: Option<&str>| {
            if surface == "mcp" {
                let arguments =
                    cursor.map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
                let mcp = headless::mcp_with_env(home.path(), tool, &arguments, &project_env);
                return mcp["result"]["structuredContent"].clone();
            }
            let mut args = vec![command];
            for project in &projects {
                args.extend(["--project", project.as_str()]);
            }
            args.extend(
                cursor
                    .map(|cursor| ["--cursor", cursor])
                    .into_iter()
                    .flatten(),
            );
            headless::cli(home.path(), &args)
        };
        // MCP `extras` answers in schema 2: rows at the top, one `page`
        // with `next`.
        let schema_2 = |surface: &str| surface == "mcp" && command == "extras";
        let rows_at = |surface: &str| {
            if schema_2(surface) {
                "/extras".to_owned()
            } else {
                format!("/data{list}")
            }
        };
        let cut = |surface: &str, envelope: &serde_json::Value| {
            let page = &envelope["page"];
            if schema_2(surface) {
                let mut page = page.clone();
                page["next_cursor"] = page["next"].clone();
                return page;
            }
            std::iter::once(page)
                .chain(page["also"].as_array().into_iter().flatten())
                .find(|page| page["list"] == list)
                .unwrap_or_else(|| panic!("{command}: {page}"))
                .clone()
        };

        let mut totals = Vec::new();
        for surface in ["cli", "mcp"] {
            let first = call(surface, None);
            let bytes = first.to_string().len();
            assert!(
                bytes <= skill_studio_core::view::ANSWER_BYTES,
                "{surface} {command}: {bytes} bytes"
            );
            let first_rows = first.pointer(&rows_at(surface)).unwrap().clone();
            let first = cut(surface, &first);
            assert!(
                first["returned"].as_u64() < first["total"].as_u64(),
                "{surface} {command}: {first}"
            );
            let next = call(surface, first["next_cursor"].as_str());
            let next_rows = next.pointer(&rows_at(surface)).unwrap();
            assert!(
                next_rows
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| !first_rows.as_array().unwrap().contains(row)),
                "{surface} {command}: the cursor repeated rows of the first page"
            );
            if command == "doctor" {
                assert_eq!(next["data"]["violations"], json!([]), "{surface}: {next}");
            }
            let next = cut(surface, &next);
            assert_eq!(next["total"], first["total"], "{surface} {command}: {next}");
            assert!(
                next["returned"].as_u64() > Some(0),
                "{surface} {command}: {next}"
            );
            totals.push(first["total"].clone());
        }
        assert_eq!(totals[0], totals[1], "{command}");
    }
}

/// What a person sees: `args` without `--json`, on `home`.
fn text(home: &Path, args: &[&str]) -> String {
    let output = crate::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home)
        .args(args)
        .args(["--home", home.to_str().unwrap()])
        .env("HOME", home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

/// Flow: `diagnose` on a home where 12 skills have no description and the
/// script of a 13th hides its code, then the command it prints for the rest,
/// then the one it prints for one skill.
/// Expectation: the verdict is on the first line, the list stops at ten, the
/// printed command shows all 12, and the last one names the script.
/// Failure means the finding is lost under 2,807 lines again, or the printed
/// command does not give the rest.
#[test]
fn diagnose_text_leads_with_the_verdict_and_its_command_prints_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let names: Vec<String> = (10..22).map(|n| format!("skill-{n}")).collect();
    for name in &names {
        let skill = home.join(".claude/skills").join(name);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), format!("---\nname: {name}\n---\n")).unwrap();
    }
    write_skill(&home.join(".claude/skills"), "unsafe", "Run run.js.");
    let script = "eval(require('zlib').inflateSync(Buffer.from(data)).toString());\n";
    std::fs::write(home.join(".claude/skills/unsafe/run.js"), script).unwrap();
    let shown = |text: &str| names.iter().filter(|name| text.contains(*name)).count();

    let first = text(&home, &["diagnose"]);
    assert!(
        first.lines().next().unwrap().contains("12 skills"),
        "{first}"
    );
    assert_eq!(shown(&first), 10, "{first}");

    let rest = first.lines().find(|line| line.contains("--limit")).unwrap();
    let all = run_printed(&home, rest);
    assert_eq!(shown(&all), 12, "{all}");

    let next = first.lines().find(|line| line.contains("--skill")).unwrap();
    let one = run_printed(&home, next);
    assert!(one.contains("~/.claude/skills/unsafe/run.js"), "{one}");
}

/// Flow: `skill-studio` with no command, on a home with a broken skill, one
/// used in a project and one used elsewhere, then the commands it prints.
/// Expectation: it names the broken skill, and its counts are the ones that
/// `diagnose` and `usage` give.
/// Failure means the first thing a person types answers with an error, or
/// with numbers that the next command contradicts.
#[test]
fn skill_studio_alone_counts_like_the_commands_it_points_to() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let skills = home.join(".claude/skills");
    write_skill(&skills, "used", "Body.");
    write_skill(&skills, "here", "Body.");
    std::fs::create_dir_all(skills.join("mute")).unwrap();
    std::fs::write(skills.join("mute/SKILL.md"), "---\nname: mute\n---\n").unwrap();
    let history = home.join(".claude/projects/app");
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(
        history.join("session.jsonl"),
        format!("{}\n", claude_skill_line("used", &noon_ago(1))),
    )
    .unwrap();
    let project = home.join("app");
    std::fs::create_dir_all(&project).unwrap();
    let line = claude_skill_line("here", &noon_ago(2));
    let line = line.replace("/work", project.to_str().unwrap());
    std::fs::write(history.join("here.jsonl"), format!("{line}\n")).unwrap();

    let first = text(&home, &[]);
    assert!(first.contains("Broken: mute\n"), "{first}");
    // `used` ran in another folder, so `--project` must not count that use.
    for (scope, used) in [
        (vec![], 2),
        (vec!["--project", project.to_str().unwrap()], 1),
    ] {
        let status = headless::cli(&home, &[&["status"], &scope[..]].concat());
        let usage = headless::cli(&home, &[&["usage"], &scope[..]].concat());
        assert_eq!(status["data"]["used"], used, "{status}");
        assert_eq!(
            status["data"]["unused"],
            usage["data"]["unused"].as_array().unwrap().len(),
            "{status}\n{usage}"
        );
    }
    let here = text(&home, &["--project", project.to_str().unwrap()]);
    let next = here.lines().find(|line| line.contains(" usage")).unwrap();
    let usage = run_printed(&home, next);
    assert!(usage.contains("1 of 3 skills used"), "{here}\n{usage}");
    let next = first
        .lines()
        .find(|line| line.contains(" diagnose"))
        .unwrap();
    let diagnosis = run_printed(&home, next);
    assert!(diagnosis.starts_with("1 skill broken"), "{diagnosis}");

    // More broken skills than one list shows, and a session log with a
    // record that was cut off.
    for n in 1..=11 {
        let name = format!("mute-{n}");
        std::fs::create_dir_all(skills.join(&name)).unwrap();
        let header = format!("---\nname: {name}\n---\n");
        std::fs::write(skills.join(&name).join("SKILL.md"), header).unwrap();
    }
    std::fs::write(history.join("cut.jsonl"), "{\"type\": \"assist\n").unwrap();
    let many = text(&home, &[]);
    let printed = |args: &str| {
        let next = many.lines().find(|line| line.contains(args)).unwrap();
        run_printed(&home, next)
    };
    let diagnosis = printed(" diagnose");
    for n in 1..=11 {
        assert!(diagnosis.contains(&format!("mute-{n} ")), "{diagnosis}");
    }
    let unread = printed("Which history could not be read");
    assert!(unread.contains("cut.jsonl"), "{many}\n{unread}");
}

/// Flow: `show` on a skill that only one repo has, which that repo's own pi
/// settings turn off.
/// Expectation: it names pi and the file, as `scan` does, also a file it cannot
/// read.
/// Failure means a person reads "off for an agent" and has to search for which
/// agent and where.
#[test]
fn show_names_the_agent_and_the_file_that_turn_a_repos_copy_off() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let repo = home.join("work");
    write_skill(&repo.join(".agents/skills"), "helper", "Body.");
    std::fs::create_dir_all(repo.join(".pi")).unwrap();
    std::fs::write(repo.join(".pi/settings.json"), r#"{"skills":["!helper"]}"#).unwrap();
    let said = text(
        &home,
        &["show", "helper", "--project", repo.to_str().unwrap()],
    );
    let expected = "work/.pi/settings.json turns it off for pi.";
    assert!(said.contains(expected), "{said}");

    // The file is cut off: `show` names it too.
    std::fs::write(repo.join(".pi/settings.json"), r#"{"skills":["!hel"#).unwrap();
    let args = ["show", "helper", "--project", repo.to_str().unwrap()];
    let answer = headless::cli(&home, &args);
    let notes = answer["data"]["notes"].to_string();
    assert!(notes.contains("work/.pi/settings.json"), "{answer}");
}

/// Flow: `show` on a skill for every project. One repo has a copy of its own
/// and turns the skill off for Claude Code, and the settings of another repo
/// are cut off.
/// Expectation: it names the first repo and its file once, and says of the
/// second that it does not know.
/// Failure means a person looks for a skill in a repo where the agent does
/// not load it, and `show` does not say why.
#[test]
fn show_names_each_repo_where_a_skill_for_every_project_is_off_or_not_known() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let off = r#"{"skillOverrides":{"helper":"off"}}"#;
    write_skill(&home.join(".claude/skills"), "helper", "Body.");
    write_skill(&home.join("off/.claude/skills"), "helper", "Body.");
    for (repo, settings) in [("off", off), ("cut", &off[..20])] {
        std::fs::create_dir_all(home.join(repo).join(".claude")).unwrap();
        std::fs::write(home.join(repo).join(".claude/settings.json"), settings).unwrap();
    }
    let repos = ["off", "cut"].map(|repo| home.join(repo).display().to_string());
    let [off, cut] = &repos;
    let said = text(
        &home,
        &["show", "helper", "--project", off, "--project", cut],
    );

    let file = "/off/.claude/settings.json";
    let mut lines = said.lines().filter(|line| line.contains(file));
    let line = lines.next().unwrap_or_default();
    assert!(
        line.contains("Claude Code does not load helper in"),
        "{said}"
    );
    assert_eq!(lines.next(), None, "{said}");
    let mut lines = said.lines().filter(|line| line.contains("/cut/"));
    let line = lines.next().unwrap_or_default();
    assert!(
        line.contains("does not know whether Claude Code loads helper"),
        "{said}"
    );
}

/// Flow: `show` on a skill that was used, that another skill names and that
/// the user parked with a third one, then the undo command it prints, then
/// `show` again. Then an edit after a change.
/// Expectation: the first answer says parked, the second how often it was
/// used, and both name the other skill. After the edit no undo command.
/// Failure means a person asks four commands about one skill, or cannot
/// undo what `show` says changed.
#[test]
fn show_says_how_a_skill_is_used_and_undoes_its_last_change() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let skills = home.join(".claude/skills");
    write_skill(&skills, "helper", "Body.");
    write_skill(&skills, "guide", "Read ../helper/SKILL.md first.");
    let history = home.join(".claude/projects/-work");
    std::fs::create_dir_all(&history).unwrap();
    let uses = [claude_skill_line("helper", &noon_ago(1)), String::new()];
    std::fs::write(history.join("session.jsonl"), uses.join("\n")).unwrap();

    write_skill(&skills, "third", "Body.");
    let data = || headless::cli(&home, &["show", "helper"])["data"].clone();
    text(&home, &["park", "helper", "third"]);
    let parked = data();
    assert_eq!(parked["status"][0], "parked", "{parked}");
    let answer = text(&home, &["show", "helper"]);
    let undo = answer.lines().find(|line| line.contains(" undo ")).unwrap();
    run_printed(&home, undo);
    let used = data();
    assert_ne!(used["status"][0], "parked", "{used}");
    for answer in [&parked, &used] {
        assert_eq!(answer["uses"], 1, "{answer}");
        assert_eq!(answer["mentioned_by"][0], "guide", "{answer}");
    }

    text(&home, &["invocation", "helper", "--manual"]);
    let file = skills.join("helper/SKILL.md");
    let edited = std::fs::read_to_string(&file).unwrap() + "More.\n";
    std::fs::write(&file, edited).unwrap();
    let back = text(&home, &["show", "helper"]);
    let newest = &data()["changes"][0];
    let id = newest["undo"].as_str().unwrap();
    assert!(!back.contains(id), "{back}");
    let next = back.lines().find(|line| line.contains(" park ")).unwrap();
    run_printed(&home, next);
    let shown = data();
    assert_eq!(shown["status"][0], "parked", "{shown}");

    // `park` refuses the name of a skill with two folders.
    write_skill(&home.join(".codex/skills"), "guide", "Body.");
    let two = text(&home, &["show", "guide"]);
    assert!(!two.contains(" park guide"), "{two}");
    let next = two.lines().find(|line| line.contains(" scan ")).unwrap();
    assert_eq!(run_printed(&home, next).matches("--id ").count(), 2);

    // A skills folder that is a link holds no files of its own.
    std::fs::create_dir_all(home.join(".cursor")).unwrap();
    std::os::unix::fs::symlink("../.codex/skills", home.join(".cursor/skills")).unwrap();
    let shown = headless::cli(&home, &["show", "guide"]);
    let copies = shown["data"]["copies"].as_array().unwrap();
    let links = copies.iter().filter(|copy| copy["kind"] == "link");
    assert_eq!(links.count(), 1, "{shown}");
}

/// Flow: a person swaps two letters of a skill's name in each command that
/// takes one.
/// Expectation: every answer gives the right name, and the commands that
/// check or change a skill fail.
/// Failure means `fix` or `conflicts` says all is well with a skill that
/// does not exist.
#[test]
fn a_mistyped_skill_gets_the_right_name_and_never_all_is_well() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    write_skill(&home.join(".claude/skills"), "helper", "Body.");
    write_skill(&home.join(".claude/skills"), "shelter", "Body.");
    write_skill(&home.join(".claude/skills"), "other", "Body.");
    for (args, fails) in [
        (&["fix", "--skill", "hepler"][..], true),
        (&["links", "hepler"], true),
        (&["conflicts", "hepler"], true),
        (&["park", "hepler"], true),
        (&["fork", "hepler"], true),
        (&["review", "set", "hepler", "2030-01-01"], true),
        (&["scan", "--skill", "hepler"], false),
        (&["diagnose", "--skill", "hepler"], false),
        (&["invocation", "hepler"], true),
        (&["show", "hepler"], true),
        (&["invocation", "hepler", "--manual"], true),
        (&["fork", "pull", "hepler"], true),
        (&["library", "--all", "--skill", "hepler"], false),
        (
            &["library", "--all", "--skill", "other", "--skill", "hepler"],
            false,
        ),
        (&["outdated", "--skill", "hepler"], false),
    ] {
        let output = crate::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), &home)
            .args(args)
            .args(["--home", home.to_str().unwrap()])
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .output()
            .unwrap();
        let said = [output.stdout, output.stderr].concat();
        let said = String::from_utf8(said).unwrap();
        assert!(said.contains("helper"), "{args:?}: {said}");
        assert!(!said.contains("shelter"), "{args:?}: {said}");
        assert_eq!(!output.status.success(), fails, "{args:?}: {said}");
    }
}

/// Flow: `conflicts` on a home where one skill has four copies in two
/// versions, then `conflicts <skill>`.
/// Expectation: one row with 2 versions and 4 copies, then every copy under
/// its own version.
/// Failure means a person must read the four differing pairs to learn that.
#[test]
fn conflicts_text_groups_the_copies_of_a_skill_by_version() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    for (root, body) in [
        (".claude/skills", "Old."),
        (".codex/skills", "New."),
        (".cursor/skills", "New."),
        (".pi/agent/skills", "New."),
    ] {
        write_skill(&home.join(root), "split", body);
        write_skill(&home.join(root), "same", "Body.");
    }
    let list = text(&home, &["conflicts"]);
    let rows: Vec<Vec<&str>> = list
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    assert!(rows.contains(&vec!["split", "2", "4"]), "{list}");
    assert!(!list.contains("same"), "{list}");

    let one = text(&home, &["conflicts", "split"]);
    let versions: Vec<BTreeSet<&str>> = one
        .split("\n\n")
        .map(|block| {
            block
                .lines()
                .filter_map(|line| line.trim().strip_suffix("/split"))
                .collect()
        })
        .filter(|roots: &BTreeSet<&str>| !roots.is_empty())
        .collect();
    let new = BTreeSet::from(["~/.codex/skills", "~/.cursor/skills", "~/.pi/agent/skills"]);
    assert!(versions.contains(&new), "{one}");
    assert!(
        versions.contains(&BTreeSet::from(["~/.claude/skills"])),
        "{one}"
    );
}

/// Flow: `events` on a home with 12 changes, `usage` for two dates, and
/// `pack list` with a second pack, then the command each one prints.
/// Expectation: the ten newest changes and then the other two, a comparison
/// of the unused skill, and one source with both of its pins.
/// Failure means a short answer hides rows that its own command cannot show.
#[test]
fn the_command_under_a_short_answer_prints_what_the_answer_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    write_skill(&home.join(".claude/skills"), "idle", "Body.");
    let transcripts = home.join(".claude/projects/-work");
    std::fs::create_dir_all(&transcripts).unwrap();
    std::fs::write(
        transcripts.join("session.jsonl"),
        format!("{}\n", claude_skill_line("other", &noon_ago(3))),
    )
    .unwrap();
    for (project, pin) in [("one", "v1.0"), ("two", "v2.0")] {
        write_skill(&home.join(project).join(".agents/skills"), "pinned", pin);
        std::fs::write(
            home.join(project).join("skills-lock.json"),
            json!({"version": 1, "skills": {"pinned": {
                "source": "owner/pinned", "sourceType": "github", "ref": pin,
            }}})
            .to_string(),
        )
        .unwrap();
    }
    for day in 10..22 {
        text(&home, &["review", "set", "idle", &format!("2099-01-{day}")]);
    }
    let printed = |text: &str, part: &str| {
        let line = text.lines().find(|line| line.contains(part));
        run_printed(&home, line.unwrap_or_else(|| panic!("no {part}: {text}")))
    };
    let changes = |text: &str| text.matches("  Review date changed").count();

    let newest = text(&home, &["events"]);
    assert_eq!(changes(&newest), 10, "{newest}");
    let older = printed(&newest, "events --after");
    assert_eq!(changes(&older), 2, "{older}");

    let dated = text(
        &home,
        &["usage", "--since", &day_ago(9), "--until", &day_ago(1)],
    );
    let compared = printed(&dated, "usage --compare");
    assert!(compared.contains("idle"), "{dated}{compared}");

    let projects = ["one", "two"].map(|name| home.join(name).to_str().unwrap().to_owned());
    let packs = text(
        &home,
        &[
            "pack",
            "list",
            "--project",
            &projects[0],
            "--project",
            &projects[1],
        ],
    );
    let pack = printed(&packs, "pack show");
    assert!(pack.contains("v1.0") && pack.contains("v2.0"), "{pack}");
}

/// Flow: a command that says whether all is well, when the scan cannot read
/// every folder.
/// Expectation: exit 4, the status `diagnose` and `scan` give a partial answer.
/// Failure means "nothing found" passes for a clean result.
#[test]
fn a_partial_scan_is_not_a_clean_answer() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    write_skill(&home.join(".claude/skills"), "solo", "Body.");
    for command in [
        "conflicts",
        "outdated",
        "links",
        "invocation",
        "listing",
        "sessions",
    ] {
        let output = crate::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), &home)
            .args([command, "--scan-budget-ms", "0", "--home"])
            .arg(&home)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(4), "{command}");
        let verdict = String::from_utf8(output.stdout).unwrap();
        let says_so = ["not be read", "not read"]
            .iter()
            .any(|part| verdict.contains(part));
        assert!(says_so, "{command}: {verdict}");
    }
}
