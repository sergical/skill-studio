// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for Phase 2's mutation path: frontmatter
//! repair, event listing with drift, restore, and crash recovery.
//!
//! These use `skill-studio-host`'s real adapters (`RealFs`, `FileLease`,
//! `SqliteHistoryOpener`) rather than the in-memory `FixtureFs`, because
//! `SqliteHistoryStore::backup_paths`/`read_manifest`/`read_backup_bytes`
//! operate on raw disk outside the `ScopeFs` confinement (see
//! `skill-studio-host/src/history.rs`), so a fake filesystem can't stand in
//! for them here.

use std::path::Path;
use std::sync::Arc;

use skill_studio_core::dto::{
    DriftState, ListEventsRequest, RepairApplyMode, RepairApplyRequest, RepairPreviewRequest,
    RestoreRequest, ScanRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";
/// Root `repairable_home` places its skill under: a per-harness root with no
/// lock entry, so the deployment is `Manual`-owned. Core only writes
/// `ApplyFix` (see `desktop_repair_apply_modes` in `ops.rs`), which the
/// desktop's gate offers to `Manual`/`Copy`/`Fork` owners but not to a
/// `SkillsSh`/`Dotagents`-owned canonical universal deployment (those get
/// `ForkAndFix`/`FixInstalledCopy` instead) - so this fixture must be
/// `Manual`-owned for `preview_frontmatter_repair`/`apply_frontmatter_repair`
/// to accept it.
const MANUAL_SKILL_ROOT_RELATIVE: &str = ".claude/skills";

/// Materializes a home with one `Manual`-owned skill (a per-harness root, no
/// lock entry) whose `SKILL.md` has the unquoted `description: a: b` shape
/// `propose_colon_scalar_repair` knows how to fix - see
/// `MANUAL_SKILL_ROOT_RELATIVE`'s doc comment for why it must be `Manual`.
fn repairable_home(home: &Path) {
    let dir = home.join(MANUAL_SKILL_ROOT_RELATIVE).join("zeta-bad");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        b"---\nname: zeta-bad\ndescription: Use this: when needed\n---\nBody.\n",
    )
    .unwrap();
}

fn runtime_for(home: &Path) -> Runtime {
    let history_root = home.join(".history");
    let db_path = history_root.join("events.sqlite3");
    let scope = RuntimeScope::fixture(home);
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(db_path)),
        sink: Arc::new(RecordingSink::default()),
        spawner: None,
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),

        telemetry: std::sync::Arc::new(skill_studio_core::ports::NoopTelemetry),

        scan_memo: None,
        codex_reload: None,
    };
    Runtime::new(&scope, ports).unwrap()
}

#[test]
fn redoing_a_retried_review_undo_preserves_a_later_clear() {
    use skill_studio_core::review::{review, review_dates, ReviewRequest};
    use skill_studio_core::testing::FailingFs;

    let home = tempfile::tempdir().unwrap();
    repairable_home(home.path());
    let mut rt = runtime_for(home.path());
    let fs = Arc::new(FailingFs::wrap(rt.ports.fs.clone()));
    rt.ports.fs = fs.clone();
    let set_date = |date: Option<&str>| {
        review(
            &rt,
            &ctx(),
            &ReviewRequest {
                skill: "zeta-bad".to_owned(),
                date: date.map(str::to_owned),
            },
        )
        .unwrap()
    };
    let original = set_date(Some("2031-05-01")).event_id.unwrap();
    let restore = |id, force| {
        ops::restore_event(
            &rt,
            &ctx(),
            &RestoreRequest {
                event_id: id,
                force,
            },
        )
    };
    fs.fail_next_write_atomic();
    assert!(restore(original.clone(), false).is_err());
    set_date(None);

    let retry = restore(original, true).unwrap();
    restore(retry.restore_event_id, false).unwrap();
    assert!(!review_dates(&rt, &ctx()).unwrap().contains_key("zeta-bad"));
}

/// preview -> apply -> list (drift clean) -> restore -> list (reverted),
/// with the restored bytes matching the original byte for byte.
#[test]
fn apply_then_restore_round_trips_the_original_bytes() {
    let home = unique_temp_dir("round_trip");
    repairable_home(&home);
    let rt = runtime_for(&home);
    let skill_md = home
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad")
        .join("SKILL.md");
    let original_bytes = std::fs::read(&skill_md).unwrap();

    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let deployment = &inventory.skills[0].deployments[0];
    // `Manual`-owned deployments are `ReadOnly` (see
    // `MANUAL_SKILL_ROOT_RELATIVE`'s doc comment); the repair gate's
    // `owner_kind != Manual` carve-out is what makes this one repairable
    // despite that, which the rest of this test proves by succeeding.
    assert_eq!(
        deployment.owner_kind,
        skill_studio_core::identity::LifecycleOwnerKind::Manual
    );
    assert_eq!(
        deployment.mutability,
        skill_studio_core::identity::DeploymentMutability::ReadOnly
    );

    let preview = ops::preview_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairPreviewRequest {
            deployment_id: deployment.id.clone(),
        },
    )
    .unwrap();

    let apply_outcome = ops::apply_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairApplyRequest {
            preview: preview.clone(),
            mode: RepairApplyMode::ApplyFix,
        },
    )
    .unwrap();
    let repair_event_id = match apply_outcome {
        skill_studio_core::dto::RepairOutcome::Applied { event_id, .. } => event_id,
        other @ skill_studio_core::dto::RepairOutcome::AlreadyApplied { .. } => {
            panic!("expected Applied, got {other:?}")
        }
    };
    let repaired_bytes = std::fs::read(&skill_md).unwrap();
    assert_ne!(repaired_bytes, original_bytes);
    assert_eq!(
        skill_studio_core::identity::Fingerprint::of_bytes(&repaired_bytes),
        preview.proposed_fingerprint
    );

    // Applying the same preview again is a no-op, not a second write.
    let again = ops::apply_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairApplyRequest {
            preview: preview.clone(),
            mode: RepairApplyMode::ApplyFix,
        },
    )
    .unwrap();
    assert!(matches!(
        again,
        skill_studio_core::dto::RepairOutcome::AlreadyApplied { .. }
    ));

    let events_before = ops::list_events(
        &rt,
        &ctx(),
        &ListEventsRequest {
            check_drift: true,
            ..Default::default()
        },
    )
    .unwrap();
    let repair_row = events_before
        .iter()
        .find(|e| e.id == repair_event_id)
        .unwrap();
    assert_eq!(repair_row.drift, DriftState::Clean);
    assert_eq!(
        repair_row.restore,
        skill_studio_core::dto::RestoreCapability::Yes
    );

    let restore_outcome = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: repair_event_id.clone(),
            force: false,
        },
    )
    .unwrap();
    assert_eq!(restore_outcome.reverted_event_id, repair_event_id);
    let restored_bytes = std::fs::read(&skill_md).unwrap();
    assert_eq!(restored_bytes, original_bytes);

    let events_after = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    let reverted_row = events_after
        .iter()
        .find(|e| e.id == repair_event_id)
        .unwrap();
    assert!(matches!(
        reverted_row.restore,
        skill_studio_core::dto::RestoreCapability::Reverted { .. }
    ));

    std::fs::remove_dir_all(&home).ok();
}

