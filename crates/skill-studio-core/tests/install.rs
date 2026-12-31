// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so the
// same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for `ops::install` and `ops::install_preferences`.
//!
//! Follows `park_and_unpark.rs`'s pattern: `skill-studio-host`'s real
//! adapters, since `Copy`'s stage/swap and `Dotagents`/`SkillsSh`'s CLI
//! invocation both write real bytes a fake filesystem can't stand in for.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use skill_studio_core::dto::{
    InstallFile, InstallHarnessResult, InstallLinkMode, InstallMethod, InstallOutcome,
    InstallRequest, ListEventsRequest, RestoreRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{AgentId, RootScope, SkillName};
use skill_studio_core::ops;
use skill_studio_core::ports::{
    CancelToken, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";

/// Stands in for `npx skills add <source> ...` / `npx -y @sentry/dotagents
/// add <source> ...`: writes a minimal `SKILL.md` under
/// `<cwd or home>/.agents/skills/<skill>` on the real filesystem, the same
/// shape the real CLI leaves. Named by parsing the `--skill`/`--name` flag
/// out of argv (per F3, neither builder puts the skill name last), and
/// falls back to `home` for the process cwd, since a global-scope install
/// (either method) never sets one - a project scope sets the process cwd to
/// the project directory itself for both `Dotagents` and `SkillsSh`; neither
/// CLI has a `--project`/`--cwd` flag that carries the target instead.
///
/// R3: when argv carries `--agent claude-code`, also creates
/// `<cwd or home>/.claude/skills/<skill>` as a real symlink into the
/// universal dir it just wrote - the same double-write the real `npx
/// skills add ... --agent claude-code` makes, which `link_claude_code`
/// must tolerate instead of failing on `EEXIST`.
///
/// R5: records every call's argv and cwd (`recorded`), so a test can assert
/// the exact shape `cli_args_and_cwd` built without duplicating its own
/// logic to predict it.
struct FakeNpxSpawner {
    home: PathBuf,
    recorded: Mutex<Vec<(Vec<String>, Option<PathBuf>)>>,
}

impl FakeNpxSpawner {
    fn new(home: PathBuf) -> Self {
        FakeNpxSpawner {
            home,
            recorded: Mutex::new(Vec::new()),
        }
    }
}

impl ProcessSpawner for FakeNpxSpawner {
    fn run(
        &self,
        spec: &ProcessSpec,
        _cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        assert_eq!(spec.program, "npx");
        self.recorded
            .lock()
            .unwrap()
            .push((spec.args.clone(), spec.cwd.clone()));
        let skill = spec
            .args
            .iter()
            .position(|a| a == "--skill" || a == "--name")
            .and_then(|i| spec.args.get(i + 1))
            .expect("--skill or --name flag with a value")
            .clone();
        let cwd = spec.cwd.clone().unwrap_or_else(|| self.home.clone());
        // The real CLI copies into the one folder when every `--agent` shares
        // it (`uniqueDirs.size <= 1`), and writes no shared copy.
        let agent_folders: std::collections::BTreeSet<&str> = spec
            .args
            .windows(2)
            .filter(|w| w[0] == "--agent")
            .map(|w| match w[1].as_str() {
                "claude-code" => ".claude/skills",
                _ => UNIVERSAL_ROOT_RELATIVE,
            })
            .collect();
        let single_folder = agent_folders.len() == 1;
        let dir = match agent_folders.iter().next() {
            Some(folder) if single_folder => cwd.join(folder).join(&skill),
            _ => cwd.join(UNIVERSAL_ROOT_RELATIVE).join(&skill),
        };
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {skill}\ndescription: installed by a fake CLI\n---\nBody.\n"),
        )
        .unwrap();
        if spec.args.iter().any(|a| a == "@sentry/dotagents") {
            let source = &spec.args[spec.args.iter().position(|a| a == "add").unwrap() + 1];
            let agents = cwd.join(".agents");
            let manifest = agents.join("agents.toml");
            if std::fs::read_to_string(&manifest)
                .unwrap_or_default()
                .contains("name = \"*\"")
            {
                let other = agents.join("skills/handwritten");
                std::fs::create_dir_all(&other).unwrap();
                std::fs::write(other.join("SKILL.md"), "From the wildcard source").unwrap();
            }
            std::fs::write(
                manifest,
                format!("[[skills]]\nname = {skill:?}\nsource = {source:?}\n"),
            )
            .unwrap();
            std::fs::write(
                agents.join("agents.lock"),
                format!("[skills.{skill}]\nsource = {source:?}\nresolved_commit = \"abc\"\n"),
            )
            .unwrap();
        }
        let has_claude_code_agent = spec
            .args
            .windows(2)
            .any(|w| w[0] == "--agent" && w[1] == "claude-code");
        if has_claude_code_agent && !single_folder {
            let claude_dir = cwd.join(".claude").join("skills");
            std::fs::create_dir_all(&claude_dir).unwrap();
            let link_path = claude_dir.join(&skill);
            if std::fs::symlink_metadata(&link_path).is_err() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&dir, &link_path).unwrap();
            }
        }
        Ok(ProcessOutput {
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        })
    }
}

