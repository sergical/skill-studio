#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk tests for converting an agent folder that links the whole
//! shared skills folder, turning one skill off in it, repairing a broken
//! link, and undoing each through the shared `restore_event` the CLI, MCP
//! and desktop all call.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use proptest::prelude::*;

use skill_studio_core::dto::{
    EventDto, InstallFile, InstallLinkMode, InstallMethod, InstallRequest, ListEventsRequest,
    ParkRequest, RemoveRequest, RestoreCapability, RestoreRequest, ScanRequest, UnparkRequest,
};
use skill_studio_core::events::{EventDraft, EventKind};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{
    AgentId, DeploymentId, EventId, RootKind, RootScope, SkillDestination, SkillName,
};
use skill_studio_core::ops;
use skill_studio_core::ops_materialize::{
    self as ops_materialize, convert_root_then_turn_off, convert_root_then_turn_off_with_phases,
    crash_link_undo_at, repair_link, ConvertThenTurnOffRequest, RepairLinkAction,
    RepairLinkRequest, INJECTED_CRASH,
};
use skill_studio_core::ports::{acquire_exclusive, HistoryAccess, MutationSession, Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};
use skill_studio_core::{CoreError, ErrorCode};
use skill_studio_host::{fail_next_converted_skill_off, FileLease, RealFs, SqliteHistoryOpener};

fn runtime(home: &Path) -> Runtime {
    runtime_with_projects(home, &[])
}

fn runtime_with_projects(home: &Path, projects: &[PathBuf]) -> Runtime {
    runtime_with_projects_and_agent_homes(home, projects, &[])
}

fn runtime_with_projects_and_agent_homes(
    home: &Path,
    projects: &[PathBuf],
    agent_homes: &[(&str, PathBuf)],
) -> Runtime {
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(history_db(home))),
        sink: Arc::new(RecordingSink::default()),
        spawner: None,
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit {
        paths: projects.to_vec(),
    };
    for (name, root) in agent_homes {
        scope.agent_home_roots.insert((*name).into(), root.clone());
    }
    Runtime::new(&scope, ports).unwrap()
}

fn history_db(home: &Path) -> PathBuf {
    home.join(".history").join("events.sqlite3")
}

/// A home whose `~/.claude/skills` links the shared folder, as `npx skills`
/// leaves it, with two shared skills and one linked in from a checkout.
fn linked_home() -> PathBuf {
    let home = unique_temp_dir("materialize");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(home).unwrap();
    for name in ["alpha", "beta"] {
        let dir = home.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: d\n---\n"),
        )
        .unwrap();
    }
    let checkout = home.join("code/gamma");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::write(
        checkout.join("SKILL.md"),
        "---\nname: gamma\ndescription: d\n---\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&checkout, home.join(".agents/skills/gamma")).unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", home.join(".claude/skills")).unwrap();
    home
}

fn turn_off_request(home: &Path, skill: &str) -> ConvertThenTurnOffRequest {
    let root = home.join(".claude/skills");
    ConvertThenTurnOffRequest {
        deployment_path: root.join(skill),
        root,
        shared_root: home.join(".agents/skills"),
        skill: SkillName(skill.into()),
        harness: AgentId::parse("claude-code").unwrap(),
        deployment_id: format!("test:{skill}"),
        scope: "global".into(),
        project_path: None,
    }
}

fn events(rt: &Runtime) -> Vec<EventDto> {
    ops::list_events(
        rt,
        &ctx(),
        &ListEventsRequest {
            skill: None,
            limit: 0,
            after: None,
            check_drift: false,
        },
    )
    .unwrap()
}

fn event_of(rt: &Runtime, kind: &str) -> EventDto {
    events(rt)
        .into_iter()
        .find(|event| event.kind == kind)
        .unwrap_or_else(|| panic!("no {kind} row"))
}

fn undo(rt: &Runtime, id: &EventId) -> Result<EventId, CoreError> {
    ops::restore_event(
        rt,
        &ctx(),
        &RestoreRequest {
            event_id: id.clone(),
            force: false,
        },
    )
    .map(|outcome| outcome.restore_event_id)
}

fn link_text(path: &Path) -> Option<PathBuf> {
    std::fs::read_link(path).ok()
}

/// Turning one skill off in a whole-folder link converts the folder into
/// one relative link per skill and removes only that skill's link. Undo of
/// the turn-off puts the link back, and only then can the conversion be
/// undone, leaving the original whole-folder link.
#[test]
fn turning_off_one_skill_converts_the_folder_and_both_steps_undo() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");

    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();

    assert!(std::fs::symlink_metadata(&root).unwrap().is_dir());
    assert!(std::fs::symlink_metadata(root.join("alpha")).is_err());
    assert_eq!(
        link_text(&root.join("beta")),
        Some(PathBuf::from("../../.agents/skills/beta")),
        "links are relative, the way npx skills writes them"
    );
    assert_eq!(
        std::fs::canonicalize(root.join("gamma")).unwrap(),
        home.join("code/gamma"),
        "a skill linked in from a checkout stays visible to the agent"
    );
    let intent = event_of(&rt, "materialize_then_disable");
    assert_eq!(intent.status, "done");

    let conversion = event_of(&rt, "explode_shared_dir");
    let refused = undo(&rt, &conversion.id).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported);
    assert!(refused.message.contains("alpha"), "{}", refused.message);

    undo(&rt, &event_of(&rt, "unlink_harness").id).unwrap();
    assert_eq!(
        std::fs::canonicalize(root.join("alpha")).unwrap(),
        home.join(".agents/skills/alpha")
    );

    undo(&rt, &conversion.id).unwrap();
    assert_eq!(link_text(&root), Some(PathBuf::from("../.agents/skills")));
}

