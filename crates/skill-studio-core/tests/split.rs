// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for `ops::split` and its undo through
//! `ops::restore_event`. Real adapters, because the op renames folders and
//! removes links that the in-memory `FixtureFs` cannot stand in for.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::dto::{
    ListEventsRequest, RestoreOutcome, RestoreRequest, ScanRequest, SplitRequest,
};
use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{AgentId, DeploymentId, EventId, RootKind};
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const SKILL_MD: &[u8] = b"---\nname: gamma\ndescription: a skill to split\n---\nBody.\n";

fn universal(home: &Path) -> PathBuf {
    home.join(".agents/skills/gamma")
}
fn claude_copy(home: &Path) -> PathBuf {
    home.join(".claude/skills/gamma")
}
fn codex_copy(home: &Path) -> PathBuf {
    home.join(".codex/skills/gamma")
}
fn pi_link(home: &Path) -> PathBuf {
    home.join(".pi/agent/skills/gamma")
}

/// A home with one Universal skill `gamma` (SKILL.md plus a nested file),
/// linked per skill from Claude Code and pi.
fn splittable_home(home: &Path) {
    let dir = universal(home);
    std::fs::create_dir_all(dir.join("refs")).unwrap();
    std::fs::write(dir.join("SKILL.md"), SKILL_MD).unwrap();
    std::fs::write(dir.join("refs/notes.md"), b"notes\n").unwrap();
    for link in [claude_copy(home), pi_link(home)] {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&dir, &link).unwrap();
    }
}

fn runtime_with_scope(home: &Path, scope: &RuntimeScope) -> Runtime {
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
    Runtime::new(scope, ports).unwrap()
}

fn runtime_for(home: &Path) -> Runtime {
    runtime_with_scope(home, &RuntimeScope::fixture(home))
}

fn universal_deployment_id(rt: &Runtime) -> DeploymentId {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    inventory
        .skills
        .iter()
        .find(|s| s.name.0 == "gamma")
        .unwrap()
        .deployments
        .iter()
        .find(|d| d.root.kind == RootKind::Universal)
        .unwrap()
        .id
        .clone()
}

fn harnesses(ids: &[&str]) -> Vec<AgentId> {
    ids.iter().map(|id| AgentId::parse(id).unwrap()).collect()
}

