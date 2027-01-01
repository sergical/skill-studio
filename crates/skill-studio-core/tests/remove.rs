// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so the
// same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for `ops::remove`.
//!
//! Covers all four mutable owner kinds (`Copy`, `Fork`, `Dotagents`,
//! `SkillsSh`): `Copy`/`Fork` resolve through `ops::install`'s own registry
//! bookkeeping, and `Dotagents`/`SkillsSh` are classified by hand-writing the
//! same ledger files the real `npx skills`/`npx -y @sentry/dotagents` CLIs
//! leave behind (`.agents/.skill-lock.json`, `agents.lock`/`agents.toml`) -
//! `FakeNpxSpawner` itself only ever writes the skill's own tree, matching
//! the real CLI's actual scope.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use skill_studio_core::dto::{
    InstallFile, InstallMethod, InstallOutcome, InstallRequest, ListEventsRequest, RemoveRequest,
    RestoreRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{
    DeploymentId, EventId, LifecycleOwnerKind, RootKind, RootScope, SkillName,
};
use skill_studio_core::ops;
use skill_studio_core::ports::{
    CancelToken, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FailingFs, FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";
const QUARANTINE_DIR_NAME: &str = ".skill-studio-quarantine";
const CLAUDE_ROOT_RELATIVE: &str = ".claude/skills";
/// A second, non-Claude harness root - round 3, N4: the real
/// `npx skills remove`/`npx -y @sentry/dotagents remove` only ever detects
/// and deletes the harnesses it knows about, so a link under a root it does
/// not touch is exactly the "harness the CLI does not detect" case
/// `remove_and_link`'s own link loop must still reach and remove.
const CODEX_ROOT_RELATIVE: &str = ".codex/skills";

/// Stands in for `npx skills add|remove <name> ...` / `npx -y
/// @sentry/dotagents add|remove <name> ...`: `add` writes a minimal
/// `SKILL.md` the same shape `tests/install.rs`'s own fake spawner does;
/// `remove` deletes that same directory and drops the skill's own
/// `.skill-lock.json` entry, when one exists - both real `npx ... remove`
/// side effects this op's own post-call check (`remove_via_cli`) relies on.
/// One `npx` call: its argv, working folder, and extra environment.
type RecordedCall = (Vec<String>, Option<PathBuf>, Vec<(String, String)>);

struct FakeNpxSpawner {
    home: PathBuf,
    recorded: Mutex<Vec<RecordedCall>>,
    /// Set by [`FakeNpxSpawner::fail_next_call`]: the next `run` call
    /// returns a nonzero exit before touching disk, simulating an `npx`
    /// process crashing before it deletes anything - the CLI-based
    /// counterpart to `FailingFs::fail_next_rename` for `Copy`/`Fork`.
    fail_next: AtomicBool,
    /// Set by [`FakeNpxSpawner::clear_cli_agent_folders`]: `remove` also deletes
    /// `<agent skills folder>/<name>` for every agent skills CLI 1.7.0 knows, the way the real
    /// CLI does (`rm -rf` on a real folder, unlink on a symlink).
    clears_cli_agent_folders: AtomicBool,
    /// The env the host process would pass down: the real adapter inherits it, and
    /// `ProcessSpec.env` only overlays it.
    inherited_env: Mutex<Vec<(String, String)>>,
    /// Set by [`FakeNpxSpawner::fail_next_call_after_deleting`]: the next `remove` deletes
    /// everything it would, then exits nonzero, as a timeout or crash at the end of the run.
    fail_after_clearing: AtomicBool,
}

impl FakeNpxSpawner {
    fn new(home: PathBuf) -> Self {
        FakeNpxSpawner {
            home,
            recorded: Mutex::new(Vec::new()),
            fail_next: AtomicBool::new(false),
            clears_cli_agent_folders: AtomicBool::new(false),
            inherited_env: Mutex::new(Vec::new()),
            fail_after_clearing: AtomicBool::new(false),
        }
    }

    fn fail_next_call_after_deleting(&self) {
        self.fail_after_clearing.store(true, Ordering::SeqCst);
    }

    fn inherit_env(&self, key: &str, value: &Path) {
        self.inherited_env
            .lock()
            .unwrap()
            .push((key.to_string(), value.display().to_string()));
    }

    fn clear_cli_agent_folders(&self) {
        self.clears_cli_agent_folders.store(true, Ordering::SeqCst);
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
            .push((spec.args.clone(), spec.cwd.clone(), spec.env.clone()));
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Ok(ProcessOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: "simulated npx crash".to_string(),
                timed_out: false,
            });
        }
        let cwd = spec.cwd.clone().unwrap_or_else(|| self.home.clone());
        if let Some(idx) = spec.args.iter().position(|a| a == "remove") {
            // The name is `remove`'s own next argument for both kinds:
            // `skills remove <name> --yes [--global]` and `-y
            // @sentry/dotagents [--project] remove <name>` - never the
            // argv's last element, which is a trailing flag for `SkillsSh`.
            let name = spec.args[idx + 1].clone();
            let dir = cwd.join(UNIVERSAL_ROOT_RELATIVE).join(&name);
            std::fs::remove_dir_all(&dir).ok();
            // The real CLI removes every detected agent's link when no
            // `--agent` is given (skills CLI v1.5.23 `dist/cli.mjs:6217-
            // 6263`), not just the tree - `remove_and_link`'s own link loop
            // (round 2, B1) must treat a link this already deleted as
            // already-removed rather than an error.
            let claude_link = cwd.join(CLAUDE_ROOT_RELATIVE).join(&name);
            std::fs::remove_file(&claude_link).ok();
            if self.clears_cli_agent_folders.load(Ordering::SeqCst) {
                // A hand-written subset of the CLI's global agent folders, kept apart from
                // `cli_removal_targets` so a wrong table cannot hide behind itself. The hermes
                // folder moves with `HERMES_HOME`, as in the CLI, from the env the child gets:
                // what the process inherited, overlaid by `spec.env`.
                let mut effective = self.inherited_env.lock().unwrap().clone();
                for (key, value) in &spec.env {
                    effective.retain(|(k, _)| k != key);
                    if !value.is_empty() {
                        effective.push((key.clone(), value.clone()));
                    }
                }
                let hermes_home = effective
                    .iter()
                    .find(|(k, _)| k == "HERMES_HOME")
                    .map_or_else(|| cwd.join(".hermes"), |(_, v)| PathBuf::from(v));
                // skills 1.13.1 clears Antigravity's config folder, independent of pi's home.
                let mut targets: Vec<PathBuf> = [
                    ".continue/skills",
                    ".snowflake/cortex/skills",
                    ".trae/skills",
                    ".gemini/config/skills",
                ]
                .iter()
                .map(|folder| cwd.join(folder).join(&name))
                .collect();
                targets.push(hermes_home.join("skills").join(&name));
                for target in targets {
                    match std::fs::symlink_metadata(&target) {
                        Ok(facts) if facts.is_dir() => std::fs::remove_dir_all(&target).unwrap(),
                        Ok(_) => std::fs::remove_file(&target).unwrap(),
                        Err(_) => {}
                    }
                }
            }
            for lock_path in [".agents/.skill-lock.json", "skills-lock.json"] {
                let lock_path = cwd.join(lock_path);
                let Ok(bytes) = std::fs::read(&lock_path) else {
                    continue;
                };
                if let Ok(mut doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(skills) = doc.get_mut("skills").and_then(|v| v.as_object_mut()) {
                        skills.shift_remove(&name);
                    }
                    let _ = std::fs::write(&lock_path, serde_json::to_vec(&doc).unwrap());
                }
            }
            // The real `@sentry/dotagents remove` drops its own row from
            // `agents.lock`/`agents.toml` the same way `npx skills remove`
            // drops its `.skill-lock.json` row above - round 3, N5 needs
            // this so undo's provenance assertion sees a real "the CLI's own
            // lock entry is gone" state for `Dotagents`, not a stale row
            // this fake never touched. `mark_dotagents` only ever writes one
            // skill's row per test home, so dropping both files whole (never
            // called for a name that is not the one just marked) matches
            // this fixture's own scope, not a general TOML editor.
            let agents_lock_path = cwd.join(".agents").join("agents.lock");
            if std::fs::read_to_string(&agents_lock_path)
                .is_ok_and(|contents| contents.contains(&format!("[skills.{name}]")))
            {
                std::fs::remove_file(&agents_lock_path).ok();
                std::fs::remove_file(cwd.join(".agents").join("agents.toml")).ok();
            }
            if self.fail_after_clearing.swap(false, Ordering::SeqCst) {
                return Ok(ProcessOutput {
                    status: Some(1),
                    stdout: String::new(),
                    stderr: "simulated npx crash after deleting".to_string(),
                    timed_out: false,
                });
            }
        } else {
            let skill = spec
                .args
                .iter()
                .position(|a| a == "--skill" || a == "--name")
                .and_then(|i| spec.args.get(i + 1))
                .expect("--skill or --name flag with a value")
                .clone();
            let dir = cwd.join(UNIVERSAL_ROOT_RELATIVE).join(&skill);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {skill}\ndescription: installed by a fake CLI\n---\nBody.\n"),
            )
            .unwrap();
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
    runtime_with_clock(home, fs, spawner, Arc::new(FakeClock::at(0)))
}

