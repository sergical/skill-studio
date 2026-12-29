#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk tests for Make independent copy: an agent's link to a shared
//! skill becomes a real copy, Undo puts the link back through the shared
//! `restore_event` the CLI, MCP and desktop call, and the next write
//! finishes either one when the app is killed halfway.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::dto::{
    DriftState, EventDto, ListEventsRequest, RestoreCapability, RestoreRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{AgentId, EventId, RootScope, SkillName};
use skill_studio_core::ops;
use skill_studio_core::ops_independent_copy::{
    make_independent_copy, make_independent_copy_with_phases, undo_independent_copy_with_phases,
    IndependentCopyRequest,
};
use skill_studio_core::ops_materialize::INJECTED_CRASH;
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};
use skill_studio_core::{CoreError, ErrorCode};
use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const SKILL_MD: &str = "---\nname: alpha\ndescription: d\n---\n";
/// Where #908's frontmatter repair keeps an editor's displaced `SKILL.md`:
/// beside the skill folder, in the shared folder.
const KEPT_EDITOR_FILE: &str = ".skill-studio-recovery-alpha-01JKEPT0000000000000000000";

fn runtime(home: &Path) -> Runtime {
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history/events.sqlite3"),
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
    Runtime::new(&RuntimeScope::fixture(home), ports).unwrap()
}

/// A home with two shared skills. `alpha` has a script, a link inside it,
/// and an editor file #908 kept beside it. Claude Code reads them through
/// one link per skill, or with `whole_folder` through one link to the
/// whole shared folder, as `npx skills` leaves either.
fn home(whole_folder: bool) -> PathBuf {
    let home = unique_temp_dir("independent-copy");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(home).unwrap();
    let shared = home.join(".agents/skills");
    for name in ["alpha", "beta"] {
        std::fs::create_dir_all(shared.join(name)).unwrap();
        std::fs::write(shared.join(name).join("SKILL.md"), SKILL_MD).unwrap();
    }
    let script = shared.join("alpha/scripts/run.sh");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("SKILL.md", shared.join("alpha/README.md")).unwrap();
    std::fs::write(shared.join(KEPT_EDITOR_FILE), "an editor's save").unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    if whole_folder {
        std::os::unix::fs::symlink("../.agents/skills", home.join(".claude/skills")).unwrap();
    } else {
        std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
        for name in ["alpha", "beta"] {
            std::os::unix::fs::symlink(
                format!("../../.agents/skills/{name}"),
                home.join(".claude/skills").join(name),
            )
            .unwrap();
        }
    }
    home
}

fn request(home: &Path, whole_folder: bool) -> IndependentCopyRequest {
    IndependentCopyRequest {
        link: home.join(".claude/skills/alpha"),
        expected_source: home.join(".agents/skills/alpha"),
        skill: SkillName("alpha".into()),
        harness: AgentId::parse("claude-code").unwrap(),
        scope: RootScope::Global,
        slot: "claude-code".into(),
        convert_whole_root: whole_folder,
    }
}

fn event_of(rt: &Runtime, kind: &str) -> EventDto {
    ops::list_events(
        rt,
        &ctx(),
        &ListEventsRequest {
            skill: None,
            limit: 0,
            after: None,
            check_drift: true,
        },
    )
    .unwrap()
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

/// Any write takes the lease and recovers first; this one then fails.
fn next_write(rt: &Runtime) {
    let _ = undo(rt, &EventId("01JNOSUCHEVENT000000000000".into()));
}

fn crash_at(at: &'static str) -> impl Fn(&str) -> Result<(), CoreError> {
    move |phase| {
        if phase == at {
            Err(CoreError::new(ErrorCode::Internal, INJECTED_CRASH))
        } else {
            Ok(())
        }
    }
}

/// The ownership entry recorded for the copy at `path`, if any.
fn ownership(home: &Path, path: &Path) -> Option<serde_json::Value> {
    let bytes = std::fs::read(home.join(".agents/skill-studio.json")).ok()?;
    let registry: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    registry["copies"]
        .as_object()?
        .values()
        .find(|entry| entry["path"] == serde_json::json!(path))
        .cloned()
}

fn link_text(path: &Path) -> Option<PathBuf> {
    std::fs::read_link(path).ok()
}

fn is_real_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|facts| facts.is_dir())
}

