// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! `park`, `unpark` and `remove` take a skill name. A name that matches one
//! copy acts on it; a name that matches more than one lists them and asks
//! for `--id`.

#[allow(dead_code)]
#[path = "support/test_home.rs"]
mod test_home;

use std::path::{Path, PathBuf};
use std::process::Output;

fn write_skill(root: &Path, name: &str) {
    let dir = root.join(".agents/skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: A test skill.\n---\nBody.\n"),
    )
    .unwrap();
}

/// A temp home with `solo` and `gamma` in the shared folder, and a temp
/// project that also has `gamma` in its shared folder.
fn home_and_project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    let project = root.join("project");
    write_skill(&home, "solo");
    write_skill(&home, "gamma");
    write_skill(&project, "gamma");
    (dir, home, project)
}

fn run(home: &Path, args: &[&str]) -> Output {
    test_home::command(env!("CARGO_BIN_EXE_skill-studio"), home)
        .args(args)
        .arg("--home")
        .arg(home)
        .env("HOME", home)
        .env("SKILL_STUDIO_TELEMETRY", "0")
        .output()
        .expect("run skill-studio")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Flow: `park solo`, then `unpark solo`, by name only.
/// Expectation: each exits 0; the folder moves to the parked folder and
/// back.
/// A failure means a user without `--json` still cannot park a skill.
#[test]
fn park_and_unpark_by_name_move_the_one_matching_copy() {
    let (_dir, home, _project) = home_and_project();

    let park = run(&home, &["park", "solo"]);
    assert_eq!(park.status.code(), Some(0), "{}", text(&park.stderr));
    assert!(!home.join(".agents/skills/solo").exists());
    assert!(home
        .join(".agents/skills-parked/universal/solo/SKILL.md")
        .exists());

    let unpark = run(&home, &["unpark", "solo"]);
    assert_eq!(unpark.status.code(), Some(0), "{}", text(&unpark.stderr));
    assert!(home.join(".agents/skills/solo/SKILL.md").exists());
    assert!(!home.join(".agents/skills-parked/universal/solo").exists());
}

/// Flow: `park foo` when the only copy is `~/.codex/skills/foo`, an agent's
/// own folder.
/// Expectation: exits 0 and the folder moves under `skills-parked/codex/`.
/// A failure means a name never matches an agent-folder copy, which scans as
/// an independent copy rather than the shared one.
#[test]
fn park_by_name_moves_a_copy_that_only_exists_in_the_codex_folder() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("home");
    let codex_copy = home.join(".codex/skills/foo");
    std::fs::create_dir_all(&codex_copy).unwrap();
    std::fs::write(
        codex_copy.join("SKILL.md"),
        "---\nname: foo\ndescription: A test skill.\n---\nBody.\n",
    )
    .unwrap();

    let park = run(&home, &["park", "foo"]);
    assert_eq!(park.status.code(), Some(0), "{}", text(&park.stderr));
    assert!(!codex_copy.exists());
    assert!(home
        .join(".agents/skills-parked/codex/foo/SKILL.md")
        .exists());
}

/// Flow: `scan --skill solo`, human output.
/// Expectation: the id of the copy, in the words `park` takes it.
/// A failure means a user has no way to find the id `--id` needs.
#[test]
fn scan_prints_an_id_for_each_copy() {
    let (_dir, home, _project) = home_and_project();
    let json: serde_json::Value =
        serde_json::from_slice(&run(&home, &["scan", "--skill", "solo", "--json"]).stdout).unwrap();
    let id = json["data"]["skills"][0]["deployments"][0]["id"]
        .as_str()
        .unwrap();
    let stdout = text(&run(&home, &["scan", "--skill", "solo"]).stdout);
    assert!(stdout.contains(&format!("--id {id}")), "{stdout}");
}