/// [`runtime_with`], with the clock a caller supplies instead of a fresh
/// `FakeClock` at the epoch - round 2, N4: the age-cap test needs to
/// advance a clock it still holds a handle to after the runtime is built.
fn runtime_with_clock(
    home: &std::path::Path,
    fs: Arc<dyn skill_studio_core::ports::ScopeFs>,
    spawner: Option<Arc<dyn ProcessSpawner>>,
    clock: Arc<FakeClock>,
) -> Runtime {
    runtime_with_scope(&RuntimeScope::fixture(home), fs, spawner, clock)
}

fn runtime_with_scope(
    scope: &RuntimeScope,
    fs: Arc<dyn skill_studio_core::ports::ScopeFs>,
    spawner: Option<Arc<dyn ProcessSpawner>>,
    clock: Arc<FakeClock>,
) -> Runtime {
    let home = scope.home_root.clone();
    let history_root = home.join(".history");
    let db_path = history_root.join("events.sqlite3");
    let ports = Ports {
        fs,
        clock,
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

fn copy_request(skill: &str) -> InstallRequest {
    InstallRequest {
        skill: SkillName(skill.to_string()),
        method: InstallMethod::Copy,
        scope: RootScope::Global,
        harnesses: Vec::new(),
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
        save_as_preference: false,
        link_mode: skill_studio_core::dto::InstallLinkMode::Link,
        destination: skill_studio_core::identity::SkillDestination::Universal,
    }
}

/// Scans and finds `skill`'s universal-root deployment id, the shared tail
/// of every owner-kind setup below (`install_and_resolve`,
/// `mark_fork`/`mark_dotagents`/`mark_skills_sh`) - matching
/// `park_and_unpark.rs`'s own `universal_deployment_id`.
fn resolve_deployment_id(rt: &Runtime, skill: &str) -> DeploymentId {
    let inventory = ops::scan(rt, &ctx(), &skill_studio_core::dto::ScanRequest::default()).unwrap();
    inventory
        .skills
        .iter()
        .find(|s| s.name.0 == skill)
        .and_then(|s| {
            s.deployments
                .iter()
                .find(|d| d.root.kind == RootKind::Universal)
        })
        .unwrap_or_else(|| panic!("no universal deployment found for {skill}"))
        .id
        .clone()
}

/// Installs `skill` as a `Copy` deployment and returns its universal
/// deployment id, via the same `ops::install` -> `ops::scan` round trip
/// `park_and_unpark.rs`'s own `universal_deployment_id` uses.
fn install_and_resolve(rt: &Runtime, skill: &str) -> DeploymentId {
    let req = copy_request(skill);
    let InstallOutcome::Installed { .. } = ops::install(rt, &ctx(), &req).unwrap() else {
        panic!("expected Installed");
    };
    resolve_deployment_id(rt, skill)
}

/// Writes `skill`'s tree directly under the universal root, bypassing
/// `ops::install` entirely - `Dotagents`/`SkillsSh`/`Fork` setups build on
/// this instead of `install_and_resolve` because `ops::install`'s `Copy`
/// method itself writes a `copies` registry entry, which `classify_owner`
/// would then read back before ever reaching the ledger checks these owner
/// kinds depend on.
fn write_manual_universal_skill(home: &std::path::Path, skill: &str) {
    let dir = home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {skill}\ndescription: a manually placed skill\n---\nBody.\n"),
    )
    .unwrap();
}

/// Adds `skill` to `<home>/.agents/.skill-lock.json`, the ledger
/// `classify_owner` reads to classify a universal deployment as
/// `SkillsSh` (`lock_file::is_skill_installed`).
fn mark_skills_sh(home: &std::path::Path, skill: &str) {
    let agents_dir = home.join(".agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let lock_path = agents_dir.join(".skill-lock.json");
    let mut doc: serde_json::Value = std::fs::read(&lock_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({"version": 3, "skills": {}}));
    doc["skills"][skill] = serde_json::json!({
        "source": format!("owner/{skill}"),
        "sourceType": "github",
        "sourceUrl": format!("https://github.com/owner/{skill}"),
        "skillFolderHash": "deadbeef",
        "installedAt": "2024-01-01T00:00:00Z",
        "updatedAt": "2024-01-01T00:00:00Z",
    });
    std::fs::write(&lock_path, serde_json::to_vec(&doc).unwrap()).unwrap();
}

/// Adds `skill` to `<home>/.agents/agents.lock` and `agents.toml`, the
/// ledgers `classify_owner` reads to classify a universal deployment as
/// `Dotagents` (`ownership::read_dotagents_ledger`): an `agents.lock`
/// `[skills.<name>]` row alone yields `WildcardDotagents`, so both files
/// need the name for the real, non-wildcard `Dotagents` kind.
fn mark_dotagents(home: &std::path::Path, skill: &str) {
    let agents_dir = home.join(".agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("agents.lock"),
        format!("[skills.{skill}]\nsource = \"owner/{skill}\"\n"),
    )
    .unwrap();
    std::fs::write(
        agents_dir.join("agents.toml"),
        format!("[[skills]]\nname = \"{skill}\"\n"),
    )
    .unwrap();
}

/// Adds `skill` to `<home>/.agents/skill-studio.json`'s `forks` map, the
/// registry `classify_owner` reads to classify a universal deployment as
/// `Fork`. An empty `ForkRecord` (`{}`) matches any deployment id and
/// defaults its expected directory to `<home>/.agents/skills/<skill>` -
/// exactly where `write_manual_universal_skill` places it.
fn mark_fork(home: &std::path::Path, skill: &str) {
    let agents_dir = home.join(".agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let registry_path = agents_dir.join("skill-studio.json");
    let mut doc: serde_json::Value = std::fs::read(&registry_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    doc["forks"][skill] = serde_json::json!({});
    std::fs::write(&registry_path, serde_json::to_vec(&doc).unwrap()).unwrap();
}

/// Builds a `skill` deployment classified as `kind` and returns its
/// deployment id - the shared setup every four-kind loop in this file
/// drives, covering the `Copy`/`Fork`/`Dotagents`/`SkillsSh` owner kinds
/// `remove` treats as mutable (`LifecycleOwnerKind::is_mutable`).
fn setup_owner_kind(
    rt: &Runtime,
    home: &std::path::Path,
    kind: LifecycleOwnerKind,
    skill: &str,
) -> DeploymentId {
    match kind {
        LifecycleOwnerKind::Copy => install_and_resolve(rt, skill),
        LifecycleOwnerKind::Fork => {
            write_manual_universal_skill(home, skill);
            mark_fork(home, skill);
            resolve_deployment_id(rt, skill)
        }
        LifecycleOwnerKind::Dotagents => {
            write_manual_universal_skill(home, skill);
            mark_dotagents(home, skill);
            resolve_deployment_id(rt, skill)
        }
        LifecycleOwnerKind::SkillsSh => {
            write_manual_universal_skill(home, skill);
            mark_skills_sh(home, skill);
            resolve_deployment_id(rt, skill)
        }
        other => panic!("unsupported owner kind for remove test setup: {other:?}"),
    }
}

/// One skill is installed globally and in a project. The user removes one of
/// them, then runs undo, redo and undo. The project is inside the home folder,
/// then outside it, as on another disk.
/// Fails if a step leaves that copy's own lock row wrong (unknown fields
/// included), touches the other scope's lock file, or reorders other rows.
#[test]
fn remove_undo_redo_undo_moves_the_lock_row_of_its_own_scope_only() {
    let home = unique_temp_dir("remove_lock_row_cycle");
    remove_undo_redo_undo(&home, &home.join("proj"));
    let home = unique_temp_dir("remove_lock_row_cycle_outside");
    remove_undo_redo_undo(&home, &unique_temp_dir("remove_lock_row_cycle_project"));
}

fn remove_undo_redo_undo(home: &std::path::Path, project: &std::path::Path) {
    let fixture = project_install_at(home, project);
    write_skill_md(&home.join(UNIVERSAL_ROOT_RELATIVE).join("x"));
    let row = |source: &str| {
        serde_json::json!({
            "source": source,
            "sourceType": "github",
            "sourceUrl": "https://github.com/owner/x",
            "skillFolderHash": "deadbeef",
            "computedHash": "deadbeef",
            "installedAt": "2024-01-01T00:00:00Z",
            "updatedAt": "2024-01-01T00:00:00Z",
            "dismissed": true,
        })
    };
    let locks = [
        home.join(".agents/.skill-lock.json"),
        fixture.project.join("skills-lock.json"),
    ];
    for (lock, scope) in locks.iter().zip(["global", "project"]) {
        let mut doc = serde_json::json!({
            "version": 3,
            "skills": {
                "b": row("other/b"),
                "x": row(scope),
                "y": row("other/y"),
                "z": row("other/z"),
            },
        });
        // `npx skills` sorts the rows. In a file it did not write, the row goes last.
        if scope == "project" {
            doc["skills"] = serde_json::json!({
                "z": row("other/z"),
                "b": row("other/b"),
                "x": row(scope),
            });
        }
        std::fs::write(lock, serde_json::to_vec(&doc).unwrap()).unwrap();
    }
    let rows = || {
        locks.each_ref().map(|lock| {
            let doc: serde_json::Value =
                serde_json::from_slice(&std::fs::read(lock).unwrap()).unwrap();
            let rows = doc["skills"].as_object().unwrap().clone();
            rows.into_iter().collect::<Vec<_>>()
        })
    };
    let installed = rows();

    for scope in [0, 1] {
        let mut removed = installed.clone();
        removed[scope].retain(|(skill, _)| skill != "x");
        let outcome = if scope == 0 {
            fixture.remove_global_install()
        } else {
            fixture.remove_install()
        };
        let mut event_id = outcome.unwrap().event_id;
        assert_eq!(rows(), removed, "remove");
        for (step, expected) in [
            ("undo", &installed),
            ("redo", &removed),
            ("undo", &installed),
        ] {
            let request = RestoreRequest {
                event_id,
                force: false,
            };
            event_id = ops::restore_event(&fixture.rt, &ctx(), &request)
                .unwrap()
                .restore_event_id;
            assert_eq!(&rows(), expected, "{step}");
        }
    }
}

/// The user updates Skill Studio, then undoes a remove that an older version
/// recorded: its global lock row is in `lock_entry`, and the oldest events
/// have none. Fails if the folder or a saved row does not come back, or if a
/// row is made up for an event that saved none.
#[test]
fn undo_of_a_remove_recorded_by_an_older_version_restores_the_tree_and_its_saved_lock_row() {
    undo_old_format_remove(false);
    undo_old_format_remove(true);
}

fn undo_old_format_remove(saved_row: bool) {
    let home = unique_temp_dir(&format!("remove_undo_old_format_{saved_row}"));
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let skill = "lock-undo-old-format";
    write_manual_universal_skill(&home, skill);
    mark_skills_sh(&home, skill);
    let deployment_path = home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    let lock_path = home.join(".agents").join(".skill-lock.json");
    let row = |path: &std::path::Path| {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        doc["skills"].get(skill).cloned()
    };
    let expected = saved_row.then(|| row(&lock_path).unwrap());

    let id = {
        let mut store = rt
            .ports
            .history
            .open(
                &rt.scope,
                skill_studio_core::ports::HistoryAccess::ReadWrite,
            )
            .unwrap()
            .unwrap();
        let guard =
            skill_studio_core::ports::acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope)
                .unwrap();
        let id = rt.ports.ids.next_event_id();
        let manifest = store
            .backup_paths(&guard, &id, std::slice::from_ref(&deployment_path))
            .unwrap();
        let pre_fingerprint = manifest.entries.first().and_then(|e| e.fingerprint.clone());
        let mut inverse = serde_json::json!({
            "op": "restore_backup",
            "path": &deployment_path,
            "pre_fingerprint": pre_fingerprint
                .as_ref()
                .map_or_else(|| "absent".to_string(), |f| f.bare_hex().to_string()),
            "post_fingerprint": "absent",
        });
        if let Some(value) = &expected {
            inverse["lock_entry"] = serde_json::json!({ "skill": skill, "value": value });
        }
        store
            .record(
                &guard,
                &id,
                &skill_studio_core::events::EventDraft {
                    kind: skill_studio_core::events::EventKind::Remove,
                    skill: SkillName(skill.to_string()),
                    harness: None,
                    scope: Some("global".to_string()),
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: Some(inverse),
                    backup_dir: Some(manifest.backup_dir.clone()),
                },
            )
            .unwrap();
        store
            .finish(
                &guard,
                &id,
                skill_studio_core::events::EventStatus::Done,
                None,
            )
            .unwrap();
        id
    };

    // Simulate what a real `remove` (and the CLI it shells out to) already
    // did before this row existed: the tree is gone, and so is the lock row.
    std::fs::remove_dir_all(&deployment_path).unwrap();
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap();
    doc.get_mut("skills")
        .and_then(|s| s.as_object_mut())
        .and_then(|m| m.shift_remove(skill));
    std::fs::write(&lock_path, serde_json::to_vec(&doc).unwrap()).unwrap();

    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: id,
            force: false,
        },
    )
    .unwrap();

    assert!(
        deployment_path.join("SKILL.md").exists(),
        "an old-format event must still restore the tree"
    );
    assert_eq!(row(&lock_path), expected);
}

/// `undo_after_skills_sh_remove_keeps_a_lock_entry_recreated_before_the_undo_or_names_the_clobbered_row`
/// (item 10's race guard): the skill is reinstalled - a new lock row lands
/// under the same key - after `remove` but before the undo runs. Undo must
/// refuse and keep that new row exactly as it is, not overwrite it with the
/// one it saved: doing so would silently discard whatever the reinstall just
/// recorded (a new source, a new hash) in favor of stale data.
#[test]
fn undo_after_skills_sh_remove_keeps_a_lock_entry_recreated_before_the_undo_or_names_the_clobbered_row(
) {
    let home = unique_temp_dir("remove_undo_lock_entry_recreated");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let skill = "lock-undo-recreated";
    write_manual_universal_skill(&home, skill);
    mark_skills_sh(&home, skill);
    let lock_path = home.join(".agents").join(".skill-lock.json");
    let deployment_id = resolve_deployment_id(&rt, skill);

    let outcome = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();

    // The user reinstalled the skill (through the real CLI, not this op)
    // before undoing the remove - a fresh row under the same key.
    let reinstalled_entry = serde_json::json!({
        "source": format!("owner/{skill}"),
        "sourceType": "github",
        "sourceUrl": format!("https://github.com/owner/{skill}"),
        "skillFolderHash": "reinstalled-hash",
        "installedAt": "2024-06-01T00:00:00Z",
        "updatedAt": "2024-06-01T00:00:00Z",
    });
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap();
    doc["skills"][skill] = reinstalled_entry.clone();
    std::fs::write(&lock_path, serde_json::to_vec(&doc).unwrap()).unwrap();

    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id,
            force: false,
        },
    )
    .unwrap_err();

    let lock_after_undo: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap();
    let entry_after_undo = lock_after_undo.get("skills").and_then(|s| s.get(skill));
    assert_eq!(
        entry_after_undo,
        Some(&reinstalled_entry),
        "the row recreated before the undo must survive it untouched"
    );
}

