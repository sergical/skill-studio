// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so the
// same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for `ops::update`.
//!
//! Follows `install.rs`'s pattern: `skill-studio-host`'s real adapters,
//! since `Copy`'s stage/swap and `Dotagents`/`SkillsSh`'s CLI invocation
//! both write real bytes a fake filesystem can't stand in for.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use skill_studio_core::dto::{
    InstallFile, InstallLinkMode, InstallMethod, InstallRequest, ListEventsRequest, RestoreRequest,
    UpdateOutcome, UpdateRequest,
};
use skill_studio_core::error::ErrorCode;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{AgentId, RootScope, SkillName};
use skill_studio_core::ops;
use skill_studio_core::ports::{
    CancelToken, LeaseKey, LeaseMode, LeaseProvider, Ports, ProcessOutput, ProcessSpawner,
    ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FailingFs, FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";

/// Stands in for `npx skills update <name> ...` / `npx -y @sentry/dotagents
/// install`: overwrites `<cwd or home>/.agents/skills/<skill>/SKILL.md` on
/// the real filesystem with fresh content, the same in-place rewrite the
/// real CLI leaves. `skills update` names its skill as the third argv
/// entry; `dotagents install` names none and refreshes every folder in the
/// skills root, then rewrites `agents.lock`.
///
/// Records every call's argv and cwd (`recorded`), so the parity test can
/// assert the exact shape `update_cli_args_and_cwd` built without
/// duplicating its own logic to predict it. This is a hand-built fixture
/// trace used for fault injection. The recorded Skills CLI test below uses
/// a separate spawner that replays the captured revisions.
struct FakeNpxUpdateSpawner {
    home: PathBuf,
    revision: &'static str,
    recorded: Mutex<Vec<(Vec<String>, Option<PathBuf>)>>,
    /// Harness skills directories (relative to `home`) where the fake CLI
    /// links the updated skill, as `npx skills update` does for every
    /// harness it knows. A link already there is left alone.
    links_into: Vec<&'static str>,
    /// Same, but the fake CLI writes a real folder instead of a link.
    copies_into: Vec<&'static str>,
    /// Skill folders a `dotagents install` adds beside the declared ones,
    /// as it does for an entry another machine declared.
    installs_new: Vec<&'static str>,
}

impl FakeNpxUpdateSpawner {
    fn new(home: PathBuf, revision: &'static str) -> Self {
        FakeNpxUpdateSpawner {
            home,
            revision,
            recorded: Mutex::new(Vec::new()),
            links_into: Vec::new(),
            copies_into: Vec::new(),
            installs_new: Vec::new(),
        }
    }

    fn installing_new(mut self, skills: &[&'static str]) -> Self {
        self.installs_new = skills.to_vec();
        self
    }

    fn linking_into(mut self, dirs: &[&'static str]) -> Self {
        self.links_into = dirs.to_vec();
        self
    }

    fn copying_into(mut self, dirs: &[&'static str]) -> Self {
        self.copies_into = dirs.to_vec();
        self
    }
}

impl ProcessSpawner for FakeNpxUpdateSpawner {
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
        let cwd = spec.cwd.clone().unwrap_or_else(|| self.home.clone());
        let skills = if spec.args.iter().any(|a| a == "install") {
            let lock_dir = if spec.args.iter().any(|arg| arg == "--project") {
                cwd.clone()
            } else {
                cwd.join(".agents")
            };
            let declared = std::fs::read_to_string(lock_dir.join("agents.toml")).unwrap();
            let doc = declared.parse::<toml::Table>().unwrap();
            let names: Vec<_> = doc["skills"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["name"].as_str().unwrap().to_owned())
                .collect();
            write_dotagents_lock(&lock_dir, &doc, &"b".repeat(40));
            names
                .into_iter()
                .chain(self.installs_new.iter().map(|s| (*s).to_string()))
                .collect()
        } else {
            // `skills update <name>... --global|--project`: every name before
            // the first flag.
            let names: Vec<String> = spec.args[2..]
                .iter()
                .take_while(|a| !a.starts_with("--"))
                .cloned()
                .collect();
            assert!(!names.is_empty(), "skills update <name>: {:?}", spec.args);
            names
        };
        for skill in skills {
            let dir = cwd.join(UNIVERSAL_ROOT_RELATIVE).join(&skill);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!(
                    "---\nname: {skill}\ndescription: updated by a fake CLI\n---\nBody at {}.\n",
                    self.revision
                ),
            )
            .unwrap();
            // Grok Build and Amp read the shared folder: the real CLI drops their links.
            for dir in [".grok/skills", ".config/agents/skills"] {
                std::fs::remove_file(cwd.join(dir).join(&skill)).ok();
            }
            for dir in &self.links_into {
                let link = cwd.join(dir).join(&skill);
                if link.symlink_metadata().is_err() {
                    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(dir_of(&cwd, &skill), &link).unwrap();
                }
            }
            for dir in &self.copies_into {
                let folder = cwd.join(dir).join(&skill);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("SKILL.md"), "real folder written by the CLI").unwrap();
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

fn dir_of(cwd: &std::path::Path, skill: &str) -> PathBuf {
    cwd.join(UNIVERSAL_ROOT_RELATIVE).join(skill)
}

fn runtime_with(
    home: &std::path::Path,
    fs: Arc<dyn skill_studio_core::ports::ScopeFs>,
    spawner: Option<Arc<dyn ProcessSpawner>>,
) -> Runtime {
    let db_path = home.join(".history").join("events.sqlite3");
    runtime_with_history(
        home,
        fs,
        spawner,
        Arc::new(SqliteHistoryOpener::new(db_path)),
    )
}

fn runtime_with_history(
    home: &std::path::Path,
    fs: Arc<dyn skill_studio_core::ports::ScopeFs>,
    spawner: Option<Arc<dyn ProcessSpawner>>,
    history: Arc<dyn skill_studio_core::ports::HistoryOpener>,
) -> Runtime {
    runtime_in(&RuntimeScope::fixture(home), home, fs, spawner, history)
}

fn runtime_in(
    scope: &RuntimeScope,
    home: &std::path::Path,
    fs: Arc<dyn skill_studio_core::ports::ScopeFs>,
    spawner: Option<Arc<dyn ProcessSpawner>>,
    history: Arc<dyn skill_studio_core::ports::HistoryOpener>,
) -> Runtime {
    let ports = Ports {
        fs,
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history,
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

fn runtime_for(home: &std::path::Path, revision: &'static str) -> Runtime {
    runtime_with(
        home,
        Arc::new(RealFs::new()),
        Some(Arc::new(FakeNpxUpdateSpawner::new(
            home.to_path_buf(),
            revision,
        ))),
    )
}

/// Writes a pre-existing skill directly to disk (standing in for an earlier
/// `ops::install` call, which this test file does not itself exercise), so
/// `ops::update` has an existing deployment to refresh.
fn seed_installed_skill(home: &std::path::Path, skill: &str, revision: &str) {
    let dir = home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {skill}\ndescription: seeded\n---\nBody at {revision}.\n"),
    )
    .unwrap();
}

fn cli_request(skill: &str, method: InstallMethod) -> UpdateRequest {
    UpdateRequest {
        skill: SkillName(skill.to_string()),
        method,
        scope: RootScope::Global,
        files: Vec::new(),
        source: Some(skill.to_string()),
        ref_pin: None,
        expected_folders: None,
        allow_reported_source: false,
    }
}

fn copy_request(skill: &str, revision: &str) -> UpdateRequest {
    UpdateRequest {
        skill: SkillName(skill.to_string()),
        method: InstallMethod::Copy,
        scope: RootScope::Global,
        files: vec![InstallFile {
            relative_path: PathBuf::from("SKILL.md"),
            contents: format!(
                "---\nname: {skill}\ndescription: a copied skill\n---\nBody at {revision}.\n"
            )
            .into_bytes(),
            mode: None,
        }],
        source: None,
        ref_pin: None,
        expected_folders: None,
        allow_reported_source: false,
    }
}

/// An `agents.toml` with comments the update must not lose, declaring
/// `delta` (pinned) and `other`.
const DECLARED_TOML: &str = "# skills I declared by hand\nversion = 1\n\n[[skills]]\nname = \"delta\" # pinned on purpose\nsource = \"o/r\"\nref = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n\n[[skills]]\nname = \"other\"\nsource = \"o/r\"\n";

/// Writes `<home>/.agents/agents.toml` and its `agents.lock` beside it.
fn seed_dotagents_files(home: &std::path::Path, toml: &str) {
    let dir = home.join(".agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("agents.toml"), toml).unwrap();
    let doc = toml.parse::<toml::Table>().unwrap();
    write_dotagents_lock(&dir, &doc, &"a".repeat(40));
}

fn write_dotagents_lock(dir: &std::path::Path, doc: &toml::Table, commit: &str) {
    use std::fmt::Write;
    let mut lock = String::new();
    for row in doc["skills"].as_array().unwrap() {
        let name = row["name"].as_str().unwrap();
        writeln!(
            lock,
            "[skills.{name}]\nsource = \"o/r\"\nresolved_url = \"https://github.com/o/r.git\"\nresolved_commit = \"{commit}\""
        )
        .unwrap();
    }
    std::fs::write(dir.join("agents.lock"), lock).unwrap();
}

/// `undo_after_an_update_refuses_when_the_tree_changed_since_or_names_the_drift`:
/// a caller that edits a file after `update` lands, then tries an
/// unforced restore, must get `DriftConflict` naming the path - `update`'s
/// row records the post-write fingerprint, so `restore_event`'s live-vs-
/// recorded comparison has something real to catch the edit against.
#[test]
fn undo_after_an_update_refuses_when_the_tree_changed_since_or_names_the_drift() {
    let home = unique_temp_dir("update_undo_refuses_on_drift");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "zeta", "v1");
    let rt = runtime_for(&home, "v2");
    let destination = home.join(UNIVERSAL_ROOT_RELATIVE).join("zeta");

    let outcome = ops::update(&rt, &ctx(), &copy_request("zeta", "v2")).unwrap();

    std::fs::write(destination.join("SKILL.md"), "drifted after the update\n").unwrap();

    let err = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id,
            force: false,
        },
    )
    .unwrap_err();
    assert_eq!(err.code, skill_studio_core::ErrorCode::DriftConflict);
    assert_eq!(err.path.as_deref(), Some(destination.as_path()));

    std::fs::remove_dir_all(&home).ok();
}

/// `update_over_a_missing_deployment_fails_before_any_write_or_names_the_created_folder`:
/// `update` refuses when nothing is installed at the destination yet,
/// writing no journal row and creating nothing - `install`, not `update`, is
/// the path that puts a first deployment on disk.
#[test]
fn update_over_a_missing_deployment_fails_before_any_write_or_names_the_created_folder() {
    let home = unique_temp_dir("update_missing_deployment");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home, "v2");

    let err = ops::update(&rt, &ctx(), &copy_request("epsilon", "v2")).unwrap_err();
    assert_eq!(err.code, skill_studio_core::ErrorCode::InvalidRequest);
    assert!(!home.join(UNIVERSAL_ROOT_RELATIVE).join("epsilon").exists());
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    assert!(events.is_empty());

    std::fs::remove_dir_all(&home).ok();
}

/// `update_with_an_unreadable_registry_fails_before_the_first_write_or_names_the_stray_tree`
/// (round 1, U4): a `Copy` update over a corrupt `.agents/skill-studio.json`
/// (not a JSON object, so `read_registry_document` refuses it) must fail
/// before `update_copy`'s swap ever runs - the old tree still on disk, no
/// journal row - not after the swap has already landed the new tree with a
/// stray, unrecorded copy in the registry.
#[test]
fn update_with_an_unreadable_registry_fails_before_the_first_write_or_names_the_stray_tree() {
    let home = unique_temp_dir("update_unreadable_registry");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "theta", "v1");
    let registry_dir = home.join(".agents");
    std::fs::create_dir_all(&registry_dir).unwrap();
    std::fs::write(registry_dir.join("skill-studio.json"), b"[]").unwrap();
    let rt = runtime_for(&home, "v2");

    let err = ops::update(&rt, &ctx(), &copy_request("theta", "v2")).unwrap_err();
    assert_eq!(err.code, skill_studio_core::ErrorCode::Io);

    let destination = home.join(UNIVERSAL_ROOT_RELATIVE).join("theta");
    let bytes = std::fs::read_to_string(destination.join("SKILL.md")).unwrap();
    assert!(
        bytes.contains("Body at v1"),
        "an unreadable registry must fail before update_copy's swap lands the new tree: {bytes}"
    );

    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    assert!(
        events.is_empty(),
        "no journal row when the registry read fails before backup_paths"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// `dotagents_update_of_a_name_missing_from_agents_toml_is_refused_before_any_journal_row_or_process`:
/// `dotagents install` only refreshes declared entries, so an update for a
/// name with no `[[skills]]` row would run and change nothing. It must fail
/// with `InvalidRequest` before `backup_paths`, leave no journal row, spawn
/// nothing and leave `agents.toml` byte-for-byte alone.
#[test]
fn dotagents_update_of_a_name_missing_from_agents_toml_is_refused_before_any_journal_row_or_process(
) {
    let home = unique_temp_dir("update_dotagents_undeclared");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "stranger", "v1");
    seed_dotagents_files(&home, DECLARED_TOML);
    let spawner = Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2"));
    let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner.clone()));

    let mut req = cli_request("stranger", InstallMethod::Dotagents);
    req.ref_pin = Some("b".repeat(40));
    let err = ops::update(&rt, &ctx(), &req).unwrap_err();
    assert_eq!(err.code, skill_studio_core::ErrorCode::InvalidRequest);

    assert!(spawner.recorded.lock().unwrap().is_empty());
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    assert!(events.is_empty(), "no journal row expected: {events:?}");
    assert_eq!(
        std::fs::read_to_string(home.join(".agents/agents.toml")).unwrap(),
        DECLARED_TOML
    );

    std::fs::remove_dir_all(&home).ok();
}

/// Fails every call the way a real `npx` does: npm chatter, then the
/// tool's own error line, exit status 1.
struct FailingNpxSpawner;

impl ProcessSpawner for FailingNpxSpawner {
    fn run(
        &self,
        _spec: &ProcessSpec,
        _cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        Ok(ProcessOutput {
            status: Some(1),
            stdout: String::new(),
            stderr:
                "npm notice New version available\nerror: could not fetch o/r\nnpm notice done\n"
                    .to_string(),
            timed_out: false,
        })
    }
}

/// Flow: a dotagents update pins `delta` to a new ref, and `dotagents
/// install` fails. Expectation: `agents.toml` holds its original bytes,
/// including the old `ref`. Failure here means a failed update leaves the
/// declaration pinned to a ref that never installed, so the next
/// `dotagents install` fetches it.
#[test]
fn a_failed_dotagents_update_leaves_agents_toml_on_its_old_ref_or_names_the_pin_left_behind() {
    let home = unique_temp_dir("update_dotagents_failed_pin");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "delta", "v1");
    seed_dotagents_files(&home, DECLARED_TOML);
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(Arc::new(FailingNpxSpawner)),
    );
    let mut req = cli_request("delta", InstallMethod::Dotagents);
    req.ref_pin = Some("b".repeat(40));

    ops::update(&rt, &ctx(), &req).unwrap_err();

    assert_eq!(
        std::fs::read_to_string(home.join(".agents/agents.toml")).unwrap(),
        DECLARED_TOML,
        "the failed install left agents.toml pinned to the new ref"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: the same update where the pi folder already had a link to the skill
/// before the update, and the CLI also adds a Codex link.
/// Expectation: the pi link survives; only the new Codex link goes.
/// A failure here means the update switched off a harness the user had on.
#[test]
fn update_keeps_a_harness_link_that_existed_before_or_names_the_removed_link() {
    let home = unique_temp_dir("update_keeps_existing_link");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "eta", "v1");
    let pi_link = home.join(".pi/agent/skills/eta");
    std::fs::create_dir_all(pi_link.parent().unwrap()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir_of(&home, "eta"), &pi_link).unwrap();
    let spawner = FakeNpxUpdateSpawner::new(home.clone(), "v2")
        .linking_into(&[".pi/agent/skills", ".codex/skills"]);
    let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(Arc::new(spawner)));

    ops::update(&rt, &ctx(), &cli_request("eta", InstallMethod::SkillsSh)).unwrap();

    assert!(
        pi_link.symlink_metadata().unwrap().file_type().is_symlink(),
        "the pi link that existed before the update must stay"
    );
    assert!(home.join(".codex/skills/eta").symlink_metadata().is_err());

    std::fs::remove_dir_all(&home).ok();
}