/// A link row written by an older desktop (the same kind and inverse
/// shape) undoes through the shared Undo, and the Undo redoes.
#[test]
fn a_desktop_link_row_undoes_and_redoes_through_the_shared_undo() {
    let home = linked_home();
    std::fs::remove_file(home.join(".claude/skills")).unwrap();
    std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
    let link = home.join(".claude/skills/alpha");
    let rt = runtime(&home);
    let id = EventId("01JDESKTOPUNLINK0000000000".into());
    let guard = acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope).unwrap();
    let mut store = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadWrite)
        .unwrap()
        .unwrap();
    store
        .record(
            &guard,
            &id,
            &EventDraft {
                kind: EventKind::UnlinkHarness,
                skill: SkillName("alpha".into()),
                harness: Some(AgentId::parse("claude-code").unwrap()),
                scope: None,
                project_path: None,
                payload: serde_json::json!({ "root": home.join(".claude/skills") }),
                inverse: Some(serde_json::json!({
                    "op": "recreate_symlink",
                    "link": link,
                    "target": "../../.agents/skills/alpha",
                    "pre_fingerprint": "unused",
                    "post_fingerprint": "absent",
                })),
                backup_dir: None,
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
    drop(store);
    drop(guard);

    let restore = undo(&rt, &id).unwrap();
    assert_eq!(
        link_text(&link),
        Some(PathBuf::from("../../.agents/skills/alpha"))
    );

    undo(&rt, &restore).unwrap();
    assert!(
        std::fs::symlink_metadata(&link).is_err(),
        "Redo removes the link again"
    );
}

/// An older desktop recorded a link inside an agent skills folder that is a
/// symlink to a checkout outside the home. Undo puts that link back, and a
/// path that is not under that folder stays refused.
#[test]
fn undo_restores_a_link_in_a_skills_folder_outside_the_home() {
    let home = unique_temp_dir("materialize_outside_home");
    let outside = unique_temp_dir("materialize_outside_checkout");
    let elsewhere = unique_temp_dir("materialize_outside_elsewhere");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let home = std::fs::canonicalize(&home).unwrap();
    let outside = std::fs::canonicalize(&outside).unwrap();
    let elsewhere = std::fs::canonicalize(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".claude/skills")).unwrap();
    let link = home.join(".claude/skills/alpha");
    let rt = runtime(&home);
    record_removed_link(&rt, "01JOUTSIDELINK000000000000", &link, Some(&outside));

    let original = EventId("01JOUTSIDELINK000000000000".into());
    let restore = undo(&rt, &original).unwrap();
    assert_eq!(link_text(&link), Some(PathBuf::from("../shared/alpha")));
    assert_eq!(
        std::fs::canonicalize(link.parent().unwrap()).unwrap(),
        outside
    );

    let home_checkout = home.join("checkout");
    std::fs::create_dir_all(&home_checkout).unwrap();
    let moved = home_checkout.join("alpha");
    std::os::unix::fs::symlink("../shared/alpha", &moved).unwrap();
    std::fs::remove_file(home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(&home_checkout, home.join(".claude/skills")).unwrap();
    let refused = undo(&rt, &restore).unwrap_err();
    assert_eq!(refused.code, ErrorCode::DriftConflict);
    assert_eq!(link_text(&moved), Some(PathBuf::from("../shared/alpha")));
    assert_eq!(restore_state(&rt, &restore), RestoreCapability::Yes);

    std::fs::remove_file(home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".claude/skills")).unwrap();
    undo(&rt, &restore).unwrap();
    assert!(std::fs::symlink_metadata(&link).is_err());

    let stray = outside.join("stray");
    let stray_id = EventId("01JOUTSIDESTRAY00000000000".into());
    record_removed_link(&rt, &stray_id.0, &stray, Some(&outside));
    let refused = undo(&rt, &stray_id).unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    assert!(std::fs::symlink_metadata(&stray).is_err());
    assert_eq!(restore_state(&rt, &stray_id), RestoreCapability::Yes);

    let mismatched = home.join(".claude/skills/beta");
    let mismatched_id = EventId("01JOUTSIDEMISMATCH000000000".into());
    record_removed_link(&rt, &mismatched_id.0, &mismatched, Some(&elsewhere));
    let refused = undo(&rt, &mismatched_id).unwrap_err();
    assert_eq!(refused.code, ErrorCode::DriftConflict);
    assert!(std::fs::symlink_metadata(&mismatched).is_err());
    assert_eq!(restore_state(&rt, &mismatched_id), RestoreCapability::Yes);
}

