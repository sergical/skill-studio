#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk tests for `pack_add`, `pack_update`, and `pack_remove`: each
//! plans first, and a real run hands each skill to the per-skill op.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use skill_studio_core::dto::RestoreRequest;
use skill_studio_core::dto::{InstallLinkMode, InstallMethod, InstallRequest, ListEventsRequest};
use skill_studio_core::frontmatter::InvocationPolicy;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{
    AgentId, CorrelationId, ProjectRef, RootScope, SkillDestination, SkillName,
};
use skill_studio_core::install_tools;
use skill_studio_core::ops_fork::{ForkRemote, ForkRevision, ForkTree};
use skill_studio_core::ops_invocation::{self, InvocationRequest};
use skill_studio_core::pack::{
    skills_cli_folder_hash, PackRemote, RemoteError, RemotePack, RemoteSkill,
};
use skill_studio_core::pack::{PackShowRequest, RemoteState};
use skill_studio_core::pack_action::{
    PackActionReport, PackAddRequest, PackRemoveRequest, PackStepState, PackSwitchSourceRequest,
    PackUpdateRequest, EDITED,
};
use skill_studio_core::ports::{
    CancelToken, OpContext, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, FakeToolLookup, RecordingSink};
use skill_studio_core::tree_hash::tree_hash_ignoring_junk;
use skill_studio_core::{ops, ErrorCode, OpStatus, Outcome};
use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const EDITED_TREE: &str = "0000000000000000000000000000000000000000";

/// Stands in for `npx skills`: `add` writes the skill, `remove` deletes each
/// skill it names and its lock row, except one told to stay, and an update adds a line to each skill it names or, when
/// told, finds nothing new or exits 1.
struct FakeSkillsCli {
    home: PathBuf,
    calls: Mutex<Vec<Vec<String>>>,
    fail_updates: AtomicBool,
    nothing_new: AtomicBool,
    fail_dotagents_install: AtomicBool,
    /// `remove` leaves this skill and still exits 0, as the real CLI does.
    keep_on_remove: Mutex<Option<&'static str>>,
    /// `remove` deletes only the Cursor copies, then the app dies.
    die_in_remove: AtomicBool,
    /// When set, `add` exits 1 and prints this skills diagnostic code.
    fail_auth: Mutex<Option<&'static str>>,
    /// When set, `add` also moves the skill's lock row to the added source,
    /// as the real CLI does over an existing install.
    lock_on_add: AtomicBool,
    /// When set, the next call appends a line to this file first, as a person
    /// who saves an edit while the tool runs.
    edit_during_call: Mutex<Option<PathBuf>>,
    /// The folders where `node --version` prints a version too old for the
    /// skills CLI. These runs are not in `calls`.
    old_node_in: Vec<PathBuf>,
}

impl FakeSkillsCli {
    fn new(home: &Path) -> Arc<Self> {
        Self::with_old_node_in(home, &[])
    }