/// An installer may produce a new agent copy. Publishing it would silently
/// turn on an agent the user had never selected.
#[test]
fn update_leaves_an_unselected_agent_without_a_copy() {
    let home = unique_temp_dir("update_keeps_real_folder");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "theta", "v1");
    let spawner = FakeNpxUpdateSpawner::new(home.clone(), "v2").copying_into(&[".codex/skills"]);
    let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(Arc::new(spawner)));

    ops::update(&rt, &ctx(), &cli_request("theta", InstallMethod::SkillsSh)).unwrap();

    assert!(home.join(".codex/skills/theta").symlink_metadata().is_err());
    assert!(skill_body(&home, "theta").contains("Body at v2"));

    std::fs::remove_dir_all(&home).ok();
}

/// `copy_update_keeps_each_source_files_mode_or_names_the_file_that_lost_its_bits`:
/// Flow: a Copy update swaps in a tree whose `scripts/run.sh` is 0o755 and
/// whose `SKILL.md` is 0o640. Expectation: the deployed script is still 0o755
/// and `SKILL.md` keeps 0o640. A failure here means the update wrote bytes
/// with the process default mode, so an updated script is no longer
/// executable.
#[cfg(unix)]
#[test]
fn copy_update_keeps_each_source_files_mode_or_names_the_file_that_lost_its_bits() {
    use std::os::unix::fs::PermissionsExt;

    let home = unique_temp_dir("update_copy_keeps_modes");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "alpha", "v1");
    let rt = runtime_for(&home, "v2");
    let mut req = copy_request("alpha", "v2");
    req.files[0].mode = Some(0o640);
    req.files.push(InstallFile {
        relative_path: PathBuf::from("scripts/run.sh"),
        contents: b"#!/bin/sh\necho hi\n".to_vec(),
        mode: Some(0o755),
    });

    let outcome = ops::update(&rt, &ctx(), &req).unwrap();

    let mode_of = |relative: &str| {
        std::fs::metadata(outcome.deployment_path.join(relative))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode_of("scripts/run.sh"), 0o755, "the script lost its bits");
    assert_eq!(mode_of("SKILL.md"), 0o640, "a plain file lost its own mode");

    std::fs::remove_dir_all(&home).ok();
}