#[test]
fn undo_restores_a_link_in_a_project_skills_folder_outside_the_home() {
    let home = unique_temp_dir("materialize_project_outside_home");
    let outside = unique_temp_dir("materialize_project_outside_checkout");
    let project = home.join("proj");
    std::fs::create_dir_all(project.join(".claude")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let home = std::fs::canonicalize(&home).unwrap();
    let outside = std::fs::canonicalize(&outside).unwrap();
    let project = home.join("proj");
    std::os::unix::fs::symlink(&outside, project.join(".claude/skills")).unwrap();
    let rt = runtime_with_projects(&home, std::slice::from_ref(&project));
    let link = project.join(".claude/skills/alpha");
    record_removed_link(&rt, "01JPROJECTLINK000000000000", &link, Some(&outside));

    undo(&rt, &EventId("01JPROJECTLINK000000000000".into())).unwrap();
    assert_eq!(link_text(&link), Some(PathBuf::from("../shared/alpha")));
    assert_eq!(
        std::fs::canonicalize(link.parent().unwrap()).unwrap(),
        outside
    );
}

fn restore_state(rt: &Runtime, id: &EventId) -> RestoreCapability {
    events(rt)
        .into_iter()
        .find(|event| event.id == *id)
        .unwrap()
        .restore
}

fn record_removed_link(rt: &Runtime, id: &str, link: &Path, parent: Option<&Path>) {
    let id = EventId(id.into());
    let guard = acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope).unwrap();
    let mut store = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadWrite)
        .unwrap()
        .unwrap();
    let mut inverse = serde_json::json!({
        "op": "recreate_symlink",
        "link": link,
        "target": "../shared/alpha",
        "pre_fingerprint": "unused",
        "post_fingerprint": "absent",
    });
    if let Some(parent) = parent {
        let key = link.to_str().unwrap();
        inverse["undo_linked_parents"] = serde_json::json!({ key: parent });
    }
    store
        .record(
            &guard,
            &id,
            &EventDraft {
                kind: EventKind::UnlinkHarness,
                skill: SkillName("alpha".into()),
                harness: Some(AgentId::parse("claude-code").unwrap()),
                scope: None,
                project_path: None,
                payload: serde_json::json!({ "root": link.parent().unwrap() }),
                inverse: Some(inverse),
                backup_dir: None,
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
}

/// Repointing a broken link records the old target; Undo puts the broken
/// link back exactly, and Redo repoints it again.
#[test]
fn repairing_a_broken_link_undoes_to_the_exact_old_link() {
    let home = linked_home();
    std::fs::remove_file(home.join(".claude/skills")).unwrap();
    std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
    let link = home.join(".claude/skills/alpha");
    std::os::unix::fs::symlink("/gone/alpha", &link).unwrap();
    let rt = runtime(&home);

    let id = repair_link(
        &rt,
        &ctx(),
        &RepairLinkRequest {
            link: link.clone(),
            skill: SkillName("alpha".into()),
            harness: AgentId::parse("claude-code").unwrap(),
            action: RepairLinkAction::Relink {
                target: home.join(".agents/skills/alpha"),
            },
        },
    )
    .unwrap();
    assert_eq!(link_text(&link), Some(home.join(".agents/skills/alpha")));

    let restore = undo(&rt, &id).unwrap();
    assert_eq!(link_text(&link), Some(PathBuf::from("/gone/alpha")));

    undo(&rt, &restore).unwrap();
    assert_eq!(
        link_text(&link),
        Some(home.join(".agents/skills/alpha")),
        "Redo points the link at the healthy copy again"
    );
}

/// Undo of a per-agent turn-off puts the link back and clears the off mark
/// in the same commit as recording the undo finished. A crash before that
/// commit leaves the skill off, so the next reconcile removes the restored
/// link and Undo can be tried again.
#[test]
fn a_crash_before_undo_of_a_turn_off_commits_can_be_retried() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
    let turn_off = event_of(&rt, "unlink_harness").id;

    let crashed = {
        let _crash = crash_link_undo_at("before_restore_commit");
        undo(&rt, &turn_off)
    };
    assert!(crashed.unwrap_err().message.starts_with(INJECTED_CRASH));
    let off = skills_off(&rt, &root);
    assert!(
        off.iter().any(|name| name == "alpha"),
        "the off mark was cleared before the undo was recorded as finished: {off:?}"
    );

    ops_materialize::reconcile(&rt, &ctx()).unwrap();
    assert!(
        std::fs::symlink_metadata(root.join("alpha")).is_err(),
        "reconcile left the restored link while the skill was still off"
    );

    undo(&rt, &turn_off).unwrap();
    assert!(root.join("alpha/SKILL.md").exists());
    let off = skills_off(&rt, &root);
    assert!(
        !off.iter().any(|name| name == "alpha"),
        "Undo finished and left the skill marked off: {off:?}"
    );
    assert!(matches!(
        event_of(&rt, "unlink_harness").restore,
        RestoreCapability::Reverted { .. }
    ));
}

/// If clearing the off mark fails inside the Undo finish commit, the restore
/// row must stay unfinished. A store that finishes first and clears the mark
/// afterward would leave Activity done while the skill stayed off.
#[test]
fn a_failed_off_mark_clear_leaves_the_undo_unfinished() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
    let turn_off = event_of(&rt, "unlink_harness").id;

    let failed = {
        let _fail = fail_next_converted_skill_off();
        undo(&rt, &turn_off)
    };
    assert!(
        failed
            .unwrap_err()
            .message
            .contains("injected converted-skill off-mark failure"),
        "expected the injected off-mark failure"
    );
    assert_eq!(
        event_of(&rt, "restore").status,
        "pending",
        "the restore row finished even though clearing the off mark failed"
    );
    let off = skills_off(&rt, &root);
    assert!(
        off.iter().any(|name| name == "alpha"),
        "the off mark was cleared even though the write failed: {off:?}"
    );
}

fn skills_off(rt: &Runtime, root: &Path) -> Vec<String> {
    let store = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)
        .unwrap()
        .unwrap();
    skill_studio_core::ports::HistoryStore::converted_skills_off(store.as_ref(), root).unwrap()
}

/// A crash after the old whole-folder link is removed leaves no folder at
/// all for the agent. The next write anywhere publishes the staged folder
/// and finishes the turn-off.
#[test]
fn a_crash_mid_conversion_is_finished_by_the_next_write() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");

    let crashed = convert_root_then_turn_off_with_phases(
        &rt,
        &ctx(),
        &turn_off_request(&home, "alpha"),
        &|phase| {
            if phase == "materialize_root_removed" {
                Err(CoreError::new(ErrorCode::Internal, INJECTED_CRASH))
            } else {
                Ok(())
            }
        },
    );
    assert!(crashed.is_err());
    assert!(std::fs::symlink_metadata(&root).is_err());

    // Any write takes the lease and recovers first; this one then fails.
    let _ = undo(&rt, &EventId("01JNOSUCHEVENT000000000000".into()));

    assert!(std::fs::symlink_metadata(&root).unwrap().is_dir());
    assert!(std::fs::symlink_metadata(root.join("alpha")).is_err());
    assert!(root.join("beta/SKILL.md").exists());
    assert_eq!(event_of(&rt, "materialize_then_disable").status, "done");
    assert_eq!(event_of(&rt, "explode_shared_dir").status, "done");
}