fn split_event_count(rt: &Runtime) -> usize {
    ops::list_events(rt, &ctx(), &ListEventsRequest::default())
        .unwrap()
        .iter()
        .filter(|e| e.kind == "split")
        .count()
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

/// Flow: Claude Code's whole skills folder is a link to `.agents/skills`,
/// and the user keeps Claude Code. Expect a refusal that names the
/// "Convert to per-skill links…" action and the `dotagents sync` warning,
/// with nothing written and no journal row. Catches a split that would
/// write the Claude copy into the very folder it then removes.
#[test]
fn split_refuses_a_whole_folder_claude_link_before_any_write() {
    let home = unique_temp_dir("split_whole_folder");
    let dir = universal(&home);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), SKILL_MD).unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(home.join(".agents/skills"), home.join(".claude/skills")).unwrap();
    let rt = runtime_for(&home);
    let deployment_id = universal_deployment_id(&rt);

    let err = ops::split(
        &rt,
        &ctx(),
        &SplitRequest {
            deployment_id,
            harnesses: harnesses(&["codex", "claude-code"]),
        },
    )
    .unwrap_err();

    assert!(
        err.message.contains("Convert to per-skill links"),
        "{}",
        err.message
    );
    assert!(err.message.contains("dotagents sync"), "{}", err.message);
    assert_eq!(std::fs::read(dir.join("SKILL.md")).unwrap(), SKILL_MD);
    assert!(std::fs::symlink_metadata(codex_copy(&home)).is_err());
    assert_eq!(split_event_count(&rt), 0);

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: Codex already has its own unrelated `gamma` folder. Expect a
/// refusal that names that path, with the Universal folder, the links, and
/// the Codex folder untouched and no journal row. Catches a split that
/// overwrites a user's own copy.
#[test]
fn split_refuses_a_name_clash_before_any_write() {
    let home = unique_temp_dir("split_clash");
    splittable_home(&home);
    std::fs::create_dir_all(codex_copy(&home)).unwrap();
    std::fs::write(codex_copy(&home).join("SKILL.md"), b"mine\n").unwrap();
    let rt = runtime_for(&home);
    let deployment_id = universal_deployment_id(&rt);

    let err = ops::split(
        &rt,
        &ctx(),
        &SplitRequest {
            deployment_id,
            harnesses: harnesses(&["claude-code", "codex"]),
        },
    )
    .unwrap_err();

    assert!(
        err.message
            .contains(&codex_copy(&home).display().to_string()),
        "{}",
        err.message
    );
    assert_eq!(
        std::fs::read(codex_copy(&home).join("SKILL.md")).unwrap(),
        b"mine\n"
    );
    assert!(std::fs::symlink_metadata(claude_copy(&home))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(std::fs::symlink_metadata(pi_link(&home)).is_ok());
    assert!(universal(&home).join("SKILL.md").exists());
    assert_eq!(split_event_count(&rt), 0);

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: the Universal folder holds a link (`refs/latest.md`), and the user
/// splits. Expect a refusal that names the link, with no journal row and no
/// backup folder left. Catches a refusal that comes after the backup, which
/// leaves an orphan backup no event points to.
#[test]
fn split_refuses_a_skill_with_a_nested_link_before_its_backup() {
    let home = unique_temp_dir("split_nested_link");
    splittable_home(&home);
    let nested = universal(&home).join("refs/latest.md");
    std::os::unix::fs::symlink("notes.md", &nested).unwrap();
    let rt = runtime_for(&home);
    let deployment_id = universal_deployment_id(&rt);

    let err = ops::split(
        &rt,
        &ctx(),
        &SplitRequest {
            deployment_id,
            harnesses: harnesses(&["codex"]),
        },
    )
    .unwrap_err();

    let backups = home.join(".history/backups");
    let left = std::fs::read_dir(&backups).map_or(0, Iterator::count);
    assert_eq!(
        left,
        0,
        "a refused split left a backup in {}",
        backups.display()
    );
    assert_eq!(split_event_count(&rt), 0);
    assert!(
        err.message.contains(&nested.display().to_string()),
        "{}",
        err.message
    );
    assert!(std::fs::symlink_metadata(claude_copy(&home))
        .unwrap()
        .file_type()
        .is_symlink());

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: a regular file sits where the quarantine folder must go, so the
/// split fails after it removed the links and wrote the copies. Expect the
/// error, no copies, both links back, and the Universal folder in place.
/// Catches a split that returns its error but leaves the skill half-split:
/// real copies plus missing links that no undo can reach.
#[test]
fn split_that_fails_part_way_rolls_back_its_copies_and_links() {
    let home = unique_temp_dir("split_rollback");
    splittable_home(&home);
    std::fs::write(home.join(".agents/skills/.skill-studio-quarantine"), b"").unwrap();
    let rt = runtime_for(&home);
    let deployment_id = universal_deployment_id(&rt);

    let result = ops::split(
        &rt,
        &ctx(),
        &SplitRequest {
            deployment_id,
            harnesses: harnesses(&["claude-code", "codex"]),
        },
    );

    assert!(result.is_err(), "the split must fail: {result:?}");
    assert!(std::fs::symlink_metadata(codex_copy(&home)).is_err());
    for link in [claude_copy(&home), pi_link(&home)] {
        assert!(
            std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()),
            "{} must be a link again",
            link.display()
        );
    }
    assert_eq!(
        std::fs::read(universal(&home).join("SKILL.md")).unwrap(),
        SKILL_MD
    );

    std::fs::remove_dir_all(&home).ok();
}

fn codex_config_with_universal_off(home: &Path) -> String {
    let text = format!(
        "model = \"o3\"\n\n[[skills.config]]\npath = \"{}\"\nenabled = false\n",
        universal(home).join("SKILL.md").display()
    );
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::write(home.join(".codex/config.toml"), &text).unwrap();
    text
}

/// Flow: the skill is off in Codex and Codex reads it through its own
/// per-skill link into the Universal folder; split keeps Codex. Expect the
/// link to become a real copy and `config.toml` to stay byte-identical.
/// Catches a split that writes a row for the new copy.
#[test]
fn split_replaces_a_codex_link_with_a_copy_and_leaves_config_toml_byte_identical_or_names_the_edit()
{
    let home = unique_temp_dir("split_codex_link_off");
    splittable_home(&home);
    std::fs::create_dir_all(home.join(".codex/skills")).unwrap();
    std::os::unix::fs::symlink(universal(&home), codex_copy(&home)).unwrap();
    let before = codex_config_with_universal_off(&home);
    let rt = runtime_for(&home);
    let deployment_id = universal_deployment_id(&rt);

    ops::split(
        &rt,
        &ctx(),
        &SplitRequest {
            deployment_id,
            harnesses: harnesses(&["claude-code", "codex"]),
        },
    )
    .unwrap();

    assert!(is_real_dir(&codex_copy(&home)));
    assert_eq!(
        std::fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
        before,
        "the split rewrote config.toml"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: the user turned the skill off in Codex with a row written at the
/// Codex link path, then splits keeping Codex and undoes the split. Expect
/// Codex's config unchanged through both. Catches a carried-row check that
/// misses the user's row once the link becomes a real folder and adds its
/// own row, so undo then deletes the user's row and turns the skill on.
#[test]
fn undo_split_keeps_a_codex_row_the_user_wrote_at_the_codex_link_path() {
    let home = unique_temp_dir("split_undo_link_row");
    splittable_home(&home);
    std::fs::create_dir_all(home.join(".codex/skills")).unwrap();
    std::os::unix::fs::symlink(universal(&home), codex_copy(&home)).unwrap();
    let before = format!(
        "model = \"o3\"\n\n[[skills.config]]\npath = \"{}\"\nenabled = false\n",
        codex_copy(&home).join("SKILL.md").display()
    );
    std::fs::write(home.join(".codex/config.toml"), &before).unwrap();
    let rt = runtime_for(&home);
    let deployment_id = universal_deployment_id(&rt);
    let outcome = ops::split(
        &rt,
        &ctx(),
        &SplitRequest {
            deployment_id,
            harnesses: harnesses(&["claude-code", "codex"]),
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
        before,
        "the user's row already keeps the Codex copy off"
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
        std::fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
        before
    );

    std::fs::remove_dir_all(&home).ok();
}

/// Splits a Universal `gamma` that is off in Codex to Claude Code and Codex,
/// then undoes the split. Returns the undo's event id.
fn split_then_undo_with_codex_off(home: &Path, rt: &Runtime) -> EventId {
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::write(
        home.join(".codex/config.toml"),
        format!(
            "[[skills.config]]\npath = \"{}\"\nenabled = false\n",
            universal(home).join("SKILL.md").display()
        ),
    )
    .unwrap();
    let split = ops::split(
        rt,
        &ctx(),
        &SplitRequest {
            deployment_id: universal_deployment_id(rt),
            harnesses: harnesses(&["claude-code", "codex"]),
        },
    )
    .unwrap();
    undo(rt, &split.event_id, false).unwrap().restore_event_id
}

fn undo(rt: &Runtime, event_id: &EventId, force: bool) -> Result<RestoreOutcome, CoreError> {
    ops::restore_event(
        rt,
        &ctx(),
        &RestoreRequest {
            event_id: event_id.clone(),
            force,
        },
    )
}

/// Flow: undo a split, edit the restored Universal `SKILL.md`, then undo the
/// undo. Expect a refusal with the edit and the Universal folder untouched
/// and no copy written; with force the undo goes through. Fails when the
/// second undo overwrites the edit without being asked.
#[test]
fn undoing_a_split_undo_refuses_after_the_universal_folder_was_edited() {
    let home = unique_temp_dir("split_undo_undo_edit");
    splittable_home(&home);
    let rt = runtime_for(&home);
    let undo_id = split_then_undo_with_codex_off(&home, &rt);
    std::fs::write(universal(&home).join("SKILL.md"), b"edited\n").unwrap();

    let err = undo(&rt, &undo_id, false).unwrap_err();

    assert_eq!(err.code, ErrorCode::DriftConflict);
    assert_eq!(
        std::fs::read(universal(&home).join("SKILL.md")).unwrap(),
        b"edited\n"
    );
    assert!(std::fs::symlink_metadata(claude_copy(&home))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(std::fs::symlink_metadata(codex_copy(&home)).is_err());

    undo(&rt, &undo_id, true).unwrap();
    assert!(is_real_dir(&codex_copy(&home)));
    assert!(std::fs::symlink_metadata(universal(&home)).is_err());

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: undo a split, replace the restored pi link with a real folder, then
/// undo the undo. Expect a refusal that leaves the folder and the copies
/// alone. Fails when the second undo deletes or ignores a folder the user
/// put where a link used to be.
#[test]
fn undoing_a_split_undo_refuses_when_a_restored_link_became_a_folder() {
    let home = unique_temp_dir("split_undo_undo_link");
    splittable_home(&home);
    let rt = runtime_for(&home);
    let undo_id = split_then_undo_with_codex_off(&home, &rt);
    std::fs::remove_file(pi_link(&home)).unwrap();
    std::fs::create_dir_all(pi_link(&home)).unwrap();
    std::fs::write(pi_link(&home).join("SKILL.md"), b"mine\n").unwrap();

    let err = undo(&rt, &undo_id, false).unwrap_err();

    assert_eq!(err.code, ErrorCode::DriftConflict);
    assert!(is_real_dir(&pi_link(&home)));
    assert!(std::fs::symlink_metadata(universal(&home)).is_ok());
    assert!(std::fs::symlink_metadata(codex_copy(&home)).is_err());

    undo(&rt, &undo_id, true).unwrap();
    assert!(is_real_dir(&codex_copy(&home)));

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: undo a split, the user recreates the removed Codex copy folder,
/// then the undo is undone. Expect a refusal naming that folder, which keeps
/// its file; with force the copy goes back. Fails when the second undo
/// writes over a folder that sits where the copy goes back.
#[test]
fn undoing_a_split_undo_refuses_when_a_folder_sits_where_a_copy_goes_back() {
    let home = unique_temp_dir("split_undo_undo_occupied");
    splittable_home(&home);
    let rt = runtime_for(&home);
    let undo_id = split_then_undo_with_codex_off(&home, &rt);
    std::fs::create_dir_all(codex_copy(&home)).unwrap();
    std::fs::write(codex_copy(&home).join("notes.txt"), b"mine\n").unwrap();

    let err = undo(&rt, &undo_id, false).unwrap_err();

    assert_eq!(err.code, ErrorCode::DriftConflict);
    assert_eq!(err.path.as_deref(), Some(codex_copy(&home).as_path()));
    assert_eq!(
        std::fs::read(codex_copy(&home).join("notes.txt")).unwrap(),
        b"mine\n"
    );
    assert!(std::fs::symlink_metadata(universal(&home)).is_ok());

    undo(&rt, &undo_id, true).unwrap();
    assert_eq!(
        std::fs::read(codex_copy(&home).join("SKILL.md")).unwrap(),
        SKILL_MD
    );

    std::fs::remove_dir_all(&home).ok();
}
