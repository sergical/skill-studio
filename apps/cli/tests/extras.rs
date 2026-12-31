#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]
use crate::headless;
use serde_json::{json, Value};

fn write(root: &std::path::Path, path: &str, body: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

#[test]
fn extras_lists_names_and_locations_instead_of_secret_values_with_cli_mcp_parity() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let config = r#"{"hooks":{"PreToolUse":[{"matcher":"SECRET_MATCHER","hooks":[{"command":"SECRET_COMMAND"},{"command":"SECRET_COMMAND"}]}]},"mcpServers":{"private-server":{"headers":{"Authorization":"SECRET_AUTH"},"env":{"TOKEN":"SECRET_TOKEN"},"url":"SECRET_URL"}}}"#;
    for path in [
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".cursor/mcp.json",
        ".cursor/hooks.json",
        ".codex/hooks.json",
        ".pi/agent/mcp.json",
        "project/.mcp.json",
        "project/.claude/settings.json",
        "project/.claude/settings.local.json",
        "project/.cursor/mcp.json",
        "project/.cursor/hooks.json",
        "project/.pi/mcp.json",
        "project/.codex/hooks.json",
        ".grok/hooks/session.json",
        "project/.grok/hooks/session.json",
    ] {
        write(home.path(), path, config);
    }
    write(home.path(), ".claude.json", &json!({"mcpServers":{"global-server":{"command":"SECRET_COMMAND"}},"projects":{project.to_str().unwrap():{"mcpServers":{"local-server":{"env":{"TOKEN":"SECRET_TOKEN"}}}}}}).to_string());
    for path in [
        ".codex/config.toml",
        "project/.codex/config.toml",
        ".grok/config.toml",
        "project/.grok/config.toml",
    ] {
        write(home.path(), path, "[mcp_servers.toml-server]\ncommand = 'SECRET_COMMAND'\nheaders = { Authorization = 'SECRET_AUTH' }\nurl = 'SECRET_URL'\n[mcp_servers.toml-server.env]\nTOKEN = 'SECRET_TOKEN'\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ncommand = 'SECRET_COMMAND'\n");
    }
    for path in [".config/opencode/opencode.jsonc", "project/opencode.jsonc"] {
        write(
            home.path(),
            path,
            "{// comment\n\"mcp\": {\"jsonc-server\": {\"url\":\"SECRET_URL\",\"headers\":{\"Authorization\":\"SECRET_AUTH\"},\"env\":{\"TOKEN\":\"SECRET_TOKEN\"},},},}",
        );
    }
    for path in [
        ".claude/CLAUDE.md",
        ".codex/AGENTS.md",
        ".config/opencode/AGENTS.md",
        ".pi/agent/AGENTS.md",
        ".grok/AGENTS.md",
        "project/AGENTS.md",
        "project/CLAUDE.md",
        ".pi/agent/SYSTEM.md",
        "project/.pi/APPEND_SYSTEM.md",
    ] {
        write(home.path(), path, "SECRET_INSTRUCTIONS");
    }
    write(home.path(), "project/opencode.json", "{SECRET_BROKEN");
    let cli = headless::cli(
        home.path(),
        &[
            "extras",
            "--json=full",
            "--project",
            project.to_str().unwrap(),
        ],
    );
    let env = vec![(
        "SKILL_STUDIO_PROJECT".to_string(),
        project.to_str().unwrap().to_string(),
    )];
    let mcp = headless::mcp_with_env(home.path(), "extras", &json!({"detail": "full"}), &env);
    let mut compact = headless::cli(
        home.path(),
        &[
            "extras",
            "--project",
            project.to_str().unwrap(),
            "--detail",
            "full",
        ],
    );
    let compact_text = compact.to_string();
    let meta = compact.as_object_mut().unwrap().remove("meta").unwrap();
    assert_eq!(meta["skill-studio/schema"], 2);
    assert_eq!(
        meta["skill-studio/scope"],
        mcp["result"]["_meta"]["skill-studio/scope"]
    );
    assert_eq!(compact["partial"], true, "one settings file is broken");
    let mcp_text = serde_json::to_string(&mcp).unwrap();
    let mcp = &mcp["result"]["structuredContent"];
    assert_eq!(&compact, mcp);
    assert_eq!(cli["operation"], "extras");
    assert_eq!(cli["status"], "partial", "one settings file is broken");
    assert!(
        mcp.get("error").is_none() && mcp.get("page").is_none(),
        "{mcp}"
    );
    // The MCP tool answers in schema 2; both list the same declarations.
    let mut from_cli: Vec<(String, String, Value, Value)> = cli["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let kind = if row["status"] == "unreadable" {
                "unreadable".to_owned()
            } else {
                row["kind"].as_str().unwrap().to_owned()
            };
            let handlers = if kind == "hook" && row["count"].as_u64() > Some(1) {
                row["count"].clone()
            } else {
                Value::Null
            };
            (
                row["harness"].as_str().unwrap().to_owned(),
                kind,
                row["name"].clone(),
                handlers,
            )
        })
        .collect();
    let mut from_mcp: Vec<(String, String, Value, Value)> = mcp["extras"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["agent"].as_str().unwrap().to_owned(),
                row["kind"].as_str().unwrap().to_owned(),
                row.get("name").cloned().unwrap_or(Value::Null),
                row.get("handlers").cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    from_cli.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    from_mcp.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    assert_eq!(from_cli, from_mcp);
    let text = serde_json::to_string(&cli).unwrap();
    for secret in [
        "SECRET_MATCHER",
        "SECRET_COMMAND",
        "SECRET_AUTH",
        "SECRET_TOKEN",
        "SECRET_URL",
        "SECRET_INSTRUCTIONS",
        "SECRET_BROKEN",
    ] {
        assert!(
            !text.contains(secret) && !compact_text.contains(secret) && !mcp_text.contains(secret),
            "output exposed a config value"
        );
    }
    let rows = cli["data"]["entries"].as_array().unwrap();
    for name in [
        "private-server",
        "global-server",
        "local-server",
        "toml-server",
        "jsonc-server",
        "PreToolUse",
        "Stop",
    ] {
        assert!(
            rows.iter().any(|r| r["name"] == name),
            "missing declaration name"
        );
    }
    assert!(rows.iter().any(|r| r["kind"] == "hook" && r["count"] == 2));
    assert!(rows.iter().any(|r| r["status"] == "unreadable"
        && r["path"] == project.join("opencode.json").to_str().unwrap()));
    for harness in [
        "claude-code",
        "codex",
        "opencode",
        "pi",
        "cursor",
        "grok-build",
    ] {
        assert!(
            rows.iter().any(|r| r["harness"] == harness),
            "missing harness"
        );
    }
    for (path, name) in [
        (".claude/settings.json", "PreToolUse"),
        ("project/.claude/settings.local.json", "PreToolUse"),
        (".cursor/hooks.json", "PreToolUse"),
        (".grok/hooks/session.json", "PreToolUse"),
        ("project/.grok/hooks/session.json", "PreToolUse"),
        (".codex/config.toml", "toml-server"),
        ("project/.codex/config.toml", "toml-server"),
        (".grok/config.toml", "toml-server"),
        ("project/.grok/config.toml", "toml-server"),
        (".pi/agent/mcp.json", "private-server"),
        ("project/.pi/mcp.json", "private-server"),
        (".cursor/mcp.json", "private-server"),
        ("project/.cursor/mcp.json", "private-server"),
        ("project/.mcp.json", "private-server"),
        (".config/opencode/opencode.jsonc", "jsonc-server"),
        ("project/opencode.jsonc", "jsonc-server"),
        (".pi/agent/SYSTEM.md", "SYSTEM.md"),
        ("project/.pi/APPEND_SYSTEM.md", "APPEND_SYSTEM.md"),
    ] {
        assert!(rows.iter().any(|r| r["path"] == home.path().join(path).to_str().unwrap() && r["name"] == name), "missing declaration in {path}");
    }
    let local = rows.iter().find(|r| r["name"] == "local-server").unwrap();
    assert_eq!(local["scope"], "project");
    assert_eq!(local["project"], project.to_str().unwrap());
    assert!(rows.iter().any(|r| r["kind"] == "instruction"));
}

