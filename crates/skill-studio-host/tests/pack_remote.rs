#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[path = "../../skill-studio-core/tests/support/git_pack.rs"]
mod git_pack;

use std::path::Path;
use std::sync::Arc;

use git_pack::GitPack;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::pack::{skills_cli_folder_hash, Pack, PackListRequest, RemoteState};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::scope::ProjectSelection;
use skill_studio_core::{ops, RuntimeScope};
use skill_studio_host::{GitPackRemote, RealFs, RealProcessSpawner};

fn install(home: &Path, pack: &GitPack, names: &[&str]) {
    let mut rows = Vec::new();
    for name in names {
        let dir = home.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), git_pack::skill_body(name, "v1")).unwrap();
        let hash = git_pack::run(
            std::process::Command::new("git")
                .current_dir(&pack.work)
                .args(["rev-parse", &format!("HEAD:skills/{name}")]),
        );
        let hash = String::from_utf8(hash).unwrap().trim().to_string();
        rows.push(format!(
            r#""{name}":{{"source":"owner/pack","sourceType":"git","sourceUrl":"{url}","skillPath":"skills/{name}/SKILL.md","skillFolderHash":"{hash}","installedAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}}"#,
            url = pack.url
        ));
    }
    std::fs::write(
        home.join(".agents/.skill-lock.json"),
        format!(r#"{{"version":3,"skills":{{{}}}}}"#, rows.join(",")),
    )
    .unwrap();
}

fn list(home: &Path, remote: bool) -> Pack {
    let mut scope = RuntimeScope::live(home.to_path_buf(), home.join("history"));
    scope.projects = ProjectSelection::Explicit { paths: vec![] };
    let mut ports =
        skill_studio_host::default_ports(home.join("leases"), Arc::new(HarnessCatalog::builtin()));
    let spawner = Arc::new(
        RealProcessSpawner::for_home(home, Vec::new()).with_isolated_home(home.to_path_buf()),
    );
    ports.spawner = Some(spawner.clone());
    let rt = Runtime::new(&scope, ports).unwrap();
    let git = GitPackRemote::new(spawner);
    let report = ops::pack_list(
        &rt,
        &OpContext::uncancellable(CorrelationId("pack-remote".into())),
        &PackListRequest {
            project_path: None,
            remote,
        },
        remote.then_some(&git as _),
    )
    .unwrap();
    report
        .packs
        .into_iter()
        .find(|p| p.source == "owner/pack")
        .unwrap()
}

#[test]
fn pack_list_remote_finds_a_changed_and_a_new_upstream_skill_or_hides_updates() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    let pack = GitPack::new(&temp.path().join("git"));
    install(&home, &pack, &["a", "b", "c"]);
    pack.skill("b", "v2");
    pack.skill("d", "v2");
    pack.publish("v2");

    let checked = list(&home, true);

    assert!(
        matches!(checked.remote, RemoteState::Checked { .. }),
        "{:?}",
        checked.remote
    );
    let behind: Vec<_> = checked
        .skills
        .iter()
        .filter(|s| s.behind == Some(true))
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(behind, ["b"]);
    assert_eq!(checked.new_upstream, ["d"]);
    assert!(
        checked.summary.contains("1 behind upstream"),
        "{}",
        checked.summary
    );
}

/// pstack-skills ships `agents/*.md` next to its skills; `npx skills`
/// installs only the skills, so the check names the subagents it leaves out.
#[test]
fn pack_list_remote_names_the_subagents_npx_skills_leaves_out_or_drops_them_silently() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    let pack = GitPack::new(&temp.path().join("git"));
    let agents = pack.work.join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("reviewer.md"), "---\nname: reviewer\n---\n").unwrap();
    std::fs::write(agents.join("planner.md"), "---\nname: planner\n---\n").unwrap();
    pack.publish("v1-agents");
    install(&home, &pack, &["a"]);

    let checked = list(&home, true);

    assert_eq!(checked.subagents_not_installed, ["planner", "reviewer"]);
    assert!(
        checked.summary.contains("ships 2 subagents"),
        "{}",
        checked.summary
    );
}

#[test]
fn pack_list_remote_reports_an_unreachable_source_as_failed_or_drops_the_pack() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    let pack = GitPack::new(&temp.path().join("git"));
    install(&home, &pack, &["a"]);
    let lock = home.join(".agents/.skill-lock.json");
    let text = std::fs::read_to_string(&lock).unwrap();
    std::fs::write(
        &lock,
        text.replace(&pack.url, "http://127.0.0.1:9/owner/gone.git"),
    )
    .unwrap();

    let failed = list(&home, true);

    assert!(
        matches!(failed.remote, RemoteState::Failed { .. }),
        "{:?}",
        failed.remote
    );
    assert_eq!(failed.skills.len(), 1);
}

