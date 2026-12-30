// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for `ops::park` and `ops::unpark`.
//!
//! Like `repair_and_restore.rs`, these use `skill-studio-host`'s real
//! adapters rather than the in-memory `FixtureFs`, since the mutation runs
//! real renames and symlinks a fake filesystem can't stand in for.

use std::path::Path;
use std::sync::Arc;

use skill_studio_core::dto::{ListEventsRequest, ParkRequest, ScanRequest};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::RootKind;
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";
const CLAUDE_ROOT_RELATIVE: &str = ".claude/skills";

fn runtime_with(home: &Path, fs: Arc<dyn skill_studio_core::ports::ScopeFs>) -> Runtime {
    let history_root = home.join(".history");
    let db_path = history_root.join("events.sqlite3");
    let scope = RuntimeScope::fixture(home);
    let ports = Ports {
        fs,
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

fn runtime_for(home: &Path) -> Runtime {
    runtime_with(home, Arc::new(RealFs::new()))
}

fn universal_deployment_id(rt: &Runtime) -> skill_studio_core::identity::DeploymentId {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    let skill = inventory
        .skills
        .iter()
        .find(|s| s.name.0 == "gamma")
        .unwrap();
    skill
        .deployments
        .iter()
        .find(|d| d.root.kind == RootKind::Universal)
        .unwrap()
        .id
        .clone()
}

/// Flow: the Universal entry is a dev link (`~/.agents/skills/gamma ->
/// ~/src/gamma`) and Claude Code's whole skills folder links to
/// `~/.agents/skills`; the user parks gamma. Expect the park to succeed,
/// the parked entry to still reach `~/src/gamma`, and the Claude folder
/// link to survive. Catches a park that takes `~/.claude/skills/gamma` for
/// a per-skill link and unlinks the Universal entry through it, so the
/// rename then fails half-way.
#[cfg(unix)]
#[test]
fn park_of_a_dev_linked_skill_leaves_a_whole_folder_claude_link_alone() {
    let home = unique_temp_dir("park_whole_folder_dev_link");
    let source = home.join("src/gamma");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        source.join("SKILL.md"),
        b"---\nname: gamma\ndescription: a dev-linked skill\n---\nBody.\n",
    )
    .unwrap();
    let universal_root = home.join(UNIVERSAL_ROOT_RELATIVE);
    std::fs::create_dir_all(&universal_root).unwrap();
    std::os::unix::fs::symlink(&source, universal_root.join("gamma")).unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(&universal_root, home.join(CLAUDE_ROOT_RELATIVE)).unwrap();
    let rt = runtime_for(&home);
    let deployment_id = universal_deployment_id(&rt);

    let outcome = ops::park(&rt, &ctx(), &ParkRequest { deployment_id }).unwrap();

    assert_eq!(
        std::fs::canonicalize(&outcome.parked_path).unwrap(),
        std::fs::canonicalize(&source).unwrap()
    );
    assert!(source.join("SKILL.md").exists());
    assert!(std::fs::symlink_metadata(home.join(CLAUDE_ROOT_RELATIVE))
        .unwrap()
        .file_type()
        .is_symlink());
    let events = ops::list_events(&rt, &ctx(), &ListEventsRequest::default()).unwrap();
    assert_eq!(events[0].status, "done");

    std::fs::remove_dir_all(&home).ok();
}
