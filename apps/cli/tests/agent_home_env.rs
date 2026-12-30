#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::headless;
use serde_json::json;
use std::path::Path;

fn write(home: &Path, path: &str, body: &str) {
    let path = home.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// Agent, kind and name of each extra a CLI entry list or MCP row list
/// holds, sorted.
fn found_extras(rows: &serde_json::Value, agent: &str) -> Vec<(String, String, String)> {
    let mut found: Vec<_> = rows
        .as_array()
        .expect("extras rows")
        .iter()
        .map(|row| {
            (
                row[agent].as_str().unwrap_or_default().to_owned(),
                row["kind"].as_str().unwrap_or_default().to_owned(),
                row["name"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    found.sort();
    found
}

fn moved_home(variable: &str, harness: &str, default: &str, config: &str, body: &str) {
    let sandbox = tempfile::tempdir().unwrap();
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home).unwrap();
    write(
        sandbox.path(),
        "moved/skills/moved/SKILL.md",
        "---\nname: moved\ndescription: Moved skill\n---\n",
    );
    write(sandbox.path(), &format!("moved/{config}"), body);
    write(
        home.as_path(),
        &format!("{default}/skills/default/SKILL.md"),
        "---\nname: default\ndescription: Default skill\n---\n",
    );
    let env = vec![(
        variable.into(),
        sandbox.path().join("moved").display().to_string(),
    )];
    if harness == "claude-code" {
        write(
            sandbox.path(),
            "moved/settings.json",
            r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"true"}]}]}}"#,
        );
    } else if harness == "grok-build" {
        write(
            sandbox.path(),
            "moved/hooks/test.json",
            r#"{"hooks":{"PreToolUse":[{"type":"command","command":"true"}]}}"#,
        );
    }
    let project = sandbox.path().join("moved/project");
    let marker = match harness {
        "claude-code" => ".claude",
        "pi" => ".pi",
        _ => ".grok",
    };
    write(
        &project,
        &format!("{marker}/skills/project-skill/SKILL.md"),
        "---\nname: project-skill\ndescription: Project skill\n---\n",
    );
    let transcript = json!({"type":"session", "cwd": project}).to_string();
    match harness {
        "claude-code" => write(
            sandbox.path(),
            "moved/projects/project/session.jsonl",
            &transcript,
        ),
        "pi" => write(
            sandbox.path(),
            "moved/sessions/project/session.jsonl",
            &transcript,
        ),
        _ => write(
            sandbox.path(),
            "moved/sessions/project-hash/.cwd",
            project.to_str().unwrap(),
        ),
    }
    for op in ["scan", "extras"] {
        let cli = headless::cli_request(home.as_path(), &[op], &env, false);
        // MCP `extras` answers in schema 2 (rows, with files on `detail:
        // "full"`); compare what both found.
        let args = if op == "extras" {
            json!({"detail": "full"})
        } else {
            json!({})
        };
        let mcp = headless::mcp_request(home.as_path(), op, &args, &env, false);
        if op == "extras" {
            assert_eq!(
                found_extras(&cli["data"]["entries"], "harness"),
                found_extras(&mcp["result"]["structuredContent"]["extras"], "agent"),
                "CLI/MCP differ"
            );
        } else {
            assert_eq!(
                cli["data"], mcp["result"]["structuredContent"]["data"],
                "CLI/MCP differ"
            );
        }
        let data = cli["data"].to_string();
        if op == "scan" {
            assert!(
                data.contains("project-skill"),
                "moved project history was missed"
            );
        }
        assert!(
            data.contains(if op == "scan" {
                "moved/skills/moved"
            } else {
                "moved-server"
            }),
            "{variable}: {op} missed moved root"
        );
        assert!(
            !data.contains("skills/default"),
            "{variable}: {op} read default root"
        );
        if op == "extras" && harness != "pi" {
            assert!(data.contains("PreToolUse"), "moved hook was missed");
        }
        let fixture_env = [
            env.clone(),
            vec![(
                "SKILL_STUDIO_FIXTURE".into(),
                home.as_path().display().to_string(),
            )],
        ]
        .concat();
        let fixture = headless::mcp_request(home.as_path(), op, &args, &fixture_env, false);
        assert!(
            !fixture["result"]["structuredContent"]
                .to_string()
                .contains("moved/"),
            "fixture escaped"
        );
        let scoped = headless::cli_request(home.as_path(), &[op], &env, true);
        assert!(
            !scoped["data"].to_string().contains("moved/"),
            "explicit home escaped"
        );
        assert_eq!(cli["status"], "ok", "{harness}: operation failed");
    }
    for op in ["park", "unpark"] {
        let result = headless::cli_request(home.as_path(), &[op, "moved"], &env, false);
        assert_eq!(result["status"], "ok", "moved skill operation failed");
        assert_eq!(
            sandbox.path().join("moved/skills/moved/SKILL.md").exists(),
            op == "unpark"
        );
    }
}