fn install_copy(rt: &Runtime, skill: &str) {
    ops::install(
        rt,
        &ctx(),
        &InstallRequest {
            skill: SkillName(skill.to_string()),
            method: InstallMethod::Copy,
            scope: RootScope::Global,
            harnesses: vec![AgentId::from("universal")],
            destination: skill_studio_core::identity::SkillDestination::Universal,
            files: copy_request(skill, "v1").files,
            source: None,
            trust_identity: None,
            trust_confirmed: false,
            allow_reported_source: false,
            save_as_preference: false,
            link_mode: InstallLinkMode::Link,
        },
    )
    .unwrap();
}

fn read_registry(home: &std::path::Path) -> serde_json::Value {
    let bytes = std::fs::read(home.join(".agents").join("skill-studio.json")).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn write_registry(home: &std::path::Path, doc: &serde_json::Value) {
    std::fs::write(
        home.join(".agents").join("skill-studio.json"),
        serde_json::to_vec(doc).unwrap(),
    )
    .unwrap();
}

fn copy_row_key(registry: &serde_json::Value, skill: &str) -> String {
    registry["copies"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, row)| row["name"] == skill)
        .unwrap_or_else(|| panic!("no copies row for {skill}: {registry}"))
        .0
        .clone()
}

/// Flow: Copy-update skill `theta`, then Copy-install skill `iota` and save
/// a preference, then undo the update of `theta`. Expectation: `theta`'s
/// `copies` row has its old `content_hash` back, and `iota`'s row and the
/// preference stay. Failure here means undo restored the whole registry
/// file from the update's backup and erased every later registry change.
#[test]
fn undo_of_a_copy_update_keeps_registry_rows_added_after_it_or_names_the_erased_key() {
    let home = unique_temp_dir("update_undo_keeps_later_registry_rows");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home, "v2");
    install_copy(&rt, "theta");
    let theta_key = copy_row_key(&read_registry(&home), "theta");
    let hash_before = read_registry(&home)["copies"][&theta_key]["content_hash"].clone();

    let outcome = ops::update(&rt, &ctx(), &copy_request("theta", "v2")).unwrap();
    assert_ne!(
        read_registry(&home)["copies"][&theta_key]["content_hash"],
        hash_before,
        "setup: the update must change the row's hash"
    );
    install_copy(&rt, "iota");
    let mut doc = read_registry(&home);
    doc["preferred_method"] = serde_json::json!("copy");
    write_registry(&home, &doc);

    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id,
            force: false,
        },
    )
    .unwrap();

    let after = read_registry(&home);
    assert_eq!(after["copies"][&theta_key]["content_hash"], hash_before);
    copy_row_key(&after, "iota");
    assert_eq!(after["preferred_method"], "copy");

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: Copy-update `kappa`, then something else rewrites `kappa`'s
/// `copies` row, then undo the update. Expectation: undo refuses with
/// `DriftConflict` and leaves the row as it is; with `force` it restores the
/// old row. Failure here means undo overwrote a row it did not write.
#[test]
fn undo_of_a_copy_update_refuses_when_its_registry_row_changed_since_or_names_the_clobbered_row() {
    let home = unique_temp_dir("update_undo_registry_drift");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home, "v2");
    install_copy(&rt, "kappa");
    let key = copy_row_key(&read_registry(&home), "kappa");
    let hash_before = read_registry(&home)["copies"][&key]["content_hash"].clone();
    let outcome = ops::update(&rt, &ctx(), &copy_request("kappa", "v2")).unwrap();
    let mut doc = read_registry(&home);
    doc["copies"][&key]["content_hash"] = serde_json::json!("changed-by-someone-else");
    write_registry(&home, &doc);

    let err = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id.clone(),
            force: false,
        },
    )
    .unwrap_err();
    assert_eq!(err.code, skill_studio_core::ErrorCode::DriftConflict);
    assert_eq!(
        read_registry(&home)["copies"][&key]["content_hash"],
        "changed-by-someone-else"
    );

    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id,
            force: true,
        },
    )
    .unwrap();
    assert_eq!(
        read_registry(&home)["copies"][&key]["content_hash"],
        hash_before
    );

    std::fs::remove_dir_all(&home).ok();
}

