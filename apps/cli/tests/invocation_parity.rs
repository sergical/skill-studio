#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use crate::headless;

const MD: &str = "---\nname: gamma\ndescription: parity\nlicense: 'MIT' # keep\n---\nBody.\n";
const YAML: &str = "interface:\n  display_name: 'Gamma' # keep\npolicy:\n  other: true # keep\n";
fn fixture() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    for root in [".claude/skills", ".codex/skills"] {
        let dir = home.path().join(root).join("gamma");
        std::fs::create_dir_all(dir.join("agents")).unwrap();
        std::fs::write(dir.join("SKILL.md"), MD).unwrap();
        std::fs::write(dir.join("agents/openai.yaml"), YAML).unwrap();
    }
    home
}

#[test]
fn invocation_set_refuses_external_sidecar_instead_of_writing_outside_scope() {
    let home = fixture();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("openai.yaml"), YAML).unwrap();
    let sidecar = home.path().join(".codex/skills/gamma/agents/openai.yaml");
    std::fs::remove_file(&sidecar).unwrap();
    std::os::unix::fs::symlink(outside.path().join("openai.yaml"), &sidecar).unwrap();
    let result = headless::cli(home.path(), &["invocation", "gamma", "--manual"]);
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("symlink"),
        "{result}"
    );
    assert_eq!(
        std::fs::read_to_string(outside.path().join("openai.yaml")).unwrap(),
        YAML
    );
    assert_eq!(
        std::fs::read_to_string(home.path().join(".claude/skills/gamma/SKILL.md")).unwrap(),
        MD
    );
}

// `ln -s ~/dotfiles/agents ~/.agents`: every write to Skill Studio's own files
// there failed with "File exists".
#[test]
fn a_linked_agents_folder_takes_a_change_and_its_undo() {
    let home = tempfile::tempdir().unwrap();
    let real = home.path().join("dotfiles/agents");
    let file = real.join("skills/gamma/SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, MD).unwrap();
    let link = home.path().join(".agents");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let changed = headless::cli(home.path(), &["invocation", "gamma", "--manual"]);
    assert!(changed["undo"].is_string(), "{changed}");
    assert!(changed["failed"].is_null(), "{changed}");
    assert_ne!(std::fs::read_to_string(&file).unwrap(), MD);
    let undone = headless::cli(home.path(), &["undo"]);
    assert!(undone["undo"].is_string(), "{undone}");
    assert!(undone["failed"].is_null(), "{undone}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), MD);
    assert_eq!(std::fs::read_link(&link).unwrap(), real);
}

#[test]
fn a_journal_folder_linked_outside_the_home_takes_no_write() {
    let home = fixture();
    let outside = tempfile::tempdir().unwrap();
    let agents = home.path().join(".agents");
    std::fs::create_dir(&agents).unwrap();
    std::os::unix::fs::symlink(outside.path(), agents.join("skill-studio-journal")).unwrap();

    let result = headless::cli(home.path(), &["invocation", "gamma", "--manual"]);
    assert!(result["error"]["code"].is_string(), "{result}");
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    let skill = home.path().join(".claude/skills/gamma/SKILL.md");
    assert_eq!(std::fs::read_to_string(skill).unwrap(), MD);
}
