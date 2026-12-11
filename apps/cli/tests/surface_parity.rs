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
fn turn_off_parks_only_pi_or_names_the_surface() {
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
                &["turn-off", "--id", &id, "--agent", "pi", "--check"],
            );
            assert_eq!(preview["status"], "ok", "{preview}");
            assert!(preview["data"]["refusal"].is_null(), "{preview}");
            let refused = cli(home.path(), &["turn-off", "--id", &id, "--agent", "pi"]);
            assert_eq!(refused["errors"][0]["code"], "invalid_request", "{refused}");
            assert!(home.path().join(".agents/skills/gamma/SKILL.md").exists());
            let result = cli(
                home.path(),
                &["turn-off", "--id", &id, "--agent", "pi", "--confirm"],
            );
            assert_eq!(result["data"]["agent"], "pi", "{result}");
        } else {
            // MCP applies at once (rule 5) and answers what moved.
            let result = mcp(
                home.path(),
                "turn_off",
                &json!({"skills":["gamma"],"agent":"pi"}),
            )["result"]["structuredContent"]
                .clone();
            assert!(result.get("error").is_none(), "{result}");
            assert_eq!(result["changed"][0]["to"], "parked/pi", "{result}");
            assert!(result["undo"].is_string(), "{result}");
        }
        assert!(
            !home.path().join(".pi/agent/skills/gamma").exists(),
            "{surface}"
        );
        for path in [
            ".config/opencode/skills/gamma/SKILL.md",
            ".codex/skills/gamma/SKILL.md",
            ".cursor/skills/gamma/SKILL.md",
            ".agents/skills-parked/pi/gamma/SKILL.md",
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
    std::fs::create_dir_all(home.path().join(".pi/agent/skills")).unwrap();
    std::fs::create_dir_all(home.path().join(".cursor")).unwrap();
    std::os::unix::fs::symlink(
        home.path().join(".pi/agent/skills"),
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
            &["turn-off", "--id", id, "--agent", "pi", "--check"],
        );
        let result = cli(
            home.path(),
            &["turn-off", "--id", id, "--agent", "pi", "--confirm"],
        );
        for name in ["pi", "Cursor"] {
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
            &json!({"skills":["gamma"],"agent":"pi"}),
        )["result"]["structuredContent"]
            .clone();
        assert_eq!(result["error"]["code"], "unsupported", "{result}");
        for name in ["pi", "Cursor"] {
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

/// CLI `turn-off --check` must see a pending Claude link after an outside
/// install. Switching the check runtime back to the no-history opener would
/// refuse Claude here while `--confirm` still succeeds.
#[test]
fn turn_off_check_sees_pending_claude_after_outside_install() {
    use std::sync::Arc;

    use skill_studio_core::harness::HarnessCatalog;
    use skill_studio_core::identity::AgentId;
    use skill_studio_core::ops_materialize::{self, ConvertRootRequest};
    use skill_studio_core::ports::{Ports, Runtime};
    use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
    use skill_studio_core::testing::golden::ctx;
    use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};
    use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

    let home = tempfile::tempdir().unwrap();
    let home_path = home.path();
    let alpha = home_path.join(".agents/skills/alpha");
    std::fs::create_dir_all(&alpha).unwrap();
    std::fs::write(
        alpha.join("SKILL.md"),
        "---\nname: alpha\ndescription: d\n---\n",
    )
    .unwrap();
    std::fs::create_dir_all(home_path.join(".claude")).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", home_path.join(".claude/skills")).unwrap();

    // Match the CLI `--home` history root so --check reads the same store.
    let history_root = home_path.join(".skill-studio/history");
    let mut scope = RuntimeScope::live(home_path, &history_root);
    scope.data_root = Some(home_path.join(".skill-studio"));
    scope.projects = ProjectSelection::Explicit { paths: Vec::new() };
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home_path.join(".skill-studio/leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            history_root.join("events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: None,
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
    };
    let rt = Runtime::new(&scope, ports).unwrap();
    ops_materialize::convert_root(
        &rt,
        &ctx(),
        &ConvertRootRequest {
            root: home_path.join(".claude/skills"),
            harness: AgentId::parse("claude-code").unwrap(),
        },
    )
    .unwrap();

    let delta = home_path.join(".agents/skills/delta");
    std::fs::create_dir_all(&delta).unwrap();
    std::fs::write(
        delta.join("SKILL.md"),
        "---\nname: delta\ndescription: outside\n---\n",
    )
    .unwrap();
    assert!(
        std::fs::symlink_metadata(home_path.join(".claude/skills/delta")).is_err(),
        "delta must still lack Claude's link before --check"
    );

    let scan = cli(home_path, &["scan", "--skill", "delta"]);
    assert_eq!(scan["status"], "ok", "{scan}");
    let id = scan["data"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|skill| skill["deployments"].as_array().unwrap())
        .find(|d| {
            d["path"]
                .as_str()
                .unwrap_or_default()
                .ends_with(".agents/skills/delta")
        })
        .expect("shared delta")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let preview = cli(
        home_path,
        &["turn-off", "--id", &id, "--agent", "claude-code", "--check"],
    );
    assert_eq!(preview["status"], "ok", "{preview}");
    assert!(
        preview["data"]["refusal"].is_null(),
        "CLI --check must see pending Claude via history: {preview}"
    );
    assert!(
        std::fs::symlink_metadata(home_path.join(".claude/skills/delta")).is_err(),
        "--check must leave the pending Claude link unwritten"
    );
}