    fn with_old_node_in(home: &Path, folders: &[&Path]) -> Arc<Self> {
        Arc::new(FakeSkillsCli {
            old_node_in: folders.iter().map(|folder| folder.to_path_buf()).collect(),
            home: home.to_path_buf(),
            calls: Mutex::new(Vec::new()),
            fail_updates: AtomicBool::new(false),
            nothing_new: AtomicBool::new(false),
            fail_dotagents_install: AtomicBool::new(false),
            keep_on_remove: Mutex::new(None),
            die_in_remove: AtomicBool::new(false),
            fail_auth: Mutex::new(None),
            lock_on_add: AtomicBool::new(false),
            edit_during_call: Mutex::new(None),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl ProcessSpawner for FakeSkillsCli {
    fn run(
        &self,
        spec: &ProcessSpec,
        _cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        if spec.args == ["--version"] {
            let is_old = spec
                .cwd
                .as_ref()
                .is_some_and(|cwd| self.old_node_in.contains(cwd));
            let version = if is_old { "v22.19.0" } else { "v22.20.0" };
            return Ok(ProcessOutput {
                status: Some(0),
                stdout: format!("{version}\n"),
                stderr: String::new(),
                timed_out: false,
            });
        }
        self.calls.lock().unwrap().push(spec.args.clone());
        if let Some(file) = self.edit_during_call.lock().unwrap().take() {
            let body = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, body + "Mine.\n").unwrap();
        }
        let after = |flag: &str| {
            let at = spec.args.iter().position(|a| a == flag)?;
            spec.args.get(at + 1).cloned()
        };
        let cwd = spec.cwd.clone().unwrap_or_else(|| self.home.clone());
        let mut status = 0;
        if let Some(code) = *self.fail_auth.lock().unwrap() {
            // skills@1.12.2 prints its diagnostic code on stdout.
            return Ok(ProcessOutput {
                status: Some(1),
                stdout: format!("Failed to clone repository\n[{code}] Access denied.\n"),
                stderr: String::new(),
                timed_out: false,
            });
        }
        let named: Vec<String> = spec
            .args
            .windows(2)
            .filter(|w| w[0] == "--skill")
            .map(|w| w[1].clone())
            .collect();
        if !named.is_empty() {
            for skill in &named {
                write_skill(&cwd, skill);
                if let (true, Some(source)) =
                    (self.lock_on_add.load(Ordering::SeqCst), after("add"))
                {
                    set_lock_source(&cwd, skill, &source);
                }
            }
        } else if self.die_in_remove.load(Ordering::SeqCst) {
            for copy in std::fs::read_dir(cwd.join(".continue/skills")).unwrap() {
                std::fs::remove_dir_all(copy.unwrap().path()).unwrap();
            }
            panic!("the app died");
        } else if after("remove").is_some() {
            let kept = *self.keep_on_remove.lock().unwrap();
            let lock = cwd.join(".agents/.skill-lock.json");
            let mut doc: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
            let named = spec.args.iter().skip_while(|arg| *arg != "remove").skip(1);
            for skill in named.filter(|arg| !arg.starts_with("--")) {
                if kept != Some(skill) {
                    std::fs::remove_dir_all(cwd.join(".agents/skills").join(skill)).unwrap();
                    doc["skills"].as_object_mut().unwrap().shift_remove(skill);
                }
            }
            std::fs::write(&lock, serde_json::to_vec(&doc).unwrap()).unwrap();
        } else if self.fail_updates.load(Ordering::SeqCst)
            || (self.fail_dotagents_install.load(Ordering::SeqCst)
                && spec
                    .args
                    .iter()
                    .any(|arg| arg.starts_with("@sentry/dotagents")))
        {
            status = 1;
        } else if !self.nothing_new.load(Ordering::SeqCst) {
            for skill in spec.args.iter().skip_while(|arg| *arg != "update") {
                let file = cwd.join(".agents/skills").join(skill).join("SKILL.md");
                if let Ok(body) = std::fs::read_to_string(&file) {
                    std::fs::write(&file, body + "New upstream line.\n").unwrap();
                }
            }
        }
        Ok(ProcessOutput {
            status: Some(status),
            stdout: String::new(),
            stderr: if status == 0 { "" } else { "update failed" }.to_string(),
            timed_out: false,
        })
    }
}

struct FakeRemote(Vec<&'static str>);

struct FailingRemote(RemoteError);

impl PackRemote for FailingRemote {
    fn fetch(
        &self,
        _: &str,
        _: Option<&str>,
        _: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        Err(self.0.clone())
    }
}

impl PackRemote for FakeRemote {
    fn fetch(
        &self,
        url: &str,
        _: Option<&str>,
        _: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        assert_eq!(url, "https://github.com/owner/pack.git");
        Ok(RemotePack {
            commit: "abc".to_string(),
            skills: self
                .0
                .iter()
                .map(|name| RemoteSkill {
                    dir: format!("skills/{name}"),
                    name: (*name).to_string(),
                    tree_hash: String::new(),
                    folder_hash: String::new(),
                })
                .collect(),
            subagents: Vec::new(),
        })
    }
}

fn write_skill(root: &Path, skill: &str) {
    let dir = root.join(".agents/skills").join(skill);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {skill}\ndescription: A pack skill.\n---\nBody.\n"),
    )
    .unwrap();
}

/// Installs `skill` as `npx skills add owner/pack` would leave it. A 40-char
/// `hash` that is not the folder's tree marks it edited; a short one leaves
/// the edit state unknown.
fn installed_from_pack(home: &Path, skill: &str, hash: &str) {
    write_skill(home, skill);
    let lock = home.join(".agents/.skill-lock.json");
    let mut doc: serde_json::Value = std::fs::read(&lock)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({"version": 3, "skills": {}}));
    doc["skills"][skill] = serde_json::json!({
        "source": "owner/pack",
        "sourceType": "github",
        "sourceUrl": "https://github.com/owner/pack.git",
        "skillPath": format!("skills/{skill}/SKILL.md"),
        "skillFolderHash": hash,
        "installedAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-01T00:00:00Z",
    });
    std::fs::write(&lock, serde_json::to_vec(&doc).unwrap()).unwrap();
}

/// Marks `skill`'s lock row as an install by copy: an update then rewrites
/// each agent's real copy too. Without the mark it writes the shared copy alone.
fn installed_by_copy(home: &Path, skill: &str) {
    let lock = home.join(".agents/.skill-lock.json");
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
    doc["skills"][skill]["installMode"] = "copy".into();
    std::fs::write(&lock, doc.to_string()).unwrap();
}

/// A source whose installed commit has each skill as [`write_skill`] writes it.
struct PublishedSkills;

impl ForkRemote for PublishedSkills {
    fn tree_at(
        &self,
        url: &str,
        path: &str,
        _: &str,
        _: &dyn CancelToken,
    ) -> Result<String, skill_studio_core::CoreError> {
        assert!(url.starts_with("https://gitlab.com/"), "{url}");
        let name = path.rsplit('/').next().unwrap();
        let temp = tempfile::tempdir().unwrap();
        write_skill(temp.path(), name);
        tree_hash_ignoring_junk(
            &RealFs::new(),
            &temp.path().join(".agents/skills").join(name),
        )
    }

    fn fetch_dir(
        &self,
        _: &str,
        _: &str,
        _: ForkRevision<'_>,
        _: &dyn CancelToken,
    ) -> Result<ForkTree, skill_studio_core::CoreError> {
        unreachable!("an update reads no file from the source")
    }
}

/// Declares each `(skill, source)` in the home's dotagents files, installed
/// with GitLab as the default host for `owner/repo`.
fn dotagents_owns(home: &Path, skills: &[(&str, &str)]) {
    use std::fmt::Write as _;
    let (mut toml, mut lock) = (String::new(), String::new());
    for (name, source) in skills {
        write!(
            toml,
            "[[skills]]\nname = \"{name}\"\nsource = \"{source}\"\n"
        )
        .unwrap();
        write!(lock, "[skills.{name}]\nsource = \"{source}\"\n").unwrap();
        if !source.starts_with("path:") {
            write!(
                lock,
                "resolved_url = \"https://gitlab.com/{source}.git\"\nresolved_path = \"skills/{name}\"\nresolved_commit = \"abc\"\n"
            )
            .unwrap();
        }
    }
    std::fs::write(home.join(".agents/agents.toml"), toml).unwrap();
    std::fs::write(home.join(".agents/agents.lock"), lock).unwrap();
}

/// A project keeps its rows in `skills-lock.json` at its root; the home in
/// `.agents/.skill-lock.json`.
fn lock_path(root: &Path) -> PathBuf {
    let project = root.join("skills-lock.json");
    if project.exists() {
        project
    } else {
        root.join(".agents/.skill-lock.json")
    }
}

fn set_lock_source(root: &Path, skill: &str, source: &str) {
    let lock = lock_path(root);
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
    doc["skills"][skill]["source"] = serde_json::json!(source);
    doc["skills"][skill]["sourceUrl"] =
        serde_json::json!(format!("https://github.com/{source}.git"));
    std::fs::write(&lock, serde_json::to_vec(&doc).unwrap()).unwrap();
}

fn lock_source(root: &Path, skill: &str) -> String {
    let lock = lock_path(root);
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(lock).unwrap()).unwrap();
    doc["skills"][skill]["source"].as_str().unwrap().to_string()
}

/// The original `pack show <source>` reports, offline.
fn shown_original(rt: &Runtime, source: &str) -> Option<String> {
    let shown = ops::pack_show(
        rt,
        &ctx(),
        &PackShowRequest {
            source: source.to_string(),
            ..PackShowRequest::default()
        },
        None,
    )
    .unwrap();
    shown.packs[0].original.as_ref().map(|o| o.source.clone())
}

fn pack_originals(home: &Path) -> serde_json::Value {
    std::fs::read(home.join(".agents/skill-studio.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .map_or(serde_json::Value::Null, |doc| doc["pack_originals"].clone())
}

/// Answers each git URL with its own skills, as `(name, hash)`.
struct ByUrlRemote(Vec<(&'static str, Vec<(&'static str, &'static str)>)>);

impl PackRemote for ByUrlRemote {
    fn fetch(
        &self,
        url: &str,
        _: Option<&str>,
        _: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        let (_, skills) = self
            .0
            .iter()
            .find(|(known, _)| *known == url)
            .unwrap_or_else(|| panic!("unexpected fetch of {url}"));
        Ok(RemotePack {
            commit: format!("head-of-{url}"),
            skills: skills
                .iter()
                .map(|(name, tree)| RemoteSkill {
                    dir: format!("skills/{name}"),
                    name: (*name).to_string(),
                    tree_hash: (*tree).to_string(),
                    folder_hash: (*tree).to_string(),
                })
                .collect(),
            subagents: Vec::new(),
        })
    }
}

fn switch(source: &str, to: &str, dry_run: bool) -> PackSwitchSourceRequest {
    PackSwitchSourceRequest {
        source: source.to_string(),
        to: to.to_string(),
        dry_run,
        ..PackSwitchSourceRequest::default()
    }
}

fn runtime_in(scope: &RuntimeScope, home: &Path, cli: Arc<FakeSkillsCli>) -> Runtime {
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history/events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: Some(cli),
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    let mut rt = Runtime::new(scope, ports).unwrap();
    rt.fork_remote = Some(Arc::new(PublishedSkills));
    rt
}

fn runtime(home: &Path, cli: Arc<FakeSkillsCli>) -> Runtime {
    runtime_with_tools(home, cli, None)
}

/// `tools: None` skips the Node check; a lookup without `node` and `npx`
/// stands for a Mac with no Node.js.
fn runtime_with_tools(
    home: &Path,
    cli: Arc<FakeSkillsCli>,
    tools: Option<FakeToolLookup>,
) -> Runtime {
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history/events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: Some(cli),
        discovery: None,
        tools: tools.map(|t| Arc::new(t) as Arc<dyn skill_studio_core::ports::ToolLookup>),
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    let mut rt = Runtime::new(&RuntimeScope::fixture(home), ports).unwrap();
    rt.fork_remote = Some(Arc::new(PublishedSkills));
    rt
}

fn home(label: &str) -> PathBuf {
    let home = unique_temp_dir(label);
    std::fs::create_dir_all(&home).unwrap();
    home
}

fn states(report: &PackActionReport) -> Vec<(String, &'static str)> {
    report
        .steps
        .iter()
        .map(|step| {
            let state = match step.state {
                PackStepState::Planned => "planned",
                PackStepState::Done { .. } => "done",
                PackStepState::Skipped { .. } => "skipped",
                PackStepState::Failed { .. } => "failed",
            };
            (step.skill.clone(), state)
        })
        .collect()
}

fn add(skills: &[&str], ref_pin: Option<&str>, dry_run: bool) -> PackAddRequest {
    PackAddRequest {
        source: "owner/pack".to_string(),
        skills: skills.iter().map(|s| (*s).to_string()).collect(),
        ref_pin: ref_pin.map(String::from),
        dry_run,
        ..PackAddRequest::default()
    }
}

fn update(dry_run: bool) -> PackUpdateRequest {
    PackUpdateRequest {
        source: Some("owner/pack".to_string()),
        dry_run,
        ..PackUpdateRequest::default()
    }
}

#[test]
fn pack_add_dry_run_skips_an_installed_skill_and_runs_no_process() {
    let home = home("pack_add_dry_run");
    write_skill(&home, "alpha");
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());

    let report = ops::pack_add(&rt, &ctx(), &add(&["alpha", "beta"], None, true), None).unwrap();

    assert_eq!(
        states(&report),
        [("alpha".into(), "skipped"), ("beta".into(), "planned")]
    );
    assert_eq!(report.summary, "Would install 1 skill; 1 skipped.");
    assert!(cli.calls().is_empty(), "a dry run ran {:?}", cli.calls());
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn pack_add_installs_each_skill_from_the_pinned_source_with_its_own_undo_event() {
    let home = home("pack_add_real");
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());

    let report = ops::pack_add(
        &rt,
        &ctx(),
        &add(&["beta", "alpha"], Some("v1"), false),
        None,
    )
    .unwrap();

    assert_eq!(
        states(&report),
        [("alpha".into(), "done"), ("beta".into(), "done")]
    );
    assert_eq!(report.status(), OpStatus::Ok);
    // One call for both skills: the source is fetched once (#687).
    let calls = cli.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains(&"owner/pack#v1".to_string()), "{calls:?}");
    for skill in ["alpha", "beta"] {
        assert!(
            calls[0].windows(2).any(|w| w == ["--skill", skill]),
            "{calls:?}"
        );
    }
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    let installs: Vec<_> = events.iter().filter(|e| e.kind == "install").collect();
    assert_eq!(installs.len(), 2, "{events:#?}");
    for step in &report.steps {
        let PackStepState::Done { event_id } = &step.state else {
            unreachable!()
        };
        assert!(installs.iter().any(|e| &e.id == event_id), "{event_id:?}");
    }
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn pack_add_keeps_the_shared_copy_when_agents_are_named_or_update_and_remove_find_no_copy() {
    let home = home("pack_add_agents");
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());
    let request = PackAddRequest {
        harnesses: vec![AgentId::from(AgentId::CLAUDE_CODE)],
        ..add(&["alpha"], None, false)
    };

    let report = ops::pack_add(&rt, &ctx(), &request, None).unwrap();

    assert_eq!(states(&report), [("alpha".into(), "done")]);
    let calls = cli.calls();
    let agents: Vec<&str> = calls[0]
        .windows(2)
        .filter(|w| w[0] == "--agent")
        .map(|w| w[1].as_str())
        .collect();
    assert_eq!(agents, ["universal", "claude-code"], "{calls:?}");
    let link = home.join(".claude/skills/alpha");
    assert!(
        std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()),
        "{link:?} is not a link to the shared copy"
    );
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn pack_add_without_skill_names_lists_them_upstream_or_says_it_cannot() {
    let home = home("pack_add_upstream");
    let rt = runtime(&home, FakeSkillsCli::new(&home));

    let err = ops::pack_add(&rt, &ctx(), &add(&[], None, true), None).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);

    let remote = FakeRemote(vec!["zeta", "eta", "zeta"]);
    let report = ops::pack_add(&rt, &ctx(), &add(&[], None, true), Some(&remote)).unwrap();
    assert_eq!(
        states(&report),
        [("eta".into(), "planned"), ("zeta".into(), "planned")]
    );
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn pack_update_dry_run_plans_clean_skills_and_skips_edited_ones() {
    let home = home("pack_update_dry_run");
    installed_from_pack(&home, "clean", "deadbeef");
    installed_from_pack(&home, "edited", EDITED_TREE);
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());

    let report = ops::pack_update(&rt, &ctx(), &update(true)).unwrap();

    assert_eq!(
        states(&report),
        [("clean".into(), "planned"), ("edited".into(), "skipped")]
    );
    assert!(cli.calls().is_empty(), "a dry run ran {:?}", cli.calls());
    std::fs::remove_dir_all(&home).ok();
}

/// Given a pack with one parked skill, when the pack updates, then the
/// parked skill is skipped before any process runs and the run is not a
/// partial failure. A second update that changes no file does not say that it
/// updated a skill. On failure the assert names the state the step got.
#[test]
fn pack_update_skips_a_parked_skill_instead_of_failing_it() {
    let home = home("pack_update_parked");
    installed_from_pack(&home, "clean", "deadbeef");
    installed_from_pack(&home, "parked", "deadbeef");
    let parked = home.join(".agents/skills-parked");
    std::fs::create_dir_all(&parked).unwrap();
    std::fs::rename(home.join(".agents/skills/parked"), parked.join("parked")).unwrap();
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());

    let report = ops::pack_update(&rt, &ctx(), &update(false)).unwrap();

    assert_eq!(
        states(&report),
        [("clean".into(), "done"), ("parked".into(), "skipped")]
    );
    assert_eq!(report.status(), OpStatus::Ok, "{:?}", report.errors());
    assert!(
        !cli.calls()
            .iter()
            .any(|call| call.iter().any(|arg| arg == "parked")),
        "Update ran the CLI for a parked skill: {:?}",
        cli.calls()
    );

    // Nothing new upstream: the update ran and changed no file.
    cli.nothing_new.store(true, Ordering::SeqCst);
    let again = ops::pack_update(&rt, &ctx(), &update(false)).unwrap();
    assert_eq!(states(&again)[0], ("clean".into(), "skipped"));
    std::fs::remove_dir_all(&home).ok();
}

/// Given a pack with one skill split into per-agent copies (as turning it off
/// for one agent used to do, the lock row kept), when the pack updates, then
/// that skill is skipped with a reason before any process runs and the run
/// is not a partial failure; on failure the assert names the state it got.
#[test]
fn pack_update_skips_a_skill_split_into_agent_copies_instead_of_failing_it() {
    let home = home("pack_update_turned_off");
    installed_from_pack(&home, "clean", "deadbeef");
    installed_from_pack(&home, "off", "deadbeef");
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());
    let shared = ops::scan(&rt, &ctx(), &skill_studio_core::dto::ScanRequest::default())
        .unwrap()
        .skills
        .into_iter()
        .find(|s| s.name.0 == "off")
        .unwrap()
        .deployments
        .into_iter()
        .find(|d| d.root.kind == skill_studio_core::identity::RootKind::Universal)
        .unwrap();
    ops::split(
        &rt,
        &ctx(),
        &skill_studio_core::dto::SplitRequest {
            deployment_id: shared.id,
            harnesses: vec![AgentId::parse("codex").unwrap()],
        },
    )
    .unwrap();

