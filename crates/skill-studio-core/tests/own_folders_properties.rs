//! An agent can have a second skills folder of its own. A copy parked from
//! either one goes back to that one, in any order and also when the history
//! is gone, even when both folders hold a skill of the same name. That holds
//! too for a copy parked while the second folder was another agent's.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use proptest::prelude::*;
use skill_studio_core::dto::{DeploymentDto, ParkRequest, ScanRequest, UnparkRequest};
use skill_studio_core::harness::{HarnessCatalog, HarnessFacts, RootRole, RootSpec};
use skill_studio_core::identity::{AgentId, RootKind};
use skill_studio_core::ops;
use skill_studio_core::ports::{NoopTelemetry, Ports, Runtime};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, RecordingSink};
use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener, UlidIds};

const SECOND: &str = ".second/skills";

/// The built-in catalog with `.second/skills`: of an agent of its own, named
/// `second`, or pi's second folder.
fn catalog(one_agent: bool) -> HarnessCatalog {
    let mut catalog = HarnessCatalog::builtin();
    let is_pi = |facts: &&mut HarnessFacts| facts.id.as_str() == AgentId::PI;
    let pi = catalog.facts.iter_mut().find(is_pi).unwrap();
    let own = |root: &&RootSpec| root.role == RootRole::Own;
    let mut second: Vec<RootSpec> = pi.roots.iter().filter(own).cloned().collect();
    for root in &mut second {
        SECOND.clone_into(&mut root.relative_path);
        root.folder_key = one_agent.then_some("second");
    }
    if one_agent {
        pi.roots.extend(second);
    } else {
        let mut other = pi.clone();
        other.id = AgentId::from("second");
        other.roots = second;
        catalog.facts.push(other);
    }
    catalog
}

fn runtime(home: &Path, project: &Path, one_agent: bool) -> Runtime {
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit {
        paths: vec![project.to_path_buf()],
    };
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(UlidIds::new()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history/events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: None,
        discovery: None,
        tools: None,
        catalog: Arc::new(catalog(one_agent)),
        telemetry: Arc::new(NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    Runtime::new(&scope, ports).unwrap()
}

fn copies(rt: &Runtime) -> Vec<DeploymentDto> {
    let inventory = ops::scan(rt, &ctx(), &ScanRequest::default()).unwrap();
    let skills = inventory.skills.into_iter();
    skills.flat_map(|skill| skill.deployments).collect()
}

fn body(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("SKILL.md")).ok()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn a_parked_copy_goes_back_to_the_folder_it_came_from(
        park in prop::sample::subsequence(vec![0usize, 1, 2, 3], 1..=4).prop_shuffle(),
        history_lost in any::<bool>(),
        parked_as_two_agents in any::<bool>(),
    ) {
        let home = unique_temp_dir("own_folders");
        let project = home.join("work");
        let folders: Vec<PathBuf> = vec![
            home.join(".pi/agent/skills/foo"),
            home.join(SECOND).join("foo"),
            project.join(".pi/skills/foo"),
            project.join(SECOND).join("foo"),
        ];
        for (index, dir) in folders.iter().enumerate() {
            std::fs::create_dir_all(dir).unwrap();
            let text = format!("---\nname: foo\ndescription: copy {index}\n---\nBody {index}.\n");
            std::fs::write(dir.join("SKILL.md"), text).unwrap();
        }
        let before: Vec<_> = folders.iter().map(|dir| body(dir)).collect();
        let rt = runtime(&home, &project, false);
        let ids: Vec<_> = copies(&rt).into_iter().map(|copy| copy.id).collect();
        let rt = if parked_as_two_agents {
            rt
        } else {
            runtime(&home, &project, true)
        };

        for index in &park {
            let live = copies(&rt).into_iter().find(|copy| copy.path == folders[*index]).unwrap();
            ops::park(&rt, &ctx(), &ParkRequest { deployment_id: live.id }).unwrap();
            prop_assert_eq!(body(&folders[*index]), None);
        }
        if history_lost {
            std::fs::remove_dir_all(home.join(".history")).unwrap();
        }
        let rt = runtime(&home, &project, true);
        let parked: Vec<_> = copies(&rt)
            .into_iter()
            .filter(|copy| copy.root.kind == RootKind::Parked)
            .collect();
        prop_assert_eq!(parked.len(), park.len());
        for copy in parked {
            ops::unpark(&rt, &ctx(), &UnparkRequest { deployment_id: copy.id }).unwrap();
        }

        let after: Vec<_> = folders.iter().map(|dir| body(dir)).collect();
        prop_assert_eq!(after, before);
        let restored: Vec<_> = copies(&rt).into_iter().map(|copy| copy.id).collect();
        prop_assert_eq!(restored, ids);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
