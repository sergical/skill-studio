// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr
)]

//! Real-disk tests for `ops::discard`, the fix behind "parked copy left
//! behind" (#388). Each test names the flow, what must hold, and what a
//! failure means.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::dto::{DeploymentDto, DiscardRequest, ScanRequest};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, ProcessSpawner, Runtime, ScopeFs};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, RealProcessSpawner, SqliteHistoryOpener};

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
        tools: None,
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

/// Flow: a Universal entry that is a link to a folder elsewhere; discard it.
/// Expectation: refused, and the link target is untouched. Failure: the delete
/// follows the link and removes the real folder.
#[test]
fn discard_refuses_a_universal_entry_that_is_a_link() {
    let home = unique_temp_dir("discard_universal_link");
    let target = home.join("elsewhere/foo");
    write_skill(&target, "foo");
    let entry = home.join(".agents/skills/foo");
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &entry).unwrap();
    let rt = runtime(&home, &[]);
    let copy = deployments(&rt, "foo")
        .into_iter()
        .find(|d| d.path == entry)
        .unwrap();

    let err = ops::discard(
        &rt,
        &ctx(),
        &DiscardRequest {
            deployment_id: copy.id.clone(),
            keep_deployment_id: copy.id,
        },
    )
    .unwrap_err();

    assert!(err.message.contains("link"), "{}", err.message);
    assert!(
        target.join("SKILL.md").exists(),
        "the link target must stay"
    );
    assert!(entry.is_symlink());
    std::fs::remove_dir_all(&home).ok();
}
