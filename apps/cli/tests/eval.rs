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
            .args(["--max-cost-usd", "1"])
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

#[test]
fn scores_and_errors_keep_report_text_and_paths_private() {
    let home = TestHome::default();
    let root = home.0.path();
    let path = root.join("private.json");
    let mut report = serde_json::json!({
        "schemaVersion": 1,
        "cases": [{
            "name": "private case", "prompt": "private prompt",
            "aggregates": {"score": 0.75, "delta": 0.5},
            "arms": {"with": [{"error": null, "evidence": "private response"}],
                     "without": [{"error": null}]}
        }]
    });
    let read = |input: &serde_json::Value, success| {
        fs::write(&path, input.to_string()).unwrap();
        let run = |flags: &[&str]| {
            let out = home
                .command(env!("CARGO_BIN_EXE_skill-studio"))
                .current_dir(root)
                .args(["eval", "--result", "sample=private.json"])
                .args(flags)
                .output()
                .unwrap();
            assert_eq!(out.status.success(), success);
            for stream in [&out.stdout, &out.stderr] {
                assert!(!String::from_utf8_lossy(stream).contains("private"));
            }
            out.stdout
        };
        run(&[]);
        serde_json::from_slice::<serde_json::Value>(&run(&["--json"])).unwrap()
    };
    assert_eq!(
        read(&report, true)["reports"][0]["cases"][0]["without_skill"],
        0.25
    );
    report["cases"][0]["arms"]["without"][0]["error"] = "private failure".into();
    let failed = read(&report, true);
    assert!(failed["reports"][0]["cases"][0]["delta"].is_null());
    report["cases"][0]["aggregates"]["score"] = "private diagnostic".into();
    assert!(read(&report, false)["error"].is_object());
}

#[test]
fn the_printed_commands_lead_to_saved_scores_without_prompts_or_answers() {
    let home = TestHome::default();
    let root = home.0.path();
    let skill = root.join(".claude/skills/demo");
    fs::create_dir_all(skill.join("evals/private-case/graders")).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
    fs::write(skill.join("evals/private-case/prompt.md"), "private prompt").unwrap();
    let grader = skill.join("evals/private-case/graders/a.md");
    fs::write(grader, "---\ntype: llm\n---\nprivate rubric").unwrap();
    let run = |args: &[&str], success: bool| -> serde_json::Value {
        let out = home
            .command(env!("CARGO_BIN_EXE_skill-studio"))
            .current_dir(root)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.success(), success, "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let skill = skill.to_str().unwrap();
    let plan = run(
        &[
            "eval",
            skill,
            "--prepare",
            "cmp",
            "--model",
            "opus,sonnet",
            "--max-cost-usd",
            "1",
        ],
        true,
    );
    let commands = plan["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 2);
    // Do what Claude Code 2.1.358 does with each command: write a report to
    // its folder. A capped run stops early and says so.
    let write_reports = |opus_stopped: bool, sonnet_stopped: bool| {
        for (command, stopped) in commands.iter().zip([opus_stopped, sonnet_stopped]) {
            let words: Vec<&str> = command.as_str().unwrap().split(' ').collect();
            let flag = |name| words[words.iter().position(|w| *w == name).unwrap() + 1];
            assert_eq!(words[..4], ["claude", "plugin", "eval", "cmp"]);
            assert_eq!(flag("--max-cost-usd"), "0.50");
            let report = serde_json::json!({
                "schemaVersion": 1, "startedAt": "2026-12-31T20:01:12.372Z", "costUsd": 0.5,
                "partial": stopped,
                "suite": {"root": "/private/x", "modelOverride": flag("--model"), "judgeModel": "haiku"},
                "cases": [{
                    "name": "private-case", "promptMarkdown": "private prompt",
                    "aggregates": {"score": 1, "delta": 0.75},
                    "arms": {"with": [{"error": null, "graders": [{"explanation": "private answer"}]}],
                             "without": [{"error": null}]}
                }]
            });
            let folder = root.join(flag("--output-dir"));
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("aggregate-result.json"), report.to_string()).unwrap();
        }
    };
    write_reports(true, true);
    let none = run(&["eval", "--save", "cmp"], false);
    assert_eq!(none["left_out"].as_array().unwrap().len(), 2);
    assert!(none["error"].is_object());
    write_reports(false, true);
    assert_eq!(run(&["eval", "--save", "cmp"], true)["saved"], 1);
    write_reports(false, false);
    assert_eq!(run(&["eval", "--save", "cmp"], true)["saved"], 1);
    let store = fs::read_to_string(root.join(".agents/skill-evals.json")).unwrap();
    assert!(!store.contains("private"), "{store}");
    let shown = run(&["show", "demo"], true).to_string();
    assert_eq!(
        shown.matches(r#""without_skill":0.25"#).count(),
        2,
        "{shown}"
    );
}
