// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Turning a skill off for one agent in that agent's own settings, on a
//! real disk, in the layout dotfiles users have: every skill in
//! `~/.agents/skills`, and `~/.claude/skills` a link to that folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::agent::agent_writes::{self, AgentWriteRequest};
use skill_studio_core::agent::writes::{self, UndoRequest, WriteAnswer};
use skill_studio_core::dto::{AgentOffRequest, OpenSessions, RestoreRequest, ScanRequest};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{AgentId, EventId};
use skill_studio_core::ops::{self};
use skill_studio_core::ops_agent_off::{turn_off_check, turn_off_for_agent, turn_on_for_agent};
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::skill_health;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};
use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const CODEX: &str = "# mine\nmodel = \"x\"\n\n[tui]\nkeep = true\n";
const CLAUDE: &str = "{\n  \"permissions\": {},\n  \"skillOverrides\": {\n    \"beta\": \"name-only\"\n  },\n  \"model\": \"opus\"\n}\n";
const OPENCODE: &str =
    "{\n  \"permission\": {\n    \"skill\": {\n      \"*\": \"ask\"\n    },\n    \"bash\": \"ask\"\n  }\n}\n";
const CLAUDE_OFF: &str = r#"{"skillOverrides":{"alpha":"off"}}"#;
const CLAUDE_ON: &str = r#"{"skillOverrides":{"alpha":"on"}}"#;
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
        project_path: None,
        confirm_shared: false,
        dry_run: false,
    }
}

/// The agents whose own settings hide `alpha`, as a scan reports them.
fn hidden_from(rt: &Runtime) -> Vec<String> {
    skill_hidden_from(rt, "alpha")
}

fn skill_hidden_from(rt: &Runtime, name: &str) -> Vec<String> {
    let copies = agents_hidden_per_copy(rt, name).into_iter();
    let mut agents: Vec<String> = copies.flat_map(|(_, agents)| agents).collect();
    agents.sort();
    agents.dedup();
    agents
}

/// The path of each copy of the skill `name`, and the agents whose own
/// settings hide that one.
fn agents_hidden_per_copy(rt: &Runtime, name: &str) -> Vec<(PathBuf, Vec<String>)> {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    let skills = inventory.skills.into_iter();
    skills
        .filter(|skill| skill.name.0 == name)
        .flat_map(|skill| skill.deployments)
        .map(|copy| {
            let own = copy.disabled_by.and(copy.harness);
            let agents = copy.disabled_readers.iter().chain(&own);
            (copy.path, agents.map(ToString::to_string).collect())
        })
        .collect()
}

fn undo_id(answer: &WriteAnswer) -> String {
    answer.undo.clone().expect("the write has an undo handle")
}

