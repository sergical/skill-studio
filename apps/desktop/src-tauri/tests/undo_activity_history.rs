// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Desktop Activity and Undo must read the *shared* core history database
//! (`core_runtime::history_db_path`) instead of a separate,
//! desktop-only `events.sqlite3` (issue #263): every core `ops` mutation
//! (park, unpark, install, remove) has to show up in Activity
//! (`event_commands::activity_at`, what `list_skill_events` reads), and
//! Undo runs the core's `ops::restore_event` for every row
//! (`event_commands::restore_event_with_runtime`), including the rows the
//! desktop itself writes.
//!
//! Each test builds its own `Runtime` the way `crates/skill-studio-core`'s
//! own integration tests do (`Ports { .. }` by hand), pointed at the same
//! `<data_root>/history/events.sqlite3` path the real desktop app computes
//! via `core_runtime::history_db_path`, then opens the desktop's
//! `EventStore` on that same file to read Activity and drive Undo - proving
//! the two sides actually share one database rather than merely agreeing on
//! a schema.

#[path = "cli_binary/mod.rs"]
mod cli_binary;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use skill_studio_core::dto::{
    FixSkillRequest, InstallFile, InstallMethod, InstallOutcome, InstallRequest, ScanRequest,
};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{DeploymentId, RootKind, RootScope, SkillName};
use skill_studio_core::ops::{self};
use skill_studio_core::ports::{
    CancelToken, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SkillInvocationIndex, SqliteHistoryOpener};

use skill_studio_lib::open_event_store_at;
use skill_studio_lib::skills::commands::remove_batch_with_runtime;
use skill_studio_lib::skills::core_runtime::{
    build_runtime_for_projects_at, build_runtime_write_at_with_search_dirs, history_db_path,
    process_path_search_dirs,
};
use skill_studio_lib::skills::event_commands::{
    activity_at, restore_event_with_runtime, restore_events_with_runtime, reveal_skill_backup_at,
};
use skill_studio_lib::skills::event_store::{
    allocate_id, fingerprint_path, EventDraft, EventStatus, EventStore, InverseOp,
};
use skill_studio_lib::skills::skill_dto::{LifecycleTarget, SkillEventDto};
use skill_studio_lib::skills::skill_park::park_with_runtime;
use skill_studio_lib::skills::skill_refresh::{build_snapshot, BuildPaths};
use skill_studio_lib::skills::skill_update_check;
use skill_studio_lib::skills::test_support::{
    record_legacy_conversion_and_turn_off, record_legacy_independent_copy,
    record_legacy_link_removal as repair_remove_link,
};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";
const CLAUDE_ROOT_RELATIVE: &str = ".claude/skills";
/// A file the fake `npx skills` cannot delete.
const CANNOT_DELETE: &str = "locked.md";

fn data_root_for(home: &Path) -> PathBuf {
    home.join(".skill-studio")
}

/// Opens the desktop's `EventStore` against the same shared file
/// `build_runtime_write_at` writes core history through - what
/// `lib.rs::open_event_store` does in the real app.
fn desktop_store(home: &Path, data_root: &Path) -> EventStore {
    EventStore::open_with_db(&home.join("app_data"), &history_db_path(data_root)).unwrap()
}

/// What Activity lists for `skill` (or every skill), newest first.
fn activity(
    store: &EventStore,
    home: &Path,
    data_root: &Path,
    skill: Option<&str>,
) -> Vec<SkillEventDto> {
    activity_at(home, data_root, &store.app_data, 200, skill)
        .unwrap()
        .events
}

fn write_manual_universal_skill(home: &Path, skill: &str) {
    let dir = home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {skill}\ndescription: a fixture skill\n---\nBody.\n"),
    )
    .unwrap();
}

