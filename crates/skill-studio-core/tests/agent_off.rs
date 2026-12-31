// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for `ops_agent_off::turn_off_for_agent` and
//! its undo through `ops::restore_event`. Real adapters, because the op
//! renames folders and removes links that the in-memory `FixtureFs` cannot
//! stand in for.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::agent::skill_writes::{self, SplitSkillsRequest};
use skill_studio_core::dto::{
    AgentOffRequest, DeploymentDto, ListEventsRequest, ParkRequest, RestoreRequest, ScanRequest,
    UnparkRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{
    sha256_hex, AgentId, DeploymentId, LifecycleOwnerKind, RootKind,
};
use skill_studio_core::ops;
use skill_studio_core::ops_agent_off::{turn_off_check, turn_off_for_agent};
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const SKILL_MD: &[u8] = b"---\nname: gamma\ndescription: a skill to turn off\n---\nBody.\n";

fn runtime(home: &Path, projects: &[PathBuf]) -> Runtime {
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit {
        paths: projects.to_vec(),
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

/// A shared skill `gamma` (SKILL.md plus a nested file) under `shared_root`,
/// linked per skill from `linked_roots`.
fn shared_skill(shared_root: &Path, linked_roots: &[PathBuf]) {
    let dir = shared_root.join("gamma");
    std::fs::create_dir_all(dir.join("refs")).unwrap();
    std::fs::write(dir.join("SKILL.md"), SKILL_MD).unwrap();
    std::fs::write(dir.join("refs/notes.md"), b"notes\n").unwrap();
    for root in linked_roots {
        std::fs::create_dir_all(root).unwrap();
        std::os::unix::fs::symlink(&dir, root.join("gamma")).unwrap();
    }
}

fn global_home(home: &Path) {
    shared_skill(
        &home.join(".agents/skills"),
        &[home.join(".claude/skills"), home.join(".pi/agent/skills")],
    );
}

/// `gamma` in a project's shared folder, linked from Claude Code and pi. pi
/// has no setting that hides one project's copy, so turning it off there
/// still splits the folder and parks pi's copy.
fn project_in(home: &Path) -> PathBuf {
    let project = home.join("work/app");
    shared_skill(
        &project.join(".agents/skills"),
        &[project.join(".claude/skills"), project.join(".pi/skills")],
    );
    project
}

/// Where a parked pi copy from `project` goes.
fn parked_pi_slot(home: &Path, project: &Path) -> PathBuf {
    let project = std::fs::canonicalize(project).unwrap();
    let digest = sha256_hex(project.to_string_lossy().as_bytes());
    let hex = &digest[..12];
    home.join(".agents/skills-parked/projects")
        .join(format!("app-{hex}"))
        .join("pi")
}

fn shared_deployment(rt: &Runtime) -> DeploymentDto {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    inventory
        .skills
        .into_iter()
        .find(|s| s.name.0 == "gamma")
        .unwrap()
        .deployments
        .into_iter()
        .find(|d| d.root.kind == RootKind::Universal)
        .unwrap()
}

fn request(deployment_id: DeploymentId, agent: &str) -> AgentOffRequest {
    AgentOffRequest {
        deployment_id,
        agent: AgentId::parse(agent).unwrap(),
    }
}

fn kinds(rt: &Runtime) -> Vec<String> {
    ops::list_events(rt, &ctx(), &ListEventsRequest::default())
        .unwrap()
        .iter()
        .map(|e| e.kind.clone())
        .collect()
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Every file under `dir`, relative path to bytes.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    std::fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// Flow: `OpenCode` denies `gamma` in its config. MCP auto-split must not
/// create an `OpenCode` copy or report `global/opencode` as changed.
#[test]
fn mcp_split_skips_an_agent_that_denies_the_skill() {
    let home = unique_temp_dir("agent_off_mcp_split_deny");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(&home).unwrap();
    let gamma = home.join(".agents/skills/gamma");
    std::fs::create_dir_all(&gamma).unwrap();
    std::fs::write(gamma.join("SKILL.md"), SKILL_MD).unwrap();
    std::fs::create_dir_all(home.join(".config/opencode")).unwrap();
    std::fs::write(
        home.join(".config/opencode/opencode.json"),
        r#"{"permission":{"skill":{"gamma":"deny"}}}"#,
    )
    .unwrap();
    let rt = runtime(&home, &[]);

    let split = skill_writes::split(
        &rt,
        &ctx(),
        &SplitSkillsRequest {
            skills: vec!["gamma".into()],
            detail: Default::default(),
            dry_run: false,
        },
    )
    .unwrap();

    assert!(
        std::fs::symlink_metadata(home.join(".config/opencode/skills/gamma")).is_err(),
        "OpenCode deny must leave no gamma copy"
    );
    assert!(
        !split.changed.iter().any(|change| {
            change
                .to
                .as_deref()
                .is_some_and(|to| to.contains("opencode"))
                || change
                    .from
                    .as_deref()
                    .is_some_and(|from| from.contains("opencode"))
        }),
        "split answer must not name an OpenCode copy: {split:?}"
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: turn `gamma` off for pi, edit the Claude Code copy, then undo.
/// Expect a refusal without `force` and the edit untouched. Catches an undo
/// that deletes work the user did after the change.
#[test]
fn undo_refuses_when_a_copy_changed_since_and_force_restores() {
    let home = unique_temp_dir("agent_off_undo_drift");
    let project = project_in(&home);
    let rt = runtime(&home, std::slice::from_ref(&project));
    let id = shared_deployment(&rt).id;
    let outcome = turn_off_for_agent(&rt, &ctx(), &request(id, "pi")).unwrap();
    let edited = project.join(".claude/skills/gamma/SKILL.md");
    std::fs::write(&edited, b"edited\n").unwrap();
    let restore = |force| RestoreRequest {
        event_id: outcome.event_id.clone(),
        force,
    };

    let refused = ops::restore_event(&rt, &ctx(), &restore(false)).unwrap_err();

    assert_eq!(
        refused.code,
        skill_studio_core::error::ErrorCode::DriftConflict
    );
    assert_eq!(std::fs::read(&edited).unwrap(), b"edited\n");
    ops::restore_event(&rt, &ctx(), &restore(true)).unwrap();
    assert!(is_link(&project.join(".claude/skills/gamma")));

    std::fs::remove_dir_all(&home).ok();
}

fn write_dotagents_ledger(home: &Path) {
    let agents_dir = home.join(".agents");
    std::fs::write(
        agents_dir.join("agents.lock"),
        "[skills.gamma]\nsource = \"owner/gamma\"\n",
    )
    .unwrap();
    std::fs::write(
        agents_dir.join("agents.toml"),
        "[[skills]]\nname = \"gamma\"\n",
    )
    .unwrap();
}

/// Flow: dotagents manages `gamma`; turn it off for Cursor. Expect a refusal
/// that names "Off everywhere", the check saying the same with the way out
/// offered, and nothing written (shared folder and links intact, no copy, no
/// journal row). Catches a change that dotagents `install` would undo.
#[test]
fn a_dotagents_skill_is_refused_with_off_everywhere_and_nothing_is_written() {
    let home = unique_temp_dir("agent_off_dotagents");
    global_home(&home);
    write_dotagents_ledger(&home);
    let rt = runtime(&home, &[]);
    let id = shared_deployment(&rt).id;

    let error = turn_off_for_agent(&rt, &ctx(), &request(id.clone(), "cursor")).unwrap_err();
    let check = turn_off_check(&rt, &ctx(), &request(id, "cursor")).unwrap();

    assert!(
        error.message.contains("dotagents manages"),
        "{}",
        error.message
    );
    let refusal = check.refusal.unwrap();
    assert!(refusal.off_everywhere);
    assert_eq!(refusal.reason, error.message);
    assert_nothing_written(&home);

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `gamma` has an `agents.toml` row and a `.skill-lock.json` entry, so
/// its owner is ambiguous; turn it off for Cursor. Expect the dotagents refusal
/// naming "Off everywhere" and nothing written. Catches an ambiguous owner
/// that slips past the dotagents check and gets a copy `dotagents install`
/// or the skills CLI would undo.
#[test]
fn an_ambiguous_owner_is_refused_with_off_everywhere_and_nothing_is_written() {
    let home = unique_temp_dir("agent_off_ambiguous");
    global_home(&home);
    write_dotagents_ledger(&home);
    std::fs::write(
        home.join(".agents/.skill-lock.json"),
        r#"{"version":3,"skills":{"gamma":{"source":"owner/gamma","sourceType":"github","sourceUrl":"https://github.com/owner/gamma","skillPath":"skills/gamma/SKILL.md","skillFolderHash":"h","installedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z"}}}"#,
    )
    .unwrap();
    let rt = runtime(&home, &[]);
    let deployment = shared_deployment(&rt);
    assert_eq!(deployment.owner_kind, LifecycleOwnerKind::Ambiguous);

    let error = turn_off_for_agent(&rt, &ctx(), &request(deployment.id, "cursor")).unwrap_err();

    assert!(
        error.message.contains("dotagents manages"),
        "{}",
        error.message
    );
    assert_nothing_written(&home);

    std::fs::remove_dir_all(&home).ok();
}

fn assert_nothing_written(home: &Path) {
    assert_eq!(
        std::fs::read(home.join(".agents/skills/gamma/SKILL.md")).unwrap(),
        SKILL_MD
    );
    for link in [".claude/skills/gamma", ".pi/agent/skills/gamma"] {
        assert!(is_link(&home.join(link)), "{link} must stay a link");
    }
    assert!(std::fs::symlink_metadata(home.join(".codex/skills/gamma")).is_err());
    assert!(std::fs::symlink_metadata(home.join(".agents/skills-parked")).is_err());
    assert!(
        !home.join(".history/events.sqlite3").exists() || {
            let rt = runtime(home, &[]);
            kinds(&rt).is_empty()
        }
    );
}

/// Flow: `~/.claude/skills` is a link to the whole shared folder; turn
/// `gamma` off for Cursor. Expect a refusal that offers "Off everywhere" and
/// nothing written. Catches a split that would put Claude Code's copy inside
/// the folder it is splitting.
#[test]
fn a_whole_folder_claude_link_is_refused_with_off_everywhere_and_nothing_is_written() {
    let home = unique_temp_dir("agent_off_whole_link");
    shared_skill(
        &home.join(".agents/skills"),
        &[home.join(".pi/agent/skills")],
    );
    std::os::unix::fs::symlink(home.join(".agents/skills"), home.join(".claude/skills"))
        .unwrap_or_else(|_| {
            std::fs::create_dir_all(home.join(".claude")).unwrap();
            std::os::unix::fs::symlink(home.join(".agents/skills"), home.join(".claude/skills"))
                .unwrap();
        });
    let rt = runtime(&home, &[]);
    let id = shared_deployment(&rt).id;

    let error = turn_off_for_agent(&rt, &ctx(), &request(id.clone(), "cursor")).unwrap_err();
    let check = turn_off_check(&rt, &ctx(), &request(id, "cursor")).unwrap();

    assert!(
        error.message.contains("link to the shared folder"),
        "{}",
        error.message
    );
    assert!(check.refusal.unwrap().off_everywhere);
    assert_eq!(
        std::fs::read(home.join(".agents/skills/gamma/SKILL.md")).unwrap(),
        SKILL_MD
    );
    assert!(std::fs::symlink_metadata(home.join(".codex/skills/gamma")).is_err());
    assert!(is_link(&home.join(".claude/skills")));
    assert!(kinds(&rt).is_empty());

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: an agent that does not read the shared folder (Claude Code has no
/// link and no copy). Expect a refusal with no "Off everywhere" and nothing
/// written. Catches a "turn off" that parks a copy the agent never had.
#[test]
fn an_agent_that_does_not_read_the_shared_folder_is_refused() {
    let home = unique_temp_dir("agent_off_not_reader");
    shared_skill(
        &home.join(".agents/skills"),
        &[home.join(".pi/agent/skills")],
    );
    let rt = runtime(&home, &[]);
    let id = shared_deployment(&rt).id;

    let error = turn_off_for_agent(&rt, &ctx(), &request(id, "claude-code")).unwrap_err();

    assert!(
        error.message.contains("does not read the shared folder"),
        "{}",
        error.message
    );
    assert!(std::fs::symlink_metadata(home.join(".claude/skills/gamma")).is_err());
    assert!(kinds(&rt).is_empty());

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: pi's settings hide its global copy; park that copy, then unpark it.
/// Expect no word on open sessions. Catches "On from the next message" for a
/// skill that the settings still turn off.
#[test]
fn unparking_a_copy_that_pi_settings_hide_does_not_say_it_is_on() {
    let home = unique_temp_dir("agent_off_unpark_hidden");
    let copy = home.join(".pi/agent/skills/gamma");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join("SKILL.md"), SKILL_MD).unwrap();
    std::fs::write(
        home.join(".pi/agent/settings.json"),
        r#"{"skills":["-skills/gamma"]}"#,
    )
    .unwrap();
    let rt = runtime(&home, &[]);
    let copy_id = || {
        let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
        inventory.skills[0].deployments[0].id.clone()
    };
    let deployment_id = copy_id();
    ops::park(&rt, &ctx(), &ParkRequest { deployment_id }).unwrap();

    let deployment_id = copy_id();
    let back = ops::unpark(&rt, &ctx(), &UnparkRequest { deployment_id }).unwrap();

    assert_eq!(back.restored_path, copy);
    assert_eq!(back.open_sessions, None);
    std::fs::remove_dir_all(&home).ok();
}

fn refused(
    rt: &Runtime,
    home: &Path,
    base: &Path,
    agent: &str,
) -> skill_studio_core::dto::AgentOffRefusal {
    let id = shared_deployment(rt).id;
    let error = turn_off_for_agent(rt, &ctx(), &request(id.clone(), agent)).unwrap_err();
    let refusal = turn_off_check(rt, &ctx(), &request(id, agent))
        .unwrap()
        .refusal
        .unwrap_or_else(|| panic!("the check must refuse too: {}", error.message));
    assert_eq!(refusal.reason, error.message);
    assert_eq!(
        std::fs::read(base.join(".agents/skills/gamma/SKILL.md")).unwrap(),
        SKILL_MD
    );
    assert!(std::fs::symlink_metadata(home.join(".agents/skills-parked")).is_err());
    assert!(kinds(rt).is_empty());
    refusal
}

/// Flow: turn `gamma` off for Cursor. Cursor also reads the Claude Code and
/// Codex folders, and the split writes a copy into both. Expect a refusal
/// that names them and offers "Off everywhere", with nothing written. Catches
/// a "turn off" that parks Cursor's copy while Cursor still loads the others.
#[test]
fn cursor_is_refused_because_it_also_reads_the_codex_and_claude_folders() {
    let home = unique_temp_dir("agent_off_cursor");
    global_home(&home);
    let rt = runtime(&home, &[]);

    let refusal = refused(&rt, &home, &home, "cursor");

    assert!(refusal.off_everywhere);
    assert!(refusal.reason.contains("Codex"), "{}", refusal.reason);
    assert!(refusal.reason.contains("Claude Code"), "{}", refusal.reason);
    assert!(refusal.reason.contains("for every agent"));
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: Codex's own settings already turn `gamma` off (by path), then turn it
/// off for pi. The split would give Codex a copy at a new path, which the
/// settings no longer cover. Expect a refusal naming Codex with "Off
/// everywhere", nothing written. Catches a turn-off for one agent that
/// switches the skill back on for another.
#[test]
fn a_reader_with_the_skill_off_in_its_own_settings_blocks_the_split() {
    let home = unique_temp_dir("agent_off_config_off");
    let project = project_in(&home);
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::write(
        home.join(".codex/config.toml"),
        format!(
            "[[skills.config]]\npath = \"{}\"\nenabled = false\n",
            project.join(".agents/skills/gamma/SKILL.md").display()
        ),
    )
    .unwrap();
    let rt = runtime(&home, std::slice::from_ref(&project));

    let refusal = refused(&rt, &home, &project, "pi");

    assert!(refusal.off_everywhere);
    assert!(refusal.reason.contains("Codex"), "{}", refusal.reason);
    assert!(
        refusal.reason.contains("own settings"),
        "{}",
        refusal.reason
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a parked copy of `gamma` from Codex already sits in the slot. Turn
/// `gamma` off for pi. Expect a refusal that says so and nothing written.
/// Catches a turn-off that splits first and fails at the park step.
#[test]
fn a_parked_copy_already_in_the_slot_is_refused_before_any_write() {
    let home = unique_temp_dir("agent_off_slot_taken");
    let project = project_in(&home);
    let taken = parked_pi_slot(&home, &project).join("gamma");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("SKILL.md"), SKILL_MD).unwrap();
    let rt = runtime(&home, std::slice::from_ref(&project));
    let id = shared_deployment(&rt).id;

    let error = turn_off_for_agent(&rt, &ctx(), &request(id, "pi")).unwrap_err();

    assert!(
        error.message.contains("already exists"),
        "{}",
        error.message
    );
    assert!(is_link(&project.join(".claude/skills/gamma")));
    assert!(std::fs::symlink_metadata(project.join(".codex/skills/gamma")).is_err());
    assert_eq!(std::fs::read(taken.join("SKILL.md")).unwrap(), SKILL_MD);
    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn linked_agent_folders_refuse_preview_and_apply_without_losing_the_shared_skill() {
    for root_exists in [true, false] {
        let home = unique_temp_dir("agent_off_linked_roots");
        let project = project_in(&home);
        let pi = project.join(".pi/skills");
        if root_exists {
            std::fs::create_dir_all(&pi).unwrap();
        }
        std::fs::create_dir_all(project.join(".cursor")).unwrap();
        std::os::unix::fs::symlink(&pi, project.join(".cursor/skills")).unwrap();
        let before = tree(&project.join(".agents/skills/gamma"));
        let rt = runtime(&home, std::slice::from_ref(&project));
        let req = request(shared_deployment(&rt).id, "pi");
        let preview = turn_off_check(&rt, &ctx(), &req).unwrap();
        let result = turn_off_for_agent(&rt, &ctx(), &req);
        assert!(
            project.join(".agents/skills/gamma/SKILL.md").exists(),
            "shared skill lost: {result:?}"
        );
        assert_eq!(tree(&project.join(".agents/skills/gamma")), before);
        let refused = preview
            .refusal
            .expect("linked roots must be refused in preview");
        for label in ["pi", "Cursor"] {
            assert!(refused.reason.contains(label), "{}", refused.reason);
        }
        assert_eq!(
            result.unwrap_err().code,
            skill_studio_core::ErrorCode::Unsupported
        );
        assert!(!parked_pi_slot(&home, &project).join("gamma").exists());
        assert_eq!(
            std::fs::read_link(project.join(".cursor/skills")).unwrap(),
            pi
        );
    }
}

struct ChangeSettingsAtLease {
    inner: FileLease,
    home: PathBuf,
    project: PathBuf,
    changed: std::sync::atomic::AtomicBool,
}

impl skill_studio_core::ports::LeaseProvider for ChangeSettingsAtLease {
    fn acquire(
        &self,
        keys: &[skill_studio_core::ports::LeaseKey],
        mode: skill_studio_core::ports::LeaseMode,
        wait: std::time::Duration,
    ) -> Result<Box<dyn skill_studio_core::ports::LeaseHandle>, skill_studio_core::CoreError> {
        if mode == skill_studio_core::ports::LeaseMode::Exclusive
            && !self.changed.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            std::fs::write(self.home.join(".codex/config.toml"), format!("[[skills.config]]\npath = \"{}/.agents/skills/gamma/SKILL.md\"\nenabled = false\n", self.project.display())).unwrap();
        }
        skill_studio_core::ports::LeaseProvider::acquire(&self.inner, keys, mode, wait)
    }
}

#[test]
fn turning_off_pi_rechecks_settings_under_the_lease_or_reenables_codex() {
    let home = unique_temp_dir("agent_off_settings_at_lease");
    let project = project_in(&home);
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let mut rt = runtime(&home, std::slice::from_ref(&project));
    let id = shared_deployment(&rt).id;
    rt.ports.leases = Arc::new(ChangeSettingsAtLease {
        inner: FileLease::new(home.join(".leases")),
        home: home.clone(),
        project: project.clone(),
        changed: std::sync::atomic::AtomicBool::new(false),
    });
    let error = turn_off_for_agent(&rt, &ctx(), &request(id, "pi")).unwrap_err();
    assert!(
        error.message.contains("Codex") && error.message.contains("own settings"),
        "{}",
        error.message
    );
    assert!(project.join(".agents/skills/gamma/SKILL.md").exists());
    assert!(!project.join(".codex/skills/gamma").exists());
    std::fs::remove_dir_all(home).ok();
}