#[test]
fn pack_list_remote_counts_committed_junk_like_github_or_reports_a_false_update() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    let pack = GitPack::new(&temp.path().join("git"));
    let cache = pack.work.join("skills/a/__pycache__");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("x.pyc"), b"bytecode").unwrap();
    pack.publish("v1-junk");
    install(&home, &pack, &["a"]);

    let checked = list(&home, true);

    assert!(
        matches!(checked.remote, RemoteState::Checked { .. }),
        "{:?}",
        checked.remote
    );
    assert_eq!(checked.skills[0].behind, Some(false), "{checked:#?}");
}

#[test]
fn pack_list_remote_names_a_new_skill_by_its_frontmatter_or_offers_a_name_add_rejects() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    let pack = GitPack::new(&temp.path().join("git"));
    install(&home, &pack, &["a"]);
    let dir = pack.work.join("skills/folder-name");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: actual-skill\ndescription: Named apart from its folder.\nallowed-tools: [Read, Bash]\n---\nv2\n",
    )
    .unwrap();
    // Some repositories keep the text elsewhere and link each SKILL.md to it.
    let linked = pack.work.join("skills/linked-folder");
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::create_dir_all(pack.work.join("personas")).unwrap();
    let text = git_pack::skill_body("linked-skill", "v2");
    std::fs::write(pack.work.join("personas/linked.md"), text).unwrap();
    std::os::unix::fs::symlink("../../personas/linked.md", linked.join("SKILL.md")).unwrap();
    pack.publish("v2");

    let checked = list(&home, true);

    // The pack also ships `b` and `c`, which are not installed.
    assert_eq!(
        checked.new_upstream,
        ["actual-skill", "b", "c", "linked-skill"]
    );
}

#[test]
fn folder_hash_skips_a_link_loop_like_the_skills_cli_or_drops_the_skill() {
    let temp = tempfile::tempdir().unwrap();
    let skill = temp.path().canonicalize().unwrap().join("s");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), git_pack::skill_body("s", "v1")).unwrap();
    let plain = skills_cli_folder_hash(&RealFs::new(), &skill).unwrap();

    std::os::unix::fs::symlink(".", skill.join("loop")).unwrap();

    assert_eq!(
        skills_cli_folder_hash(&RealFs::new(), &skill).unwrap(),
        plain
    );
}

#[test]
fn folder_hash_ends_a_loop_between_two_sibling_links_or_drops_the_skill() {
    let temp = tempfile::tempdir().unwrap();
    let skill = temp.path().canonicalize().unwrap().join("s");
    for dir in ["a", "b"] {
        std::fs::create_dir_all(skill.join(dir)).unwrap();
        std::fs::write(skill.join(dir).join("note.md"), dir).unwrap();
    }
    std::fs::write(skill.join("SKILL.md"), git_pack::skill_body("s", "v1")).unwrap();
    std::os::unix::fs::symlink("../b", skill.join("a/next")).unwrap();
    std::os::unix::fs::symlink("../a", skill.join("b/next")).unwrap();

    assert!(skills_cli_folder_hash(&RealFs::new(), &skill).is_ok());
}

/// A spawner that cannot find its program, as on a Mac without git.
struct NoProgram;

impl skill_studio_core::ports::ProcessSpawner for NoProgram {
    fn run(
        &self,
        spec: &skill_studio_core::ports::ProcessSpec,
        _: &dyn skill_studio_core::ports::CancelToken,
    ) -> Result<skill_studio_core::ports::ProcessOutput, skill_studio_core::CoreError> {
        Err(skill_studio_core::CoreError::io(
            &spec.program,
            std::io::Error::from(std::io::ErrorKind::NotFound),
        ))
    }
}

/// Fails if a git that cannot start reaches the person as "No such file or
/// directory (os error 2)" instead of the missing-git sentence.
#[test]
fn git_that_cannot_start_is_reported_as_missing_git_or_as_raw_os_text() {
    use skill_studio_core::pack::{PackRemote, RemoteError};
    let remote = GitPackRemote::new(Arc::new(NoProgram));
    let err = remote
        .fetch(
            "https://github.com/owner/pack.git",
            None,
            &skill_studio_core::ports::NeverCancel,
        )
        .unwrap_err();
    assert_eq!(err, RemoteError::GitMissing);
}