#[test]
fn extras_reports_each_bad_file_as_unreadable_instead_of_exposing_parser_errors() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    for path in [
        ".claude.json",
        ".claude/settings.json",
        ".codex/config.toml",
        ".config/opencode/opencode.jsonc",
        ".cursor/mcp.json",
        ".pi/agent/mcp.json",
        ".grok/config.toml",
    ] {
        write(home.path(), path, "SECRET_INVALID_CONFIG");
    }
    let cli = headless::cli(
        home.path(),
        &[
            "extras",
            "--json=full",
            "--project",
            project.to_str().unwrap(),
        ],
    );
    assert_eq!(cli["operation"], "extras");
    let rows = cli["data"]["entries"].as_array().unwrap();
    // `.claude.json` also holds project servers, so the project reports it too.
    assert_eq!(rows.len(), 8, "{rows:?}");
    assert!(rows
        .iter()
        .any(|row| row["scope"] == "project" && row["harness"] == "claude-code"));
    assert!(rows
        .iter()
        .all(|row| row["status"] == "unreadable" && row["name"].is_null()));
    assert!(!serde_json::to_string(&cli)
        .unwrap()
        .contains("SECRET_INVALID_CONFIG"));
}

#[test]
fn extras_lists_opencode_hidden_project_servers_instead_of_missing_the_config() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    for file in ["opencode.json", "opencode.jsonc"] {
        let path = format!("project/.opencode/{file}");
        write(
            home.path(),
            &path,
            r#"{"mcp":{"hidden-server":{"url":"PRIVATE_VALUE"}}}"#,
        );
    }
    let report = headless::cli(
        home.path(),
        &[
            "extras",
            "--json=full",
            "--project",
            project.to_str().unwrap(),
        ],
    );
    let rows = report["data"]["entries"].as_array().unwrap();
    for file in ["opencode.json", "opencode.jsonc"] {
        assert!(
            rows.iter().any(|r| r["harness"] == "opencode"
                && r["name"] == "hidden-server"
                && r["path"] == project.join(".opencode").join(file).to_str().unwrap()),
            "missing hidden project config"
        );
    }
    assert!(!report.to_string().contains("PRIVATE_VALUE"));
}