fn runtime_with(
    home: &std::path::Path,
    fs: Arc<dyn skill_studio_core::ports::ScopeFs>,
    spawner: Option<Arc<dyn ProcessSpawner>>,
) -> Runtime {
    runtime_in(&RuntimeScope::fixture(home), home, fs, spawner)
}

fn runtime_in(
    scope: &RuntimeScope,
    home: &std::path::Path,
    fs: Arc<dyn skill_studio_core::ports::ScopeFs>,
    spawner: Option<Arc<dyn ProcessSpawner>>,
) -> Runtime {
    let history_root = home.join(".history");
    let db_path = history_root.join("events.sqlite3");
    let ports = Ports {
        fs,
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(db_path)),
        sink: Arc::new(RecordingSink::default()),
        spawner,
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),

        telemetry: std::sync::Arc::new(skill_studio_core::ports::NoopTelemetry),

        scan_memo: None,
        codex_reload: None,
    };
    Runtime::new(scope, ports).unwrap()
}

fn runtime_for(home: &std::path::Path) -> Runtime {
    runtime_with(
        home,
        Arc::new(RealFs::new()),
        Some(Arc::new(FakeNpxSpawner::new(home.to_path_buf()))),
    )
}

/// Today's default set: the shared folder plus a Claude Code link.
fn universal_and_claude() -> Vec<AgentId> {
    vec![
        AgentId::from("universal"),
        AgentId::from(AgentId::CLAUDE_CODE),
    ]
}

fn copy_request(skill: &str) -> InstallRequest {
    InstallRequest {
        skill: SkillName(skill.to_string()),
        method: InstallMethod::Copy,
        scope: RootScope::Global,
        harnesses: universal_and_claude(),
        files: vec![InstallFile {
            relative_path: PathBuf::from("SKILL.md"),
            contents: format!("---\nname: {skill}\ndescription: a copied skill\n---\nBody.\n")
                .into_bytes(),
            mode: None,
        }],
        source: None,
        trust_identity: None,
        trust_confirmed: false,
        allow_reported_source: false,
        save_as_preference: true,
        link_mode: InstallLinkMode::Link,
        destination: skill_studio_core::identity::SkillDestination::Universal,
    }
}

fn cli_request(skill: &str, method: InstallMethod) -> InstallRequest {
    InstallRequest {
        skill: SkillName(skill.to_string()),
        method,
        scope: RootScope::Global,
        harnesses: universal_and_claude(),
        files: Vec::new(),
        source: Some(skill.to_string()),
        trust_identity: None,
        // F5: a `Dotagents` install's trust identity always comes from
        // `source` itself, so this must set `trust_confirmed` for it to
        // pass the gate - `trust_identity` staying `None` no longer skips
        // the gate for `Dotagents` the way it still does for the other
        // methods.
        trust_confirmed: method == InstallMethod::Dotagents,
        allow_reported_source: false,
        save_as_preference: true,
        link_mode: InstallLinkMode::Link,
        destination: skill_studio_core::identity::SkillDestination::Universal,
    }
}