/// The `SQLite` history, except `patch_inverse` does nothing: the state a
/// crash between an op's write and its inverse patch leaves behind.
struct PatchlessHistory(SqliteHistoryOpener);

struct PatchlessStore(Box<dyn skill_studio_core::ports::HistoryStore>);

impl skill_studio_core::ports::HistoryOpener for PatchlessHistory {
    fn open(
        &self,
        scope: &skill_studio_core::scope::NormalizedScope,
        access: skill_studio_core::ports::HistoryAccess,
    ) -> Result<Option<Box<dyn skill_studio_core::ports::HistoryStore>>, skill_studio_core::CoreError>
    {
        Ok(self.0.open(scope, access)?.map(|store| {
            Box::new(PatchlessStore(store)) as Box<dyn skill_studio_core::ports::HistoryStore>
        }))
    }
}

impl skill_studio_core::ports::HistoryStore for PatchlessStore {
    fn list(
        &self,
        filter: &skill_studio_core::events::EventFilter,
    ) -> Result<Vec<skill_studio_core::events::EventRecord>, skill_studio_core::CoreError> {
        self.0.list(filter)
    }
    fn get(
        &self,
        id: &skill_studio_core::identity::EventId,
    ) -> Result<Option<skill_studio_core::events::EventRecord>, skill_studio_core::CoreError> {
        self.0.get(id)
    }
    fn backup_paths(
        &mut self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::EventId,
        paths: &[PathBuf],
    ) -> Result<skill_studio_core::events::BackupManifest, skill_studio_core::CoreError> {
        self.0.backup_paths(guard, id, paths)
    }
    fn record(
        &mut self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::EventId,
        draft: &skill_studio_core::events::EventDraft,
    ) -> Result<(), skill_studio_core::CoreError> {
        self.0.record(guard, id, draft)
    }
    fn finish(
        &mut self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::EventId,
        status: skill_studio_core::events::EventStatus,
        post_fingerprint: Option<skill_studio_core::identity::Fingerprint>,
    ) -> Result<(), skill_studio_core::CoreError> {
        self.0.finish(guard, id, status, post_fingerprint)
    }
    fn claim_revert(
        &mut self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        target: &skill_studio_core::identity::EventId,
        by: &skill_studio_core::identity::EventId,
    ) -> Result<bool, skill_studio_core::CoreError> {
        self.0.claim_revert(guard, target, by)
    }
    fn release_revert(
        &mut self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        target: &skill_studio_core::identity::EventId,
        restore: &skill_studio_core::identity::EventId,
    ) -> Result<bool, skill_studio_core::CoreError> {
        self.0.release_revert(guard, target, restore)
    }
    fn pending(
        &self,
    ) -> Result<Vec<skill_studio_core::events::EventRecord>, skill_studio_core::CoreError> {
        self.0.pending()
    }
    fn held_restore_claims(
        &self,
    ) -> Result<Vec<skill_studio_core::ports::HeldRestoreClaim>, skill_studio_core::CoreError> {
        self.0.held_restore_claims()
    }
    fn read_manifest(
        &self,
        backup_dir: &str,
    ) -> Result<skill_studio_core::events::BackupManifest, skill_studio_core::CoreError> {
        self.0.read_manifest(backup_dir)
    }
    fn read_backup_bytes(
        &self,
        backup_dir: &str,
        relative: &str,
    ) -> Result<Vec<u8>, skill_studio_core::CoreError> {
        self.0.read_backup_bytes(backup_dir, relative)
    }
    fn read_backup_files(
        &self,
        backup_dir: &str,
        relative: &str,
    ) -> Result<Vec<skill_studio_core::fsops::StageFile>, skill_studio_core::CoreError> {
        self.0.read_backup_files(backup_dir, relative)
    }
    fn patch_payload(
        &mut self,
        guard: &skill_studio_core::ports::ExclusiveGuard,
        id: &skill_studio_core::identity::EventId,
        patch: serde_json::Value,
    ) -> Result<(), skill_studio_core::CoreError> {
        self.0.patch_payload(guard, id, patch)
    }
}

/// Flow: Copy-update `lambda` through a history that drops every inverse
/// patch (a crash right after the write), then undo the update.
/// Expectation: `lambda`'s `copies` row gets its old `content_hash` back
/// with the old bytes. Failure here means the undo entry only exists once
/// the post-write patch lands, so a crash in that window leaves undo
/// restoring the old folder under the new hash, which reads as unowned.
#[test]
fn undo_of_a_copy_update_restores_the_registry_row_without_the_post_write_patch() {
    let home = unique_temp_dir("update_undo_registry_without_patch");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_with_history(
        &home,
        Arc::new(RealFs::new()),
        Some(Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2"))),
        Arc::new(PatchlessHistory(SqliteHistoryOpener::new(
            home.join(".history").join("events.sqlite3"),
        ))),
    );
    install_copy(&rt, "lambda");
    let key = copy_row_key(&read_registry(&home), "lambda");
    let hash_before = read_registry(&home)["copies"][&key]["content_hash"].clone();
    let outcome = ops::update(&rt, &ctx(), &copy_request("lambda", "v2")).unwrap();
    assert_ne!(
        read_registry(&home)["copies"][&key]["content_hash"],
        hash_before,
        "setup: the update must change the row's hash"
    );

    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id,
            force: false,
        },
    )
    .unwrap();

    assert_eq!(
        read_registry(&home)["copies"][&key]["content_hash"],
        hash_before
    );

    std::fs::remove_dir_all(&home).ok();
}