/// `skills_sh_remove_fails_when_a_link_parent_is_unreadable_or_names_the_row_marked_done`
/// (round 3, B2): a `symlink_metadata` error that is not `NotFound` - here a
/// `PermissionDenied` on a link whose parent the fake CLI never touches -
/// must fail the row, not be swallowed the same way a genuinely absent link
/// is. Before B2, `remove_and_link`'s link loop skipped the link on *any*
/// `symlink_metadata` error, so this case reported `Done` with the link
/// still on disk.
#[test]
fn skills_sh_remove_fails_when_a_link_parent_is_unreadable_or_names_the_row_marked_done() {
    for kind in [LifecycleOwnerKind::SkillsSh, LifecycleOwnerKind::Dotagents] {
        let home = unique_temp_dir(&format!("remove_link_parent_unreadable_{kind:?}"));
        std::fs::create_dir_all(&home).unwrap();
        let failing_fs = Arc::new(FailingFs::wrap(Arc::new(RealFs::new())));
        let rt = runtime_with(
            &home,
            failing_fs.clone(),
            Some(Arc::new(FakeNpxSpawner::new(home.clone()))),
        );
        let skill = format!("unreadable-link-{kind:?}").to_lowercase();
        let deployment_id = setup_owner_kind(&rt, &home, kind, &skill);
        // A non-Claude harness root, so `FakeNpxSpawner`'s own `remove`
        // branch (which only ever touches `CLAUDE_ROOT_RELATIVE`) never
        // deletes this link itself - `remove_and_link`'s own loop must be
        // the one to reach it.
        let codex_dir = home.join(CODEX_ROOT_RELATIVE);
        std::fs::create_dir_all(&codex_dir).unwrap();
        let target = home.join(UNIVERSAL_ROOT_RELATIVE).join(&skill);
        let codex_link = codex_dir.join(&skill);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &codex_link).unwrap();

        failing_fs.fail_symlink_metadata_for(codex_link.clone());
        let err = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap_err();
        assert_eq!(
            err.code,
            skill_studio_core::ErrorCode::Io,
            "{kind:?}: a PermissionDenied on the link check must surface as Io"
        );
        assert_eq!(
            err.path.as_deref(),
            Some(codex_link.as_path()),
            "{kind:?}: the error must name the unreadable link"
        );

        assert!(
            std::fs::symlink_metadata(&codex_link).is_ok(),
            "{kind:?}: the link this could not even check must be left in place, not reported removed"
        );
        let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
        let remove_row = events
            .iter()
            .find(|e| e.kind == "remove")
            .expect("the remove row must exist");
        assert_eq!(
            remove_row.status, "failed",
            "{kind:?}: an unreadable link must mark the row failed, not done"
        );
    }
}

