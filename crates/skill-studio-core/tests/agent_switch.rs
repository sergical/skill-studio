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
use skill_studio_core::dto::{
    AgentOffRequest, Completeness, OpenSessions, RestoreRequest, ScanRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::harness_switch::SettingsSeen;
use skill_studio_core::identity::{AgentId, EventId};
use skill_studio_core::ops::{self, WatchedRoots};
use skill_studio_core::ops_agent_off::{turn_off_check, turn_off_for_agent, turn_on_for_agent};
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::skill_health;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};
use skill_studio_host::{
    discover_skill_projects, discover_skill_projects_looking, FileLease, RealFs,
    SqliteHistoryOpener,
};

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

/// The paths among `folders` where a setting of `agent` hides `alpha`.
fn alpha_hidden_in<'a>(rt: &Runtime, agent: &str, folders: &[&'a Path]) -> Vec<&'a Path> {
    let copies = agents_hidden_per_copy(rt, "alpha");
    let is_hidden = |folder: &&&Path| {
        let path = folder.join("skills/alpha");
        let mut copies = copies.iter();
        copies.any(|(at, agents)| *at == path && agents.iter().any(|by| by == agent))
    };
    folders.iter().filter(is_hidden).copied().collect()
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
                handle: undo_id(&off),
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

/// A stand-in for Codex's shared server, in `home`'s own Codex folder. For
/// each connection it answers like Codex does, with a ping and news about a
/// session in between, and sends on what `config.toml` held when the reload
/// request came. It refuses the reload once `config.toml` says `refuse`.
fn codex_server(home: &Path) -> std::sync::mpsc::Receiver<String> {
    use std::io::{BufRead, BufReader, Read, Write};
    let config = home.join(".codex/config.toml");
    let folder = home.join(".codex/app-server-control");
    std::fs::create_dir_all(&folder).unwrap();
    let listener =
        std::os::unix::net::UnixListener::bind(folder.join("app-server-control.sock")).unwrap();
    let (send, reloads) = std::sync::mpsc::channel();
    let text_frame = |text: &str| {
        let mut frame = vec![0x81, 126];
        frame.extend(u16::try_from(text.len()).unwrap().to_be_bytes());
        frame.extend(text.as_bytes());
        frame
    };
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            while {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                !line.trim().is_empty()
            } {}
            let head = b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\n\r\n";
            stream.get_mut().write_all(head).unwrap();
            let mut greeted = Vec::new();
            let mut frame = [0; 2];
            while stream.read_exact(&mut frame).is_ok() {
                let mut length = usize::from(frame[1] & 0x7f);
                if length == 126 {
                    let mut long = [0; 2];
                    stream.read_exact(&mut long).unwrap();
                    length = u16::from_be_bytes(long).into();
                }
                let mut masked = vec![0; 4 + length];
                stream.read_exact(&mut masked).unwrap();
                let (mask, text) = masked.split_at(4);
                let text: Vec<u8> = text
                    .iter()
                    .zip(mask.iter().cycle())
                    .map(|(byte, mask)| byte ^ mask)
                    .collect();
                let Ok(request) = serde_json::from_slice::<serde_json::Value>(&text) else {
                    continue;
                };
                if request["method"] != "config/batchWrite" {
                    greeted.push(request["method"].clone());
                }
                let Some(id) = request.get("id") else {
                    continue;
                };
                let mut answer = serde_json::json!({ "id": id, "result": {} });
                if request["method"] == "config/batchWrite" {
                    assert_eq!(greeted, ["initialize", "initialized"]);
                    assert_eq!(
                        request["params"],
                        serde_json::json!({ "edits": [], "reloadUserConfig": true })
                    );
                    let settings = std::fs::read_to_string(&config).unwrap();
                    if settings.contains("refuse") {
                        answer = serde_json::json!({ "id": id, "error": { "code": 1 } });
                    }
                    send.send(settings).unwrap();
                }
                let mut bytes = vec![0x89, 0];
                bytes.extend(text_frame(r#"{"method":"thread/started","params":{}}"#));
                bytes.extend(text_frame(&answer.to_string()));
                stream.get_mut().write_all(&bytes).unwrap();
            }
        }
    });
    reloads
}