    let report = ops::pack_update(&rt, &ctx(), &update(false)).unwrap();

    assert_eq!(
        states(&report),
        [("clean".into(), "done"), ("off".into(), "skipped")]
    );
    assert_eq!(report.status(), OpStatus::Ok, "{:?}", report.errors());
    assert!(
        !cli.calls()
            .iter()
            .any(|call| call.iter().any(|arg| arg == "off")),
        "Update ran the CLI for a skill split into agent copies: {:?}",
        cli.calls()
    );
    assert!(!home.join(".agents/skills/off").exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Given a lock file row whose name climbs out of the skills folder, and a
/// folder at the parked path that name resolves to, when the pack update is
/// planned, then the step is not skipped as parked; on failure the parked
/// check probed a path outside the parked root and revealed that it exists.
#[test]
fn pack_update_never_probes_outside_the_parked_root_for_a_lock_file_name() {
    let home = home("pack_update_parked_escape");
    installed_from_pack(&home, "../outside", "deadbeef");
    assert!(home.join(".agents/outside/SKILL.md").exists());
    std::fs::create_dir_all(home.join(".agents/skills-parked")).unwrap();
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli);

    let report = ops::pack_update(&rt, &ctx(), &update(true)).unwrap();

    let reasons: Vec<String> = report
        .steps
        .iter()
        .filter_map(|step| match &step.state {
            PackStepState::Skipped { reason } => Some(reason.clone()),
            _ => None,
        })
        .collect();
    assert!(
        !reasons.iter().any(|reason| reason.contains("parked")),
        "the parked check looked outside the parked root: {:?}",
        report.steps
    );
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn pack_update_reports_a_failed_cli_run_as_a_failed_step_and_an_error() {
    let home = home("pack_update_fails");
    installed_from_pack(&home, "clean", "deadbeef");
    let cli = FakeSkillsCli::new(&home);
    cli.fail_updates.store(true, Ordering::SeqCst);
    let rt = runtime(&home, cli.clone());

    let report = ops::pack_update(&rt, &ctx(), &update(false)).unwrap();

    assert_eq!(states(&report), [("clean".into(), "failed")]);
    assert_eq!(report.status(), OpStatus::Error);
    assert_eq!(report.errors().len(), 1);
    assert!(
        cli.calls()
            .iter()
            .any(|call| call.windows(2).any(|w| w == ["update", "clean"])),
        "{:?}",
        cli.calls()
    );
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn pack_update_reports_each_owner_result_for_a_shared_skill_name() {
    let home = home("pack_update_shared_name");
    installed_from_pack(&home, "shared", "deadbeef");
    dotagents_owns(&home, &[("shared", "other/pack")]);
    let cli = FakeSkillsCli::new(&home);
    cli.fail_dotagents_install.store(true, Ordering::SeqCst);
    let rt = runtime(&home, cli.clone());
    let report = ops::pack_update(
        &rt,
        &ctx(),
        &PackUpdateRequest {
            all: true,
            ..PackUpdateRequest::default()
        },
    )
    .unwrap();
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    std::fs::remove_dir_all(&home).ok();

    assert_eq!(report.steps.len(), 2, "{report:?}");
    assert_eq!(cli.calls().len(), 2, "{:?}", cli.calls());
    let skills_sh = report
        .steps
        .iter()
        .find(|step| step.source == "owner/pack")
        .unwrap();
    let dotagents = report
        .steps
        .iter()
        .find(|step| step.source == "other/pack")
        .unwrap();
    let PackStepState::Done { event_id } = &skills_sh.state else {
        panic!("skills.sh did not report its success: {skills_sh:?}");
    };
    assert!(
        events.iter().any(|event| &event.id == event_id
            && event.skill.0 == "shared"
            && event.kind == "update"
            && event.status == "done"),
        "{events:?}"
    );
    let PackStepState::Failed { code, reason } = &dotagents.state else {
        panic!("dotagents did not report its failure: {dotagents:?}");
    };
    assert_eq!(*code, ErrorCode::ExecutionFailed);
    assert!(
        reason.contains("dotagents install failed") && reason.contains("update failed"),
        "{reason}"
    );
    assert_eq!(report.status(), OpStatus::Partial);
}

/// Flow: `skill-studio update clean` on a home where one pack has two clean
/// skills, then a name no tool recorded a source for, a name that is not
/// installed, and one of two skills that dotagents can only update together.
/// Expectation: only the named skill's file changes, both bad names are
/// refused, and the dotagents skill is skipped, before any tool runs.
/// Failure means an update by name touches skills the user did not name.
#[test]
fn pack_update_by_name_updates_only_that_skill_and_refuses_one_without_a_source() {
    let home = home("pack_update_by_name");
    installed_from_pack(&home, "clean", "deadbeef");
    installed_from_pack(&home, "other", "deadbeef");
    write_skill(&home, "by-hand");
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());
    let by_name = |name: &str| PackUpdateRequest {
        skills: vec![name.to_string()],
        ..PackUpdateRequest::default()
    };

    for (name, code) in [
        ("by-hand", ErrorCode::Unsupported),
        ("absent", ErrorCode::NotFound),
    ] {
        let err = ops::pack_update(&rt, &ctx(), &by_name(name)).unwrap_err();
        assert_eq!(err.code, code, "{err:?}");
        assert!(err.message.contains(name), "{err:?}");
    }
    write_skill(&home, "foo");
    write_skill(&home, "bar");
    dotagents_owns(&home, &[("foo", "other/foo"), ("bar", "other/bar")]);
    let report = ops::pack_update(&rt, &ctx(), &by_name("foo")).unwrap();
    assert_eq!(states(&report), [("foo".into(), "skipped")]);
    assert!(cli.calls().is_empty(), "{:?}", cli.calls());
    assert!(!report.changed(), "a skipped skill is not an update");

    let body = |name: &str| {
        std::fs::read_to_string(home.join(".agents/skills").join(name).join("SKILL.md")).unwrap()
    };
    let other = body("other");
    let report = ops::pack_update(&rt, &ctx(), &by_name("clean")).unwrap();
    assert_eq!(states(&report), [("clean".into(), "done")]);
    assert!(body("clean").contains("New upstream line."));
    assert_eq!(body("other"), other);

    // One install rewrites both, also when it finds nothing new for `foo`.
    let source = PackUpdateRequest {
        source: Some("other/foo".to_string()),
        ..PackUpdateRequest::default()
    };
    let report = ops::pack_update(&rt, &ctx(), &source).unwrap();
    assert_eq!(states(&report), [("foo".into(), "skipped")]);
    assert!(report.steps[0].unchanged_by.is_some(), "{report:?}");
    assert!(report.changed(), "an update that ran counts as used");
    assert!(
        report.summary.contains("1 other skill may have changed"),
        "{}",
        report.summary
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `skill-studio update` on a home where Claude Code has its own,
/// edited copy of `alpha`, installed by copy, and where skills.sh knows that `bar` has local
/// edits while dotagents also declares it beside `foo`.
/// Expectation: none of them updates and no tool runs, because each update
/// would replace edited files.
/// Failure means Update destroys a person's edits without saying so.
#[test]
fn pack_update_skips_a_skill_whose_update_would_replace_edits_in_another_folder() {
    let home = home("pack_update_other_edits");
    installed_from_pack(&home, "alpha", "deadbeef");
    installed_by_copy(&home, "alpha");
    installed_from_pack(&home, "bar", EDITED_TREE);
    write_skill(&home, "foo");
    let claude = home.join(".claude/skills/alpha");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(claude.join("SKILL.md"), "---\nname: alpha\n---\nMine.\n").unwrap();
    dotagents_owns(&home, &[("foo", "other/pack"), ("bar", "other/pack")]);
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());

    // Only skills.sh knows of the edit to `bar`, also when just the other
    // source updates.
    for (source, steps) in [(None, 4), (Some("other/pack"), 2)] {
        let skills = if source.is_some() {
            Vec::new()
        } else {
            ["alpha", "foo", "bar"].map(String::from).to_vec()
        };
        let request = PackUpdateRequest {
            source: source.map(String::from),
            skills,
            ..PackUpdateRequest::default()
        };
        let report = ops::pack_update(&rt, &ctx(), &request).unwrap();
        let states = states(&report);
        assert_eq!(states.len(), steps, "{report:?}");
        assert!(
            states.iter().all(|(_, state)| *state == "skipped"),
            "{report:?}"
        );
    }
    assert!(cli.calls().is_empty(), "{:?}", cli.calls());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `skill-studio update` on a home where dotagents installed `foo` and
/// `bar` and adopted `mine` in place, and a person edited `bar`. `agents.lock`
/// has no hash of the files, so only the source can show the edit.
/// Expectation: neither updates and no tool runs, until the person asks to
/// overwrite edits. An update that names `foo` and `bar` need not name
/// `mine`, which dotagents leaves alone.
/// Failure means Update destroys edits, or cannot be told to go on.
#[test]
fn pack_update_keeps_an_edited_dotagents_skill_until_asked_to_overwrite_it() {
    let home = home("pack_update_dotagents_edits");
    for name in ["foo", "bar", "mine"] {
        write_skill(&home, name);
    }
    dotagents_owns(
        &home,
        &[
            ("foo", "other/pack"),
            ("bar", "other/pack"),
            ("mine", "path:skills/mine"),
        ],
    );
    let bar = home.join(".agents/skills/bar/SKILL.md");
    let published = std::fs::read_to_string(&bar).unwrap();
    std::fs::write(&bar, format!("{published}Mine.\n")).unwrap();
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());
    let update = |overwrite_edits: bool| {
        let request = PackUpdateRequest {
            skills: vec!["foo".into(), "bar".into()],
            overwrite_edits,
            ..PackUpdateRequest::default()
        };
        ops::pack_update(&rt, &ctx(), &request).unwrap()
    };

    let kept = update(false);
    assert!(
        kept.steps.len() == 2
            && kept.steps.iter().all(|step| matches!(
                &step.state,
                PackStepState::Skipped { reason } if reason.contains("local edits")
            )),
        "{kept:?}"
    );
    assert!(cli.calls().is_empty(), "{:?}", cli.calls());

    let asked = update(true);
    assert!(
        asked.steps.iter().all(|step| step.unchanged_by.is_some()),
        "{asked:?}"
    );
    assert_eq!(cli.calls().len(), 1, "{:?}", cli.calls());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a person clicks Update in the app on dotagents' `foo` and on a
/// project's `beta` after they edited `beta` and `foo`'s sibling `bar`.
/// Expectation: the app hears of both edits before anything runs, in the words
/// a pack update skips a skill with, and of none once the text is as published.
/// Failure means the app's Update replaces a person's text without a question.
#[test]
fn the_app_hears_which_edits_an_update_would_replace_before_it_runs() {
    let home = home("update_losses");
    let project = home.join("proj");
    let siblings = ["bar", "s1", "s2", "s3", "s4", "s5"];
    let owned: Vec<_> = std::iter::once("foo").chain(siblings).collect();
    for skill in &owned {
        write_skill(&home, skill);
    }
    let rows: Vec<_> = owned.iter().map(|skill| (*skill, "other/pack")).collect();
    dotagents_owns(&home, &rows);
    write_skill(&project, "beta");
    let beta = project.join(".agents/skills/beta");
    std::fs::write(beta.join("SKILL.md"), "---\nname: beta\ndescription: >-\n  A pack\n  skill.\nuser-invocable: true\nmetadata:\n  version: 1.0\n  build: 007\n---\n\nBody.\n").unwrap();
    let hash = skill_studio_core::pack::skills_cli_folder_hash(&RealFs::new(), &beta).unwrap();
    let row = serde_json::json!({"source": "owner/pack", "sourceType": "github", "computedHash": hash, "subagents": ["", "Eve Helper"]});
    let lock = serde_json::json!({"version": 1, "skills": {"beta": row}});
    // The skills CLI also writes the Eve subagents it recorded, with a header of its own.
    let eve = project.join("agent/subagents/eve-helper/skills/beta");
    std::fs::create_dir_all(&eve).unwrap();
    let as_written =
        "---\nname: beta\ndescription: A pack skill.\nmetadata:\n  version: 1\n  build: 7\n---\nBody.\n";
    std::fs::write(eve.join("SKILL.md"), as_written).unwrap();
    std::fs::write(project.join("skills-lock.json"), lock.to_string()).unwrap();
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let rt = runtime_in(&scope, &home, FakeSkillsCli::new(&home));
    let request = |skill: &str, method, scope| skill_studio_core::dto::UpdateRequest {
        skill: SkillName(skill.into()),
        method,
        scope,
        files: Vec::new(),
        source: None,
        ref_pin: None,
        expected_folders: None,
    };
    let requests = [
        request("foo", InstallMethod::Dotagents, RootScope::Global),
        request("s5", InstallMethod::Dotagents, RootScope::Global),
        request(
            "beta",
            InstallMethod::SkillsSh,
            RootScope::Project(ProjectRef(project.clone())),
        ),
    ];
    let reasons = |requests: &[_]| {
        let losses = ops::update_losses(&rt, &ctx(), requests).unwrap();
        losses
            .into_iter()
            .map(|loss| loss.reasons)
            .collect::<Vec<_>>()
    };
    assert_eq!(reasons(&requests), [const { Vec::<String>::new() }; 3]);
    let eve_copy = "the copy in ~/proj/agent/subagents/eve-helper/skills/beta is not the same as the shared one, and this would overwrite it";
    for (theirs, mine) in [
        ("Body.", "Mine."),
        ("A pack", "My"),
        ("version: 1", "version: 2"),
        ("build: 7", "build: \"007\""),
        ("name: beta", "name: beta\nuser-invocable: true"),
    ] {
        std::fs::write(eve.join("SKILL.md"), as_written.replace(theirs, mine)).unwrap();
        assert_eq!(reasons(&requests)[2], [eve_copy], "{mine}");
    }

    let shared = home.join(".agents/skills");
    for skill in siblings
        .map(|name| shared.join(name))
        .into_iter()
        .chain([beta])
    {
        let file = skill.join("SKILL.md");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text + "Mine.\n").unwrap();
    }
    let [foo, s5, beta] = &reasons(&requests)[..] else {
        panic!("one answer per request")
    };
    assert!(
        foo.len() == 1 && foo[0].ends_with("the local edits in bar, s1, s2, s3, s4, s5"),
        "{foo:?}"
    );
    assert_eq!(s5, foo, "one install, one reason");
    assert_eq!(beta, &[EDITED, eve_copy]);

    // A lock file that no update of `foo` touches cannot stop it.
    std::fs::write(project.join("skills-lock.json"), "{ broken").unwrap();
    assert_eq!(&reasons(&requests[..1])[0], foo);
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a person clicks Update on a global skill that three agents hold as
/// real copies with other text, one of them Gemini, whose own copy the skills CLI
/// leaves alone; then they also edit the shared copy. The skills CLI rewrites the
/// other two copies when the lock row says the install is by copy, and neither
/// when it is by link.
/// Failure means the question names one copy and the update also replaces
/// another, or it warns about a copy that stays.
#[test]
fn the_app_names_every_agent_copy_an_update_replaces_and_no_other() {
    let home = home("update_losses_copies");
    write_skill(&home, "alpha");
    let shared = home.join(".agents/skills/alpha");
    let hash = tree_hash_ignoring_junk(&RealFs::new(), &shared).unwrap();
    installed_from_pack(&home, "alpha", &hash);
    for agent in [".claude", ".trae", ".gemini"] {
        let copy = home.join(agent).join("skills/alpha");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(copy.join("SKILL.md"), format!("Text for {agent}.\n")).unwrap();
    }
    let rt = runtime(&home, FakeSkillsCli::new(&home));
    let request = skill_studio_core::dto::UpdateRequest {
        skill: SkillName("alpha".into()),
        method: InstallMethod::SkillsSh,
        scope: RootScope::Global,
        files: Vec::new(),
        source: None,
        ref_pin: None,
        expected_folders: None,
    };
    let reasons = || {
        let losses = ops::update_losses(&rt, &ctx(), std::slice::from_ref(&request)).unwrap();
        losses[0].reasons.clone()
    };
    assert_eq!(reasons(), [""; 0], "installed by link");

    // A shared folder without its `SKILL.md` is no install by link to the CLI.
    let copies = "the copies in ~/.claude/skills/alpha, ~/.trae/skills/alpha are not the same as the shared one, and this would overwrite them";
    let skill_md = std::fs::read(shared.join("SKILL.md")).unwrap();
    std::fs::remove_file(shared.join("SKILL.md")).unwrap();
    assert!(reasons().iter().any(|reason| reason == copies));
    std::fs::write(shared.join("SKILL.md"), skill_md).unwrap();

    installed_by_copy(&home, "alpha");
    assert_eq!(reasons(), [copies]);

    std::fs::write(shared.join("SKILL.md"), "Mine.\n").unwrap();
    assert_eq!(reasons(), [EDITED, copies]);
    std::fs::remove_dir_all(&home).ok();
}

/// Saves an edit when the check asks for the `after`th time whether to stop.
struct EditDuringCheck {
    file: PathBuf,
    after: usize,
    asked: std::sync::atomic::AtomicUsize,
}

impl CancelToken for EditDuringCheck {
    fn is_cancelled(&self) -> bool {
        if self.asked.fetch_add(1, Ordering::SeqCst) == self.after {
            std::fs::write(&self.file, "My own text.\n").unwrap();
        }
        false
    }
}

/// Flow: a person saves an edit while the app checks what an update would
/// replace, at any point of the check.
/// Failure: the check calls the skill clean from the old text and hands back
/// the new text as approved, so the update replaces it without a question.
#[test]
fn an_edit_saved_while_the_app_checks_is_never_approved_unseen() {
    let home = home("edit_during_check");
    let project = home.join("proj");
    write_skill(&project, "beta");
    write_skill(&home, "alpha");
    let folder = home.join(".agents/skills/alpha");
    let hash_now = || tree_hash_ignoring_junk(&RealFs::new(), &folder).unwrap();
    let installed = hash_now();
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let rt = runtime_in(&scope, &home, FakeSkillsCli::new(&home));
    let requests = [
        ("alpha", RootScope::Global),
        ("beta", RootScope::Project(ProjectRef(project))),
    ]
    .map(|(skill, scope)| skill_studio_core::dto::UpdateRequest {
        skill: SkillName(skill.into()),
        method: InstallMethod::SkillsSh,
        scope,
        files: Vec::new(),
        source: None,
        ref_pin: None,
        expected_folders: None,
    });
    for after in 0.. {
        installed_from_pack(&home, "alpha", &installed);
        let edit = Arc::new(EditDuringCheck {
            file: folder.join("SKILL.md"),
            after,
            asked: Default::default(),
        });
        let ctx = OpContext::with_cancel(CorrelationId("edit".into()), edit.clone());
        let losses = ops::update_losses(&rt, &ctx, &requests).unwrap();
        if edit.asked.load(Ordering::SeqCst) <= after {
            assert!(after > 1, "the check never let the edit in");
            break;
        }
        let approved = &losses[0].folders[0].tree_hash;
        assert!(
            !losses[0].reasons.is_empty() || *approved != hash_now(),
            "an edit at point {after} was approved unseen"
        );
    }
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a person saves an edit while `skill-studio pack update` checks, at
/// any point, for one pack and for all packs with their sources asked.
/// Failure: the command calls the skill clean from the old text, records the
/// new text as what it may replace, and overwrites it without a word.
#[test]
fn an_edit_saved_while_pack_update_checks_is_never_replaced() {
    let home = home("edit_during_pack_update");
    let project = home.join("proj");
    write_skill(&project, "beta");
    write_skill(&home, "alpha");
    let folder = home.join(".agents/skills/alpha");
    let installed = tree_hash_ignoring_junk(&RealFs::new(), &folder).unwrap();
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project],
    };
    let mut rt = runtime_in(&scope, &home, FakeSkillsCli::new(&home));
    rt.pack_remote = Some(Arc::new(FakeRemote(vec!["alpha"])));
    let all = PackUpdateRequest {
        all: true,
        ..PackUpdateRequest::default()
    };
    for request in [update(false), all] {
        for after in 0.. {
            installed_from_pack(&home, "alpha", &installed);
            let edit = Arc::new(EditDuringCheck {
                file: folder.join("SKILL.md"),
                after,
                asked: Default::default(),
            });
            let ctx = OpContext::with_cancel(CorrelationId("edit".into()), edit.clone());
            let report = ops::pack_update(&rt, &ctx, &request).unwrap();
            if edit.asked.load(Ordering::SeqCst) <= after {
                assert!(after > 1, "the check never let the edit in");
                break;
            }
            let text = std::fs::read_to_string(&edit.file).unwrap();
            assert_eq!(text, "My own text.\n", "edit at point {after}: {report:?}");
        }
    }
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `skill-studio update foo` where `agents.toml` also has `review`,
/// copied from a folder beside it and then edited, `new`, which is not
/// installed yet but whose folder already has a person's files, and `mine`,
/// whose own folder was its source until its row got a repository. It no
/// longer has `aaa`, which `agents.lock` still lists.
/// Expectation: `foo` waits while any of them would lose files. After that
/// it updates without naming them, because an update cannot name them.
/// Failure means Update destroys work, or asks for names it then refuses.
#[test]
fn pack_update_waits_for_a_local_or_new_dotagents_skill_that_would_lose_files() {
    let home = home("pack_update_local_source");
    for name in ["aaa", "foo", "review", "mine"] {
        write_skill(&home, name);
    }
    let rows = [
        ("aaa", "other/pack"),
        ("foo", "other/pack"),
        ("review", "path:local/review"),
        ("mine", "path:skills/mine"),
    ];
    dotagents_owns(&home, &rows);
    let config = home.join(".agents/agents.toml");
    let declared = std::fs::read_to_string(&config).unwrap();
    let mut declared =
        declared.replace("[[skills]]\nname = \"aaa\"\nsource = \"other/pack\"\n", "");
    declared.push_str("\n[[skills]]\nname = \"new\"\nsource = \"other/pack\"\n");
    std::fs::write(&config, &declared).unwrap();
    let source = home.join(".agents/local/review/SKILL.md");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, "Before the edit.\n").unwrap();
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());
    let update = || {
        let request = PackUpdateRequest {
            skills: vec!["aaa".into(), "foo".into()],
            ..PackUpdateRequest::default()
        };
        ops::pack_update(&rt, &ctx(), &request).unwrap()
    };
    let waits_for = |name: &str| {
        let report = update();
        let state = &report.steps[1].state;
        let named = matches!(state, PackStepState::Skipped { reason } if reason.contains(name));
        assert!(named && cli.calls().is_empty(), "{name}: {report:?}");
    };

    waits_for("review could not be checked");
    std::fs::copy(home.join(".agents/skills/review/SKILL.md"), &source).unwrap();
    write_skill(&home, "new");
    waits_for("new could not be checked");
    std::fs::remove_dir_all(home.join(".agents/skills/new")).unwrap();
    std::fs::write(&config, declared.replace("path:skills/mine", "other/pack")).unwrap();
    waits_for("mine could not be checked");
    std::fs::write(&config, &declared).unwrap();
    let report = update();
    assert_eq!(cli.calls().len(), 1, "{report:?}");
    std::fs::remove_dir_all(&home).ok();
}

/// Appends a line to this file while its source is asked, as a person who
/// saves an edit then. Lists no skills.
struct EditDuringFetch(PathBuf);

impl PackRemote for EditDuringFetch {
    fn fetch(
        &self,
        _: &str,
        _: Option<&str>,
        _: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        let body = std::fs::read_to_string(&self.0).unwrap();
        std::fs::write(&self.0, body + "Mine.\n").unwrap();
        Ok(RemotePack {
            commit: "c".to_string(),
            skills: Vec::new(),
            subagents: Vec::new(),
        })
    }
}

/// Flow: `skill-studio update --all`, and a person saves an edit to one skill
/// while the source is asked for news, and to a project's skill while the
/// global skills update.
/// Expectation: both skills are left as they are and say why.
/// Failure means a long update overwrites an edit saved while it ran.
#[test]
fn pack_update_leaves_a_skill_edited_while_an_earlier_one_updated() {
    let home = home("pack_update_edit_during");
    let project = home.join("proj");
    installed_from_pack(&home, "alpha", "deadbeef");
    installed_from_pack(&home, "gamma", "deadbeef");
    write_skill(&project, "beta");
    std::fs::write(
        project.join("skills-lock.json"),
        r#"{"version":1,"skills":{"beta":{"source":"owner/pack","sourceType":"github","computedHash":"x"}}}"#,
    )
    .unwrap();
    let cli = FakeSkillsCli::new(&home);
    let edited = project.join(".agents/skills/beta/SKILL.md");
    *cli.edit_during_call.lock().unwrap() = Some(edited.clone());
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let mut rt = runtime_in(&scope, &home, cli.clone());
    let edited_first = home.join(".agents/skills/gamma/SKILL.md");
    rt.pack_remote = Some(Arc::new(EditDuringFetch(edited_first.clone())));

    let all = PackUpdateRequest {
        all: true,
        ..PackUpdateRequest::default()
    };
    let report = ops::pack_update(&rt, &ctx(), &all).unwrap();

    let mut results = states(&report);
    results.sort();
    assert_eq!(
        results,
        [("alpha", "done"), ("beta", "failed"), ("gamma", "failed")]
            .map(|(name, state)| (name.to_string(), state))
    );
    for file in [edited, edited_first] {
        let body = std::fs::read_to_string(&file).unwrap();
        assert!(
            body.ends_with("Mine.\n") && !body.contains("New upstream line."),
            "{body}"
        );
    }
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `skill-studio update --all` when the source has news for one skill,
/// none for another and no longer lists a third, and `agents.toml` pins three
/// more: one to the installed commit, whose source has nothing newer for it,
/// one to another commit, and one that now names another source.
/// Expectation: only the two skills known to be up to date are left alone, and
/// the answer counts them. The two rows a person changed are installed as
/// written, and their source is not asked what is newest.
/// Failure means every update reinstalls the whole library, or a skill whose
/// source gave no answer silently stops getting updates.
#[test]
fn update_all_leaves_only_the_skills_known_to_be_up_to_date() {
    let home = home("pack_update_outdated_only");
    for name in ["behind", "current", "unlisted"] {
        installed_from_pack(&home, name, "installed");
    }
    let [installed, other] = ["a", "b"].map(|digit| digit.repeat(40));
    let (mut toml, mut lock) = (String::new(), String::new());
    for (name, pin, declared, from) in [
        ("moved", &installed, "team/kit", "team/old"),
        ("pinned", &installed, "team/pin", "team/pin"),
        ("repinned", &other, "team/kit", "team/kit"),
    ] {
        write_skill(&home, name);
        writeln!(
            toml,
            "[[skills]]\nname = \"{name}\"\nsource = \"{declared}\"\nref = \"{pin}\""
        )
        .unwrap();
        writeln!(lock, "[skills.{name}]\nsource = \"{from}\"\nresolved_url = \"https://gitlab.com/{from}.git\"\nresolved_path = \"skills/{name}\"\nresolved_commit = \"{installed}\"")
            .unwrap();
    }
    std::fs::write(home.join(".agents/agents.toml"), toml).unwrap();
    std::fs::write(home.join(".agents/agents.lock"), lock).unwrap();
    let mut rt = runtime(&home, FakeSkillsCli::new(&home));
    let unchanged = home.join(".agents/skills/pinned");
    let unchanged: &str = skills_cli_folder_hash(&RealFs::new(), &unchanged)
        .unwrap()
        .leak();
    rt.pack_remote = Some(Arc::new(ByUrlRemote(vec![
        (
            "https://github.com/owner/pack.git",
            vec![("behind", "newer"), ("current", "installed")],
        ),
        (
            "https://gitlab.com/team/pin.git",
            vec![("pinned", unchanged)],
        ),
    ])));
    let plan = PackUpdateRequest {
        all: true,
        dry_run: true,
        ..PackUpdateRequest::default()
    };

    let report = ops::pack_update(&rt, &ctx(), &plan).unwrap();

    let mut planned = states(&report);
    planned.sort();
    assert_eq!(
        planned,
        ["behind", "moved", "repinned", "unlisted"].map(|name| (name.to_string(), "planned"))
    );
    assert_eq!(report.up_to_date, 2);
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn pack_update_needs_one_source_or_all() {
    let home = home("pack_update_request");
    let rt = runtime(&home, FakeSkillsCli::new(&home));

    for req in [
        PackUpdateRequest::default(),
        PackUpdateRequest {
            all: true,
            ..update(true)
        },
    ] {
        let err = ops::pack_update(&rt, &ctx(), &req).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
    }
    let err = ops::pack_update(&rt, &ctx(), &update(true)).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
    std::fs::remove_dir_all(&home).ok();
}

/// Fails if removing a pack starts `npx` once per skill, if a skill the CLI
/// leaves behind, whole or as one agent's copy, is reported or recorded as
/// removed or stops the others, or if one Undo does not bring the whole pack
/// back, rewrites the skill that never changed, or writes the agent copy that
/// is still whole in its read-only folder.
#[test]
fn pack_remove_removes_clean_skills_with_undo_and_keeps_edited_ones() {
    let home = home("pack_remove_real");
    for skill in ["a-clean", "b-stays", "c-copy-stays"] {
        installed_from_pack(&home, skill, "deadbeef");
    }
    installed_from_pack(&home, "edited", EDITED_TREE);
    // The fake CLI leaves agent copies, as the real one does when it cannot delete one.
    let agent_folder = continue_copy(&home, "c-copy-stays")
        .parent()
        .unwrap()
        .to_owned();
    let set_mode = |mode| {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        std::fs::set_permissions(&agent_folder, mode).unwrap();
    };
    set_mode(0o555);
    let cli = FakeSkillsCli::new(&home);
    *cli.keep_on_remove.lock().unwrap() = Some("b-stays");
    let rt = runtime(&home, cli.clone());
    let req = |dry_run| PackRemoveRequest {
        source: "owner/pack".to_string(),
        project_path: None,
        dry_run,
    };
    let folder = |skill: &str| home.join(".agents/skills").join(skill);
    let tree = |skill: &str| tree_hash_ignoring_junk(&RealFs::new(), &folder(skill)).unwrap();
    let rows = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(lock_path(&home)).unwrap()).unwrap()
    };
    let inode =
        || std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(folder("b-stays")).unwrap());
    let (rows_before, trees_before) = (rows(), ["a-clean", "c-copy-stays"].map(tree));
    let inode_before = inode();

    let plan = ops::pack_remove(&rt, &ctx(), &req(true)).unwrap();
    assert_eq!(
        states(&plan),
        [
            ("a-clean".into(), "planned"),
            ("b-stays".into(), "planned"),
            ("c-copy-stays".into(), "planned"),
            ("edited".into(), "skipped"),
        ]
    );
    assert!(cli.calls().is_empty());

    let report = ops::pack_remove(&rt, &ctx(), &req(false)).unwrap();
    assert_eq!(
        states(&report),
        [
            ("a-clean".into(), "done"),
            ("b-stays".into(), "failed"),
            ("c-copy-stays".into(), "failed"),
            ("edited".into(), "skipped"),
        ]
    );
    assert_eq!(cli.calls().len(), 1, "{:?}", cli.calls());
    let present =
        ["a-clean", "b-stays", "c-copy-stays", "edited"].map(|skill| folder(skill).exists());
    assert_eq!(present, [false, true, false, true]);
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    let mut recorded: Vec<(&str, &str)> = events
        .iter()
        .filter(|event| event.kind == "remove")
        .map(|event| (event.skill.0.as_str(), event.status.as_str()))
        .collect();
    recorded.sort_unstable();
    assert_eq!(
        recorded,
        [
            ("a-clean", "done"),
            ("b-stays", "failed"),
            ("c-copy-stays", "failed")
        ]
    );

    let PackStepState::Done { event_id } = &report.steps[0].state else {
        panic!("{:?}", report.steps[0]);
    };
    ops::restore_event_and_batch(&rt, &ctx(), || {
        Ok(RestoreRequest {
            event_id: event_id.clone(),
            force: false,
        })
    })
    .unwrap();
    assert_eq!(["a-clean", "c-copy-stays"].map(tree), trees_before);
    assert_eq!(rows(), rows_before);
    assert_eq!(
        inode(),
        inode_before,
        "Undo rewrote a skill that never changed"
    );
    set_mode(0o755);
    std::fs::remove_dir_all(&home).ok();
}

fn continue_copy(home: &Path, skill: &str) -> PathBuf {
    let copy = home.join(".continue/skills").join(skill);
    std::fs::create_dir_all(&copy).unwrap();
    let file = home.join(".agents/skills").join(skill).join("SKILL.md");
    std::fs::copy(file, copy.join("SKILL.md")).unwrap();
    copy
}

/// The app is killed after the CLI deleted agent copies and before it reached
/// the shared folders. Fails if Undo then says there is nothing to undo, or
/// brings back only some of the copies.
#[test]
fn undo_after_a_pack_remove_was_cut_off_brings_back_every_deleted_agent_copy() {
    let home = home("pack_remove_cut_off");
    let copies = ["a", "b"].map(|skill| {
        installed_from_pack(&home, skill, "deadbeef");
        continue_copy(&home, skill)
    });
    let cli = FakeSkillsCli::new(&home);
    cli.die_in_remove.store(true, Ordering::SeqCst);
    let rt = runtime(&home, cli);
    let req = PackRemoveRequest {
        source: "owner/pack".to_string(),
        ..PackRemoveRequest::default()
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ops::pack_remove(&rt, &ctx(), &req)
    }))
    .unwrap_err();
    assert!(copies.iter().all(|copy| !copy.exists()));

    ops::restore_event_and_batch(&rt, &ctx(), || {
        let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default())?;
        Ok(RestoreRequest {
            event_id: events[0].id.clone(),
            force: false,
        })
    })
    .unwrap();
    assert!(copies.iter().all(|copy| copy.join("SKILL.md").exists()));
    std::fs::remove_dir_all(&home).ok();
}

