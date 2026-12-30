#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk tests for `ops::update_split_copies`: one fetched version
//! written to every live copy `ops::split` made.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::dto::{InstallFile, ScanRequest, SplitRequest};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{AgentId, RootKind, RootScope, SkillName};
use skill_studio_core::ops;
use skill_studio_core::ports::{Ports, Runtime, ScopeFs};
use skill_studio_core::scope::RuntimeScope;
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, RecordingSink};
use skill_studio_core::SplitCopiesUpdate;

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener, UlidIds};

fn copy_of(home: &Path, dir: &str) -> PathBuf {
    home.join(dir).join("gamma")
}

fn skill_md(revision: &str) -> Vec<u8> {
    format!("---\nname: gamma\ndescription: a skill to split\n---\nBody at {revision}.\n")
        .into_bytes()
}

fn runtime_with(home: &Path, fs: Arc<dyn ScopeFs>) -> Runtime {
    let ports = Ports {
        fs,
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(UlidIds::new()),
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
    Runtime::new(&RuntimeScope::fixture(home), ports).unwrap()
}

/// A home whose Universal skill `gamma` (at revision v1) was split into
/// Claude Code, Codex and pi copies.
fn split_home(name: &str) -> PathBuf {
    let home = unique_temp_dir(name);
    let dir = home.join(".agents/skills/gamma");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), skill_md("v1")).unwrap();
    write_lock(&home);
    let rt = runtime_with(&home, Arc::new(RealFs::new()));
    let id = ops::scan(&rt, &ctx(), &ScanRequest::default())
        .unwrap()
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
    ops::split(
        &rt,
        &ctx(),
        &SplitRequest {
            deployment_id: id,
            harnesses: ["claude-code", "codex", "pi"]
                .iter()
                .map(|h| AgentId::parse(h).unwrap())
                .collect(),
        },
    )
    .unwrap();
    home
}

fn v2() -> SplitCopiesUpdate {
    SplitCopiesUpdate {
        skill: SkillName("gamma".to_string()),
        scope: RootScope::Global,
        files: vec![InstallFile {
            relative_path: PathBuf::from("SKILL.md"),
            contents: skill_md("v2"),
            mode: None,
        }],
        lock_folder_hash: Some("tree-v2".to_string()),
    }
}

/// `v1` or `v2` when the copy holds one whole version, `None` when it is
/// missing or holds neither.
fn revision_of(path: &Path) -> Option<&'static str> {
    let text = std::fs::read_to_string(path.join("SKILL.md")).ok()?;
    if text.contains("Body at v2") {
        Some("v2")
    } else if text.contains("Body at v1") {
        Some("v1")
    } else {
        None
    }
}

/// The lock file `npx skills` left, with fields the update must not touch.
fn lock_doc() -> serde_json::Value {
    serde_json::json!({
        "version": 3,
        "skills": {"gamma": {
            "source": "acme/skills", "sourceType": "github",
            "sourceUrl": "https://github.com/acme/skills",
            "skillPath": "skills/gamma/SKILL.md", "skillFolderHash": "tree-v1",
            "installedAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
            "futureField": {"kept": true},
        }},
        "dismissed": {"tip": true},
    })
}

fn write_lock(home: &Path) {
    std::fs::write(
        home.join(".agents/.skill-lock.json"),
        lock_doc().to_string(),
    )
    .unwrap();
}

/// Rewrites every `copies` row of the home registry through `edit`.
fn edit_rows(home: &Path, edit: impl Fn(&str, &mut serde_json::Value)) {
    let path = home.join(".agents/skill-studio.json");
    let mut doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for (_, row) in doc["copies"].as_object_mut().unwrap() {
        let slot = row["slot"].as_str().unwrap().to_string();
        edit(&slot, row);
    }
    std::fs::write(&path, doc.to_string()).unwrap();
}

/// Flow: a registry row points outside the agent's own skill folders. Expect
/// it refused with a reason and its folder untouched. Catches an Update that
/// swaps into a parent folder taken from an unchecked registry path.
#[test]
fn a_row_outside_the_agents_own_skill_folder_is_refused_and_not_written() {
    let home = split_home("split_update_stray_row");
    let stray = home.join("stray/gamma");
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    std::fs::rename(copy_of(&home, ".pi/agent/skills"), &stray).unwrap();
    edit_rows(&home, |slot, row| {
        if slot == "pi" {
            row["path"] = serde_json::json!(stray);
        }
    });
    let rt = runtime_with(&home, Arc::new(RealFs::new()));

    let outcome = ops::update_split_copies(&rt, &ctx(), &v2()).unwrap();

    assert_eq!(outcome.updated.len(), 2, "{outcome:?}");
    assert_eq!(outcome.refused.len(), 1, "{outcome:?}");
    assert!(outcome.refused[0].1.contains("own skill folders"));
    assert_eq!(revision_of(&stray), Some("v1"));
    std::fs::remove_dir_all(&home).ok();
}