#[test]
fn extras_lists_opencode_v1_and_v2_servers_from_one_file_instead_of_dropping_v1_names() {
    let home = tempfile::tempdir().unwrap();
    // `opencode mcp add --global skill-studio -- npx -y skill-studio@latest mcp`
    // (OpenCode 2.3.0) on a V1 config writes `servers` next to the V1 names.
    write(
        home.path(),
        ".config/opencode/opencode.json",
        r#"{"mcp":{
            "polylane":{"type":"remote","url":"PRIVATE_VALUE"},
            "blender":{"enabled":true,"type":"local","command":["PRIVATE_VALUE"]},
            "timeout":{"startup":30000},
            "servers":{
                "skill-studio":{"type":"local","command":["npx","-y","skill-studio@latest","mcp"]},
                "blender":{"type":"local","command":["PRIVATE_VALUE"]}
            }
        }}"#,
    );
    let report = headless::cli(home.path(), &["extras", "--json=full"]);
    let mut names: Vec<&str> = report["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["harness"] == "opencode" && r["kind"] == "mcp_server")
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["blender", "polylane", "skill-studio"]);
    assert!(!report.to_string().contains("PRIVATE_VALUE"));
}

#[test]
fn extras_lists_grok_claude_rules_at_both_scopes_instead_of_missing_compatible_names() {
    let home = tempfile::tempdir().unwrap();
    for dir in [".grok", "project"] {
        for file in ["CLAUDE.md", "CLAUDE.local.md"] {
            write(home.path(), &format!("{dir}/{file}"), "PRIVATE_VALUE");
        }
    }
    let project = home.path().join("project");
    let report = headless::cli(
        home.path(),
        &[
            "extras",
            "--json=full",
            "--project",
            project.to_str().unwrap(),
        ],
    );
    let rows = report["data"]["entries"].as_array().unwrap();
    for (dir, scope) in [(".grok", "global"), ("project", "project")] {
        for file in ["CLAUDE.md", "CLAUDE.local.md"] {
            assert!(
                rows.iter().any(|r| r["harness"] == "grok-build"
                    && r["scope"] == scope
                    && r["path"] == home.path().join(dir).join(file).to_str().unwrap()),
                "missing Grok instruction path"
            );
        }
    }
    assert!(!report.to_string().contains("PRIVATE_VALUE"));
}