/// The app killed right after the skill's link is removed: the next write
/// finishes the turn-off, and both steps still undo in order.
#[test]
fn a_crash_after_the_link_is_removed_still_leaves_both_steps_undoable() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");

    let crashed = convert_root_then_turn_off_with_phases(
        &rt,
        &ctx(),
        &turn_off_request(&home, "alpha"),
        &|phase| {
            if phase == "disable_link_removed" {
                Err(CoreError::new(ErrorCode::Internal, INJECTED_CRASH))
            } else {
                Ok(())
            }
        },
    );
    assert!(crashed.is_err());
    let _ = undo(&rt, &EventId("01JNOSUCHEVENT000000000000".into()));
    assert_eq!(event_of(&rt, "materialize_then_disable").status, "done");

    undo(&rt, &event_of(&rt, "unlink_harness").id).unwrap();
    assert!(root.join("alpha/SKILL.md").exists());
    undo(&rt, &event_of(&rt, "explode_shared_dir").id).unwrap();
    assert_eq!(link_text(&root), Some(PathBuf::from("../.agents/skills")));
}

/// A link added to the converted folder that the shared folder lacks would
/// be lost by going back to the whole-folder link, so Undo refuses, even
/// with force, and names it.
#[test]
fn undoing_a_conversion_keeps_a_link_added_since() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    ops_materialize::convert_root(
        &rt,
        &ctx(),
        &ops_materialize::ConvertRootRequest {
            root: root.clone(),
            harness: AgentId::parse("claude-code").unwrap(),
        },
    )
    .unwrap();
    let own = home.join("code/own");
    std::fs::create_dir_all(&own).unwrap();
    std::os::unix::fs::symlink(&own, root.join("own")).unwrap();

    let refused = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: event_of(&rt, "explode_shared_dir").id,
            force: true,
        },
    )
    .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported);
    assert!(refused.message.contains("own"), "{}", refused.message);
    assert_eq!(link_text(&root.join("own")), Some(own));
}

fn install_universal_copy(rt: &Runtime, skill: &str) {
    ops::install(
        rt,
        &ctx(),
        &InstallRequest {
            skill: SkillName(skill.into()),
            method: InstallMethod::Copy,
            scope: RootScope::Global,
            harnesses: vec![AgentId::from("universal")],
            files: vec![InstallFile {
                relative_path: PathBuf::from("SKILL.md"),
                contents: format!("---\nname: {skill}\ndescription: d\n---\n").into_bytes(),
                mode: None,
            }],
            source: None,
            trust_identity: None,
            trust_confirmed: false,
            allow_reported_source: false,
            save_as_preference: false,
            link_mode: InstallLinkMode::Link,
            destination: SkillDestination::Universal,
        },
    )
    .unwrap();
}

fn universal_copy(rt: &Runtime, skill: &str) -> DeploymentId {
    ops::scan(rt, &ctx(), &ScanRequest::default())
        .unwrap()
        .skills
        .into_iter()
        .find(|found| found.name.0 == skill)
        .and_then(|found| {
            found
                .deployments
                .into_iter()
                .find(|d| d.root.kind == RootKind::Universal)
        })
        .unwrap_or_else(|| panic!("no shared copy of {skill}"))
        .id
}

/// A skill another tool drops into the shared folder stays out of a split
/// agent folder through a read-only scan. The next write links it before
/// that write reads the disk, so the write sees the skill in the agent folder.
#[test]
fn an_outside_install_reaches_a_split_folder_when_the_next_write_starts() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();

    let delta = home.join(".agents/skills/delta");
    std::fs::create_dir_all(&delta).unwrap();
    std::fs::write(
        delta.join("SKILL.md"),
        "---\nname: delta\ndescription: d\n---\n",
    )
    .unwrap();

    ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    assert!(
        std::fs::symlink_metadata(root.join("delta")).is_err(),
        "a read-only scan must leave the split folder unchanged"
    );

    let session = MutationSession::begin_for(
        &rt,
        &ctx(),
        std::slice::from_ref(&SkillName("delta".into())),
    )
    .unwrap();
    assert_eq!(
        link_text(&root.join("delta")),
        Some(PathBuf::from("../../.agents/skills/delta"))
    );
    let claude = AgentId::parse("claude-code").unwrap();
    let seen = session
        .fresh
        .skills
        .iter()
        .find(|skill| skill.name.0 == "delta")
        .and_then(|skill| {
            skill.deployments.iter().find(|deployment| {
                deployment.root.kind == RootKind::Harness(claude.clone()) && deployment.is_symlink
            })
        });
    assert!(
        seen.is_some(),
        "the write's inventory must include the link it just created"
    );
    drop(session);
}

