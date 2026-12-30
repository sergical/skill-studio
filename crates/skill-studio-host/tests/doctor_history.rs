#![allow(clippy::unwrap_used, clippy::expect_used)]
use skill_studio_core::{
    dto::DoctorRequest,
    harness::HarnessCatalog,
    identity::CorrelationId,
    ops,
    ports::{OpContext, Runtime},
    RuntimeScope,
};
use std::sync::Arc;

#[test]
fn doctor_retention_reports_linked_metadata_without_external_grouping_or_reads_outside_name() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let outside = dir.path().join("SKILL.md");
    std::fs::write(
        &outside,
        "---\nname: distinctive-outside-name\ndescription: fixture\n---\n",
    )
    .unwrap();
    for n in 0..21 {
        let copy = home.join(".agents/skills-trash").join(format!("copy-{n}"));
        std::fs::create_dir_all(&copy).unwrap();
        std::os::unix::fs::symlink(&outside, copy.join("SKILL.md")).unwrap();
    }
    let scope = RuntimeScope::fixture(&home);
    let rt = Runtime::new(
        &scope,
        skill_studio_host::default_ports_with_history(
            home.join(".history/leases"),
            Arc::new(HarnessCatalog::builtin()),
            scope.history_root.join("events.sqlite3"),
        ),
    )
    .unwrap();
    let report = ops::doctor(
        &rt,
        &OpContext::uncancellable(CorrelationId("linked".into())),
        &DoctorRequest::default(),
    )
    .unwrap();
    assert_eq!(
        report
            .violations
            .iter()
            .filter(|v| v.detail.contains("retained SKILL.md is linked"))
            .count(),
        21
    );
    assert!(
        !report
            .violations
            .iter()
            .any(|v| v.detail.contains("distinctive-outside-name")),
        "{report:?}"
    );
}