/// Adds `skill` to `<home>/.agents/.skill-lock.json`, the ledger
/// `classify_owner` reads to classify a universal deployment as `SkillsSh` -
/// matches `crates/skill-studio-core/tests/remove.rs`'s own `mark_skills_sh`.
fn mark_skills_sh(home: &Path, skill: &str) {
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

fn lock_has_skill(home: &Path, skill: &str) -> bool {
    let lock_path = home.join(".agents").join(".skill-lock.json");
    let Ok(bytes) = std::fs::read(&lock_path) else {
        return false;
    };
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    doc.get("skills")
        .and_then(|skills| skills.get(skill))
        .is_some()
}

/// Stands in for `npx skills remove <name> --yes --global`: deletes the
/// skill's universal tree, its Claude Code link, and its `.skill-lock.json`
/// row - the same three side effects
/// `crates/skill-studio-core/tests/remove.rs`'s own `FakeNpxSpawner` has,
/// trimmed to only the `remove` branch since this file never installs
/// through the CLI. A folder that holds [`CANNOT_DELETE`] keeps that file.
struct FakeNpxRemoveSpawner {
    home: PathBuf,
    recorded: Mutex<Vec<Vec<String>>>,
}

impl ProcessSpawner for FakeNpxRemoveSpawner {
    fn run(
        &self,
        spec: &ProcessSpec,
        _cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, skill_studio_core::CoreError> {
        assert_eq!(spec.program, "npx");
        self.recorded.lock().unwrap().push(spec.args.clone());
        let cwd = spec.cwd.clone().unwrap_or_else(|| self.home.clone());
        let idx = spec
            .args
            .iter()
            .position(|a| a == "remove")
            .expect("this fixture only ever removes");
        for name in spec.args[idx + 1..]
            .iter()
            .take_while(|arg| !arg.starts_with('-'))
        {
            let folder = cwd.join(UNIVERSAL_ROOT_RELATIVE).join(name);
            std::fs::remove_file(cwd.join(CLAUDE_ROOT_RELATIVE).join(name)).ok();
            if folder.join(CANNOT_DELETE).exists() {
                std::fs::remove_file(folder.join("SKILL.md")).ok();
                continue;
            }
            std::fs::remove_dir_all(folder).ok();
            let lock_path = cwd.join(".agents").join(".skill-lock.json");
            if let Ok(bytes) = std::fs::read(&lock_path) {
                if let Ok(mut doc) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(skills) = doc.get_mut("skills").and_then(|v| v.as_object_mut()) {
                        skills.remove(name);
                    }
                    let _ = std::fs::write(&lock_path, serde_json::to_vec(&doc).unwrap());
                }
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

/// A `Runtime` rooted at `home`/`data_root` like `build_runtime_write_at`
/// builds, but with a fake `npx` spawner in place of the real one - the
/// only difference a `SkillsSh` remove needs from the real desktop wiring.
fn runtime_with_fake_spawner(home: &Path, data_root: &Path) -> Runtime {
    let scope = RuntimeScope::live(home.to_path_buf(), data_root.join("history"));
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(data_root.join("leases"))),
        history: Arc::new(SqliteHistoryOpener::new(history_db_path(data_root))),
        sink: Arc::new(RecordingSink::default()),
        spawner: Some(Arc::new(FakeNpxRemoveSpawner {
            home: home.to_path_buf(),
            recorded: Mutex::new(Vec::new()),
        })),
        discovery: Some(Arc::new(skill_studio_host::HostProjectDiscovery::new())),
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    Runtime::new(&scope, ports).unwrap()
}

fn resolve_universal_deployment_id(rt: &Runtime, skill: &str) -> DeploymentId {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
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

// ---------------------------------------------------------------------
// (a) A desktop remove of a skills.sh skill shows in Activity and Undo
// restores its folder, its Claude Code link, and its `.skill-lock.json` row.
// ---------------------------------------------------------------------

#[test]
fn desktop_remove_of_a_skills_sh_skill_appears_in_history_and_undo_restores_folder_links_and_lock_entry(
) {
    let home = unique_temp_dir("undo_remove_skills_sh");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let skill = "gamma-sh";
    write_manual_universal_skill(&home, skill);
    mark_skills_sh(&home, skill);
    let claude_dir = home.join(CLAUDE_ROOT_RELATIVE);
    std::fs::create_dir_all(&claude_dir).unwrap();
    let relative_target = PathBuf::from("../..")
        .join(UNIVERSAL_ROOT_RELATIVE)
        .join(skill);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&relative_target, claude_dir.join(skill)).unwrap();

    let rt = runtime_with_fake_spawner(&home, &data_root);
    let deployment_id = resolve_universal_deployment_id(&rt, skill);
    let outcome = ops::remove(
        &rt,
        &ctx(),
        &skill_studio_core::dto::RemoveRequest {
            deployment_id: deployment_id.clone(),
        },
    )
    .unwrap();

    // The remove really ran: the tree, the link, and the lock row are gone.
    assert!(!home.join(UNIVERSAL_ROOT_RELATIVE).join(skill).exists());
    assert!(std::fs::symlink_metadata(claude_dir.join(skill)).is_err());
    assert!(!lock_has_skill(&home, skill));

    // Activity: the desktop's own `EventStore`, opened on the same shared
    // file the core just wrote through, sees the `remove` event - the
    // defect this fix closes (previously, this event lived in a database
    // the desktop's `EventStore` never opened).
    let store = desktop_store(&home, &data_root);
    let rows = activity(&store, &home, &data_root, Some(skill));
    let row = rows
        .iter()
        .find(|r| r.kind == "remove")
        .expect("the core's remove event must be visible through the desktop's EventStore");
    let dto = row.clone();
    assert!(dto.restorable, "a fresh remove event must be restorable");

    // Undo: dispatches to the core (remove's inverse is core-owned), and
    // restores the folder, the link, and the lock entry.
    restore_event_with_runtime(&store, &home, &data_root, &row.id, false).unwrap();
    assert!(
        home.join(UNIVERSAL_ROOT_RELATIVE).join(skill).exists(),
        "undo must restore the skill's own folder"
    );
    // The core's own restore rewrites the link's target as an absolute
    // path rather than replaying the original relative spelling, so this
    // compares resolved targets instead of the literal link text.
    assert_eq!(
        std::fs::canonicalize(claude_dir.join(skill)).unwrap(),
        std::fs::canonicalize(home.join(UNIVERSAL_ROOT_RELATIVE).join(skill)).unwrap(),
        "undo must restore the Claude Code link"
    );
    let _ = &relative_target;
    assert!(
        lock_has_skill(&home, skill),
        "undo must restore the .skill-lock.json row"
    );

    let _ = outcome;
    std::fs::remove_dir_all(&home).ok();
}

/// The CLI deletes one skill, and only part of the other. Fails if the answer
/// names no event for the half-removed skill, or if the toast's one Undo does
/// not bring back both skills with their links and lock rows.
#[test]
fn one_undo_after_a_selection_bar_remove_brings_back_the_removed_and_the_half_removed_skill() {
    let home = unique_temp_dir("undo_remove_batch");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let skills = ["alpha", "beta"];
    for skill in skills {
        parkable_skill(&home, skill);
        mark_skills_sh(&home, skill);
    }
    let folder = |skill: &str| home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    std::fs::write(folder("beta").join(CANNOT_DELETE), "stays").unwrap();
    let rt = runtime_with_fake_spawner(&home, &data_root);
    let targets = skills.map(|skill| LifecycleTarget {
        deployment_id: Some(
            resolve_universal_deployment_id(&rt, skill)
                .as_str()
                .to_string(),
        ),
        owner_id: None,
    });

    let (results, changed) =
        remove_batch_with_runtime(&rt, &targets, || Err("not needed".into())).unwrap();

    assert_eq!(
        results
            .iter()
            .map(|r| r.error.is_some())
            .collect::<Vec<_>>(),
        [false, true],
        "{results:?}"
    );
    assert_eq!(changed, skills);
    assert!(!folder("alpha").exists() && !folder("beta").join("SKILL.md").exists());

    let half_removed = results[1].event_id.clone().unwrap();
    let (undone, names) =
        restore_events_with_runtime(&home, &data_root, &home.join("app_data"), &[half_removed])
            .unwrap();

    assert_eq!(undone[0].error, None);
    assert_eq!(names, skills);
    for skill in skills {
        assert!(folder(skill).join("SKILL.md").exists(), "{skill}");
        assert!(home.join(CLAUDE_ROOT_RELATIVE).join(skill).exists());
        assert!(lock_has_skill(&home, skill));
    }
    std::fs::remove_dir_all(&home).ok();
}

/// A parked copy left behind beside the live one keeps the live copy's owner.
/// The app refused to remove such a skill.
#[test]
fn remove_takes_the_live_copy_and_leaves_the_parked_one_and_undo_brings_it_back() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let data_root = data_root_for(&home);
    let skill = "alpha";
    parkable_skill(&home, skill);
    mark_skills_sh(&home, skill);
    let rt = runtime_with_fake_spawner(&home, &data_root);
    let parked = ops::park(
        &rt,
        &ctx(),
        &skill_studio_core::dto::ParkRequest {
            deployment_id: resolve_universal_deployment_id(&rt, skill),
        },
    )
    .unwrap()
    .parked_path;
    parkable_skill(&home, skill);
    let live = home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    let (live_before, parked_before) = (fingerprint_path(&live), fingerprint_path(&parked));
    let (cache, updates) = (home.join("uses.json"), home.join("updates.json"));
    let target = LifecycleTarget {
        deployment_id: None,
        owner_id: Some(format!("owner:v1/global/{skill}")),
    };

    let (results, changed) = remove_batch_with_runtime(&rt, &[target], || {
        build_snapshot(
            &home,
            &mut SkillInvocationIndex::default(),
            BuildPaths::new(&cache, &updates),
            chrono::Utc::now(),
        )
        .map(|(snapshot, _)| snapshot)
    })
    .unwrap();

    assert_eq!(results[0].error, None);
    assert_eq!(changed, [skill]);
    assert!(!live.exists() && !lock_has_skill(&home, skill));
    assert_eq!(fingerprint_path(&parked), parked_before);

    let removed = results[0].event_id.clone().unwrap();
    let (undone, _) =
        restore_events_with_runtime(&home, &data_root, &home.join("app_data"), &[removed]).unwrap();
    assert_eq!(undone[0].error, None);
    assert_eq!(fingerprint_path(&live), live_before);
    assert_eq!(fingerprint_path(&parked), parked_before);
    assert!(home.join(CLAUDE_ROOT_RELATIVE).join(skill).exists() && lock_has_skill(&home, skill));
}

/// The Parked page offered only Update for a parked skill with a newer
/// version, and Update refuses a parked skill.
#[test]
fn a_parked_skill_offers_its_update_only_after_it_is_turned_on() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let skill = "alpha";
    parkable_skill(&home, skill);
    mark_skills_sh(&home, skill);
    let rt = runtime_with_fake_spawner(&home, &data_root_for(&home));
    let (cache, updates) = (home.join("uses.json"), home.join("updates.json"));
    let check = serde_json::json!({
        "version": skill_studio_host::UPDATE_CHECK_VERSION, "gh_status": {"kind": "ok"},
        "owners": {format!("owner:v1/global/{skill}"): {
            "installed_commit": "old", "latest_commit": "new",
            "checked_at": "2026-01-01T00:00:00Z",
        }},
    });
    std::fs::write(&updates, check.to_string()).unwrap();
    let listed = || {
        let (snapshot, _) = build_snapshot(
            &home,
            &mut SkillInvocationIndex::default(),
            BuildPaths::new(&cache, &updates),
            chrono::Utc::now(),
        )
        .unwrap();
        let found = snapshot.skills.into_iter().find(|s| s.name == skill);
        found.map(|s| (s.parked, s.has_update)).unwrap()
    };
    assert_eq!(listed(), (false, true));

    let deployment_id = resolve_universal_deployment_id(&rt, skill);
    let park = skill_studio_core::dto::ParkRequest { deployment_id };
    let event = ops::park(&rt, &ctx(), &park).unwrap().event_id.unwrap();
    assert_eq!(listed(), (true, false));

    let store = desktop_store(&home, &data_root_for(&home));
    restore_event_with_runtime(&store, &home, &data_root_for(&home), &event.0, false).unwrap();
    assert_eq!(listed(), (false, true));
}

// ---------------------------------------------------------------------
// (b) Table test: park, unpark, and install each
// appear in Activity; park then Undo restores the skill.
// ---------------------------------------------------------------------

/// A universal skill with a Claude Code per-skill link, ready to park.
fn parkable_skill(home: &Path, skill: &str) {
    write_manual_universal_skill(home, skill);
    let claude_skills = home.join(CLAUDE_ROOT_RELATIVE);
    std::fs::create_dir_all(&claude_skills).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        home.join(UNIVERSAL_ROOT_RELATIVE).join(skill),
        claude_skills.join(skill),
    )
    .unwrap();
}

#[test]
fn invocation_activity_shows_later_changes_and_forced_undo_finishes_after_policy_folder_removal() {
    use skill_studio_core::dto::DriftState;
    use skill_studio_core::frontmatter::InvocationPolicy;
    use skill_studio_core::ops_invocation::{invocation, InvocationRequest};

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let data = data_root_for(&home);
    write_manual_universal_skill(&home, "gamma");
    let folder = home.join(UNIVERSAL_ROOT_RELATIVE).join("gamma");
    let original = std::fs::read(folder.join("SKILL.md")).unwrap();
    let rt = runtime_with_fake_spawner(&home, &data);
    let edit = invocation(
        &rt,
        &ctx(),
        &InvocationRequest {
            skill: Some(SkillName("gamma".into())),
            policy: Some(InvocationPolicy::UserOnly),
            deployment_id: None,
        },
    )
    .unwrap();
    let store = desktop_store(&home, &data);
    let id = &edit.event_ids[0].0;
    let drift = || {
        activity(&store, &home, &data, Some("gamma"))
            .into_iter()
            .find(|row| &row.id == id)
            .unwrap()
            .drift
    };
    assert_eq!(drift(), Some(DriftState::Clean));
    std::fs::write(folder.join("agents/openai.yaml"), "# saved in an editor").unwrap();
    assert_eq!(drift(), Some(DriftState::Drifted));
    assert!(restore_event_with_runtime(&store, &home, &data, id, false).is_err());
    std::fs::remove_file(folder.join("agents/openai.yaml")).unwrap();
    std::fs::remove_dir(folder.join("agents")).unwrap();
    restore_event_with_runtime(&store, &home, &data, id, true).unwrap();
    assert_eq!(std::fs::read(folder.join("SKILL.md")).unwrap(), original);
    assert!(!folder.join("agents").exists());
}

#[test]
fn park_unpark_and_install_each_appear_in_history_and_park_undo_restores_the_skill() {
    let home = unique_temp_dir("undo_table_test");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);

    // install (Copy - no external CLI needed). The process's own PATH, not
    // a real login-shell probe: this test never spawns `npx`.
    let rt = build_runtime_write_at_with_search_dirs(&home, &data_root, process_path_search_dirs())
        .unwrap();
    let install_outcome = ops::install(
        &rt,
        &ctx(),
        &InstallRequest {
            skill: SkillName("delta-copy".to_string()),
            method: InstallMethod::Copy,
            scope: RootScope::Global,
            harnesses: Vec::new(),
            files: vec![InstallFile {
                relative_path: PathBuf::from("SKILL.md"),
                contents: b"---\nname: delta-copy\ndescription: a copied skill\n---\nBody.\n"
                    .to_vec(),
                mode: None,
            }],
            source: None,
            trust_identity: None,
            trust_confirmed: false,
            allow_reported_source: false,
            save_as_preference: false,
            link_mode: skill_studio_core::dto::InstallLinkMode::Link,
            destination: skill_studio_core::identity::SkillDestination::Universal,
        },
    )
    .unwrap();
    let InstallOutcome::Installed { event_id, .. } = install_outcome else {
        panic!("expected Installed");
    };

    // park a second skill.
    let park_skill = "epsilon-park";
    parkable_skill(&home, park_skill);
    let park_deployment_id = resolve_universal_deployment_id(&rt, park_skill);
    let park_outcome = park_with_runtime(&home, &data_root, park_deployment_id).unwrap();
    assert!(
        !home.join(UNIVERSAL_ROOT_RELATIVE).join(park_skill).exists(),
        "parked skill must be off the universal root"
    );

    // Activity offers Restore on the park row, and Restore moves the copy
    // back through the same desktop command as every other row.
    let store = desktop_store(&home, &data_root);
    let park_id = park_outcome.event_id.as_ref().unwrap().0.clone();
    let rows = activity(&store, &home, &data_root, None);
    let park_row = rows.iter().find(|r| r.id == park_id).unwrap();
    assert!(
        park_row.restorable,
        "Activity must offer Restore on a park row"
    );
    restore_event_with_runtime(&store, &home, &data_root, &park_id, false).unwrap();
    assert!(
        home.join(UNIVERSAL_ROOT_RELATIVE).join(park_skill).exists(),
        "Restore of the park must put the skill back on the universal root"
    );

    let rows = activity(&store, &home, &data_root, None);
    let park_row = rows.iter().find(|r| r.id == park_id).unwrap();
    let unpark_id = park_row
        .reverted_by
        .clone()
        .expect("the park reads as undone");
    assert!(
        !park_row.restorable,
        "an undone park must not offer Restore again"
    );
    for (label, id) in [
        ("install", &install_outcome_id(&event_id)),
        ("unpark", &unpark_id),
    ] {
        assert!(
            rows.iter().any(|r| &r.id == id),
            "{label}'s event {id} must be visible through the desktop's EventStore"
        );
    }

    std::fs::remove_dir_all(&home).ok();
}

