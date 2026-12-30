#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk tests for `pack_add`, `pack_update`, and `pack_remove`: each
//! plans first, and a real run hands each skill to the per-skill op.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use skill_studio_core::dto::RestoreRequest;
use skill_studio_core::frontmatter::InvocationPolicy;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::SkillName;
use skill_studio_core::ops;
use skill_studio_core::ops_fork::{ForkRemote, ForkRevision, ForkTree};
use skill_studio_core::ops_invocation::{self, InvocationRequest};
use skill_studio_core::pack::{PackRemote, RemoteError, RemotePack, RemoteSkill};
use skill_studio_core::pack_action::{PackStepState, PackUpdateRequest};
use skill_studio_core::ports::{
    CancelToken, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, FakeToolLookup, RecordingSink};
use skill_studio_core::tree_hash::tree_hash_ignoring_junk;
use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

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

fn update(dry_run: bool) -> PackUpdateRequest {
    PackUpdateRequest {
        source: Some("owner/pack".to_string()),
        dry_run,
        ..PackUpdateRequest::default()
    }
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