use skill_studio_core::identity::EventId;
use skill_studio_core::ports::IdSource;

struct EditorSave(std::path::PathBuf, Arc<dyn IdSource>);
impl IdSource for EditorSave {
    fn next_event_id(&self) -> EventId {
        // The operation requests an Activity id after checking the current bytes.
        std::fs::write(&self.0, "Work saved in the editor").unwrap();
        self.1.next_event_id()
    }
}
#[test]
fn a_later_editor_save_survives_applying_a_frontmatter_repair() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    repairable_home(home);
    let path = home
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad/SKILL.md");
    let mut rt = runtime_for(home);
    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let deployment_id = inventory.skills[0].deployments[0].id.clone();
    let preview =
        ops::preview_frontmatter_repair(&rt, &ctx(), &RepairPreviewRequest { deployment_id })
            .unwrap();
    rt.ports.ids = Arc::new(EditorSave(path.clone(), rt.ports.ids.clone()));

    let result = ops::apply_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairApplyRequest {
            preview,
            mode: RepairApplyMode::ApplyFix,
        },
    );
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "Work saved in the editor"
    );
    assert_eq!(
        result.unwrap_err().code,
        skill_studio_core::ErrorCode::StaleProposal
    );
}

#[test]
fn a_later_editor_save_survives_undoing_a_frontmatter_repair() {
    let temp = tempfile::tempdir().unwrap();
    repairable_home(temp.path());
    let path = temp
        .path()
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad/SKILL.md");
    let before_repair = std::fs::read(&path).unwrap();
    let mut rt = runtime_for(temp.path());
    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let preview = ops::preview_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairPreviewRequest {
            deployment_id: inventory.skills[0].deployments[0].id.clone(),
        },
    )
    .unwrap();
    let skill_studio_core::dto::RepairOutcome::Applied { event_id, .. } =
        ops::apply_frontmatter_repair(
            &rt,
            &ctx(),
            &RepairApplyRequest {
                preview,
                mode: RepairApplyMode::ApplyFix,
            },
        )
        .unwrap()
    else {
        panic!("fixture should need repair");
    };
    let ids = rt.ports.ids.clone();
    rt.ports.ids = Arc::new(EditorSave(path.clone(), ids.clone()));
    let error = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: event_id.clone(),
            force: false,
        },
    )
    .unwrap_err();
    assert_eq!(error.code, skill_studio_core::ErrorCode::DriftConflict);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "Work saved in the editor"
    );
    let rows = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    assert_eq!(
        rows.iter().find(|e| e.id == event_id).unwrap().restore,
        skill_studio_core::dto::RestoreCapability::Yes
    );
    rt.ports.ids = ids;
    // An editor can independently return to the old text after an Undo that never published.
    let later = &before_repair;
    std::fs::write(&path, later).unwrap();
    let undone = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id,
            force: true,
        },
    )
    .unwrap();
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: undone.restore_event_id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), *later);
}