/// `install_untrusted_dotagents_source_returns_needs_trust_or_names_the_bytes_it_wrote`
/// (F5): an unconfirmed `Dotagents` install of a source this scope has never
/// trusted returns `NeedsTrust` and writes nothing - not even the registry's
/// `trusted_dotagents_sources` list, since nothing was confirmed.
#[test]
fn install_untrusted_dotagents_source_returns_needs_trust_or_names_the_bytes_it_wrote() {
    let home = unique_temp_dir("install_untrusted_dotagents");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let mut req = cli_request("epsilon", InstallMethod::Dotagents);
    req.trust_confirmed = false;

    let outcome = ops::install(&rt, &ctx(), &req).unwrap();
    let InstallOutcome::NeedsTrust { identity } = outcome else {
        panic!("expected NeedsTrust for an unconfirmed dotagents source");
    };
    assert_eq!(identity, "epsilon");

    let deployment = home.join(UNIVERSAL_ROOT_RELATIVE).join("epsilon");
    assert!(
        !deployment.exists(),
        "NeedsTrust must not write the skill's bytes: {deployment:?}"
    );
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    assert!(
        events.is_empty(),
        "NeedsTrust must not record a journal row"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// `install_confirmed_dotagents_source_records_trust_and_installs_or_names_the_missing_write`
/// (F5): a confirmed `Dotagents` install both records the source as trusted
/// and installs it; a second, unconfirmed install of the same source then
/// succeeds too, since the first call already recorded it as trusted.
#[test]
fn install_confirmed_dotagents_source_records_trust_and_installs_or_names_the_missing_write() {
    let home = unique_temp_dir("install_confirmed_dotagents");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let mut req = cli_request("zeta", InstallMethod::Dotagents);
    req.trust_confirmed = true;

    let outcome = ops::install(&rt, &ctx(), &req).unwrap();
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));

    let mut second = cli_request("zeta-again", InstallMethod::Dotagents);
    second.source = Some("zeta".to_string());
    second.trust_confirmed = false;
    let second_outcome = ops::install(&rt, &ctx(), &second).unwrap();
    assert!(
        matches!(second_outcome, InstallOutcome::Installed { .. }),
        "a source already trusted must not need re-confirmation"
    );

    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn adding_one_dotagents_skill_keeps_my_handwritten_skill_and_undo_keeps_later_additions() {
    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join(".agents");
    let own = agents.join("skills/handwritten/SKILL.md");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "My notes").unwrap();
    let wildcard = "[[skills]]\nname = \"*\"\nsource = \"other/pack\"\n";
    let manifest = agents.join("agents.toml");
    std::fs::write(&manifest, wildcard).unwrap();
    let rt = runtime_for(home.path());
    let add = |name: &str| {
        ops::install(&rt, &ctx(), &cli_request(name, InstallMethod::Dotagents)).unwrap()
    };
    let InstallOutcome::Installed { event_id, .. } = add("first") else {
        panic!("expected an install")
    };
    assert_eq!(std::fs::read_to_string(&own).unwrap(), "My notes");
    assert!(matches!(add("second"), InstallOutcome::Installed { .. }));
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id,
            force: false,
        },
    )
    .unwrap();
    assert!(!agents.join("skills/first").exists());
    assert!(agents.join("skills/second/SKILL.md").is_file());
    assert!(std::fs::read_to_string(manifest)
        .unwrap()
        .starts_with(wildcard));
    for file in ["agents.toml", "agents.lock"] {
        let text = std::fs::read_to_string(agents.join(file)).unwrap();
        assert!(
            !text.contains("first") && text.contains("second") && !text.contains("handwritten"),
            "{text}"
        );
    }
}

/// `install_for_a_harness_folder_linked_out_of_the_scope_is_refused_before_its_journal_row_or_names_the_write`:
/// with `~/.pi` a link to a folder outside the scope, a Link install for
/// Claude Code and pi is refused before it records a row or writes a byte.
/// Fails when the refusal comes only after the shared copy was written.
#[test]
fn install_for_a_harness_folder_linked_out_of_the_scope_is_refused_before_its_journal_row_or_names_the_write(
) {
    let home = unique_temp_dir("install_pi_linked_out");
    let outside = unique_temp_dir("install_pi_linked_out_target");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(outside.join("agent/skills")).unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".pi")).unwrap();
    let rt = runtime_for(&home);
    let req = harness_set_request(
        "upsilon",
        &[AgentId::CLAUDE_CODE, AgentId::PI],
        InstallLinkMode::Link,
    );

    let err = ops::install(&rt, &ctx(), &req).unwrap_err();

    assert_eq!(err.code, skill_studio_core::ErrorCode::InvalidRequest);
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    assert!(
        events.is_empty(),
        "no journal row may be recorded: {events:?}"
    );
    assert!(
        !home.join(UNIVERSAL_ROOT_RELATIVE).join("upsilon").exists(),
        "no shared copy may be written"
    );

    std::fs::remove_dir_all(&home).ok();
    std::fs::remove_dir_all(&outside).ok();
}