#[test]
fn extras_lists_claude_local_hooks_only_in_project_scope_instead_of_global_scope() {
    let home = tempfile::tempdir().unwrap();
    for dir in [".claude", "project/.claude"] {
        write(
            home.path(),
            &format!("{dir}/settings.local.json"),
            r#"{"hooks":{"Stop":[{"command":"PRIVATE_VALUE"}]}}"#,
        );
    }
    let project = home.path().join("project");
    let report = headless::cli(
        home.path(),
        &[
            "extras",
            "--json=full",
            "--project",
            project.to_str().unwrap(),
        ],
    );
    let rows = report["data"]["entries"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|r| r["harness"] == "claude-code" && r["kind"] == "hook" && r["scope"] == "project"));
    assert!(!rows
        .iter()
        .any(|r| r["harness"] == "claude-code" && r["scope"] == "global"));
    assert!(!report.to_string().contains("PRIVATE_VALUE"));
}

#[test]
fn extras_uses_scanner_config_roots_instead_of_default_codex_and_opencode_paths() {
    let home = tempfile::tempdir().unwrap();
    write(
        home.path(),
        "custom-codex/config.toml",
        "[mcp_servers.custom-codex]\ncommand = 'PRIVATE_VALUE'\n",
    );
    write(
        home.path(),
        "xdg/opencode/opencode.json",
        r#"{"mcp":{"custom-opencode":{"url":"PRIVATE_VALUE"}}}"#,
    );
    write(
        home.path(),
        ".codex/config.toml",
        "[mcp_servers.wrong-root]\n",
    );
    write(
        home.path(),
        ".config/opencode/opencode.json",
        r#"{"mcp":{"wrong-root":{}}}"#,
    );
    let env = vec![
        (
            "CODEX_HOME".into(),
            home.path().join("custom-codex").to_str().unwrap().into(),
        ),
        (
            "XDG_CONFIG_HOME".into(),
            home.path().join("xdg").to_str().unwrap().into(),
        ),
    ];
    let report = headless::cli_request(home.path(), &["extras", "--json=full"], &env, false);
    let rows = report["data"]["entries"].as_array().unwrap();
    for (harness, name, path) in [
        ("codex", "custom-codex", "custom-codex/config.toml"),
        ("opencode", "custom-opencode", "xdg/opencode/opencode.json"),
    ] {
        assert!(
            rows.iter().any(|r| r["harness"] == harness
                && r["name"] == name
                && r["path"] == home.path().join(path).to_str().unwrap()),
            "missing resolved config root"
        );
    }
    assert!(!rows.iter().any(|r| r["name"] == "wrong-root"));
    assert!(!report.to_string().contains("PRIVATE_VALUE"));
}

/// Flow: list extras for an `OpenCode` V2 config. Expectation: the server names
/// under `mcp.servers` are listed, also from a `.json` file with a comment,
/// which `OpenCode` accepts. Failure means the list shows `servers` as a server
/// name, or calls a valid file unreadable.
#[test]
fn extras_lists_opencode_v2_server_names_instead_of_the_servers_key() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    write(
        home.path(),
        "project/opencode.json",
        "{\n  // local tools\n  \"mcp\": {\"servers\": {\"v2-server\": {\"url\": \"PRIVATE_VALUE\"},},},\n}",
    );
    let report = headless::cli(
        home.path(),
        &[
            "extras",
            "--json=full",
            "--project",
            project.to_str().unwrap(),
        ],
    );
    let rows: Vec<_> = report["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["harness"] == "opencode" && r["kind"] != "instruction")
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["name"], "v2-server", "{rows:?}");
    assert_eq!(rows[0]["status"], "found", "{rows:?}");
    assert!(!report.to_string().contains("PRIVATE_VALUE"));
}