/// Codex sessions that are open read their settings again only when asked.
/// Turning a skill off, on, and undo each ask once the settings are saved. A
/// Codex that refuses leaves the switch saved and the person to restart it.
#[test]
fn open_codex_sessions_get_each_switch() {
    // A socket path holds about 100 characters, fewer than the usual test
    // folder takes.
    let short = tempfile::tempdir_in("/tmp").unwrap();
    let home = std::fs::canonicalize(short.path()).unwrap();
    fill_home(&home);
    let mut rt = runtime(&home);
    rt.ports.codex_reload = Some(Arc::new(skill_studio_host::CodexSharedServer));
    let reloads = codex_server(&home);
    let hides_alpha = |settings: &str| settings.contains("name = \"alpha\"");

    let off = agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    assert_eq!(off.open_sessions, Some(OpenSessions::TerminalUpdated));
    assert!(hides_alpha(&reloads.try_recv().unwrap()));

    let undo = UndoRequest {
        handle: undo_id(&off),
        detail: Default::default(),
        force: false,
        dry_run: false,
    };
    let undone = writes::undo(&rt, &ctx(), &undo).unwrap();
    assert_eq!(undone.open_sessions, Some(OpenSessions::TerminalUpdated));
    assert!(!hides_alpha(&reloads.try_recv().unwrap()));

    agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    assert!(hides_alpha(&reloads.try_recv().unwrap()));
    let on = agent_writes::turn_on(&rt, &ctx(), &request("codex")).unwrap();
    assert_eq!(on.open_sessions, Some(OpenSessions::TerminalUpdated));
    assert!(!hides_alpha(&reloads.try_recv().unwrap()));

    let config = home.join(".codex/config.toml");
    std::fs::write(&config, format!("# refuse\n{CODEX}")).unwrap();
    let off = agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    assert_eq!(off.open_sessions, Some(OpenSessions::Restart));
    assert_eq!(hidden_from(&rt), ["codex"]);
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

/// A skill kept in a dotfiles folder and linked into the shared one.
#[test]
fn a_linked_skill_goes_off_and_comes_back() {
    let home = home("agent_switch_linked");
    let shared = home.join(".agents/skills/alpha");
    let source = home.join("dotfiles/alpha");
    std::fs::create_dir_all(home.join("dotfiles")).unwrap();
    std::fs::rename(&shared, &source).unwrap();
    std::os::unix::fs::symlink(&source, &shared).unwrap();
    let rt = runtime(&home);
    for (agent, ..) in AGENTS {
        let id = AgentId::parse_harness(agent).unwrap().to_string();
        agent_writes::turn_off(&rt, &ctx(), &request(agent)).unwrap();
        assert_eq!(hidden_from(&rt), [id.as_str()], "{agent}");
        agent_writes::turn_on(&rt, &ctx(), &request(agent)).unwrap();
        assert_eq!(hidden_from(&rt), [] as [&str; 0], "{agent}");
    }
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `alpha` lies only in Cursor's folder, which Grok Build reads too.
/// Turning it off for Cursor alone would take it from Grok Build, so that is
/// refused. Grok Build's own setting hides it there and leaves Cursor's copy.
/// Then the shared folder has a copy too, and the header has a longer name:
/// Grok knows one copy by the header and one by the folder, and both go off.
#[test]
fn a_skill_only_in_cursors_folder_goes_off_for_grok_build_but_not_for_cursor_alone() {
    let home = home("agent_switch_cursor_folder");
    let copy = home.join(".cursor/skills/alpha");
    std::fs::create_dir_all(home.join(".cursor/skills")).unwrap();
    std::fs::rename(home.join(".agents/skills/alpha"), &copy).unwrap();
    let rt = runtime(&home);

    let refused = agent_writes::turn_off(&rt, &ctx(), &request("cursor")).unwrap_err();
    assert!(refused.message.contains("Grok Build"), "{refused:?}");

    agent_writes::turn_off(&rt, &ctx(), &request("grok-build")).unwrap();
    assert_eq!(hidden_from(&rt), ["grok-build"]);
    assert!(copy.join("SKILL.md").is_file());

    let text = "---\nname: Alpha Helper\ndescription: a skill\n---\nBody.\n";
    for folder in [".cursor/skills/alpha", ".agents/skills/alpha"] {
        write_in(&home, &format!("{folder}/SKILL.md"), text);
    }
    // The row from before would hide the copy known by its folder.
    write_in(&home, ".grok/config.toml", GROK);
    assert_eq!(hidden_from(&rt), [] as [&str; 0]);
    agent_writes::turn_off(&rt, &ctx(), &request("grok-build")).unwrap();
    let config = std::fs::read_to_string(home.join(".grok/config.toml")).unwrap();
    let config: toml::Value = toml::from_str(&config).unwrap();
    let disabled = config["skills"]["disabled"].as_array().unwrap();
    for known_as in ["alpha", "alpha-helper"] {
        let mut names = disabled.iter().filter_map(toml::Value::as_str);
        assert!(names.any(|name| name == known_as), "{disabled:?}");
    }
    let both = [home.join(".cursor"), home.join(".agents")];
    let both = both.each_ref().map(PathBuf::as_path);
    assert_eq!(alpha_hidden_in(&rt, "grok-build", &both), both);
    assert_eq!(hidden_from(&rt), ["grok-build"]);
    std::fs::remove_dir_all(&home).ok();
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

/// Entries the user or an earlier Skill Studio wrote: the scan shows the
/// skill as hidden, and turning it on takes the entry out. Codex rows used
/// to name the file.
#[test]
fn entries_already_in_the_settings_count_as_off_and_turn_on() {
    let home = home("agent_switch_by_hand");
    let path_row = format!(
        "[[skills.config]]\npath = \"{}/.agents/skills/alpha/SKILL.md\"\nenabled = false\n",
        home.display()
    );
    let rt = runtime(&home);
    for (agent, file, text) in [
        ("codex", ".codex/config.toml", path_row.as_str()),
        ("pi", ".pi/agent/settings.json", r#"{"skills":["!alpha"]}"#),
        (
            "grok-build",
            ".grok/config.toml",
            "[skills]\ndisabled = [\"alpha\"]\n",
        ),
    ] {
        let id = AgentId::parse_harness(agent).unwrap().to_string();
        std::fs::write(home.join(file), text).unwrap();
        assert_eq!(hidden_from(&rt), [id.as_str()], "{agent}");
        agent_writes::turn_on(&rt, &ctx(), &request(agent)).unwrap();
        assert_eq!(hidden_from(&rt), [] as [&str; 0], "{agent}");
    }
    std::fs::remove_dir_all(&home).ok();
}

/// The desktop and the CLI undo through `restore_event`, which must run the
/// same opposite edit.
#[test]
fn restore_event_turns_the_skill_back_on() {
    let home = home("agent_switch_restore");
    let rt = runtime(&home);
    let off = agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    let restore = RestoreRequest {
        event_id: EventId(undo_id(&off)),
        force: false,
    };
    let undone = ops::restore_event(&rt, &ctx(), &restore).unwrap();
    let switch = undone.agent_switch.unwrap();
    assert_eq!((switch.agent.as_str(), switch.on), ("codex", true));
    assert_eq!(Some(switch.open_sessions), off.open_sessions);
    assert_eq!(hidden_from(&rt), [] as [&str; 0]);
    assert!(
        ops::restore_event(&rt, &ctx(), &restore)
            .unwrap()
            .already_restored
    );
    std::fs::remove_dir_all(&home).ok();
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

/// Two projects and the global folder hold `alpha`. Codex's one row by name
/// decides all, so turning it off and on by name sets one row. In pi the
/// global copy goes off alone, so the answer names both projects, and not a
/// third, whose copy only Claude Code reads. One project then turns its own
/// copy off, and a turn-on there names the file to change.
#[test]
fn a_skill_in_a_project_too_goes_off_for_codex_and_stays_in_the_project_for_pi() {
    let home = home("agent_switch_project_too");
    let [app, site, web] = ["app", "site", "web"].map(|name| home.join("work").join(name));
    for (project, folder) in [(&app, ".agents"), (&site, ".claude"), (&web, ".agents")] {
        let copy = project.join(folder).join("skills/alpha");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::copy(
            home.join(".agents/skills/alpha/SKILL.md"),
            copy.join("SKILL.md"),
        )
        .unwrap();
    }
    let rt = runtime_with(&home, vec![app.clone(), site, web.clone()]);
    let off = agent_writes::turn_off(&rt, &ctx(), &request("codex")).unwrap();
    assert!(off.failed.is_none(), "{off:?}");
    assert_eq!(off.warnings, [""; 0]);
    let all = [&home, &app, &web].map(|folder| folder.join(".agents"));
    let all = all.each_ref().map(PathBuf::as_path);
    assert_eq!(alpha_hidden_in(&rt, "codex", &all), all);
    assert_eq!(hidden_from(&rt), ["codex"]);
    let on = agent_writes::turn_on(&rt, &ctx(), &request("codex")).unwrap();
    assert!(on.failed.is_none(), "{on:?}");
    assert_eq!(on.warnings, [""; 0]);
    assert_eq!(hidden_from(&rt), [] as [&str; 0]);
    let config = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert_eq!(config, CODEX);

    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let copy_in = |folder: &Path, agent: &'static str| {
        let path = folder.join(".agents/skills/alpha");
        let mut copies = inventory.skills.iter().flat_map(|skill| &skill.deployments);
        AgentOffRequest {
            deployment_id: copies.find(|copy| copy.path == path).unwrap().id.clone(),
            agent: AgentId::from(agent),
        }
    };
    let off = turn_off_for_agent(&rt, &ctx(), &copy_in(&home, AgentId::PI)).unwrap();
    let still: Vec<_> = off
        .exceptions
        .iter()
        .map(|by| (by.on, by.own_copy, &by.project))
        .collect();
    let (app_copy, web_copy) = (Some(app.clone()), Some(web));
    let expected = [&app_copy, &web_copy].map(|project| (Some(true), true, project));
    assert_eq!(still, expected, "{off:?}");

    let pi = (AgentId::PI, ".pi/settings.json", r#"{"skills":["!alpha"]}"#);
    let deny = r#"{"permission":{"skill":{"alpha":"deny"}}}"#;
    let files = [pi, (AgentId::OPEN_CODE, "opencode.json", deny)];
    for (_, file, text) in files {
        write_in(&app, file, text);
    }
    for (agent, file, _) in files {
        let refused = turn_on_for_agent(&rt, &ctx(), &copy_in(&app, agent)).unwrap_err();
        let file = app.join(file).display().to_string();
        assert!(refused.message.contains(&file), "{}", refused.message);
    }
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

/// Flow: a person turns `alpha` off for `OpenCode`, twice, while another
/// file `OpenCode` reads allows it: for its `build` agent alone, or for the
/// whole git repository above the project, also when the person opened that
/// project through a link to a folder elsewhere, or when the project's own
/// settings file is a link to the person's.
/// Expectation: both answers name who still loads it, where, and the file,
/// as real `OpenCode` 2.6.7 does; the scan calls it off only when none of
/// its agents loads it.
/// A failure means the app says "off" for a skill `OpenCode` still loads.
#[test]
fn turning_off_for_opencode_names_its_agent_or_the_repo_that_still_has_the_skill() {
    let build = r#"{"agent":{"build":{"permission":{"skill":{"alpha":"allow"}}}}}"#;
    let build_file = "---\npermission:\n  skill:\n    alpha: allow\n---\nYou build.\n";
    for (file, text, who, place, scan_says_off) in [
        (
            "repo/opencode.json",
            build,
            "OpenCode's build agent",
            "repo/pkg",
            true,
        ),
        (
            ".config/opencode/agent/build.md",
            build_file,
            "OpenCode's build agent",
            "",
            false,
        ),
        (
            "repo/opencode.json",
            OPENCODE_ALLOWS,
            "OpenCode",
            "repo/pkg",
            true,
        ),
        (
            "repo/opencode.json",
            build,
            "OpenCode's build agent",
            "link/pkg",
            true,
        ),
        (
            "repo/opencode.json",
            OPENCODE_ALLOWS,
            "OpenCode",
            "repo/linked",
            true,
        ),
    ] {
        let home = home("agent_switch_opencode_agents");
        std::fs::create_dir_all(home.join("repo/pkg")).unwrap();
        std::fs::create_dir_all(home.join("link")).unwrap();
        std::os::unix::fs::symlink("../repo/pkg", home.join("link/pkg")).unwrap();
        // This project's settings file is a link to the person's own.
        std::fs::create_dir_all(home.join("repo/linked")).unwrap();
        let own = home.join(OPENCODE_DIR).join("opencode.json");
        std::os::unix::fs::symlink(own, home.join("repo/linked/opencode.json")).unwrap();
        let project = home.join(if place.is_empty() { "repo/pkg" } else { place });
        write_in(&home, file, text);
        let rt = runtime_with(&home, vec![project]);

        let first = agent_writes::turn_off(&rt, &ctx(), &request("open-code")).unwrap();
        let second = agent_writes::turn_off(&rt, &ctx(), &request("open-code")).unwrap();

        let path = home.join(file).display().to_string();
        let expected = if place.is_empty() {
            format!("{who} still loads alpha: {path} turns it on.")
        } else {
            let place = home.join(place).display().to_string();
            format!("{who} still loads alpha in {place}: {path} turns it on there.")
        };
        assert_eq!(first.warnings, [expected.as_str()], "{file}");
        assert!(second.unchanged[0].why.contains(&expected), "{second:?}");
        assert_eq!(!hidden_from(&rt).is_empty(), scan_says_off, "{file}");
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Flow: a person turns `alpha` off for `OpenCode` while another settings
/// file has rules too: an `opencode.jsonc` with others, one that allows
/// `alpha`, or `~/.opencode` that does, for the projects under the home. Then
/// a person turns `alpha` on while each of `OpenCode`'s agents denies it.
/// Then only a repo has an agent that loads it.
/// Expectation: the denial goes in `opencode.json`, and the other file keeps
/// every byte. Only when the change would hold nowhere, nothing is written
/// and the refusal names the file and the agents its rules are for. Where it
/// holds in the repo alone, the answer says so.
/// A failure means the switch refuses a change that works, or says "off" or
/// "on" for one that does nothing.
#[test]
fn a_rule_in_another_opencode_file_stops_a_change_only_when_the_change_would_hold_nowhere() {
    let mine = "// mine\n{\"permission\": {\"bash\": \"ask\"},}\n";
    let jsonc = ".config/opencode/opencode.jsonc";
    for (file, text, works, scan_says_off) in [
        (jsonc, mine, true, true),
        (jsonc, OPENCODE_ALLOWS, false, false),
        (".opencode/opencode.json", OPENCODE_ALLOWS, true, false),
    ] {
        let home = home("agent_switch_opencode_files");
        let elsewhere = unique_temp_dir("agent_switch_opencode_elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let settings = home.join(".config/opencode/opencode.json");
        std::fs::remove_file(&settings).unwrap();
        write_in(&home, file, text);
        let rt = runtime_with(&home, vec![elsewhere.canonicalize().unwrap()]);

        let answer = agent_writes::turn_off(&rt, &ctx(), &request("open-code"));

        assert_eq!(settings.exists(), works, "{answer:?}");
        assert_eq!(!hidden_from(&rt).is_empty(), scan_says_off, "{file}");
        assert_eq!(std::fs::read_to_string(home.join(file)).unwrap(), text);
        let said = match answer {
            Ok(answer) => answer.warnings.join(" "),
            Err(error) => error.message,
        };
        assert_eq!(said.contains(file), text == OPENCODE_ALLOWS, "{said}");
        let is_for_home = file.starts_with(".opencode");
        assert_eq!(said.contains("in your home folder"), is_for_home, "{said}");
        std::fs::remove_dir_all(&home).ok();
        std::fs::remove_dir_all(&elsewhere).ok();
    }

    let home = home("agent_switch_opencode_all_deny");
    let rule = r#"{"permission":{"skill":{"alpha":"deny"}}}"#;
    let text = format!(r#"{{"agent":{{"build":{rule},"plan":{rule},"general":{rule}}}}}"#);
    write_in(&home, ".config/opencode/opencode.json", &text);
    let rt = runtime(&home);
    let refused = agent_writes::turn_on(&rt, &ctx(), &request("open-code")).unwrap_err();
    let rules = "opencode.json for build, plan, general";
    assert!(refused.message.contains(rules), "{}", refused.message);

    // Build, the one agent left, denies it. A repo has only Plan, by no rule.
    let deny = r#""permission":{"skill":{"alpha":"deny"}}"#;
    let off = r#"{"disable":true}"#;
    let text = format!(
        r#"{{{deny},"agent":{{"build":{rule},"plan":{off},"general":{off},"explore":{off}}}}}"#
    );
    write_in(&home, ".config/opencode/opencode.json", &text);
    let text = format!(r#"{{"agent":{{"build":{off},"plan":{{"disable":false}}}}}}"#);
    write_in(&home, "repo/opencode.json", &text);
    let repo = home.join("repo");
    let rt = runtime_with(&home, vec![repo.clone()]);
    let on = agent_writes::turn_on(&rt, &ctx(), &request("open-code")).unwrap();
    let expected = format!("OpenCode still loads alpha in {}.", repo.display());
    assert!(on.warnings.contains(&expected), "{on:?}");
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `~/.opencode` is a link to `~/.config/opencode`, which `OpenCode`
/// reads once, before the repo's file that allows `alpha`. A person previews a
/// turn-off of `alpha`, turns it off, and on again.
/// Expectation: the preview and the answer both name the repo, where
/// `OpenCode` still loads it, and the turn-on works.
/// A failure means the link is read as a second file: the answer then says
/// "off" for a repo that has the skill, or the turn-on refuses its own file.
#[test]
fn a_linked_opencode_folder_counts_as_the_one_settings_file_it_is() {
    let home = home("agent_switch_opencode_link");
    std::os::unix::fs::symlink(".config/opencode", home.join(".opencode")).unwrap();
    write_in(&home, "repo/opencode.json", OPENCODE_ALLOWS);
    let rt = runtime_with(&home, vec![home.join("repo")]);
    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let mut skills = inventory.skills.into_iter();
    let alpha = skills.find(|skill| skill.name.0 == "alpha").unwrap();
    let check = AgentOffRequest {
        deployment_id: alpha.deployments[0].id.clone(),
        agent: AgentId::from("open-code"),
    };

    let preview = turn_off_check(&rt, &ctx(), &check).unwrap();
    let off = agent_writes::turn_off(&rt, &ctx(), &request("open-code")).unwrap();
    let on = agent_writes::turn_on(&rt, &ctx(), &request("open-code")).unwrap();

    assert_eq!(preview.refusal, None);
    assert_eq!(preview.exceptions.len(), 1, "{preview:?}");
    assert_eq!(preview.exceptions[0].project, Some(home.join("repo")));
    assert_eq!(off.warnings.len(), 1, "{off:?}");
    let place = home.join("repo").display().to_string();
    assert!(off.warnings[0].contains(&place), "{off:?}");
    assert_eq!(on.warnings, [""; 0]);
    assert!(hidden_from(&rt).is_empty());
    std::fs::remove_dir_all(&home).ok();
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

/// What the scan says about `alpha` and `agent`: `place: off by file` for each
/// copy its settings turn off where it is, and `off here` when only there.
fn said_of_alpha(rt: &Runtime, home: &Path, agent: &str) -> Vec<String> {
    let agent = AgentId::parse_harness(agent).unwrap();
    let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
    let short = |path: &Path| path.strip_prefix(home).unwrap().display().to_string();
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    let mut skills = inventory.skills.iter();
    let skill = skills.find(|skill| skill.name.0 == "alpha").unwrap();
    let mut said: Vec<String> = (skill.deployments.iter())
        .flat_map(|copy| copy.agent_settings.iter().map(move |by| (copy, by)))
        .filter(|(_, by)| by.agent == agent)
        .map(|(copy, by)| {
            let place = copy.root.scope.project().map_or("global".into(), name);
            let here = by.project.as_ref().map_or("", |_| " here");
            format!("{place}: off{here} by {}", short(&by.file))
        })
        .collect();
    said.sort();
    said.dedup();
    said
}

/// Flow: a person writes a setting about `alpha` in one of two projects that
/// both have a copy, with the opposite, or nothing, in the agent's own settings.
/// Expectation: the scan says what the agent does, as measured with Claude
/// Code 2.1.358, `OpenCode` 2.6.7, pi 1.12.0, Codex 0.180.0 and Grok Build
/// 1.0.122: the project's file wins in both directions where the agent reads
/// one, and says nothing where it does not.
/// A failure means the app says off where the agent loads the skill, or on
/// where it does not.
#[test]
fn a_projects_settings_decide_what_loads_there() {
    let pi_off = r#"{"skills":["!alpha"]}"#;
    let codex_off = "[[skills.config]]\nname = \"alpha\"\nenabled = false\n";
    let grok_off = "[skills]\ndisabled = [\"alpha\"]\n";
    let open = (".config/opencode/opencode.json", "opencode.json");
    // The agent, the settings, what the scan says.
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);
    #[rustfmt::skip]
    let cases: [Case<'_>; 13] = [
        // The home is a git repository of dotfiles: Claude Code reads no local file there.
        ("claude-code", &[(".git/HEAD", "ref: refs/heads/main\n"), (".claude/settings.local.json", CLAUDE_OFF)], &[]),
        ("claude-code", &[(".claude/settings.json", CLAUDE_OFF), ("work/one/.claude/settings.local.json", CLAUDE_ON)],
            &["global: off by .claude/settings.json", "two: off by .claude/settings.json"]),
        // Both files of the project say off: the local one decides.
        ("claude-code", &[("work/one/.claude/settings.json", CLAUDE_OFF), ("work/one/.claude/settings.local.json", CLAUDE_OFF)],
            &["one: off here by work/one/.claude/settings.local.json"]),
        // An editor put a byte-order mark first.
        ("claude-code", &[("work/one/.claude/settings.json", "\u{feff}{\"skillOverrides\":{\"alpha\":\"off\"}}")],
            &["one: off here by work/one/.claude/settings.json"]),
        // `work/two` is a worktree of `work/one`, whose local file counts there.
        ("claude-code", &[("work/one/.git/worktrees/two/commondir", "../..\n"), ("work/two/.git", "gitdir: ../one/.git/worktrees/two\n"),
              ("work/two/.claude/settings.local.json", CLAUDE_ON), ("work/one/.claude/settings.local.json", CLAUDE_OFF)],
            &["one: off here by work/one/.claude/settings.local.json", "two: off here by work/one/.claude/settings.local.json"]),
        ("open-code", &[(open.0, OPENCODE_ALLOWS), ("work/one/opencode.jsonc", "// ours\n{\"permission\":{\"skill\":{\"alpha\":\"deny\"}}}")],
            &["one: off here by work/one/opencode.jsonc"]),
        // Each list of pi is about the copies beside it.
        ("pi", &[("work/one/.pi/settings.json", pi_off)], &["one: off here by work/one/.pi/settings.json"]),
        ("pi", &[(".pi/agent/settings.json", pi_off)], &["global: off by .pi/agent/settings.json"]),
        // In a pattern of pi `*` stays in one folder, and `**` can be none.
        ("pi", &[("work/one/.pi/settings.json", r#"{"skills":["!*/SKILL.md"]}"#), ("work/two/.pi/settings.json", r#"{"skills":["!skills/**/alpha"]}"#)],
            &["two: off here by work/two/.pi/settings.json"]),
        ("pi", &[("work/one/.pi/settings.json", r#"{"skills":["!skills/alpha/**"]}"#), ("work/two/.pi/settings.json", r#"{"skills":["!*.md"]}"#)],
            &["one: off here by work/one/.pi/settings.json", "two: off here by work/two/.pi/settings.json"]),
        ("codex", &[("work/one/.codex/config.toml", codex_off)], &[]),
        ("grok-build", &[("work/one/.grok/config.toml", grok_off)], &[]),
        ("grok-build", &[(".grok/config.toml", "[skills]\nignore = [\"~/work/one/.agents\", \"~/work/one/.claude\"]\n")],
            &["one: off by .grok/config.toml"]),
    ];
    for (agent, files, expected) in cases {
        let (home, _, rt) = home_with_projects("agent_settings_project", true);
        for (file, text) in files {
            write_in(&home, file, text);
        }
        assert_eq!(
            said_of_alpha(&rt, &home, agent),
            expected,
            "{agent}: {files:?}"
        );
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Where the scan says an agent has the global `skill` otherwise: `place: on
/// by file`, or `place: not known by file`.
fn differences_of(rt: &Runtime, home: &Path, skill: &str) -> Vec<String> {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    let mut skills = inventory.skills.iter();
    let skill = skills.find(|found| found.name.0 == skill).unwrap();
    (skill.exceptions.iter())
        .map(|by| {
            assert_eq!((by.on.is_none(), by.own_copy), (by.unread, false), "{by:?}");
            let place = match &by.project {
                Some(project) => project.file_name().unwrap().to_string_lossy(),
                None if by.in_home => "home".into(),
                None => "everywhere".into(),
            };
            let own = by.own_agents.iter().map(|own| format!(" for {own}"));
            let state = by
                .on
                .map_or("not known", |on| if on { "on" } else { "off" });
            let file = by.file.as_ref().unwrap().strip_prefix(home).unwrap();
            let own: String = own.collect();
            format!("{place}: {state}{own} by {}", file.display())
        })
        .collect()
}

/// Flow: a person has `alpha` for every project, and some repositories have
/// settings of their own about it.
/// Expectation: the scan names each repository where an agent has it
/// otherwise and the file that says so, names one with a file that cannot be
/// read only as not known, and says nothing of those that agree.
/// A failure means the app shows a skill as on, or off, in a repository where
/// the agent does the opposite.
#[test]
fn a_global_skill_names_each_repo_that_has_it_otherwise() {
    let (user, one, two) = (
        ".claude/settings.json",
        "work/one/.claude/settings.json",
        "work/two/.claude/settings.json",
    );
    let (one_local, open) = ("work/one/.claude/settings.local.json", OPENCODE_DIR);
    let open = format!("{open}/opencode.json");
    let denies = r#"{"permission":{"skill":{"alpha":"deny"}}}"#;
    let plan_denies = r#"{"agent":{"plan":{"permission":{"skill":{"alpha":"deny"}}}}}"#;
    let pi_off = r#"{"skills":["!alpha"]}"#;
    let cut = &CLAUDE_OFF[..20];
    let explore = |effect| {
        format!(r#"{{"agent":{{"explore":{{"permission":{{"skill":{{"alpha":"{effect}"}}}}}}}}}}"#)
    };
    let (explore_on, explore_off) = (explore("allow"), explore("deny"));
    let out = r#"{"agent":{"build":{"disable":true},"explore":{"disable":true}}}"#;
    let back = r#"{"agent":{"build":{"disable":false},"explore":{"disable":false}}}"#;
    let mine = r#"{"agent":{"mine":{"description":"x"}}}"#;
    let gamma = "---\nname: gamma\ndescription: a skill\n---\nBody.\n";
    let gamma_off = r#"{"skillOverrides":{"gamma":"off"}}"#;
    // The settings, what the scan says.
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str]);
    #[rustfmt::skip]
    let cases: [Case<'_>; 20] = [
        (&[(one, CLAUDE_OFF), (two, CLAUDE_ON)], &["one: off by work/one/.claude/settings.json"]),
        (&[(user, CLAUDE_OFF), (one_local, CLAUDE_ON), (two, CLAUDE_OFF)], &["one: on by work/one/.claude/settings.local.json"]),
        // Another file of the repository says off.
        (&[(one, cut), (one_local, CLAUDE_OFF), (two, CLAUDE_OFF)],
            &["two: off by work/two/.claude/settings.json", "one: not known by work/one/.claude/settings.json"]),
        // Both are folders of one repository, and share its local file.
        (&[("work/.git/HEAD", "ref: refs/heads/main\n"), ("work/.claude/settings.local.json", cut)],
            &["one: not known by work/.claude/settings.local.json", "two: not known by work/.claude/settings.local.json"]),
        // The user's own file does not hide what a repository says.
        (&[(user, cut), (one, CLAUDE_OFF)],
            &["one: off by work/one/.claude/settings.json", "everywhere: not known by .claude/settings.json"]),
        (&[(&open, denies), ("work/one/opencode.json", OPENCODE_ALLOWS), ("work/two/opencode.json", denies)],
            &["one: on by work/one/opencode.json"]),
        (&[("work/one/opencode.json", plan_denies)], &["one: off for plan by work/one/opencode.json"]),
        (&[(&open, "{}"), ("work/one/opencode.json", denies)], &["one: off by work/one/opencode.json"]),
        // Explore has no skill by itself: only the repository that gives it one is different.
        (&[(&open, "{}"), ("work/one/opencode.json", &explore_on), ("work/two/opencode.json", &explore_off)],
            &["one: on for explore by work/one/opencode.json"]),
        // An agent that the user took out, and one that a repository takes out.
        // One that comes back has every skill, also Explore.
        (&[(&open, out), ("work/one/opencode.json", back)], &["one: on for build for explore by work/one/opencode.json"]),
        (&[(&open, "{}"), ("work/one/opencode.json", out)], &["one: off for build by work/one/opencode.json"]),
        // The file that lets the agent load it, not the one that brings the agent back.
        (&[(&open, r#"{"agent":{"plan":{"disable":true}}}"#), ("work/one/opencode.json", r#"{"agent":{"plan":{"disable":false}}}"#),
              ("work/one/.opencode/agent/plan.md", "---\npermission:\n  skill: allow\n---\nYou plan.\n")],
            &["one: on for plan by work/one/.opencode/agent/plan.md"]),
        // The one that brings the agent back, or takes it out, where the rule is not what is new.
        (&[(&open, r#"{"permission":{"skill":"allow"},"agent":{"plan":{"disable":true}}}"#),
              ("work/one/opencode.json", r#"{"agent":{"plan":{"disable":false}}}"#)],
            &["one: on for plan by work/one/opencode.json"]),
        (&[("work/one/opencode.json", OPENCODE_ALLOWS), ("work/one/.opencode/agent/plan.md", "---\ndisable: true\n---\n")],
            &["one: off for plan by work/one/.opencode/agent/plan.md"]),
        // All agents that are there.
        (&[(&open, r#"{"permission":{"skill":"deny"},"agent":{"plan":{"disable":true}}}"#), ("work/one/opencode.json", OPENCODE_ALLOWS)],
            &["one: on by work/one/opencode.json"]),
        // An agent that is in neither place.
        (&[("work/one/opencode.json", mine), ("work/one/.opencode/agent/mine.md", "---\ndisable: true\n---\n")], &[]),
        // The repository's own agent does what the others do.
        (&[("work/one/opencode.json", mine)], &[]),
        // A repository's list in pi is about its own copies.
        (&[("work/one/.pi/settings.json", pi_off), ("work/two/.pi/settings.json", &pi_off[..9])], &[]),
        // Claude Code has no global copy of a skill that only Codex, or one repository, has.
        (&[(".codex/skills/gamma/SKILL.md", gamma), (one, gamma_off)], &[]),
        (&[("work/one/.claude/skills/gamma/SKILL.md", gamma), (one, gamma_off)], &[]),
    ];
    for (files, expected) in cases {
        let (home, _, rt) = home_with_projects("agent_settings_global", false);
        for (file, text) in files {
            write_in(&home, file, text);
        }
        let has_gamma = files.iter().any(|(file, _)| file.contains("gamma"));
        let skill = if has_gamma { "gamma" } else { "alpha" };
        assert_eq!(differences_of(&rt, &home, skill), expected, "{files:?}");
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Flow: a person has `alpha` off for Claude Code and on in one repository.
/// Then the only copy is moved to a folder where Skill Studio keeps what it
/// takes away: the shared one, so that Claude Code's link leads nowhere, or
/// the one in Claude Code's own folder.
/// Expectation: the scan names the repository, and after the move does not.
/// A failure means the app says that Claude Code loads a skill it cannot find.
#[test]
fn a_global_skill_that_is_moved_aside_is_on_nowhere() {
    let (home, one, rt) = home_with_projects("agent_settings_broken", false);
    write_in(&home, ".claude/settings.json", CLAUDE_OFF);
    write_in(&one, ".claude/settings.json", CLAUDE_ON);
    std::fs::remove_file(home.join(".claude/skills")).unwrap();
    std::fs::create_dir(home.join(".claude/skills")).unwrap();
    let link = home.join(".claude/skills/alpha");
    std::os::unix::fs::symlink("../../.agents/skills/alpha", link).unwrap();
    let on = ["one: on by work/one/.claude/settings.json"];
    assert_eq!(differences_of(&rt, &home, "alpha"), on);

    let shared = home.join(".agents/skills/alpha");
    let parked = home.join(".agents/skills-parked");
    std::fs::create_dir(&parked).unwrap();
    std::fs::rename(&shared, parked.join("alpha")).unwrap();
    assert_eq!(differences_of(&rt, &home, "alpha"), [] as [&str; 0]);

    let own = home.join(".claude/skills/alpha");
    std::fs::remove_file(&own).unwrap();
    std::fs::rename(parked.join("alpha"), &own).unwrap();
    assert_eq!(differences_of(&rt, &home, "alpha"), on);
    let disabled = home.join(".claude/skills/.skill-studio-disabled");
    std::fs::create_dir(&disabled).unwrap();
    std::fs::rename(&own, disabled.join("alpha")).unwrap();
    assert_eq!(differences_of(&rt, &home, "alpha"), [] as [&str; 0]);

    // A link that leads to itself.
    std::os::unix::fs::symlink("alpha", &own).unwrap();
    std::fs::remove_dir_all(&disabled).unwrap();
    assert_eq!(differences_of(&rt, &home, "alpha"), [] as [&str; 0]);
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a person works in a repository in the home, which turns `alpha` off
/// for `OpenCode`, and in one outside it. `~/.opencode/opencode.json`, which
/// `OpenCode` 2.6.7 reads after the first one's file and never for the
/// second, says off, and later is cut off.
/// Expectation: the scan names the home as off, then as not known together with
/// the projects in it, and says nothing about the one outside.
/// A failure means "off" for a repository where the file it could not read may
/// turn it on again.
#[test]
fn a_file_for_the_home_that_cannot_be_read_counts_for_each_repo_in_the_home() {
    let (home, one, _) = home_with_projects("agent_settings_home_unread", false);
    let outside = unique_temp_dir("agent_settings_outside");
    std::fs::create_dir_all(&outside).unwrap();
    let rt = runtime_with(&home, vec![one.clone(), outside.canonicalize().unwrap()]);
    let deny = r#"{"permission":{"skill":"deny"}}"#;
    let home_file = ".opencode/opencode.json";
    write_in(&home, home_file, deny);
    let mut known = vec!["home: off by .opencode/opencode.json"];
    assert_eq!(differences_of(&rt, &home, "alpha"), known);
    // A file of one repository hides nothing about the rest of the home.
    write_in(&one, "opencode.json", &deny[..20]);
    known.push("one: not known by work/one/opencode.json");
    assert_eq!(differences_of(&rt, &home, "alpha"), known);

    std::fs::remove_file(home.join(home_file)).unwrap();
    write_in(&one, "opencode.json", deny);
    let off = ["one: off by work/one/opencode.json"];
    assert_eq!(differences_of(&rt, &home, "alpha"), off);

    write_in(&home, home_file, &OPENCODE_ALLOWS[..20]);

    let unknown = ["home: not known by .opencode/opencode.json"];
    assert_eq!(differences_of(&rt, &home, "alpha"), unknown);
    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let mut skills = inventory.skills.iter();
    let alpha = skills.find(|skill| skill.name.0 == "alpha").unwrap();
    let said = alpha.exceptions[0].sentence("alpha", "OpenCode");
    assert!(
        said.contains("in your home folder and the projects"),
        "{said}"
    );
    std::fs::remove_dir_all(&home).ok();
    std::fs::remove_dir_all(&outside).ok();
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
            handle: undo_id(&off),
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
    let refused = turn_off_for_agent(&rt, &ctx(), &global).unwrap_err();
    names_it(&refused.message, "on");

    write_in(&one, file, CLAUDE_OFF);
    let undone = writes::undo(
        &rt,
        &ctx(),
        &UndoRequest {
            handle: undo_id(&answer),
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

/// Flow: one project turns `alpha` off, and the home's own settings file is
/// cut off. The person turns `alpha` on for Claude Code.
/// Expectation: the answer still names the project where it stays off.
/// A failure means "already on" for a skill that is off in a repository.
#[test]
fn a_turn_on_names_the_project_that_says_off_when_the_homes_file_is_cut_off() {
    let (home, one, rt) = home_with_projects("agent_settings_home_cut", false);
    write_in(&home, ".claude/settings.json", &CLAUDE_OFF[..20]);
    write_in(&one, ".claude/settings.json", CLAUDE_OFF);

    let answer = agent_writes::turn_on(&rt, &ctx(), &request("claude-code")).unwrap();

    let said = &answer.unchanged[0].why;
    let file = one.join(".claude/settings.json").display().to_string();
    assert!(
        said.contains(&file) && said.contains("turns it off there"),
        "{answer:?}"
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a settings file that two folders of one repository share ends half
/// way, as after a crash of the editor that wrote it, or belongs to another
/// user, as after a `sudo`.
/// Expectation: the scan is partial and names the file once, as it names a
/// folder it cannot read, and a turn-off names it once too, as not read.
/// A failure means the app shows its best guess as the whole truth.
#[test]
fn the_scan_names_a_settings_file_it_cannot_read() {
    use std::os::unix::fs::PermissionsExt;
    for (text, mode) in [(&CLAUDE_OFF[..20], 0o644), (CLAUDE_OFF, 0o000)] {
        let (home, _, rt) = home_with_projects("agent_settings_unread", false);
        write_in(&home, "work/.git/HEAD", "ref: refs/heads/main\n");
        write_in(&home, "work/.claude/settings.local.json", text);
        let file = home.join("work/.claude/settings.local.json");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();

        let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();

        assert_eq!(inventory.completeness, Completeness::Partial);
        assert_eq!(inventory.unread_roots, std::slice::from_ref(&file));
        let name = file.display().to_string();
        let said = inventory.observations.iter().map(|each| &each.message);
        assert_eq!(said.filter(|message| message.contains(&name)).count(), 1);
        let mut skills = inventory.skills.iter();
        let alpha = skills.find(|skill| skill.name.0 == "alpha").unwrap();
        let said = alpha.exceptions[1].sentence("alpha", "Claude Code");
        let two = home.join("work/two").display().to_string();
        assert!(
            said.contains(&name) && said.contains("does not know whether") && said.contains(&two),
            "{said}"
        );
        let mut copies = inventory.skills.iter().flat_map(|skill| &skill.deployments);
        let own = home.join(".claude/skills/alpha");
        let global = AgentOffRequest {
            deployment_id: copies.find(|copy| copy.path == own).unwrap().id.clone(),
            agent: AgentId::from(AgentId::CLAUDE_CODE),
        };
        let check = turn_off_check(&rt, &ctx(), &global).unwrap();
        let by: Vec<_> = (check.exceptions.iter())
            .map(|by| (by.unread, &by.file))
            .collect();
        assert_eq!(by, [(true, &Some(file))], "{check:?}");
        let off = agent_writes::turn_off(&rt, &ctx(), &request("claude-code")).unwrap();
        assert_eq!(off.warnings.len(), 1, "{off:?}");
        let said = &off.warnings[0];
        assert!(
            said.contains(&name) && said.contains("does not know what Claude Code does"),
            "{said}"
        );
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Flow: a person works in a linked worktree with the app open, and edits a
/// settings file that no folder the app watches holds, then takes it back.
/// Expectation: what the last scan looked at tells that something changed, both
/// times, and before and after them that nothing did.
/// A failure means the app shows the old state, or scans every two seconds.
#[test]
fn a_scan_remembers_each_place_where_an_edit_can_turn_a_skill_off() {
    let (home, one, rt) = home_with_projects("agent_settings_seen", false);
    write_in(&home, "work/main/.git/worktrees/one/commondir", "../..");
    write_in(&one, ".git", "gitdir: ../main/.git/worktrees/one");
    std::fs::create_dir_all(one.join(".opencode/agent/team")).unwrap();
    std::fs::create_dir_all(home.join("work/two/.opencode")).unwrap();
    // A link to a file that a person keeps with their dotfiles.
    write_in(&home, "dotfiles/opencode.json", "{}");
    std::os::unix::fs::symlink("dotfiles/opencode.json", home.join("opencode.json")).unwrap();
    let mut roots = WatchedRoots::default();
    let mut scan = || {
        roots.settings = Some(SettingsSeen::default());
        roots.scan(&rt, &ctx(), None).unwrap();
        let seen = roots.settings.take().unwrap();
        assert_eq!(seen.changed(&RealFs), None);
        seen
    };
    for (file, text) in [
        ("work/main/.claude/settings.local.json", CLAUDE_OFF),
        ("work/opencode.json", OPENCODE_ALLOWS),
        ("dotfiles/opencode.json", OPENCODE_ALLOWS),
        (".opencode/opencode.json", OPENCODE_ALLOWS),
        ("work/one/.opencode/agent/plan.md", "Plan."),
        ("work/one/.opencode/agent/team/lead.md", "Lead."),
        ("work/two/.opencode/agent/plan.md", "Plan."),
    ] {
        let seen = scan();
        write_in(&home, file, text);
        assert!(seen.changed(&RealFs).is_some(), "{file}: written");
        let seen = scan();
        write_in(&home, file, "");
        assert!(seen.changed(&RealFs).is_some(), "{file}: emptied");
    }
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a person works in a repository that holds no skill, in a folder of
/// it and in a worktree, and one settings file is there.
/// Expectation: each of these places counts as a project when an agent reads
/// a setting there about skills or about one of `OpenCode`'s agents, also from
/// a folder above, and not for other settings or for the home's own files. What
/// the search looked at before tells that the file is new.
/// A failure means a turn-off says "off" for a repository that has it on, or
/// the list of projects fills up with ones that have nothing to show.
#[test]
fn a_repo_without_skills_counts_only_for_a_setting_about_them() {
    let on = r#"{"permission":{"skill":{"alpha":"allow"}}}"#;
    let (open, claude) = ("repo/opencode.json", "repo/.claude/settings.local.json");
    // The file, its text, and the folders of `repo` and its worktree that count.
    let cases: [(&str, &str, &[&str]); 8] = [
        (open, r#"{"model":"x"}"#, &[]),
        // It turns on again an agent that the user's own file disables.
        (
            open,
            r#"{"agent":{"build":{"color":"red"}}}"#,
            &["repo", "repo/pkg"],
        ),
        // A new agent, which the user's own rules may not cover.
        (
            open,
            r#"{"agent":{"mine":{"color":"red"}}}"#,
            &["repo", "repo/pkg"],
        ),
        ("repo/.opencode/agent/mine.md", "Hi", &["repo", "repo/pkg"]),
        // A person works in `pkg`, and the setting is at the top.
        (open, on, &["repo", "repo/pkg"]),
        // A file that is cut off may hold such a setting too.
        (open, &on[..20], &["repo", "repo/pkg"]),
        // Claude Code reads the main checkout's file in a worktree too.
        (claude, CLAUDE_ON, &["repo", "repo/pkg", "worktree"]),
        // What counts in the whole home is no setting of a project.
        ("opencode.json", on, &[]),
    ];
    for (file, text, expected) in cases {
        let home = unique_temp_dir("agent_settings_no_skills");
        let folders = ["repo", "repo/pkg", "worktree"].map(|folder| home.join(folder));
        for folder in &folders {
            std::fs::create_dir_all(folder).unwrap();
        }
        write_in(&home, "repo/.git/worktrees/w/commondir", "../..");
        write_in(&home, "worktree/.git", "gitdir: ../repo/.git/worktrees/w");
        let known = folders.map(|folder| format!("[projects.{folder:?}]\ntrusted = true\n"));
        write_in(&home, ".codex/config.toml", &known.concat());
        let mut seen = SettingsSeen::default();
        discover_skill_projects_looking(&home, &mut |path| seen.look(&RealFs, path));
        assert_eq!(seen.changed(&RealFs), None, "{file}");
        write_in(&home, file, text);
        assert!(seen.changed(&RealFs).is_some(), "{file}: {text}");

        let expected: Vec<_> = expected.iter().map(|folder| home.join(folder)).collect();
        assert_eq!(discover_skill_projects(&home), expected, "{file}: {text}");
        std::fs::remove_dir_all(&home).ok();
    }
}