/// Given three parked skills, one with a new folder in its old place, when
/// the bulk Undo runs, expect the other two back, the new folder untouched,
/// and only the restored names in the list refresh.
#[test]
fn a_bulk_undo_of_a_park_restores_each_skill_it_can_and_reports_the_one_it_cannot() {
    let home = unique_temp_dir("undo_bulk_park");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let rt = build_runtime_write_at_with_search_dirs(&home, &data_root, Vec::new()).unwrap();
    let skills = ["alpha", "beta", "gamma"];
    let folder = |skill: &str| home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    let events: Vec<String> = skills
        .iter()
        .map(|skill| {
            parkable_skill(&home, skill);
            let id = resolve_universal_deployment_id(&rt, skill);
            let outcome = park_with_runtime(&home, &data_root, id).unwrap();
            outcome.event_id.unwrap().0
        })
        .collect();
    std::fs::create_dir(folder("beta")).unwrap();
    std::fs::write(folder("beta").join("SKILL.md"), "new").unwrap();

    let (results, names) =
        restore_events_with_runtime(&home, &data_root, &home.join("app_data"), &events).unwrap();

    let failed: Vec<bool> = results.iter().map(|r| r.error.is_some()).collect();
    assert_eq!(failed, [false, true, false], "{results:?}");
    assert_eq!(names, ["alpha", "gamma"]);
    assert!(folder("alpha").exists() && folder("gamma").exists());
    assert_eq!(
        std::fs::read_to_string(folder("beta").join("SKILL.md")).unwrap(),
        "new"
    );

    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn activity_offers_one_restore_for_a_project_switch() {
    let home = unique_temp_dir("undo_turn_off_activity_reason");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let skill = "zeta-turnoff";
    let project = home.join("work");
    parkable_skill(&project, skill);
    let rt = build_runtime_for_projects_at(
        &home,
        &data_root,
        Vec::new(),
        std::slice::from_ref(&project),
    )
    .unwrap();
    let deployment_id = resolve_universal_deployment_id(&rt, skill);
    let outcome = skill_studio_core::ops_agent_off::turn_off_for_agent(
        &rt,
        &ctx(),
        &skill_studio_core::dto::AgentOffRequest {
            project_path: None,
            deployment_id,
            agent: skill_studio_core::identity::AgentId::from("pi"),
        },
    )
    .unwrap();

    let store = desktop_store(&home, &data_root);
    let rows = activity(&store, &home, &data_root, Some(skill));
    assert_eq!(rows.len(), 1);
    assert_eq!(Some(&rows[0].id), outcome.event_id.as_ref().map(|id| &id.0));
    assert!(rows[0].restorable);
    assert!(project.join(".agents/skills").join(skill).exists());

    std::fs::remove_dir_all(&home).ok();
}

fn install_outcome_id(event_id: &skill_studio_core::identity::EventId) -> String {
    event_id.0.clone()
}

// ---------------------------------------------------------------------
// (c) A desktop-written event still lists and still undoes, after the
// shared-database migration.
// ---------------------------------------------------------------------

#[test]
fn a_desktop_written_repair_event_still_appears_in_history_and_still_undoes() {
    let home = unique_temp_dir("undo_desktop_owned");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let skill = "eta-repair";
    write_manual_universal_skill(&home, skill);
    let claude_dir = home.join(CLAUDE_ROOT_RELATIVE);
    std::fs::create_dir_all(&claude_dir).unwrap();
    let link = claude_dir.join(skill);
    #[cfg(unix)]
    std::os::unix::fs::symlink(home.join(UNIVERSAL_ROOT_RELATIVE).join(skill), &link).unwrap();

    let store = desktop_store(&home, &data_root);
    repair_remove_link(&store, &link, skill, "claude-code").unwrap();
    assert!(
        std::fs::symlink_metadata(&link).is_err(),
        "repair_remove_link must have deleted the symlink"
    );

    let rows = activity(&store, &home, &data_root, Some(skill));
    let row = rows
        .iter()
        .find(|r| r.kind == "repair_remove_link")
        .expect("the desktop-written event must still be visible");
    let dto = row.clone();
    assert!(dto.restorable);

    restore_event_with_runtime(&store, &home, &data_root, &row.id, false).unwrap();
    assert!(
        std::fs::symlink_metadata(&link).is_ok(),
        "undo must recreate the symlink repair_remove_link deleted"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// Desktop builds from before the first release wrote `move_aside_disable`
/// rows whose `move_back` inverse no released build applies. Such a row
/// still lists in Activity, without Undo, and Undo refuses it without
/// touching the files.
#[test]
fn a_move_aside_row_from_a_pre_release_build_lists_without_undo() {
    let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let home = fixture.path().to_path_buf();
    let data_root = data_root_for(&home);
    let skill = "iota-move-aside";
    let claude_dir = home.join(CLAUDE_ROOT_RELATIVE);
    std::fs::create_dir_all(&claude_dir).unwrap();
    let original = claude_dir.join(skill);
    let moved_aside = claude_dir.join(format!("{skill}.disabled"));
    std::fs::write(&moved_aside, "disabled aside").unwrap();

    let store = desktop_store(&home, &data_root);
    let id = allocate_id();
    // The `move_back` inverse pre-release builds wrote.
    let inverse = serde_json::json!({
        "op": "move_back",
        "from": moved_aside,
        "to": original,
        "pre_fingerprint": fingerprint_path(&original),
        "post_fingerprint": "absent",
    });
    store
        .record(
            &id,
            &EventDraft {
                kind: "move_aside_disable".to_string(),
                skill: skill.to_string(),
                harness: Some("claude-code".to_string()),
                scope: None,
                project_path: None,
                payload: serde_json::json!({ "from": moved_aside, "to": original }),
                inverse: Some(inverse),
                backup_dir: None,
                restorable: true,
            },
        )
        .unwrap();
    store.finish(&id, EventStatus::Done).unwrap();

    let rows = activity(&store, &home, &data_root, Some(skill));
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].restorable);
    assert!(restore_event_with_runtime(&store, &home, &data_root, &id, true).is_err());
    assert_eq!(std::fs::read(&moved_aside).unwrap(), b"disabled aside");
    assert!(std::fs::symlink_metadata(&original).is_err());
}

// ---------------------------------------------------------------------
// (d) The one-time import of a pre-migration desktop event log runs once:
// a second startup imports nothing twice, and a corrupt legacy file does
// not block startup.
// ---------------------------------------------------------------------

#[test]
fn legacy_event_log_imports_once_and_a_corrupt_legacy_file_does_not_block_startup() {
    let home = unique_temp_dir("undo_legacy_import");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let app_data = home.join("app_data");
    std::fs::create_dir_all(&app_data).unwrap();

    // A pre-migration desktop store, with one event recorded the old way
    // (its own `app_data/events.sqlite3`, before the shared file existed).
    let legacy_path = app_data.join("events.sqlite3");
    {
        let legacy_store = EventStore::open_with_db(&app_data, &legacy_path).unwrap();
        legacy_store
            .record(
                "legacy-event-1",
                &skill_studio_lib::skills::event_store::EventDraft {
                    kind: "repair_remove_link".to_string(),
                    skill: "theta-legacy".to_string(),
                    harness: Some("claude-code".to_string()),
                    scope: Some("global".to_string()),
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: None,
                    backup_dir: None,
                    restorable: false,
                },
            )
            .unwrap();
        legacy_store
            .finish(
                "legacy-event-1",
                skill_studio_lib::skills::event_store::EventStatus::Done,
            )
            .unwrap();
    }

    // First startup: opens the shared db, then imports the legacy file.
    let shared_store = EventStore::open_with_db(&app_data, &history_db_path(&data_root)).unwrap();
    let imported_first = shared_store.import_legacy_events().unwrap();
    assert_eq!(
        imported_first, 1,
        "the legacy event must import exactly once"
    );
    assert!(
        shared_store.get("legacy-event-1").unwrap().is_some(),
        "the imported row must be readable from the shared db"
    );
    assert!(
        !legacy_path.exists(),
        "a successful import must rename the legacy file out of the way"
    );
    assert!(app_data.join("events.sqlite3.migrated").exists());

    // Second startup: the legacy file is gone (renamed already), so nothing
    // imports again and nothing is lost.
    let imported_second = shared_store.import_legacy_events().unwrap();
    assert_eq!(
        imported_second, 0,
        "a second run must not re-import anything"
    );
    assert!(shared_store.get("legacy-event-1").unwrap().is_some());

    // A corrupt legacy file (from a different, fresh app_data) must not
    // block startup: `import_legacy_events` reports an error rather than
    // panicking or leaving the store unusable.
    let corrupt_app_data = home.join("app_data_corrupt");
    std::fs::create_dir_all(&corrupt_app_data).unwrap();
    std::fs::write(
        corrupt_app_data.join("events.sqlite3"),
        b"not a sqlite file",
    )
    .unwrap();
    let corrupt_store =
        EventStore::open_with_db(&corrupt_app_data, &history_db_path(&data_root)).unwrap();
    let corrupt_result = corrupt_store.import_legacy_events();
    assert!(
        corrupt_result.is_err(),
        "a corrupt legacy file must be reported, not silently accepted"
    );
    // The store opened just fine despite the corrupt legacy file - "must not
    // block startup" means the caller (lib.rs) still has a usable store.
    assert!(activity_at(&home, &data_root, &corrupt_store.app_data, 1, None).is_ok());

    std::fs::remove_dir_all(&home).ok();
}

// ---------------------------------------------------------------------
// (e) Startup reconciliation never alters a completed core event.
// ---------------------------------------------------------------------

#[test]
fn startup_reconciliation_leaves_a_completed_core_event_untouched() {
    let home = unique_temp_dir("undo_reconcile_completed");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let skill = "iota-reconcile";
    write_manual_universal_skill(&home, skill);
    mark_skills_sh(&home, skill);

    let rt = runtime_with_fake_spawner(&home, &data_root);
    let deployment_id = resolve_universal_deployment_id(&rt, skill);
    ops::remove(
        &rt,
        &ctx(),
        &skill_studio_core::dto::RemoveRequest { deployment_id },
    )
    .unwrap();

    let store = desktop_store(&home, &data_root);
    let before = activity(&store, &home, &data_root, Some(skill));
    let row_before = before
        .iter()
        .find(|r| r.kind == "remove")
        .expect("the completed remove event must exist");
    assert_eq!(row_before.status, "done");

    let flipped = store
        .reconcile_at_startup(|_| Ok(skill_studio_core::events::PendingRepair::Unknown))
        .unwrap();
    assert!(
        flipped.is_empty(),
        "reconciliation must not touch any completed event"
    );

    let after = store.get(&row_before.id).unwrap().unwrap();
    assert_eq!(
        after.status, "done",
        "a completed core event's status must survive startup reconciliation"
    );

    std::fs::remove_dir_all(&home).ok();
}

// ---------------------------------------------------------------------
// (f) `repair_skill_frontmatter` has two live writers (the desktop's
// `apply_skill_frontmatter_repair` and the core's `ops::fix_skill`) that
// write the same kind string over the same `restore_backup` inverse shape,
// under `backup_dir`s resolved against different roots - dispatch must
// probe which root actually has the row's manifest, not just its kind.
// ---------------------------------------------------------------------

fn write_desktop_frontmatter_repair(home: &Path, store: &EventStore) -> (String, PathBuf, Vec<u8>) {
    let skill = "kappa-repair";
    write_manual_universal_skill(home, skill);
    let skill_md = home
        .join(UNIVERSAL_ROOT_RELATIVE)
        .join(skill)
        .join("SKILL.md");
    let original = std::fs::read(&skill_md).unwrap();

    let event_id = allocate_id();
    let pre_fingerprint = fingerprint_path(&skill_md);
    store
        .backup_paths(&event_id, std::slice::from_ref(&skill_md))
        .unwrap();
    std::fs::write(
        &skill_md,
        b"---\nname: kappa-repair\ndescription: fixed\n---\nBody.\n",
    )
    .unwrap();
    store
        .record(
            &event_id,
            &EventDraft {
                kind: "repair_skill_frontmatter".to_string(),
                skill: skill.to_string(),
                harness: None,
                scope: Some("global".to_string()),
                project_path: None,
                payload: serde_json::json!({}),
                inverse: Some(
                    serde_json::to_value(InverseOp::RestoreBackup {
                        path: skill_md.clone(),
                        pre_fingerprint,
                        post_fingerprint: Some(fingerprint_path(&skill_md)),
                    })
                    .unwrap(),
                ),
                backup_dir: Some(format!("backups/{event_id}")),
                restorable: true,
            },
        )
        .unwrap();
    store.finish(&event_id, EventStatus::Done).unwrap();

    (event_id, skill_md, original)
}

#[test]
fn cli_restores_a_desktop_repair_whose_backup_still_lives_in_app_data() {
    let temporary = tempfile::tempdir().unwrap();
    let home = temporary.path().canonicalize().unwrap();
    let data = home.join(".local/share");
    let platform = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        data.clone()
    };
    let app_data = platform.join("com.skillstudio.app");
    let legacy = EventStore::open(&app_data).unwrap();
    let (event_id, skill_md, original) = write_desktop_frontmatter_repair(&home, &legacy);
    drop(legacy);
    let imported = open_event_store_at(&app_data, &data.join("skill-studio")).unwrap();
    assert!(imported.get(&event_id).unwrap().is_some());
    drop(imported);

    let repaired = std::fs::read(&skill_md).unwrap();
    let restore = |id: &str| {
        let answer = std::process::Command::new(cli_binary::cli_binary_path())
            .env_clear()
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &data)
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .current_dir(&home)
            .args(["restore", "--event-id", id, "--json=full"])
            .output()
            .unwrap();
        assert!(
            answer.status.success(),
            "{}",
            String::from_utf8_lossy(&answer.stdout)
        );
        serde_json::from_slice::<serde_json::Value>(&answer.stdout).unwrap()
    };
    let undone = restore(&event_id);
    assert_eq!(std::fs::read(&skill_md).unwrap(), original);
    let redo_id = undone["data"]["restore_event_id"].as_str().unwrap();
    let root = skill_md.parent().unwrap();
    let moved = root.with_file_name("moved-skill");
    std::fs::rename(root, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, root).unwrap();
    let store = open_event_store_at(&app_data, &data.join("skill-studio")).unwrap();
    let refusal =
        restore_event_with_runtime(&store, &home, &data.join("skill-studio"), redo_id, false)
            .unwrap_err();
    let refusal: serde_json::Value = serde_json::from_str(&refusal).unwrap();
    assert_eq!(refusal["code"], "drift_conflict");
    assert_eq!(refusal["force_restorable"], false);
    assert_eq!(std::fs::read(&skill_md).unwrap(), original);
    drop(store);
    std::fs::remove_file(root).unwrap();
    std::fs::rename(&moved, root).unwrap();
    // An independent desktop upgrade cannot invalidate the shared redo backup.
    std::fs::write(app_data.join("schema_version"), b"999\n").unwrap();
    restore(redo_id);
    assert_eq!(std::fs::read(&skill_md).unwrap(), repaired);
    assert!(app_data
        .join("backups")
        .join(event_id)
        .join("manifest.json")
        .is_file());
}