#[test]
fn undo_of_a_repair_recorded_by_the_previous_version_restores_the_original() {
    use skill_studio_core::dto::RepairOutcome;
    use skill_studio_core::ports::MutationSession;
    let temp = tempfile::tempdir().unwrap();
    repairable_home(temp.path());
    let path = temp
        .path()
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad/SKILL.md");
    let original = std::fs::read(&path).unwrap();
    let rt = runtime_for(temp.path());
    let RepairOutcome::Applied { event_id, .. } = preview_and_apply(&rt).unwrap() else {
        panic!("expected a repair");
    };
    // The previous version recorded only the deployment and mode, and no
    // physical-file marker in the inverse.
    let mut session = MutationSession::begin(&rt, &ctx()).unwrap();
    let guard = &session.guard;
    session
        .store
        .patch_payload(
            guard,
            &event_id,
            serde_json::json!({"repair_exchange": null, "repair_prepared": null, "repair_published": null}),
        )
        .unwrap();
    session
        .store
        .patch_inverse(
            guard,
            &event_id,
            serde_json::json!({"physical_repair_file": null}),
        )
        .unwrap();
    drop(session);

    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

/// Reopens Activity as it was just before the repair recorded its publication:
/// the row is pending again, as after a crash, on a fresh database.
fn reopen_as_unpublished(
    rt: &mut Runtime,
    home: &Path,
    event_id: &skill_studio_core::identity::EventId,
) {
    reopen_without(rt, home, event_id, &["repair_published"]);
}

/// Copies the finished repair row into a fresh history as a pending row
/// without the `markers` its payload recorded, as if the app stopped before
/// writing them.
fn reopen_without(
    rt: &mut Runtime,
    home: &Path,
    event_id: &skill_studio_core::identity::EventId,
    markers: &[&str],
) {
    use skill_studio_core::ports::MutationSession;
    let row = MutationSession::begin(rt, &ctx())
        .unwrap()
        .store
        .get(event_id)
        .unwrap()
        .unwrap();
    rt.ports.history = Arc::new(SqliteHistoryOpener::new(
        home.join(".interrupted/events.sqlite3"),
    ));
    let mut session = MutationSession::begin(rt, &ctx()).unwrap();
    let mut draft: skill_studio_core::events::EventDraft =
        serde_json::from_value(serde_json::to_value(row).unwrap()).unwrap();
    let payload = draft.payload.as_object_mut().unwrap();
    for marker in markers {
        payload.remove(*marker);
    }
    session
        .store
        .record(&session.guard, event_id, &draft)
        .unwrap();
}

#[test]
fn a_crashed_repair_keeps_the_displaced_editor_save_and_names_it_on_undo() {
    use skill_studio_core::dto::RepairOutcome;
    use skill_studio_core::events::EventStatus;
    use skill_studio_core::ports::MutationSession;
    let temp = tempfile::tempdir().unwrap();
    repairable_home(temp.path());
    use std::io::Write as _;
    let live = temp
        .path()
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad/SKILL.md");
    let mut editor = std::fs::OpenOptions::new().write(true).open(&live).unwrap();
    let mut rt = runtime_for(temp.path());
    let RepairOutcome::Applied { event_id, .. } = preview_and_apply(&rt).unwrap() else {
        panic!("expected a repair");
    };
    reopen_as_unpublished(&mut rt, temp.path(), &event_id);
    editor.set_len(0).unwrap();
    editor.write_all(b"last editor save").unwrap();
    editor.sync_all().unwrap();

    // Other changes go ahead; the repair row settles alone.
    let session = MutationSession::begin(&rt, &ctx()).unwrap();
    let row = session.store.get(&event_id).unwrap().unwrap();
    drop(session);
    assert_eq!(row.status, EventStatus::Interrupted);
    let stage = std::path::PathBuf::from(
        row.payload["repair_exchange"]["recovery_file"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(std::fs::read_to_string(&stage).unwrap(), "last editor save");
    // The next start names the kept save before anyone tries Undo (#924).
    assert_eq!(
        skill_studio_core::ops_recovery::kept_editor_saves(&rt).unwrap(),
        vec![skill_studio_core::ops_recovery::KeptSave {
            kept: stage.clone(),
            original: live.canonicalize().unwrap(),
        }]
    );
    let error = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id,
            force: true,
        },
    )
    .unwrap_err();
    assert_eq!(error.code, skill_studio_core::ErrorCode::RecoveryPending);
    assert!(error.message.contains(stage.to_str().unwrap()));
    assert_eq!(std::fs::read_to_string(&stage).unwrap(), "last editor save");
}

/// Flow: the app starts, and recovery holds the write lease while it puts
/// back what a crash left half done. The startup scan for kept editor saves
/// starts at the same time. Expectation: the scan waits until recovery lets
/// go, because before then a half-restored file and a save look alike (#939).
#[test]
fn the_kept_save_scan_waits_for_a_running_recovery() {
    let temp = tempfile::tempdir().unwrap();
    repairable_home(temp.path());
    let rt = runtime_for(temp.path());
    let recovery =
        skill_studio_core::ports::acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope).unwrap();
    std::thread::scope(|threads| {
        let (sent, scanned) = std::sync::mpsc::channel();
        let rt = &rt;
        threads.spawn(move || {
            sent.send(skill_studio_core::ops_recovery::kept_editor_saves(rt))
                .unwrap();
        });
        assert!(
            scanned
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "the scan ran while recovery held the write lease"
        );
        drop(recovery);
        assert_eq!(
            scanned
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
                .unwrap(),
            Vec::new()
        );
    });
}

/// Flow: a repair stops while it writes the replacement into its recovery
/// file, before it records that file as prepared. Expectation: the next start
/// names no kept save, because that file holds part of Skill Studio's own text.
#[test]
fn a_repair_stopped_while_staging_its_replacement_names_no_kept_save() {
    use skill_studio_core::dto::RepairOutcome;
    let temp = tempfile::tempdir().unwrap();
    repairable_home(temp.path());
    let live = temp
        .path()
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad/SKILL.md");
    let original = std::fs::read(&live).unwrap();
    let mut rt = runtime_for(temp.path());
    let RepairOutcome::Applied { event_id, .. } = preview_and_apply(&rt).unwrap() else {
        panic!("expected a repair");
    };
    let replacement = std::fs::read(&live).unwrap();
    let row = skill_studio_core::ports::MutationSession::begin(&rt, &ctx())
        .unwrap()
        .store
        .get(&event_id)
        .unwrap()
        .unwrap();
    let stage = std::path::PathBuf::from(
        row.payload["repair_exchange"]["recovery_file"]
            .as_str()
            .unwrap(),
    );
    reopen_without(
        &mut rt,
        temp.path(),
        &event_id,
        &["repair_prepared", "repair_published"],
    );
    std::fs::write(&live, &original).unwrap();
    std::fs::write(&stage, &replacement[..replacement.len() / 2]).unwrap();

    assert_eq!(
        skill_studio_core::ops_recovery::kept_editor_saves(&rt).unwrap(),
        Vec::new()
    );
}