/// Flow, for each agent with a setting of its own: turn `alpha` off, let the
/// agent edit its own file, undo. The skill is off for that agent only, no
/// skill file moves, and the undo keeps the agent's edit. Then turn it off
/// and on again without undo: the file reads as it did at the start.
#[test]
fn a_skill_goes_off_for_one_agent_and_comes_back_without_touching_anything_else() {
    for (agent, file, text, (before, after)) in AGENTS {
        let home = home("agent_switch_round_trip");
        let rt = runtime(&home);
        let id = AgentId::parse_harness(agent).unwrap().to_string();
        let path = home.join(file);

        let off = agent_writes::turn_off(&rt, &ctx(), &request(agent)).unwrap();
        assert_eq!(hidden_from(&rt), [id.as_str()], "{agent}: {off:?}");
        // No Codex server runs in this home.
        let open_sessions = Some(match agent {
            "codex" | "grok-build" => OpenSessions::Restart,
            "pi" => OpenSessions::Command {
                command: "/reload".into(),
            },
            _ => OpenSessions::Updated,
        });
        assert_eq!(off.open_sessions, open_sessions, "{agent}: {off:?}");
        assert!(home.join(".agents/skills/alpha/SKILL.md").is_file());
        assert!(home.join(".claude/skills").is_symlink());

        let edited = std::fs::read_to_string(&path).unwrap();
        assert!(edited.contains(before), "{agent} lost a setting: {edited}");
        std::fs::write(&path, edited.replace(before, after)).unwrap();

        let undo = writes::undo(
            &rt,
            &ctx(),
            &UndoRequest {
                project_path: None,
                handle: Some(undo_id(&off)),
                detail: Default::default(),
                force: false,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(undo.failed.is_none(), "{undo:?}");
        assert_eq!(hidden_from(&rt), [] as [&str; 0], "{agent}: undo");
        assert!(std::fs::read_to_string(&path).unwrap().contains(after));

        std::fs::write(&path, text).unwrap();
        agent_writes::turn_off(&rt, &ctx(), &request(agent)).unwrap();
        let on = agent_writes::turn_on(&rt, &ctx(), &request(agent)).unwrap();
        assert_eq!(on.open_sessions, open_sessions, "{agent}: {on:?}");
        assert_eq!(hidden_from(&rt), [] as [&str; 0], "{agent}: turn on");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{agent}");
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Undo puts back the choice the user had made for the skill, not the default.
#[test]
fn undo_restores_the_choice_the_switch_replaced() {
    for (agent, file, text) in [
        (
            "claude-code",
            ".claude/settings.json",
            r#"{"skillOverrides":{"alpha":"name-only"}}"#,
        ),
        (
            "open-code",
            ".config/opencode/opencode.json",
            r#"{"permission":{"skill":{"*":"deny","alpha":"allow"}}}"#,
        ),
    ] {
        let home = home("agent_switch_choice");
        std::fs::write(home.join(file), text).unwrap();
        let rt = runtime(&home);
        let off = agent_writes::turn_off(&rt, &ctx(), &request(agent)).unwrap();
        let restore = RestoreRequest {
            event_id: EventId(undo_id(&off)),
            force: false,
        };
        ops::restore_event(&rt, &ctx(), &restore).unwrap();
        let read = std::fs::read_to_string(home.join(file)).unwrap();
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(json(&read), json(text), "{agent}");
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Two skills with crossed names: folder `alpha` says `beta` in its header,
/// and folder `beta` says `alpha`. Codex and Grok Build go by the header, the
/// others by the folder. Only the skill asked for goes off, for each of them.
/// A third skill that Codex knows by the same name makes it refuse.
#[test]
fn of_two_skills_with_crossed_names_only_the_one_asked_for_goes_off() {
    let home = home("agent_switch_crossed");
    let skill = |folder: &str, header: &str| {
        let dir = home.join(".agents/skills").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("---\nname: {header}\ndescription: a skill\n---\nBody.\n");
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    };
    skill("alpha", "beta");
    skill("beta", "alpha");
    for (_, file, ..) in AGENTS {
        std::fs::remove_file(home.join(file)).unwrap();
    }
    let rt = runtime(&home);
    for (agent, ..) in AGENTS {
        let id = AgentId::parse_harness(agent).unwrap().to_string();
        agent_writes::turn_off(&rt, &ctx(), &request(agent)).unwrap();
        assert_eq!(hidden_from(&rt), [id.as_str()], "{agent}");
        assert_eq!(skill_hidden_from(&rt, "beta"), [] as [&str; 0], "{agent}");
        agent_writes::turn_on(&rt, &ctx(), &request(agent)).unwrap();
        assert_eq!(hidden_from(&rt), [] as [&str; 0], "{agent}");
    }

    skill("gamma", "beta");
    let refused = agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap_err();
    assert!(
        refused.message.contains("alpha and gamma as beta"),
        "{}",
        refused.message
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Undo after the settings changed. While the list is as the switch left it,
/// it gets back what it held, in the old order. Once the list changed too,
/// only the switch's own entry goes back. And when the person set this very
/// entry since, nothing changes and the error says what to put back.
#[test]
fn undo_puts_back_only_what_is_still_as_the_switch_left_it() {
    let settings =
        |list: &str, model: &str| format!(r#"{{"model":"{model}","skillOverrides":{{{list}}}}}"#);
    let before = r#""alpha":"name-only","beta":"off""#;
    for (since, undone) in [
        (r#""beta":"off","alpha":"off""#, Some(before)),
        (
            r#""beta":"off","alpha":"off","gamma":"off""#,
            Some(r#""beta":"off","gamma":"off","alpha":"name-only""#),
        ),
        (r#""beta":"off","alpha":"user-invocable-only""#, None),
    ] {
        let home = home("agent_switch_undo_steps");
        let file = home.join(".claude/settings.json");
        std::fs::write(&file, settings(before, "opus")).unwrap();
        let rt = runtime(&home);
        let off = agent_writes::turn_off(&rt, &ctx(), &request("claude-code")).unwrap();
        std::fs::write(&file, settings(since, "sonnet")).unwrap();
        let restore = RestoreRequest {
            event_id: EventId(undo_id(&off)),
            force: false,
        };
        let answer = ops::restore_event(&rt, &ctx(), &restore);
        // As text, because the order counts.
        let now: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let expected = settings(undone.unwrap_or(since), "sonnet");
        assert_eq!(now.to_string(), expected, "{answer:?}");
        match answer {
            Ok(_) => assert!(undone.is_some()),
            Err(error) => assert!(
                undone.is_none()
                    && error
                        .message
                        .contains(r#"Add "skillOverrides": {"alpha": "name-only"}"#),
                "{error:?}"
            ),
        }
        std::fs::remove_dir_all(&home).ok();
    }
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

/// An earlier Skill Studio hid one copy from Codex by its path. Undo of
/// "Turn on" puts that row back as it was. A row by name in its place would
/// hide every project's copy too.
#[test]
fn undo_of_turn_on_puts_back_the_row_that_was_there() {
    let home = home("agent_switch_undo_on");
    let config = home.join(".codex/config.toml");
    let text = format!(
        "{CODEX}\n# too long\n[[skills.config]]\npath = \"{}/.agents/skills/alpha/SKILL.md\"\nenabled = false\n",
        home.display()
    );
    std::fs::write(&config, &text).unwrap();
    let rt = runtime(&home);
    let on = agent_writes::turn_on(&rt, &ctx(), &request("codex")).unwrap();
    assert_eq!(hidden_from(&rt), [] as [&str; 0]);
    let restore = RestoreRequest {
        event_id: EventId(undo_id(&on)),
        force: false,
    };
    ops::restore_event(&rt, &ctx(), &restore).unwrap();
    assert_eq!(hidden_from(&rt), ["codex"]);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
    std::fs::remove_dir_all(&home).ok();
}

/// A file chezmoi renders whole would lose the switch on the next apply, so
/// the answer names the source and the line. A `modify_` script keeps what
/// the agent wrote, so the switch is set as usual.
#[test]
fn a_chezmoi_template_is_refused_and_a_modify_script_is_not() {
    let home = home("agent_switch_chezmoi");
    let source = home.join(".local/share/chezmoi");
    for file in [
        "dot_codex/modify_private_config.toml",
        "private_dot_claude/private_settings.json.tmpl",
    ] {
        let path = source.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    let rt = runtime(&home);

    let refused = agent_writes::turn_off(&rt, &ctx(), &request("claude-code")).unwrap_err();
    for part in ["private_settings.json.tmpl", "\"alpha\": \"off\""] {
        assert!(refused.message.contains(part), "{}", refused.message);
    }
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/settings.json")).unwrap(),
        CLAUDE
    );
    agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    assert_eq!(hidden_from(&rt), ["codex"]);
    std::fs::remove_dir_all(&home).ok();
}

/// `gamma` in version `version` of the plugin `plug`, in `agent`'s cache.
fn install_plugin(home: &Path, agent: &str, version: &str) {
    let versions = home.join(format!(".{agent}/plugins/cache/mk/plug"));
    std::fs::remove_dir_all(&versions).ok();
    let root = versions.join(version);
    let skill = root.join("skills/gamma");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::create_dir_all(root.join(format!(".{agent}-plugin"))).unwrap();
    std::fs::write(
        root.join(format!(".{agent}-plugin/plugin.json")),
        r#"{"name":"plug"}"#,
    )
    .unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: gamma\ndescription: a plugin's skill\n---\nBody.\n",
    )
    .unwrap();
}

/// Flow: the user turns off one skill of a Codex plugin, the plugin updates to
/// a new version folder, and the user undoes the change. Only that skill goes
/// off: the user's own `gamma` stays on in Codex, and its changes undo apart
/// from the plugin's. Claude Code has no such setting, so its copy is refused
/// with the command that disables the plugin, and then enables it.
#[test]
fn a_codex_plugin_skill_goes_off_alone_and_stays_off_when_the_plugin_updates() {
    let home = home("agent_switch_plugin");
    install_plugin(&home, "codex", "1.0.0");
    install_plugin(&home, "claude", "1.0.0");
    let own = home.join(".agents/skills/gamma");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(
        own.join("SKILL.md"),
        "---\nname: gamma\ndescription: the user's own\n---\nBody.\n",
    )
    .unwrap();
    let rt = runtime(&home);
    let copies = || {
        let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
        let skill = inventory.skills.into_iter().find(|s| s.name.0 == "gamma");
        skill.unwrap().deployments
    };
    let plugin_of = |agent: &str| {
        let id = AgentId::parse_harness(agent).unwrap();
        copies()
            .into_iter()
            .find(|copy| copy.plugin.is_some() && copy.harness.as_ref() == Some(&id))
            .unwrap()
    };
    let off_in_codex = || -> Vec<bool> {
        let codex = AgentId::from(AgentId::CODEX);
        let mut off: Vec<_> = copies()
            .into_iter()
            .filter(|copy| copy.harness.as_ref() != Some(&AgentId::from(AgentId::CLAUDE_CODE)))
            .map(|copy| {
                (
                    copy.plugin.is_some(),
                    copy.disabled_readers.contains(&codex),
                )
            })
            .collect();
        off.sort_unstable();
        off.into_iter().map(|(_, off)| off).collect()
    };
    let request = |agent: &str| AgentWriteRequest {
        skills: vec![plugin_of(agent).id.as_str().to_owned()],
        ..request(agent)
    };

    let off = agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    assert_eq!(off_in_codex(), [false, true], "own copy, plugin copy");
    install_plugin(&home, "codex", "2.0.0");
    assert_eq!(off_in_codex(), [false, true], "after the plugin update");
    let restore = RestoreRequest {
        event_id: EventId(undo_id(&off)),
        force: false,
    };
    let undone = ops::restore_event(&rt, &ctx(), &restore).unwrap();
    assert_eq!(undone.agent_switch.unwrap().plugin.as_deref(), Some("plug"));
    assert_eq!(off_in_codex(), [false, false], "after undo");

    // The user's own `gamma` has a change of its own to undo.
    let own_copy = copies().into_iter().find(|copy| copy.path == own);
    let own_request = AgentWriteRequest {
        skills: vec![own_copy.unwrap().id.as_str().to_owned()],
        ..request("codex")
    };
    let own_off = agent_writes::turn_off(&rt, &ctx(), &own_request).unwrap();
    agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    agent_writes::turn_on(&rt, &ctx(), &request("codex")).unwrap();
    assert_eq!(off_in_codex(), [true, false], "only the plugin copy is on");
    let restore = RestoreRequest {
        event_id: EventId(undo_id(&own_off)),
        force: false,
    };
    let undone = ops::restore_event(&rt, &ctx(), &restore).unwrap();
    assert_eq!(undone.agent_switch.unwrap().plugin, None);
    assert_eq!(off_in_codex(), [false, false], "after undo of the own copy");

    let refused = agent_writes::turn_off(&rt, &ctx(), &request("claude-code")).unwrap_err();
    assert!(
        refused.message.contains("claude plugin disable plug@mk"),
        "{}",
        refused.message
    );
    // The user runs that command, so Claude Code stops loading the plugin's
    // copy, then asks for the skill back.
    let plugin_readers =
        || skill_health::readers_of_copies(&[&plugin_of("claude-code")], &rt.ports.catalog);
    let claude = AgentId::from(AgentId::CLAUDE_CODE);
    assert_eq!(plugin_readers(), [claude].into(), "plugin on");
    let settings = home.join(".claude/settings.json");
    std::fs::write(&settings, r#"{"enabledPlugins":{"plug@mk":false}}"#).unwrap();
    assert_eq!(plugin_readers(), [].into(), "plugin off");
    let refused = agent_writes::turn_on(&rt, &ctx(), &request("claude-code")).unwrap_err();
    assert!(
        refused.message.contains("claude plugin enable plug@mk"),
        "{}",
        refused.message
    );
    std::fs::remove_dir_all(&home).ok();
}

const OPENCODE_DIR: &str = ".config/opencode";
const OPENCODE_ALLOWS: &str = r#"{"permission":{"skill":{"alpha":"allow"}}}"#;

fn write_in(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Flow: a person turns `alpha` off and on for `OpenCode`, then allows it in
/// an `opencode.jsonc`, and undoes the turn-on.
/// Expectation: the answer says `OpenCode` still loads it and names that
/// file, and says nothing about open sessions, for which nothing changed.
/// A failure means undo says "Off from the next message" for a skill that
/// stays on.
#[test]
fn undo_says_what_the_settings_do_after_it_not_what_it_meant_to_do() {
    let home = home("agent_switch_undo_truth");
    let rt = runtime(&home);
    agent_writes::turn_off(&rt, &ctx(), &request("open-code")).unwrap();
    let on = agent_writes::turn_on(&rt, &ctx(), &request("open-code")).unwrap();
    write_in(&home.join(OPENCODE_DIR), "opencode.jsonc", OPENCODE_ALLOWS);

    let undone = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: EventId(undo_id(&on)),
            force: false,
        },
    )
    .unwrap();

    let switched = undone.agent_switch.unwrap();
    assert!(switched.on);
    assert!(switched.exceptions[0].is_everywhere());
    let file = home.join(OPENCODE_DIR).join("opencode.jsonc");
    assert_eq!(switched.exceptions[0].file, Some(file));
    assert!(hidden_from(&rt).is_empty());
    std::fs::remove_dir_all(&home).ok();
}

/// A home with `alpha` in it, and two projects, which have it too when
/// `own_copies`.
fn home_with_projects(tag: &str, own_copies: bool) -> (PathBuf, PathBuf, Runtime) {
    let home = home(tag);
    let projects = ["one", "two"].map(|name| home.join("work").join(name));
    for project in &projects {
        std::fs::create_dir_all(project).unwrap();
        for folder in [".agents/skills/alpha", ".claude/skills/alpha"] {
            if own_copies {
                write_in(
                    project,
                    &format!("{folder}/SKILL.md"),
                    "---\nname: alpha\ndescription: a skill\n---\nBody.\n",
                );
            }
        }
    }
    let rt = runtime_with(&home, projects.to_vec());
    let [one, _] = projects;
    (home, one, rt)
}

/// Flow: the person's own settings take `OpenCode`'s Build agent out, or
/// Explore. A repository brings it back and denies it `alpha`. The person turns
/// `alpha` on for `OpenCode`, then off, then takes that back.
/// Expectation: the turn-on and the undo name the agent, the repository and its
/// file.
/// A failure means "on" for an agent that does not load the skill there.
#[test]
fn a_turn_on_and_an_undo_name_an_agent_that_a_repo_brings_back_without_the_skill() {
    for agent in ["build", "explore"] {
        let (home, one, rt) = home_with_projects("agent_settings_back", false);
        let user = format!(r#"{{"agent":{{"{agent}":{{"disable":true}}}}}}"#);
        write_in(&home, &format!("{OPENCODE_DIR}/opencode.json"), &user);
        let back = r#"{"disable":false,"permission":{"skill":"deny"}}"#;
        let text = format!(r#"{{"agent":{{"{agent}":{back}}}}}"#);
        write_in(&one, "opencode.json", &text);
        let names_it = |said: &str| {
            let file = one.join("opencode.json").display().to_string();
            let who = format!("OpenCode's {agent} agent does not load alpha in");
            assert!(said.contains(&who) && said.contains(&file), "{said}");
        };

        let on = agent_writes::turn_on(&rt, &ctx(), &request("open-code")).unwrap();
        names_it(&on.unchanged[0].why);
        let off = agent_writes::turn_off(&rt, &ctx(), &request("open-code")).unwrap();
        let undo = UndoRequest {
            project_path: None,
            handle: Some(undo_id(&off)),
            force: false,
            detail: Default::default(),
            dry_run: false,
        };
        let undone = writes::undo(&rt, &ctx(), &undo).unwrap();
        names_it(&undone.warnings.join(" "));
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Flow: a person turns `alpha` off and on everywhere, while one
/// project's settings say otherwise.
/// Expectation: each answer, also "already off", the check before and the
/// undo after, names that project and that file, and not the other project.
/// A failure means the person is told it is off where the agent still loads
/// it.
#[test]
fn a_change_for_every_project_names_the_one_whose_settings_say_otherwise() {
    let (agent, file) = ("claude-code", ".claude/settings.json");
    let (home, one, rt) = home_with_projects("agent_settings_exceptions", false);
    let names_it = |said: &str, turns: &str| {
        assert!(
            said.contains(&one.join(file).display().to_string())
                && said.contains(&format!("turns it {turns} there"))
                && !said.contains("work/two"),
            "{agent}: {said}"
        );
    };
    let request = request(agent);
    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let mut skills = inventory.skills.iter();
    let alpha = skills.find(|skill| skill.name.0 == "alpha").unwrap();
    let mut copies = alpha.deployments.iter();
    let own = copies.find(|copy| copy.path.starts_with(home.join(".claude")));
    let global = AgentOffRequest {
        project_path: None,
        deployment_id: own.unwrap().id.clone(),
        agent: AgentId::from(agent),
    };

    write_in(&one, file, CLAUDE_ON);
    let check = turn_off_check(&rt, &ctx(), &global).unwrap();
    assert_eq!(
        check.exceptions[0].file,
        Some(one.join(file)),
        "{agent}: check"
    );
    let answer = agent_writes::turn_off(&rt, &ctx(), &request).unwrap();
    names_it(&answer.warnings.join(" "), "on");
    let again = agent_writes::turn_off(&rt, &ctx(), &request).unwrap();
    names_it(&again.unchanged[0].why, "on");
    let again = turn_off_for_agent(&rt, &ctx(), &global).unwrap();
    assert_eq!(again.event_id, None, "{agent}: nothing to undo");
    assert_eq!(again.exceptions[0].file, Some(one.join(file)), "{agent}");

    write_in(&one, file, CLAUDE_OFF);
    let undone = writes::undo(
        &rt,
        &ctx(),
        &UndoRequest {
            project_path: None,
            handle: Some(undo_id(&answer)),
            force: false,
            detail: Default::default(),
            dry_run: false,
        },
    )
    .unwrap();
    names_it(&undone.warnings.join(" "), "off");
    let already = agent_writes::turn_on(&rt, &ctx(), &request).unwrap();
    names_it(&already.unchanged[0].why, "off");
    agent_writes::turn_off(&rt, &ctx(), &request).unwrap();
    let on = turn_on_for_agent(&rt, &ctx(), &global).unwrap();
    assert_eq!(on.exceptions[0].file, Some(one.join(file)), "{agent}: on");
    std::fs::remove_dir_all(&home).ok();
}
