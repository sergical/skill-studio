// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk integration tests for the Codex adapter: `ops::park` and
//! `ops::unpark` leaving Codex's config alone, and `CODEX_HOME` support. Like `park_and_unpark.rs`, these run against
//! `skill-studio-host`'s real adapters rather than the in-memory `FixtureFs`.

use std::path::Path;
use std::sync::Arc;

use skill_studio_core::dto::{ParkRequest, UnparkRequest};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::RootKind;
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const UNIVERSAL_ROOT_RELATIVE: &str = ".agents/skills";
const PARKED_ROOT_RELATIVE: &str = ".agents/skills-parked";

fn runtime_for(home: &Path, codex_home: Option<&Path>) -> Runtime {
    let history_root = home.join(".history");
    let db_path = history_root.join("events.sqlite3");
    let mut scope = RuntimeScope::fixture(home);
    if let Some(codex_home) = codex_home {
        scope = scope.with_codex_home(codex_home);
    }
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

/// `parking_a_skill_with_a_user_written_codex_disable_row_leaves_config_toml_byte_identical_or_names_the_rewritten_row`:
/// the user's own `[[skills.config]] enabled = false` row names the skill's
/// `SKILL.md`. Park moves the folder and nothing else: Codex's config is the
/// user's, so a rewrite of the row (the old carry) is the failure.
#[test]
fn parking_a_skill_with_a_user_written_codex_disable_row_leaves_config_toml_byte_identical_or_names_the_rewritten_row(
) {
    let home = unique_temp_dir("codex_park_leaves_config");
    let dir = home.join(UNIVERSAL_ROOT_RELATIVE).join("gamma");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        b"---\nname: gamma\ndescription: a parkable skill\n---\nBody.\n",
    )
    .unwrap();
    let config_path = home.join(".codex").join("config.toml");
    std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    let original = format!(
        "# a user comment\nmodel = \"o3\"\n\n[[skills.config]]\npath = \"{}\"\nenabled = false\n",
        dir.join("SKILL.md").display()
    );
    std::fs::write(&config_path, &original).unwrap();
    let rt = runtime_for(&home, None);

    let inventory = ops::scan(&rt, &ctx(), &Default::default()).unwrap();
    let deployment_id = inventory
        .skills
        .iter()
        .find(|s| s.name.0 == "gamma")
        .unwrap()
        .deployments
        .iter()
        .find(|d| d.root.kind == RootKind::Universal)
        .unwrap()
        .id
        .clone();
    let outcome = ops::park(&rt, &ctx(), &ParkRequest { deployment_id }).unwrap();
    assert_eq!(
        outcome.parked_path,
        home.join(PARKED_ROOT_RELATIVE)
            .join("universal")
            .join("gamma")
    );
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        original,
        "park rewrote the user's config.toml"
    );

    let inventory = ops::scan(&rt, &ctx(), &Default::default()).unwrap();
    let parked_id = inventory
        .skills
        .iter()
        .find(|s| s.name.0 == "gamma")
        .unwrap()
        .deployments
        .iter()
        .find(|d| d.root.kind == RootKind::Parked)
        .unwrap()
        .id
        .clone();
    ops::unpark(
        &rt,
        &ctx(),
        &UnparkRequest {
            deployment_id: parked_id,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        original,
        "unpark rewrote the user's config.toml"
    );

    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn a_listing_budget_can_be_saved_reset_and_protected_from_a_stale_edit() {
    use skill_studio_core::listing_setting_edit::save;
    use skill_studio_core::listing_visibility::{listing, ListingRequest};
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".codex/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "# keep this comment\nmodel = 'local-model'\n").unwrap();
    let rt = runtime_for(home.path(), Some(path.parent().unwrap()));
    let read_budget = || {
        listing(&rt, &ctx(), &ListingRequest::default())
            .unwrap()
            .listings
            .into_iter()
            .find(|r| r.harness.as_str() == "codex")
            .unwrap()
            .setting
            .unwrap()
    };
    let initial = read_budget().edit_revision.unwrap();
    save(
        &rt,
        &ctx(),
        None,
        "skills.max_context_tokens",
        Some("8000"),
        &initial,
    )
    .unwrap();
    let saved = read_budget();
    assert_eq!(saved.current.as_deref(), Some("8000"));
    assert!(save(
        &rt,
        &ctx(),
        None,
        "skills.max_context_tokens",
        Some("5000"),
        &initial
    )
    .is_err());
    save(
        &rt,
        &ctx(),
        None,
        "skills.max_context_tokens",
        None,
        &saved.edit_revision.unwrap(),
    )
    .unwrap();
    assert!(read_budget().current.is_none());
    assert!(std::fs::read_to_string(path)
        .unwrap()
        .contains("# keep this comment\nmodel = 'local-model'"));
}

#[test]
fn claude_settings_save_preserves_other_keys_and_activity_can_restore_the_original() {
    use skill_studio_core::dto::RestoreRequest;
    use skill_studio_core::listing_setting_edit::save;
    use skill_studio_core::listing_visibility::{listing, ListingRequest};
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".claude/settings.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = br#"{ "theme": "dark", "model": "sonnet" }"#;
    std::fs::write(&path, original).unwrap();
    let rt = runtime_for(home.path(), None);
    let read_budget = || {
        listing(&rt, &ctx(), &ListingRequest::default())
            .unwrap()
            .listings
            .into_iter()
            .find(|row| row.harness.as_str() == "claude-code")
            .unwrap()
            .setting
            .unwrap()
    };
    let first = read_budget().edit_revision.unwrap();
    let id = save(
        &rt,
        &ctx(),
        None,
        "skillListingBudgetFraction",
        Some("0.025"),
        &first,
    )
    .unwrap()
    .unwrap();
    assert_eq!(read_budget().current.as_deref(), Some("0.025"));
    let after: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        after,
        serde_json::json!({"theme":"dark","model":"sonnet","skillListingBudgetFraction":0.025})
    );
    assert!(save(
        &rt,
        &ctx(),
        None,
        "skillListingBudgetFraction",
        None,
        &first
    )
    .is_err());
    ops::restore_event(
        &rt,
        &ctx(),
        &RestoreRequest {
            event_id: id,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), original);
}
