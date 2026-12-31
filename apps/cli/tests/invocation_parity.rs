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
    assert_eq!(result["status"], "error", "{result}");
    assert!(
        result["errors"][0]["message"]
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