/// A skill installed into the shared folder after Claude Code's folder was
/// split into one link per skill reaches Claude Code when that install
/// finishes, and the skill turned off for Claude Code stays off. A real
/// folder the user keeps in the split folder stays as it is, and a link an
/// outside `npx skills update` puts back for the turned-off skill is taken
/// out again. Once that folder is gone and the skill is back on, the split
/// still undoes to the one whole-folder link without force, but not while
/// the user's own link to a missing checkout is in it.
#[test]
fn a_skill_installed_after_splitting_reaches_the_agent_and_a_turned_off_skill_stays_off() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
    let own = root.join("own");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("SKILL.md"), "mine").unwrap();

    install_universal_copy(&rt, "delta");

    assert_eq!(
        link_text(&root.join("delta")),
        Some(PathBuf::from("../../.agents/skills/delta"))
    );
    assert_eq!(link_text(&root.join("alpha")), None);
    assert!(std::fs::symlink_metadata(root.join("alpha")).is_err());
    assert_eq!(
        std::fs::read_to_string(own.join("SKILL.md")).unwrap(),
        "mine"
    );
    let row = event_of(&rt, "reconcile_add_link");
    assert_eq!(row.skill.0, "delta");
    assert_eq!(row.restore, RestoreCapability::NoInverse);

    std::os::unix::fs::symlink("../../.agents/skills/alpha", root.join("alpha")).unwrap();
    ops_materialize::reconcile(&rt, &ctx()).unwrap();
    assert!(std::fs::symlink_metadata(root.join("alpha")).is_err());

    std::fs::remove_dir_all(&own).unwrap();
    undo(&rt, &event_of(&rt, "unlink_harness").id).unwrap();
    let mine = root.join("mine");
    std::os::unix::fs::symlink("../../code/missing", &mine).unwrap();
    let conversion = event_of(&rt, "explode_shared_dir").id;
    assert!(undo(&rt, &conversion).is_err());
    assert_eq!(link_text(&mine), Some(PathBuf::from("../../code/missing")));
    std::fs::remove_file(&mine).unwrap();
    undo(&rt, &conversion).unwrap();
    assert_eq!(link_text(&root), Some(PathBuf::from("../.agents/skills")));
    assert!(root.join("delta/SKILL.md").is_file());
}

/// An `npx skills update` run outside Skill Studio puts back the link of a
/// turned-off skill. Undo of the turn-off still works without force: it takes
/// that link out before it checks whether the link changed.
#[test]
fn undo_of_a_turn_off_works_after_an_outside_update_put_the_link_back() {
    let home = linked_home();
    let rt = runtime(&home);
    let link = home.join(".claude/skills/alpha");
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
    std::os::unix::fs::symlink("../../.agents/skills/alpha", &link).unwrap();

    undo(&rt, &event_of(&rt, "unlink_harness").id).unwrap();

    assert!(link.join("SKILL.md").is_file());
    assert!(
        skills_off(&rt, &home.join(".claude/skills")).is_empty(),
        "the skill must be on again"
    );
}

/// Puts the split folder's write bit back when the test ends, including
/// after a panic, so the temp home can be removed.
struct RestoreWrite(PathBuf);

impl Drop for RestoreWrite {
    fn drop(&mut self) {
        let Ok(meta) = std::fs::metadata(&self.0) else {
            return;
        };
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = std::fs::set_permissions(&self.0, perms);
    }
}

/// Installing a shared skill while the split folder cannot be written still
/// installs the skill. The answer names that folder instead of dropping the
/// failure.
#[test]
fn a_read_only_split_folder_keeps_the_install_and_names_the_folder() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    ops_materialize::convert_root(
        &rt,
        &ctx(),
        &ops_materialize::ConvertRootRequest {
            root: root.clone(),
            harness: AgentId::parse("claude-code").unwrap(),
        },
    )
    .unwrap();
    let _restore = RestoreWrite(root.clone());
    let mut perms = std::fs::metadata(&root).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&root, perms).unwrap();

    let ctx = ctx();
    let result = ops::install(
        &rt,
        &ctx,
        &InstallRequest {
            skill: SkillName("delta".into()),
            method: InstallMethod::Copy,
            scope: RootScope::Global,
            harnesses: vec![AgentId::from("universal")],
            files: vec![InstallFile {
                relative_path: PathBuf::from("SKILL.md"),
                contents: b"---\nname: delta\ndescription: d\n---\n".to_vec(),
                mode: None,
            }],
            source: None,
            trust_identity: None,
            trust_confirmed: false,
            allow_reported_source: false,
            save_as_preference: false,
            link_mode: InstallLinkMode::Link,
            destination: SkillDestination::Universal,
        },
    );
    let envelope =
        ops::ResultEnvelope::from_result(ops::Operation::Install, &rt.scope, &ctx, result);
    assert_eq!(envelope.status, ops::OpStatus::Ok);
    assert!(home.join(".agents/skills/delta/SKILL.md").is_file());
    assert!(std::fs::symlink_metadata(root.join("delta")).is_err());
    assert!(
        envelope
            .warnings
            .iter()
            .any(|warning| warning.contains(".claude/skills")),
        "{:?}",
        envelope.warnings
    );
}

/// Removing a shared skill leaves no link to it in a split folder, and
/// undoing the removal brings the skill and its link back. A skill deleted
/// outside Skill Studio has its dead link removed by the next pass; a
/// broken link that leads somewhere else is not the pass's to remove.
#[test]
fn removing_a_shared_skill_leaves_no_dead_link_and_the_removal_can_be_undone() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
    install_universal_copy(&rt, "delta");

    let removed = ops::remove(
        &rt,
        &ctx(),
        &RemoveRequest {
            deployment_id: universal_copy(&rt, "delta"),
        },
    )
    .unwrap();
    assert!(std::fs::symlink_metadata(root.join("delta")).is_err());
    undo(&rt, &removed.event_id).unwrap();
    assert!(home.join(".agents/skills/delta/SKILL.md").is_file());
    assert!(std::fs::canonicalize(root.join("delta")).is_ok());

    let elsewhere = home.join("code/missing");
    std::os::unix::fs::symlink(&elsewhere, root.join("not-shared")).unwrap();
    std::fs::remove_dir_all(home.join(".agents/skills/beta")).unwrap();
    ops_materialize::reconcile(&rt, &ctx()).unwrap();

    assert!(std::fs::symlink_metadata(root.join("beta")).is_err());
    assert_eq!(link_text(&root.join("not-shared")), Some(elsewhere));
    assert_eq!(event_of(&rt, "reconcile_remove_stale_link").skill.0, "beta");
    assert!(std::fs::canonicalize(root.join("delta")).is_ok());
}

