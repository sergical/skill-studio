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
    InstallFile, InstallMethod, RestoreRequest, UpdateOutcome, UpdateRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{RootScope, SkillName};
use skill_studio_core::ops;
use skill_studio_core::ports::{
    CancelToken, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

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
            // `dotagents install` refreshes every declared entry: rewrite
            // each folder already in the skills root, and the lock file.
            let root = cwd.join(UNIVERSAL_ROOT_RELATIVE);
            let lock_dir = if spec.cwd.is_some() {
                cwd.clone()
            } else {
                cwd.join(".agents")
            };
            std::fs::write(lock_dir.join("agents.lock"), "# rewritten by install\n").unwrap();
            // Only declared entries are refreshed, so a folder `agents.toml`
            // does not name stays as it was.
            let declared = std::fs::read_to_string(lock_dir.join("agents.toml")).unwrap();
            std::fs::read_dir(root)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| declared.contains(&format!("name = \"{name}\"")))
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
    }
}

const LOCK_BEFORE: &str = "# lock before the update\n";

/// Writes `<home>/.agents/agents.toml` and its `agents.lock` beside it.
fn seed_dotagents_files(home: &std::path::Path, toml: &str) {
    let dir = home.join(".agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("agents.toml"), toml).unwrap();
    std::fs::write(dir.join("agents.lock"), LOCK_BEFORE).unwrap();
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

const SIBLINGS_TOML: &str = "version = 1\n\n[[skills]]\nname = \"alpha\"\nsource = \"o/r\"\nref = \"aaa\"\n\n[[skills]]\nname = \"beta\"\nsource = \"o/r\"\n";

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
    req.ref_pin = Some("bbb".to_string());
    ops::update(rt, &ctx(), &req).unwrap()
}

fn undo(
    rt: &Runtime,
    event_id: skill_studio_core::identity::EventId,
    force: bool,
) -> Result<skill_studio_core::dto::RestoreOutcome, skill_studio_core::CoreError> {
    ops::restore_event(rt, &ctx(), &RestoreRequest { event_id, force })
}

/// Flow: the first dotagents update creates `agents.lock`. Undo must remove
/// it. When a symlink replaced it before a forced undo, the symlink goes
/// and the file it pointed at survives. Fails when undo follows the link
/// and deletes its target.
#[test]
fn undoing_a_first_time_lock_removes_it_and_a_replacing_symlink_never_loses_its_target() {
    for replaced_by_link in [false, true] {
        let home = unique_temp_dir("update_first_lock");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        seed_installed_skill(&home, "alpha", "v1");
        seed_installed_skill(&home, "beta", "v1");
        std::fs::write(home.join(".agents/agents.toml"), SIBLINGS_TOML).unwrap();
        let rt = runtime_with(
            &home,
            Arc::new(RealFs::new()),
            Some(Arc::new(FakeNpxUpdateSpawner::new(home.clone(), "v2"))),
        );
        let outcome = pinned_alpha_update(&rt);
        let lock = home.join(".agents/agents.lock");
        assert!(lock.is_file());
        let outside = home.join("outside.txt");
        if replaced_by_link {
            std::fs::write(&outside, "keep me\n").unwrap();
            std::fs::remove_file(&lock).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&outside, &lock).unwrap();
        }

        undo(&rt, outcome.event_id, replaced_by_link).unwrap();

        assert!(
            lock.symlink_metadata().is_err(),
            "lock must be gone (link: {replaced_by_link})"
        );
        if replaced_by_link {
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep me\n");
        }

        std::fs::remove_dir_all(&home).ok();
    }
}

/// Flow: the install creates the declared `beta`; the user then replaces it
/// with a link to a folder outside the scope holding their own files; a
/// forced undo must take the link down and leave that folder alone. Fails
/// when removing the created extra path follows the link and deletes the
/// user's data.
#[cfg(unix)]
#[test]
fn forced_undo_leaves_a_link_target_outside_scope_alone_or_deletes_user_data() {
    let home = unique_temp_dir("update_remove_extra_link");
    std::fs::create_dir_all(&home).unwrap();
    seed_installed_skill(&home, "alpha", "v1");
    seed_dotagents_files(&home, SIBLINGS_TOML);
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(Arc::new(
            FakeNpxUpdateSpawner::new(home.clone(), "v2").installing_new(&["beta"]),
        )),
    );
    let outcome = pinned_alpha_update(&rt);
    let outside = unique_temp_dir("update_remove_extra_outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("SKILL.md"), "outside beta\n").unwrap();
    let beta = home.join(UNIVERSAL_ROOT_RELATIVE).join("beta");
    std::fs::remove_dir_all(&beta).unwrap();
    std::os::unix::fs::symlink(&outside, &beta).unwrap();

    undo(&rt, outcome.event_id, true).unwrap();

    assert!(
        std::fs::symlink_metadata(&beta).is_err(),
        "Undo must remove the created link itself"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("SKILL.md")).unwrap(),
        "outside beta\n"
    );

    std::fs::remove_dir_all(&home).ok();
    std::fs::remove_dir_all(&outside).ok();
}

/// Flow: after the update, `agents.toml` becomes a link to another file in
/// the scope; a forced undo must replace the link with a plain file holding
/// the v1 bytes and leave the link's target as the user wrote it. Fails when
/// undo writes through the link into the target, or keeps the link.
#[cfg(unix)]
#[test]
fn forced_undo_replaces_a_linked_extra_file_with_a_plain_file_or_writes_into_the_target() {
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

    undo(&rt, outcome.event_id, true).unwrap();

    assert!(
        !std::fs::symlink_metadata(&toml)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link must be replaced by a plain file"
    );
    assert_eq!(std::fs::read_to_string(&toml).unwrap(), SIBLINGS_TOML);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "user bytes\n");

    std::fs::remove_dir_all(&home).ok();
}