/// A broken link the desktop removed, in the row shape older desktops
/// wrote (harness as its display label), undoes from the CLI. Before the
/// core owned link Undo, the CLI listed the row and then refused it.
#[test]
fn cli_undoes_a_link_removal_the_desktop_wrote() {
    let temporary = tempfile::tempdir().unwrap();
    let home = temporary.path().canonicalize().unwrap();
    let data = home.join(".local/share");
    let skill = "lambda-link";
    write_manual_universal_skill(&home, skill);
    let claude_dir = home.join(CLAUDE_ROOT_RELATIVE);
    std::fs::create_dir_all(&claude_dir).unwrap();
    let link = claude_dir.join(skill);
    let target = home.join(UNIVERSAL_ROOT_RELATIVE).join(skill);
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let store = open_event_store_at(&home.join("app_data"), &data.join("skill-studio")).unwrap();
    let event_id = repair_remove_link(&store, &link, skill, "Claude Code").unwrap();
    drop(store);

    let answer = std::process::Command::new(cli_binary::cli_binary_path())
        .env_clear()
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &data)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .current_dir(&home)
        .args(["restore", "--event-id", &event_id, "--json=full"])
        .output()
        .unwrap();
    assert!(
        answer.status.success(),
        "{}",
        String::from_utf8_lossy(&answer.stdout)
    );
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
}

/// An older desktop's "convert the folder, then turn one skill off": the
/// CLI undoes the turn-off, then the conversion, and the agent folder is
/// the original whole-folder link again.
#[test]
fn cli_undoes_a_conversion_and_turn_off_the_desktop_wrote() {
    let temporary = tempfile::tempdir().unwrap();
    let home = temporary.path().canonicalize().unwrap();
    let data = home.join(".local/share");
    for skill in ["mu-one", "mu-two"] {
        write_manual_universal_skill(&home, skill);
    }
    let root = home.join(CLAUDE_ROOT_RELATIVE);
    std::fs::create_dir_all(root.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", &root).unwrap();
    let store = open_event_store_at(&home.join("app_data"), &data.join("skill-studio")).unwrap();
    let (conversion, turn_off) =
        record_legacy_conversion_and_turn_off(&store, &root, "mu-one", "claude-code").unwrap();
    drop(store);
    let restore = |id: &str| {
        let answer = std::process::Command::new(cli_binary::cli_binary_path())
            .env_clear()
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &data)
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .current_dir(&home)
            .args(["restore", "--event-id", id, "--json=full"])
            .output()
            .unwrap();
        assert!(
            answer.status.success(),
            "{}",
            String::from_utf8_lossy(&answer.stdout)
        );
    };

    restore(&turn_off);
    assert!(root.join("mu-one/SKILL.md").exists());
    restore(&conversion);
    assert_eq!(
        std::fs::read_link(&root).unwrap(),
        PathBuf::from("../.agents/skills")
    );
}

/// An independent copy an older desktop made, in the row shape it wrote
/// (harness as its display label): the CLI undoes it, so the agent reads
/// the shared skill through its link again and the copy's ownership entry
/// is gone. Before the core owned these rows, the CLI refused the Undo.
#[test]
fn cli_undoes_an_independent_copy_the_desktop_wrote() {
    let temporary = tempfile::tempdir().unwrap();
    let home = temporary.path().canonicalize().unwrap();
    let data = home.join(".local/share");
    let skill = "nu-copy";
    write_manual_universal_skill(&home, skill);
    let claude_dir = home.join(CLAUDE_ROOT_RELATIVE);
    std::fs::create_dir_all(&claude_dir).unwrap();
    let link = claude_dir.join(skill);
    std::os::unix::fs::symlink("../../.agents/skills/nu-copy", &link).unwrap();
    let store = open_event_store_at(&home.join("app_data"), &data.join("skill-studio")).unwrap();
    let event_id =
        record_legacy_independent_copy(&store, &home, &link, skill, "Claude Code", "claude-code")
            .unwrap();
    drop(store);
    assert!(std::fs::symlink_metadata(&link).unwrap().is_dir());

    let answer = std::process::Command::new(cli_binary::cli_binary_path())
        .env_clear()
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &data)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .current_dir(&home)
        .args(["restore", "--event-id", &event_id, "--json=full"])
        .output()
        .unwrap();
    assert!(
        answer.status.success(),
        "{}",
        String::from_utf8_lossy(&answer.stdout)
    );
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        PathBuf::from("../../.agents/skills/nu-copy")
    );
    let registry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join(".agents/skill-studio.json")).unwrap())
            .unwrap();
    assert_eq!(
        registry["copies"].as_object().map(serde_json::Map::len),
        Some(0)
    );
}