/// Flow: the user adds `core-*`, which the skills CLI takes for every skill that matches, or a
/// name the CLI gives another folder. Fails if the CLI runs: it would overwrite folders, such as
/// an edited `core-review`, that nothing checked or backed up.
#[test]
fn skills_sh_install_refuses_a_name_that_is_not_the_folder_the_cli_writes() {
    let home = unique_temp_dir("install_skills_sh_pattern");
    std::fs::create_dir_all(&home).unwrap();
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner.clone()));
    for name in ["core-*", "日本語 スキル"] {
        let err = ops::install(&rt, &ctx(), &cli_request(name, InstallMethod::SkillsSh))
            .expect_err("must be refused");
        assert!(err.message.contains(name), "{err}");
    }
    for source in [
        "acme/pack@core-*",
        "github:acme/pack@core-review",
        "acme/pack#main@core-%2A",
        "https://github.com/acme/pack#@core-review",
    ] {
        let mut req = cli_request("core-test", InstallMethod::SkillsSh);
        req.source = Some(source.to_string());
        let err = ops::install(&rt, &ctx(), &req).expect_err(source);
        assert!(err.message.contains("source address"), "{source}: {err}");
    }
    for (mine, asked) in [("review", "Review"), ("core_-test", "core-test")] {
        let mine = home.join(".agents/skills").join(mine).join("SKILL.md");
        std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
        std::fs::write(&mine, "my own copy").unwrap();
        ops::install(&rt, &ctx(), &cli_request(asked, InstallMethod::SkillsSh)).expect_err(asked);
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "my own copy");
    }
    assert!(spawner.recorded.lock().unwrap().is_empty());
    std::fs::remove_dir_all(&home).ok();
}

#[derive(Clone, Copy, PartialEq)]
enum AfterTheWrite {
    ToolFails,
    KilledBeforeTheLock,
    Killed,
}

/// Writes what the real CLI writes for each `--skill`: the pack's folder, a link, a lock row.
struct PackNamesSpawner(PathBuf, AfterTheWrite);
impl ProcessSpawner for PackNamesSpawner {
    fn run(
        &self,
        spec: &ProcessSpec,
        _cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        let lock_path = self.0.join(".agents/.skill-lock.json");
        let mut lock: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap();
        for flag in spec.args.windows(2).filter(|w| w[0] == "--skill") {
            let folder = match flag[1].as_str() {
                "Review" => "review",
                _ => "core_test",
            };
            let shared = self.0.join(UNIVERSAL_ROOT_RELATIVE).join(folder);
            std::fs::create_dir_all(&shared).unwrap();
            std::fs::write(
                shared.join("SKILL.md"),
                format!("---\nname: {folder}\n---\n"),
            )
            .unwrap();
            let claude = self.0.join(".claude/skills");
            std::fs::create_dir_all(&claude).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&shared, claude.join(folder)).unwrap();
            lock["skills"][folder] = serde_json::json!({ "source": "acme/pack" });
        }
        assert!(self.1 != AfterTheWrite::KilledBeforeTheLock, "killed here");
        std::fs::write(&lock_path, lock.to_string()).unwrap();
        assert!(self.1 != AfterTheWrite::Killed, "killed here");
        Ok(ProcessOutput {
            status: Some(i32::from(self.1 == AfterTheWrite::ToolFails)),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        })
    }
}

