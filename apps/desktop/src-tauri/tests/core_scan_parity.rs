#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Core `ops::scan` gives a folder its owner from the folder's name, never
//! from the name its `SKILL.md` declares.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::dto::ScanRequest;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{CorrelationId, LifecycleOwnerKind};
use skill_studio_core::ops::scan;
use skill_studio_core::ports::{OpContext, Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::unique_temp_dir;
use skill_studio_core::testing::{FakeClock, FakeIds, FakeLease, NoHistory};

use skill_studio_host::RealFs;

fn normalize_path(home: &Path, path: &str) -> String {
    match path.strip_prefix(&*home.to_string_lossy()) {
        Some(rest) => format!("$HOME{rest}"),
        None => path.to_string(),
    }
}

/// Runs core's scan directly, over an explicit project list, and returns the
/// raw `Inventory` - the shape ported single-fixture tests need when they
/// assert on more than `owner_kind` (mutability, `source_kind`, `owner_id`,
/// `id`) via [`deployment_at`], where the flattened JSON rows `run_core`
/// produces don't carry every field.
/// `opencode_config_root` is normally left `None`, which resolves to
/// `skill_studio_host::opencode_config_dir_under(home)` - deterministic,
/// ignoring `XDG_CONFIG_HOME`/`OPENCODE_CONFIG_DIR` entirely. Reading those
/// env vars here (the way `skill_studio_host::opencode_config_dir` does)
/// would race every other test in this file that mutates them under
/// [`home_env_lock`]: unlike `run_desktop`, this function is called by the
/// parity loop test *outside* that lock, so a concurrent env mutation could
/// leak into this scan. A caller that specifically wants to pin an
/// `XDG_CONFIG_HOME`-relative directory (the one legitimate reason to read
/// that override) passes it explicitly instead - see
/// `opencode_config_dir_resolves_the_same_on_linux_and_macos_rules_or_names_the_diverging_scan`.
fn core_scan(
    home: &Path,
    projects: &[PathBuf],
    opencode_config_root: Option<&Path>,
) -> skill_studio_core::dto::Inventory {
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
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
    let mut scope = RuntimeScope::fixture(home);
    scope.opencode_config_root = Some(opencode_config_root.map_or_else(
        || skill_studio_host::opencode_config_dir_under(home),
        Path::to_path_buf,
    ));
    if !projects.is_empty() {
        scope.projects = ProjectSelection::Explicit {
            paths: projects.to_vec(),
        };
    }
    let rt = Runtime::new(&scope, ports).expect("runtime");
    let ctx = OpContext::uncancellable(CorrelationId("core-scan-parity".into()));
    scan(&rt, &ctx, &ScanRequest::default()).expect("scan")
}

/// The raw deployment row for `skill` at `path`, straight from core's scan
/// (not the flattened JSON `project_core` produces), for tests that assert
/// on `mutability`, `source_kind`, `owner_id`, or `id` - fields
/// [`owner_kind_at`]'s projected map doesn't carry.
fn deployment_at<'a>(
    inventory: &'a skill_studio_core::dto::Inventory,
    skill: &str,
    home: &Path,
    path: &Path,
) -> &'a skill_studio_core::dto::DeploymentDto {
    let want = normalize_path(home, &path.to_string_lossy());
    inventory
        .skills
        .iter()
        .find(|s| s.name.0 == skill)
        .unwrap_or_else(|| panic!("no scan rows for skill {skill}"))
        .deployments
        .iter()
        .find(|d| normalize_path(home, &d.path.to_string_lossy()) == want)
        .unwrap_or_else(|| panic!("no deployment row for {skill} at {want}"))
}

/// Writes `~/.agents/.skill-lock.json` claiming `name`, matching the
/// deleted `skill_ownership.rs` tests' inline lock-file literals.
fn write_skills_sh_lock(home: &Path, name: &str) {
    let agents = home.join(".agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join(".skill-lock.json"),
        format!(
            r#"{{"version":3,"skills":{{"{name}":{{"source":"o/r","sourceType":"github","sourceUrl":"https://github.com/o/r","skillFolderHash":"a","installedAt":"t","updatedAt":"t"}}}}}}"#
        ),
    )
    .unwrap();
}

/// Writes a dotagents ledger pair (`agents.lock` + `agents.toml`) claiming
/// `name` under `root` (`<home>/.agents` or the project root), matching
/// the deleted tests' `write_dual_ledger`/inline literals.
fn write_dotagents_ledger(root: &Path, name: &str) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        root.join("agents.lock"),
        format!(
            "[skills.{name}]\nsource = \"o/r\"\nresolved_path = \"skills/{name}\"\nresolved_commit = \"abc\"\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("agents.toml"),
        format!("[[skills]]\nname = \"{name}\"\nsource = \"o/r\"\n"),
    )
    .unwrap();
}

// ---------------------------------------------------------------------------
// Ported from the deleted `apps/desktop/src-tauri/src/skills/
// skill_ownership.rs` unit tests (removed when the desktop's own scanner was
// deleted, on the mistaken claim that this file already covered them). Each
// test below keeps the deleted test's name and fixture, asserting directly
// against core's `ops::scan` instead of the desktop's now-gone
// `classify_lifecycle_owner`.
// ---------------------------------------------------------------------------

/// Ports `frontmatter_name_cannot_claim_a_skills_sh_owner`: a `SKILL.md`
/// frontmatter `name` that disagrees with its directory name cannot use that
/// frontmatter name to claim a skills.sh lock entry - classification keys
/// off the directory name (`foo`), which the lock file (keyed `bar`) never
/// claims, so the deployment falls to `Manual` and keeps its mismatch
/// spec violation.
#[test]
fn frontmatter_name_cannot_claim_a_skills_sh_owner() {
    let dir = unique_temp_dir("frontmatter-skills-sh");
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.canonicalize().unwrap();

    let skill_dir = home.join(".agents/skills/foo");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: bar\ndescription: mismatch\n---\nbody",
    )
    .unwrap();
    write_skills_sh_lock(&home, "bar");

    let inventory = core_scan(&home, &[], None);
    let row = deployment_at(&inventory, "foo", &home, &skill_dir);

    assert_eq!(row.owner_kind, LifecycleOwnerKind::Manual);
    assert!(row.owner_id.is_none());
    assert!(row
        .spec_violations
        .iter()
        .any(|violation| violation.contains("does not match its directory name \"foo\"")));

    std::fs::remove_dir_all(&dir).ok();
}

/// Ports `frontmatter_name_cannot_claim_a_dotagents_owner`: the same
/// frontmatter/directory mismatch, but against a dotagents ledger (`agents.toml`
/// row named `bar`) instead of the skills.sh lock. The ledger names no row
/// for the folder `foo`, so the deployment is `Manual`.
#[test]
fn frontmatter_name_cannot_claim_a_dotagents_owner() {
    let dir = unique_temp_dir("frontmatter-dotagents");
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.canonicalize().unwrap();

    let skill_dir = home.join(".agents/skills/foo");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: bar\ndescription: mismatch\n---\nbody",
    )
    .unwrap();
    write_dotagents_ledger(&home.join(".agents"), "bar");

    let inventory = core_scan(&home, &[], None);
    let row = deployment_at(&inventory, "foo", &home, &skill_dir);

    assert_eq!(row.owner_kind, LifecycleOwnerKind::Manual);
    assert!(row.owner_id.is_none());

    std::fs::remove_dir_all(&dir).ok();
}