#[test]
fn a_skill_folder_removed_during_a_crashed_repair_does_not_block_other_changes() {
    use skill_studio_core::dto::RepairOutcome;
    use skill_studio_core::events::EventStatus;
    use skill_studio_core::ports::MutationSession;
    let temp = tempfile::tempdir().unwrap();
    repairable_home(temp.path());
    let mut rt = runtime_for(temp.path());
    let RepairOutcome::Applied { event_id, .. } = preview_and_apply(&rt).unwrap() else {
        panic!("expected a repair");
    };
    reopen_as_unpublished(&mut rt, temp.path(), &event_id);
    std::fs::remove_dir_all(
        temp.path()
            .join(MANUAL_SKILL_ROOT_RELATIVE)
            .join("zeta-bad"),
    )
    .unwrap();

    let session = MutationSession::begin(&rt, &ctx()).unwrap();
    assert_eq!(
        session.store.get(&event_id).unwrap().unwrap().status,
        EventStatus::Interrupted
    );
}

#[test]
fn repair_undo_and_redo_leave_nothing_else_in_the_skill_folder() {
    use skill_studio_core::dto::RepairOutcome;
    fn files_in(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.symlink_metadata().unwrap().is_dir() {
                found.extend(files_in(&path));
            } else {
                found.push(path);
            }
        }
        found.sort();
        found
    }
    // A plain skill, one whose SKILL.md links to a document inside it, one
    // linked to a document directly in the home, one linked to another
    // skill's SKILL.md, and one linked to a document inside another skill.
    for linked in [
        None,
        Some("skill"),
        Some("home"),
        Some("other skill"),
        Some("inside other skill"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let skill = home.join(MANUAL_SKILL_ROOT_RELATIVE).join("zeta-bad");
        let other = home.join("shared-skills/zeta");
        match linked {
            Some("skill") => {
                repairable_home_with_linked_skill_md(&home, &skill.join("docs/source.md"));
            }
            Some("home") => {
                repairable_home_with_linked_skill_md(&home, &home.join("shared-skill.md"));
            }
            Some("other skill") => {
                repairable_home_with_linked_skill_md(&home, &other.join("SKILL.md"));
            }
            Some(_) => {
                std::fs::create_dir_all(&other).unwrap();
                std::fs::write(other.join("SKILL.md"), b"---\nname: zeta\n---\n").unwrap();
                repairable_home_with_linked_skill_md(&home, &other.join("references/source.md"));
            }
            None => repairable_home(&home),
        }
        let before = files_in(&skill);
        let other_before = other.exists().then(|| files_in(&other));
        let rt = runtime_for(&home);
        let RepairOutcome::Applied { event_id, .. } = preview_and_apply(&rt).unwrap() else {
            panic!("expected a repair");
        };
        let undo = ops::restore_event(
            &rt,
            &ctx(),
            &RestoreRequest {
                event_id,
                force: false,
            },
        )
        .unwrap();
        ops::restore_event(
            &rt,
            &ctx(),
            &RestoreRequest {
                event_id: undo.restore_event_id,
                force: false,
            },
        )
        .unwrap();

        // A copy, a fork or an install update of this folder sees only the skill.
        assert_eq!(files_in(&skill), before, "linked: {linked:?}");
        assert_eq!(other.exists().then(|| files_in(&other)), other_before);
        let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
        assert_eq!(inventory.skills.len(), 1);
        // Each recovery file holds only a side of its change: no notice.
        assert!(
            skill_studio_core::ops_recovery::kept_editor_saves(&rt)
                .unwrap()
                .is_empty(),
            "linked: {linked:?}"
        );
    }
}

/// Mutating the repaired file between apply and restore is reported as
/// drift, and a plain restore (without `force`) is refused and writes
/// nothing.
#[test]
fn restore_refuses_a_drifted_file_without_force() {
    let home = unique_temp_dir("drift");
    repairable_home(&home);
    let rt = runtime_for(&home);
    let skill_md = home
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad")
        .join("SKILL.md");

    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let deployment = &inventory.skills[0].deployments[0];
    let preview = ops::preview_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairPreviewRequest {
            deployment_id: deployment.id.clone(),
        },
    )
    .unwrap();
    let apply_outcome = ops::apply_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairApplyRequest {
            preview,
            mode: RepairApplyMode::ApplyFix,
        },
    )
    .unwrap();
    let repair_event_id = match apply_outcome {
        skill_studio_core::dto::RepairOutcome::Applied { event_id, .. } => event_id,
        other @ skill_studio_core::dto::RepairOutcome::AlreadyApplied { .. } => {
            panic!("expected Applied, got {other:?}")
        }
    };

    // Drift the file by hand, bypassing the core.
    std::fs::write(&skill_md, b"drifted by another process\n").unwrap();
    let drifted_bytes = std::fs::read(&skill_md).unwrap();

    let err = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: repair_event_id.clone(),
            force: false,
        },
    )
    .unwrap_err();
    assert_eq!(err.code, skill_studio_core::ErrorCode::DriftConflict);
    assert_eq!(std::fs::read(&skill_md).unwrap(), drifted_bytes);

    // `force` proceeds, backing up the drifted bytes first.
    let outcome = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: repair_event_id,
            force: true,
        },
    )
    .unwrap();
    assert!(!outcome.restored_paths.is_empty());

    std::fs::remove_dir_all(&home).ok();
}