/// Flow: the user has their own `code-review` and adds `review` and `alpha` from a website whose
/// index lists the skill `review` as `code-review`. Fails if the add replaces their folder, or if
/// Undo leaves something that the add wrote.
#[test]
fn skills_sh_install_from_a_website_keeps_my_folder_that_its_index_names() {
    /// Writes the folder that the real CLI writes for a website: the index's name, or `--rename`,
    /// which it takes for one skill only.
    struct WebsiteSpawner(PathBuf);
    impl ProcessSpawner for WebsiteSpawner {
        fn run(
            &self,
            spec: &ProcessSpec,
            _cancel: &dyn CancelToken,
        ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
            let values = |flag: &str| -> Vec<&String> {
                let pairs = spec.args.windows(2).filter(|w| w[0] == flag);
                pairs.map(|w| &w[1]).collect()
            };
            let (skills, rename) = (values("--skill"), values("--rename"));
            let refused = !rename.is_empty() && skills.len() != 1;
            for skill in skills.iter().filter(|_| !refused) {
                let index_name = match skill.as_str() {
                    "review" => "code-review",
                    other => other,
                };
                let folder = rename.first().map_or(index_name, |name| name.as_str());
                let folder = self.0.join(UNIVERSAL_ROOT_RELATIVE).join(folder);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("SKILL.md"), "from the website").unwrap();
            }
            Ok(ProcessOutput {
                status: Some(i32::from(refused)),
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
            })
        }
    }
    for source in [
        "https://skills.example.com",
        "example.com",
        "github:https://skills.example.com",
    ] {
        let home = unique_temp_dir("install_skills_sh_website");
        let mine = home.join(".agents/skills/code-review/SKILL.md");
        std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
        std::fs::write(&mine, "my own copy").unwrap();
        let spawner = Arc::new(WebsiteSpawner(home.clone()));
        let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner));
        let requests = ["review", "alpha"].map(|name| InstallRequest {
            source: Some(source.into()),
            harnesses: vec![],
            ..cli_request(name, InstallMethod::SkillsSh)
        });
        for outcome in ops::install_batch(&rt, &ctx(), &requests) {
            let InstallOutcome::Installed {
                event_id,
                deployment_path,
                ..
            } = outcome.unwrap()
            else {
                panic!("expected Installed");
            };
            assert!(deployment_path.join("SKILL.md").exists(), "{source}");
            let force = false;
            ops::restore_event(&rt, &ctx(), &RestoreRequest { event_id, force }).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "my own copy");
        let left = std::fs::read_dir(home.join(".agents/skills")).unwrap();
        assert_eq!(left.count(), 1, "Undo leaves only my own folder");
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Undo of an add that stopped after the tool wrote its files asks first, because the user can
/// have made them, then removes the folder, the agent's link and the lock row. Undo of that Undo
/// puts them back. Fails if Undo says it worked and leaves one of them.
#[cfg(unix)]
#[test]
fn undo_of_a_stopped_skills_sh_add_asks_then_removes_all_it_wrote_and_can_put_it_back() {
    for (asked, folder, stop) in [
        ("core-test", "core_test", AfterTheWrite::ToolFails),
        ("core-test", "core_test", AfterTheWrite::KilledBeforeTheLock),
        ("core-test", "core_test", AfterTheWrite::Killed),
        ("core_test", "core_test", AfterTheWrite::Killed),
        ("Review", "review", AfterTheWrite::Killed),
    ] {
        let home = unique_temp_dir("install_skills_sh_stopped");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        let lock_path = home.join(".agents/.skill-lock.json");
        let read_lock = || -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap()
        };
        let before = serde_json::json!({
            "version": 3,
            "skills": {
                "core_test": { "source": "acme/pack", "ref": "v1" },
                "Review": { "source": "other/pack" },
            },
        });
        std::fs::write(&lock_path, before.to_string()).unwrap();
        let spawner = Arc::new(PackNamesSpawner(home.clone(), stop));
        let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner));
        let req = InstallRequest {
            source: Some("acme/pack".into()),
            ..cli_request(asked, InstallMethod::SkillsSh)
        };
        let add = std::panic::AssertUnwindSafe(|| ops::install(&rt, &ctx(), &req).is_ok());
        assert!(!std::panic::catch_unwind(add).unwrap_or(false));

        let shared = home.join(UNIVERSAL_ROOT_RELATIVE).join(folder);
        let link = home.join(".claude/skills").join(folder);
        let left = || [&shared, &link].map(|path| std::fs::symlink_metadata(path).is_ok());
        let last_event = || {
            let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
            events[0].id.clone()
        };
        let undo = |event_id: &skill_studio_core::identity::EventId, force| {
            let event_id = event_id.clone();
            ops::restore_event(&rt, &ctx(), &RestoreRequest { event_id, force })
        };
        let after = read_lock();
        let event = last_event();

        let question = undo(&event, false).unwrap_err();
        assert!(question.force_restorable, "{question}");
        assert_eq!(question.path.as_deref(), Some(shared.as_path()));
        assert!(question.message.contains(link.to_str().unwrap()));
        assert_eq!((left(), read_lock()), ([true, true], after.clone()));

        undo(&event, true).unwrap();
        assert_eq!((left(), read_lock()), ([false, false], before));

        undo(&last_event(), false).unwrap();
        assert_eq!((left(), read_lock()), ([true, true], after));
        assert!(link.join("SKILL.md").exists(), "the link reaches the skill");
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Flow: the user adds `core-test` from a pack with `core test` and `core_test`. The CLI takes the
/// name for both and writes both. Fails if one of them, its link or its lock row stays, also when
/// the CLI fails after its writes, or if two exact names cannot be added in one call.
#[cfg(unix)]
#[test]
fn skills_sh_install_of_a_name_that_fits_two_skills_of_the_pack_leaves_nothing_behind() {
    /// Picks the skills of the pack as the real CLI does: the exact name, else all that read alike.
    struct TwoSkillsSpawner {
        home: PathBuf,
        pack: [&'static str; 2],
        status: i32,
    }
    impl ProcessSpawner for TwoSkillsSpawner {
        fn run(
            &self,
            spec: &ProcessSpec,
            _cancel: &dyn CancelToken,
        ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
            let lock_path = self.home.join(".agents/.skill-lock.json");
            let mut lock: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap();
            let claude = self.home.join(".claude/skills");
            std::fs::create_dir_all(&claude).unwrap();
            let read = |name: &str| name.replace([' ', '_'], "-");
            for flag in spec.args.windows(2).filter(|w| w[0] == "--skill") {
                let exact = self.pack.contains(&flag[1].as_str());
                let fits = |name: &&&str| {
                    let alike = !exact && read(name) == read(&flag[1]);
                    alike || **name == flag[1]
                };
                for name in self.pack.iter().filter(fits) {
                    let folder = name.replace(' ', "-");
                    let shared = self.home.join(UNIVERSAL_ROOT_RELATIVE).join(&folder);
                    std::fs::create_dir_all(&shared).unwrap();
                    std::fs::write(shared.join("SKILL.md"), name).unwrap();
                    std::os::unix::fs::symlink(&shared, claude.join(&folder)).unwrap();
                    lock["skills"][name] = serde_json::json!({ "source": "acme/pack" });
                }
            }
            std::fs::write(&lock_path, lock.to_string()).unwrap();
            Ok(ProcessOutput {
                status: Some(self.status),
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
            })
        }
    }
    let two_that_fit = ["core test", "core_test"];
    // `core test` is refused before the CLI runs, so its folder does not count as asked for.
    for (pack, asked, status, works) in [
        (two_that_fit, vec!["core-test"], 0, false),
        (two_that_fit, vec!["core-test"], 1, false),
        (two_that_fit, vec!["core test", "core-test"], 0, false),
        (
            ["core-test", "core_test"],
            vec!["core-test", "core_test"],
            0,
            true,
        ),
    ] {
        let home = unique_temp_dir("install_skills_sh_two_skills");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        let lock_path = home.join(".agents/.skill-lock.json");
        let lock = serde_json::json!({
            "version": 3,
            "skills": { "core_test": { "source": "acme/pack", "ref": "v1" } },
        });
        std::fs::write(&lock_path, lock.to_string()).unwrap();
        let spawner = Arc::new(TwoSkillsSpawner {
            home: home.clone(),
            pack,
            status,
        });
        let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner));
        let requests: Vec<InstallRequest> = asked
            .iter()
            .map(|name| InstallRequest {
                source: Some("acme/pack".into()),
                ..cli_request(name, InstallMethod::SkillsSh)
            })
            .collect();
        let mut refusals = 0;
        for outcome in ops::install_batch(&rt, &ctx(), &requests) {
            assert_eq!(outcome.is_ok(), works, "{asked:?} {status}");
            let named = |e: skill_studio_core::CoreError| e.message.contains("core_test");
            refusals += usize::from(outcome.is_err_and(named));
        }
        let told = usize::from(!works);
        assert_eq!(
            refusals, told,
            "{asked:?} {status}: the user reads which names to use"
        );
        for dir in [UNIVERSAL_ROOT_RELATIVE, ".claude/skills"] {
            let left = std::fs::read_dir(home.join(dir)).unwrap().count();
            assert_eq!(left, if works { 2 } else { 0 }, "{asked:?} {status} {dir}");
        }
        let after: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap();
        assert_eq!(after == lock, !works, "{asked:?} {status}: {after}");
        std::fs::remove_dir_all(&home).ok();
    }
}