/// Flow: `check_updates` on a home with two of a git pack's three skills,
/// before and after the source changes one of them and adds a fourth.
/// Expectation: no pack update while the installed skills are current,
/// although the source has a skill the person left out; then the pack
/// with one skill behind. Skills the home lacks are no update.
#[test]
fn check_updates_lists_a_pack_only_when_an_installed_skill_is_behind() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    let pack = GitPack::new(&temp.path().join("git"));
    install(&home, &pack, &["a", "b"]);

    let mut scope = RuntimeScope::live(home.clone(), home.join("history"));
    scope.projects = ProjectSelection::Explicit { paths: vec![] };
    let mut ports =
        skill_studio_host::default_ports(home.join("leases"), Arc::new(HarnessCatalog::builtin()));
    let spawner =
        Arc::new(RealProcessSpawner::for_home(&home, Vec::new()).with_isolated_home(home.clone()));
    ports.spawner = Some(spawner.clone());
    let rt = Runtime::new(&scope, ports).unwrap();
    let git = GitPackRemote::new(spawner);
    let check = || {
        skill_studio_host::agent_report_reads::check_updates_answer(
            &rt,
            &OpContext::uncancellable(CorrelationId("check-updates".into())),
            &skill_studio_core::agent::check_updates::CheckUpdatesRequest::default(),
            Some(&git),
        )
        .unwrap()
    };

    let current = check();
    assert!(current.packs.is_empty(), "{current:?}");
    assert_eq!(current.packs_unknown, 0, "{current:?}");

    pack.skill("b", "v2");
    pack.skill("d", "v2");
    pack.publish("v2");
    let answer = check();
    assert_eq!(
        answer.packs,
        [skill_studio_core::agent::check_updates::PackUpdateRow {
            source: "owner/pack".into(),
            behind: 1,
        }],
        "{answer:?}"
    );
}

/// Fails every `gh` and `git` call, each only once the other program has
/// been called too, so checks that run one after the other never answer.
#[derive(Default)]
struct GhMeetsGit {
    called: std::sync::Mutex<std::collections::BTreeSet<String>>,
    ready: std::sync::Condvar,
}

impl skill_studio_core::ports::ProcessSpawner for GhMeetsGit {
    fn run(
        &self,
        spec: &skill_studio_core::ports::ProcessSpec,
        _: &dyn skill_studio_core::ports::CancelToken,
    ) -> Result<skill_studio_core::ports::ProcessOutput, skill_studio_core::CoreError> {
        let mut called = self.called.lock().unwrap();
        called.insert(spec.program.clone());
        self.ready.notify_all();
        let wait = std::time::Duration::from_secs(10);
        let (called, _) = self
            .ready
            .wait_timeout_while(called, wait, |called| called.len() < 2)
            .unwrap();
        assert_eq!(called.len(), 2, "only {} was asked", spec.program);
        Ok(skill_studio_core::ports::ProcessOutput {
            status: Some(1),
            stdout: String::new(),
            stderr: "offline".into(),
            timed_out: false,
        })
    }
}

/// Flow: `check_updates` on a home with one skill from a git pack, offline.
/// Expectation: the skill's source and the pack's source are asked at the
/// same time, and the answer lists the skill before the pack.
/// A failure means the person waits for one check and then for the other.
#[test]
fn check_updates_asks_skills_and_packs_at_the_same_time_and_lists_skills_first() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    install(&home, &GitPack::new(&temp.path().join("git")), &["a"]);
    let mut scope = RuntimeScope::live(home.clone(), home.join("history"));
    scope.projects = ProjectSelection::Explicit { paths: vec![] };
    let mut ports =
        skill_studio_host::default_ports(home.join("leases"), Arc::new(HarnessCatalog::builtin()));
    ports.tools = Some(Arc::new(skill_studio_core::testing::FakeToolLookup {
        binaries: [("gh".to_string(), "gh".into())].into(),
    }));
    let spawner = Arc::new(GhMeetsGit::default());
    ports.spawner = Some(spawner.clone());
    let rt = Runtime::new(&scope, ports).unwrap();

    let answer = skill_studio_host::agent_report_reads::check_updates_answer(
        &rt,
        &OpContext::uncancellable(CorrelationId("check-updates".into())),
        &skill_studio_core::agent::check_updates::CheckUpdatesRequest {
            detail: skill_studio_core::agent::AnswerDetail::Full,
            ..Default::default()
        },
        Some(&GitPackRemote::new(spawner)),
    )
    .unwrap();

    let unchecked: Vec<_> = answer.not_checked.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(unchecked, ["a", "owner/pack"], "{answer:?}");
}