/// A backup taken of a path that did not exist round-trips `None` through
/// [`skill_studio_core::events::BackupEntry::fingerprint`] and the on-disk
/// manifest (Section A of the migration), and restoring that event removes
/// whatever now sits at the path rather than writing bytes.
#[test]
fn a_backup_of_an_absent_path_round_trips_and_restores_by_removing_it() {
    let home = unique_temp_dir("absent_path");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);
    let missing = home.join(UNIVERSAL_ROOT_RELATIVE).join("never-existed.txt");

    let (backup_dir, id) = {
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
            .backup_paths(&guard, &id, std::slice::from_ref(&missing))
            .unwrap();

        // The manifest itself already reports the path as absent.
        assert_eq!(manifest.entries.len(), 1);
        assert_eq!(manifest.entries[0].fingerprint, None);

        // Reading the manifest back (as `restore_event` does) round-trips
        // that `None` rather than losing the distinction between "absent"
        // and "not yet checked".
        let read_back = store.read_manifest(&manifest.backup_dir).unwrap();
        assert_eq!(read_back.entries[0].fingerprint, None);

        // Hand-built in the same shape `ops::apply_frontmatter_repair` and
        // `ops::restore_event` use (`events::restore_backup_inverse`'s
        // format): the helper itself is `pub(crate)`, so an integration
        // test exercises the same on-the-wire contract through this literal
        // instead.
        let inverse = serde_json::json!({
            "op": "restore_backup",
            "path": missing,
            "pre_fingerprint": "absent",
            "post_fingerprint": "absent",
        });
        store
            .record(
                &guard,
                &id,
                &skill_studio_core::events::EventDraft {
                    kind: skill_studio_core::events::EventKind::RepairSkillFrontmatter,
                    skill: skill_studio_core::identity::SkillName("never-existed".into()),
                    harness: None,
                    scope: None,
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
        (manifest.backup_dir, id)
    };
    let _ = backup_dir;

    // Something now exists at the path the original event backed up as
    // absent - restoring that event should remove it.
    std::fs::create_dir_all(missing.parent().unwrap()).unwrap();
    std::fs::write(&missing, b"created after the fact\n").unwrap();
    assert!(missing.exists());

    let outcome = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: id,
            force: true,
        },
    )
    .unwrap();
    assert_eq!(outcome.restored_paths, vec![missing.clone()]);
    assert!(!missing.exists());

    std::fs::remove_dir_all(&home).ok();
}

/// A restore whose original event's backup manifest has no entry for the
/// target path fails without ever claiming `reverted_by` durably against a
/// mutation that never happened: a second restore attempt of the same event
/// hits the same failure rather than `AlreadyReverted`, so the event stays
/// retryable.
#[test]
fn a_restore_that_fails_before_mutating_leaves_the_event_revertible() {
    let home = unique_temp_dir("bad_manifest");
    std::fs::create_dir_all(&home).unwrap();
    let rt = runtime_for(&home);

    let target_path = home.join(UNIVERSAL_ROOT_RELATIVE).join("target.txt");
    std::fs::create_dir_all(target_path.parent().unwrap()).unwrap();
    std::fs::write(&target_path, b"live bytes\n").unwrap();
    // Backed up under the same event id, but a different path than the one
    // the inverse names below - so the manifest lookup by `target_path`
    // finds nothing.
    let decoy_path = home.join(UNIVERSAL_ROOT_RELATIVE).join("decoy.txt");
    std::fs::write(&decoy_path, b"decoy\n").unwrap();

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
            .backup_paths(&guard, &id, std::slice::from_ref(&decoy_path))
            .unwrap();
        let inverse = serde_json::json!({
            "op": "restore_backup",
            "path": target_path,
            "pre_fingerprint": "deadbeef",
            "post_fingerprint": "deadbeef",
        });
        store
            .record(
                &guard,
                &id,
                &skill_studio_core::events::EventDraft {
                    kind: skill_studio_core::events::EventKind::RepairSkillFrontmatter,
                    skill: skill_studio_core::identity::SkillName("target".into()),
                    harness: None,
                    scope: None,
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

    let first = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: id.clone(),
            force: true,
        },
    )
    .unwrap_err();
    assert_eq!(first.code, skill_studio_core::ErrorCode::Io);
    assert_eq!(std::fs::read(&target_path).unwrap(), b"live bytes\n");

    // The claim was never made durable, so a second attempt fails the same
    // way instead of reporting `AlreadyReverted`.
    let second = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: id,
            force: true,
        },
    )
    .unwrap_err();
    assert_eq!(second.code, skill_studio_core::ErrorCode::Io);

    std::fs::remove_dir_all(&home).ok();
}

/// A restore whose write fails after the claim is taken releases the claim
/// (rather than leaving the event stuck `AlreadyReverted`), so a later
/// retry with a working filesystem succeeds.
#[test]
fn a_restore_whose_write_fails_releases_the_claim_for_a_later_retry() {
    let home = unique_temp_dir("write_fails");
    repairable_home(&home);
    let failing_fs = Arc::new(skill_studio_core::testing::FailingFs::wrap(Arc::new(
        RealFs::new(),
    )));
    let rt = {
        let history_root = home.join(".history");
        let db_path = history_root.join("events.sqlite3");
        let scope = RuntimeScope::fixture(&home);
        let ports = Ports {
            fs: failing_fs.clone(),
            clock: Arc::new(FakeClock::at(0)),
            ids: Arc::new(FakeIds::default()),
            leases: Arc::new(FileLease::new(home.join(".leases"))),
            history: Arc::new(SqliteHistoryOpener::new(db_path)),
            sink: Arc::new(RecordingSink::default()),
            spawner: None,
            discovery: None,
            tools: None,
            catalog: Arc::new(HarnessCatalog::builtin()),

            telemetry: std::sync::Arc::new(skill_studio_core::ports::NoopTelemetry),

            scan_memo: None,
            codex_reload: None,
        };
        Runtime::new(&scope, ports).unwrap()
    };
    let skill_md = home
        .join(MANUAL_SKILL_ROOT_RELATIVE)
        .join("zeta-bad")
        .join("SKILL.md");
    let original_bytes = std::fs::read(&skill_md).unwrap();

    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let deployment = &inventory.skills[0].deployments[0];
    let preview = ops::preview_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairPreviewRequest {
            deployment_id: deployment.id.clone(),
        },
    )
    .unwrap();
    let apply_outcome = ops::apply_frontmatter_repair(
        &rt,
        &ctx(),
        &RepairApplyRequest {
            preview,
            mode: RepairApplyMode::ApplyFix,
        },
    )
    .unwrap();
    let repair_event_id = match apply_outcome {
        skill_studio_core::dto::RepairOutcome::Applied { event_id, .. } => event_id,
        other @ skill_studio_core::dto::RepairOutcome::AlreadyApplied { .. } => {
            panic!("expected Applied, got {other:?}")
        }
    };
    let repaired_bytes = std::fs::read(&skill_md).unwrap();

    failing_fs.fail_next_fsops_exchange();
    let failed = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: repair_event_id.clone(),
            force: false,
        },
    )
    .unwrap_err();
    assert_eq!(failed.code, skill_studio_core::ErrorCode::Io);
    // Nothing moved: the file still holds the pre-restore (repaired) bytes.
    assert_eq!(std::fs::read(&skill_md).unwrap(), repaired_bytes);

    // The claim was released, so a retry (with the filesystem working
    // again) succeeds instead of reporting `AlreadyReverted`.
    let outcome = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: repair_event_id,
            force: false,
        },
    )
    .unwrap();
    assert!(!outcome.restored_paths.is_empty());
    assert_eq!(std::fs::read(&skill_md).unwrap(), original_bytes);

    std::fs::remove_dir_all(&home).ok();
}

