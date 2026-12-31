//! A comparison must never import a file through a link or replace either input.
use std::{fs, os::unix::fs::symlink};

use crate::test_home::TestHome;

#[test]
fn comparison_stays_inside_its_inputs_and_a_fresh_destination() {
    let home = TestHome::default();
    let root = home.0.path();
    fs::create_dir_all(root.join("demo/evals/example/graders")).unwrap();
    fs::write(root.join("demo/SKILL.md"), "---\nname: demo\n---\n").unwrap();
    fs::write(root.join("demo/evals/example/prompt.md"), "Say hello").unwrap();
    let grader = root.join("demo/evals/example/graders/hello.md");
    let private = root.join("private.md");
    fs::write(&private, "---\ntype: llm\n---\nPrivate rubric").unwrap();
    symlink(&private, &grader).unwrap();
    let prepare = |dest: &str| {
        home.command(env!("CARGO_BIN_EXE_skill-studio"))
            .current_dir(root)
            .args(["eval", "demo", "--model", "a", "--prepare", dest])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!prepare("plugin"));
    assert!(!root.join("plugin").exists());
    fs::remove_file(&grader).unwrap();
    fs::write(&grader, "---\ntype: llm\n---\nPASS if hello").unwrap();
    assert!(!prepare("demo/plugin"));
    assert!(!root.join("demo/plugin").exists());
    assert!(prepare("plugin"));
    assert!(!prepare("plugin"));
    assert_eq!(
        fs::read(root.join("plugin/evals/example/graders/hello.md")).unwrap(),
        fs::read(grader).unwrap()
    );
}