fn tools(names: &[&str]) -> FakeToolLookup {
    let mut tools = FakeToolLookup::default();
    for name in names {
        tools.binaries.insert(
            (*name).to_string(),
            PathBuf::from("/usr/local/bin").join(name),
        );
    }
    tools
}

/// The version found and the one needed, so the user knows what to install.
fn assert_names_both_versions(err: &skill_studio_core::CoreError) {
    let says = err.text();
    assert!(says.contains("22.19.0") && says.contains("22.20"), "{says}");
}

/// A Mac with no Node.js: Packs -> Add pack showed a plan, then failed each
/// step with "No such file or directory (os error 2)". Fails if pack add
/// plans, or single install spawns, before it says to install Node.
#[test]
fn pack_add_and_single_install_check_node_before_the_plan() {
    let home = home("pack_add_no_node");
    let cli = FakeSkillsCli::new(&home);
    for missing in [&[][..], &["node"][..]] {
        let rt = runtime_with_tools(&home, cli.clone(), Some(tools(missing)));
        for dry_run in [true, false] {
            let err =
                ops::pack_add(&rt, &ctx(), &add(&["alpha"], None, dry_run), None).unwrap_err();
            assert_eq!(err.text(), install_tools::NODE_MISSING, "{missing:?}");
            assert_eq!(err.code, ErrorCode::Unsupported);
        }
        let remote = FakeRemote(vec!["alpha"]);
        let err = ops::pack_add(&rt, &ctx(), &add(&[], None, true), Some(&remote)).unwrap_err();
        assert_eq!(err.text(), install_tools::NODE_MISSING);
        let err = ops::install(&rt, &ctx(), &skills_sh_install("alpha")).unwrap_err();
        assert_eq!(err.text(), install_tools::NODE_MISSING);
    }
    assert!(cli.calls().is_empty(), "ran {:?}", cli.calls());

    // A Node.js that the skills CLI does not support failed each step with an
    // error from inside the CLI. With a version manager, one project can be
    // on an older Node than the rest of the Mac.
    let project = home.join("old-project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let old = FakeSkillsCli::with_old_node_in(&home, &[&project]);
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let mut rt = runtime_in(&scope, &home, old.clone());
    rt.ports.tools = Some(Arc::new(tools(&["node", "npx"])));
    ops::pack_add(&rt, &ctx(), &add(&["alpha"], None, true), None).unwrap();
    let in_project = PackAddRequest {
        project_path: Some(project.clone()),
        ..add(&["alpha"], None, true)
    };
    let err = ops::pack_add(&rt, &ctx(), &in_project, None).unwrap_err();
    assert_names_both_versions(&err);
    let single = InstallRequest {
        scope: RootScope::Project(ProjectRef(project)),
        ..skills_sh_install("alpha")
    };
    let err = ops::install(&rt, &ctx(), &single).unwrap_err();
    assert_names_both_versions(&err);
    assert!(old.calls().is_empty(), "ran {:?}", old.calls());

    let rt = runtime_with_tools(&home, cli.clone(), Some(tools(&["node", "npx"])));
    let report = ops::pack_add(&rt, &ctx(), &add(&["alpha"], None, false), None).unwrap();
    assert_eq!(states(&report), [("alpha".into(), "done")]);
    std::fs::remove_dir_all(&home).ok();
}

/// Pack update and remove run the skills CLI too, so they stop at the same
/// check. Fails if either plans its steps when Node is missing or too old.
#[test]
fn pack_update_and_remove_check_node_before_the_plan() {
    let home = home("pack_update_no_node");
    installed_from_pack(&home, "clean", "deadbeef");
    let cli = FakeSkillsCli::with_old_node_in(&home, &[&home]);
    let remove = PackRemoveRequest {
        source: "owner/pack".to_string(),
        dry_run: true,
        ..PackRemoveRequest::default()
    };
    let refusals = |found: &[&str]| {
        let rt = runtime_with_tools(&home, cli.clone(), Some(tools(found)));
        [
            ops::pack_update(&rt, &ctx(), &update(true)).unwrap_err(),
            ops::pack_remove(&rt, &ctx(), &remove).unwrap_err(),
        ]
    };
    for err in refusals(&[]) {
        assert_eq!(err.text(), install_tools::NODE_MISSING);
    }
    for err in refusals(&["node", "npx"]) {
        assert_names_both_versions(&err);
    }
    assert!(cli.calls().is_empty(), "ran {:?}", cli.calls());
    std::fs::remove_dir_all(&home).ok();
}

/// A coworker without access to a private pack saw git's
/// "could not read Username ... terminal prompts disabled". Fails if a
/// refused or missing git source is not one sentence that names the pack
/// as typed and says what to do.
#[test]
fn pack_add_names_an_unreadable_pack_or_missing_git_in_one_sentence() {
    let home = home("pack_add_no_access");
    let rt = runtime(&home, FakeSkillsCli::new(&home));

    let err = ops::pack_add(
        &rt,
        &ctx(),
        &add(&[], None, true),
        Some(&FailingRemote(RemoteError::NoAccess)),
    )
    .unwrap_err();
    assert_eq!(err.text(), install_tools::no_access("owner/pack"));
    assert!(err
        .text()
        .starts_with("You don't have access to owner/pack,"));

    let err = ops::pack_add(
        &rt,
        &ctx(),
        &add(&[], None, true),
        Some(&FailingRemote(RemoteError::GitMissing)),
    )
    .unwrap_err();
    assert_eq!(err.text(), install_tools::GIT_MISSING);
    std::fs::remove_dir_all(&home).ok();
}

/// Named skills skip the git listing, so `npx skills add` meets the private
/// repository itself. Fails if its auth failure, printed on stdout, reaches
/// the step as npx's raw exit status.
#[test]
fn pack_add_step_says_no_access_when_the_skills_cli_cannot_read_the_pack() {
    let home = home("pack_add_cli_no_access");
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());

    for code in ["SKILLS_GIT_AUTH_FAILED", "SKILLS_GIT_SAML_SSO_BLOCKED"] {
        *cli.fail_auth.lock().unwrap() = Some(code);
        let report = ops::pack_add(&rt, &ctx(), &add(&["alpha"], Some("v1"), false), None).unwrap();

        let PackStepState::Failed { reason, .. } = &report.steps[0].state else {
            panic!("{code}: {:?}", report.steps[0].state)
        };
        assert_eq!(reason, &install_tools::no_access("owner/pack"), "{code}");
    }
    std::fs::remove_dir_all(&home).ok();
}

