// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr
)]

//! Real-disk tests for parking any real copy of a skill (#386): a global
//! agent folder, a project folder, the Universal folder, and the old flat
//! parked layout. Each test names the flow, what must hold, and what a
//! failure means.
//!
//! The git cases run the real `git` binary through the process spawner
//! port; they skip the tracked assertion, with a message, when it is absent.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::dto::{
    DeploymentDto, ListEventsRequest, ParkRequest, ScanRequest, UnparkRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{RootKind, SkillName};
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, ProcessSpawner, Runtime, ScopeFs, ToolLookup};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FailingFs, FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, RealProcessSpawner, SqliteHistoryOpener};

const PARKED_ROOT_RELATIVE: &str = ".agents/skills-parked";

fn write_skill(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: a parkable skill\n---\nBody.\n"),
    )
    .unwrap();
}

fn runtime(home: &Path, projects: &[PathBuf]) -> Runtime {
    runtime_with(
        home,
        projects,
        Arc::new(RealFs::new()),
        Arc::new(RealProcessSpawner::new()),
    )
}

fn runtime_with(
    home: &Path,
    projects: &[PathBuf],
    fs: Arc<dyn ScopeFs>,
    spawner: Arc<dyn ProcessSpawner>,
) -> Runtime {
    runtime_with_tools(home, projects, fs, spawner, None)
}

