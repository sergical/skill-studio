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

use skill_studio_core::doctor::DoctorInvariant;
use skill_studio_core::dto::DoctorRequest;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime, ScopeFs};
use skill_studio_core::testing::golden::{ctx, scope_for};
use skill_studio_core::testing::{FakeClock, FakeIds, FakeLease, FixtureBuilder, NoHistory};

const HOME: &str = "/home";

fn skill_md(name: &str) -> Vec<u8> {
    format!("---\nname: {name}\ndescription: fixture skill for the doctor pass.\n---\nBody.\n")
        .into_bytes()
}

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
fn doctor_warns_for_old_unreferenced_entries_and_preserves_active_parked_and_fork_bases_or_deletes_data(
) {
    use skill_studio_core::ports::Clock;
    let clock = Arc::new(FakeClock::at(90 * 24 * 60 * 60 * 1000));
    let now = clock.now();
    let old =
        now - chrono::Duration::days(skill_studio_core::doctor::RETAINED_ENTRY_MAX_AGE_DAYS + 1);
    let young = now - chrono::Duration::days(1);
    let trash = "/home/.agents/skills-trash/old";
    let fresh = "/home/.agents/skills-trash/fresh";
    let quarantine = "/home/.agents/skills/.skill-studio-quarantine/old";
    let parked = "/home/.agents/skills-parked/held";
    let fork = "/home/.history/data/skill-studio/forks/forked/base";
    let orphan = "/home/.history/data/skill-studio/forks/orphan/base";
    let registry = serde_json::json!({
        "parked": {"held":{"skill_dir":parked,"parked_at":old}},
        "forks": {"forked":{"skill_dir":"/home/.agents/skills/forked","repo":"o/r","path":"skill","base_commit":"commit"}},
        "trials": {
            "old":{"backup_path":trash,"created_at":old},
            "fresh":{"backup_path":fresh,"created_at":young},
            "quarantine":{"backup_path":quarantine,"created_at":old},
            "parked":{"backup_path":parked,"created_at":old},
            "fork":{"backup_path":fork,"created_at":old},
            "orphan":{"backup_path":orphan,"created_at":old}
        }
    });
    let mut builder = FixtureBuilder::new()
        .file(
            "/home/.agents/skill-studio.json",
            &serde_json::to_vec(&registry).unwrap(),
        )
        .file("/home/.agents/skills/forked/SKILL.md", &skill_md("forked"));
    for (path, name) in [
        (trash, "old"),
        (fresh, "fresh"),
        (quarantine, "quarantined"),
        (parked, "held"),
        (fork, "forked"),
        (orphan, "orphan"),
    ] {
        builder = builder.file(&format!("{path}/SKILL.md"), &skill_md(name));
    }
    let fs: Arc<dyn ScopeFs> = Arc::new(builder.build_fs());
    let mut rt = runtime(fs.clone());
    rt.ports.clock = clock;
    let report = ops::doctor(&rt, &ctx(), &DoctorRequest::default()).unwrap();
    let old_paths: std::collections::BTreeSet<_> = report
        .violations
        .iter()
        .filter(|v| v.invariant == DoctorInvariant::QuarantineWithinCap)
        .map(|v| v.path.to_string_lossy().into_owned())
        .collect();
    let expected: std::collections::BTreeSet<_> = [trash, quarantine, orphan]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(old_paths, expected, "{report:?}");
    assert!(report
        .violations
        .iter()
        .filter(|v| v.invariant == DoctorInvariant::QuarantineWithinCap)
        .all(|v| v.severity == skill_studio_core::dto::Severity::Warning));
    for path in [trash, fresh, quarantine, parked, fork, orphan] {
        assert!(
            fs.symlink_metadata(Path::new(path)).is_ok(),
            "doctor deleted {path}"
        );
    }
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