/// An outside installer can replace a stale per-skill link after reconcile
/// has recorded the removal and before it unlinks. The pass leaves that
/// new entry in place and keeps no Activity row.
#[test]
fn a_replaced_stale_link_is_left_in_place() {
    let home = linked_home();
    let link = home.join(".claude/skills/beta");
    let replacement = PathBuf::from("../../kept");
    let rt = runtime(&home);
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
    std::fs::remove_dir_all(home.join(".agents/skills/beta")).unwrap();

    struct ClearHook;
    impl Drop for ClearHook {
        fn drop(&mut self) {
            ops_materialize::set_reconcile_before_unlink(None);
        }
    }
    let _clear = ClearHook;
    let watched = link.clone();
    let new_target = replacement.clone();
    ops_materialize::set_reconcile_before_unlink(Some(Box::new(move |path| {
        if path == watched {
            std::fs::remove_file(path).unwrap();
            std::os::unix::fs::symlink(&new_target, path).unwrap();
        }
    })));
    ops_materialize::reconcile(&rt, &ctx()).unwrap();

    assert_eq!(link_text(&link), Some(replacement));
    assert!(
        events(&rt)
            .iter()
            .all(|event| event.kind != "reconcile_remove_stale_link"),
        "replacing the link before the remove records nothing"
    );
}

/// Parking an agent's own copy in a split folder must leave that name empty
/// through reconcile, so Unpark can put the copy back. Without the park
/// reservation, reconcile would fill the vacated path with a link to the
/// shared skill and Unpark would refuse.
#[test]
fn parking_an_agent_copy_keeps_the_split_slot_empty_through_reconcile() {
    let home = linked_home();
    let rt = runtime(&home);
    let root = home.join(".claude/skills");
    convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();

    let agent_beta = root.join("beta");
    std::fs::remove_file(&agent_beta).unwrap();
    std::fs::create_dir_all(&agent_beta).unwrap();
    std::fs::write(
        agent_beta.join("SKILL.md"),
        "---\nname: beta\ndescription: agent own\n---\nown\n",
    )
    .unwrap();

    let agent_copy = ops::scan(&rt, &ctx(), &ScanRequest::default())
        .unwrap()
        .skills
        .into_iter()
        .find(|found| found.name.0 == "beta")
        .and_then(|found| {
            found
                .deployments
                .into_iter()
                .find(|d| d.root.kind == RootKind::Harness(AgentId::parse("claude-code").unwrap()))
        })
        .expect("agent own copy of beta");
    ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: agent_copy.id,
        },
    )
    .unwrap();
    assert!(std::fs::symlink_metadata(&agent_beta).is_err());

    ops_materialize::reconcile(&rt, &ctx()).unwrap();
    assert!(
        std::fs::symlink_metadata(&agent_beta).is_err(),
        "reconcile must leave the parked agent slot empty"
    );
    assert!(
        events(&rt)
            .iter()
            .all(|row| row.kind != "reconcile_add_link" || row.skill.0 != "beta"),
        "reconcile must not add a shared link over a parked agent copy"
    );

    // An outside update that recreates the shared link must be cleared too.
    std::os::unix::fs::symlink("../../.agents/skills/beta", &agent_beta).unwrap();
    ops_materialize::reconcile(&rt, &ctx()).unwrap();
    assert!(
        std::fs::symlink_metadata(&agent_beta).is_err(),
        "reconcile must remove a shared link that fills a parked slot"
    );

    // Turn alpha back on so the park is the only reason undo of the split
    // must refuse.
    undo(&rt, &event_of(&rt, "unlink_harness").id).unwrap();
    let conversion = event_of(&rt, "explode_shared_dir").id;
    let refuse = undo(&rt, &conversion).unwrap_err();
    assert_eq!(refuse.code, ErrorCode::Unsupported);
    assert!(
        refuse.message.contains("parked"),
        "undo of the split must refuse while a copy is parked: {}",
        refuse.message
    );

    let parked = ops::scan(&rt, &ctx(), &ScanRequest::default())
        .unwrap()
        .skills
        .into_iter()
        .find(|found| found.name.0 == "beta")
        .and_then(|found| {
            found
                .deployments
                .into_iter()
                .find(|d| d.root.kind == RootKind::Parked)
        })
        .expect("parked beta");
    ops::unpark(
        &rt,
        &ctx(),
        &UnparkRequest {
            deployment_id: parked.id,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(agent_beta.join("SKILL.md")).unwrap(),
        "---\nname: beta\ndescription: agent own\n---\nown\n"
    );
}

/// When Claude's config lives outside `~/.claude` (`CLAUDE_CONFIG_DIR`), park
/// still writes the catalog spelling `.claude/skills` into the origin
/// marker. Reconcile must resolve that through the custom agent home so it
/// keeps the parked slot empty instead of linking the shared skill back.
#[test]
fn parking_keeps_a_custom_claude_home_slot_empty_through_reconcile() {
    let home = unique_temp_dir("materialize-custom-claude");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(home).unwrap();
    let claude_home = home.join("custom-claude");
    for name in ["alpha", "beta"] {
        let dir = home.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: d\n---\n"),
        )
        .unwrap();
    }
    std::fs::create_dir_all(&claude_home).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", claude_home.join("skills")).unwrap();
    let rt = runtime_with_projects_and_agent_homes(&home, &[], &[(".claude", claude_home.clone())]);
    let root = claude_home.join("skills");
    convert_root_then_turn_off(
        &rt,
        &ctx(),
        &ConvertThenTurnOffRequest {
            deployment_path: root.join("alpha"),
            root: root.clone(),
            shared_root: home.join(".agents/skills"),
            skill: SkillName("alpha".into()),
            harness: AgentId::parse("claude-code").unwrap(),
            deployment_id: "test:alpha".into(),
            scope: "global".into(),
            project_path: None,
        },
    )
    .unwrap();

    let agent_beta = root.join("beta");
    std::fs::remove_file(&agent_beta).unwrap();
    std::fs::create_dir_all(&agent_beta).unwrap();
    std::fs::write(
        agent_beta.join("SKILL.md"),
        "---\nname: beta\ndescription: agent own\n---\nown\n",
    )
    .unwrap();
    let agent_copy = ops::scan(&rt, &ctx(), &ScanRequest::default())
        .unwrap()
        .skills
        .into_iter()
        .find(|found| found.name.0 == "beta")
        .and_then(|found| {
            found
                .deployments
                .into_iter()
                .find(|d| d.root.kind == RootKind::Harness(AgentId::parse("claude-code").unwrap()))
        })
        .expect("agent own copy of beta");
    ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: agent_copy.id,
        },
    )
    .unwrap();
    assert!(std::fs::symlink_metadata(&agent_beta).is_err());

    ops_materialize::reconcile(&rt, &ctx()).unwrap();
    assert!(
        std::fs::symlink_metadata(&agent_beta).is_err(),
        "custom Claude home park must stay empty through reconcile"
    );
}