#[test]
fn a_desktop_written_frontmatter_repair_undoes_through_the_desktop_and_restores_skill_md() {
    let home = unique_temp_dir("undo_desktop_frontmatter_repair");
    let data_root = data_root_for(&home);
    let store = desktop_store(&home, &data_root);
    let (event_id, skill_md, original) = write_desktop_frontmatter_repair(&home, &store);

    restore_event_with_runtime(&store, &home, &data_root, &event_id, false).unwrap();
    assert_eq!(
        std::fs::read(&skill_md).unwrap(),
        original,
        "undo of a desktop-written repair must restore SKILL.md from the desktop's own backup"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// The Mac app gets its new history folder from a login shell. Run it in
/// a fresh process so neither HOME nor the cached shell answer can escape.
#[cfg(target_os = "macos")]
#[test]
fn activity_retries_an_older_change_and_can_redo_it() {
    use std::os::unix::fs::PermissionsExt;

    use skill_studio_core::frontmatter::InvocationPolicy;
    use skill_studio_core::listing_visibility::{listing, ListingRequest};
    use skill_studio_core::ops_invocation::{invocation, InvocationRequest};
    use skill_studio_core::review::{review, review_dates, ReviewRequest};

    if let Ok(id) = std::env::var("TEST_PREVIOUS_CHANGE") {
        let home = std::env::current_dir().unwrap();
        assert_eq!(dirs::home_dir().unwrap(), home);
        skill_studio_host::fill_folder_variables_from_login_shell();
        let root = skill_studio_host::data_root(&home);
        assert_eq!(root, home.join("new/skill-studio"));
        let current = open_event_store_at(&home.join("app_data"), &root).unwrap();
        let rows = || activity(&current, &home, &root, None);
        assert!(rows().iter().any(|row| row.id == id && row.restorable));
        restore_event_with_runtime(&current, &home, &root, &id, false).unwrap();
        assert!(!rows().iter().any(|row| row.id == id && row.restorable));
        assert!(current.get(&id).unwrap().is_none());
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    std::fs::write(home.join(".zshenv"), "export XDG_DATA_HOME=$HOME/new\n").unwrap();
    let previous = desktop_store(&home, &skill_studio_host::default_data_root(&home));
    let (id, file, original) = write_desktop_frontmatter_repair(&home, &previous);
    let repaired = std::fs::read(&file).unwrap();
    let try_apply = |id: &str| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/zsh")
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .env("TEST_PREVIOUS_CHANGE", id)
            .current_dir(&home)
            .args(["--exact", std::thread::current().name().unwrap()])
            .status()
            .unwrap()
            .success()
    };
    let apply = |id: &str| assert!(try_apply(id));
    let restore = |id: &str| {
        apply(id);
        previous.get(id).unwrap().unwrap().reverted_by.unwrap()
    };
    // Replay a crash after the write but before the final status update.
    let interrupt = |first: &str| {
        previous
            .conn
            .execute("UPDATE events SET status='pending' WHERE id=?1", [first])
            .unwrap();
    };
    let first = restore(&id);
    assert_eq!(std::fs::read(&file).unwrap(), original);
    interrupt(&first);
    let retry = restore(&id);
    assert_eq!(std::fs::read(&file).unwrap(), original);
    assert_eq!(
        previous.get(&retry).unwrap().unwrap().backup_dir,
        Some(format!("backups/{first}"))
    );
    restore(&retry);
    assert_eq!(std::fs::read(&file).unwrap(), repaired);

    let name = "older-removal";
    write_manual_universal_skill(&home, name);
    mark_skills_sh(&home, name);
    let folder = home.join(UNIVERSAL_ROOT_RELATIVE).join(name);
    let link = home.join(CLAUDE_ROOT_RELATIVE).join(name);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    let rt = runtime_with_fake_spawner(&home, &skill_studio_host::default_data_root(&home));
    let deployment = resolve_universal_deployment_id(&rt, name);
    let lock: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join(".agents/.skill-lock.json")).unwrap())
            .unwrap();
    // Keep the real backup and use the payload and inverse from v0.5.6.
    let payload = serde_json::json!({
        "deployment_id": deployment.as_str(), "owner_kind": "skills_sh",
        "from": folder, "to": null, "links": [link],
    });
    let inverse = serde_json::json!({
        "op": "restore_backup", "path": folder,
        "pre_fingerprint": fingerprint_path(&folder), "post_fingerprint": "absent",
        "links": [{"path": link, "target": folder}],
        "lock_entry": {"skill": name, "value": lock["skills"][name]},
    });
    let removal = ops::remove(
        &rt,
        &ctx(),
        &skill_studio_core::dto::RemoveRequest {
            deployment_id: deployment,
        },
    )
    .unwrap()
    .event_id
    .0;
    previous
        .conn
        .execute(
            "UPDATE events SET scope='global', project_path=NULL, harness=NULL,
             payload=?1, inverse=?2 WHERE id=?3",
            [payload.to_string(), inverse.to_string(), removal.clone()],
        )
        .unwrap();
    let first = restore(&removal);
    interrupt(&first);
    let retry = restore(&removal);
    assert_eq!(std::fs::read_link(&link).unwrap(), folder);
    assert!(folder.join("SKILL.md").exists() && lock_has_skill(&home, name));
    restore(&retry);
    assert!(!folder.exists() && !link.is_symlink() && !lock_has_skill(&home, name));

    // A v0.5.6 pack update kept both versions of the lock row and a folder
    // backup in the core history. Redo must retain the updated version too.
    let name = "older-update";
    let history =
        EventStore::open(&skill_studio_host::default_data_root(&home).join("history")).unwrap();
    let lock = home.join(".agents/.skill-lock.json");
    let read_lock_at = |lock: &Path| {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(lock).unwrap()).unwrap()
    };
    let read_lock = || read_lock_at(&lock);
    let older_update = |project: Option<&Path>| {
        let base = project.unwrap_or(&home);
        let update = allocate_id();
        write_manual_universal_skill(base, name);
        let folder = base.join(UNIVERSAL_ROOT_RELATIVE).join(name);
        let file = folder.join("SKILL.md");
        let original = std::fs::read(&file).unwrap();
        let pre = fingerprint_path(&folder);
        history
            .backup_paths(&update, std::slice::from_ref(&folder))
            .unwrap();
        let (scope, lock, version, hash) = if project.is_some() {
            let lock = base.join("skills-lock.json");
            let row = serde_json::json!({
                "source": "owner/pack", "sourceType": "github", "computedHash": "old",
            });
            let doc = serde_json::json!({"version": 1, "skills": {name: row}});
            std::fs::write(&lock, doc.to_string()).unwrap();
            ("project", lock, 1, "computedHash")
        } else {
            mark_skills_sh(&home, name);
            ("global", lock.clone(), 3, "skillFolderHash")
        };
        let before = read_lock_at(&lock);
        let mut after = before.clone();
        after["skills"][name][hash] = "updated".into();
        std::fs::write(&lock, after.to_string()).unwrap();
        std::fs::write(&file, "Updated skill").unwrap();
        history
            .record(
                &update,
                &EventDraft {
                    kind: "update".into(),
                    skill: name.into(),
                    harness: None,
                    scope: Some(scope.into()),
                    project_path: project.map(|p| p.to_string_lossy().into_owned()),
                    payload: serde_json::json!({
                        "method": "skills_sh", "destination": folder,
                        "source": before["skills"][name]["source"],
                    }),
                    inverse: Some(serde_json::json!({
                        "op": "restore_backup", "path": folder,
                        "pre_fingerprint": pre, "post_fingerprint": fingerprint_path(&folder),
                        "lock_row_undo": {
                            "path": lock, "skill": name, "version": version,
                            "previous": before["skills"][name], "expected": after["skills"][name],
                        },
                    })),
                    backup_dir: Some(format!("backups/{update}")),
                    restorable: true,
                },
            )
            .unwrap();
        history.finish(&update, EventStatus::Done).unwrap();
        let undone = restore(&update);
        assert_eq!(std::fs::read(&file).unwrap(), original);
        assert_eq!(read_lock_at(&lock)["skills"][name], before["skills"][name]);
        restore(&undone);
        assert_eq!(std::fs::read(&file).unwrap(), b"Updated skill");
        assert_eq!(read_lock_at(&lock)["skills"][name], after["skills"][name]);
    };
    older_update(None);

    // The v0.5.4–0.5.6 split updater saved one registration per changed copy.
    let name = "older-split-update";
    write_manual_universal_skill(&home, name);
    mark_skills_sh(&home, name);
    let old_root = skill_studio_host::default_data_root(&home);
    let split_rt = build_runtime_for_projects_at(&home, &old_root, vec![], &[]).unwrap();
    let shared = home.join(UNIVERSAL_ROOT_RELATIVE).join(name);
    let claude = home.join(CLAUDE_ROOT_RELATIVE).join(name);
    let codex = home.join(".codex/skills").join(name);
    let target = format!("../../.agents/skills/{name}");
    std::os::unix::fs::symlink(&target, &claude).unwrap();
    let original = std::fs::read(shared.join("SKILL.md")).unwrap();
    let pre = fingerprint_path(&shared);
    let split = ops::split(
        &split_rt,
        &ctx(),
        &skill_studio_core::dto::SplitRequest {
            deployment_id: resolve_universal_deployment_id(&split_rt, name),
            harnesses: ["claude-code", "codex"]
                .map(|id| skill_studio_core::identity::AgentId::parse(id).unwrap())
                .into(),
        },
    )
    .unwrap();
    // Keep the real backup with the 0.5.6 record. One copy occupies a former link.
    let inverse = serde_json::json!({
        "op": "restore_backup", "path": shared, "pre_fingerprint": pre, "post_fingerprint": "absent",
        "links": [{"path": claude, "target": target}],
        "remove_copies": [
            {"path": claude, "fingerprint": fingerprint_path(&claude)},
            {"path": codex, "fingerprint": fingerprint_path(&codex)},
        ],
    });
    previous
        .conn
        .execute(
            "UPDATE events SET inverse=?1 WHERE id=?2",
            [inverse.to_string(), split.event_id.0.clone()],
        )
        .unwrap();
    let first = restore(&split.event_id.0);
    assert_eq!(std::fs::read_link(&claude).unwrap(), Path::new(&target));
    assert_eq!(std::fs::read(shared.join("SKILL.md")).unwrap(), original);
    assert!(!codex.exists());
    interrupt(&first);
    restore(&restore(&split.event_id.0));
    assert!(!shared.exists() && !claude.is_symlink());
    for copy in [&claude, &codex] {
        assert_eq!(std::fs::read(copy.join("SKILL.md")).unwrap(), original);
    }

    let copies = ops::update_split_copies(
        &split_rt,
        &ctx(),
        &skill_studio_core::SplitCopiesUpdate {
            skill: SkillName(name.into()),
            scope: RootScope::Global,
            files: vec![InstallFile {
                relative_path: "SKILL.md".into(),
                contents: b"New version".to_vec(),
                mode: None,
            }],
            lock_folder_hash: Some("new-tree".into()),
        },
    )
    .unwrap()
    .updated;
    assert_eq!(copies.len(), 2);
    let update = activity(&previous, &home, &old_root, Some(name)).remove(0);
    let undone = restore(&update.id);
    for copy in &copies {
        assert_eq!(std::fs::read(copy.join("SKILL.md")).unwrap(), original);
    }
    assert_eq!(read_lock()["skills"][name]["skillFolderHash"], "deadbeef");
    restore(&undone);
    for copy in copies {
        assert_eq!(
            std::fs::read(copy.join("SKILL.md")).unwrap(),
            b"New version"
        );
    }
    assert_eq!(read_lock()["skills"][name]["skillFolderHash"], "new-tree");

    // A v0.5.6 pack Add stored a link fingerprint alongside the new folder.
    // Retrying after both went away must keep the link text for Redo.
    let saved_choice = ["preferred_method", "preferred_harnesses"]
        .map(|key| serde_json::json!({"root": home, "key": key, "id": null, "previous": null}));
    for (name, preferences) in [
        ("older-pack-add", serde_json::json!([])),
        (
            "older-pack-add-with-agents",
            serde_json::json!(saved_choice),
        ),
    ] {
        let add = allocate_id();
        let folder = home.join(UNIVERSAL_ROOT_RELATIVE).join(name);
        let link = home.join(CLAUDE_ROOT_RELATIVE).join(name);
        let target = format!("../../.agents/skills/{name}");
        history
            .backup_paths(&add, &[folder.clone(), link.clone()])
            .unwrap();
        write_manual_universal_skill(&home, name);
        mark_skills_sh(&home, name);
        let installed = read_lock()["skills"][name].clone();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        history
            .record(
                &add,
                &EventDraft {
                    kind: "install".into(),
                    skill: name.into(),
                    harness: None,
                    scope: Some("global".into()),
                    project_path: None,
                    payload: serde_json::json!({
                        "method": "skills_sh", "destination": folder, "source": installed["source"],
                        "harnesses": ["universal", "claude-code"], "link_mode": "link",
                    }),
                    inverse: Some(serde_json::json!({
                        "op": "restore_backup", "path": folder,
                        "pre_fingerprint": "absent", "post_fingerprint": fingerprint_path(&folder),
                        "remove_copies": [{"path": link, "fingerprint": fingerprint_path(&link)}],
                        "registry_undo": preferences,
                        "installer_origin": {
                            "source": installed["source"], "url": installed["sourceUrl"],
                            "path": null, "ref": null,
                        },
                        "lock_row_undo": {
                            "path": lock, "skill": name, "version": 3,
                            "previous": null, "expected": installed,
                        },
                    })),
                    backup_dir: Some(format!("backups/{add}")),
                    restorable: true,
                },
            )
            .unwrap();
        history.finish(&add, EventStatus::Done).unwrap();
        // The person chose other agents after the Add. Undo and Redo keep that choice.
        let registry = home.join(".agents/skill-studio.json");
        let mut chosen = read_lock_at(&registry);
        chosen["preferred_harnesses"] = serde_json::json!(["pi"]);
        std::fs::write(&registry, chosen.to_string()).unwrap();
        let choice_kept = || {
            assert_eq!(
                read_lock_at(&registry)["preferred_harnesses"],
                chosen["preferred_harnesses"]
            );
        };
        let first = restore(&add);
        assert!(!folder.exists() && !link.is_symlink() && !lock_has_skill(&home, name));
        choice_kept();
        interrupt(&first);
        restore(&restore(&add));
        assert_eq!(std::fs::read_link(&link).unwrap(), Path::new(&target));
        assert!(link.join("SKILL.md").is_file());
        assert_eq!(read_lock()["skills"][name], installed);
        choice_kept();
    }

    // Restoring the file from before the first date would lose the second.
    let set_date = |skill: &str, date: &str| {
        write_manual_universal_skill(&home, skill);
        review(
            &rt,
            &ctx(),
            &ReviewRequest {
                skill: skill.into(),
                date: Some(date.into()),
            },
        )
        .unwrap()
        .event_id
        .unwrap()
        .0
    };
    let change = set_date("alpha", "2031-04-01");
    set_date("beta", "2031-05-01");
    let dates = || review_dates(&rt, &ctx()).unwrap();
    let both = dates();
    let first = restore(&change);
    let remaining = dates();
    assert!(!remaining.contains_key("alpha"));
    assert_eq!(remaining["beta"], both["beta"]);
    interrupt(&first);
    let retry = restore(&change);
    restore(&retry);
    assert_eq!(dates(), both);

    let skill = home.join(UNIVERSAL_ROOT_RELATIVE).join("alpha");
    let header = skill.join("SKILL.md");
    let policy = skill.join("agents/openai.yaml");
    let original = std::fs::read(&header).unwrap();
    let edit = invocation(
        &rt,
        &ctx(),
        &InvocationRequest {
            skill: Some(SkillName("alpha".into())),
            policy: Some(InvocationPolicy::UserOnly),
            deployment_id: None,
        },
    )
    .unwrap();
    let change = &edit.event_ids[0].0;
    // 0.5.4 recorded the scope in the deployment ID alone.
    previous
        .conn
        .execute("UPDATE events SET scope=NULL WHERE id=?1", [change])
        .unwrap();
    let manual = std::fs::read(&header).unwrap();
    let yaml = std::fs::read(&policy).unwrap();
    let first = restore(change);
    assert_eq!(std::fs::read(&header).unwrap(), original);
    assert!(!policy.exists());
    // A stop between the writes left the old header and the new policy.
    interrupt(&first);
    std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
    std::fs::write(&policy, &yaml).unwrap();
    let retry = restore(change);
    assert!(!policy.exists());
    restore(&retry);
    assert_eq!(std::fs::read(&header).unwrap(), manual);
    assert_eq!(std::fs::read(policy).unwrap(), yaml);

    // `~/.agents` can be a link into a dotfiles folder. The invocation record
    // names the file there, the date record the path through the link.
    let agents = home.join(".agents");
    let dotfiles = home.join("dotfiles");
    std::fs::rename(&agents, &dotfiles).unwrap();
    std::os::unix::fs::symlink("dotfiles", &agents).unwrap();
    let date = set_date("alpha", "2031-06-01");
    restore(&date);
    assert_eq!(dates(), both);
    let before = std::fs::read(&header).unwrap();
    let edit = invocation(
        &rt,
        &ctx(),
        &InvocationRequest {
            skill: Some(SkillName("alpha".into())),
            policy: Some(InvocationPolicy::UserOnly),
            deployment_id: None,
        },
    )
    .unwrap();
    let edited = std::fs::read(&header).unwrap();
    assert_ne!(edited, before);
    let undo = restore(&edit.event_ids[0].0);
    assert_eq!(std::fs::read(&header).unwrap(), before);
    restore(&undo);
    assert_eq!(std::fs::read(&header).unwrap(), edited);
    // A link made after the change could lead to another copy.
    let change = set_date("alpha", "2031-07-01");
    std::fs::remove_file(&agents).unwrap();
    std::os::unix::fs::symlink("dotfiles", &agents).unwrap();
    assert!(!try_apply(&change));
    std::fs::remove_file(&agents).unwrap();
    std::fs::rename(&dotfiles, &agents).unwrap();

    // A project's changes come back too, while the app still finds the project.
    let project = home.join("app");
    parkable_skill(&project, "gamma");
    let codex = home.join(".codex/config.toml");
    std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
    let known = format!("[projects.{project:?}]\ntrust_level = \"trusted\"\n");
    std::fs::write(&codex, &known).unwrap();
    let project_rt = build_runtime_for_projects_at(
        &home,
        &skill_studio_host::default_data_root(&home),
        Vec::new(),
        std::slice::from_ref(&project),
    )
    .unwrap();
    let header = project.join(UNIVERSAL_ROOT_RELATIVE).join("gamma/SKILL.md");
    let before = std::fs::read(&header).unwrap();
    let edit = invocation(
        &project_rt,
        &ctx(),
        &InvocationRequest {
            skill: Some(SkillName("gamma".into())),
            policy: Some(InvocationPolicy::UserOnly),
            deployment_id: None,
        },
    )
    .unwrap();
    let edited = std::fs::read(&header).unwrap();
    let undo = restore(&edit.event_ids[0].0);
    assert_eq!(std::fs::read(&header).unwrap(), before);
    restore(&undo);
    assert_eq!(std::fs::read(&header).unwrap(), edited);
    older_update(Some(&project));
    let parked = skill_studio_core::ops::park(
        &project_rt,
        &ctx(),
        &skill_studio_core::dto::ParkRequest {
            deployment_id: resolve_universal_deployment_id(&project_rt, "gamma"),
        },
    )
    .unwrap();
    let park = parked.event_id.unwrap().0;
    std::fs::remove_file(&codex).unwrap();
    assert!(!try_apply(&park));
    std::fs::write(&codex, &known).unwrap();
    apply(&park);
    assert_eq!(std::fs::read(&header).unwrap(), edited);
    assert!(project
        .join(CLAUDE_ROOT_RELATIVE)
        .join("gamma/SKILL.md")
        .is_file());
    // Releases up to 0.5.6 turned a project skill off for one agent with a
    // Split and a Park of that agent's copy. The Split's row covers both.
    let agents =
        ["claude-code", "pi"].map(|id| skill_studio_core::identity::AgentId::parse(id).unwrap());
    let split = ops::split(
        &project_rt,
        &ctx(),
        &skill_studio_core::dto::SplitRequest {
            deployment_id: resolve_universal_deployment_id(&project_rt, "gamma"),
            harnesses: agents.into(),
        },
    )
    .unwrap();
    let own = project.join(".pi/skills/gamma");
    let scan = ops::scan(&project_rt, &ctx(), &Default::default()).unwrap();
    let copy = scan
        .skills
        .iter()
        .flat_map(|skill| &skill.deployments)
        .find(|copy| copy.path == own)
        .unwrap();
    let request = skill_studio_core::dto::ParkRequest {
        deployment_id: copy.id.clone(),
    };
    let park = ops::park(&project_rt, &ctx(), &request).unwrap();
    let parked = park.parked_path;
    let note = parked.parent().unwrap().join(".origin/gamma");
    let row = previous.get(&split.event_id.0).unwrap().unwrap();
    let mut payload = row.payload;
    payload["agent_off"] = serde_json::json!({"agent": "pi", "parked_to": parked});
    let mut inverse = row.inverse.unwrap();
    for path in [&parked, &note] {
        inverse["remove_copies"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"path": path, "fingerprint": fingerprint_path(path)}));
    }
    previous
        .conn
        .execute(
            "UPDATE events SET harness='pi', payload=?1, inverse=?2 WHERE id=?3",
            [
                payload.to_string(),
                inverse.to_string(),
                split.event_id.0.clone(),
            ],
        )
        .unwrap();
    let undo = restore(&split.event_id.0);
    assert_eq!(std::fs::read(&header).unwrap(), edited);
    assert!(!parked.exists() && !note.exists());
    restore(&undo);
    assert_eq!(std::fs::read(parked.join("SKILL.md")).unwrap(), edited);
    assert!(note.exists() && !own.exists() && !header.exists());
    std::fs::remove_file(&codex).unwrap();

    // Undo of a first listing limit removes the file. Redo must recreate
    // it with the same private permissions as the settings editor.
    let settings = home.join(".claude/settings.json");
    let revision = listing(&rt, &ctx(), &ListingRequest::default())
        .unwrap()
        .listings
        .into_iter()
        .find(|row| row.harness.as_str() == "claude-code")
        .unwrap()
        .setting
        .unwrap()
        .edit_revision
        .unwrap();
    let limit = skill_studio_core::listing_setting_edit::save(
        &rt,
        &ctx(),
        None,
        "skillListingBudgetFraction",
        Some("0.025"),
        &revision,
    )
    .unwrap()
    .unwrap();
    let saved = std::fs::read(&settings).unwrap();
    let undo = restore(&limit.0);
    assert!(!settings.exists());
    restore(&undo);
    assert_eq!(std::fs::read(&settings).unwrap(), saved);
    assert_eq!(
        settings.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );

    // A move keeps the live copy, including edits made while it was parked.
    let name = "older-park";
    write_manual_universal_skill(&home, name);
    let folder = home.join(UNIVERSAL_ROOT_RELATIVE).join(name);
    let link = home.join(CLAUDE_ROOT_RELATIVE).join(name);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    let target = format!("../../.agents/skills/{name}");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let parked = skill_studio_core::ops::park(
        &rt,
        &ctx(),
        &skill_studio_core::dto::ParkRequest {
            deployment_id: resolve_universal_deployment_id(&rt, name),
        },
    )
    .unwrap();
    let extra = parked.parked_path.join("notes");
    std::fs::write(&extra, "keep me").unwrap();
    let undo = restore(&parked.event_id.unwrap().0);
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new(&target));
    assert_eq!(
        std::fs::read_to_string(link.join("notes")).unwrap(),
        "keep me"
    );
    apply(&undo);
    assert!(!link.is_symlink() && !folder.exists());
    assert_eq!(std::fs::read_to_string(extra).unwrap(), "keep me");

    // An older desktop saved the broken link itself, without a backup folder.
    let name = "removed-broken-link";
    let link = home.join(CLAUDE_ROOT_RELATIVE).join(name);
    let target = format!("../../.agents/skills/{name}");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let removed = repair_remove_link(&previous, &link, name, "claude-code").unwrap();
    let undo = restore(&removed);
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new(&target));
    restore(&undo);
    assert!(!link.is_symlink());

    // Released switches saved the previous choice. The model and the other
    // skill were edited later, after the settings journal expired.
    let name = "older-switch";
    parkable_skill(&home, name);
    let off = allocate_id();
    history
        .record(
            &off,
            &EventDraft {
                kind: "agent_switch_off".into(),
                skill: name.into(),
                harness: Some("claude-code".into()),
                scope: Some("global".into()),
                project_path: None,
                payload: serde_json::json!({
                    "file": settings,
                    "skill_md": home.join(UNIVERSAL_ROOT_RELATIVE).join(name).join("SKILL.md"),
                    "before": "name-only",
                }),
                inverse: None,
                backup_dir: None,
                restorable: true,
            },
        )
        .unwrap();
    history.finish(&off, EventStatus::Done).unwrap();
    let choices = |value: &str| {
        serde_json::json!({
            "model": "opus", "skillOverrides": {"other": "off", (name): value}
        })
    };
    std::fs::write(&settings, choices("off").to_string()).unwrap();
    let read =
        || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&settings).unwrap()).unwrap();
    apply(&off);
    assert_eq!(read(), choices("name-only"));
    let events = activity(
        &previous,
        &home,
        &skill_studio_host::default_data_root(&home),
        Some(name),
    );
    apply(&events[0].id);
    assert_eq!(read(), choices("off"));

    // The old desktop saved the link and ownership entry on the copy
    // event itself. Undo puts the link back and releases just this copy.
    let name = "older-independent";
    parkable_skill(&home, name);
    let link = home.join(CLAUDE_ROOT_RELATIVE).join(name);
    let target = std::fs::read_link(&link).unwrap();
    let made =
        record_legacy_independent_copy(&previous, &home, &link, name, "Claude Code", "claude-code")
            .unwrap();
    let registry = home.join(".agents/skill-studio.json");
    let copies = || {
        let doc: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&registry).unwrap()).unwrap();
        doc["copies"].as_object().unwrap().clone()
    };
    let mut expected = copies();
    expected.retain(|_, record| record["name"] != name);
    restore(&made);
    assert_eq!(std::fs::read_link(link).unwrap(), target);
    assert_eq!(copies(), expected);

    // After the switch the active folder maintains these links. Its
    // choice must survive the next launch in both directions.
    let name = "older-turned-off";
    write_manual_universal_skill(&home, name);
    let root = home.join(".cursor/skills");
    std::fs::create_dir_all(root.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", &root).unwrap();
    let (converted, off) =
        record_legacy_conversion_and_turn_off(&previous, &root, name, "cursor").unwrap();
    let current = desktop_store(&home, &home.join("new/skill-studio"));
    let on = restore(&off);
    assert_eq!(
        std::fs::read_link(root.join(name)).unwrap(),
        PathBuf::from(format!("../../.agents/skills/{name}"))
    );
    assert!(current.materialized_disabled(&root).unwrap().is_empty());
    let off_again = restore(&on);
    assert!(!root.join(name).is_symlink());
    assert_eq!(current.materialized_disabled(&root).unwrap(), [name]);

    // Once every skill is on, restore the original whole-folder link.
    apply(&off_again);
    let undone = restore(&converted);
    assert_eq!(
        std::fs::read_link(&root).unwrap(),
        Path::new("../.agents/skills")
    );
    assert!(current.materialized_root(&root).unwrap().is_none());
    assert!(previous.materialized_root(&root).unwrap().is_none());
    assert!(previous.get(&undone).unwrap().unwrap().inverse.is_none());
}

