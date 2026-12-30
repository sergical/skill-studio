#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::ops;
use skill_studio_core::pack::{
    skills_cli_folder_hash, PackListRequest, PackRemote, PackReport, PackShowRequest, RemoteError,
    RemotePack, RemoteState, SKILLS_CLI_STATE_ROOT,
};
use skill_studio_core::ports::{CancelToken, Ports, Runtime};
use skill_studio_core::scope::ProjectSelection;
use skill_studio_core::testing::golden::{ctx, scope_for};
use skill_studio_core::testing::{
    FakeClock, FakeIds, FakeLease, FixtureBuilder, NoHistory, PanicOnSpawn,
};

const SKILL: &[u8] = b"---\nname: s\ndescription: A test skill.\n---\nBody.\n";
const WRONG_TREE: &str = "0000000000000000000000000000000000000000";

struct PanicRemote;

impl PackRemote for PanicRemote {
    fn fetch(
        &self,
        _: &str,
        _: Option<&str>,
        _: &dyn CancelToken,
    ) -> Result<RemotePack, RemoteError> {
        panic!("pack_list without remote must not reach the network");
    }
}

fn skill(fixture: FixtureBuilder, folder: &str) -> FixtureBuilder {
    fixture
        .dir(folder)
        .file(&format!("{folder}/SKILL.md"), SKILL)
}

fn clean_hash() -> String {
    let fs = skill(FixtureBuilder::new(), "/x").build_fs();
    skills_cli_folder_hash(&fs, Path::new("/x")).unwrap()
}

fn runtime() -> Runtime {
    let mut fixture = FixtureBuilder::new();
    for folder in [
        "/home/.agents/skills/tracked",
        "/home/proj/.agents/skills/pinned",
        "/home/proj/.agents/skills/from-npm",
        "/home/proj/.agents/skills/over-ssh",
        "/home/proj/.agents/skills/dotty",
        "/home/proj/.agents/skills/adopted",
        "/home/proj/.agents/skills/local-one",
        "/home/proj/.agents/plugins/tools/skills/hammer",
        "/home/proj/.agents/plugins/local-tools/skills/wrench",
        "/home/.claude/plugins/cache/vendor-1/plugin-1/1.0.0/skills/plugged",
    ] {
        fixture = skill(fixture, folder);
    }
    let project_lock = format!(
        r#"{{"version":1,"skills":{{
            "pinned":{{"source":"owner/pinned","sourceType":"github","ref":"v1.2","skillPath":"skills/pinned/SKILL.md","computedHash":"{clean}"}},
            "from-npm":{{"source":"node_modules/@acme/skills","sourceType":"node_modules","via":"@acme/skills","computedHash":"{clean}"}},
            "over-ssh":{{"source":"git@github.com:Owner/repo.git","sourceType":"git","sourceUrl":"git@github.com:Owner/repo.git","skillPath":"skills/over-ssh/SKILL.md","computedHash":"{clean}"}},
            "private":{{"source":"team/private","sourceUrl":"https://user:sample-token@git.example.com/team/skills.git?key=test","sourceType":"git","computedHash":"{clean}"}},
            "local-one":{{"source":"vendor/local-one","sourceType":"local","computedHash":"{clean}"}}
        }}}}"#,
        clean = clean_hash()
    );
    let fixture = fixture
        .file(
            "/home/.local/state/skills/.skill-lock.json",
            format!(r#"{{"version":3,"skills":{{"tracked":{{"source":"owner/repo","sourceType":"github","sourceUrl":"https://github.com/owner/repo.git","skillPath":"skills/tracked/SKILL.md","skillFolderHash":"{WRONG_TREE}","installedAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}}}}}}"#).as_bytes(),
        )
        .file(
            "/home/.agents/.skill-lock.json",
            br#"{"version":3,"skills":{"tracked":{"source":"stale/legacy","sourceType":"github","sourceUrl":"","skillFolderHash":"x","installedAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}}}"#,
        )
        .file("/home/proj/skills-lock.json", project_lock.as_bytes())
        .file(
            "/home/proj/agents.toml",
            b"[[skills]]\nname = \"*\"\nsource = \"dot/pack\"\nref = \"v2\"\n\n[[plugins]]\nname = \"tools\"\nsource = \"dot/tools\"\ntargets = [\"claude-code\"]\n\n[[plugins]]\nname = \"local-tools\"\nsource = \"path:../local-tools\"\n",
        )
        .file(
            "/home/proj/agents.lock",
            b"[skills.dotty]\nsource = \"dot/pack\"\nresolved_url = \"https://gitlab.example.com/dot/pack.git\"\nresolved_path = \"skills/dotty\"\n\n[skills.adopted]\nsource = \"path:skills/adopted\"\n",
        )
        .file(
            "/home/.claude/plugins/cache/vendor-1/plugin-1/1.0.0/.claude-plugin/plugin.json",
            br#"{"name":"plugin-1","version":"1.0.0"}"#,
        );
    let ports = Ports {
        fs: Arc::new(fixture.build_fs()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FakeLease::default()),
        history: Arc::new(NoHistory),
        sink: Arc::new(skill_studio_core::testing::RecordingSink::default()),
        spawner: Some(Arc::new(PanicOnSpawn)),
        discovery: None,
        tools: None,
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    let mut scope = scope_for("pack-list", Path::new("/home"));
    scope.projects = ProjectSelection::Explicit {
        paths: vec![PathBuf::from("/home/proj")],
    };
    scope.agent_home_roots.insert(
        SKILLS_CLI_STATE_ROOT.into(),
        PathBuf::from("/home/.local/state/skills"),
    );
    Runtime::new(&scope, ports).unwrap()
}

fn list(project_path: Option<&str>) -> PackReport {
    ops::pack_list(
        &runtime(),
        &ctx(),
        &PackListRequest {
            project_path: project_path.map(PathBuf::from),
            remote: false,
        },
        Some(&PanicRemote),
    )
    .unwrap()
}

#[test]
fn pack_list_without_remote_runs_no_process_and_no_network_or_panics() {
    let report = list(None);
    assert!(report
        .packs
        .iter()
        .all(|p| p.remote == RemoteState::NotChecked && p.new_upstream.is_empty()));
    assert!(
        report.summary.contains("upstream not checked"),
        "{}",
        report.summary
    );
}

#[test]
fn pack_show_keeps_private_git_credentials_out_of_the_shared_command() {
    let shown = ops::pack_show(
        &runtime(),
        &ctx(),
        &PackShowRequest {
            source: "team/private".into(),
            ..PackShowRequest::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(
        shown.packs[0].install_command.as_deref(),
        Some("npx skills add https://git.example.com/team/skills.git --skill private")
    );
}