/// `quarantine_prune_keeps_the_entry_of_a_failed_remove_or_names_the_lost_entry`
/// (round 1, Q2): a `remove` whose tree already landed in quarantine but
/// whose own row finishes `Failed` (registry write-back fails after the
/// rename succeeds) must not have its own quarantine entry pruned by a
/// later removal that pushes the directory over the cap - without Q2's
/// skip-if-referenced-by-an-open-remove check, `prune_quarantine` sorted
/// every entry purely by age and could delete the very backup a retry or an
/// undo of the failed row still needs.
#[test]
fn quarantine_prune_keeps_the_entry_of_a_failed_remove_or_names_the_lost_entry() {
    let home = unique_temp_dir("remove_quarantine_keeps_failed");
    std::fs::create_dir_all(&home).unwrap();
    let failing_fs = Arc::new(FailingFs::wrap(Arc::new(RealFs::new())));
    let rt = runtime_with(
        &home,
        failing_fs.clone(),
        Some(Arc::new(FakeNpxSpawner::new(home.clone()))),
    );
    let deployment_id = install_and_resolve(&rt, "zeta");

    // The rename into quarantine succeeds; the registry write-back right
    // after it does not, so the row finishes `Failed` with its tree already
    // quarantined.
    failing_fs.fail_next_write_atomic();
    let err = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap_err();
    assert_eq!(err.code, skill_studio_core::ErrorCode::Io);

    let quarantine_dir = home.join(UNIVERSAL_ROOT_RELATIVE).join(QUARANTINE_DIR_NAME);
    let failed_entry = std::fs::read_dir(&quarantine_dir)
        .unwrap()
        .next()
        .expect("the failed remove's tree must have landed in quarantine")
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();

    // Push the directory over the cap with fresh, uncontested removals -
    // enough that a naive oldest-first prune would reach the failed entry.
    let cap = skill_studio_core::doctor::QUARANTINE_RETENTION_CAP;
    for i in 0..=cap {
        let deployment_id = install_and_resolve(&rt, &format!("filler-{i}"));
        ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    }

    let remaining: Vec<String> = std::fs::read_dir(&quarantine_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        remaining.contains(&failed_entry),
        "the failed remove's own quarantine entry must survive later prunes: {remaining:?}"
    );
}