/// Only the skills are left in the agent folder: no staging folder, saved
/// link or staged Undo link.
fn agent_folder_names(home: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(home.join(".claude/skills"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The copy holds the same files, script mode and inner link as the shared
/// skill, never the editor file kept beside it, and is recorded as owned.
/// Undo refuses while the copy holds an edit or while the shared skill is
/// gone, then puts the exact link back and drops the ownership entry.
#[test]
fn a_copy_replaces_the_link_and_undo_puts_the_link_back() {
    let home = home(false);
    let rt = runtime(&home);
    let link = home.join(".claude/skills/alpha");

    let id = make_independent_copy(&rt, &ctx(), &request(&home, false)).unwrap();

    assert!(is_real_folder(&link));
    assert_eq!(
        std::fs::read_to_string(link.join("SKILL.md")).unwrap(),
        SKILL_MD
    );
    let mode = std::fs::metadata(link.join("scripts/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(
        link_text(&link.join("README.md")),
        Some(PathBuf::from("SKILL.md"))
    );
    let mut copied: Vec<_> = std::fs::read_dir(&link)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    copied.sort();
    assert_eq!(
        copied,
        ["README.md", "SKILL.md", "scripts"],
        "the kept editor file stays out of the copy"
    );
    assert_eq!(agent_folder_names(&home), ["alpha", "beta"]);
    assert_eq!(ownership(&home, &link).unwrap()["name"], "alpha");
    assert_eq!(event_of(&rt, "make_independent_copy").status, "done");

    std::fs::write(link.join("SKILL.md"), format!("{SKILL_MD}my edit\n")).unwrap();
    let edited = event_of(&rt, "make_independent_copy");
    assert_eq!(edited.drift, DriftState::Drifted);
    let refused = undo(&rt, &id).unwrap_err();
    assert_eq!(refused.code, ErrorCode::DriftConflict);
    assert!(
        link.join("SKILL.md").exists(),
        "a refused Undo keeps the edit"
    );
    std::fs::write(link.join("SKILL.md"), SKILL_MD).unwrap();

    let shared = home.join(".agents/skills/alpha");
    let moved = home.join(".agents/alpha-moved");
    std::fs::rename(&shared, &moved).unwrap();
    let refused = undo(&rt, &id).unwrap_err();
    assert_eq!(refused.code, ErrorCode::DriftConflict);
    assert!(
        is_real_folder(&link),
        "the copy stays while it is the only one"
    );
    std::fs::rename(&moved, &shared).unwrap();

    undo(&rt, &id).unwrap();
    assert_eq!(
        link_text(&link),
        Some(PathBuf::from("../../.agents/skills/alpha"))
    );
    assert_eq!(ownership(&home, &link), None);
    assert_eq!(agent_folder_names(&home), ["alpha", "beta"]);
    assert!(matches!(
        event_of(&rt, "make_independent_copy").restore,
        RestoreCapability::Reverted { .. }
    ));
}

/// A whole-folder link is converted to one link per skill first. Undo of
/// the copy, then of the conversion, leaves the whole-folder link.
#[test]
fn a_copy_in_a_whole_folder_link_converts_it_and_both_steps_undo() {
    let home = home(true);
    let rt = runtime(&home);
    let root = home.join(".claude/skills");

    let id = make_independent_copy(&rt, &ctx(), &request(&home, true)).unwrap();

    assert!(is_real_folder(&root));
    assert!(is_real_folder(&root.join("alpha")));
    assert_eq!(
        link_text(&root.join("beta")),
        Some(PathBuf::from("../../.agents/skills/beta"))
    );

    undo(&rt, &id).unwrap();
    assert_eq!(
        link_text(&root.join("alpha")),
        Some(PathBuf::from("../../.agents/skills/alpha"))
    );
    undo(&rt, &event_of(&rt, "explode_shared_dir").id).unwrap();
    assert_eq!(link_text(&root), Some(PathBuf::from("../.agents/skills")));
}

/// The app killed at each step of making a copy: the next write puts the
/// link back when the copy had not replaced it yet, and otherwise keeps the
/// copy and records its ownership. Either way nothing temporary is left and
/// the result undoes.
#[test]
fn a_copy_cut_short_is_finished_or_rolled_back_by_the_next_write() {
    for (whole_folder, phase, kept) in [
        (false, "staged", false),
        (false, "replaced", true),
        (false, "registry", true),
        (false, "link_dropped", true),
        (true, "staged", false),
    ] {
        let home = home(whole_folder);
        let rt = runtime(&home);
        let root = home.join(".claude/skills");
        let link = root.join("alpha");

        let crashed = make_independent_copy_with_phases(
            &rt,
            &ctx(),
            &request(&home, whole_folder),
            &crash_at(phase),
        );
        assert!(crashed.is_err());
        next_write(&rt);

        let case = format!("crash at {phase}, whole folder {whole_folder}");
        let copy = event_of(&rt, "make_independent_copy");
        if kept {
            assert_eq!(copy.status, "done", "{case}");
            assert!(is_real_folder(&link), "{case}");
            assert!(ownership(&home, &link).is_some(), "{case}");
            assert_eq!(agent_folder_names(&home), ["alpha", "beta"], "{case}");
            undo(&rt, &copy.id).unwrap();
            assert_eq!(
                link_text(&link),
                Some(PathBuf::from("../../.agents/skills/alpha")),
                "{case}"
            );
        } else if whole_folder {
            assert_eq!(copy.status, "failed", "{case}");
            assert_eq!(
                link_text(&root),
                Some(PathBuf::from("../.agents/skills")),
                "{case}"
            );
            assert!(
                !home.join(".claude").read_dir().unwrap().any(|entry| {
                    entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".skill-studio")
                }),
                "{case}"
            );
        } else {
            assert_eq!(copy.status, "failed", "{case}");
            assert_eq!(
                link_text(&link),
                Some(PathBuf::from("../../.agents/skills/alpha")),
                "{case}"
            );
            assert_eq!(agent_folder_names(&home), ["alpha", "beta"], "{case}");
        }
        if !kept {
            assert_eq!(ownership(&home, &link), None, "{case}");
        }
    }
}

/// The app killed during Undo: the next write finishes it, so the link is
/// back, the ownership entry is gone and the copy shows as undone.
#[test]
fn an_undo_cut_short_is_finished_by_the_next_write() {
    for phase in ["ownership_removed", "copy_moved", "link_back"] {
        let home = home(false);
        let rt = runtime(&home);
        let link = home.join(".claude/skills/alpha");
        let id = make_independent_copy(&rt, &ctx(), &request(&home, false)).unwrap();

        let crashed = undo_independent_copy_with_phases(&rt, &ctx(), &id, &crash_at(phase));
        assert!(crashed.is_err());
        next_write(&rt);

        assert_eq!(
            link_text(&link),
            Some(PathBuf::from("../../.agents/skills/alpha")),
            "crash at {phase}"
        );
        assert_eq!(ownership(&home, &link), None, "crash at {phase}");
        assert_eq!(
            agent_folder_names(&home),
            ["alpha", "beta"],
            "crash at {phase}"
        );
        assert!(
            matches!(
                event_of(&rt, "make_independent_copy").restore,
                RestoreCapability::Reverted { .. }
            ),
            "crash at {phase}"
        );
    }
}

/// The app killed during Undo, then the shared skill removed before the
/// next write: finishing the Undo would delete the only copy and leave a
/// broken link, so the next write puts the copy back and the change stays
/// undoable.
#[test]
fn an_undo_cut_short_keeps_the_copy_when_the_shared_skill_is_gone() {
    for phase in ["ownership_removed", "copy_moved", "link_back"] {
        let home = home(false);
        let rt = runtime(&home);
        let link = home.join(".claude/skills/alpha");
        let id = make_independent_copy(&rt, &ctx(), &request(&home, false)).unwrap();

        let crashed = undo_independent_copy_with_phases(&rt, &ctx(), &id, &crash_at(phase));
        assert!(crashed.is_err());
        std::fs::remove_dir_all(home.join(".agents/skills/alpha")).unwrap();
        next_write(&rt);

        let case = format!("crash at {phase}");
        assert!(is_real_folder(&link), "{case}");
        assert_eq!(
            std::fs::read_to_string(link.join("SKILL.md")).unwrap(),
            SKILL_MD,
            "{case}"
        );
        assert!(ownership(&home, &link).is_some(), "{case}");
        assert_eq!(agent_folder_names(&home), ["alpha", "beta"], "{case}");
        assert!(
            !matches!(
                event_of(&rt, "make_independent_copy").restore,
                RestoreCapability::Reverted { .. }
            ),
            "{case}"
        );
    }
}

/// The app killed after it built the copy and before it swapped it in, then
/// an edit saved in the hidden copy: the next write keeps that folder and
/// the link, and leaves the copy row interrupted instead of deleting the
/// edit.
#[test]
fn a_copy_cut_short_keeps_an_edit_saved_in_its_staged_copy() {
    let home = home(false);
    let rt = runtime(&home);
    let link = home.join(".claude/skills/alpha");
    let crashed =
        make_independent_copy_with_phases(&rt, &ctx(), &request(&home, false), &crash_at("staged"));
    assert!(crashed.is_err());
    let copy = event_of(&rt, "make_independent_copy");
    let staging = home
        .join(".claude/skills")
        .join(format!(".skill-studio-independent-{}", copy.id.0));
    std::fs::write(staging.join("SKILL.md"), "an edit\n").unwrap();

    next_write(&rt);

    assert_eq!(
        std::fs::read_to_string(staging.join("SKILL.md")).unwrap(),
        "an edit\n"
    );
    assert_eq!(
        link_text(&link),
        Some(PathBuf::from("../../.agents/skills/alpha"))
    );
    assert_eq!(event_of(&rt, "make_independent_copy").status, "interrupted");
}
