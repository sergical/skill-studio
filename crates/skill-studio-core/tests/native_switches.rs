// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk tests for reading the per-skill settings Codex
//! (`[[skills.config]]`) and `OpenCode` (`permission.skill`) keep in their own
//! config files. Skill Studio never writes them. Every test runs against a
//! temp home.

use std::path::Path;
use std::sync::Arc;

use skill_studio_core::dto::{DeploymentDto, Inventory};
use skill_studio_core::harness::{DisabledBy, HarnessCatalog};
use skill_studio_core::identity::{AgentId, RootKind};
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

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

fn write_skill(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: a switchable skill\n---\nBody.\n"),
    )
    .unwrap();
}

fn scan(rt: &Runtime) -> Inventory {
    ops::scan(rt, &ctx(), &Default::default()).unwrap()
}

fn deployment_in<'a>(inventory: &'a Inventory, name: &str, kind: &RootKind) -> &'a DeploymentDto {
    inventory
        .skills
        .iter()
        .find(|s| s.name.0 == name)
        .unwrap_or_else(|| panic!("the scan lost {name}"))
        .deployments
        .iter()
        .find(|d| &d.root.kind == kind)
        .unwrap_or_else(|| panic!("the scan found no {kind:?} deployment of {name}"))
}

fn opencode_root() -> RootKind {
    RootKind::Harness(AgentId::from(AgentId::OPEN_CODE))
}

#[test]
fn opencode_deny_in_the_config_root_the_scan_reads_shows_the_skill_off_or_names_the_ignored_root() {
    let home = unique_temp_dir("opencode_config_root");
    // An adapter that honours `XDG_CONFIG_HOME` hands the core this root,
    // and OpenCode then reads its skills from under it too.
    let config_root = home.join("xdg/opencode");
    write_skill(&config_root.join("skills/delta"), "delta");
    std::fs::write(
        config_root.join("opencode.json"),
        "{\"permission\": {\"skill\": {\"delta\": \"deny\"}}}",
    )
    .unwrap();
    let mut scope = RuntimeScope::fixture(&home);
    scope.opencode_config_root = Some(config_root);
    let rt = runtime_with_scope(&home, &scope);

    assert_eq!(
        deployment_in(&scan(&rt), "delta", &opencode_root()).disabled_by,
        Some(DisabledBy::OpencodePermission),
        "the scan does not show the OpenCode row off for a deny in the config root"
    );
    std::fs::remove_dir_all(&home).ok();
}
