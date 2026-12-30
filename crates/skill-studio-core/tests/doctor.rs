// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Unit 5.3: `ops::doctor` must run all six lifecycle invariants from
//! `docs/flows.md` as one
//! whole-scope pass - not one skill at a time like `ops::fix_skill` - and
//! report zero violations on a healthy home. One fixture per invariant,
//! named in the issue; each failure message names the invariant and the
//! offending path so a caller that cannot repair it automatically can
//! still tell the user where to look.

use std::path::Path;
use std::sync::Arc;

use skill_studio_core::dto::DoctorRequest;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime, ScopeFs};
use skill_studio_core::testing::golden::{ctx, scope_for};
use skill_studio_core::testing::{FakeClock, FakeIds, FakeLease, FixtureBuilder, NoHistory};

const HOME: &str = "/home";

fn runtime(fs: Arc<dyn ScopeFs>) -> Runtime {
    runtime_with_projects(fs, Vec::new())
}

fn runtime_with_projects(fs: Arc<dyn ScopeFs>, projects: Vec<std::path::PathBuf>) -> Runtime {
    let ports = Ports {
        fs,
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FakeLease::default()),
        history: Arc::new(NoHistory),
        sink: Arc::new(skill_studio_core::testing::RecordingSink::default()),
        spawner: None,
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),

        telemetry: std::sync::Arc::new(skill_studio_core::ports::NoopTelemetry),

        scan_memo: None,
        codex_reload: None,
    };
    let mut scope = scope_for("doctor", Path::new(HOME));
    scope.projects = skill_studio_core::scope::ProjectSelection::Explicit { paths: projects };
    Runtime::new(&scope, ports).expect("runtime")
}

#[test]
fn doctor_retained_symlink_loop_stays_unfollowed_or_hangs_and_reads_target_children() {
    let root = "/home/.agents/skills-parked";
    let fs = FixtureBuilder::new()
        .dir(root)
        .alias(&format!("{root}/loop"), root)
        .build_fs();
    let mut rt = runtime(Arc::new(fs));
    rt.ports.clock = Arc::new(FakeClock::at(10_000_000_000));
    let report = ops::doctor(&rt, &ctx(), &DoctorRequest::default()).unwrap();
    assert!(
        !report
            .violations
            .iter()
            .any(|v| v.path.to_string_lossy().contains("loop/")),
        "{report:?}"
    );
    assert!(
        rt.ports
            .fs
            .symlink_metadata(Path::new(&format!("{root}/loop")))
            .unwrap()
            .kind
            == skill_studio_core::ports::FileKind::Symlink
    );
}

#[test]
fn doctor_retained_linked_roots_and_ancestors_report_problem_or_walk_external_tree() {
    for linked in [
        "/home/.agents/skills-parked",
        "/home/.agents",
        "/data/forks",
        "/data/skill-studio",
    ] {
        let fs = FixtureBuilder::new()
            .dir("/home")
            .dir("/external")
            .file(
                "/external/old/SKILL.md",
                b"---\nname: old\ndescription: old\n---\n",
            )
            .alias(linked, "/external")
            .build_fs();
        let mut rt = runtime(Arc::new(fs));
        rt.scope.data_root = Some("/data".into());
        rt.ports.clock = Arc::new(FakeClock::at(10_000_000_000));
        let report = ops::doctor(&rt, &ctx(), &DoctorRequest::default()).unwrap();
        assert!(
            report.violations.iter().any(|v| v.path == Path::new(linked)
                && v.severity == skill_studio_core::dto::Severity::Off),
            "{report:?}"
        );
        assert!(
            !report
                .violations
                .iter()
                .any(|v| v.detail.contains("retained entry created")),
            "{report:?}"
        );
    }
}