/// `install_over_a_non_object_registry_document_fails_before_any_write_or_names_the_wiped_registry`
/// (R7): `<home>/.agents/skill-studio.json` holding `[]` (valid JSON, but
/// not an object) or `{` (not JSON) must fail `read_registry_document`
/// instead of silently downgrading to an empty document, which would wipe
/// `added_folders`, `forks`, and the trust list on the write-back. The read
/// happens before `session.store.record`, so nothing this install would
/// otherwise do - the destination folder, the journal row - must exist
/// afterward either.
#[test]
fn install_over_a_non_object_registry_document_fails_before_any_write_or_names_the_wiped_registry()
{
    for damaged in ["[]", "{"] {
        let home = unique_temp_dir("install_non_object_registry");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        let registry_path = home.join(".agents").join("skill-studio.json");
        std::fs::write(&registry_path, damaged).unwrap();
        let rt = runtime_for(&home);
        let req = copy_request("kappa");

        let err = ops::install(&rt, &ctx(), &req).unwrap_err();
        assert_eq!(err.code, skill_studio_core::ErrorCode::Io, "{damaged}");

        assert_eq!(
            std::fs::read_to_string(&registry_path).unwrap(),
            damaged,
            "a registry document that fails to read must not be rewritten"
        );
        assert!(
            !home.join(UNIVERSAL_ROOT_RELATIVE).join("kappa").exists(),
            "no destination folder may exist when the registry read fails before the first write"
        );
        let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
        assert!(
            events.is_empty(),
            "the registry read happens before session.store.record, so no journal row exists either"
        );

        std::fs::remove_dir_all(&home).ok();
    }
}