/// A row left `pending` by a crashed process (never `finish`ed) is flipped
/// to `interrupted` the next time a mutation session starts, and a second
/// startup is a no-op rather than double-flipping it.
#[test]
fn a_crashed_pending_row_is_marked_interrupted_idempotently() {
    let home = unique_temp_dir("crash_recovery");
    repairable_home(&home);
    let rt = runtime_for(&home);

    // Simulate a crash mid-mutation: open the store directly, record a row,
    // and never call `finish`.
    let pending_id = {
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
        store
            .record(
                &guard,
                &id,
                &skill_studio_core::events::EventDraft {
                    kind: skill_studio_core::events::EventKind::RepairSkillFrontmatter,
                    skill: skill_studio_core::identity::SkillName("zeta-bad".into()),
                    harness: None,
                    scope: None,
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: None,
                    backup_dir: None,
                },
            )
            .unwrap();
        id
        // `guard` and `store` drop here, releasing the exclusive lease -
        // the row is left `pending`, exactly as an interrupted process
        // would leave it.
    };

    // First `MutationSession::begin` (any write op takes one) recovers it.
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    let row = events.iter().find(|e| e.id == pending_id).unwrap();
    assert_eq!(row.status, "pending");

    let session = skill_studio_core::ports::MutationSession::begin(&rt, &ctx()).unwrap();
    session.finish(&rt, &ctx());
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    let row = events.iter().find(|e| e.id == pending_id).unwrap();
    assert_eq!(row.status, "interrupted");

    // A second `begin` finds nothing pending left to recover; the row's
    // terminal state is stable.
    let session = skill_studio_core::ports::MutationSession::begin(&rt, &ctx()).unwrap();
    session.finish(&rt, &ctx());
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    let row = events.iter().find(|e| e.id == pending_id).unwrap();
    assert_eq!(row.status, "interrupted");

    std::fs::remove_dir_all(&home).ok();
}

/// Flow: the app dies during a restore, after the restore claimed its
/// target. Expect the next mutation session to release the claim, both for a
/// restore row still `pending` and for one an older build already marked
/// `interrupted`, so the user can restore the target again. An independent
/// copy's Undo that cannot be resumed gives its claim back too.
/// Failure: the target stays shown as reverted by a restore that never
/// finished.
#[test]
fn a_restore_cut_off_by_a_crash_releases_its_target_claim() {
    use skill_studio_core::events::{EventDraft, EventKind, EventStatus};
    use skill_studio_core::identity::SkillName;
    use skill_studio_core::ports::{acquire_exclusive, HistoryAccess};

    let home = unique_temp_dir("crashed_restore_claim");
    repairable_home(&home);
    let rt = runtime_for(&home);
    let draft = |kind, payload| EventDraft {
        kind,
        skill: SkillName("zeta-bad".into()),
        harness: None,
        scope: None,
        project_path: None,
        payload,
        inverse: None,
        backup_dir: None,
    };

    let (pending_case, interrupted_case, copy_case) = {
        let mut store = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadWrite)
            .unwrap()
            .unwrap();
        let guard = acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope).unwrap();
        let mut crashed_restore = |target_kind: EventKind, leave_interrupted: bool| {
            let target = rt.ports.ids.next_event_id();
            store
                .record(&guard, &target, &draft(target_kind, serde_json::json!({})))
                .unwrap();
            store
                .finish(&guard, &target, EventStatus::Done, None)
                .unwrap();
            let restore = rt.ports.ids.next_event_id();
            assert!(store.claim_revert(&guard, &target, &restore).unwrap());
            store
                .record(
                    &guard,
                    &restore,
                    &draft(
                        EventKind::Restore,
                        serde_json::json!({ "target_event": target.0 }),
                    ),
                )
                .unwrap();
            if leave_interrupted {
                store
                    .finish(&guard, &restore, EventStatus::Interrupted, None)
                    .unwrap();
            }
            target
        };
        (
            crashed_restore(EventKind::Remove, false),
            crashed_restore(EventKind::Remove, true),
            crashed_restore(EventKind::MakeIndependentCopy, false),
        )
    };

    let session = skill_studio_core::ports::MutationSession::begin(&rt, &ctx()).unwrap();
    session.finish(&rt, &ctx());

    let store = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadWrite)
        .unwrap()
        .unwrap();
    for (case, target) in [
        ("pending", pending_case),
        ("interrupted", interrupted_case),
        ("independent copy", copy_case),
    ] {
        assert_eq!(
            store.get(&target).unwrap().unwrap().reverted_by,
            None,
            "a {case} restore row still holds its target claim"
        );
    }
    assert!(store.pending().unwrap().is_empty());

    std::fs::remove_dir_all(&home).ok();
}