#[test]
fn claude_env_scan_and_extras_use_moved_home_instead_of_default() {
    moved_home(
        "CLAUDE_CONFIG_DIR",
        "claude-code",
        ".claude",
        ".claude.json",
        r#"{"mcpServers":{"moved-server":{}}}"#,
    );
}
#[test]
fn pi_env_scan_and_extras_use_moved_home_instead_of_default() {
    moved_home(
        "PI_CODING_AGENT_DIR",
        "pi",
        ".pi/agent",
        "mcp.json",
        r#"{"mcpServers":{"moved-server":{}}}"#,
    );
}
#[test]
fn grok_env_scan_and_extras_use_moved_home_instead_of_default() {
    moved_home(
        "GROK_HOME",
        "grok-build",
        ".grok",
        "config.toml",
        "[mcp_servers.moved-server]\n",
    );
}

/// Flow: a person with `XDG_STATE_HOME` set installed a skill with
/// `npx skills` in their own shell, so the tool keeps its list in
/// `$XDG_STATE_HOME/skills/.skill-lock.json`. They scan, remove the skill and
/// undo. The tool here is a stand-in that picks the list the way skills
/// 1.12.2 does.
/// Expectation: the scan names skills.sh as the installer on the CLI and
/// over MCP, the remove drops the row from that list, and Undo puts it back
/// there. No second list appears in `~/.agents`.
/// A failure means the skill looks hand-made and gets no updates, or that
/// Skill Studio and the tool each keep a list of their own.
#[test]
fn the_skills_list_that_xdg_state_home_moved_is_the_one_scan_remove_and_undo_use() {
    let sandbox = tempfile::tempdir().unwrap();
    let home = sandbox.path().join("home");
    let moved_lock = sandbox.path().join("state/skills/.skill-lock.json");
    write(
        &home,
        ".agents/skills/moved/SKILL.md",
        "---\nname: moved\ndescription: Moved skill\n---\n",
    );
    let row = json!({
        "source": "owner/repo",
        "sourceType": "github",
        "sourceUrl": "https://github.com/owner/repo.git",
        "skillPath": "skills/moved/SKILL.md",
        "skillFolderHash": "fixture",
        "installedAt": "2026-01-01T00:00:00.000Z",
        "updatedAt": "2026-01-01T00:00:00.000Z",
    });
    write(
        sandbox.path(),
        "state/skills/.skill-lock.json",
        &json!({"version": 3, "skills": {"moved": row}, "dismissed": {}}).to_string(),
    );
    let bin = sandbox.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink("/bin/sh", bin.join("npx")).unwrap();
    write(
        &home,
        skill_studio_core::skills_cli_agents::SKILLS_CLI_PACKAGE,
        r#"lock="${XDG_STATE_HOME:+$XDG_STATE_HOME/skills}"
lock="${lock:-$HOME/.agents}/.skill-lock.json"
if [ "$1" = remove ]; then
    unlink "$HOME/.agents/skills/moved/SKILL.md" && rmdir "$HOME/.agents/skills/moved"
    printf '%s\n' '{"version":3,"skills":{},"dismissed":{}}' > "$lock"
fi
"#,
    );
    let env = vec![
        (
            "XDG_STATE_HOME".to_string(),
            sandbox.path().join("state").display().to_string(),
        ),
        (
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        ),
    ];
    let listed = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(&moved_lock).unwrap()).unwrap()
    };

    let cli = headless::cli_request(&home, &["scan"], &env, false);
    let mcp = headless::mcp_request(&home, "scan", &json!({}), &env, false);
    assert_eq!(
        cli["data"], mcp["result"]["structuredContent"]["data"],
        "CLI/MCP differ"
    );
    let copy = &cli["data"]["skills"][0]["deployments"][0];
    assert_eq!(copy["owner_kind"], "skills_sh", "{cli}");

    let removed = headless::cli_request(&home, &["remove", "moved"], &env, false);
    assert_eq!(removed["status"], "ok", "{removed}");
    assert_eq!(listed()["skills"], json!({}), "the row stayed in the list");

    let undone = headless::cli_request(&home, &["undo"], &env, false);
    assert_eq!(undone["status"], "ok", "{undone}");
    assert_eq!(listed()["skills"]["moved"], row, "Undo lost the row");
    assert!(home.join(".agents/skills/moved/SKILL.md").exists());
    assert!(!home.join(".agents/.skill-lock.json").exists());
}
