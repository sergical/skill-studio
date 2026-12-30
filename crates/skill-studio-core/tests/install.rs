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
    InstallFile, InstallLinkMode, InstallMethod, InstallOutcome, InstallRequest, ListEventsRequest,
    RestoreRequest,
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