/// An update saves its skill as current in the last check for updates. Undo
/// must offer the update again, and Redo must not, without a new check.
#[test]
fn undo_of_an_update_offers_the_update_again() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let data_root = data_root_for(&home);
    let store = desktop_store(&home, &data_root);
    let history = EventStore::open(&data_root.join("history")).unwrap();
    let (name, lock) = ("updated", home.join(".agents/.skill-lock.json"));
    write_manual_universal_skill(&home, name);
    mark_skills_sh(&home, name);
    let folder = home.join(UNIVERSAL_ROOT_RELATIVE).join(name);
    let mut before: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
    before["skills"][name]["skillPath"] = format!("skills/{name}/SKILL.md").into();
    let mut after = before.clone();
    // Not the revision the check saw: the source moved on before the update.
    after["skills"][name]["skillFolderHash"] = "newer-than-checked".into();

    let id = allocate_id();
    let pre = fingerprint_path(&folder);
    history
        .backup_paths(&id, std::slice::from_ref(&folder))
        .unwrap();
    std::fs::write(folder.join("SKILL.md"), "Updated skill").unwrap();
    std::fs::write(&lock, after.to_string()).unwrap();
    let draft = EventDraft {
        kind: "update".into(),
        skill: name.into(),
        harness: None,
        scope: Some("global".into()),
        project_path: None,
        payload: serde_json::json!({
            "method": "skills_sh", "destination": folder,
            "source": before["skills"][name]["source"],
        }),
        inverse: Some(serde_json::json!({
            "op": "restore_backup", "path": folder,
            "pre_fingerprint": pre, "post_fingerprint": fingerprint_path(&folder),
            "lock_row_undo": {
                "path": lock, "skill": name, "version": 3,
                "previous": before["skills"][name], "expected": after["skills"][name],
            },
        })),
        backup_dir: Some(format!("backups/{id}")),
        restorable: true,
    };
    history.record(&id, &draft).unwrap();
    history.finish(&id, EventStatus::Done).unwrap();

    let saved = skill_update_check::update_check_path(&store.app_data);
    let owner = format!("owner:v1/global/{name}");
    let current = serde_json::json!({
        "version": skill_studio_host::UPDATE_CHECK_VERSION, "gh_status": {"kind": "ok"},
        "owners": {&owner: {
            "installed_commit": "checked", "latest_commit": "checked",
            "checked_at": "2026-01-01T00:00:00Z",
        }},
    });
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    std::fs::write(&saved, current.to_string()).unwrap();
    let offered = || {
        let check = skill_update_check::read_update_check_store(&store.app_data);
        skill_update_check::has_update(&check.owners[&owner])
    };
    assert!(!offered());

    restore_event_with_runtime(&store, &home, &data_root, &id, false).unwrap();
    assert!(offered());
    let undo = store.get(&id).unwrap().unwrap().reverted_by.unwrap();
    restore_event_with_runtime(&store, &home, &data_root, &undo, false).unwrap();
    assert!(!offered());
}