/// `install_with_claude_code_under_a_whole_folder_link_to_another_folder_refuses_before_any_write_or_names_the_false_link`:
/// `~/.claude/skills` is a whole-folder link to a folder that is not
/// `~/.agents/skills`. Claude Code reads only that other folder, so an
/// install into the universal root cannot reach it. The install must refuse
/// with a message that names the link, and write nothing - not report
/// Claude Code as linked.
#[test]
fn install_with_claude_code_under_a_whole_folder_link_to_another_folder_refuses_before_any_write_or_names_the_false_link(
) {
    let home = unique_temp_dir("install_claude_whole_folder_link_elsewhere");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(home.join("dotfiles").join("claude-skills")).unwrap();
    std::os::unix::fs::symlink(
        "../dotfiles/claude-skills",
        home.join(".claude").join("skills"),
    )
    .unwrap();
    let rt = runtime_for(&home);

    let result = ops::install(&rt, &ctx(), &copy_request("iota"));

    let err = match result {
        Err(err) => err,
        Ok(outcome) => panic!(
            "install reported {outcome:?} although Claude Code reads another folder through \
             ~/.claude/skills and cannot see ~/.agents/skills/iota"
        ),
    };
    assert_eq!(err.code, skill_studio_core::ErrorCode::InvalidRequest);
    assert!(
        err.message.contains("link to another folder"),
        "the refusal must say the whole-folder link points elsewhere, got: {}",
        err.message
    );
    assert!(
        !home.join(UNIVERSAL_ROOT_RELATIVE).join("iota").exists(),
        "a refused install must not leave the skill folder behind"
    );
    assert!(
        !home
            .join("dotfiles")
            .join("claude-skills")
            .join("iota")
            .exists(),
        "a refused install must not write into the folder the link points at"
    );

    std::fs::remove_dir_all(&home).ok();
}

// ---------------------------------------------------------------------------
// Install for a harness set (`skills` CLI 1.7.0 rules).
// ---------------------------------------------------------------------------