/// A park from a project under the home must stay reserved when a later
/// write selects a different project: reconcile still visits the converted
/// folder (it sits under home) and must match the park origin marker, not
/// only the currently selected projects.
#[test]
fn a_project_park_stays_empty_when_another_project_is_selected() {
    let home = unique_temp_dir("materialize-project-park");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(home).unwrap();
    let project_a = home.join("code/a");
    let project_b = home.join("code/b");
    for project in [&project_a, &project_b] {
        std::fs::create_dir_all(project.join(".git")).unwrap();
    }
    for name in ["alpha", "beta"] {
        let dir = project_a.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: d\n---\n"),
        )
        .unwrap();
    }
    std::fs::create_dir_all(project_a.join(".claude")).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", project_a.join(".claude/skills")).unwrap();

    let rt = runtime_with_projects(&home, std::slice::from_ref(&project_a));
    let root = project_a.join(".claude/skills");
    convert_root_then_turn_off(
        &rt,
        &ctx(),
        &ConvertThenTurnOffRequest {
            deployment_path: root.join("alpha"),
            root: root.clone(),
            shared_root: project_a.join(".agents/skills"),
            skill: SkillName("alpha".into()),
            harness: AgentId::parse("claude-code").unwrap(),
            deployment_id: "test:alpha".into(),
            scope: "project".into(),
            project_path: Some(project_a.clone()),
        },
    )
    .unwrap();

    let agent_beta = root.join("beta");
    std::fs::remove_file(&agent_beta).unwrap();
    std::fs::create_dir_all(&agent_beta).unwrap();
    std::fs::write(
        agent_beta.join("SKILL.md"),
        "---\nname: beta\ndescription: agent own\n---\nown\n",
    )
    .unwrap();
    let agent_copy = ops::scan(&rt, &ctx(), &ScanRequest::default())
        .unwrap()
        .skills
        .into_iter()
        .find(|found| found.name.0 == "beta")
        .and_then(|found| {
            found.deployments.into_iter().find(|d| {
                d.root.kind == RootKind::Harness(AgentId::parse("claude-code").unwrap())
                    && d.path.starts_with(&project_a)
            })
        })
        .expect("project agent copy of beta");
    ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: agent_copy.id,
        },
    )
    .unwrap();
    assert!(std::fs::symlink_metadata(&agent_beta).is_err());

    // A write that only selects project B still reconciles project A's
    // converted folder (it lives under home) and must not refill the park.
    let other = runtime_with_projects(&home, std::slice::from_ref(&project_b));
    ops_materialize::reconcile(&other, &ctx()).unwrap();
    assert!(
        std::fs::symlink_metadata(&agent_beta).is_err(),
        "another project's write must not link over a parked project copy"
    );
}

/// What stands at one name in the split folder before the pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Absent,
    LinkToShared,
    RenamedLinkToShared,
    RealFolder,
    LinkElsewhere,
}

/// What the shared folder holds at that name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shared {
    Absent,
    Skill,
    FolderWithoutSkillMd,
}

