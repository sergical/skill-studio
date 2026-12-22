#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
#[path = "support/test_home.rs"]
mod test_home;

fn cli_bin() -> std::path::PathBuf {
    std::env::var_os("SKILL_STUDIO_TEST_BINARY").map_or_else(
        || env!("CARGO_BIN_EXE_skill-studio").into(),
        std::path::PathBuf::from,
    )
}

#[test]
fn doctor_cli_warns_for_external_links_and_errors_for_broken_links_or_reports_a_healthy_scope() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let external = dir.path().join("external");
    let root = home.join(".claude/skills");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    std::fs::write(
        external.join("SKILL.md"),
        "---\nname: dev-skill\ndescription: fixture\n---\n",
    )
    .unwrap();
    let link = root.join("dev-skill");
    std::os::unix::fs::symlink(&external, &link).unwrap();
    let run = |json: bool| {
        let mut command = test_home::command(cli_bin(), &home);
        command.args(["doctor", "--fixture", home.to_str().unwrap()]);
        if json {
            command.arg("--json");
        }
        command
            .env("HOME", &home)
            .env("CODEX_HOME", home.join(".codex"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .output()
            .unwrap()
    };
    for expected in ["warning", "error"] {
        let output = run(true);
        let human = run(false);
        let human = String::from_utf8(human.stdout).unwrap();
        // One entry names the severity, with the link below it from `~`.
        assert!(
            human
                .split("\n\n")
                .any(|entry| entry.starts_with(&format!("{expected}:"))
                    && entry.contains("~/.claude/skills/dev-skill")),
            "{human}"
        );
        let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let links: Vec<_> = envelope["data"]["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["invariant"] == "link_resolves_in_root")
            .collect();
        assert_eq!(links.len(), 1, "{envelope}");
        assert_eq!(links[0]["severity"], expected);
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::remove_file(external.join("SKILL.md")).ok();
        std::fs::remove_dir(&external).ok();
    }
}

#[test]
fn doctor_live_home_reports_old_orphan_fork_and_preserves_active_base_or_skips_data_root() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let forks = home.join(".skill-studio/forks");
    for name in ["orphan", "active"] {
        std::fs::create_dir_all(forks.join(name).join("base")).unwrap();
        std::fs::write(
            forks.join(name).join("base/SKILL.md"),
            format!("---\nname: {name}\ndescription: fixture\n---\n"),
        )
        .unwrap();
    }
    std::fs::create_dir_all(home.join(".agents")).unwrap();
    std::fs::write(
        home.join(".agents/skill-studio.json"),
        serde_json::to_vec(&serde_json::json!({
            "forks": {"active": {}},
            "retained": [
                {"base_dir": forks.join("orphan/base"), "created_at": "2000-01-01T00:00:00Z"},
                {"base_dir": forks.join("active/base"), "created_at": "2000-01-01T00:00:00Z"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let output = test_home::command(cli_bin(), home)
        .args(["doctor", "--home", home.to_str().unwrap(), "--json"])
        .env("HOME", home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = envelope["data"]["violations"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|v| v["path"] == forks.join("orphan/base").to_str().unwrap()
                && v["detail"].as_str().unwrap().contains("older than")),
        "{envelope}"
    );
    assert!(
        !rows
            .iter()
            .any(|v| v["path"] == forks.join("active/base").to_str().unwrap()),
        "{envelope}"
    );
}

/// 61 places times 6 agents once printed 366 blocks, with the findings last.
#[test]
fn doctor_text_names_each_over_budget_agent_once_however_many_projects_it_covers() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let skill = home.join(".claude/skills/large");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        format!("---\nname: large\ndescription: {}\n---\n", "x".repeat(1000)),
    )
    .unwrap();
    std::fs::write(
        home.join(".claude/settings.json"),
        r#"{"skillListingBudgetFraction":0.0001}"#,
    )
    .unwrap();
    let run = |projects: usize| {
        let mut command = test_home::command(cli_bin(), &home);
        command.args(["doctor", "--fixture", home.to_str().unwrap()]);
        for n in 0..projects {
            let project = home.join(format!("src/app-{n}"));
            std::fs::create_dir_all(&project).unwrap();
            command.arg("--project").arg(project);
        }
        let output = command
            .env("HOME", &home)
            .env("CODEX_HOME", home.join(".codex"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stdout).unwrap()
    };
    let (one, many) = (run(1), run(12));
    assert_eq!(one.lines().count(), many.lines().count(), "{many}");
    let warnings: Vec<_> = many
        .lines()
        .filter(|line| line.starts_with("warning:"))
        .collect();
    assert_eq!(warnings.len(), 1, "{many}");
    assert!(
        warnings[0].contains("Claude Code") && warnings[0].contains("12 projects"),
        "{many}"
    );
    assert!(!many.contains(home.to_str().unwrap()), "{many}");
    // The finding and its next step come before the table.
    let (findings, _) = many.split_once("Skill lists").unwrap();
    assert!(findings.starts_with("1 thing needs attention."), "{many}");
    // The command it prints for the list works as printed.
    let (_, listing) = findings.split_once("skill-studio listing ").unwrap();
    let args: Vec<String> = listing
        .lines()
        .next()
        .unwrap()
        .split(' ')
        .map(|word| word.replace('~', home.to_str().unwrap()))
        .collect();
    let listed = test_home::command(cli_bin(), &home)
        .arg("listing")
        .args(["--fixture", home.to_str().unwrap()])
        .args(&args)
        .env("HOME", &home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .unwrap();
    assert!(listed.status.success(), "{args:?}: {listed:?}");
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert!(listed.contains("src/app-"), "not the project's: {listed}");
}

#[test]
fn doctor_text_puts_a_missing_tool_in_the_verdict_and_leaves_a_linked_project_folder_out() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let project = home.join("src/app");
    std::fs::create_dir_all(home.join("shared-skills")).unwrap();
    std::fs::create_dir_all(project.join(".agents")).unwrap();
    std::os::unix::fs::symlink(home.join("shared-skills"), project.join(".agents/skills")).unwrap();
    let run = |scope: &str| {
        let output = test_home::command(cli_bin(), &home)
            .args(["doctor", scope, home.to_str().unwrap(), "--project"])
            .arg(&project)
            .env("HOME", &home)
            // No Node.js, whatever this machine has.
            .env("PATH", home.join("empty"))
            .env("SKILL_STUDIO_TELEMETRY", "0")
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let (status, live) = run("--home");
    assert_eq!(status, Some(1), "{live}");
    let (findings, _) = live.split_once("Tools").unwrap();
    assert!(findings.contains("nodejs.org"), "{live}");
    // A fixture probes no tools, so the linked folder is all there is to say.
    let (status, fixture) = run("--fixture");
    assert_eq!(status, Some(0), "{fixture}");
    assert!(fixture.starts_with("No problems found."), "{fixture}");
}