/// An error `preview_frontmatter_repair` returns after its nested `scan`
/// must never leave that nested scan's `OpTiming` on `ctx`: a reader would
/// see `timings.op == "scan"` under an envelope whose `operation` says
/// `preview_frontmatter_repair`.
#[test]
fn preview_repair_error_never_leaks_the_nested_scans_timing() {
    use skill_studio_core::identity::DeploymentId;

    let home = unique_temp_dir("preview_repair_no_such_deployment");
    repairable_home(&home);
    let rt = runtime_for(&home);

    let c = ctx();
    let result = ops::preview_frontmatter_repair(
        &rt,
        &c,
        &RepairPreviewRequest {
            deployment_id: DeploymentId::parse("dep:v1/does-not-exist").unwrap(),
        },
    );
    assert!(result.is_err(), "no deployment has this id");
    let timing = c.take_timing();
    assert!(
        timing
            .as_ref()
            .is_none_or(|t| t.op == "preview_frontmatter_repair"),
        "expected None or preview_frontmatter_repair, got {timing:?}"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// The envelope's `event_id` is the field a surface reads to learn what a
/// mutating call recorded. It is filled from the outcome inside
/// `from_result`, so every surface reports the same id without each call
/// site remembering to set it; an outcome that wrote nothing leaves it
/// `None`.
#[test]
fn the_envelope_carries_the_event_id_a_mutating_call_recorded() {
    use skill_studio_core::ops::{Operation, ResultEnvelope};

    let home = unique_temp_dir("envelope_event");
    repairable_home(&home);
    let rt = runtime_for(&home);

    let inventory = ops::scan(&rt, &ctx(), &ScanRequest::default()).unwrap();
    let deployment_id = inventory.skills[0].deployments[0].id.clone();
    let preview =
        ops::preview_frontmatter_repair(&rt, &ctx(), &RepairPreviewRequest { deployment_id })
            .unwrap();
    let request = RepairApplyRequest {
        preview,
        mode: RepairApplyMode::ApplyFix,
    };

    let c = ctx();
    let applied = ops::apply_frontmatter_repair(&rt, &c, &request);
    let envelope =
        ResultEnvelope::from_result(Operation::ApplyFrontmatterRepair, &rt.scope, &c, applied);
    let repair_event_id = envelope
        .event_id
        .clone()
        .expect("an applied repair records an event");
    match envelope.data.as_ref().unwrap() {
        skill_studio_core::dto::RepairOutcome::Applied { event_id, .. } => {
            assert_eq!(*event_id, repair_event_id);
        }
        other @ skill_studio_core::dto::RepairOutcome::AlreadyApplied { .. } => {
            panic!("expected Applied, got {other:?}")
        }
    }

    // The second apply writes nothing, so it names no event.
    let c = ctx();
    let again = ops::apply_frontmatter_repair(&rt, &c, &request);
    let envelope =
        ResultEnvelope::from_result(Operation::ApplyFrontmatterRepair, &rt.scope, &c, again);
    assert_eq!(envelope.event_id, None);

    // A restore names the restore event it created, not the one it reverted.
    let c = ctx();
    let restored = ops::restore_event(
        &rt,
        &c,
        &RestoreRequest {
            event_id: repair_event_id.clone(),
            force: false,
        },
    );
    let envelope = ResultEnvelope::from_result(Operation::RestoreEvent, &rt.scope, &c, restored);
    let outcome = envelope.data.as_ref().unwrap();
    assert_eq!(envelope.event_id.as_ref(), Some(&outcome.restore_event_id));
    assert_eq!(outcome.reverted_event_id, repair_event_id);
    assert_ne!(outcome.restore_event_id, repair_event_id);

    std::fs::remove_dir_all(&home).ok();
}

/// Builds a `Manual`-owned skill whose `SKILL.md` is a symlink to
/// `target` (the #77 layout: one shared file behind one link per harness),
/// writes the repairable body into `target`, and returns the link path.
fn repairable_home_with_linked_skill_md(home: &Path, target: &Path) -> std::path::PathBuf {
    let dir = home.join(MANUAL_SKILL_ROOT_RELATIVE).join("zeta-bad");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(
        target,
        b"---\nname: zeta-bad\ndescription: Use this: when needed\n---\nBody.\n",
    )
    .unwrap();
    let link = dir.join("SKILL.md");
    std::os::unix::fs::symlink(target, &link).unwrap();
    link
}

fn preview_and_apply(
    rt: &Runtime,
) -> Result<skill_studio_core::dto::RepairOutcome, skill_studio_core::CoreError> {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    let deployment = &inventory.skills[0].deployments[0];
    let preview = ops::preview_frontmatter_repair(
        rt,
        &ctx(),
        &RepairPreviewRequest {
            deployment_id: deployment.id.clone(),
        },
    )
    .unwrap();
    ops::apply_frontmatter_repair(
        rt,
        &ctx(),
        &RepairApplyRequest {
            preview,
            mode: RepairApplyMode::ApplyFix,
        },
    )
}

/// `repair_of_a_symlinked_skill_md_writes_the_shared_target_and_keeps_the_link_or_names_the_split_copy`:
/// #77 - a `SKILL.md` that is a symlink to a shared file inside the home.
/// The repair must land in the shared file, and the `SKILL.md` must stay a
/// link, so every harness that shares the file sees the fix.
#[test]
fn repair_of_a_symlinked_skill_md_writes_the_shared_target_and_keeps_the_link_or_names_the_split_copy(
) {
    let home = unique_temp_dir("repair_linked_skill_md");
    let target = home.join("shared").join("zeta.md");
    let link = repairable_home_with_linked_skill_md(&home, &target);
    let original = std::fs::read(&target).unwrap();
    let rt = runtime_for(&home);

    let outcome = preview_and_apply(&rt).unwrap();

    let skill_studio_core::dto::RepairOutcome::Applied { event_id, .. } = outcome else {
        panic!("expected Applied, got {outcome:?}");
    };
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the repair replaced the SKILL.md link with a regular file, so the other harnesses \
         sharing {target:?} no longer see the same content"
    );
    let repaired = std::fs::read_to_string(&target).unwrap();
    assert!(
        repaired.contains("description: |-"),
        "the shared target was not repaired: {repaired}"
    );
    let undo = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(std::fs::read(&link).unwrap(), original);
    let moved = target.with_extension("original");
    std::fs::rename(&target, &moved).unwrap();
    std::fs::create_dir(&target).unwrap();
    let refusal = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: undo.restore_event_id.clone(),
            force: true,
        },
    )
    .unwrap_err();
    assert_eq!(refusal.code, skill_studio_core::ErrorCode::DriftConflict);
    assert!(!refusal.force_restorable);
    assert!(target.is_dir());
    std::fs::remove_dir(&target).unwrap();
    std::fs::rename(&moved, &target).unwrap();
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: undo.restore_event_id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), repaired);
    assert!(link.is_symlink());

    std::fs::remove_dir_all(&home).ok();
}