/// Flow: Copy-install `lambda`, remove it, Copy-install `mu` and save a
/// preference, then undo the removal of `lambda`. Expectation: `lambda`'s
/// `copies` row is back and `mu`'s row and the preference stay. Failure here
/// means undo restored the whole registry file from the remove's backup and
/// erased every later registry change.
#[test]
fn undo_of_a_copy_remove_keeps_registry_rows_added_after_it_or_names_the_erased_key() {
    let home = unique_temp_dir("remove_undo_keeps_later_registry_rows");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let deployment_id = install_and_resolve(&rt, "lambda");
    let registry_file = home.join(".agents").join("skill-studio.json");
    let read = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(&registry_file).unwrap()).unwrap()
    };
    let has_row = |doc: &serde_json::Value, skill: &str| {
        doc["copies"]
            .as_object()
            .is_some_and(|m| m.values().any(|row| row["name"] == skill))
    };

    let outcome = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    assert!(!has_row(&read(), "lambda"), "setup: remove drops the row");
    install_and_resolve(&rt, "mu");
    let mut doc = read();
    doc["preferred_method"] = serde_json::json!("copy");
    std::fs::write(&registry_file, serde_json::to_vec(&doc).unwrap()).unwrap();

    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id,
            force: false,
        },
    )
    .unwrap();

    let after = read();
    assert!(has_row(&after, "lambda"), "lambda's row must be back");
    assert!(has_row(&after, "mu"), "mu's row must stay: {after}");
    assert_eq!(after["preferred_method"], "copy");

    std::fs::remove_dir_all(&home).ok();
}

/// A project with a skills.sh install of `x` in `.agents/skills`, and a runtime
/// that scans it.
struct ProjectInstall {
    project: PathBuf,
    spawner: Arc<FakeNpxSpawner>,
    rt: Runtime,
}

fn write_skill_md(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: x\ndescription: a project skill\n---\nBody.\n",
    )
    .unwrap();
}

fn project_install(label: &str) -> ProjectInstall {
    let home = unique_temp_dir(label);
    project_install_at(&home, &home.join("proj"))
}

fn project_install_at(home: &std::path::Path, project: &std::path::Path) -> ProjectInstall {
    std::fs::create_dir_all(home).unwrap();
    write_skill_md(&project.join(UNIVERSAL_ROOT_RELATIVE).join("x"));
    std::fs::write(
        project.join("skills-lock.json"),
        r#"{"version":1,"skills":{"x":{"source":"owner/x","sourceType":"github","computedHash":"deadbeef"}}}"#,
    )
    .unwrap();
    let spawner = Arc::new(FakeNpxSpawner::new(home.to_path_buf()));
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.to_path_buf()],
    };
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history").join("events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: Some(spawner.clone()),
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: std::sync::Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    let rt = Runtime::new(&scope, ports).unwrap();
    ProjectInstall {
        project: project.to_path_buf(),
        spawner,
        rt,
    }
}

impl ProjectInstall {
    fn remove_install(
        &self,
    ) -> Result<skill_studio_core::dto::RemoveOutcome, skill_studio_core::CoreError> {
        self.remove_where(|scope| matches!(scope, RootScope::Project(_)))
    }

    fn remove_global_install(
        &self,
    ) -> Result<skill_studio_core::dto::RemoveOutcome, skill_studio_core::CoreError> {
        self.remove_where(|scope| matches!(scope, RootScope::Global))
    }

    fn remove_where(
        &self,
        in_scope: impl Fn(&RootScope) -> bool,
    ) -> Result<skill_studio_core::dto::RemoveOutcome, skill_studio_core::CoreError> {
        let inventory = ops::scan(
            &self.rt,
            &ctx(),
            &skill_studio_core::dto::ScanRequest::default(),
        )
        .unwrap();
        let deployment = inventory
            .skills
            .iter()
            .find(|s| s.name.0 == "x")
            .and_then(|s| {
                s.deployments
                    .iter()
                    .find(|d| d.root.kind == RootKind::Universal && in_scope(&d.root.scope))
            })
            .expect("the scan lists the install of x");
        assert_eq!(deployment.owner_kind, LifecycleOwnerKind::SkillsSh);
        ops::remove(
            &self.rt,
            &ctx(),
            &RemoveRequest {
                deployment_id: deployment.id.clone(),
            },
        )
    }

    fn assert_refused_naming(&self, folder: &std::path::Path) {
        let error = self
            .remove_install()
            .expect_err("the remove must be refused");
        assert!(
            error.to_string().contains(&folder.display().to_string()),
            "the refusal names {}, got: {error}",
            folder.display()
        );
        assert!(folder.join("SKILL.md").exists(), "the folder survives");
        assert!(
            self.project
                .join(UNIVERSAL_ROOT_RELATIVE)
                .join("x")
                .exists(),
            "the install survives a refused remove"
        );
        assert!(
            self.spawner.recorded.lock().unwrap().is_empty(),
            "the CLI must not run"
        );
    }
}

/// Flow: a project keeps its source in `data/skills/x`, and also has a skills.sh install of `x`
/// under `.agents/skills`; the user removes the install.
/// Expectation: the remove is refused with the folder named, the CLI never runs, and
/// `data/skills/x` is still there.
/// A failure here means the CLI can delete the author's source, which it takes for an `AstrBot`
/// copy, with no backup for Undo to restore.
#[test]
fn project_skills_sh_remove_is_refused_when_the_cli_would_delete_a_real_skills_folder_or_names_the_lost_folder(
) {
    let fixture = project_install("remove_project_source_folder");
    let source = fixture.project.join("data/skills/x");
    write_skill_md(&source);
    fixture.assert_refused_naming(&source);
}

/// Flow: an Eve project has a subagent `helper-bot` whose `skills/x` folder is real.
/// Expectation: the remove is refused naming that folder, because the CLI deletes
/// `agent/subagents/<sanitizeName(subagent)>/skills/x` for every subagent folder.
/// A failure here means a subagent's own skill is deleted with no backup.
#[test]
fn project_skills_sh_remove_is_refused_when_an_eve_subagent_has_a_real_skill_folder_or_names_the_lost_folder(
) {
    let fixture = project_install("remove_project_eve_subagent");
    let subagent_skill = fixture.project.join("agent/subagents/helper-bot/skills/x");
    write_skill_md(&subagent_skill);
    fixture.assert_refused_naming(&subagent_skill);
}