fn harness_set_request(
    skill: &str,
    harnesses: &[&'static str],
    mode: InstallLinkMode,
) -> InstallRequest {
    let mut req = copy_request(skill);
    req.harnesses = harnesses.iter().map(|h| AgentId::from(*h)).collect();
    req.link_mode = mode;
    req.save_as_preference = false;
    req
}

fn harness_results(outcome: InstallOutcome) -> (PathBuf, Vec<InstallHarnessResult>) {
    match outcome {
        InstallOutcome::Installed {
            deployment_path,
            harness_results,
            ..
        } => (deployment_path, harness_results),
        other => panic!("expected Installed, got {other:?}"),
    }
}

/// `install_for_pi_at_project_scope_without_a_pi_folder_skips_pi_and_says_why_or_names_the_folder_it_made`:
/// in a project with no `.pi` folder, a Link install for Claude Code and pi
/// links Claude Code (always made) and skips pi with a plain reason. Fails
/// when `.pi` is created or the skip is not reported.
#[test]
fn install_for_pi_at_project_scope_without_a_pi_folder_skips_pi_and_says_why_or_names_the_folder_it_made(
) {
    let home = unique_temp_dir("install_pi_project_skip");
    let project = home.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let rt = runtime_in(&scope, &home, Arc::new(RealFs::new()), None);
    let mut req = harness_set_request(
        "mu",
        &[AgentId::CLAUDE_CODE, AgentId::PI],
        InstallLinkMode::Link,
    );
    req.scope = RootScope::Project(skill_studio_core::identity::ProjectRef(project.clone()));

    let (_, results) = harness_results(ops::install(&rt, &ctx(), &req).unwrap());

    assert!(
        !project.join(".pi").exists(),
        "no .pi folder may be created"
    );
    assert_eq!(
        results,
        vec![
            InstallHarnessResult::Linked {
                harness: AgentId::from(AgentId::CLAUDE_CODE),
                path: project.join(".claude/skills/mu"),
            },
            InstallHarnessResult::Skipped {
                harness: AgentId::from(AgentId::PI),
                reason: "pi has no .pi folder in this project".to_string(),
            },
        ]
    );

    std::fs::remove_dir_all(&home).ok();
}

/// `copy_mode_install_for_pi_at_project_scope_without_a_pi_folder_skips_pi_or_names_the_folder_it_made`:
/// the missing-folder skip does not depend on the mode. A Copy install for
/// Claude Code and pi in a project with no `.pi` folder copies for Claude
/// Code and skips pi. Fails when Copy mode creates `.pi/skills`.
#[test]
fn copy_mode_install_for_pi_at_project_scope_without_a_pi_folder_skips_pi_or_names_the_folder_it_made(
) {
    let home = unique_temp_dir("install_pi_project_copy_skip");
    let project = home.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let rt = runtime_in(&scope, &home, Arc::new(RealFs::new()), None);
    let mut req = harness_set_request(
        "mu",
        &[AgentId::CLAUDE_CODE, AgentId::PI],
        InstallLinkMode::Copy,
    );
    req.scope = RootScope::Project(skill_studio_core::identity::ProjectRef(project.clone()));

    let (_, results) = harness_results(ops::install(&rt, &ctx(), &req).unwrap());

    assert!(
        !project.join(".pi").exists(),
        "Copy mode may not create a .pi folder either"
    );
    assert_eq!(
        results,
        vec![
            InstallHarnessResult::Copied {
                harness: AgentId::from(AgentId::CLAUDE_CODE),
                path: project.join(".claude/skills/mu"),
                link_failed: false,
            },
            InstallHarnessResult::Skipped {
                harness: AgentId::from(AgentId::PI),
                reason: "pi has no .pi folder in this project".to_string(),
            },
        ]
    );

    std::fs::remove_dir_all(&home).ok();
}

/// `copy_install_keeps_each_source_files_mode_or_names_the_file_that_lost_its_bits`:
/// Flow: a global Copy install carries `scripts/run.sh` (0o755) and
/// `SKILL.md` (0o640). Expectation: the deployed script is still 0o755 and
/// `SKILL.md` keeps 0o640. A failure here means the copy wrote bytes with the
/// process default mode, so an installed script is no longer executable.
#[cfg(unix)]
#[test]
fn copy_install_keeps_each_source_files_mode_or_names_the_file_that_lost_its_bits() {
    use std::os::unix::fs::PermissionsExt;

    let home = unique_temp_dir("install_copy_keeps_modes");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let mut req = copy_request("modes");
    req.files[0].mode = Some(0o640);
    req.files.push(InstallFile {
        relative_path: PathBuf::from("scripts/run.sh"),
        contents: b"#!/bin/sh\necho hi\n".to_vec(),
        mode: Some(0o755),
    });

    ops::install(&rt, &ctx(), &req).unwrap();

    let deployed = home.join(UNIVERSAL_ROOT_RELATIVE).join("modes");
    let mode_of = |relative: &str| {
        std::fs::metadata(deployed.join(relative))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode_of("scripts/run.sh"), 0o755, "the script lost its bits");
    assert_eq!(mode_of("SKILL.md"), 0o640, "a plain file lost its own mode");

    std::fs::remove_dir_all(&home).ok();
}

// ---------------------------------------------------------------------------
// `destination: PerHarness`: a real folder in each chosen harness's own
// skills folder, and nothing in the shared folder.
// ---------------------------------------------------------------------------

fn per_harness_request(skill: &str, harnesses: &[&'static str]) -> InstallRequest {
    let mut req = harness_set_request(skill, harnesses, InstallLinkMode::Copy);
    req.destination = skill_studio_core::identity::SkillDestination::PerHarness;
    req
}

/// `per_harness_install_with_a_cli_method_is_refused_or_writes_the_shared_folder_anyway`:
/// skills.sh and dotagents always write `.agents/skills`, so a per-harness
/// request for either is an invalid request and writes nothing. Fails when it
/// installs, since the user asked for no shared copy.
#[test]
fn per_harness_install_with_a_cli_method_is_refused_or_writes_the_shared_folder_anyway() {
    let home = unique_temp_dir("install_per_harness_cli_method");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let mut req = per_harness_request("tau", &[AgentId::CODEX]);
    req.method = InstallMethod::SkillsSh;
    req.source = Some("owner/repo".to_string());

    let err = ops::install(&rt, &ctx(), &req).unwrap_err();

    assert_eq!(
        err.code,
        skill_studio_core::error::ErrorCode::InvalidRequest
    );
    assert!(std::fs::read_dir(home.join(UNIVERSAL_ROOT_RELATIVE)).is_err());

    std::fs::remove_dir_all(&home).ok();
}
