//! `pack restore` with the arguments Skill Studio passes to the pinned
//! `skills` tool, which refuses an option its command does not have. The
//! `skills-cli-contract` CI job runs it through its `skills_cli_contract`
//! name filter.

#[path = "../../../crates/skill-studio-core/tests/support/git_pack.rs"]
mod git_pack;

use crate::{headless, test_home::TestHome};

#[test]
#[ignore = "requires npm registry access to fetch the pinned skills CLI"]
fn skills_cli_contract_pack_restore_installs_a_teammates_locked_skill() {
    let test_home = TestHome::default();
    let home = test_home.0.path();
    let upstream = tempfile::tempdir().unwrap();
    let pack = git_pack::GitPack::new(upstream.path());
    let [seed, teammate] = ["seed", "teammate"].map(|name| {
        let project = home.join(name);
        std::fs::create_dir(&project).unwrap();
        project
    });
    let (seed_path, teammate_path) = (seed.to_str().unwrap(), teammate.to_str().unwrap());
    let added = headless::cli(
        home,
        &[
            "pack",
            "add",
            &pack.url,
            "--ref",
            "v1",
            "--skill",
            "a",
            "--project-path",
            seed_path,
            "--json=full",
        ],
    );
    assert_eq!(added["status"], "ok", "{added}");
    let lock = std::fs::read(seed.join("skills-lock.json")).unwrap();
    std::fs::write(teammate.join("skills-lock.json"), &lock).unwrap();
    pack.skill("a", "v2");
    pack.publish("v2");

    let restored = headless::cli(
        home,
        &[
            "pack",
            "restore",
            "--project-path",
            teammate_path,
            "--agent",
            "claude-code",
        ],
    );
    assert_eq!(restored["status"], "ok", "{restored}");
    for root in [".agents/skills", ".claude/skills"] {
        assert_eq!(
            std::fs::read_to_string(teammate.join(root).join("a/SKILL.md")).unwrap(),
            git_pack::skill_body("a", "v1")
        );
    }
    assert_eq!(
        std::fs::read(teammate.join("skills-lock.json")).unwrap(),
        lock
    );
}