/// Every file under `dir` as (relative path, bytes), sorted, so two folders compare byte for byte.
fn folder_bytes(dir: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                out.push((relative, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Removing a skills.sh skill also clears Antigravity's 1.13.1 config folder.
/// Undo must restore that unscanned folder with its local notes.
#[test]
fn undo_after_remove_restores_antigravity_config_cleared_by_the_skills_cli() {
    let home = unique_temp_dir("remove_undo_antigravity_config");
    std::fs::create_dir_all(&home).unwrap();
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    let antigravity = home.join(".gemini/config/skills/x");
    write_skill_md(&antigravity);
    std::fs::write(antigravity.join("own.txt"), "my own Antigravity notes\n").unwrap();
    let before = folder_bytes(&antigravity);

    let outcome = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    assert!(
        !antigravity.exists(),
        "the fake CLI clears the Antigravity config folder"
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
        folder_bytes(&antigravity),
        before,
        "Antigravity config folder"
    );
}

/// Flow: a global skills.sh install of `x` and a real folder `x` in `~/.continue/skills`. The user
/// removes the install, then puts a new folder `x` in `~/.continue/skills`, then undoes the remove.
/// Expectation: Undo refuses without force and leaves the new folder as it is.
/// A failure here means Undo overwrites work the user did after the remove.
#[test]
fn undo_after_skills_sh_remove_refuses_to_overwrite_a_folder_added_since_unless_forced() {
    let home = unique_temp_dir("remove_undo_cli_folder_drift");
    std::fs::create_dir_all(&home).unwrap();
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    let continue_copy = home.join(".continue/skills/x");
    write_skill_md(&continue_copy);

    let outcome = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    std::fs::create_dir_all(&continue_copy).unwrap();
    std::fs::write(
        continue_copy.join("replacement.txt"),
        "written after the remove\n",
    )
    .unwrap();
    let replacement_before = folder_bytes(&continue_copy);

    let result = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: outcome.event_id,
            force: false,
        },
    );

    assert!(result.is_err(), "Undo must refuse over a replacement");
    assert_eq!(
        folder_bytes(&continue_copy),
        replacement_before,
        "the replacement folder"
    );
}

/// Flow: the host process has `HERMES_HOME` set to a folder of its own, which holds a folder `x`,
/// and `~/.hermes/skills` holds one too. The user removes a global skills.sh install of `x`.
/// Expectation: the CLI gets its own env pinned, so it clears `~/.hermes/skills/x`, which was
/// backed up, and leaves the `HERMES_HOME` folder alone.
/// A failure here means the CLI deletes a folder Skill Studio did not back up.
#[test]
fn skills_sh_remove_pins_the_cli_env_so_a_custom_agent_home_is_not_cleared() {
    let home = unique_temp_dir("remove_cli_env_pins");
    std::fs::create_dir_all(&home).unwrap();
    let custom_hermes = home.join("custom-hermes");
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    spawner.inherit_env("HERMES_HOME", &custom_hermes);
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    let custom = custom_hermes.join("skills/x");
    let default = home.join(".hermes/skills/x");
    write_skill_md(&custom);
    write_skill_md(&default);
    let default_before = folder_bytes(&default);

    let outcome = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    assert!(custom.exists(), "the HERMES_HOME folder is not the CLI's");
    assert!(!default.exists(), "the fake CLI clears ~/.hermes/skills/x");
    // The CLI reads its home from `$HOME`, so a `--home` run must not reach the user's real one.
    let env = spawner.recorded.lock().unwrap().last().unwrap().2.clone();
    assert!(
        env.contains(&("HOME".to_string(), home.display().to_string())),
        "the CLI must run with HOME set to the scope home: {env:?}"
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

    assert_eq!(folder_bytes(&default), default_before, "~/.hermes/skills/x");
}

/// Flow: a global skills.sh install of `x` and a real folder `x` in `~/.continue/skills` that holds
/// a symlink. The user removes the install.
/// Expectation: the remove is refused before the CLI runs, naming the link, and nothing is
/// deleted.
/// A failure here means the CLI deletes a folder Undo cannot restore.
#[test]
fn skills_sh_remove_is_refused_when_an_agent_folder_holds_a_nested_symlink() {
    let home = unique_temp_dir("remove_nested_symlink");
    std::fs::create_dir_all(&home).unwrap();
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    let continue_copy = home.join(".continue/skills/x");
    write_skill_md(&continue_copy);
    let link = continue_copy.join("shared");
    std::os::unix::fs::symlink(home.join("elsewhere"), &link).unwrap();

    let err = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap_err();

    assert!(
        err.to_string().contains("shared"),
        "the error names the link: {err}"
    );
    assert!(
        std::fs::symlink_metadata(&link).is_ok(),
        "the folder is untouched"
    );
    assert!(
        home.join(".agents/skills/x").exists(),
        "the install is untouched"
    );
}

/// Flow: a global skills.sh install of `x` and a real folder `x` in `~/.continue/skills`. The user
/// removes the install, `~/.continue/skills` then becomes read-only, and the user undoes the remove.
/// Expectation: Undo fails naming the folder it could not put back, and does not count as done:
/// once the cause is fixed, a forced Undo restores the folder.
/// A failure here means Undo reports success while a folder the CLI deleted stays lost.
#[test]
fn undo_after_skills_sh_remove_fails_naming_the_folder_it_could_not_put_back_and_can_be_retried() {
    use std::os::unix::fs::PermissionsExt;

    let home = unique_temp_dir("remove_undo_secondary_write_fails");
    std::fs::create_dir_all(&home).unwrap();
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    let continue_copy = home.join(".continue/skills/x");
    write_skill_md(&continue_copy);
    let continue_copy_before = folder_bytes(&continue_copy);
    let outcome = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    let continue_copy_skills = home.join(".continue/skills");
    std::fs::set_permissions(
        &continue_copy_skills,
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let request = RestoreRequest {
        event_id: outcome.event_id,
        force: false,
    };

    let err = ops::restore_event(&rt, &ctx(), &request).unwrap_err();
    std::fs::set_permissions(
        &continue_copy_skills,
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();

    assert!(
        err.to_string()
            .contains(&continue_copy.display().to_string()),
        "the error names the folder: {err}"
    );
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            force: true,
            ..request
        },
    )
    .unwrap();
    assert_eq!(
        folder_bytes(&continue_copy),
        continue_copy_before,
        "continue_copy folder"
    );
}

/// Flow: `~/.continue/skills` is a link to a folder outside the home, which holds a folder `x`.
/// The user removes a global skills.sh install of `x`.
/// Expectation: the remove is refused before the CLI runs, naming the folder, and nothing is
/// deleted.
/// A failure here means the CLI deletes a folder Undo refuses to put back.
#[test]
fn skills_sh_remove_is_refused_when_an_agent_folder_is_reached_through_a_link_out_of_the_scope() {
    let home = unique_temp_dir("remove_folder_outside_scope");
    std::fs::create_dir_all(&home).unwrap();
    let outside = unique_temp_dir("remove_folder_outside_scope_target");
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    write_skill_md(&outside.join("x"));
    std::fs::create_dir_all(home.join(".continue")).unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".continue/skills")).unwrap();

    let err = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap_err();

    assert!(
        err.to_string().contains(".continue/skills/x"),
        "the error names the folder: {err}"
    );
    assert!(outside.join("x").exists(), "the folder is untouched");
    assert!(
        home.join(".agents/skills/x").exists(),
        "the install is untouched"
    );
    std::fs::remove_dir_all(&outside).ok();
}