fn runtime_with_tools(
    home: &Path,
    projects: &[PathBuf],
    fs: Arc<dyn ScopeFs>,
    spawner: Arc<dyn ProcessSpawner>,
    tools: Option<Arc<dyn ToolLookup>>,
) -> Runtime {
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit {
        paths: projects.to_vec(),
    };
    let ports = Ports {
        fs,
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history").join("events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: Some(spawner),
        discovery: None,
        tools,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    Runtime::new(&scope, ports).unwrap()
}

fn deployments(rt: &Runtime, name: &str) -> Vec<DeploymentDto> {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    inventory
        .skills
        .into_iter()
        .filter(|skill| skill.name.0 == name)
        .flat_map(|skill| skill.deployments)
        .collect()
}

/// The one live copy under `root_kind` whose path is `path`.
fn live_copy(rt: &Runtime, name: &str, path: &Path) -> DeploymentDto {
    deployments(rt, name)
        .into_iter()
        .find(|d| d.root.kind != RootKind::Parked && d.path == path)
        .unwrap_or_else(|| panic!("no live copy of {name} at {}", path.display()))
}

/// The one parked copy of `name` that came from `origin_kind`.
fn parked_copy(rt: &Runtime, name: &str, origin_kind: &RootKind) -> DeploymentDto {
    deployments(rt, name)
        .into_iter()
        .find(|d| {
            d.root.kind == RootKind::Parked
                && d.parked_origin.as_ref().map(|o| &o.kind) == Some(origin_kind)
        })
        .unwrap_or_else(|| panic!("no parked copy of {name} from {origin_kind:?}"))
}

/// Flow: park a Universal copy, then put a new copy back at its origin and
/// unpark. Expectation: unpark refuses and leaves both folders alone.
/// Failure: unpark overwrites the live copy or deletes the parked one.
#[test]
fn unpark_refuses_when_a_live_copy_already_sits_at_the_origin() {
    let home = unique_temp_dir("park_any_unpark_blocked");
    let live = home.join(".agents/skills/foo");
    write_skill(&live, "foo");
    let rt = runtime(&home, &[]);
    let outcome = ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: live_copy(&rt, "foo", &live).id,
        },
    )
    .unwrap();
    write_skill(&live, "foo");

    let err = ops::unpark(
        &rt,
        &ctx(),
        &UnparkRequest {
            deployment_id: parked_copy(&rt, "foo", &RootKind::Universal).id,
        },
    )
    .unwrap_err();

    let displayed = err.sanitized(&rt.scope).to_string();
    assert!(
        displayed.contains("already exists") && displayed.contains(".agents/skills/foo"),
        "{displayed}"
    );
    assert!(!displayed.contains(home.to_str().unwrap()), "{displayed}");
    assert!(outcome.parked_path.join("SKILL.md").exists());
    assert!(live.join("SKILL.md").exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: park a Universal copy, put a new one back, and park that too.
/// Expectation: the second park refuses because a parked copy already exists
/// for that origin. Failure: the first parked copy is overwritten.
#[test]
fn park_refuses_when_a_parked_copy_already_exists_for_the_same_origin() {
    let home = unique_temp_dir("park_any_park_blocked");
    let live = home.join(".agents/skills/foo");
    write_skill(&live, "foo");
    let rt = runtime(&home, &[]);
    let first = ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: live_copy(&rt, "foo", &live).id,
        },
    )
    .unwrap();
    write_skill(&live, "foo");

    let err = ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: live_copy(&rt, "foo", &live).id,
        },
    )
    .unwrap_err();

    assert!(
        err.message
            .contains("parked copy from this folder already exists"),
        "{}",
        err.message
    );
    assert!(live.join("SKILL.md").exists());
    assert!(first.parked_path.join("SKILL.md").exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: park a skill that a Claude Code plugin ships. Expectation: refused
/// with the `/plugin` hint. Failure: park moves files out of the plugin cache.
#[test]
fn park_refuses_a_plugin_copy_and_points_at_the_plugin_command() {
    let home = unique_temp_dir("park_any_plugin");
    let root = home.join(".claude/plugins/cache/vendor-1/plugin-1/1.0.0");
    std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
    std::fs::write(
        root.join(".claude-plugin/plugin.json"),
        br#"{"name":"plugin-1","version":"1.0.0"}"#,
    )
    .unwrap();
    let shipped = root.join("skills/shipped");
    write_skill(&shipped, "shipped");
    let rt = runtime(&home, &[]);
    let copy = deployments(&rt, "shipped")
        .into_iter()
        .next()
        .expect("the plugin skill is scanned");

    let err = ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: copy.id,
        },
    )
    .unwrap_err();

    assert!(err.message.contains("/plugin"), "{}", err.message);
    assert!(shipped.join("SKILL.md").exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Forgets every journal row, so an unpark has only the parked folder and
/// its markers to go on.
fn forget_history(home: &Path) {
    std::fs::remove_dir_all(home.join(".history")).unwrap();
}

fn park_copy_at(rt: &Runtime, name: &str, path: &Path) -> PathBuf {
    ops::park(
        rt,
        &ctx(),
        &ParkRequest {
            deployment_id: live_copy(rt, name, path).id,
        },
    )
    .unwrap()
    .parked_path
}

fn only_parked_copy(rt: &Runtime, name: &str) -> DeploymentDto {
    deployments(rt, name)
        .into_iter()
        .find(|d| d.root.kind == RootKind::Parked)
        .unwrap_or_else(|| panic!("no parked copy of {name}"))
}

/// Flow: park a project copy across volumes, with one file that cannot be
/// read halfway through the copy. Expectation: park fails, the source is
/// untouched, and no parked folder (not even the empty project key folder)
/// is left. Failure: a partial copy or an empty key folder stays behind, or
/// the source loses files.
#[test]
fn failed_cross_volume_park_leaves_the_source_whole_and_no_parked_folders() {
    use std::os::unix::fs::PermissionsExt;
    let home = unique_temp_dir("park_any_exdev_fail");
    let project = home.join("work/app");
    let live = project.join(".claude/skills/foo");
    write_skill(&live, "foo");
    std::fs::write(live.join("z-unreadable.md"), "secret").unwrap();
    std::fs::set_permissions(
        live.join("z-unreadable.md"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let failing = Arc::new(FailingFs::wrap(Arc::new(RealFs::new())));
    let rt = runtime_with(
        &home,
        std::slice::from_ref(&project),
        failing.clone(),
        Arc::new(RealProcessSpawner::new()),
    );
    let deployment_id = live_copy(&rt, "foo", &live).id;
    failing.fail_next_rename_cross_device();

    let result = ops::park(&rt, &ctx(), &ParkRequest { deployment_id });

    std::fs::set_permissions(
        live.join("z-unreadable.md"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(result.is_err(), "an unreadable file must fail the park");
    assert!(live.join("SKILL.md").exists());
    assert!(live.join("z-unreadable.md").exists());
    assert!(
        !home.join(PARKED_ROOT_RELATIVE).exists(),
        "no partial copy or key folder may remain"
    );
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: park a project copy, forget the journal, then unpark with a scope
/// that no longer covers that project. Expectation: refused, nothing moves.
/// Failure: a marker alone writes into a folder outside the scope.
#[test]
fn unpark_without_a_journal_row_refuses_a_project_outside_the_scope() {
    let home = unique_temp_dir("park_any_project_unknown");
    let project = home.join("work/app");
    let live = project.join(".claude/skills/foo");
    write_skill(&live, "foo");
    let rt = runtime(&home, std::slice::from_ref(&project));
    let parked = park_copy_at(&rt, "foo", &live);
    forget_history(&home);
    let rt = runtime(&home, &[]);

    let result = ops::unpark(
        &rt,
        &ctx(),
        &UnparkRequest {
            deployment_id: only_parked_copy(&rt, "foo").id,
        },
    );

    assert!(
        result.is_err(),
        "a project the scope does not know must be refused"
    );
    assert!(parked.join("SKILL.md").exists());
    assert!(!live.exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: park a Codex copy, forget the journal, rewrite its `.origin` marker
/// to a path outside the catalog, and unpark. Expectation: refused, the
/// parked copy stays. Failure: a hand-edited marker steers the copy to any
/// folder it names.
#[test]
fn unpark_without_a_journal_row_refuses_a_marker_that_names_an_unknown_folder() {
    let home = unique_temp_dir("park_any_marker_evil");
    let live = home.join(".codex/skills/foo");
    write_skill(&live, "foo");
    let rt = runtime(&home, &[]);
    let parked = park_copy_at(&rt, "foo", &live);
    forget_history(&home);
    std::fs::write(
        home.join(PARKED_ROOT_RELATIVE).join("codex/.origin/foo"),
        "../../../elsewhere",
    )
    .unwrap();
    let rt = runtime(&home, &[]);

    let result = ops::unpark(
        &rt,
        &ctx(),
        &UnparkRequest {
            deployment_id: only_parked_copy(&rt, "foo").id,
        },
    );

    assert!(
        result.is_err(),
        "a marker naming an unknown folder must be refused"
    );
    assert!(parked.join("SKILL.md").exists());
    assert!(!home.parent().unwrap().join("elsewhere").exists());
    std::fs::remove_dir_all(&home).ok();
}

fn failing_runtime(home: &Path, projects: &[PathBuf]) -> (Runtime, Arc<FailingFs>) {
    let failing = Arc::new(FailingFs::wrap(Arc::new(RealFs::new())));
    let rt = runtime_with(
        home,
        projects,
        failing.clone(),
        Arc::new(RealProcessSpawner::new()),
    );
    (rt, failing)
}

/// Flow: a cross-volume park of a folder with a link inside it. Expectation:
/// refused with a reason, source untouched, nothing parked. Failure: the
/// copy follows the link, or the delete removes files the link points at.
#[test]
fn cross_volume_park_refuses_a_folder_that_holds_a_link() {
    let home = unique_temp_dir("park_any_exdev_inner_link");
    let live = home.join(".codex/skills/foo");
    write_skill(&live, "foo");
    let outside = home.join("outside");
    write_skill(&outside, "outside");
    std::os::unix::fs::symlink(&outside, live.join("ref")).unwrap();
    let (rt, failing) = failing_runtime(&home, &[]);
    let deployment_id = live_copy(&rt, "foo", &live).id;
    failing.fail_next_rename_cross_device();

    let result = ops::park(&rt, &ctx(), &ParkRequest { deployment_id });

    assert!(result.is_err());
    assert!(live.join("SKILL.md").exists());
    assert!(std::fs::symlink_metadata(live.join("ref")).is_ok());
    assert!(outside.join("SKILL.md").exists());
    assert!(!home.join(PARKED_ROOT_RELATIVE).exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a cross-volume park of a skill that is itself a link (allowed in
/// the Universal folder). Expectation: refused, the link and the folder it
/// points at are untouched. Failure: the walk follows the link and the
/// delete empties the folder it points at.
#[test]
fn cross_volume_park_refuses_a_skill_that_is_a_link() {
    let home = unique_temp_dir("park_any_exdev_skill_link");
    let real = home.join("elsewhere/foo");
    write_skill(&real, "foo");
    let live = home.join(".agents/skills/foo");
    std::fs::create_dir_all(live.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, &live).unwrap();
    let (rt, failing) = failing_runtime(&home, &[]);
    let deployment_id = live_copy(&rt, "foo", &live).id;
    failing.fail_next_rename_cross_device();

    let result = ops::park(&rt, &ctx(), &ParkRequest { deployment_id });

    assert!(result.is_err());
    assert!(real.join("SKILL.md").exists(), "the link target must stay");
    assert!(std::fs::symlink_metadata(&live)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(!home.join(PARKED_ROOT_RELATIVE).exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a cross-volume park where one copied file comes out wrong.
/// Expectation: park fails, the source is whole, no parked folder is left.
/// Failure: the bad copy is trusted and the good source is deleted.
#[test]
fn cross_volume_park_rejects_a_copy_whose_content_differs() {
    let home = unique_temp_dir("park_any_exdev_hash");
    let live = home.join(".codex/skills/foo");
    write_skill(&live, "foo");
    let (rt, failing) = failing_runtime(&home, &[]);
    let deployment_id = live_copy(&rt, "foo", &live).id;
    failing.fail_next_rename_cross_device();
    failing.corrupt_next_new_file_with_mode();

    let result = ops::park(&rt, &ctx(), &ParkRequest { deployment_id });

    assert!(result.is_err());
    assert!(std::fs::read_to_string(live.join("SKILL.md"))
        .unwrap()
        .contains("Body."));
    assert!(!home.join(PARKED_ROOT_RELATIVE).exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: unpark moves the skill back, then recreating its link fails.
/// Expectation: unpark errors, the message says the skill is back, the
/// skill is at its origin, and the journal row is Failed, not Pending.
/// Failure: the row stays Pending forever while the files already moved.
#[test]
fn unpark_marks_the_row_failed_when_a_link_cannot_be_recreated() {
    let home = unique_temp_dir("park_any_relink_fails");
    let live = home.join(".codex/skills/foo");
    write_skill(&live, "foo");
    let link = home.join(".claude/skills/foo");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../../.codex/skills/foo", &link).unwrap();
    let (rt, failing) = failing_runtime(&home, &[]);
    park_copy_at(&rt, "foo", &live);
    failing.fail_next_symlink();

    let result = ops::unpark(
        &rt,
        &ctx(),
        &UnparkRequest {
            deployment_id: only_parked_copy(&rt, "foo").id,
        },
    );

    let err = result.unwrap_err();
    assert!(
        err.message.contains("is back at its place"),
        "{}",
        err.message
    );
    assert!(live.join("SKILL.md").exists());
    let events = ops::list_events(
        &rt,
        &ctx(),
        &ListEventsRequest {
            skill: Some(SkillName("foo".to_string())),
            limit: 0,
            after: None,
            check_drift: false,
        },
    )
    .unwrap();
    let unpark_row = events.iter().find(|e| e.kind == "unpark").unwrap();
    assert_eq!(unpark_row.status, "failed");
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a user folder named `.park-trash-notes` sits in a root; a skill in
/// that root is parked. Expectation: the folder and its file survive, because
/// the sweep only takes the exact `.park-trash-<digits>-<digits>` names.
/// Failure: the loose prefix match deletes a user's own folder.
#[test]
fn park_sweep_leaves_a_user_folder_with_a_similar_name() {
    let home = unique_temp_dir("park_any_sweep_user_folder");
    let root = home.join(".codex/skills");
    let live = root.join("foo");
    write_skill(&live, "foo");
    let user = root.join(".park-trash-notes");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("todo.txt"), "mine").unwrap();
    let rt = runtime(&home, &[]);

    park_copy_at(&rt, "foo", &live);

    assert!(user.join("todo.txt").exists());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a stale trash folder holds a link to a folder elsewhere; a park in
/// that root sweeps it. Expectation: the link is removed and the folder it
/// points at is untouched. Failure: the sweep follows the link and deletes
/// the target's files.
#[test]
fn park_sweep_unlinks_a_link_inside_trash_and_keeps_its_target() {
    let home = unique_temp_dir("park_any_sweep_inner_link");
    let root = home.join(".codex/skills");
    let live = root.join("foo");
    write_skill(&live, "foo");
    let stale = root.join(".park-trash-3-3");
    write_skill(&stale, "stale");
    let outside = home.join("outside");
    write_skill(&outside, "outside");
    std::os::unix::fs::symlink(&outside, stale.join("ref")).unwrap();
    let rt = runtime(&home, &[]);

    park_copy_at(&rt, "foo", &live);

    assert!(!stale.exists());
    assert!(outside.join("SKILL.md").exists());
    std::fs::remove_dir_all(&home).ok();
}