const SIBLINGS_TOML: &str = "version = 1\n\n[[skills]]\nname = \"alpha\"\nsource = \"o/r\"\nref = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n\n[[skills]]\nname = \"beta\"\nsource = \"o/r\"\n";

/// Two declared skills, `alpha` pinned and `beta` not, both at v1 with the
/// dotagents files beside them. The fake install rewrites both folders.
fn siblings_home(name: &str) -> PathBuf {
    let home = unique_temp_dir(name);
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "alpha", "v1");
    seed_installed_skill(&home, "beta", "v1");
    seed_dotagents_files(&home, SIBLINGS_TOML);
    home
}

fn pinned_alpha_update(rt: &Runtime) -> UpdateOutcome {
    let mut req = cli_request("alpha", InstallMethod::Dotagents);
    req.ref_pin = Some("b".repeat(40));
    ops::update(rt, &ctx(), &req).unwrap()
}

fn skill_body(home: &std::path::Path, skill: &str) -> String {
    std::fs::read_to_string(
        home.join(UNIVERSAL_ROOT_RELATIVE)
            .join(skill)
            .join("SKILL.md"),
    )
    .unwrap()
}

fn undo(
    rt: &Runtime,
    event_id: skill_studio_core::identity::EventId,
    force: bool,
) -> Result<skill_studio_core::dto::RestoreOutcome, skill_studio_core::CoreError> {
    ops::restore_event(rt, &ctx(), &RestoreRequest { event_id, force })
}

/// A sibling edit and a new declaration survive both directions.
#[test]
fn undoing_a_dotagents_update_leaves_sibling_edits_alone() {
    let home = siblings_home("update_siblings_edit");
    let rt = runtime_for(&home, "v2");
    let outcome = pinned_alpha_update(&rt);
    assert!(skill_body(&home, "beta").contains("Body at v1"));
    let config = home.join(".agents/agents.toml");
    let lock = home.join(".agents/agents.lock");
    let more = "\n[[skills]]\nname = \"mine\"\nsource = \"o/r\"\n";
    let after = std::fs::read_to_string(&config).unwrap() + more;
    assert!(after.contains(&"b".repeat(40)));
    std::fs::write(&config, &after).unwrap();
    std::fs::write(
        &lock,
        std::fs::read_to_string(&lock).unwrap() + "\n[plugins.mine]\nsource = \"o/r\"\n",
    )
    .unwrap();
    std::fs::write(dir_of(&home, "beta").join("SKILL.md"), "my edit").unwrap();
    let restored = undo(&rt, outcome.event_id, false).unwrap();
    assert!(skill_body(&home, "alpha").contains("Body at v1"));
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        format!("{SIBLINGS_TOML}{more}")
    );
    assert!(std::fs::read_to_string(&lock)
        .unwrap()
        .contains("[plugins.mine]"));
    undo(&rt, restored.restore_event_id, false).unwrap();
    assert!(skill_body(&home, "alpha").contains("Body at v2"));
    assert_eq!(skill_body(&home, "beta"), "my edit");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), after);
    std::fs::remove_dir_all(&home).unwrap();
}

/// Flow: `alpha` has a shared copy and the user's own, different copy in
/// Claude Code's folder; `npx skills update` rewrites both. Undo must bring
/// the user's text back, and the links `npm install` made in the skill.
/// The CLI also drops Grok Build's and Amp's links to the shared copy, which
/// must come back. Fails when only the shared copy was backed up, or when a link inside
/// a backup stops the undo.
#[test]
fn undoing_a_skills_update_restores_an_agents_own_copy_and_the_links_inside_a_skill() {
    let home = siblings_home("update_agent_copy_undo");
    let bin = dir_of(&home, "alpha").join("node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink("../tsx/cli.mjs", bin.join("tsx")).unwrap();
    let own = home.join(".claude/skills/alpha/SKILL.md");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    let mine = "---\nname: alpha\ndescription: mine\n---\nMy own steps.\n";
    std::fs::write(&own, mine).unwrap();
    let links = [".grok/skills/alpha", ".config/agents/skills/alpha"].map(|link| home.join(link));
    for link in &links {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(dir_of(&home, "alpha"), link).unwrap();
    }
    let npx = FakeNpxUpdateSpawner::new(home.clone(), "v2").copying_into(&[".claude/skills"]);
    let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(Arc::new(npx)));
    let outcome = ops::update(&rt, &ctx(), &cli_request("alpha", InstallMethod::SkillsSh)).unwrap();
    assert_ne!(std::fs::read_to_string(&own).unwrap(), mine);
    assert!(links.iter().all(|link| link.join("SKILL.md").exists()));

    undo(&rt, outcome.event_id, false).unwrap();

    assert_eq!(std::fs::read_to_string(&own).unwrap(), mine);
    assert!(links.iter().all(|link| link.join("SKILL.md").exists()));
    assert_eq!(
        std::fs::read_link(bin.join("tsx")).unwrap(),
        PathBuf::from("../tsx/cli.mjs")
    );
    assert!(skill_body(&home, "alpha").contains("Body at v1"));
    assert!(skill_body(&home, "beta").contains("Body at v1"));

    std::fs::remove_dir_all(&home).ok();
}

/// A later edit to this pin requires consent. Redo restores the edit.
#[test]
fn undo_checks_the_updated_pin_and_redo_restores_its_later_edit() {
    let home = siblings_home("update_pin_drift");
    let rt = runtime_for(&home, "v2");
    let outcome = pinned_alpha_update(&rt);
    let path = home.join(".agents/agents.toml");
    let edited = SIBLINGS_TOML.replace(&"a".repeat(40), "main");
    std::fs::write(&path, &edited).unwrap();
    assert_eq!(
        undo(&rt, outcome.event_id.clone(), false).unwrap_err().code,
        ErrorCode::DriftConflict
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
    let forced = undo(&rt, outcome.event_id, true).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SIBLINGS_TOML);
    undo(&rt, forced.restore_event_id, false).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
    std::fs::remove_dir_all(&home).unwrap();
}

/// A redirected declaration must never overwrite another file.
#[cfg(unix)]
#[test]
fn forced_undo_refuses_a_redirected_declaration() {
    let home = siblings_home("update_extra_became_link");
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2"))),
    );
    let outcome = pinned_alpha_update(&rt);
    let toml = home.join(".agents/agents.toml");
    let target = home.join("user-target.toml");
    std::fs::write(&target, "user bytes\n").unwrap();
    std::fs::remove_file(&toml).unwrap();
    std::os::unix::fs::symlink(&target, &toml).unwrap();

    assert_eq!(
        undo(&rt, outcome.event_id, true).unwrap_err().code,
        ErrorCode::DriftConflict
    );
    assert!(toml.is_symlink());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "user bytes\n");

    std::fs::remove_dir_all(&home).ok();
}