/// Flow: a global skills.sh install of `x` and a real folder `x` in `~/.continue/skills`. The CLI
/// deletes the folders, then exits nonzero. The user puts a new folder `x` in `~/.continue/skills`
/// and undoes the remove.
/// Expectation: the remove counts as done, since the skill is gone. Undo refuses without force
/// and leaves the new folder as it is.
/// A failure here means a removed skill is reported as still there, or Undo overwrites later work.
#[test]
fn skills_sh_remove_is_done_when_the_cli_fails_after_deleting_and_undo_keeps_a_recreated_folder() {
    let home = unique_temp_dir("remove_failed_then_recreated");
    std::fs::create_dir_all(&home).unwrap();
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    spawner.fail_next_call_after_deleting();
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    let continue_copy = home.join(".continue/skills/x");
    write_skill_md(&continue_copy);

    ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    assert!(!continue_copy.exists(), "the fake CLI deleted the folder");
    std::fs::create_dir_all(&continue_copy).unwrap();
    std::fs::write(
        continue_copy.join("replacement.txt"),
        "written after the remove\n",
    )
    .unwrap();
    let replacement_before = folder_bytes(&continue_copy);
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    let event_id = events
        .iter()
        .find(|e| e.kind == "remove")
        .unwrap()
        .id
        .clone();

    let result = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id,
            force: false,
        },
    );

    assert!(result.is_err(), "Undo must refuse over a recreated folder");
    assert_eq!(
        folder_bytes(&continue_copy),
        replacement_before,
        "the recreated folder"
    );
}

/// Flow: a global skills.sh install of `x` and a link `~/.trae/skills/x` to a folder outside the
/// home. The user removes the install.
/// Expectation: the remove is refused before the CLI runs, naming the link, and nothing is
/// deleted.
/// A failure here means the CLI deletes a link Undo refuses to recreate.
#[test]
fn skills_sh_remove_is_refused_when_an_agent_link_points_out_of_the_scope() {
    let home = unique_temp_dir("remove_link_outside_scope");
    std::fs::create_dir_all(&home).unwrap();
    let outside = unique_temp_dir("remove_link_outside_scope_target");
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    spawner.clear_cli_agent_folders();
    let rt = runtime_with(
        &home,
        Arc::new(RealFs::new()),
        Some(spawner.clone() as Arc<dyn ProcessSpawner>),
    );
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    write_skill_md(&outside.join("x"));
    std::fs::create_dir_all(home.join(".trae/skills")).unwrap();
    std::os::unix::fs::symlink(outside.join("x"), home.join(".trae/skills/x")).unwrap();

    let err = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap_err();

    assert!(
        err.to_string().contains(".trae/skills/x"),
        "the error names the link: {err}"
    );
    assert!(
        std::fs::symlink_metadata(home.join(".trae/skills/x")).is_ok(),
        "the link is untouched"
    );
    assert!(
        home.join(".agents/skills/x").exists(),
        "the install is untouched"
    );
    std::fs::remove_dir_all(&outside).ok();
}

#[cfg(unix)]
fn assert_unreadable_cli_backup_refuses_before_spawn(link_error: bool) {
    let home = unique_temp_dir("remove_unreadable_cli_backup");
    std::fs::create_dir_all(&home).unwrap();
    let failing = Arc::new(FailingFs::wrap(Arc::new(RealFs::new())));
    let spawner = Arc::new(FakeNpxSpawner::new(home.clone()));
    let rt = runtime_with(&home, failing.clone(), Some(spawner.clone()));
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::SkillsSh, "x");
    let secondary = home.join(".adal/skills/x");
    std::fs::create_dir_all(secondary.parent().unwrap()).unwrap();
    if link_error {
        std::os::unix::fs::symlink("../../.agents/skills/x", &secondary).unwrap();
        failing.fail_read_link_for(secondary.clone());
    } else {
        write_skill_md(&secondary);
        failing.fail_symlink_metadata_for(secondary.clone());
    }
    let result = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id });
    assert!(
        spawner.recorded.lock().unwrap().is_empty(),
        "the CLI ran despite unreadable backup input: {result:?}"
    );
    let error = result.expect_err("unreadable backup input must refuse Remove");
    assert_eq!(
        error.path.as_ref(),
        Some(&secondary),
        "the refusal must identify the unreadable path: {error:?}"
    );
    assert!(
        std::fs::symlink_metadata(&secondary).is_ok(),
        "the secondary copy was deleted"
    );
}

#[cfg(unix)]
#[test]
fn remove_with_unreadable_cli_backup_metadata_refuses_before_spawn_or_loses_the_secondary_copy() {
    assert_unreadable_cli_backup_refuses_before_spawn(false);
}

#[cfg(unix)]
#[test]
fn remove_with_unreadable_cli_backup_link_target_refuses_before_spawn_or_loses_the_secondary_link()
{
    assert_unreadable_cli_backup_refuses_before_spawn(true);
}

#[test]
fn dotagents_remove_undo_preserves_edited_neighbors_or_reformats_other_saved_entries() {
    let home = unique_temp_dir("dotagents_saved_neighbor_bytes");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::Dotagents, "alpha");
    let config = home.join(".agents/agents.toml");
    let lock = home.join(".agents/agents.lock");
    let beta = "# beta comment\n[[skills]]\nname = 'beta'\nsource = 'owner/beta'\n\n";
    let alpha = "# alpha exact\n[[skills]]\nname = 'alpha' # saved\nsource = 'owner/alpha'\n\n";
    let gamma = "# gamma comment\n[[skills]]\nname = 'gamma'\nsource = 'owner/gamma'\n";
    let lock_alpha =
        "# alpha lock exact\n[skills.alpha]\nsource = 'owner/alpha'\nresolved_commit = 'old'\n\n";
    std::fs::write(&config, format!("{beta}{alpha}{gamma}")).unwrap();
    std::fs::write(&lock, lock_alpha).unwrap();
    let removed = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    let edited_beta = beta.replace("owner/beta", "owner/beta-edited");
    let edited_gamma = gamma.replace("owner/gamma", "owner/gamma-edited");
    std::fs::write(&config, format!("{edited_beta}{edited_gamma}")).unwrap();
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: removed.event_id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(config).unwrap(),
        format!("{edited_beta}{alpha}{edited_gamma}")
    );
    assert_eq!(std::fs::read_to_string(lock).unwrap(), lock_alpha);
}

