#![allow(clippy::expect_used, clippy::print_stdout)]

use std::io::BufRead as _;

use skill_studio_core::dto::ScanRequest;
use skill_studio_core::identity::{CorrelationId, RootKind, RootScope, SkillName};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_host::SkillInvocationIndex;
use skill_studio_lib::skill_dto::{BulkTargetResult, LifecycleTarget};
use skill_studio_lib::skill_refresh::{build_snapshot, BuildPaths};

/// `perf_snapshot bulk-park <data folder> [park|unpark|undo]`, for
/// `tools/perf-park.py`: times what the app's bulk Park and bulk Turn on run
/// for the skills named on stdin (one per line), in the fixture home, and
/// prints each target's result. A line that starts with `dep:` is sent as
/// that copy id. For undo, stdin holds the event ids from the toast. The time
/// includes the runtime each command builds and excludes the scan that looks
/// up each copy's id, which the app already holds.
fn bulk_park(home: &std::path::Path, data_root: &std::path::Path, only: Option<&str>) {
    let names: Vec<String> = std::io::stdin()
        .lock()
        .lines()
        .map(|line| line.expect("a skill name"))
        .filter(|line| !line.is_empty())
        .collect();
    if only == Some("undo") {
        let start = std::time::Instant::now();
        let (results, _) = skill_studio_lib::event_commands::restore_events_with_runtime(
            home,
            data_root,
            &home.join("app_data"),
            &names,
        )
        .expect("bulk Undo");
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{}",
            serde_json::json!({"undo": {
                "ms": ms,
                "answer_bytes": serde_json::to_vec(&results).expect("IPC JSON").len(),
                "results": results,
            }})
        );
        return;
    }
    let runtime = || {
        skill_studio_lib::core_runtime::build_runtime_write_at_with_search_dirs(
            home,
            data_root,
            skill_studio_lib::core_runtime::process_path_search_dirs(),
        )
        .expect("runtime")
    };
    let timed = |parked: bool| {
        let targets = copies(&runtime(), &names, parked);
        let start = std::time::Instant::now();
        let rt = runtime();
        let results = if parked {
            skill_studio_lib::skill_park::unpark_many(&rt, &targets)
        } else {
            skill_studio_lib::skill_park::park_many(&rt, &targets)
        };
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let errors: Vec<&BulkTargetResult> = results.iter().filter(|r| r.error.is_some()).collect();
        serde_json::json!({
            "ms": ms,
            "events": results.iter().filter(|r| r.event_id.is_some()).count(),
            "errors": errors.iter().filter_map(|r| r.error.clone()).take(3).collect::<Vec<_>>(),
            "answer_bytes": serde_json::to_vec(&results).expect("IPC JSON").len(),
            "results": results,
        })
    };
    let park = (only != Some("unpark")).then(|| timed(false));
    let unpark = (only != Some("park")).then(|| timed(true));
    println!("{}", serde_json::json!({"park": park, "unpark": unpark}));
}

/// The copy of each named skill that the bulk action targets: the one in the
/// shared global folder, or its parked copy.
fn copies(rt: &Runtime, names: &[String], parked: bool) -> Vec<LifecycleTarget> {
    let ctx = OpContext::uncancellable(CorrelationId("perf".to_owned()));
    let is_id = |name: &&String| name.starts_with("dep:");
    let request = ScanRequest {
        skills: names
            .iter()
            .filter(|name| !is_id(name))
            .cloned()
            .map(SkillName)
            .collect(),
        timings: false,
        ..Default::default()
    };
    let inventory = skill_studio_core::ops::scan(rt, &ctx, &request).expect("scan");
    names
        .iter()
        .map(|name| {
            if is_id(&name) {
                return LifecycleTarget {
                    deployment_id: Some(name.clone()),
                    owner_id: None,
                };
            }
            let copy = inventory
                .skills
                .iter()
                .filter(|skill| skill.name.0 == *name)
                .flat_map(|skill| &skill.deployments)
                .find(|copy| match copy.root.kind {
                    RootKind::Parked => parked,
                    RootKind::Universal => !parked && copy.root.scope == RootScope::Global,
                    _ => false,
                })
                .expect("the named skill has the copy");
            LifecycleTarget {
                deployment_id: Some(copy.id.as_str().to_owned()),
                owner_id: None,
            }
        })
        .collect()
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--perf-build-id") {
        println!(
            "{}",
            option_env!("SKILL_STUDIO_PERF_BUILD").unwrap_or("unmarked")
        );
        return;
    }
    let home = std::path::PathBuf::from(
        std::env::var_os("SKILL_STUDIO_FIXTURE").expect("fixture required"),
    );
    assert_eq!(
        std::env::var_os("HOME"),
        Some(home.clone().into_os_string())
    );
    if std::env::args().nth(1).as_deref() == Some("bulk-park") {
        let data_root = std::env::args().nth(2).expect("data folder");
        let only = std::env::args().nth(3);
        bulk_park(&home, std::path::Path::new(&data_root), only.as_deref());
        return;
    }
    let cache = home.join(".cache/perf-invocations.json");
    let updates = home.join(".data/updates.json");
    let mut samples = Vec::new();
    let mut outcomes = Vec::new();
    let sample_count: usize = std::env::args()
        .nth(1)
        .expect("sample count")
        .parse()
        .expect("runs");
    assert!(sample_count >= 10);
    for _ in 0..sample_count {
        let (snapshot, _) = build_snapshot(
            &home,
            &mut SkillInvocationIndex::default(),
            BuildPaths::new(&cache, &updates),
            chrono::Utc::now(),
        )
        .expect("build fixture snapshot");
        outcomes.push(serde_json::json!({
            "skills": snapshot.skills.len(),
            "scan_partial": snapshot.scan_partial,
        }));
        samples.push(serde_json::to_vec(&Some(snapshot)).expect("IPC JSON").len());
    }
    println!(
        "{}",
        serde_json::json!({"desktop_first_list_ipc_bytes": samples, "desktop_scan": outcomes})
    );
}