/// `update_all_refuses_a_parked_dotagents_skill_after_an_install_or_runs_the_cli_for_it`:
/// a parked skill that the earlier install would cover is still an error
/// item, as it is for a single update. Its live folder must stay absent.
#[test]
fn update_all_refuses_a_parked_dotagents_skill_after_an_install_or_runs_the_cli_for_it() {
    let home = unique_temp_dir("update_all_dotagents_parked");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "delta", "v1");
    seed_dotagents_files(&home, DECLARED_TOML);
    let parked = home.join(".agents/skills-parked/other");
    std::fs::create_dir_all(&parked).unwrap();
    std::fs::write(parked.join("SKILL.md"), "parked").unwrap();
    // A scope-wide install recreates declared skills even when their live folders are absent.
    let spawner =
        Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2").installing_new(&["other"]));
    let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner.clone()));

    let requests = vec![
        cli_request("delta", InstallMethod::Dotagents),
        cli_request("other", InstallMethod::Dotagents),
    ];
    let result = ops::update_all(&rt, &ctx(), &requests, |_, _| {}).unwrap();

    assert!(result.items[0].outcome.is_some());
    assert!(result.items[1].outcome.is_none());
    assert!(result.errors["other"].contains("is parked"));
    assert_eq!(spawner.recorded.lock().unwrap().len(), 1);

    let live = dir_of(&home, "other");
    let was_recreated = live.symlink_metadata().is_ok();
    let parked_contents = std::fs::read_to_string(parked.join("SKILL.md")).unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(
        !was_recreated,
        "dotagents recreated the parked skill at {}",
        live.display()
    );
    assert_eq!(parked_contents, "parked");
}

/// Updates the files, and then the update fails.
struct LateFailureSpawner {
    delegate: FakeNpxUpdateSpawner,
    fs: Arc<FailingFs>,
    /// `npx` itself fails, or the read that checks its work.
    npx_fails: bool,
}

impl ProcessSpawner for LateFailureSpawner {
    fn run(
        &self,
        spec: &ProcessSpec,
        cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        let mut output = self.delegate.run(spec, cancel)?;
        if self.npx_fails {
            output.status = Some(1);
            return Ok(output);
        }
        // Fail verification only once the live folder has been exchanged.
        self.fs.fail_read_when_present(
            self.delegate.home.join(".agents/.skill-lock.json"),
            self.delegate
                .home
                .join(".agents/skills/.skill-studio-update-backups"),
        );
        Ok(output)
    }
}

#[test]
fn an_update_that_fails_after_it_replaced_files_returns_a_working_undo_or_strands_the_new_files() {
    for (npx_fails, code) in [
        (false, ErrorCode::Incomplete),
        (true, ErrorCode::ExecutionFailed),
    ] {
        let home = unique_temp_dir("update_final_read_failure");
        seed_installed_skill(&home, "alpha", "v1");
        let before = std::fs::read(dir_of(&home, "alpha").join("SKILL.md")).unwrap();
        let fs = Arc::new(FailingFs::wrap(Arc::new(RealFs::new())));
        let rt = runtime_with(
            &home,
            fs.clone(),
            Some(Arc::new(LateFailureSpawner {
                npx_fails,
                delegate: FakeNpxUpdateSpawner::new(home.clone(), "v2")
                    .linking_into(&[".claude/skills"]),
                fs,
            })),
        );
        std::fs::write(
        home.join(".agents/.skill-lock.json"),
        r#"{"version":3,"skills":{"alpha":{"source":"owner/repo","sourceType":"github","sourceUrl":"https://github.com/owner/repo","skillFolderHash":"fixture","installedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z"}}}"#,
    )
    .unwrap();
        let request = serde_json::from_value(serde_json::json!({"skills": ["alpha"]})).unwrap();
        let answer = skill_studio_core::agent::update_skills::update(&rt, &ctx(), &request);
        let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].status, "failed");
        if npx_fails {
            let error = answer.unwrap_err();
            assert_eq!(error.code, code);
            assert!(error.message.contains("alpha"));
            assert!(
                error.completed_events().is_empty(),
                "only the temporary installation changed"
            );
        } else {
            let answer = answer.unwrap();
            let failed = answer
                .failed
                .as_ref()
                .expect("verification failed after the exchange");
            assert_eq!(failed.code, code, "{failed:?}");
            assert!(answer.warnings.iter().any(|text| text.contains("alpha")));
            let handle = answer.undo.expect("an undo handle for the files it wrote");
            let undo = serde_json::from_value(serde_json::json!({"handle": handle})).unwrap();
            skill_studio_core::agent::writes::undo(&rt, &ctx(), &undo).unwrap();
        }
        assert_eq!(
            std::fs::read(dir_of(&home, "alpha").join("SKILL.md")).unwrap(),
            before
        );
        let link = home.join(".claude/skills/alpha");
        assert!(link.symlink_metadata().is_err(), "left on for Claude Code");
        std::fs::remove_dir_all(home).unwrap();
    }
}

/// Stands in for an app that quits, or a Mac that restarts, while it waits
/// for `npx skills`: the call never returns, and the CLI wrote nothing.
struct QuitsBeforeTheCliWrites;

impl ProcessSpawner for QuitsBeforeTheCliWrites {
    fn run(
        &self,
        _spec: &ProcessSpec,
        _cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        panic!("the app quit");
    }
}

/// The app quits while an update of a project's skill waits for `npx skills`,
/// before the CLI changed anything. Fails if Undo of that update then refuses
/// without `force`, or if the skill's folder or the project's lock row differ
/// from before the update. The skill is installed by copy, so the update saves
/// Claude Code's own copy and Undo rewrites it: fails if Undo runs without
/// `force` over an edit saved there after the app quit.
#[test]
fn undo_of_a_project_update_cut_off_before_the_cli_wrote_anything_needs_no_force() {
    for edited_since in [false, true] {
        let home = unique_temp_dir("update_cut_off_before_the_cli");
        let project = home.join("proj");
        seed_installed_skill(&project, "alpha", "v1");
        let skill_file = dir_of(&project, "alpha").join("SKILL.md");
        let own_copy = project.join(".claude/skills/alpha/SKILL.md");
        std::fs::create_dir_all(own_copy.parent().unwrap()).unwrap();
        std::fs::write(&own_copy, "---\nname: alpha\ndescription: mine\n---\n").unwrap();
        let lock_file = project.join("skills-lock.json");
        std::fs::write(
            &lock_file,
            r#"{"version":1,"skills":{"alpha":{"source":"owner/repo","sourceType":"github","computedHash":"fixture","installMode":"copy"}}}"#,
        )
        .unwrap();
        let lock = || -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(&lock_file).unwrap()).unwrap()
        };
        let (skill_before, lock_before) = (std::fs::read(&skill_file).unwrap(), lock());
        let mut scope = RuntimeScope::fixture(&home);
        scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
            paths: vec![project.clone()],
        };
        let rt = runtime_in(
            &scope,
            &home,
            Arc::new(RealFs::new()),
            Some(Arc::new(QuitsBeforeTheCliWrites)),
            Arc::new(SqliteHistoryOpener::new(
                home.join(".history").join("events.sqlite3"),
            )),
        );
        let mut request = cli_request("alpha", InstallMethod::SkillsSh);
        request.scope =
            RootScope::Project(skill_studio_core::identity::ProjectRef(project.clone()));
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ops::update(&rt, &ctx(), &request)
        }))
        .unwrap_err();
        if edited_since {
            std::fs::write(&own_copy, "edited after the app quit").unwrap();
        }
        let own_before = std::fs::read(&own_copy).unwrap();

        let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
        let undone = undo(&rt, events[0].id.clone(), false);

        if edited_since {
            assert_eq!(undone.unwrap_err().code, ErrorCode::DriftConflict);
        } else {
            undone.unwrap();
        }
        assert_eq!(std::fs::read(&own_copy).unwrap(), own_before);
        assert_eq!(std::fs::read(&skill_file).unwrap(), skill_before);
        assert_eq!(lock(), lock_before);
        std::fs::remove_dir_all(&home).ok();
    }
}

