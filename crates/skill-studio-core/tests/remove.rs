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
    InstallFile, InstallMethod, InstallOutcome, InstallRequest, RemoveRequest, RestoreRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{
    DeploymentId, LifecycleOwnerKind, RootKind, RootScope, SkillName,
};
use skill_studio_core::ops;
use skill_studio_core::ports::{
    CancelToken, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";
const CLAUDE_ROOT_RELATIVE: &str = ".claude/skills";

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
                // skills 1.12.2 clears Antigravity's config folder, independent of pi's home.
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

fn write_skill_md(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: x\ndescription: a project skill\n---\nBody.\n",
    )
    .unwrap();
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