fn skills_sh_install(skill: &str) -> InstallRequest {
    InstallRequest {
        skill: SkillName(skill.to_string()),
        method: InstallMethod::SkillsSh,
        scope: RootScope::Global,
        harnesses: Vec::new(),
        link_mode: InstallLinkMode::Link,
        destination: SkillDestination::Universal,
        files: Vec::new(),
        source: Some("owner/pack".to_string()),
        trust_identity: None,
        trust_confirmed: false,
        allow_reported_source: false,
        save_as_preference: false,
    }
}

/// A user forked a pack on GitHub and wants Skill Studio to use the fork.
/// Before, they had to remove the pack and add it again, and the link to
/// the original was lost. Fails if a clean skill does not move to the fork
/// with an undoable event, if an edited skill is overwritten, if the
/// original is not kept, if pack show cannot compare the
/// fork with it, or if undo leaves the lock row on the fork.
#[test]
fn pack_switch_source_moves_clean_skills_to_the_fork_and_keeps_the_original() {
    let home = home("pack_switch_source");
    installed_from_pack(&home, "alpha", "deadbeef");
    installed_from_pack(&home, "edited", EDITED_TREE);
    let cli = FakeSkillsCli::new(&home);
    cli.lock_on_add.store(true, Ordering::SeqCst);
    let rt = runtime(&home, cli.clone());

    let plan =
        ops::pack_switch_source(&rt, &ctx(), &switch("owner/pack", "me/fork", true)).unwrap();
    assert_eq!(
        states(&plan),
        [("alpha".into(), "planned"), ("edited".into(), "skipped")]
    );
    assert!(cli.calls().is_empty(), "a dry run ran {:?}", cli.calls());
    assert_eq!(pack_originals(&home), serde_json::Value::Null);

    // The CLI would also install the skill that the address names, over an edited copy.
    let named = switch("owner/pack", "me/fork#main@edited", false);
    let report = ops::pack_switch_source(&rt, &ctx(), &named).unwrap();
    assert_eq!(
        states(&report),
        [("alpha".into(), "skipped"), ("edited".into(), "skipped")]
    );
    assert!(cli.calls().is_empty(), "ran {:?}", cli.calls());

    let report =
        ops::pack_switch_source(&rt, &ctx(), &switch("owner/pack", "me/fork", false)).unwrap();
    assert_eq!(
        states(&report),
        [("alpha".into(), "done"), ("edited".into(), "skipped")]
    );
    let call = &cli.calls()[0];
    for pair in [
        ["add", "me/fork"],
        ["--skill", "alpha"],
        ["--agent", "universal"],
    ] {
        assert!(call.windows(2).any(|w| w == pair), "{call:?}");
    }
    assert!(call.contains(&"--global".to_string()), "{call:?}");
    assert_eq!(lock_source(&home, "alpha"), "me/fork");
    assert_eq!(lock_source(&home, "edited"), "owner/pack");
    assert_eq!(
        pack_originals(&home)["global"]["alpha"][0]["original"],
        "owner/pack"
    );
    assert_eq!(
        pack_originals(&home)["global"]["edited"],
        serde_json::Value::Null
    );
    assert!(
        report
            .summary
            .contains("owner/pack stays recorded as their original"),
        "{}",
        report.summary
    );

    let remote = ByUrlRemote(vec![
        (
            "https://github.com/me/fork.git",
            vec![("alpha", "fork-alpha"), ("mine", "m")],
        ),
        (
            "https://github.com/owner/pack.git",
            vec![("alpha", "new-alpha"), ("edited", "e"), ("brand-new", "b")],
        ),
    ]);
    let shown = ops::pack_show(
        &rt,
        &ctx(),
        &PackShowRequest {
            source: "me/fork".to_string(),
            remote: true,
            ..PackShowRequest::default()
        },
        Some(&remote),
    )
    .unwrap();
    let original = shown.packs[0].original.as_ref().expect("an original link");
    assert_eq!(original.source, "owner/pack");
    assert_eq!(original.differs, ["alpha"]);
    assert_eq!(original.not_in_source, ["brand-new", "edited"]);
    assert!(matches!(original.remote, RemoteState::Checked { .. }));
    assert!(
        shown.packs[0]
            .summary
            .contains("moved from owner/pack: 1 differ, 2 only there"),
        "{}",
        shown.packs[0].summary
    );

    let PackStepState::Done { event_id } = &report.steps[0].state else {
        unreachable!()
    };
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: event_id.clone(),
            force: false,
        },
    )
    .unwrap();
    assert_eq!(lock_source(&home, "alpha"), "owner/pack");
    std::fs::remove_dir_all(&home).ok();
}