/// Flow: `park gamma` when the home and a project both have `gamma`.
/// Expectation: exit 2, both paths and both ids listed, a message that
/// names `--id`, and nothing moved. Then `park --id <home copy>` parks
/// only that copy.
/// A failure means a name could park the wrong copy, or an ambiguous name
/// gives no way forward.
#[test]
fn park_with_a_name_that_matches_two_copies_lists_them_and_asks_for_an_id() {
    let (_dir, home, project) = home_and_project();
    let project_arg = project.to_str().unwrap();

    let scan = run(&home, &["scan", "--project", project_arg, "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&scan.stdout).unwrap();
    let gamma = json["data"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == "gamma")
        .unwrap();
    let copies: Vec<(String, String)> = gamma["deployments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["path"].as_str().unwrap().to_string(),
                d["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(copies.len(), 2, "{gamma:?}");

    let park = run(&home, &["park", "gamma", "--project", project_arg]);
    assert_eq!(park.status.code(), Some(2));
    let stderr = text(&park.stderr);
    assert!(stderr.contains("--id"), "{stderr}");
    for (path, id) in &copies {
        assert!(stderr.contains(path), "{path} not listed:\n{stderr}");
        assert!(stderr.contains(id), "{id} not listed:\n{stderr}");
    }
    assert!(home.join(".agents/skills/gamma").exists());
    assert!(project.join(".agents/skills/gamma").exists());

    let home_copy = home.join(".agents/skills/gamma");
    let (_, home_id) = copies
        .iter()
        .find(|(path, _)| Path::new(path) == home_copy)
        .unwrap();
    let park = run(&home, &["park", "--id", home_id, "--project", project_arg]);
    assert_eq!(park.status.code(), Some(0), "{}", text(&park.stderr));
    assert!(home
        .join(".agents/skills-parked/universal/gamma/SKILL.md")
        .exists());
    assert!(project.join(".agents/skills/gamma").exists());
}

/// Flow: `park` with a name no skill has.
/// Expectation: exit 2 and a message that names the skill.
/// A failure means a typo reads as success or as a crash.
#[test]
fn park_with_an_unknown_name_says_so() {
    let (_dir, home, _project) = home_and_project();
    let park = run(&home, &["park", "nope"]);
    assert_eq!(park.status.code(), Some(2));
    assert!(text(&park.stderr).contains("nope"));

    // An unreadable skill is a different answer from a misspelled name.
    let unreadable = home.join(".agents/skills/nope/SKILL.md");
    std::fs::create_dir_all(&unreadable).unwrap();
    let park = run(&home, &["park", "nope", "--json", "--time"]);
    assert_eq!(park.status.code(), Some(4));
    let answer: serde_json::Value = serde_json::from_slice(&park.stdout).unwrap();
    assert_eq!(answer["errors"][0]["code"], "incomplete");
    assert_eq!(answer["timings"]["op"], "park");
}

/// Installs `name` into the home's shared folder, or into `project`'s when
/// given, through `add --method copy`, so Skill Studio records the copy and
/// may remove it.
fn add_copy(home: &Path, project: Option<&Path>, name: &str) {
    std::fs::create_dir_all(home).unwrap();
    if let Some(project) = project {
        std::fs::create_dir_all(project).unwrap();
    }
    let source = tempfile::tempdir().unwrap();
    std::fs::write(
        source.path().join("SKILL.md"),
        format!("---\nname: {name}\ndescription: A test skill.\n---\nBody.\n"),
    )
    .unwrap();
    let mut args = vec!["add", "--method", "copy", "--name", name];
    if let Some(project) = project {
        args.extend(["--project-path", project.to_str().unwrap()]);
    }
    args.push(source.path().to_str().unwrap());
    let add = run(home, &args);
    assert_eq!(add.status.code(), Some(0), "{}", text(&add.stderr));
}

/// `(path, id)` of each copy of `name` that `scan` reports.
fn copies_of(home: &Path, project: &Path, name: &str) -> Vec<(PathBuf, String)> {
    let scan = run(
        home,
        &["scan", "--project", project.to_str().unwrap(), "--json"],
    );
    let json: serde_json::Value = serde_json::from_slice(&scan.stdout).unwrap();
    let skill = json["data"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == name)
        .unwrap_or_else(|| panic!("scan has no {name}: {json}"));
    skill["deployments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                PathBuf::from(d["path"].as_str().unwrap()),
                d["id"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// Flow: `remove kappa` when the home has a hand-placed `kappa` and the
/// project has a `kappa` that `add --method copy` installed.
/// Expectation: exit 0; only the project copy goes, the output names the
/// recovery folder, and the hand-placed copy stays.
/// A failure means a copy Skill Studio may not remove still counts as a
/// match, so the name is called ambiguous or picks a copy that `remove`
/// then refuses.
#[test]
fn remove_by_name_skips_a_hand_placed_copy_and_removes_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    let project = root.join("project");
    write_skill(&home, "kappa");
    add_copy(&home, Some(&project), "kappa");

    let remove = run(
        &home,
        &["remove", "kappa", "--project", project.to_str().unwrap()],
    );
    assert_eq!(remove.status.code(), Some(0), "{}", text(&remove.stderr));
    let stdout = text(&remove.stdout);
    assert!(stdout.contains("recovery folder"), "{stdout}");
    assert!(!project.join(".agents/skills/kappa").exists());
    assert!(home.join(".agents/skills/kappa/SKILL.md").exists());
}

/// Flow: `remove kappa` when the home and the project each have a `kappa`
/// that `add --method copy` installed.
/// Expectation: exit 2, both paths and both ids listed, a message that
/// names `--id`, and nothing removed.
/// A failure means a name could remove the wrong copy.
#[test]
fn remove_with_a_name_that_matches_two_removable_copies_lists_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    let project = root.join("project");
    add_copy(&home, None, "kappa");
    add_copy(&home, Some(&project), "kappa");
    let copies = copies_of(&home, &project, "kappa");
    assert_eq!(copies.len(), 2, "{copies:?}");

    let remove = run(
        &home,
        &["remove", "kappa", "--project", project.to_str().unwrap()],
    );
    assert_eq!(remove.status.code(), Some(2));
    let stderr = text(&remove.stderr);
    assert!(stderr.contains("--id"), "{stderr}");
    for (path, id) in &copies {
        assert!(
            stderr.contains(&path.display().to_string()),
            "{} not listed:\n{stderr}",
            path.display()
        );
        assert!(stderr.contains(id), "{id} not listed:\n{stderr}");
        assert!(
            path.join("SKILL.md").exists(),
            "{} was removed",
            path.display()
        );
    }
}

/// Flow: `remove solo` when the only `solo` was placed by hand.
/// Expectation: exit 2, a message that says `solo` has no copy that can be
/// removed, and the folder stays.
/// A failure means the user gets the op's internal refusal instead of a
/// plain answer, or a hand-placed skill is deleted.
#[test]
fn remove_by_name_with_only_a_hand_placed_copy_says_none_can_be_removed() {
    let (_dir, home, _project) = home_and_project();
    let remove = run(&home, &["remove", "solo"]);
    assert_eq!(remove.status.code(), Some(2));
    let stderr = text(&remove.stderr);
    assert!(
        stderr.contains("solo has no copy that can be removed"),
        "{stderr}"
    );
    assert!(home.join(".agents/skills/solo/SKILL.md").exists());
}

/// Flow: `park --json` of a project copy that the project's repository
/// tracks, then of a home copy that no repository tracks.
/// Expectation: the tracked park exits 0, prints the warning on stderr, and
/// lists it in `data.warnings`; the other park prints no warning and has no
/// `warnings` key. Both copies move.
/// A failure means the CLI hides that the move shows as deleted files in the
/// repository, or warns about a copy the repository does not track.
#[test]
fn park_warns_on_stderr_and_in_json_when_the_project_tracks_the_copy() {
    let (_dir, home, project) = home_and_project();
    write_skill(&project, "tracked");
    let repo = |args: &[&str]| {
        let status = test_home::command("git", &home)
            .args(args)
            .current_dir(&project)
            .env("HOME", &home)
            .status()
            .expect("run the repository tool");
        assert!(status.success(), "{args:?}");
    };
    repo(&["init", "-q"]);
    repo(&["add", ".agents/skills/tracked"]);
    let project_arg = project.to_str().unwrap();

    let park = run(
        &home,
        &["park", "tracked", "--project", project_arg, "--json"],
    );
    assert_eq!(park.status.code(), Some(0), "{}", text(&park.stderr));
    assert!(
        text(&park.stderr).contains("git tracks"),
        "{}",
        text(&park.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&park.stdout).unwrap();
    assert_eq!(
        json["data"]["warnings"].as_array().unwrap().len(),
        1,
        "{json}"
    );
    assert!(!project.join(".agents/skills/tracked").exists());

    let other = run(&home, &["park", "solo", "--json"]);
    assert_eq!(other.status.code(), Some(0), "{}", text(&other.stderr));
    assert!(!text(&other.stderr).contains("git tracks"));
    let json: serde_json::Value = serde_json::from_slice(&other.stdout).unwrap();
    assert!(json["data"].get("warnings").is_none(), "{json}");
}

/// Flow: `unpark solo` when `solo` is on (not parked).
/// Expectation: exit 2, a message that says `solo` has no copy that can be
/// unparked, and the folder stays where it is.
/// A failure means `unpark` by name matches a copy that is not parked.
#[test]
fn unpark_by_name_with_no_parked_copy_says_none_can_be_unparked() {
    let (_dir, home, _project) = home_and_project();
    let unpark = run(&home, &["unpark", "solo"]);
    assert_eq!(unpark.status.code(), Some(2));
    let stderr = text(&unpark.stderr);
    assert!(
        stderr.contains("solo has no copy that can be unparked"),
        "{stderr}"
    );
    assert!(home.join(".agents/skills/solo/SKILL.md").exists());
}

#[test]
fn inherited_agent_home_overrides_do_not_change_the_selected_library() {
    const CHILD_HOME: &str = "SKILL_STUDIO_AMBIENT_HOME_TEST";
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        let environment = test_home::command("/bin/sh", Path::new(&home))
            .args(["-c", "test -z \"$CODEX_HOME$CLAUDE_CONFIG_DIR$GROK_HOME$PI_CODING_AGENT_DIR$XDG_CONFIG_HOME$XDG_DATA_HOME$XDG_STATE_HOME$DOTAGENTS_HOME$SKILL_STUDIO_HOME$SKILL_STUDIO_FIXTURE\""])
            .status().unwrap();
        assert!(
            environment.success(),
            "ambient agent homes reached the child process"
        );
        let scan = run(Path::new(&home), &["scan", "--json"]);
        assert!(scan.status.success());
        let scan: serde_json::Value = serde_json::from_slice(&scan.stdout).unwrap();
        let names: Vec<_> = scan["data"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|skill| skill["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["solo"]);
        let parked = run(Path::new(&home), &["park", "solo", "--json"]);
        assert!(parked.status.success(), "{}", text(&parked.stdout));
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().join("home");
    let foreign = fixture.path().join("foreign");
    write_skill(&home, "solo");
    for root in ["skills", "opencode/skills", "agent/skills"] {
        let skill = foreign.join(root).join("foreign-only");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: foreign-only\ndescription: Foreign fixture\n---\nKeep me.\n",
        )
        .unwrap();
    }
    let mut child = test_home::command(std::env::current_exe().unwrap(), &home);
    child
        .args([
            "--exact",
            "inherited_agent_home_overrides_do_not_change_the_selected_library",
            "--nocapture",
        ])
        .env(CHILD_HOME, &home);
    for key in [
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "GROK_HOME",
        "PI_CODING_AGENT_DIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "DOTAGENTS_HOME",
        "SKILL_STUDIO_HOME",
        "SKILL_STUDIO_FIXTURE",
    ] {
        child.env(key, &foreign);
    }
    let result = child.output().unwrap();
    assert!(
        result.status.success(),
        "{}{}",
        text(&result.stdout),
        text(&result.stderr)
    );
    assert!(home
        .join(".agents/skills-parked/universal/solo/SKILL.md")
        .exists());
    assert_eq!(
        std::fs::read_to_string(foreign.join("skills/foreign-only/SKILL.md")).unwrap(),
        "---\nname: foreign-only\ndescription: Foreign fixture\n---\nKeep me.\n"
    );
}

/// Flow: an earlier Skill Studio turned `gamma` off for pi by parking pi's
/// copy, while Claude Code kept its own. `turn-on gamma --agent pi`, then
/// off and on again.
/// Expectation: the copy is back first, then pi's setting changes. The name
/// is enough each time, though two folders hold `gamma` by then.
/// A failure means a skill turned off before an update stays off.
#[test]
fn turn_on_by_name_restores_a_copy_parked_before_and_then_uses_the_setting() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("home");
    let slot = home.join(".agents/skills-parked/pi");
    for copy in [home.join(".claude/skills/gamma"), slot.join("gamma")] {
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(
            copy.join("SKILL.md"),
            "---\nname: gamma\ndescription: A test skill.\n---\nBody.\n",
        )
        .unwrap();
    }
    for folder in [".agents/skills", ".pi/agent/skills"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    std::fs::create_dir_all(slot.join(".origin")).unwrap();
    std::fs::write(slot.join(".origin/gamma"), ".pi/agent/skills").unwrap();
    let turn = |command: &str| {
        let turned = run(&home, &[command, "gamma", "--agent", "pi"]);
        assert_eq!(turned.status.code(), Some(0), "{}", text(&turned.stderr));
    };
    let pi_skills = || {
        let settings = std::fs::read(home.join(".pi/agent/settings.json")).unwrap();
        serde_json::from_slice::<serde_json::Value>(&settings).unwrap()["skills"].clone()
    };

    turn("turn-on");
    assert!(home.join(".pi/agent/skills/gamma/SKILL.md").is_file());
    assert!(!slot.join("gamma").exists());

    turn("turn-off");
    assert_eq!(pi_skills(), serde_json::json!(["!gamma"]));
    turn("turn-on");
    assert_eq!(pi_skills(), serde_json::Value::Null);
}

/// Flow: `turn-off gamma` by name when only a Claude Code plugin and a Codex
/// plugin ship it.
/// Expectation: Codex's copy goes off with one row that names the plugin's
/// skill. Claude Code is refused with the command that disables the plugin,
/// with `--confirm` too, and `turn-on` with the one that enables it.
/// A failure means the user is told to review a split of a shared skill that
/// does not exist.
#[test]
fn turn_off_by_name_reaches_a_plugin_skill_or_names_the_command_for_the_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("home");
    for agent in ["claude", "codex"] {
        let root = home.join(format!(".{agent}/plugins/cache/mk/plug/1.0.0"));
        let manifest = root.join(format!(".{agent}-plugin/plugin.json"));
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        std::fs::write(manifest, r#"{"name":"plug"}"#).unwrap();
        std::fs::create_dir_all(root.join("skills/gamma")).unwrap();
        std::fs::write(
            root.join("skills/gamma/SKILL.md"),
            "---\nname: gamma\ndescription: A test skill.\n---\nBody.\n",
        )
        .unwrap();
    }

    let codex = run(&home, &["turn-off", "gamma", "--agent", "codex"]);
    assert_eq!(codex.status.code(), Some(0), "{}", text(&codex.stderr));
    let config = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(config.contains("name = \"plug:gamma\""), "{config}");

    let refused = |args: &[&str], command: &str| {
        let claude = run(&home, args);
        assert_ne!(claude.status.code(), Some(0));
        let refused = text(&claude.stderr);
        assert!(refused.contains(command), "{args:?}: {refused}");
    };
    let turn_off = ["turn-off", "gamma", "--agent", "claude-code", "--confirm"];
    refused(&turn_off[..4], "claude plugin disable plug@mk");
    refused(&turn_off, "claude plugin disable plug@mk");
    assert!(!home.join(".claude/settings.json").exists());
    refused(
        &["turn-on", "gamma", "--agent", "claude-code"],
        "claude plugin enable plug@mk",
    );
}

/// Flow: Claude Code's folder holds `gamma` in the home and in a project, and
/// Grok Build reads both. `turn-off gamma --agent grok-build`, then `turn-on`.
/// Expectation: the name is enough each time, and one entry in Grok Build's
/// settings hides both copies.
/// A failure means the command asks which copy, though one setting covers them.
#[test]
fn turn_off_by_name_picks_the_one_setting_that_hides_the_project_copy_too() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (home, project) = (root.join("home"), root.join("project"));
    for place in [&home, &project] {
        let copy = place.join(".claude/skills/gamma");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(
            copy.join("SKILL.md"),
            "---\nname: gamma\ndescription: A test skill.\n---\nBody.\n",
        )
        .unwrap();
    }
    let project = project.to_str().unwrap();
    let turn = |args: &[&str]| {
        let args = [args, &["--agent", "grok-build", "--project", project]].concat();
        let turned = run(&home, &args);
        assert_eq!(turned.status.code(), Some(0), "{}", text(&turned.stderr));
        std::fs::read_to_string(home.join(".grok/config.toml")).unwrap()
    };

    assert!(turn(&["turn-off", "gamma", "--confirm"]).contains("gamma"));
    let scan = run(&home, &["scan", "--json", "--project", project]);
    let scan: serde_json::Value = serde_json::from_slice(&scan.stdout).unwrap();
    let copies = scan["data"]["skills"][0]["deployments"].as_array().unwrap();
    assert_eq!(copies.len(), 2, "{scan}");
    for copy in copies {
        assert_eq!(copy["disabled_readers"], serde_json::json!(["grok-build"]));
    }
    assert!(!turn(&["turn-on", "gamma"]).contains("gamma"));
}

/// Flow: Codex's folder holds `gamma` in the home and in a project, and the
/// user names the project. `turn-off gamma --agent codex`.
/// Expectation: the command asks which copy and writes nothing, because Codex
/// can turn the project's copy off alone; that copy's ID then does so. A copy
/// that pi has only in the project goes off and comes back by name, and no
/// receipt calls it the global copy.
/// A failure means a change meant for one project turns the skill off in all.
#[test]
fn turn_off_by_name_asks_when_codex_can_turn_the_project_copy_off_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (home, project) = (root.join("home"), root.join("project"));
    for place in [&home, &project] {
        let copy = place.join(".codex/skills/gamma");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(
            copy.join("SKILL.md"),
            "---\nname: gamma\ndescription: A test skill.\n---\nBody.\n",
        )
        .unwrap();
    }
    let project = project.to_str().unwrap();
    let scope = ["--agent", "codex", "--project", project];
    let config = home.join(".codex/config.toml");

    let asked = run(
        &home,
        &[&["turn-off", "gamma", "--confirm"], &scope[..]].concat(),
    );
    let error = text(&asked.stderr);
    assert!(error.contains("more than one copy"), "{error}");
    assert!(!config.exists());

    let id = error.lines().find(|line| line.contains("dep:v1/project/"));
    let id = id.and_then(|line| line.split_whitespace().last()).unwrap();
    let off = run(&home, &[&["turn-off", "--id", id], &scope[..]].concat());
    assert_eq!(off.status.code(), Some(0), "{}", text(&off.stderr));
    let config = std::fs::read_to_string(config).unwrap();
    assert!(config.contains(project), "{config}");
    assert!(!config.contains("name = "), "{config}");

    // pi parks its project copy, and what comes back is that copy only.
    let pi_copy = root.join("project/.pi/skills/gamma");
    std::fs::create_dir_all(pi_copy.parent().unwrap()).unwrap();
    std::fs::rename(root.join("project/.codex/skills/gamma"), &pi_copy).unwrap();
    for command in ["turn-off", "turn-on"] {
        let args = [command, "gamma", "--agent", "pi", "--project", project];
        let turned = run(&home, &args);
        assert_eq!(turned.status.code(), Some(0), "{}", text(&turned.stderr));
        assert_eq!(pi_copy.exists(), command == "turn-on");
        let receipt = text(&turned.stdout);
        assert!(!receipt.contains("global copy"), "{receipt}");
    }
}
