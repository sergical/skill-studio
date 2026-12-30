// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Turning a skill off for one agent in that agent's own settings, on a
//! real disk, in the layout dotfiles users have: every skill in
//! `~/.agents/skills`, and `~/.claude/skills` a link to that folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::agent::agent_writes::{self, AgentWriteRequest};
use skill_studio_core::agent::writes::WriteAnswer;
use skill_studio_core::dto::RestoreRequest;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::EventId;
use skill_studio_core::ops::{self};
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};
use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const CODEX: &str = "# mine\nmodel = \"x\"\n\n[tui]\nkeep = true\n";
const CLAUDE: &str = "{\n  \"permissions\": {},\n  \"skillOverrides\": {\n    \"beta\": \"name-only\"\n  },\n  \"model\": \"opus\"\n}\n";
const OPENCODE: &str =
    "{\n  \"permission\": {\n    \"skill\": {\n      \"*\": \"ask\"\n    },\n    \"bash\": \"ask\"\n  }\n}\n";
const PI: &str =
    "{\n  \"theme\": \"dark\",\n  \"skills\": [\n    \"~/more-skills\",\n    \"!beta\"\n  ]\n}\n";
const GROK: &str = "# mine\n[skills]\ndisabled = [\"beta\"] # too long\n\n[ui]\ntheme = \"dark\"\n";

/// Agent, its settings file, what the file holds, and a later edit to it.
const AGENTS: [(&str, &str, &str, (&str, &str)); 5] = [
    ("codex", ".codex/config.toml", CODEX, ("\"x\"", "\"y\"")),
    (
        "claude-code",
        ".claude/settings.json",
        CLAUDE,
        ("\"opus\"", "\"sonnet\""),
    ),
    (
        "open-code",
        ".config/opencode/opencode.json",
        OPENCODE,
        ("\"bash\": \"ask\"", "\"bash\": \"deny\""),
    ),
    (
        "pi",
        ".pi/agent/settings.json",
        PI,
        ("\"dark\"", "\"light\""),
    ),
    (
        "grok-build",
        ".grok/config.toml",
        GROK,
        ("\"dark\"", "\"light\""),
    ),
];

fn home(tag: &str) -> std::path::PathBuf {
    let home = unique_temp_dir(tag);
    fill_home(&home);
    std::fs::canonicalize(home).unwrap()
}

/// Two shared skills and each agent's settings.
fn fill_home(home: &Path) {
    for name in ["alpha", "beta"] {
        let dir = home.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: a skill\n---\nBody.\n"),
        )
        .unwrap();
    }
    for (_, file, text, _) in AGENTS {
        let path = home.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::os::unix::fs::symlink("../.agents/skills", home.join(".claude/skills")).unwrap();
}

fn runtime(home: &Path) -> Runtime {
    runtime_with(home, Vec::new())
}

fn runtime_with(home: &Path, projects: Vec<PathBuf>) -> Runtime {
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit { paths: projects };
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history").join("events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: None,
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    Runtime::new(&scope, ports).unwrap()
}

fn request(agent: &str) -> AgentWriteRequest {
    AgentWriteRequest {
        skills: vec!["alpha".into()],
        agent: agent.into(),
        detail: Default::default(),
        dry_run: false,
    }
}

fn undo_id(answer: &WriteAnswer) -> String {
    answer.undo.clone().expect("the write has an undo handle")
}

/// `permission` in `OpenCode` also guards the shell. After a switch, the
/// person denies everything there. Undo of "Turn on" may not bring the old
/// `bash` choice back with the skill's, and undo of "Turn off" may not say it
/// is done while the skill is denied. Both change nothing and say what to do
/// by hand.
#[test]
fn undo_leaves_a_permission_the_person_set_around_the_skill_rules() {
    let on = r#"{"permission":{"bash":"allow"}}"#;
    let off = r#"{"permission":{"bash":"allow","skill":{"alpha":"deny"}}}"#;
    for (before, turn_off, verb) in [(off, false, "Add"), (on, true, "Remove")] {
        let home = home("agent_switch_undo_permission");
        let file = home.join(".config/opencode/opencode.json");
        std::fs::write(&file, before).unwrap();
        let rt = runtime(&home);
        let switch = if turn_off {
            agent_writes::turn_off
        } else {
            agent_writes::turn_on
        };
        let answer = switch(&rt, &ctx(), &request("open-code")).unwrap();
        let denied = r#"{"permission":"deny"}"#;
        std::fs::write(&file, denied).unwrap();
        let restore = RestoreRequest {
            event_id: EventId(undo_id(&answer)),
            force: false,
        };
        let refused = ops::restore_event(&rt, &ctx(), &restore).unwrap_err();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), denied);
        let by_hand = format!(r#"{verb} "permission": {{"skill": {{"alpha": "deny"}}}}"#);
        assert!(refused.message.contains(&by_hand), "{}", refused.message);
        std::fs::remove_dir_all(&home).ok();
    }
}