fn folder_listing(root: &Path) -> Vec<(String, Option<PathBuf>)> {
    let mut listing: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                link_text(&entry.path()),
            )
        })
        .collect();
    listing.sort();
    listing
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Property: after one pass over a split folder, each shared skill the
    /// agent has on is linked under its own name, a link to a shared skill
    /// that is gone is removed, the turned-off skill stays off, and real
    /// folders, links elsewhere and links under another name stay as the
    /// user left them. A second pass changes nothing and writes no rows.
    #[test]
    fn the_pass_follows_the_shared_folder_touches_nothing_else_and_settles(
        layout in prop::collection::vec(
            (
                prop_oneof![
                    Just(Entry::Absent),
                    Just(Entry::LinkToShared),
                    Just(Entry::RenamedLinkToShared),
                    Just(Entry::RealFolder),
                    Just(Entry::LinkElsewhere),
                ],
                prop_oneof![
                    Just(Shared::Absent),
                    Just(Shared::Skill),
                    Just(Shared::FolderWithoutSkillMd),
                ],
            ),
            1..5,
        )
    ) {
        let home = linked_home();
        let rt = runtime(&home);
        let root = home.join(".claude/skills");
        convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
        let shared = home.join(".agents/skills");
        let name = |index: usize| format!("n{index}");
        for (index, (entry, held)) in layout.iter().enumerate() {
            let name = name(index);
            if *held != Shared::Absent {
                std::fs::create_dir_all(shared.join(&name)).unwrap();
            }
            if *held == Shared::Skill {
                std::fs::write(shared.join(&name).join("SKILL.md"), "---\nname: n\ndescription: d\n---\n").unwrap();
            }
            let to_shared = PathBuf::from("../../.agents/skills").join(&name);
            match entry {
                Entry::Absent => {}
                Entry::LinkToShared => std::os::unix::fs::symlink(&to_shared, root.join(&name)).unwrap(),
                Entry::RenamedLinkToShared => {
                    std::os::unix::fs::symlink(&to_shared, root.join(format!("alias-{name}"))).unwrap();
                }
                Entry::RealFolder => {
                    std::fs::create_dir_all(root.join(&name)).unwrap();
                    std::fs::write(root.join(&name).join("SKILL.md"), "mine").unwrap();
                }
                Entry::LinkElsewhere => {
                    std::os::unix::fs::symlink(home.join("code/missing").join(&name), root.join(&name)).unwrap();
                }
            }
        }

        ops_materialize::reconcile(&rt, &ctx()).unwrap();

        prop_assert!(std::fs::symlink_metadata(root.join("alpha")).is_err());
        for (index, (entry, held)) in layout.iter().enumerate() {
            let name = name(index);
            let at = root.join(&name);
            match entry {
                Entry::RealFolder => {
                    prop_assert_eq!(std::fs::read_to_string(at.join("SKILL.md")).unwrap(), "mine");
                }
                Entry::LinkElsewhere => {
                    prop_assert_eq!(link_text(&at), Some(home.join("code/missing").join(&name)));
                }
                Entry::Absent | Entry::LinkToShared | Entry::RenamedLinkToShared => {
                    let linked = std::fs::canonicalize(&at).ok();
                    let expected = match held {
                        Shared::Skill => Some(shared.join(&name)),
                        Shared::FolderWithoutSkillMd if *entry == Entry::LinkToShared => {
                            Some(shared.join(&name))
                        }
                        _ => None,
                    };
                    prop_assert_eq!(&linked, &expected, "{}", name);
                    if expected.is_none() {
                        prop_assert!(std::fs::symlink_metadata(&at).is_err(), "{} left behind", name);
                    }
                }
            }
            if *entry == Entry::RenamedLinkToShared {
                prop_assert_eq!(
                    link_text(&root.join(format!("alias-{name}"))),
                    Some(PathBuf::from("../../.agents/skills").join(&name))
                );
            }
        }

        let rows = events(&rt).len();
        let listing = folder_listing(&root);
        ops_materialize::reconcile(&rt, &ctx()).unwrap();
        prop_assert_eq!(events(&rt).len(), rows);
        prop_assert_eq!(folder_listing(&root), listing);
    }
}

/// An unreadable first converted folder must not stop reconcile from linking
/// a later healthy folder. Without the continue, the second agent stays dark.
#[test]
fn reconcile_links_a_later_folder_when_an_earlier_one_is_unreadable() {
    let home = linked_home();
    std::fs::create_dir_all(home.join(".pi")).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", home.join(".pi/skills")).unwrap();
    let rt = runtime(&home);

    for (root, harness) in [
        (home.join(".claude/skills"), "claude-code"),
        (home.join(".pi/skills"), "pi"),
    ] {
        ops_materialize::convert_root(
            &rt,
            &ctx(),
            &ops_materialize::ConvertRootRequest {
                root,
                harness: AgentId::parse(harness).unwrap(),
            },
        )
        .unwrap();
    }

    let delta = home.join(".agents/skills/delta");
    std::fs::create_dir_all(&delta).unwrap();
    std::fs::write(
        delta.join("SKILL.md"),
        b"---\nname: delta\ndescription: outside\n---\n",
    )
    .unwrap();
    assert!(std::fs::symlink_metadata(home.join(".claude/skills/delta")).is_err());
    assert!(std::fs::symlink_metadata(home.join(".pi/skills/delta")).is_err());

    let claude = home.join(".claude/skills");
    let _restore = RestoreWrite(claude.clone());
    let mut perms = std::fs::metadata(&claude).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(&claude, perms).unwrap();

    let ctx = ctx();
    ops_materialize::reconcile(&rt, &ctx).unwrap();
    assert!(
        std::fs::symlink_metadata(home.join(".pi/skills/delta")).is_ok(),
        "pi must still get its delta link when Claude's folder is unreadable"
    );
    assert!(
        ctx.take_warnings()
            .iter()
            .any(|warning| warning.contains(".claude/skills")),
        "the unreadable folder must be named in a warning"
    );
}

/// History from before the converted-folder table still lets writes that
/// reconcile before planning run: zero converted folders, not a hard error.
#[test]
fn reconcile_before_a_write_accepts_history_without_converted_roots() {
    let home = unique_temp_dir("materialize_old_history");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(&home).unwrap();
    let skill = home.join(".agents/skills/delta");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        b"---\nname: delta\ndescription: d\n---\n",
    )
    .unwrap();

    let db = history_db(&home);
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    // Create a current schema, then drop the converted-folder tables the way
    // an older Skill Studio install left history.
    {
        let rt = runtime(&home);
        let _ = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadWrite)
            .unwrap();
    }
    let status = std::process::Command::new("sqlite3")
        .arg(&db)
        .arg("DROP TABLE materialized_disabled; DROP TABLE materialized_roots;")
        .status()
        .expect("sqlite3");
    assert!(status.success(), "sqlite3 drop failed: {status}");

    let rt = runtime(&home);
    let ctx = ctx();
    ops_materialize::reconcile(&rt, &ctx)
        .expect("missing converted-folder table is empty, not err");
    let mode = skill_studio_core::agent::agent_writes::set_mode(
        &rt,
        &ctx,
        &skill_studio_core::agent::agent_writes::SetModeRequest {
            skills: vec!["delta".into()],
            mode: skill_studio_core::agent::agent_writes::SkillMode::Manual,
            agent: None,
            detail: Default::default(),
            dry_run: false,
        },
    );
    assert!(
        mode.is_ok(),
        "set_mode after reconcile must not fail on old history: {mode:?}"
    );
}