/// A malformed-frontmatter fixture: an unquoted `: ` in `description` is the
/// one repair `propose_colon_scalar_repair` (and so `ops::fix_skill`) applies.
fn write_malformed_frontmatter_skill(home: &Path, skill: &str) {
    let dir = home.join(".claude/skills").join(skill);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {skill}\ndescription: Use this: when needed\n---\nBody.\n"),
    )
    .unwrap();
}

#[test]
fn a_core_written_frontmatter_repair_via_fix_skill_undoes_through_the_core() {
    let home = unique_temp_dir("undo_core_frontmatter_repair");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let skill = "lambda-bad";
    write_malformed_frontmatter_skill(&home, skill);
    let skill_md = home.join(".claude/skills").join(skill).join("SKILL.md");
    let original = std::fs::read(&skill_md).unwrap();

    // The process's own PATH, not a real login-shell probe: this test never
    // spawns `npx`.
    let rt = build_runtime_write_at_with_search_dirs(&home, &data_root, process_path_search_dirs())
        .unwrap();
    let outcome = ops::fix_skill(
        &rt,
        &ctx(),
        &FixSkillRequest {
            skill: SkillName(skill.to_string()),
            deployment_id: None,
        },
    )
    .unwrap();
    let skill_studio_core::dto::FixApplied::FrontmatterRepair { event_id, .. } = outcome
        .applied
        .into_iter()
        .next()
        .expect("fix_skill must have applied the colon-scalar repair");
    assert_ne!(
        std::fs::read(&skill_md).unwrap(),
        original,
        "fix_skill must actually have rewritten SKILL.md"
    );

    let store = desktop_store(&home, &data_root);
    let row = store
        .get(&event_id.0)
        .unwrap()
        .expect("the core's fix_skill event must be visible through the desktop's EventStore");
    assert_eq!(row.kind, "repair_skill_frontmatter");

    restore_event_with_runtime(&store, &home, &data_root, &row.id, false).unwrap();
    assert_eq!(
        std::fs::read(&skill_md).unwrap(),
        original,
        "undo of a core-written repair must restore SKILL.md from the core's own backup"
    );

    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn activity_reveals_the_removed_skill_backup_in_finder() {
    use std::os::unix::fs::PermissionsExt;

    // Only the child sees this HOME and the recorder in place of macOS open.
    if std::env::var_os("TEST_REVEAL_BACKUP").is_none() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let open = home.join("open");
        std::fs::write(
            &open,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$HOME/args\"\n",
        )
        .unwrap();
        std::fs::set_permissions(open, std::fs::Permissions::from_mode(0o700)).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &home)
            .env("SHELL", "/bin/zsh")
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .env("TEST_REVEAL_BACKUP", "1")
            .current_dir(&home)
            .args(["--exact", std::thread::current().name().unwrap()])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let home = std::env::current_dir().unwrap();
    assert_eq!(std::env::var_os("PATH").unwrap(), home.as_os_str());
    let data_root = skill_studio_host::default_data_root(&home);
    let skill = "mu-backup-path";
    write_manual_universal_skill(&home, skill);
    mark_skills_sh(&home, skill);

    let rt = runtime_with_fake_spawner(&home, &data_root);
    let deployment_id = resolve_universal_deployment_id(&rt, skill);
    ops::remove(
        &rt,
        &ctx(),
        &skill_studio_core::dto::RemoveRequest { deployment_id },
    )
    .unwrap();

    assert!(!home.join(UNIVERSAL_ROOT_RELATIVE).join(skill).exists());
    let store = desktop_store(&home, &data_root);
    let reveal = |root: &Path| {
        let rows = activity(&store, &home, root, Some(skill));
        let row = rows.iter().find(|r| r.kind == "remove").unwrap();
        let backup = data_root.join("history/backups").join(&row.id);
        assert!(backup.is_dir());
        assert_eq!(row.backup_path.as_deref(), backup.to_str());
        reveal_skill_backup_at(&home, root, &store.app_data, row.id.clone()).unwrap();
        let args = home.join("args");
        assert_eq!(
            std::fs::read_to_string(&args).unwrap(),
            format!("-R\n{}\n", backup.display())
        );
        std::fs::remove_file(args).unwrap();
        (row.id.clone(), backup)
    };
    let (id, backup) = reveal(&data_root);
    #[cfg(target_os = "macos")]
    {
        std::fs::write(home.join(".zshenv"), "export XDG_DATA_HOME=$HOME/new\n").unwrap();
        skill_studio_host::fill_folder_variables_from_login_shell();
        let current = skill_studio_host::data_root(&home);
        assert_eq!(current, home.join("new/skill-studio"));
        reveal(&current);
    }
    // The folder can disappear between listing Activity and clicking Reveal.
    std::fs::rename(backup, home.join("expired")).unwrap();
    assert!(reveal_skill_backup_at(&home, &data_root, &store.app_data, id).is_err());
    assert!(!home.join("args").exists());
}

// ---------------------------------------------------------------------
// (g) `EventStore::list` sorts by `ts DESC, rowid DESC`: an imported legacy
// row gets appended at the end of the table (highest `rowid`) regardless of
// its original `ts`, so `rowid` alone would sort it above events the core
// wrote just now.
// ---------------------------------------------------------------------

#[test]
fn list_orders_an_imported_old_row_below_a_newer_native_row() {
    let home = unique_temp_dir("undo_list_order");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let app_data = home.join("app_data");
    std::fs::create_dir_all(&app_data).unwrap();

    let legacy_path = app_data.join("events.sqlite3");
    {
        let legacy_store = EventStore::open_with_db(&app_data, &legacy_path).unwrap();
        legacy_store
            .record(
                "legacy-old-event",
                &EventDraft {
                    kind: "repair_remove_link".to_string(),
                    skill: "nu-old".to_string(),
                    harness: None,
                    scope: None,
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: None,
                    backup_dir: None,
                    restorable: false,
                },
            )
            .unwrap();
        legacy_store
            .finish("legacy-old-event", EventStatus::Done)
            .unwrap();
        // Force `ts` far in the past - the timestamp `import_legacy_events`
        // carries over unchanged, unlike the `rowid` the shared table
        // reassigns on import.
        legacy_store
            .conn
            .execute(
                "UPDATE events SET ts = '2000-01-01T00:00:00+00:00' WHERE id = ?1",
                rusqlite::params!["legacy-old-event"],
            )
            .unwrap();
    }

    let shared_store = EventStore::open_with_db(&app_data, &history_db_path(&data_root)).unwrap();
    // A native row, written after the import, so it gets both a later `ts`
    // and (via `import_legacy_events` appending) not necessarily a later
    // `rowid` than the about-to-be-imported legacy row.
    shared_store
        .record(
            "native-new-event",
            &EventDraft {
                kind: "repair_remove_link".to_string(),
                skill: "xi-new".to_string(),
                harness: None,
                scope: None,
                project_path: None,
                payload: serde_json::json!({}),
                inverse: None,
                backup_dir: None,
                restorable: false,
            },
        )
        .unwrap();
    shared_store
        .finish("native-new-event", EventStatus::Done)
        .unwrap();
    shared_store.import_legacy_events().unwrap();

    let rows = activity(&shared_store, &home, &data_root, None);
    let native_idx = rows
        .iter()
        .position(|r| r.id == "native-new-event")
        .expect("native row must be listed");
    let legacy_idx = rows
        .iter()
        .position(|r| r.id == "legacy-old-event")
        .expect("imported legacy row must be listed");
    assert!(
        native_idx < legacy_idx,
        "the newer native row must sort above the older imported row, regardless of rowid order"
    );

    std::fs::remove_dir_all(&home).ok();
}