#[test]
fn a_second_process_updating_the_same_skill_gets_busy_with_pid_and_age_or_corrupts_the_folder() {
    use std::io::{BufRead, Read, Write};
    use std::process::{Command, Stdio};
    use std::time::Duration;
    const HOLDER_HOME: &str = "SKILL_STUDIO_UPDATE_LEASE_HOLDER_HOME";
    if let Some(home) = std::env::var_os(HOLDER_HOME) {
        let home = PathBuf::from(home);
        let lease = FileLease::new(home.join(".leases"));
        let _guard = lease
            .acquire(
                &[LeaseKey {
                    canonical_root: home,
                }],
                LeaseMode::Exclusive,
                Duration::ZERO,
            )
            .unwrap();
        writeln!(std::io::stdout(), "ready").unwrap();
        std::io::stdout().flush().unwrap();
        let mut release = [0];
        std::io::stdin().read_exact(&mut release).unwrap();
        return;
    }
    let home = unique_temp_dir("update_two_processes");
    seed_installed_skill(&home, "alpha", "v1");
    let home = home.canonicalize().unwrap();
    let file = dir_of(&home, "alpha").join("SKILL.md");
    let before = std::fs::read(&file).unwrap();
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "update::a_second_process_updating_the_same_skill_gets_busy_with_pid_and_age_or_corrupts_the_folder", "--nocapture"])
        .env(HOLDER_HOME, &home).env("HOME", &home)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdout = std::io::BufReader::new(holder.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(
            stdout.read_line(&mut line).unwrap(),
            0,
            "holder exited before readiness"
        );
        if line.trim() == "ready" {
            break;
        }
    }
    let mut rt = runtime_for(&home, "v2");
    rt.scope.raw.write_timeout_ms = 0;
    let error =
        ops::update(&rt, &ctx(), &cli_request("alpha", InstallMethod::SkillsSh)).unwrap_err();
    holder.stdin.take().unwrap().write_all(b"x").unwrap();
    assert!(holder.wait().unwrap().success());
    assert_eq!(error.code, ErrorCode::ScopeBusy);
    let busy = error.busy.expect("ScopeBusy names its holder and age");
    assert_eq!(busy.pid, holder.id());

    assert_eq!(std::fs::read(file).unwrap(), before);
    assert!(!home.join(".history/events.sqlite3").exists());
    std::fs::remove_dir_all(home).unwrap();
}

/// The request the desktop sends after its edit check: every folder the
/// update replaces, as it is when the user confirms.
fn confirmed_request(rt: &Runtime, skill: &str, method: InstallMethod) -> UpdateRequest {
    let request = cli_request(skill, method);
    let seen = ops::update_replaced_folders(rt, &request)
        .into_iter()
        .filter_map(|path| {
            let tree_hash =
                skill_studio_core::tree_hash::tree_hash_ignoring_junk(&RealFs::new(), &path)
                    .ok()?;
            Some(skill_studio_core::dto::ExpectedFolder { path, tree_hash })
        })
        .collect();
    UpdateRequest {
        expected_folders: Some(seen),
        allow_reported_source: false,
        ..request
    }
}

/// Flow: the user confirms an update of a skills.sh skill that also has a
/// real copy in Claude Code's folder and one in Trae's (an agent only
/// the skills CLI knows), then something changes before the update runs: an
/// edit saved to the skill, an edit saved to either agent's copy, or the
/// skill's folder removed. Expectation: the update is refused
/// with `stale_proposal`, the CLI never runs, no journal row is written and
/// the edit is still on disk; the same request with nothing changed updates.
/// Failure: the update replaces content the user never saw.
#[test]
fn update_refuses_a_folder_that_changed_after_it_was_confirmed_or_replaces_unseen_content() {
    for change in [
        "skill edited",
        "agent copy edited",
        "cli-only agent copy edited",
        "skill removed",
        "nothing",
    ] {
        let home = unique_temp_dir(&format!("update_confirmed_{}", change.replace(' ', "_")));
        std::fs::create_dir_all(&home).unwrap();
        seed_installed_skill(&home, "delta", "v1");
        let agent_copy = home.join(".claude/skills/delta");
        let cli_only_copy = home.join(".trae/skills/delta");
        for copy in [&agent_copy, &cli_only_copy] {
            std::fs::create_dir_all(copy).unwrap();
            std::fs::write(copy.join("SKILL.md"), "the agent's copy").unwrap();
        }
        let spawner = Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2"));
        let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner.clone()));
        let req = confirmed_request(&rt, "delta", InstallMethod::SkillsSh);
        let skill_md = dir_of(&home, "delta").join("SKILL.md");
        let edited = match change {
            "skill edited" => Some(skill_md.clone()),
            "agent copy edited" => Some(agent_copy.join("SKILL.md")),
            "cli-only agent copy edited" => Some(cli_only_copy.join("SKILL.md")),
            _ => None,
        };
        if let Some(file) = &edited {
            std::fs::write(file, "my edit").unwrap();
        }
        if change == "skill removed" {
            std::fs::remove_dir_all(dir_of(&home, "delta")).unwrap();
        }

        let result = ops::update(&rt, &ctx(), &req);

        if change == "nothing" {
            result.unwrap();
            let on_disk = std::fs::read_to_string(&skill_md).unwrap();
            assert!(on_disk.contains("Body at v2"), "{on_disk}");
        } else {
            assert_eq!(
                result.unwrap_err().code,
                ErrorCode::StaleProposal,
                "{change}"
            );
            assert_eq!(spawner.recorded.lock().unwrap().len(), 0, "{change}");
            let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
            assert!(events.is_empty(), "{change}: no journal row");
            if let Some(file) = &edited {
                assert_eq!(
                    std::fs::read_to_string(file).unwrap(),
                    "my edit",
                    "{change}"
                );
            }
        }
        std::fs::remove_dir_all(&home).ok();
    }
}