/// `repair_of_a_skill_md_linked_outside_the_scope_refuses_and_leaves_both_files_or_names_the_write`:
/// the same layout with the shared file outside every scanned folder. The
/// core writes only inside its scope, so the repair must refuse with a
/// message that names the target, and leave the link and the target as
/// they were.
#[test]
fn repair_of_a_skill_md_linked_outside_the_scope_refuses_and_leaves_both_files_or_names_the_write()
{
    let home = unique_temp_dir("repair_linked_skill_md_outside_home");
    let outside = unique_temp_dir("repair_linked_skill_md_outside_target");
    let target = outside.join("zeta.md");
    let link = repairable_home_with_linked_skill_md(&home, &target);
    let original = std::fs::read(&target).unwrap();
    let rt = runtime_for(&home);

    let err = preview_and_apply(&rt).unwrap_err();

    assert_eq!(err.code, skill_studio_core::ErrorCode::Unsupported, "{err}");
    assert!(
        err.message
            .contains("outside the folders Skill Studio manages"),
        "the refusal must say the link target is outside the scope, got: {}",
        err.message
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "a refused repair replaced the SKILL.md link"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        original,
        "a refused repair changed the file outside the scope"
    );

    std::fs::remove_dir_all(&home).ok();
    std::fs::remove_dir_all(&outside).ok();
}

/// Flow: an old build recorded a `harness_disable` event with a
/// `restore_backup` inverse over `~/.codex/config.toml`, and the user has
/// since edited that file. Expect undo of the event to refuse and the file
/// to stay byte-identical. Fails when undo puts the whole config file back
/// from the backup, which drops the user's later edits.
#[test]
fn undo_of_an_old_harness_disable_event_refuses_and_leaves_the_config_byte_identical_or_names_the_rewrite(
) {
    let home = unique_temp_dir("old_harness_disable_undo");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let config = home.join(".codex/config.toml");
    std::fs::write(&config, b"model = \"o3\"\n").unwrap();
    let rt = runtime_for(&home);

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
            .backup_paths(&guard, &id, std::slice::from_ref(&config))
            .unwrap();
        let inverse = serde_json::json!({
            "op": "restore_backup",
            "path": config,
            "pre_fingerprint": "absent",
            "post_fingerprint": "absent",
        });
        store
            .record(
                &guard,
                &id,
                &skill_studio_core::events::EventDraft {
                    kind: skill_studio_core::events::EventKind::HarnessDisable,
                    skill: skill_studio_core::identity::SkillName("gamma".into()),
                    harness: None,
                    scope: None,
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: Some(inverse),
                    backup_dir: Some(manifest.backup_dir),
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
    let restore_id = {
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
        let restore_id = rt.ports.ids.next_event_id();
        let manifest = store
            .backup_paths(&guard, &restore_id, std::slice::from_ref(&config))
            .unwrap();
        store
            .record(
                &guard,
                &restore_id,
                &skill_studio_core::events::EventDraft {
                    kind: skill_studio_core::events::EventKind::Restore,
                    skill: skill_studio_core::identity::SkillName("gamma".into()),
                    harness: None,
                    scope: None,
                    project_path: None,
                    payload: serde_json::json!({ "target_event": id.0 }),
                    inverse: Some(serde_json::json!({
                        "op": "restore_backup",
                        "path": config,
                        "pre_fingerprint": "absent",
                        "post_fingerprint": "absent",
                    })),
                    backup_dir: Some(manifest.backup_dir),
                },
            )
            .unwrap();
        store
            .finish(
                &guard,
                &restore_id,
                skill_studio_core::events::EventStatus::Done,
                None,
            )
            .unwrap();
        restore_id
    };
    std::fs::write(&config, b"model = \"o3\"\n# edited later by the user\n").unwrap();
    let before = std::fs::read(&config).unwrap();

    // The original event is on the next page, outside this Activity response.
    let rows = ops::list_events(
        &rt,
        &ctx(),
        &ListEventsRequest {
            limit: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rows[0].id, restore_id);
    assert_eq!(
        rows[0].restore,
        skill_studio_core::dto::RestoreCapability::NoInverse
    );

    let err = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: id,
            force: true,
        },
    )
    .unwrap_err();

    assert_eq!(err.code, skill_studio_core::ErrorCode::Unsupported);
    assert_eq!(std::fs::read(&config).unwrap(), before);

    let err = ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: restore_id,
            force: true,
        },
    )
    .unwrap_err();

    assert_eq!(err.code, skill_studio_core::ErrorCode::Unsupported);
    assert_eq!(std::fs::read(&config).unwrap(), before);

    std::fs::remove_dir_all(&home).ok();
}
