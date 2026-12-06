#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::json;

#[path = "support/headless.rs"]
mod headless;
use headless::{cli, mcp};

fn shared(home: &std::path::Path) {
    let root = home.join(".agents/skills/gamma");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("SKILL.md"),
        "---\nname: gamma\ndescription: test skill\n---\nBody\n",
    )
    .unwrap();
}

#[test]
fn turn_off_parks_only_codex_or_names_the_surface() {
    for surface in ["cli", "mcp"] {
        let home = tempfile::tempdir().unwrap();
        shared(home.path());
        if surface == "cli" {
            // The CLI shows the refusal and git state, then needs --confirm.
            let scan = cli(home.path(), &["scan"]);
            let id = scan["data"]["skills"][0]["deployments"][0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let preview = cli(
                home.path(),
                &["turn-off", "--id", &id, "--agent", "codex", "--check"],
            );
            assert_eq!(preview["status"], "ok", "{preview}");
            assert!(preview["data"]["refusal"].is_null(), "{preview}");
            let refused = cli(home.path(), &["turn-off", "--id", &id, "--agent", "codex"]);
            assert_eq!(refused["errors"][0]["code"], "invalid_request", "{refused}");
            assert!(home.path().join(".agents/skills/gamma/SKILL.md").exists());
            let result = cli(
                home.path(),
                &["turn-off", "--id", &id, "--agent", "codex", "--confirm"],
            );
            assert_eq!(result["data"]["agent"], "codex", "{result}");
        } else {
            // MCP applies at once (rule 5) and answers what moved.
            let result = mcp(
                home.path(),
                "turn_off",
                &json!({"skills":["gamma"],"agent":"codex"}),
            )["result"]["structuredContent"]
                .clone();
            assert!(result.get("error").is_none(), "{result}");
            assert_eq!(result["changed"][0]["to"], "parked/codex", "{result}");
            assert!(result["undo"].is_string(), "{result}");
        }
        assert!(
            !home.path().join(".codex/skills/gamma").exists(),
            "{surface}"
        );
        for path in [
            ".config/opencode/skills/gamma/SKILL.md",
            ".cursor/skills/gamma/SKILL.md",
            ".agents/skills-parked/codex/gamma/SKILL.md",
        ] {
            assert!(home.path().join(path).exists(), "{surface}: missing {path}");
        }
        assert!(!home.path().join(".codex/config.toml").exists());
        assert!(!home.path().join(".claude/settings.json").exists());
    }
}

#[test]
fn opencode_alias_installs_with_the_canonical_agent_id_or_names_the_surface() {
    let source = tempfile::tempdir().unwrap();
    let body = "---\nname: gamma\ndescription: test skill\n---\nBody\n";
    std::fs::write(source.path().join("SKILL.md"), body).unwrap();
    for spelling in ["opencode", "open-code"] {
        for surface in ["cli", "mcp"] {
            let home = tempfile::tempdir().unwrap();
            let result = if surface == "cli" {
                cli(
                    home.path(),
                    &[
                        "add",
                        source.path().to_str().unwrap(),
                        "--method",
                        "copy",
                        "--name",
                        "gamma",
                        "--agent",
                        spelling,
                    ],
                )
            } else {
                mcp(home.path(), "add", &json!({"skill":"gamma","method":"copy","scope":{"scope":"global"},"harnesses":[spelling],"files":[{"relative_path":"SKILL.md","contents":body.as_bytes()}]}))["result"]["structuredContent"].clone()
            };
            assert_eq!(result["status"], "ok", "{surface} {spelling}: {result}");
            let results = result["data"]["harness_results"].as_array().unwrap();
            assert_eq!(
                results[0]["harness"], "opencode",
                "{surface} {spelling}: {result}"
            );
        }
    }
}

#[test]
fn remove_manual_agent_copy_is_unsupported_on_cli_and_mcp_and_keeps_the_bytes() {
    let home = tempfile::tempdir().unwrap();
    let skill = home.path().join(".codex/skills/gamma");
    std::fs::create_dir_all(&skill).unwrap();
    let body = "---\nname: gamma\ndescription: test skill\n---\nBody\n";
    std::fs::write(skill.join("SKILL.md"), body).unwrap();
    let scan = cli(home.path(), &["scan"]);
    let id = scan["data"]["skills"][0]["deployments"][0]["id"]
        .as_str()
        .unwrap();
    let from_cli = cli(home.path(), &["remove", "--id", id]);
    let from_mcp = mcp(home.path(), "remove", &json!({"deployment_id":id}))["result"]
        ["structuredContent"]
        .clone();
    for result in [from_cli, from_mcp] {
        assert_eq!(result["errors"][0]["code"], "unsupported", "{result}");
        assert_eq!(
            std::fs::read_to_string(skill.join("SKILL.md")).unwrap(),
            body
        );
    }
}

#[test]
fn capabilities_accepts_both_opencode_spellings_and_returns_the_same_agent_id() {
    let home = tempfile::tempdir().unwrap();
    for spelling in ["opencode", "open-code"] {
        let from_cli = cli(home.path(), &["capabilities", "--harness", spelling]);
        let from_mcp = mcp(
            home.path(),
            "capabilities",
            &json!({"harnesses":[spelling],"observe":false,"tools":[]}),
        )["result"]["structuredContent"]
            .clone();
        for result in [from_cli, from_mcp] {
            assert_eq!(result["status"], "ok", "{spelling}: {result}");
            assert_eq!(
                result["data"]["harnesses"][0]["harness"], "opencode",
                "{spelling}: {result}"
            );
        }
    }
}

fn assert_linked_agent_roots_refused(surface: &str) {
    let home = tempfile::tempdir().unwrap();
    shared(home.path());
    std::fs::create_dir_all(home.path().join(".codex/skills")).unwrap();
    std::fs::create_dir_all(home.path().join(".cursor")).unwrap();
    std::os::unix::fs::symlink(
        home.path().join(".codex/skills"),
        home.path().join(".cursor/skills"),
    )
    .unwrap();
    let path = home.path().join(".agents/skills/gamma/SKILL.md");
    let before = std::fs::read(&path).unwrap();
    let scan = cli(home.path(), &["scan"]);
    let id = scan["data"]["skills"][0]["deployments"][0]["id"]
        .as_str()
        .unwrap();
    if surface == "cli" {
        let preview = cli(
            home.path(),
            &["turn-off", "--id", id, "--agent", "codex", "--check"],
        );
        let result = cli(
            home.path(),
            &["turn-off", "--id", id, "--agent", "codex", "--confirm"],
        );
        for name in ["Codex", "Cursor"] {
            assert!(
                preview["data"]["refusal"]["reason"]
                    .as_str()
                    .unwrap_or_else(|| panic!("missing linked-folder refusal: {preview}"))
                    .contains(name),
                "{preview}"
            );
        }
        assert_eq!(result["errors"][0]["code"], "unsupported", "{result}");
    } else {
        let result = mcp(
            home.path(),
            "turn_off",
            &json!({"skills":["gamma"],"agent":"codex"}),
        )["result"]["structuredContent"]
            .clone();
        assert_eq!(result["error"]["code"], "unsupported", "{result}");
        for name in ["Codex", "Cursor"] {
            assert!(
                result["error"]["message"].as_str().unwrap().contains(name),
                "{result}"
            );
        }
    }
    assert!(path.exists(), "{surface}: shared skill lost");
    assert_eq!(std::fs::read(path).unwrap(), before);
    assert!(!home
        .path()
        .join(".agents/skills-parked/codex/gamma")
        .exists());
}

#[test]
fn cli_linked_agent_roots_refuse_without_changing_shared_bytes() {
    assert_linked_agent_roots_refused("cli");
}

#[test]
fn mcp_linked_agent_roots_refuse_without_changing_shared_bytes() {
    assert_linked_agent_roots_refused("mcp");
}