/// One changed folder does not prevent a confirmed sibling from updating.
#[test]
fn an_update_only_publishes_the_dotagents_skills_still_as_confirmed() {
    let home = siblings_home("dotagents_confirmed");
    let spawner =
        Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2").installing_new(&["extra"]));
    let rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner.clone()));
    let requests =
        ["alpha", "beta"].map(|name| confirmed_request(&rt, name, InstallMethod::Dotagents));
    std::fs::write(dir_of(&home, "beta").join("SKILL.md"), "my edit").unwrap();
    let result = ops::update_all(&rt, &ctx(), &requests, |_, _| {}).unwrap();
    assert_eq!(
        result.items[1].error.as_ref().unwrap().code,
        ErrorCode::StaleProposal
    );
    assert_eq!(spawner.recorded.lock().unwrap().len(), 1);
    assert!(skill_body(&home, "alpha").contains("Body at v2"));
    assert_eq!(skill_body(&home, "beta"), "my edit");
    assert!(!dir_of(&home, "extra").exists());
    std::fs::remove_dir_all(&home).unwrap();
}

/// Hands out ids like `FakeIds`, and writes `text` to `file` when id number
/// `on` (from 0) is asked for: a save that lands while an update is under way.
struct WriteOnAnId {
    ids: FakeIds,
    asked: std::sync::atomic::AtomicUsize,
    on: usize,
    file: PathBuf,
    text: String,
}

impl WriteOnAnId {
    fn port(on: usize, file: &std::path::Path, text: &str) -> Arc<Self> {
        Arc::new(WriteOnAnId {
            ids: FakeIds::default(),
            asked: std::sync::atomic::AtomicUsize::new(0),
            on,
            file: file.to_path_buf(),
            text: text.to_string(),
        })
    }
}

impl skill_studio_core::ports::IdSource for WriteOnAnId {
    fn next_event_id(&self) -> skill_studio_core::identity::EventId {
        if self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == self.on {
            std::fs::create_dir_all(self.file.parent().unwrap()).unwrap();
            std::fs::write(&self.file, &self.text).unwrap();
        }
        self.ids.next_event_id()
    }
}

/// Switching the declared source while an update is running invalidates it.
#[test]
fn dotagents_refuses_a_declaration_changed_during_update() {
    let home = siblings_home("changed_declaration");
    let mut rt = runtime_for(&home, "v2");
    let request = confirmed_request(&rt, "beta", InstallMethod::Dotagents);
    rt.ports.ids = WriteOnAnId::port(
        0,
        &home.join(".agents/agents.toml"),
        &SIBLINGS_TOML.replace("o/r", "o/new"),
    );
    let error = ops::update(&rt, &ctx(), &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::StaleProposal);
    assert!(skill_body(&home, "beta").contains("Body at v1"));
    std::fs::remove_dir_all(&home).unwrap();
}

/// Flow: Update all on two skills.sh skills, which share one `npx skills
/// update`. While the second is still being backed up, the user saves an
/// edit to the first, or makes a copy of it in Claude Code's folder.
/// Expectation: the first is left out of the command and what the user
/// wrote stays; the second updates. Failure: the first was checked too
/// early, or against an old list of folders, so the command replaces
/// something its backup does not hold.
#[test]
fn update_all_leaves_out_a_skill_changed_while_the_rest_of_the_batch_was_prepared() {
    for written in [".agents/skills/one/SKILL.md", ".claude/skills/one/SKILL.md"] {
        let home = unique_temp_dir("update_all_confirmed_late_change");
        std::fs::create_dir_all(&home).unwrap();
        seed_installed_skill(&home, "one", "v1");
        seed_installed_skill(&home, "two", "v1");
        let spawner = Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2"));
        let mut rt = runtime_with(&home, Arc::new(RealFs::new()), Some(spawner.clone()));
        let requests =
            ["one", "two"].map(|skill| confirmed_request(&rt, skill, InstallMethod::SkillsSh));
        let file = home.join(written);
        rt.ports.ids = WriteOnAnId::port(1, &file, "my edit");

        let outcome = ops::update_all(&rt, &ctx(), &requests, |_, _| {}).unwrap();

        assert_eq!(
            outcome.errors.keys().collect::<Vec<_>>(),
            ["one"],
            "{written}: {:?}",
            outcome.errors
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "my edit",
            "{written}"
        );
        let two = std::fs::read_to_string(dir_of(&home, "two").join("SKILL.md")).unwrap();
        assert!(two.contains("Body at v2"), "{written}: {two}");
        let commands = spawner.recorded.lock().unwrap();
        assert_eq!(commands.len(), 1, "{written}");
        assert!(
            !commands[0].0.contains(&"one".to_string()),
            "{written}: {:?}",
            commands[0].0
        );
        drop(commands);
        std::fs::remove_dir_all(&home).ok();
    }
}

/// Saves an edit to `edited` once the update's new files are staged beside
/// the skill, and never cancels.
struct SaveWhenTheNewFilesAreStaged {
    skills_root: PathBuf,
    edited: PathBuf,
    saved: std::sync::atomic::AtomicBool,
}

impl CancelToken for SaveWhenTheNewFilesAreStaged {
    fn is_cancelled(&self) -> bool {
        let staged = std::fs::read_dir(&self.skills_root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                std::fs::read_to_string(entry.path().join("SKILL.md"))
                    .is_ok_and(|text| text.contains("Body at v2"))
            });
        if staged && !self.saved.swap(true, std::sync::atomic::Ordering::SeqCst) {
            std::fs::write(&self.edited, "my edit").unwrap();
        }
        false
    }
}

/// Flow: a confirmed update that Skill Studio writes itself (`Copy`): the
/// new files are staged, then swapped in. The user saves an edit once they
/// are staged. Expectation: no swap; the edit stays. Failure: the folder
/// was last checked before staging, so the swap replaces the edit.
#[test]
fn a_copy_update_does_not_swap_over_an_edit_saved_while_its_files_were_staged() {
    let home = unique_temp_dir("update_copy_confirmed_late_edit");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "delta", "v1");
    let rt = runtime_for(&home, "v2");
    let request = UpdateRequest {
        expected_folders: confirmed_request(&rt, "delta", InstallMethod::Copy).expected_folders,
        ..copy_request("delta", "v2")
    };
    let edited = dir_of(&home, "delta").join("SKILL.md");
    let mut context = ctx();
    context.cancel = Arc::new(SaveWhenTheNewFilesAreStaged {
        skills_root: home.join(UNIVERSAL_ROOT_RELATIVE),
        edited: edited.clone(),
        saved: std::sync::atomic::AtomicBool::new(false),
    });

    let error = ops::update(&rt, &context, &request).unwrap_err();

    assert_eq!(error.code, ErrorCode::StaleProposal);
    assert_eq!(std::fs::read_to_string(&edited).unwrap(), "my edit");
    std::fs::remove_dir_all(&home).ok();
}