// ---------------------------------------------------------------------
// (h) `lib.rs::open_event_store_at` is the seam that fixed issue #263's
// original bug (opening a desktop-only `events.sqlite3` instead of the
// core's shared history database); this test goes through it, not a
// hand-built `EventStore::open_with_db`, so reverting that seam back to
// `EventStore::open(&app_data)` turns it red - proven by hand while writing
// this test (temporarily changed `open_event_store_at`'s body to
// `skills::event_store::EventStore::open(app_data_dir).ok()`, ignoring
// `data_root`, and re-ran this test: it failed because the core-written
// event was invisible; reverted before committing).
// ---------------------------------------------------------------------

#[test]
fn open_event_store_at_reads_the_shared_core_history_database() {
    let home = unique_temp_dir("undo_open_event_store_seam");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let app_data = home.join("app_data");
    std::fs::create_dir_all(&app_data).unwrap();
    let skill = "omicron-seam";
    write_manual_universal_skill(&home, skill);
    mark_skills_sh(&home, skill);

    let rt = runtime_with_fake_spawner(&home, &data_root);
    let deployment_id = resolve_universal_deployment_id(&rt, skill);
    ops::remove(
        &rt,
        &ctx(),
        &skill_studio_core::dto::RemoveRequest { deployment_id },
    )
    .unwrap();

    let store = open_event_store_at(&app_data, &data_root)
        .expect("open_event_store_at must open successfully");
    let rows = activity(&store, &home, &data_root, Some(skill));
    assert!(
        rows.iter().any(|r| r.kind == "remove"),
        "open_event_store_at must open the same shared database core ops writes through, \
         not a separate desktop-only events.sqlite3"
    );

    std::fs::remove_dir_all(&home).ok();
}

// ---------------------------------------------------------------------
// (i) Legacy import is idempotent under an id collision and safe to retry
// after a failed rename.
// ---------------------------------------------------------------------

#[test]
fn legacy_import_keeps_the_shared_rows_copy_on_an_id_collision() {
    let home = unique_temp_dir("undo_legacy_import_collision");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let app_data = home.join("app_data");
    std::fs::create_dir_all(&app_data).unwrap();

    let legacy_path = app_data.join("events.sqlite3");
    {
        let legacy_store = EventStore::open_with_db(&app_data, &legacy_path).unwrap();
        legacy_store
            .record(
                "colliding-id",
                &EventDraft {
                    kind: "repair_remove_link".to_string(),
                    skill: "pi-legacy".to_string(),
                    harness: None,
                    scope: None,
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: None,
                    backup_dir: None,
                    restorable: false,
                },
            )
            .unwrap();
        legacy_store
            .finish("colliding-id", EventStatus::Done)
            .unwrap();
    }

    // The shared store already has a row with the same id, written natively
    // (e.g. an earlier partial import, or an id somehow reused) - `INSERT OR
    // IGNORE` must keep this one, not overwrite it with the legacy copy.
    let shared_store = EventStore::open_with_db(&app_data, &history_db_path(&data_root)).unwrap();
    shared_store
        .record(
            "colliding-id",
            &EventDraft {
                kind: "install".to_string(),
                skill: "pi-shared".to_string(),
                harness: None,
                scope: None,
                project_path: None,
                payload: serde_json::json!({}),
                inverse: None,
                backup_dir: None,
                restorable: false,
            },
        )
        .unwrap();
    shared_store
        .finish("colliding-id", EventStatus::Done)
        .unwrap();

    shared_store.import_legacy_events().unwrap();
    let row = shared_store.get("colliding-id").unwrap().unwrap();
    assert_eq!(
        row.skill, "pi-shared",
        "INSERT OR IGNORE must keep the shared store's own row over the legacy import"
    );
    assert_eq!(row.kind, "install");

    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn legacy_import_retries_without_duplicates_after_a_failed_rename() {
    let home = unique_temp_dir("undo_legacy_import_rename_retry");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let app_data = home.join("app_data");
    std::fs::create_dir_all(&app_data).unwrap();

    let legacy_path = app_data.join("events.sqlite3");
    {
        let legacy_store = EventStore::open_with_db(&app_data, &legacy_path).unwrap();
        legacy_store
            .record(
                "rho-retry-event",
                &EventDraft {
                    kind: "repair_remove_link".to_string(),
                    skill: "rho-retry".to_string(),
                    harness: None,
                    scope: None,
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: None,
                    backup_dir: None,
                    restorable: false,
                },
            )
            .unwrap();
        legacy_store
            .finish("rho-retry-event", EventStatus::Done)
            .unwrap();
    }

    let shared_store = EventStore::open_with_db(&app_data, &history_db_path(&data_root)).unwrap();

    // Simulate "commit succeeded, rename failed": import once, then put the
    // legacy file straight back (as if the `fs::rename` inside
    // `import_legacy_events` had failed and left the original file in
    // place) rather than where `.migrated` would leave it.
    let imported_first = shared_store.import_legacy_events().unwrap();
    assert_eq!(imported_first, 1);
    std::fs::rename(app_data.join("events.sqlite3.migrated"), &legacy_path).unwrap();

    let imported_second = shared_store.import_legacy_events().unwrap();
    assert_eq!(
        imported_second, 0,
        "retrying after a simulated failed rename must import nothing new"
    );

    let rows = activity(&shared_store, &home, &data_root, Some("rho-retry"));
    assert_eq!(
        rows.len(),
        1,
        "the retried import must not have duplicated the row"
    );

    std::fs::remove_dir_all(&home).ok();
}

// ---------------------------------------------------------------------
// (j) Startup reconciliation flips every `pending` row to `interrupted`,
// not just the first one it finds, and never touches a `done` row.
// ---------------------------------------------------------------------

#[test]
fn reconcile_at_startup_interrupts_every_pending_row_and_leaves_done_rows_alone() {
    let home = unique_temp_dir("undo_reconcile_two_pending");
    std::fs::create_dir_all(&home).unwrap();
    let data_root = data_root_for(&home);
    let store = desktop_store(&home, &data_root);

    for id in ["sigma-pending-1", "sigma-pending-2"] {
        store
            .record(
                id,
                &EventDraft {
                    kind: "repair_remove_link".to_string(),
                    skill: id.to_string(),
                    harness: None,
                    scope: None,
                    project_path: None,
                    payload: serde_json::json!({}),
                    inverse: None,
                    backup_dir: None,
                    restorable: false,
                },
            )
            .unwrap();
        // Left `pending` deliberately - `record` never calls `finish`.
    }
    store
        .record(
            "sigma-done",
            &EventDraft {
                kind: "repair_remove_link".to_string(),
                skill: "sigma-done".to_string(),
                harness: None,
                scope: None,
                project_path: None,
                payload: serde_json::json!({}),
                inverse: None,
                backup_dir: None,
                restorable: false,
            },
        )
        .unwrap();
    store.finish("sigma-done", EventStatus::Done).unwrap();

    let flipped = store
        .reconcile_at_startup(|_| Ok(skill_studio_core::events::PendingRepair::Unknown))
        .unwrap();
    let flipped_ids: Vec<&str> = flipped.iter().map(|r| r.id.as_str()).collect();
    assert!(flipped_ids.contains(&"sigma-pending-1"));
    assert!(flipped_ids.contains(&"sigma-pending-2"));
    assert_eq!(
        store.get("sigma-pending-1").unwrap().unwrap().status,
        "interrupted"
    );
    assert_eq!(
        store.get("sigma-pending-2").unwrap().unwrap().status,
        "interrupted"
    );
    assert_eq!(
        store.get("sigma-done").unwrap().unwrap().status,
        "done",
        "reconcile must not touch an already-completed row"
    );

    std::fs::remove_dir_all(&home).ok();
}

#[cfg(unix)]
fn repair_link_then_undo(home: &Path, root: &Path) {
    use std::fs;
    use std::os::unix::fs::symlink;

    fs::create_dir_all(root).unwrap();
    let source = home.join(UNIVERSAL_ROOT_RELATIVE).join("original-skill");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, b"original skill bytes").unwrap();
    let link = root.join("sample");
    symlink(&source, &link).unwrap();
    let data_root = data_root_for(home);
    let store = desktop_store(home, &data_root);
    repair_remove_link(&store, &link, "sample", "claude-code").unwrap();
    assert!(fs::symlink_metadata(&link).is_err());
    let row = activity(&store, home, &data_root, None).remove(0);
    restore_event_with_runtime(&store, home, &data_root, &row.id, false).unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), source);
    assert_eq!(fs::read(&link).unwrap(), b"original skill bytes");
}

#[cfg(unix)]
#[test]
fn undo_link_removal_through_a_whole_root_link() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let root = home.path().join(CLAUDE_ROOT_RELATIVE);
    let shared = home.path().join(UNIVERSAL_ROOT_RELATIVE);
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir(root.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(shared, &root).unwrap();
    repair_link_then_undo(home.path(), &root);
}

#[cfg(unix)]
#[test]
fn undo_link_removal_through_a_dotfiles_link() {
    for (directory, root) in [
        (".agents", UNIVERSAL_ROOT_RELATIVE),
        (".claude", CLAUDE_ROOT_RELATIVE),
    ] {
        let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let dotfiles = home.path().join("dotfiles");
        std::fs::create_dir(&dotfiles).unwrap();
        std::os::unix::fs::symlink(dotfiles, home.path().join(directory)).unwrap();
        repair_link_then_undo(home.path(), &home.path().join(root));
    }
}

#[cfg(unix)]
#[test]
fn undo_restores_a_per_skill_link() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    repair_link_then_undo(home.path(), &home.path().join(CLAUDE_ROOT_RELATIVE));
}

#[cfg(unix)]
#[test]
fn undo_restores_a_link_in_the_parked_root() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    repair_link_then_undo(home.path(), &home.path().join(".agents/skills-parked"));
}

#[cfg(unix)]
#[test]
fn undo_restores_a_link_in_fork_storage() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let root = skill_studio_core::scope::fork_storage_root(&home.path().join("app_data"));
    repair_link_then_undo(home.path(), &root);
}

#[cfg(unix)]
#[test]
fn undo_restores_a_link_in_a_project_reached_through_a_symlink() {
    use skill_studio_lib::skills::skill_fork_registry::{
        write_fork_registry_with_lease_root, ForkRegistry,
    };
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let project = home.path().join("repo");
    std::fs::create_dir(&project).unwrap();
    let alias = home.path().join("alias");
    std::os::unix::fs::symlink(project, &alias).unwrap();
    let mut registry = ForkRegistry::default();
    registry
        .projects
        .get_or_insert_default()
        .track([alias.clone()]);
    write_fork_registry_with_lease_root(
        home.path(),
        &mut registry,
        &data_root_for(home.path()).join("leases"),
    )
    .unwrap();
    repair_link_then_undo(home.path(), &alias.join(CLAUDE_ROOT_RELATIVE));
}
