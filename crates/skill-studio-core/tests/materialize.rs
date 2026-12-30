#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real-disk tests for converting an agent folder that links the whole
//! shared skills folder, turning one skill off in it, repairing a broken
//! link, and undoing each through the shared `restore_event` the CLI, MCP
//! and desktop all call.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use proptest::prelude::*;

use skill_studio_core::dto::{EventDto, ListEventsRequest};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{AgentId, SkillName};
use skill_studio_core::ops;
use skill_studio_core::ops_materialize::{
    self as ops_materialize, convert_root_then_turn_off, ConvertThenTurnOffRequest,
};
use skill_studio_core::ports::{Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, RecordingSink};
use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

fn runtime(home: &Path) -> Runtime {
    runtime_with_projects(home, &[])
}

fn runtime_with_projects(home: &Path, projects: &[PathBuf]) -> Runtime {
    runtime_with_projects_and_agent_homes(home, projects, &[])
}

fn runtime_with_projects_and_agent_homes(
    home: &Path,
    projects: &[PathBuf],
    agent_homes: &[(&str, PathBuf)],
) -> Runtime {
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(history_db(home))),
        sink: Arc::new(RecordingSink::default()),
        spawner: None,
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit {
        paths: projects.to_vec(),
    };
    for (name, root) in agent_homes {
        scope.agent_home_roots.insert((*name).into(), root.clone());
    }
    Runtime::new(&scope, ports).unwrap()
}

fn history_db(home: &Path) -> PathBuf {
    home.join(".history").join("events.sqlite3")
}

/// A home whose `~/.claude/skills` links the shared folder, as `npx skills`
/// leaves it, with two shared skills and one linked in from a checkout.
fn linked_home() -> PathBuf {
    let home = unique_temp_dir("materialize");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(home).unwrap();
    for name in ["alpha", "beta"] {
        let dir = home.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: d\n---\n"),
        )
        .unwrap();
    }
    let checkout = home.join("code/gamma");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::write(
        checkout.join("SKILL.md"),
        "---\nname: gamma\ndescription: d\n---\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&checkout, home.join(".agents/skills/gamma")).unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", home.join(".claude/skills")).unwrap();
    home
}

fn turn_off_request(home: &Path, skill: &str) -> ConvertThenTurnOffRequest {
    let root = home.join(".claude/skills");
    ConvertThenTurnOffRequest {
        deployment_path: root.join(skill),
        root,
        shared_root: home.join(".agents/skills"),
        skill: SkillName(skill.into()),
        harness: AgentId::parse("claude-code").unwrap(),
        deployment_id: format!("test:{skill}"),
        scope: "global".into(),
        project_path: None,
    }
}

fn events(rt: &Runtime) -> Vec<EventDto> {
    ops::list_events(
        rt,
        &ctx(),
        &ListEventsRequest {
            skill: None,
            limit: 0,
            after: None,
            check_drift: false,
        },
    )
    .unwrap()
}

fn link_text(path: &Path) -> Option<PathBuf> {
    std::fs::read_link(path).ok()
}

/// What stands at one name in the split folder before the pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Absent,
    LinkToShared,
    RenamedLinkToShared,
    RealFolder,
    LinkElsewhere,
}

/// What the shared folder holds at that name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shared {
    Absent,
    Skill,
    FolderWithoutSkillMd,
}

fn folder_listing(root: &Path) -> Vec<(String, Option<PathBuf>)> {
    let mut listing: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                link_text(&entry.path()),
            )
        })
        .collect();
    listing.sort();
    listing
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Property: after one pass over a split folder, each shared skill the
    /// agent has on is linked under its own name, a link to a shared skill
    /// that is gone is removed, the turned-off skill stays off, and real
    /// folders, links elsewhere and links under another name stay as the
    /// user left them. A second pass changes nothing and writes no rows.
    #[test]
    fn the_pass_follows_the_shared_folder_touches_nothing_else_and_settles(
        layout in prop::collection::vec(
            (
                prop_oneof![
                    Just(Entry::Absent),
                    Just(Entry::LinkToShared),
                    Just(Entry::RenamedLinkToShared),
                    Just(Entry::RealFolder),
                    Just(Entry::LinkElsewhere),
                ],
                prop_oneof![
                    Just(Shared::Absent),
                    Just(Shared::Skill),
                    Just(Shared::FolderWithoutSkillMd),
                ],
            ),
            1..5,
        )
    ) {
        let home = linked_home();
        let rt = runtime(&home);
        let root = home.join(".claude/skills");
        convert_root_then_turn_off(&rt, &ctx(), &turn_off_request(&home, "alpha")).unwrap();
        let shared = home.join(".agents/skills");
        let name = |index: usize| format!("n{index}");
        for (index, (entry, held)) in layout.iter().enumerate() {
            let name = name(index);
            if *held != Shared::Absent {
                std::fs::create_dir_all(shared.join(&name)).unwrap();
            }
            if *held == Shared::Skill {
                std::fs::write(shared.join(&name).join("SKILL.md"), "---\nname: n\ndescription: d\n---\n").unwrap();
            }
            let to_shared = PathBuf::from("../../.agents/skills").join(&name);
            match entry {
                Entry::Absent => {}
                Entry::LinkToShared => std::os::unix::fs::symlink(&to_shared, root.join(&name)).unwrap(),
                Entry::RenamedLinkToShared => {
                    std::os::unix::fs::symlink(&to_shared, root.join(format!("alias-{name}"))).unwrap();
                }
                Entry::RealFolder => {
                    std::fs::create_dir_all(root.join(&name)).unwrap();
                    std::fs::write(root.join(&name).join("SKILL.md"), "mine").unwrap();
                }
                Entry::LinkElsewhere => {
                    std::os::unix::fs::symlink(home.join("code/missing").join(&name), root.join(&name)).unwrap();
                }
            }
        }

        ops_materialize::reconcile(&rt, &ctx()).unwrap();

        prop_assert!(std::fs::symlink_metadata(root.join("alpha")).is_err());
        for (index, (entry, held)) in layout.iter().enumerate() {
            let name = name(index);
            let at = root.join(&name);
            match entry {
                Entry::RealFolder => {
                    prop_assert_eq!(std::fs::read_to_string(at.join("SKILL.md")).unwrap(), "mine");
                }
                Entry::LinkElsewhere => {
                    prop_assert_eq!(link_text(&at), Some(home.join("code/missing").join(&name)));
                }
                Entry::Absent | Entry::LinkToShared | Entry::RenamedLinkToShared => {
                    let linked = std::fs::canonicalize(&at).ok();
                    let expected = match held {
                        Shared::Skill => Some(shared.join(&name)),
                        Shared::FolderWithoutSkillMd if *entry == Entry::LinkToShared => {
                            Some(shared.join(&name))
                        }
                        _ => None,
                    };
                    prop_assert_eq!(&linked, &expected, "{}", name);
                    if expected.is_none() {
                        prop_assert!(std::fs::symlink_metadata(&at).is_err(), "{} left behind", name);
                    }
                }
            }
            if *entry == Entry::RenamedLinkToShared {
                prop_assert_eq!(
                    link_text(&root.join(format!("alias-{name}"))),
                    Some(PathBuf::from("../../.agents/skills").join(&name))
                );
            }
        }

        let rows = events(&rt).len();
        let listing = folder_listing(&root);
        ops_materialize::reconcile(&rt, &ctx()).unwrap();
        prop_assert_eq!(events(&rt).len(), rows);
        prop_assert_eq!(folder_listing(&root), listing);
    }
}