#[test]
fn dotagents_remove_undo_refuses_a_changed_entry_even_when_forced_or_clobbers_its_new_place() {
    for (lock_conflict, link, original_link) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (false, true, true),
        (true, true, true),
    ] {
        for force in [false, true] {
            let home = unique_temp_dir("dotagents_saved_slot_conflict");
            std::fs::create_dir_all(&home).unwrap();
            let rt = runtime_for(&home);
            let deployment_id =
                setup_owner_kind(&rt, &home, LifecycleOwnerKind::Dotagents, "alpha");
            if original_link {
                let source = home.join(".agents").join(if lock_conflict {
                    "agents.lock"
                } else {
                    "agents.toml"
                });
                let saved = source.with_extension("saved");
                std::fs::rename(&source, &saved).unwrap();
                std::os::unix::fs::symlink(saved.file_name().unwrap(), &source).unwrap();
            }
            let removed = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
            let config = home.join(".agents/agents.toml");
            let lock = home.join(".agents/agents.lock");
            let (changed, untouched) = if lock_conflict {
                (&lock, &config)
            } else {
                (&config, &lock)
            };
            let name = if link { "beta" } else { "alpha" };
            let newer = if lock_conflict {
                format!("[skills.{name}]\nsource = 'somebody/new'\n")
            } else {
                format!("[[skills]]\nname = '{name}'\nsource = 'somebody/new'\n")
            };
            if link {
                let other = changed.with_extension("later");
                std::fs::write(&other, &newer).unwrap();
                std::os::unix::fs::symlink(&other, changed).unwrap();
            } else {
                std::fs::write(changed, &newer).unwrap();
            }
            let before = ops::list_events(
                &rt,
                &ctx(),
                &ListEventsRequest {
                    limit: 100,
                    ..ListEventsRequest::default()
                },
            )
            .unwrap();
            let error = ops::restore_event(
                &rt,
                &ctx(),
                &RestoreRequest {
                    event_id: removed.event_id.clone(),
                    force,
                },
            )
            .unwrap_err();
            assert_eq!(error.code, skill_studio_core::ErrorCode::DriftConflict);
            assert!(!error.force_restorable);
            assert!(error.message.contains("Dotagents"), "{error}");
            assert_eq!(std::fs::read_to_string(changed).unwrap(), newer);
            assert_eq!(
                std::fs::symlink_metadata(changed)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                link
            );
            assert!(!untouched.exists());
            assert!(!home.join(".agents/skills/alpha").exists());
            let after = ops::list_events(
                &rt,
                &ctx(),
                &ListEventsRequest {
                    limit: 100,
                    ..ListEventsRequest::default()
                },
            )
            .unwrap();
            assert_eq!(
                before.len(),
                after.len(),
                "preflight must not create a Restore event"
            );
            assert_eq!(
                after
                    .iter()
                    .find(|row| row.id == removed.event_id)
                    .unwrap()
                    .restore,
                skill_studio_core::dto::RestoreCapability::Yes
            );
        }
    }
}

#[test]
fn project_dotagents_remove_undo_restores_the_managed_ignore_entry_or_edits_the_root_ignore_file() {
    struct ProjectRemove(PathBuf);
    impl ProcessSpawner for ProjectRemove {
        fn run(
            &self,
            spec: &ProcessSpec,
            _: &dyn CancelToken,
        ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
            assert!(spec.args.iter().any(|arg| arg == "remove"));
            assert!(spec.args.iter().any(|arg| arg == "--project"));
            std::fs::remove_dir_all(self.0.join(".agents/skills/alpha")).unwrap();
            std::fs::write(
                self.0.join("agents.toml"),
                include_str!("fixtures/dotagents-remove-3.0.1/after-agents.toml"),
            )
            .unwrap();
            std::fs::write(
                self.0.join("agents.lock"),
                include_str!("fixtures/dotagents-remove-3.0.1/after-agents.lock"),
            )
            .unwrap();
            std::fs::write(self.0.join(".agents/.gitignore"), "/skills/beta\n").unwrap();
            Ok(ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
            })
        }
    }
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    write_manual_universal_skill(&project, "alpha");
    for (name, bytes) in [
        (
            "agents.toml",
            include_str!("fixtures/dotagents-remove-3.0.1/before-agents.toml"),
        ),
        (
            "agents.lock",
            include_str!("fixtures/dotagents-remove-3.0.1/before-agents.lock"),
        ),
        (".gitignore", "agents.lock\n.agents/.gitignore\n"),
        (".agents/.gitignore", "/skills/alpha\r\n/skills/beta\n"),
    ] {
        std::fs::write(project.join(name), bytes).unwrap();
    }
    let mut scope = RuntimeScope::fixture(home.path());
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit {
        paths: vec![project.clone()],
    };
    let mut ports = runtime_for(home.path()).ports.clone();
    ports.spawner = Some(Arc::new(ProjectRemove(project.clone())));
    let rt = Runtime::new(&scope, ports).unwrap();
    let deployment_id = resolve_deployment_id(&rt, "alpha");
    let removed = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    let restored = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: removed.event_id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(project.join(".agents/.gitignore")).unwrap(),
        "/skills/alpha\r\n/skills/beta\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.join(".gitignore")).unwrap(),
        "agents.lock\n.agents/.gitignore\n"
    );
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: restored.restore_event_id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(project.join(".agents/.gitignore")).unwrap(),
        "/skills/beta\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.join(".gitignore")).unwrap(),
        "agents.lock\n.agents/.gitignore\n"
    );
}

fn removed_then_restored_alpha_beside_a_later_beta(
    label: &str,
) -> (Runtime, std::path::PathBuf, std::path::PathBuf, EventId) {
    let home = unique_temp_dir(label);
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let deployment_id = setup_owner_kind(&rt, &home, LifecycleOwnerKind::Dotagents, "alpha");
    let config = home.join(".agents/agents.toml");
    let lock = home.join(".agents/agents.lock");
    std::fs::write(
        &config,
        "[[skills]]\nname = 'alpha'\nsource = 'owner/alpha'\n\n",
    )
    .unwrap();
    std::fs::write(
        &lock,
        "[skills.alpha]\nsource = 'owner/alpha'\nresolved_commit = 'old-revision'\n\n",
    )
    .unwrap();
    let removed = ops::remove(&rt, &ctx(), &RemoveRequest { deployment_id }).unwrap();
    std::fs::write(
        &config,
        "[[skills]]\nname = 'beta'\nsource = 'owner/beta'\n",
    )
    .unwrap();
    std::fs::write(
        &lock,
        "[skills.beta]\nsource = 'owner/beta'\nresolved_commit = 'newer-beta'\n",
    )
    .unwrap();
    let restored = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: removed.event_id,
            force: false,
        },
    )
    .unwrap();
    (rt, config, lock, restored.restore_event_id)
}

#[test]
fn dotagents_undo_of_restore_refuses_a_declaration_the_user_extended_instead_of_moving_the_new_field_to_the_root(
) {
    let (rt, config, _lock, restore_event_id) =
        removed_then_restored_alpha_beside_a_later_beta("dotagents_restore_undo_manifest_field");
    let restored = std::fs::read_to_string(&config).unwrap();
    let edited = restored.replacen(
        "[[skills]]\nname = 'beta'",
        "ref = 'new-revision'\n[[skills]]\nname = 'beta'",
        1,
    );
    assert_ne!(edited, restored);
    std::fs::write(&config, &edited).unwrap();
    let outcome = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: restore_event_id,
            force: false,
        },
    );
    assert!(
        outcome.is_err(),
        "Undo of Restore removed an extended declaration: {outcome:?}"
    );
    assert_eq!(std::fs::read_to_string(&config).unwrap(), edited);
}

#[test]
fn dotagents_undo_of_restore_refuses_a_lock_entry_the_user_extended_instead_of_moving_the_new_field_to_the_root(
) {
    let (rt, _config, lock, restore_event_id) =
        removed_then_restored_alpha_beside_a_later_beta("dotagents_restore_undo_lock_field");
    let restored = std::fs::read_to_string(&lock).unwrap();
    let edited = restored.replacen(
        "[skills.beta]",
        "integrity = 'sha256-new'\n[skills.beta]",
        1,
    );
    assert_ne!(edited, restored);
    std::fs::write(&lock, &edited).unwrap();
    let outcome = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: restore_event_id,
            force: false,
        },
    );
    assert!(
        outcome.is_err(),
        "Undo of Restore removed an extended lock entry: {outcome:?}"
    );
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), edited);
}