/// Moving back to the original must not leave the original pointing at the
/// fork as its original, and moving back only some skills must keep the
/// others' original. Fails if the reverse link is written, or if a partial
/// move back drops the original of a skill still on the fork.
#[test]
fn pack_switch_source_back_to_the_original_keeps_the_original_of_skills_still_on_the_fork() {
    let home = home("pack_switch_back");
    installed_from_pack(&home, "alpha", "deadbeef");
    installed_from_pack(&home, "beta", "deadbeef");
    let cli = FakeSkillsCli::new(&home);
    cli.lock_on_add.store(true, Ordering::SeqCst);
    let rt = runtime(&home, cli.clone());

    ops::pack_switch_source(&rt, &ctx(), &switch("owner/pack", "me/fork", false)).unwrap();
    let back = PackSwitchSourceRequest {
        skills: vec!["alpha".to_string()],
        ..switch("me/fork", "https://github.com/owner/pack.git", false)
    };
    let back = ops::pack_switch_source(&rt, &ctx(), &back).unwrap();

    assert_eq!(states(&back), [("alpha".into(), "done")]);
    assert!(
        back.summary.contains("was their original"),
        "{}",
        back.summary
    );
    assert_eq!(
        lock_source(&home, "alpha"),
        "https://github.com/owner/pack.git"
    );
    assert_eq!(shown_original(&rt, "owner/pack"), None);
    assert_eq!(
        shown_original(&rt, "me/fork").as_deref(),
        Some("owner/pack")
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Undo of a project skill's update checked the home lock file instead of
/// the project's, so it failed with `drift_conflict`. Fails if a switched
/// project skill cannot be undone without force.
#[test]
fn pack_switch_source_in_a_project_moves_the_project_lock_row_and_undo_restores_it() {
    let home = home("pack_switch_project");
    let project = home.join("proj");
    write_skill(&project, "alpha");
    std::fs::write(
        project.join("skills-lock.json"),
        serde_json::to_vec(&serde_json::json!({"version": 1, "skills": {"alpha": {
            "source": "owner/pack", "sourceType": "github", "computedHash": "x"
        }}}))
        .unwrap(),
    )
    .unwrap();
    let cli = FakeSkillsCli::new(&home);
    cli.lock_on_add.store(true, Ordering::SeqCst);
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let rt = runtime_in(&scope, &home, cli.clone());
    let request = PackSwitchSourceRequest {
        project_path: Some(project.clone()),
        ..switch("owner/pack", "me/fork#main", false)
    };

    let report = ops::pack_switch_source(&rt, &ctx(), &request).unwrap();

    assert_eq!(states(&report), [("alpha".into(), "done")]);
    assert_eq!(cli.calls()[0][2], "me/fork#main", "{:?}", cli.calls());
    assert_eq!(lock_source(&project, "alpha"), "me/fork#main");
    let PackStepState::Done { event_id } = &report.steps[0].state else {
        unreachable!()
    };
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: event_id.clone(),
            force: false,
        },
    )
    .unwrap_or_else(|e| panic!("undo of a project switch must succeed without force: {e}"));
    assert_eq!(lock_source(&project, "alpha"), "owner/pack");
    std::fs::remove_dir_all(&home).ok();
}

/// Records each fetch's URL and ref, and answers with no skills.
#[derive(Default)]
struct RefRemote(std::sync::Mutex<Vec<(String, Option<String>)>>);

impl PackRemote for RefRemote {
    fn fetch(
        &self,
        url: &str,
        git_ref: Option<&str>,
        _: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        self.0
            .lock()
            .unwrap()
            .push((url.to_string(), git_ref.map(String::from)));
        Ok(RemotePack {
            commit: "c".to_string(),
            skills: Vec::new(),
            subagents: Vec::new(),
        })
    }
}

/// Given one source installed unpinned in the home and pinned to `release`
/// in a project, when both switch to a fork, then each skill keeps its own
/// original and pin, `pack show --remote` fetches `release` for the project,
/// and a move back to the pinned original leaves no original; on failure the
/// assert names the original or fetch that lost the pin.
#[test]
fn pack_switch_source_keeps_each_scopes_ref_pin_and_a_move_back_matches_it() {
    let home = home("pack_switch_ref_pin");
    installed_from_pack(&home, "alpha", "deadbeef");
    let project = home.join("proj");
    write_skill(&project, "beta");
    std::fs::write(
        project.join("skills-lock.json"),
        serde_json::to_vec(&serde_json::json!({"version": 1, "skills": {"beta": {
            "source": "owner/pack", "sourceType": "github", "ref": "release", "computedHash": "x"
        }}}))
        .unwrap(),
    )
    .unwrap();
    let cli = FakeSkillsCli::new(&home);
    cli.lock_on_add.store(true, Ordering::SeqCst);
    let mut scope = RuntimeScope::fixture(&home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let rt = runtime_in(&scope, &home, cli);

    let report =
        ops::pack_switch_source(&rt, &ctx(), &switch("owner/pack", "me/fork", false)).unwrap();
    assert_eq!(
        states(&report),
        [("alpha".into(), "done"), ("beta".into(), "done")]
    );

    let show = |source: &str, project_path: Option<PathBuf>, remote: Option<&dyn PackRemote>| {
        ops::pack_show(
            &rt,
            &ctx(),
            &PackShowRequest {
                source: source.to_string(),
                project_path,
                remote: remote.is_some(),
            },
            remote,
        )
        .unwrap()
    };
    let original = |shown: &skill_studio_core::pack::PackReport| {
        shown.packs[0].original.as_ref().map(|o| o.source.clone())
    };
    assert_eq!(
        original(&show("me/fork", Some(project.clone()), None)).as_deref(),
        Some("owner/pack#release"),
        "the project's original lost its pin"
    );
    let home_packs = show("me/fork", None, None);
    let home_pack = home_packs
        .packs
        .iter()
        .find(|pack| pack.scopes == [RootScope::Global])
        .expect("the home's fork pack");
    assert_eq!(
        home_pack.original.as_ref().map(|o| o.source.as_str()),
        Some("owner/pack"),
        "the home's unpinned original took another scope's pin"
    );

    let remote = RefRemote::default();
    show("me/fork", Some(project.clone()), Some(&remote));
    assert!(
        remote.0.lock().unwrap().contains(&(
            "https://github.com/owner/pack.git".to_string(),
            Some("release".to_string())
        )),
        "pack show --remote did not fetch the pinned original: {:?}",
        remote.0.lock().unwrap()
    );

    let back = PackSwitchSourceRequest {
        project_path: Some(project.clone()),
        ..switch("me/fork", "owner/pack#release", false)
    };
    let back = ops::pack_switch_source(&rt, &ctx(), &back).unwrap();
    assert_eq!(states(&back), [("beta".into(), "done")]);
    assert!(
        back.summary.contains("was their original"),
        "{}",
        back.summary
    );
    assert_eq!(
        original(&show("owner/pack#release", Some(project.clone()), None)),
        None
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Fails if a target that is the same pack, a local path, or a skill the
/// pack lacks gets a plan, or if a skill whose move failed reports the fork's
/// original.
#[test]
fn pack_switch_source_refuses_bad_targets_and_a_failed_move_shows_no_original() {
    let home = home("pack_switch_refuse");
    installed_from_pack(&home, "alpha", "deadbeef");
    let cli = FakeSkillsCli::new(&home);
    let rt = runtime(&home, cli.clone());

    for to in [
        "https://github.com/Owner/pack.git",
        "owner/pack#v2",
        "./local/pack",
    ] {
        let err =
            ops::pack_switch_source(&rt, &ctx(), &switch("owner/pack", to, true)).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest, "{to}: {err:?}");
    }
    let unknown = PackSwitchSourceRequest {
        skills: vec!["nope".to_string()],
        ..switch("owner/pack", "me/fork", true)
    };
    let err = ops::pack_switch_source(&rt, &ctx(), &unknown).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(err.text().contains("nope"), "{}", err.text());
    assert!(cli.calls().is_empty(), "ran {:?}", cli.calls());

    *cli.fail_auth.lock().unwrap() = Some("ERR_AUTH");
    let report =
        ops::pack_switch_source(&rt, &ctx(), &switch("owner/pack", "me/fork", false)).unwrap();
    assert_eq!(states(&report), [("alpha".into(), "failed")]);
    assert_eq!(report.status(), OpStatus::Error);
    assert_eq!(lock_source(&home, "alpha"), "owner/pack");
    assert_eq!(shown_original(&rt, "owner/pack"), None);
    std::fs::remove_dir_all(&home).ok();
}

/// A move from the fork to a second fork that failed, or that was undone,
/// overwrote the skill's only record, so the first fork lost its original.
/// Fails if the skill, back on the first fork, does not show the original
/// it moved away from.
#[test]
fn pack_switch_source_a_failed_or_undone_second_move_keeps_the_first_original() {
    let home = home("pack_switch_chain");
    installed_from_pack(&home, "alpha", "deadbeef");
    let cli = FakeSkillsCli::new(&home);
    cli.lock_on_add.store(true, Ordering::SeqCst);
    let rt = runtime(&home, cli.clone());
    ops::pack_switch_source(&rt, &ctx(), &switch("owner/pack", "me/fork", false)).unwrap();

    *cli.fail_auth.lock().unwrap() = Some("ERR_AUTH");
    let failed =
        ops::pack_switch_source(&rt, &ctx(), &switch("me/fork", "me/other", false)).unwrap();
    assert_eq!(states(&failed), [("alpha".into(), "failed")]);
    assert_eq!(
        shown_original(&rt, "me/fork").as_deref(),
        Some("owner/pack")
    );

    *cli.fail_auth.lock().unwrap() = None;
    let moved =
        ops::pack_switch_source(&rt, &ctx(), &switch("me/fork", "me/other", false)).unwrap();
    assert_eq!(shown_original(&rt, "me/other").as_deref(), Some("me/fork"));
    let PackStepState::Done { event_id } = &moved.steps[0].state else {
        unreachable!()
    };
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: event_id.clone(),
            force: false,
        },
    )
    .unwrap();
    assert_eq!(lock_source(&home, "alpha"), "me/fork");
    assert_eq!(
        shown_original(&rt, "me/fork").as_deref(),
        Some("owner/pack")
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Whether the author's `skill` starts only when asked, and its text, in each
/// of two versions of the source. The second changes only the setting of
/// `follows` and nothing of `stays`.
fn published(skill: &str, version: usize) -> (bool, usize) {
    match skill {
        "asks" => (false, version),
        "starts" => (true, version),
        "follows" => (version == 2, 1),
        "stays" => (false, 1),
        other => panic!("{other} is not published"),
    }
}

const PUBLISHED: [&str; 4] = ["asks", "follows", "starts", "stays"];

/// Puts `skill` in place as a tool that replaces the whole folder.
fn publish(root: &Path, skill: &str, version: usize) -> String {
    let (manual, text) = published(skill, version);
    let dir = root.join(".agents/skills").join(skill);
    std::fs::remove_dir_all(&dir).ok();
    write_skill(root, skill);
    let key = if manual {
        "disable-model-invocation: true\n"
    } else {
        ""
    };
    let header = format!("---\nname: {skill}\ndescription: A pack skill.\n{key}---\n");
    std::fs::write(dir.join("SKILL.md"), format!("{header}Text {text}.\n")).unwrap();
    tree_hash_ignoring_junk(&RealFs::new(), &dir).unwrap()
}

/// A source that is at version 2, commit `def`, and both installers.
struct SecondVersion(PathBuf);

impl ProcessSpawner for SecondVersion {
    fn run(
        &self,
        spec: &ProcessSpec,
        _: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        // dotagents updates every skill, the skills CLI the ones it names.
        let every = spec.args.iter().any(|arg| arg == "install");
        for skill in PUBLISHED {
            if every || spec.args.iter().any(|arg| arg == skill) {
                publish(&self.0, skill, 2);
            }
        }
        let lock = self.0.join(".agents/agents.lock");
        if let Ok(text) = std::fs::read_to_string(&lock) {
            std::fs::write(&lock, text.replace("\"abc\"", "\"def\"")).unwrap();
        }
        Ok(ProcessOutput {
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        })
    }
}

impl PackRemote for SecondVersion {
    fn fetch(
        &self,
        _: &str,
        _: Option<&str>,
        _: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        let temp = tempfile::tempdir().unwrap();
        let skill = |name: &str| RemoteSkill {
            dir: format!("skills/{name}"),
            name: name.to_string(),
            tree_hash: publish(temp.path(), name, 2),
            folder_hash: skill_studio_core::pack::skills_cli_folder_hash(
                &RealFs::new(),
                &temp.path().join(".agents/skills").join(name),
            )
            .unwrap(),
        };
        Ok(RemotePack {
            commit: "def".to_string(),
            skills: PUBLISHED.into_iter().map(skill).collect(),
            subagents: Vec::new(),
        })
    }
}

impl ForkRemote for SecondVersion {
    fn tree_at(
        &self,
        _: &str,
        path: &str,
        commit: &str,
        _: &dyn CancelToken,
    ) -> Result<String, skill_studio_core::CoreError> {
        assert_eq!(commit, "abc");
        let temp = tempfile::tempdir().unwrap();
        Ok(publish(temp.path(), path.rsplit('/').next().unwrap(), 1))
    }

    fn fetch_dir(
        &self,
        _: &str,
        _: &str,
        _: ForkRevision<'_>,
        _: &dyn CancelToken,
    ) -> Result<ForkTree, skill_studio_core::CoreError> {
        unreachable!("an update reads no file from the source")
    }
}

/// Flow: a person sets `asks` and `stays` to "only when I ask" and `starts` to
/// automatic, then runs `skill-studio update --all`, with each installer.
/// Expectation: the new texts arrive, the choices stay for Claude Code and
/// Codex, and undo brings back the exact files. `follows` takes the author's
/// release that changes only the setting. `stays`, whose source did not
/// change, counts as up to date. With a line of the person's own in `asks` the
/// update waits, and when told to overwrite it replaces the line and keeps the
/// choice.
/// Failure means an update loses the setting, is held back or offered for
/// ever by it, or takes an edit to the text for the setting.
#[test]
fn an_update_keeps_the_manual_or_automatic_setting_a_person_chose() {
    for dotagents in [false, true] {
        let home = home("pack_update_keeps_setting");
        for skill in PUBLISHED {
            let hash = publish(&home, skill, 1);
            if !dotagents {
                installed_from_pack(&home, skill, &hash);
                publish(&home, skill, 1);
            }
        }
        if dotagents {
            dotagents_owns(&home, &PUBLISHED.map(|name| (name, "other/pack")));
        }
        let mut rt = runtime(&home, FakeSkillsCli::new(&home));
        let source = Arc::new(SecondVersion(home.clone()));
        rt.ports.spawner = Some(source.clone());
        rt.pack_remote = Some(source.clone());
        rt.fork_remote = Some(source);
        for (skill, policy) in [
            ("asks", InvocationPolicy::UserOnly),
            ("starts", InvocationPolicy::Both),
            ("stays", InvocationPolicy::UserOnly),
        ] {
            let request = InvocationRequest {
                skill: Some(SkillName(skill.into())),
                policy: Some(policy),
                deployment_id: None,
            };
            ops_invocation::invocation(&rt, &ctx(), &request).unwrap();
        }
        let update = |overwrite_edits: bool| {
            let request = PackUpdateRequest {
                all: true,
                overwrite_edits,
                ..PackUpdateRequest::default()
            };
            ops::pack_update(&rt, &ctx(), &request).unwrap()
        };
        let skills = home.join(".agents/skills");
        let read = |file: &str| std::fs::read_to_string(skills.join(file)).unwrap();
        let assert_updated = || {
            for (skill, manual, text) in [
                ("asks", true, 2),
                ("starts", false, 2),
                ("follows", true, 1),
                ("stays", true, 1),
            ] {
                let skill_md = read(&format!("{skill}/SKILL.md"));
                assert!(skill_md.ends_with(&format!("Text {text}.\n")), "{skill_md}");
                let is_manual = skill_md.contains("disable-model-invocation: true");
                assert_eq!(is_manual, manual, "dotagents {dotagents}: {skill_md}");
            }
            assert!(read("asks/agents/openai.yaml").contains("allow_implicit_invocation: false"));
        };

        let files =
            || PUBLISHED.map(|s| tree_hash_ignoring_junk(&RealFs::new(), &skills.join(s)).unwrap());
        let before = files();
        let report = update(false);
        assert_updated();
        assert_eq!(report.up_to_date, 1, "{report:?}");
        let mut events: Vec<_> = report
            .steps
            .iter()
            .filter_map(|step| match &step.state {
                PackStepState::Done { event_id } => Some(event_id.clone()),
                _ => None,
            })
            .collect();
        // One dotagents install records one event for all its skills.
        events.dedup();
        assert_eq!(events.len(), if dotagents { 1 } else { 3 });
        for event_id in events.into_iter().rev() {
            let request = RestoreRequest {
                event_id,
                force: false,
            };
            ops::restore_event(&rt, &ctx(), &request).unwrap();
        }
        assert_eq!(files(), before, "undo, dotagents {dotagents}");

        std::fs::write(
            skills.join("asks/SKILL.md"),
            read("asks/SKILL.md") + "Mine.\n",
        )
        .unwrap();
        let waits = update(false);
        assert!(
            matches!(&waits.steps[0].state, PackStepState::Skipped { reason } if reason.contains("local edits")),
            "{waits:?}"
        );
        update(true);
        assert_updated();
        std::fs::remove_dir_all(&home).ok();
    }
}
