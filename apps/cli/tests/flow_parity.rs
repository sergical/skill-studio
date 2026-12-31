#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::headless;
use crate::undo_fixtures;

use serde_json::{json, Value};
use std::path::PathBuf;

fn files_under(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && !path.is_symlink() {
            files.extend(files_under(&path));
        }
        files.push(path);
    }
    files.sort();
    files
}

#[derive(Clone, Copy)]
enum Surface {
    Cli,
    Mcp,
}

/// Verdict, installed version and newest version for one named skill.
fn skill_update<'a>(report: &'a Value, name: &str) -> (&'a Value, &'a Value, &'a Value) {
    assert!(
        report.get("error").is_none() && report["partial"] != true,
        "{report}"
    );
    let row = report["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("{report}"));
    (&row["currency"], &row["installed"], &row["latest"])
}

struct Fixture {
    home: tempfile::TempDir,
    surface: Surface,
}

impl Fixture {
    fn new(surface: Surface) -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
            surface,
        }
    }
    fn md(name: &str, body: &str) -> String {
        format!("---\nname: {name}\ndescription: a parity fixture\n---\n{body}\n")
    }
    fn source(&self, name: &str, body: &str) -> PathBuf {
        let dir = self.home.path().join("sources").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), Self::md(name, body)).unwrap();
        dir
    }
    fn call(&self, args: &[&str], tool: &str, operation: &str, input: &Value) -> Value {
        let result = self.raw(args, tool, operation, input);
        assert!(
            matches!(result["status"].as_str(), Some("ok" | "issues_found")),
            "{operation}: {result}"
        );
        assert_eq!(result["operation"], operation, "{result}");
        assert!(result["errors"].as_array().unwrap().is_empty(), "{result}");
        assert!(!result["data"].is_null(), "{result}");
        result
    }
    /// A write that answers in schema 2 over MCP: the CLI's envelope, or
    /// the MCP answer, each checked to have succeeded.
    fn write(&self, args: &[&str], tool: &str, operation: &str, input: &Value) -> Value {
        match self.surface {
            Surface::Cli => self.call(args, tool, operation, input),
            Surface::Mcp => {
                let answer = self.raw(args, tool, operation, input);
                assert!(answer.get("error").is_none(), "{tool}: {answer}");
                assert!(answer.get("failed").is_none(), "{tool}: {answer}");
                answer
            }
        }
    }
    fn raw(&self, args: &[&str], tool: &str, operation: &str, input: &Value) -> Value {
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())];
        self.raw_with_env(args, tool, operation, input, &env)
    }
    fn raw_with_env(
        &self,
        args: &[&str],
        tool: &str,
        operation: &str,
        input: &Value,
        env: &[(String, String)],
    ) -> Value {
        match self.surface {
            Surface::Cli if operation == "scan" => headless::cli(self.home.path(), args),
            Surface::Cli => headless::cli_with_env(self.home.path(), args, env),
            Surface::Mcp => {
                let rpc = if operation == "scan" {
                    headless::mcp(self.home.path(), tool, input)
                } else {
                    headless::mcp_with_env(self.home.path(), tool, input, env)
                };
                assert!(rpc["error"].is_null(), "{tool}: {rpc}");
                assert!(
                    rpc["result"]["structuredContent"].is_object(),
                    "{tool}: {rpc}"
                );
                rpc["result"]["structuredContent"].clone()
            }
        }
    }
    fn events(&self) -> Value {
        match self.surface {
            Surface::Cli => {
                self.call(&["events"], "list_events", "list_events", &json!({}))["data"].clone()
            }
            Surface::Mcp => {
                let answer = self.raw(
                    &[],
                    "history",
                    "list_events",
                    &json!({"since":"1970-01-01","detail":"full"}),
                );
                assert!(
                    answer.get("error").is_none()
                        && answer["partial"] != true
                        && answer["changes"].is_array(),
                    "{answer}"
                );
                answer["changes"].clone()
            }
        }
    }
    fn check_updates(&self, skills: &[&str], env: &[(String, String)]) -> Value {
        let mut args = vec!["outdated", "--detail", "full"];
        args.extend(skills.iter().flat_map(|skill| ["--skill", skill]));
        let input = json!({"skills": skills, "detail": "full"});
        self.raw_with_env(&args, "check_updates", "outdated", &input, env)
    }
    fn install(&self, name: &str) -> Value {
        let source = self.source(name, "Original");
        self.write(&["add", source.to_str().unwrap(), "--method", "copy", "--name", name], "install", "install",
            &json!({"skill":name,"method":"copy","files":[{"relative_path":"SKILL.md","contents":Self::md(name,"Original").as_bytes()}]}))
    }
    fn show_pack(&self, source: &str, remote: bool, env: &[(String, String)]) -> Value {
        self.show_pack_as(source, source, remote, env)
    }
    fn show_pack_as(
        &self,
        source: &str,
        shown_source: &str,
        remote: bool,
        env: &[(String, String)],
    ) -> Value {
        let mut args = vec!["pack", "show", source, "--detail", "full"];
        let (tool, input) = if remote {
            args.push("--remote");
            ("check_updates", json!({"pack":source,"detail":"full"}))
        } else {
            ("packs", json!({"source":source,"detail":"full"}))
        };
        let shown = self.raw_with_env(&args, tool, "pack_show", &input, env);
        assert!(shown.get("error").is_none(), "{shown}");
        assert_ne!(shown["partial"], true, "{shown}");
        assert!(shown.get("packs_unknown").is_none(), "{shown}");
        let pack = &shown["packs"][0];
        assert_eq!(pack["source"], shown_source, "{shown}");
        pack.clone()
    }
    fn path(&self, name: &str) -> PathBuf {
        self.home
            .path()
            .join(".agents/skills")
            .join(name)
            .join("SKILL.md")
    }
    fn deployment(&self, kind: &str) -> String {
        let scan = self.call(&["scan"], "scan", "scan", &json!({}));
        scan["data"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "gamma")
            .unwrap()["deployments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["root"]["kind"]["kind"] == kind)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

/// A teammate has installed a skill-bearing npm dependency, but has no project lock yet.
fn restore_npm_pack(f: &Fixture) {
    use std::os::unix::fs::PermissionsExt;
    let home = f.home.path();
    let project = home.join("teammate");
    let bundled = project.join("node_modules/team-pack/skills/bundled");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bundled).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        project.join("node_modules/team-pack/package.json"),
        r#"{"name":"team-pack","version":"1.0.0"}"#,
    )
    .unwrap();
    let contents = Fixture::md("bundled", "Shipped with the package");
    std::fs::write(bundled.join("SKILL.md"), &contents).unwrap();
    std::fs::write(
        project.join("package.json"),
        r#"{"dependencies":{"team-pack":"1.0.0"}}"#,
    )
    .unwrap();
    let hash = skill_studio_core::pack::skills_cli_folder_hash(
        &skill_studio_host::RealFs::new(),
        &bundled,
    )
    .unwrap();
    let row = json!({"source":"team-pack","sourceType":"node_modules","version":"1.0.0","skillPath":"skills/bundled/SKILL.md","computedHash":hash});
    std::fs::write(
        home.join("owner-lock"),
        json!({"version":2,"skills":{"bundled":row}}).to_string(),
    )
    .unwrap();
    let sync = r#"#!/bin/sh
set -eu
case " $* " in *" sync "*) ;; *) exit 3 ;; esac
test -f node_modules/team-pack/skills/bundled/SKILL.md
mkdir -p .agents/skills
ln -s ../../node_modules/team-pack/skills/bundled .agents/skills/bundled
cp "$HOME/owner-lock" skills-lock.json
printf '\n# skills:start\n/.agents/skills/bundled\n# skills:end\n' >> .gitignore
"#;
    let ignore = project.join(".gitignore");
    std::fs::write(&ignore, "node_modules\n").unwrap();
    for (name, script) in [("npx", sync), ("node", "#!/bin/sh\nexit 0\n")] {
        let file = bin.join(name);
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    let args = [
        "pack",
        "restore",
        "--project-path",
        project.to_str().unwrap(),
    ];
    let mut preview_args = args.to_vec();
    preview_args.push("--dry-run");
    let preview = f.raw_with_env(
        &preview_args,
        "pack_restore",
        "pack_restore",
        &json!({"project_path":project,"dry_run":true}),
        &env,
    );
    assert_eq!(preview["data"]["steps"][0]["skill"], "bundled", "{preview}");
    let lock = project.join("skills-lock.json");
    let installed = project.join(".agents/skills/bundled");
    assert!(!lock.exists() && !installed.is_symlink());
    let result = f.raw_with_env(
        &args,
        "pack_restore",
        "pack_restore",
        &json!({"project_path":project}),
        &env,
    );
    assert_eq!(
        std::fs::read_to_string(installed.join("SKILL.md")).unwrap(),
        contents
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&lock).unwrap()).unwrap()["skills"]
            ["bundled"],
        row
    );
    // A fully restored dependency can be checked again even when npx is unavailable.
    std::fs::write(bin.join("npx"), "#!/bin/sh\nexit 1\n").unwrap();
    let repeat = f.raw_with_env(
        &args,
        "pack_restore",
        "pack_restore",
        &json!({"project_path":project}),
        &env,
    );
    assert_eq!(
        repeat["data"]["steps"][0]["state"]["state"], "skipped",
        "{repeat}"
    );
    let event = result["data"]["steps"][0]["state"]["event_id"]
        .as_str()
        .unwrap();
    let undo = |event: &str| {
        let undo = f.raw_with_env(
            &[
                "restore",
                "--event-id",
                event,
                "--project",
                project.to_str().unwrap(),
            ],
            "restore_event",
            "restore_event",
            &json!({"event_id":event}),
            &env,
        );
        assert_eq!(undo["status"], "ok", "{undo}");
        undo["data"]["restore_event_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let state = || {
        let lock: Value = serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
        (
            std::fs::read_link(&installed).ok(),
            lock["skills"]["bundled"].clone(),
            std::fs::read_to_string(&ignore).unwrap(),
        )
    };
    let restored = state();
    let undone = undo(event);
    assert_eq!(state(), (None, Value::Null, "node_modules\n".into()));
    assert_eq!(
        std::fs::read_to_string(bundled.join("SKILL.md")).unwrap(),
        contents
    );
    undo(&undone);
    assert_eq!(state(), restored);
}

fn pack_installer_env(home: &std::path::Path, installer: &str) -> [(String, String); 1] {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for (name, script) in [("npx", installer), ("node", "#!/bin/sh\necho v22.20.0\n")] {
        let file = bin.join(name);
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))]
}

#[test]
fn removing_a_pack_selects_only_the_requested_git_host() {
    let f = Fixture::new(Surface::Cli);
    let home = f.home.path();
    let project = home.join("project");
    let env = pack_installer_env(home, "#!/bin/sh\nexit 1\n");
    for (root, host) in [(home, "github"), (project.as_path(), "gitlab")] {
        let folder = root.join(".agents/skills/review");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), Fixture::md("review", host)).unwrap();
        let dir = if root == home {
            root.join(".agents")
        } else {
            root.to_owned()
        };
        std::fs::write(dir.join("agents.toml"), format!("defaultRepositorySource = \"{host}\"\n[[skills]]\nname = \"review\"\nsource = \"team/kit\"\n")).unwrap();
        std::fs::write(dir.join("agents.lock"), format!("[skills.review]\nsource = \"team/kit\"\nresolved_url = \"https://{host}.com/team/kit\"\nresolved_path = \"skills/review\"\n")).unwrap();
    }
    let plan = |source: &str| {
        headless::cli_with_env(
            home,
            &[
                "pack",
                "remove",
                source,
                "--dry-run",
                "--project",
                project.to_str().unwrap(),
            ],
            &env,
        )
    };
    let ambiguous = plan("team/kit");
    assert_eq!(
        ambiguous["errors"][0]["code"], "invalid_request",
        "{ambiguous}"
    );
    let selected = plan("gitlab.com/team/kit");
    let steps = selected["data"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{selected}");
    assert_eq!(steps[0]["scope"]["scope"], "project");
    assert_eq!(steps[0]["state"]["state"], "planned");
}

/// `npx skills add --agent claude-code` writes only `.claude/skills` and the
/// lock row. Both surfaces refused to remove such a skill.
fn remove_a_skill_added_for_one_agent(f: &Fixture) {
    let home = f.home.path();
    let solo = home.join(".claude/skills/solo/SKILL.md");
    std::fs::create_dir_all(solo.parent().unwrap()).unwrap();
    std::fs::create_dir_all(home.join(".agents")).unwrap();
    std::fs::write(&solo, Fixture::md("solo", "For Claude Code")).unwrap();
    let lock = home.join(".agents/.skill-lock.json");
    let row = json!({"source":"acme/team","sourceType":"github","sourceUrl":"https://github.com/acme/team",
        "skillFolderHash":"","installedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z"});
    std::fs::write(
        &lock,
        json!({"version":3,"skills":{"solo":row}}).to_string(),
    )
    .unwrap();
    let installer = r#"#!/bin/sh
set -eu
case " $* " in *" remove solo "*) ;; *) exit 3 ;; esac
rm -r "$HOME/.claude/skills/solo"
echo '{"version":3,"skills":{}}' > "$HOME/.agents/.skill-lock.json"
"#;
    let env = pack_installer_env(home, installer);
    let state = || {
        let lock: Value = serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
        (std::fs::read(&solo).ok(), lock["skills"]["solo"].clone())
    };
    let before = state();
    let remove = |dry_run| {
        f.raw_with_env(
            &["remove", "solo"],
            "remove",
            "remove",
            &json!({"skills":["solo"],"where":"global/claude-code","dry_run":dry_run}),
            &env,
        )
    };
    if matches!(f.surface, Surface::Mcp) {
        let preview = remove(true).to_string();
        assert!(preview.contains("~/.claude/skills/solo"), "{preview}");
        assert_eq!(state(), before);
    }
    let removed = remove(false);
    assert_eq!(state(), (None, Value::Null), "{removed}");
    let undone = match f.surface {
        Surface::Cli => f.raw(&["undo"], "undo", "undo", &json!({})),
        Surface::Mcp => f.raw(&[], "undo", "undo", &json!({"handle":removed["undo"]})),
    };
    assert_eq!(state(), before, "{undone}");
}

fn remove_pack(f: &Fixture) {
    let home = f.home.path();
    let names = ["review", "triage", "draft"];
    let mut lock = json!({"version":3,"skills":{}});
    for name in names {
        let folder = f.path(name).parent().unwrap().to_owned();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(f.path(name), Fixture::md(name, "Original")).unwrap();
        let hash = skill_studio_core::pack::skills_cli_folder_hash(
            &skill_studio_host::RealFs::new(),
            &folder,
        )
        .unwrap();
        lock["skills"][name] = json!({
            "source":"acme/team","sourceType":"github","sourceUrl":"https://github.com/acme/team",
            "skillFolderHash":hash,"installedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z"
        });
    }
    std::fs::write(f.path("draft"), Fixture::md("draft", "My edits")).unwrap();
    let lock_path = home.join(".agents/.skill-lock.json");
    std::fs::write(&lock_path, lock.to_string()).unwrap();
    let kept = json!({"version":3,"skills":{"draft":lock["skills"]["draft"]}});
    std::fs::write(home.join("kept"), kept.to_string()).unwrap();
    let installer = r#"#!/bin/sh
set -eu
for name in "$@"; do
  case "$name" in review|triage|draft) rm -r "$HOME/.agents/skills/$name";; esac
done
cp "$HOME/kept" "$HOME/.agents/.skill-lock.json"
"#;
    let env = pack_installer_env(home, installer);
    let remove = |preview| {
        let mut args = vec!["pack", "remove", "acme/team"];
        if preview {
            args.push("--dry-run");
        }
        f.raw_with_env(
            &args,
            "remove_pack",
            "pack_remove",
            &json!({"pack":"acme/team","dry_run":preview}),
            &env,
        )
    };
    let preview = remove(true);
    let planned = match f.surface {
        Surface::Cli => preview["data"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["state"]["state"] == "planned")
            .collect::<Vec<_>>(),
        Surface::Mcp => preview["changed"].as_array().unwrap().iter().collect(),
    };
    assert_eq!(planned.len(), 2, "{preview}");
    for name in ["review", "triage"] {
        assert!(planned.iter().any(|row| row["skill"] == name), "{preview}");
    }
    assert!(names.iter().all(|name| f.path(name).exists()));
    let removed = remove(false);
    assert!(
        !f.path("review").exists() && !f.path("triage").exists(),
        "{removed}"
    );
    let draft = || std::fs::read_to_string(f.path("draft")).unwrap();
    assert_eq!(draft(), Fixture::md("draft", "My edits"));
    match f.surface {
        Surface::Cli => {
            f.raw(&["undo"], "undo", "undo", &json!({}));
        }
        Surface::Mcp => {
            f.write(&[], "undo", "undo", &json!({"handle":removed["undo"]}));
        }
    }
    for name in ["review", "triage"] {
        assert_eq!(
            std::fs::read_to_string(f.path(name)).unwrap(),
            Fixture::md(name, "Original")
        );
    }
    assert_eq!(draft(), Fixture::md("draft", "My edits"));
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(lock_path).unwrap()).unwrap(),
        lock
    );
}

fn install_pack(f: &Fixture) {
    let installer = r#"#!/bin/sh
set -eu
mkdir -p "$HOME/.agents/skills"
while [ "$#" -gt 0 ]; do
  if [ "$1" = --skill ]; then
    shift
    cp -R "$HOME/sources/$1" "$HOME/.agents/skills/"
  fi
  shift
done
"#;
    let env = pack_installer_env(f.home.path(), installer);
    let names = ["review", "triage"];
    for name in names {
        f.source(name, "Team instructions");
    }
    let install = |preview| {
        let mut args = vec![
            "pack",
            "add",
            "acme/team",
            "--skill",
            "review",
            "--skill",
            "triage",
        ];
        if preview {
            args.push("--dry-run");
        }
        f.raw_with_env(
            &args,
            "install",
            "pack_add",
            &json!({"pack":"acme/team","skills":names,"dry_run":preview}),
            &env,
        )
    };
    let preview = install(true);
    let planned = match f.surface {
        Surface::Cli => &preview["data"]["steps"],
        Surface::Mcp => &preview["changed"],
    };
    for name in names {
        assert!(
            planned
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["skill"] == name),
            "{preview}"
        );
        assert!(!f.path(name).exists());
    }
    let installed = install(false);
    for name in names {
        assert_eq!(
            std::fs::read_to_string(f.path(name)).unwrap(),
            Fixture::md(name, "Team instructions")
        );
    }
    match f.surface {
        Surface::Mcp => {
            f.write(
                &[],
                "undo",
                "restore_event",
                &json!({"handle":installed["undo"]}),
            );
        }
        Surface::Cli => {
            for step in installed["data"]["steps"].as_array().unwrap().iter().rev() {
                let id = step["state"]["event_id"].as_str().unwrap();
                f.call(
                    &["restore", "--event-id", id],
                    "restore_event",
                    "restore_event",
                    &json!({"event_id":id}),
                );
            }
        }
    }
    for name in names {
        assert!(
            !f.path(name).parent().unwrap().exists(),
            "Undo left {name} behind"
        );
    }
}

fn restore_project_packs(f: &Fixture) {
    use std::os::unix::fs::PermissionsExt;
    let home = f.home.path();
    let project = home.join("teammate");
    let source = f.source("team-onboarding", "Team instructions");
    let bin = home.join("bin");
    for path in [&bin, &project] {
        std::fs::create_dir_all(path).unwrap();
    }
    let hash =
        skill_studio_core::pack::skills_cli_folder_hash(&skill_studio_host::RealFs::new(), &source)
            .unwrap();
    let lock = json!({"version":2,"skills":{"team-onboarding":{
        "source":"acme/team","sourceType":"github","ref":"team-v1","computedHash":hash
    }}})
    .to_string();
    let lock_path = project.join("skills-lock.json");
    std::fs::write(&lock_path, &lock).unwrap();
    let installer = r#"#!/bin/sh
set -eu
case " $* " in *" install --frozen-lockfile "*) ;; *) exit 3 ;; esac
mkdir -p .agents/skills .claude/skills
cp -R "$HOME/sources/team-onboarding" .agents/skills/
ln -s ../../.agents/skills/team-onboarding .claude/skills/team-onboarding
"#;
    for (name, script) in [("npx", installer), ("node", "#!/bin/sh\nexit 0\n")] {
        let path = bin.join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    let args = [
        "pack",
        "restore",
        "--project-path",
        project.to_str().unwrap(),
        "--agent",
        "claude-code",
    ];
    let request =
        |dry_run| json!({"project_path":project,"agents":["claude-code"],"dry_run":dry_run});
    let mut preview_args = args.to_vec();
    preview_args.push("--dry-run");
    let preview = f.raw_with_env(
        &preview_args,
        "pack_restore",
        "pack_restore",
        &request(true),
        &env,
    );
    let live = project.join(".agents/skills/team-onboarding");
    let link = project.join(".claude/skills/team-onboarding");
    assert_eq!(
        preview["data"]["steps"][0]["state"]["state"], "planned",
        "{preview}"
    );
    assert!(!live.exists() && !link.is_symlink());
    let installed = f.raw_with_env(&args, "pack_restore", "pack_restore", &request(false), &env);
    assert_eq!(
        installed["data"]["steps"][0]["state"]["state"], "done",
        "{installed}"
    );
    assert_eq!(
        std::fs::read(link.join("SKILL.md")).unwrap(),
        std::fs::read(source.join("SKILL.md")).unwrap()
    );
    assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), lock);
    let event = installed["data"]["steps"][0]["state"]["event_id"]
        .as_str()
        .unwrap();
    let restored = f.raw_with_env(
        &[
            "restore",
            "--event-id",
            event,
            "--project",
            project.to_str().unwrap(),
        ],
        "restore_event",
        "restore_event",
        &json!({"event_id":event}),
        &env,
    );
    assert_eq!(restored["status"], "ok", "{restored}");
    assert!(!live.exists() && !link.is_symlink());
    assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), lock);

    f.raw_with_env(&args, "pack_restore", "pack_restore", &request(false), &env);
    let skill_file = live.join("SKILL.md");
    let edits = Fixture::md("team-onboarding", "Our local instructions");
    std::fs::write(&skill_file, &edits).unwrap();
    std::fs::remove_file(&link).unwrap();
    let refused = f.raw_with_env(&args, "pack_restore", "pack_restore", &request(false), &env);
    assert_eq!(refused["errors"][0]["code"], "drift_conflict", "{refused}");
    assert_eq!(std::fs::read_to_string(skill_file).unwrap(), edits);
    assert!(!link.is_symlink());
}

/// `agents.toml` pins `deploy` to the commit an update in the app left, and
/// the source has a newer one. `update deploy` says which commit the pin moves
/// to before it runs, then moves it and installs the newer files. The Git
/// source and the surface calls are real; the stand-in for `dotagents install`
/// installs what `ref` names, as dotagents does.
fn update_moves_commit_pin(f: &Fixture) {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    let home = f.home.path();
    let upstream = home.join("upstream");
    let package = upstream.join("skills/deploy");
    let (bin, agents) = (home.join("bin"), home.join(".agents"));
    for dir in [&package, &bin, &agents.join("skills/deploy")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let commit = |body: &str, contents: &str| {
        std::fs::write(package.join("SKILL.md"), contents).unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                body,
            ],
        ] {
            let git = Command::new("git")
                .current_dir(&upstream)
                .args(args)
                .status();
            assert!(git.unwrap().success());
        }
        let head = Command::new("git")
            .current_dir(&upstream)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8(head.stdout).unwrap().trim().to_owned()
    };
    let installed = commit("Installed", &Fixture::md("deploy", "Installed"));
    let manifest_path = agents.join("agents.toml");
    let manifest = format!(
        "[[skills]]\nname = \"deploy\"\nsource = \"fixture/pack\"\nref = \"{installed}\"\n"
    );
    std::fs::write(&manifest_path, &manifest).unwrap();
    std::fs::write(
        agents.join("agents.lock"),
        format!("[skills.deploy]\nsource = \"fixture/pack\"\nresolved_url = \"https://github.com/fixture/pack.git\"\nresolved_commit = \"{installed}\"\nresolved_path = \"skills/deploy\"\n"),
    )
    .unwrap();
    std::fs::write(f.path("deploy"), Fixture::md("deploy", "Installed")).unwrap();
    let manual = Fixture::md("deploy", "Newest").replacen(
        "---\n",
        "---\ndisable-model-invocation: true\n",
        1,
    );
    let newest = commit("Newest", &manual);
    std::fs::write(
        home.join(".gitconfig"),
        format!(
            "[url \"file://{}\"]\n    insteadOf = https://github.com/fixture/pack.git\n",
            upstream.display()
        ),
    )
    .unwrap();
    let install = r#"#!/bin/sh
set -eu
cd "$HOME/.agents"
case " $* " in *" install "*) ;; *) exit 1 ;; esac
ref=$(sed -n 's/^ref = "\(.*\)"$/\1/p' agents.toml)
mkdir -p skills/deploy
git -C "$(dirname "$0")/../upstream" show "$ref:skills/deploy/SKILL.md" > skills/deploy/SKILL.md
printf '[skills.deploy]\nsource = "fixture/pack"\nresolved_url = "https://github.com/fixture/pack.git"\nresolved_commit = "%s"\nresolved_path = "skills/deploy"\n' "$ref" > agents.lock
"#;
    for (name, content) in [("npx", install), ("node", "#!/bin/sh\necho v22.20.0\n")] {
        let path = bin.join(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    let update = |dry_run: bool| {
        let args: &[&str] = if dry_run {
            &["update", "deploy", "--dry-run"]
        } else {
            &["update", "deploy"]
        };
        let request = json!({"skills":["deploy"],"dry_run":dry_run});
        let answer = f.raw_with_env(args, "update", "pack_update", &request, &env);
        let told = match f.surface {
            Surface::Cli => answer["data"]["summary"].to_string(),
            Surface::Mcp => answer["warnings"].to_string(),
        };
        if dry_run {
            let notice = match f.surface {
                Surface::Cli => answer["data"]["steps"][0]["invocation_change"].to_string(),
                Surface::Mcp => told.clone(),
            };
            assert!(notice.contains("manual"), "{answer}");
        }
        let names = |commit: &str| told.contains(&commit[..7]);
        assert!(names(&installed) && names(&newest), "{answer}");
    };

    update(true);
    assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), manifest);
    update(false);
    assert_eq!(
        std::fs::read_to_string(&manifest_path).unwrap(),
        manifest.replace(&installed, &newest)
    );
    assert_eq!(std::fs::read_to_string(f.path("deploy")).unwrap(), manual);
}

/// The fake install tool owns the manifest and can delete the entire live folder, as
/// dotagents does. The Git remote, disk, registry, journal and surface calls are real.
fn fork_and_restore(f: &Fixture, flow: &str) {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    let home = f.home.path();
    let upstream = home.join("upstream");
    let package = upstream.join("skills/editable");
    let bin = home.join("bin");
    let agents = home.join(".agents");
    let source = "fixture/pack";
    let original = Fixture::md("editable", "Upstream body");
    let retry_add = flow == "Repeat Add after Fork";
    let edits = if retry_add {
        original.clone()
    } else {
        Fixture::md("editable", "My edits")
    };
    for dir in [&package, &bin, &agents] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(package.join("SKILL.md"), &original).unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "upstream",
        ],
    ] {
        assert!(Command::new("git")
            .current_dir(&upstream)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let commit = Command::new("git")
        .current_dir(&upstream)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let sha = String::from_utf8(commit.stdout).unwrap();
    // The short source is identical on both hosts. Only the installed host
    // has the upstream guide the Pull flow expects to merge.
    let gitlab = flow == "Pull fork upstream";
    let host = if gitlab { "gitlab.com" } else { "github.com" };
    let url = format!("https://{host}/{source}.git");
    let declaration = if flow == "Fork a wildcard skill" {
        "*"
    } else {
        "editable"
    };
    let declared = if flow == "Update a pack with a local fork" {
        url.as_str()
    } else {
        source
    };
    let mut manifest = format!("[[skills]]\nname = \"{declaration}\"\nsource = \"{declared}\"\n");
    if matches!(
        flow,
        "Pull fork upstream" | "Update a pack with a local fork"
    ) {
        // A fork cut from a pinned commit still takes later updates.
        manifest += &["ref = \"", sha.trim(), "\"\n"].concat();
    }
    if gitlab {
        manifest.insert_str(0, "defaultRepositorySource = \"gitlab\"\n");
    }
    let lock = format!("[skills.editable]\nsource = \"{declared}\"\nresolved_url = \"{url}\"\nresolved_commit = \"{}\"\nresolved_path = \"skills/editable\"\n",sha.trim());
    if !retry_add {
        std::fs::create_dir_all(agents.join("skills/editable")).unwrap();
        std::fs::write(agents.join("agents.toml"), &manifest).unwrap();
        std::fs::write(agents.join("agents.lock"), &lock).unwrap();
        std::fs::write(f.path("editable"), &edits).unwrap();
    }
    std::fs::write(home.join("saved-lock"), &lock).unwrap();
    std::fs::write(home.join("saved-manifest"), &manifest).unwrap();
    let git_config = home.join(".gitconfig");
    std::fs::write(
        &git_config,
        format!(
            "[url \"file://{}\"]\n    insteadOf = {url}\n[url \"file:///nonexistent/\"]\n    insteadOf = https://github.com/\n",
            upstream.display()
        ),
    )
    .unwrap();
    let script = r#"#!/bin/sh
set -eu
cd "$HOME/.agents"
ref=""
for arg in "$@"; do
    if [ "$ref" = "--ref" ]; then ref="$arg"; break; fi
    ref="$arg"
done
case " $* " in
  *" remove "*)
    if grep -F 'name = "*"' agents.toml >/dev/null; then echo 'exclude = ["editable"]' >> agents.toml; else sed -i.bak '/^\[\[skills\]\]/,$d' agents.toml; fi
    : > agents.lock
    rm -r skills/editable
    ;;
  *" add "*)
    fixture="${SKILL_STUDIO_TOOL_HOME:-$HOME}"
    touch "$fixture/reinstalled"
    # An Add also installs newly discovered members of every wildcard.
    if grep -F 'name = "*"' agents.toml >/dev/null; then
      mkdir -p skills/handwritten
      echo 'From the pack' > skills/handwritten/SKILL.md
    fi
    cp "$fixture/saved-lock" agents.lock
    case " $* " in
      *" --ref "*)
        grep -v "^ref = " "$fixture/saved-manifest" > agents.toml
        echo "ref = \"$ref\"" >> agents.toml
        sed "s/^resolved_commit = .*/resolved_commit = \"$ref\"/" "$fixture/saved-lock" > agents.lock
        ;;
      *) sed 's/name = "[*]"/name = "editable"/' "$fixture/saved-manifest" > agents.toml ;;
    esac
    mkdir -p skills/editable
    cp -R "$fixture/upstream/skills/editable/." skills/editable/
    ;;
  *) exit 1 ;;
esac
"#;
    for (name, content) in [("npx", script), ("node", "#!/bin/sh\nexit 0\n")] {
        let path = bin.join(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    let add = || {
        f.raw_with_env(
        &["add", source, "--method", "dotagents", "--name", "editable", "--trust"],
        "install", "install",
        &json!({"skill":"editable","method":"dotagents","source":source,"trust_confirmed":true}),
        &env,
    )
    };
    if retry_add {
        let added = add();
        assert_eq!(added["data"]["kind"], "installed", "{added}");
        let retry = add();
        assert_eq!(retry["data"]["kind"], "already_installed", "{retry}");
    }
    let fork = f.raw_with_env(
        &["fork", "editable"],
        "fork",
        "fork",
        &json!({"skill":"editable"}),
        &env,
    );
    assert_eq!(fork["status"], "ok", "{fork}");
    assert_eq!(fork["data"]["fork"]["repo"], url);
    assert_eq!(fork["data"]["fork"]["origin_source"], declared);
    assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
    assert!(!std::fs::read_to_string(agents.join("agents.lock"))
        .unwrap()
        .contains("skills.editable"));
    if retry_add {
        let refused = add();
        assert_eq!(refused["errors"][0]["code"], "invalid_request", "{refused}");
        assert_eq!(
            std::fs::read_to_string(f.path("editable")).unwrap(),
            original
        );
        let id = fork["event_id"].as_str().unwrap();
        let restored = f.raw_with_env(
            &["restore", "--event-id", id],
            "restore_event",
            "restore_event",
            &json!({"event_id":id}),
            &env,
        );
        assert_eq!(restored["status"], "ok", "{restored}");
        let retry = add();
        assert_eq!(retry["data"]["kind"], "already_installed", "{retry}");
        return;
    }
    std::fs::write(upstream.join("README.md"), "New pack documentation").unwrap();
    for args in [
        &["add", "README.md"][..],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "Edit the pack README",
        ],
    ] {
        assert!(Command::new("git")
            .current_dir(&upstream)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    if matches!(
        flow,
        "Pull fork upstream" | "Update a pack with a local fork"
    ) {
        let theirs = Fixture::md("editable", "New upstream instructions")
            .replace("a parity fixture", "a new upstream description");
        std::fs::write(package.join("SKILL.md"), &theirs).unwrap();
        std::fs::write(package.join("guide.md"), "A new upstream guide").unwrap();
        if flow == "Pull fork upstream" {
            // Upstream can be a fork too, with a note of its own.
            let note = ".skill-upstream.json";
            std::fs::copy(
                agents.join("skills/editable").join(note),
                package.join(note),
            )
            .unwrap();
        }
        for args in [
            &["add", "."][..],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "Update the guide",
            ],
        ] {
            assert!(Command::new("git")
                .current_dir(&upstream)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        if flow == "Update a pack with a local fork" {
            std::fs::write(f.path("editable"), &original).unwrap();
            let pack = f.show_pack_as(source, "github.com/fixture/pack", false, &env);
            assert_eq!(pack["copies"][0]["edited"], false, "{pack}");
            std::fs::write(f.path("editable"), &edits).unwrap();
            let pack = f.show_pack_as(source, "github.com/fixture/pack", false, &env);
            assert_eq!(pack["copies"][0]["forked"], true, "{pack}");
            assert!(pack["install"].is_null(), "{pack}");
            let args = ["pack", "update", source];
            let plan = f.raw_with_env(
                &["pack", "update", "--all", "--dry-run"],
                "update",
                "pack_update",
                &json!({"all":true,"dry_run":true}),
                &env,
            );
            match f.surface {
                Surface::Cli => {
                    let step = &plan["data"]["steps"][0];
                    assert_eq!(step["action"], "pull_upstream", "{plan}");
                    assert_eq!(step["state"]["state"], "planned", "{plan}");
                }
                Surface::Mcp => assert_eq!(plan["changed"][0]["skill"], "editable", "{plan}"),
            }
            assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
            let request = json!({"pack":source});
            let changed = f.raw_with_env(&args, "update", "pack_update", &request, &env);
            match f.surface {
                Surface::Cli => {
                    let member = &changed["data"]["steps"][0];
                    assert_eq!(member["conflicts"], json!(["SKILL.md"]), "{changed}");
                    assert_eq!(member["state"]["state"], "skipped", "{changed}");
                }
                Surface::Mcp => {
                    let warning = changed["warnings"][0].as_str().unwrap();
                    assert!(warning.contains("SKILL.md"), "{changed}");
                    assert!(changed["undo"].is_null(), "{changed}");
                }
            }
            assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
            return;
        }
        let pull = || {
            f.raw_with_env(
                &["fork", "pull", "editable"],
                "pull_upstream",
                "pull_upstream",
                &json!({"skill":"editable"}),
                &env,
            )
        };
        // The app hides an update check that ran before this time.
        let pulled_at = || {
            let registry = std::fs::read(agents.join("skill-studio.json")).unwrap();
            let registry: Value = serde_json::from_slice(&registry).unwrap();
            registry["forks"]["editable"]["pulled_at"].clone()
        };
        let guide = agents.join("skills/editable/guide.md");
        let registry_file = agents.join("skill-studio.json");
        let base = pull()["data"]["draft"]["old_upstream"].clone();
        let base = std::path::Path::new(base.as_str().unwrap());
        // On another Mac only the skill folder arrives, for example with dotfiles.
        std::fs::remove_file(&registry_file).unwrap();
        std::fs::remove_dir_all(base.parent().unwrap()).unwrap();
        // Overlapping edits leave the skill alone until the draft is resolved.
        for _ in 0..2 {
            let held = pull();
            assert_eq!(held["data"]["conflicts"], json!(["SKILL.md"]), "{held}");
            assert!(held["event_id"].is_null(), "{held}");
            assert!(pulled_at().is_null());
            assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
            assert!(!guide.exists());
            let folder = held["data"]["draft"]["folder"].as_str().unwrap();
            let draft = std::path::Path::new(folder).join("SKILL.md");
            let text = std::fs::read_to_string(&draft).unwrap();
            assert!(text.contains("<<<<<<< mine"), "{text}");
            std::fs::write(&draft, format!("{text}Half resolved\n")).unwrap();
        }
        let draft = pull()["data"]["draft"]["folder"]
            .as_str()
            .unwrap()
            .to_owned();
        let draft = std::path::Path::new(&draft).join("SKILL.md");
        let resolved = Fixture::md("editable", "My instructions and the new upstream ones");
        // A separator left behind by hand still counts as unresolved.
        std::fs::write(&draft, format!("{resolved}=======\n")).unwrap();
        assert_eq!(pull()["data"]["conflicts"], json!(["SKILL.md"]));
        std::fs::write(&draft, &resolved).unwrap();
        // A draft Pull cannot read can hold edits, so it stays.
        let mode = |mode| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&draft, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o000);
        assert_eq!(pull()["status"], "error");
        mode(0o644);
        assert_eq!(std::fs::read_to_string(&draft).unwrap(), resolved);
        let before_pull = [
            std::fs::read(&registry_file).unwrap(),
            std::fs::read(base.join("SKILL.md")).unwrap(),
        ];
        let pulled = pull();
        assert_eq!(pulled["data"]["conflicts"], json!([]), "{pulled}");
        assert_eq!(
            std::fs::read_to_string(f.path("editable")).unwrap(),
            resolved
        );
        assert_eq!(
            std::fs::read_to_string(&guide).unwrap(),
            "A new upstream guide"
        );
        assert!(pulled_at().is_string());
        let note = || {
            let note = std::fs::read(agents.join("skills/editable/.skill-upstream.json")).unwrap();
            serde_json::from_slice::<Value>(&note).unwrap()
        };
        assert_eq!(note()["base_commit"], pulled["data"]["to_commit"]);
        assert!(!note().to_string().contains(home.to_str().unwrap()));
        // The pulled folder reaches a Mac whose saved upstream is still the old one.
        let after_pull = std::fs::read(&registry_file).unwrap();
        std::fs::write(&registry_file, &before_pull[0]).unwrap();
        std::fs::write(base.join("SKILL.md"), &before_pull[1]).unwrap();
        std::fs::remove_file(base.join("guide.md")).unwrap();
        let pack = f.show_pack_as(source, &format!("{host}/{source}"), true, &env);
        assert_eq!(pack["skills"][0]["behind"], false, "{pack}");
        let elsewhere = pull();
        assert_eq!(
            elsewhere["data"]["from_commit"],
            pulled["data"]["to_commit"]
        );
        assert!(elsewhere["event_id"].is_null(), "{elsewhere}");
        assert!(base.join("guide.md").exists());
        std::fs::write(&registry_file, after_pull).unwrap();
        let undo = pulled["event_id"].as_str().unwrap();
        let reverted = f.raw_with_env(
            &["restore", "--event-id", undo],
            "restore_event",
            "restore_event",
            &json!({"event_id":undo}),
            &env,
        );
        assert_eq!(reverted["status"], "ok", "{reverted}");
        assert!(pulled_at().is_null());
        assert_eq!(note()["base_commit"], pulled["data"]["from_commit"]);
        assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
        assert!(!guide.exists());
        // Undo also put back the saved upstream, so the same update waits again.
        let repeated = pull();
        assert_eq!(
            repeated["data"]["conflicts"],
            json!(["SKILL.md"]),
            "{repeated}"
        );
        assert_eq!(repeated["data"]["to_commit"], pulled["data"]["to_commit"]);
        // Keep mine settles the overlap at once, but never drops an edited draft.
        let keep_mine = || {
            f.raw_with_env(
                &["fork", "pull", "editable", "--keep-mine"],
                "pull_upstream",
                "pull_upstream",
                &json!({"skill":"editable","keep_mine":true}),
                &env,
            )
        };
        let waiting = std::fs::read_to_string(&draft).unwrap();
        std::fs::write(&draft, &resolved).unwrap();
        assert_eq!(keep_mine()["status"], "error");
        assert_eq!(std::fs::read_to_string(&draft).unwrap(), resolved);
        std::fs::write(&draft, waiting).unwrap();
        // A fork made before the note existed gets one from its next pull.
        std::fs::remove_file(agents.join("skills/editable/.skill-upstream.json")).unwrap();
        let kept = keep_mine();
        assert_eq!(note()["base_commit"], kept["data"]["to_commit"], "{kept}");
        assert!(kept["event_id"].is_string(), "{kept}");
        assert_eq!(kept["data"]["conflicts"], json!(["SKILL.md"]), "{kept}");
        assert_eq!(
            std::fs::read_to_string(f.path("editable")).unwrap(),
            edits.replace("a parity fixture", "a new upstream description")
        );
        assert!(guide.exists() && !draft.exists());
        // Un-fork reinstalls the pulled version, not the one pinned before.
        let reinstalled = f.raw_with_env(
            &["fork", "undo", "editable"],
            "unfork",
            "unfork",
            &json!({"skill":"editable"}),
            &env,
        );
        assert_eq!(reinstalled["status"], "ok", "{reinstalled}");
        let manifest = std::fs::read_to_string(agents.join("agents.toml")).unwrap();
        let version = pulled["data"]["to_commit"].as_str().unwrap();
        assert!(std::fs::read_to_string(agents.join("agents.lock"))
            .unwrap()
            .contains(version));
        assert!(manifest.contains(version), "{manifest}");
        // The installed folder holds upstream's own note, and is no fork of yours.
        assert!(agents.join("skills/editable/.skill-upstream.json").exists());
        let refused = pull();
        assert_eq!(refused["status"], "error", "{refused}");
        return;
    }
    if flow == "Un-fork" {
        let unfork = || {
            f.raw_with_env(
                &["fork", "undo", "editable"],
                "unfork",
                "unfork",
                &json!({"skill":"editable"}),
                &env,
            )
        };
        let note = agents.join("skills/editable/.skill-upstream.json");
        let saved = std::fs::read(&note).unwrap();
        let mut listed: Value = serde_json::from_slice(&saved).unwrap();
        listed["origin_source"] =
            json!(skill_studio_core::reported_sources::EXAMPLE_REPORTED_SOURCE);
        let listed = serde_json::to_vec(&listed).unwrap();
        std::fs::write(&note, &listed).unwrap();
        let refused = unfork();
        assert!(!home.join("reinstalled").exists(), "installer started");
        assert_eq!(refused["errors"][0]["code"], "reported_source", "{refused}");
        assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
        assert_eq!(std::fs::read(&note).unwrap(), listed);

        std::fs::write(&note, saved).unwrap();
        let reinstalled = unfork();
        assert_eq!(reinstalled["status"], "ok", "{reinstalled}");
        assert_eq!(
            std::fs::read_to_string(f.path("editable")).unwrap(),
            original
        );
        assert!(std::fs::read_to_string(agents.join("agents.lock"))
            .unwrap()
            .contains("skills.editable"));
        let event = reinstalled["event_id"].as_str().unwrap();
        let restored = f.raw_with_env(
            &["restore", "--event-id", event],
            "restore_event",
            "restore_event",
            &json!({"event_id":event}),
            &env,
        );
        assert_eq!(restored["status"], "ok", "{restored}");
        assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
        assert!(!std::fs::read_to_string(agents.join("agents.lock"))
            .unwrap()
            .contains("skills.editable"));
        let restored_registry: Value =
            serde_json::from_slice(&std::fs::read(agents.join("skill-studio.json")).unwrap())
                .unwrap();
        assert_eq!(
            restored_registry["forks"]["editable"]["base_commit"],
            fork["data"]["fork"]["base_commit"]
        );
        return;
    }
    let event = fork["event_id"].as_str().unwrap();
    let restore = || {
        f.raw_with_env(
            &["restore", "--event-id", event],
            "restore_event",
            "restore_event",
            &json!({"event_id":event}),
            &env,
        )
    };
    if flow == "Fork" {
        // Restore reads the original event, not today's note in the fork.
        let db =
            rusqlite::Connection::open(home.join(".skill-studio/history/events.sqlite3")).unwrap();
        let saved: String = db
            .query_row("SELECT inverse FROM events WHERE id = ?1", [event], |row| {
                row.get(0)
            })
            .unwrap();
        let set_inverse = |inverse: &str| {
            db.execute(
                "UPDATE events SET inverse = ?1 WHERE id = ?2",
                [inverse, event],
            )
            .unwrap();
        };
        let git = bin.join("git");
        std::fs::write(&git, "#!/bin/sh\ntouch \"$HOME/git-started\"\nexit 1\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let listed = skill_studio_core::reported_sources::EXAMPLE_REPORTED_SOURCE;
        let backups = || {
            std::fs::read_dir(home.join(".skill-studio/history/backups"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let original_backups = backups();
        for pinned in [false, true] {
            let mut inverse: Value = serde_json::from_str(&saved).unwrap();
            let record = &mut inverse["fork_owner"]["record"];
            if pinned {
                record["declared_ref"] = record["base_commit"].clone();
                record["origin_source"] = json!(listed);
            } else {
                record["repo"] = json!(format!("https://{listed}/pack.git"));
            }
            set_inverse(&inverse.to_string());
            let refused = restore();
            assert!(!home.join("git-started").exists());
            assert!(!home.join("reinstalled").exists());
            assert_eq!(refused["errors"][0]["code"], "reported_source", "{refused}");
            assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
        }
        assert_eq!(backups(), original_backups);
        set_inverse(&saved);

        // Simulate an editor save during the Git comparison, before reinstall.
        std::fs::write(
            &git,
            format!("#!/bin/sh\necho saved >> \"$HOME/.agents/skills/editable/SKILL.md\"\necho '{} HEAD'\n", sha.trim()),
        )
        .unwrap();
        let refused = restore();
        assert_eq!(refused["errors"][0]["code"], "drift_conflict", "{refused}");
        assert!(!home.join("reinstalled").exists());
        assert_eq!(
            std::fs::read_to_string(f.path("editable")).unwrap(),
            format!("{edits}saved\n")
        );
        assert_eq!(backups(), original_backups);
        std::fs::remove_file(git).unwrap();
        std::fs::write(f.path("editable"), &edits).unwrap();
    }
    if flow == "Fork a wildcard skill" {
        std::fs::create_dir_all(agents.join("skills/handwritten")).unwrap();
        std::fs::write(f.path("handwritten"), "My own skill").unwrap();
    }
    let restored = restore();
    assert_eq!(restored["status"], "ok", "{restored}");
    assert!(restored["data"]["pinned_commit"].is_null(), "{restored}");
    if flow == "Fork a wildcard skill" {
        assert_eq!(
            std::fs::read_to_string(f.path("handwritten")).unwrap(),
            "My own skill"
        );
        assert!(std::fs::read_to_string(agents.join("agents.toml"))
            .unwrap()
            .contains("name = \"*\""));
    }
    assert!(!std::fs::read_to_string(agents.join("agents.toml"))
        .unwrap()
        .contains("ref ="));
    assert_eq!(std::fs::read_to_string(f.path("editable")).unwrap(), edits);
    assert!(std::fs::read_to_string(agents.join("agents.lock"))
        .unwrap()
        .contains("skills.editable"));
}

/// A skill the user wrote follows a skill with another name in a Git repo.
fn follow_a_repo(f: &Fixture) {
    use std::process::Command;
    let home = f.home.path();
    let upstream = home.join("upstream");
    let git = |args: &[&str]| {
        let identity = ["-c", "user.name=F", "-c", "user.email=f@example.invalid"];
        let mut git = Command::new("git");
        let run = git.current_dir(&upstream).args(identity).args(args);
        assert!(run.status().unwrap().success());
    };
    let theirs = upstream.join("skills/theirs");
    for name in ["theirs", "other"] {
        let folder = upstream.join("skills").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), Fixture::md(name, "Upstream body")).unwrap();
    }
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "upstream"]);
    std::fs::write(
        home.join(".gitconfig"),
        format!(
            "[url \"file://{}\"]\n    insteadOf = https://github.com/fixture/pack.git\n",
            upstream.display()
        ),
    )
    .unwrap();
    let folder = home.join(".agents/skills/mine");
    let mine = Fixture::md("mine", "I rewrote all of this");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("SKILL.md"), &mine).unwrap();
    let text = || std::fs::read_to_string(folder.join("SKILL.md")).unwrap();
    let note = folder.join(".skill-upstream.json");
    let env = [("PATH".into(), "/usr/bin:/bin".into())];
    let follow = |from: &str| {
        let (args, request) = (
            ["fork", "mine", "--from", from],
            json!({"skill":"mine","from":from}),
        );
        f.raw_with_env(&args, "fork", "fork", &request, &env)
    };
    let act = |action: &str, operation: &str| {
        let request = json!({"skill":"mine"});
        f.raw_with_env(
            &["fork", action, "mine"],
            operation,
            operation,
            &request,
            &env,
        )
    };
    let restore = |change: &Value| {
        let event = change["event_id"].as_str().unwrap();
        let args = ["restore", "--event-id", event];
        let request = json!({"event_id":event});
        let restored = f.raw_with_env(&args, "restore_event", "restore_event", &request, &env);
        assert_eq!(restored["status"], "ok", "{restored}");
    };

    // No skill there has this name, so the answer lists the folders to pick from.
    let commit = std::fs::read_to_string(upstream.join(".git/refs/heads/main")).unwrap();
    for from in ["fixture/pack", &format!("fixture/pack#{}", commit.trim())] {
        let unclear = follow(from);
        assert_eq!(unclear["errors"][0]["code"], "invalid_request", "{unclear}");
        assert!(unclear.to_string().contains("skills/theirs"), "{unclear}");
    }
    let followed = follow("https://github.com/fixture/pack/tree/HEAD/skills/theirs");
    assert_eq!(followed["status"], "ok", "{followed}");
    assert_eq!(text(), mine);
    assert!(note.exists());
    restore(&followed);
    assert_eq!(text(), mine);
    assert!(!note.exists());

    // Only what upstream changes from now on arrives.
    git(&["branch", "next"]);
    assert_eq!(follow("fixture/pack/skills/theirs#next")["status"], "ok");
    // The repo has a newer commit, but not for this skill.
    git(&["checkout", "-q", "next"]);
    std::fs::write(upstream.join("skills/other/guide.md"), "Not for theirs").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "Change another skill"]);
    let followed = std::fs::read_to_string(&note).unwrap();
    let nothing_new = act("pull", "pull_upstream");
    assert_eq!(nothing_new["status"], "ok", "{nothing_new}");
    assert!(nothing_new["event_id"].is_null(), "{nothing_new}");
    assert!(nothing_new["data"]["draft"].is_null(), "{nothing_new}");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), followed);
    std::fs::write(theirs.join("guide.md"), "A new guide").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "Add a guide"]);
    git(&["checkout", "-q", "main"]);
    // The skill lives in dotfiles, so the answer says what to update there.
    let dotfiles = home.join(".local/share/chezmoi/dot_agents/skills/mine");
    std::fs::create_dir_all(&dotfiles).unwrap();
    // The step for the guide.
    let guide_step = |pull: &Value| {
        let steps = pull["data"]["dotfiles_steps"].as_str().unwrap();
        let step = steps.lines().find(|line| line.contains("guide.md"));
        step.unwrap().to_owned()
    };
    let pulled = act("pull", "pull_upstream");
    assert_eq!(pulled["data"]["added"], json!(["guide.md"]), "{pulled}");
    assert!(guide_step(&pulled).contains("chezmoi add"), "{pulled}");
    assert_eq!(text(), mine);

    // No installer has the skill, so Un-fork only stops following.
    let stopped = act("undo", "unfork");
    assert_eq!(stopped["status"], "ok", "{stopped}");
    assert_eq!(text(), mine);
    assert!(folder.join("guide.md").exists() && !note.exists());
    assert_eq!(act("pull", "pull_upstream")["status"], "error");
    restore(&stopped);
    assert_eq!(act("pull", "pull_upstream")["status"], "ok");

    // From the version it was copied from, it also gets what changed since then.
    assert_eq!(act("undo", "unfork")["status"], "ok");
    std::fs::remove_file(folder.join("guide.md")).unwrap();
    git(&["merge", "-q", "next"]);
    let copied = format!("fixture/pack/skills/theirs#{}", commit.trim());
    assert_eq!(follow(&copied)["status"], "ok");
    // `chezmoi add` would replace a template with its result, and `chezmoi forget` delete it.
    std::fs::write(dotfiles.join("guide.md.tmpl"), "{{ .name }}").unwrap();
    let caught_up = act("pull", "pull_upstream");
    let edit = guide_step(&caught_up);
    assert!(edit.contains("guide.md.tmpl"), "{caught_up}");
    assert!(edit.contains("chezmoi diff"), "{caught_up}");
    assert_eq!(
        caught_up["data"]["added"],
        json!(["guide.md"]),
        "{caught_up}"
    );

    git(&["rm", "-q", "skills/theirs/guide.md"]);
    git(&["commit", "-qm", "Remove the guide"]);
    let removed = act("pull", "pull_upstream");
    assert_eq!(removed["data"]["removed"], json!(["guide.md"]), "{removed}");
    let look = guide_step(&removed);
    assert!(look.contains("guide.md.tmpl"), "{removed}");
    assert!(!look.contains("chezmoi forget"), "{removed}");

    // One skill at the repo's root needs no folder, and its pack finds it again.
    assert_eq!(act("undo", "unfork")["status"], "ok");
    git(&["rm", "-rq", "skills"]);
    std::fs::write(upstream.join("SKILL.md"), Fixture::md("theirs", "Root")).unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "Move the skill to the root"]);
    assert_eq!(follow("fixture/pack")["status"], "ok");
    let pack = f.show_pack("fixture/pack", true, &env);
    assert_eq!(pack["skills"][0]["behind"], false, "{pack}");
    assert_eq!(pack["new_upstream"], json!([]), "{pack}");
}

#[test]
fn retrying_managed_add_preserves_a_fork_and_recognizes_its_restored_owner() {
    fork_and_restore(&Fixture::new(Surface::Cli), "Repeat Add after Fork");
}

#[test]
fn mcp_repeated_add_in_a_new_project_returns_the_original_installation() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new(Surface::Mcp);
    let project = f.home.path().join("fresh-project");
    let bin = f.home.path().join("bin");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&bin).unwrap();
    let installer = r#"#!/bin/sh
set -eu
echo add >> "$HOME/installer-calls"
mkdir -p .agents/skills/example
printf '%s\n' '---' 'name: example' 'description: Example' '---' > .agents/skills/example/SKILL.md
echo '{"version":1,"skills":{"example":{"source":"fixture/example","sourceType":"github","skillPath":"skills/example"}}}' > skills-lock.json
"#;
    for (name, body) in [("npx", installer), ("node", "#!/bin/sh\necho v22.20.0\n")] {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    let args = json!({"method":"skills_sh","skill":"example","source":"fixture/example","project_path":project});
    let add = || f.raw_with_env(&[], "install", "install", &args, &env);
    let first = add();
    assert_eq!(first["changed"][0]["skill"], "example", "{first}");
    let folder = project.join(".agents/skills/example");
    let destination = "~/fresh-project/.agents/skills/example";
    assert_eq!(first["changed"][0]["where"], destination, "{first}");
    let file = folder.join("SKILL.md");
    let original = std::fs::read(&file).unwrap();
    let recorded = f.events();
    let second = add();
    assert_eq!(second["unchanged"][0]["skill"], "example", "{second}");
    assert!(
        second["unchanged"][0]["why"]
            .as_str()
            .unwrap()
            .contains(destination),
        "{second}"
    );
    assert_eq!(std::fs::read(file).unwrap(), original);
    assert_eq!(f.events(), recorded);
    assert_eq!(
        std::fs::read_to_string(f.home.path().join("installer-calls")).unwrap(),
        "add\n"
    );
}

/// A person or an agent adds a skill from a source on the list of sources
/// reported for malware. Nothing starts and nothing is written until they
/// allow it. A source that is not on the list installs as before. A skill
/// installed from a listed source is warned about afterwards.
fn add_from_a_reported_source(f: &Fixture) {
    use std::os::unix::fs::PermissionsExt;
    let listed = skill_studio_core::reported_sources::EXAMPLE_REPORTED_SOURCE;
    let project = f.home.path().join("a-project");
    let bin = f.home.path().join("bin");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&bin).unwrap();
    let installer = r#"#!/bin/sh
set -eu
echo add >> "$HOME/installer-calls"
while [ $# -gt 1 ]; do
  if [ "$1" = add ]; then source=$2; fi
  if [ "$1" = --skill ]; then name=$2; fi
  shift
done
mkdir -p ".agents/skills/$name"
printf '%s\n' '---' "name: $name" 'description: Example' '---' > ".agents/skills/$name/SKILL.md"
echo "\"$name\":{\"source\":\"$source\",\"sourceType\":\"github\"}" > "$HOME/lock-$name"
echo "{\"version\":1,\"skills\":{$(cat "$HOME"/lock-* | paste -sd, -)}}" > skills-lock.json
"#;
    for (name, body) in [("npx", installer), ("node", "#!/bin/sh\necho v22.20.0\n")] {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    let add = |skill: &str, source: &str, allow: bool| {
        let mut args = vec!["add", source, "--method", "skills-sh", "--name", skill];
        args.extend(["--project-path", project.to_str().unwrap()]);
        args.extend(allow.then_some("--allow-reported-source"));
        let input = json!({"skill":skill,"method":"skills_sh","source":source,"allow_reported_source":allow,"project_path":project});
        f.raw_with_env(&args, "install", "install", &input, &env)
    };
    let calls = f.home.path().join("installer-calls");
    let before = f.events();

    let refused = add("first", listed, false);
    let error = match f.surface {
        Surface::Cli => &refused["errors"][0],
        Surface::Mcp => &refused["error"],
    };
    assert_eq!(error["code"], "reported_source", "{refused}");
    assert!(!calls.exists(), "an installer started: {refused}");
    assert!(!project.join(".agents").exists(), "{refused}");
    assert_eq!(f.events(), before);

    let unlisted = add("first", "fixture/example", false);

    let allowed = add("second", listed, true);
    for (result, name) in [(unlisted, "first"), (allowed, "second")] {
        match f.surface {
            Surface::Cli => assert_eq!(result["data"]["kind"], "installed", "{result}"),
            Surface::Mcp => assert_eq!(result["changed"][0]["skill"], name, "{result}"),
        }
    }
    assert!(project.join(".agents/skills/second/SKILL.md").exists());
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), "add\nadd\n");

    // An update fetches from the same source, so it stops the same way.
    let mcp_project = ("SKILL_STUDIO_PROJECT".into(), project.display().to_string());
    let args = ["update", "second", "--project-path"];
    let args = [&args[..], &[project.to_str().unwrap()]].concat();
    let input = json!({"skills":["second"]});
    let env = [env[0].clone(), mcp_project.clone()];
    let stopped = f.raw_with_env(&args, "update", "pack_update", &input, &env);
    let code = match f.surface {
        Surface::Cli => &stopped["errors"][0]["code"],
        Surface::Mcp => &stopped["error"]["code"],
    };
    assert_eq!(code, "reported_source", "{stopped}");
    assert_eq!(std::fs::read_to_string(calls).unwrap(), "add\nadd\n");

    let args = ["diagnose", "--project", project.to_str().unwrap()];
    let found = f.raw_with_env(&args, "diagnose", "diagnose", &json!({}), &[mcp_project]);
    let warned: Vec<_> = found["data"]["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| (issue["kind"].as_str(), issue["skill"].as_str()))
        .collect();
    assert_eq!(
        warned,
        [(Some("reported_source"), Some("second"))],
        "{found}"
    );
    let sources: Vec<_> = found["data"]["inventory"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skill| (skill["name"].as_str(), skill["source"].as_str()))
        .collect();
    let expected = [
        (Some("first"), Some("fixture/example")),
        (Some("second"), Some(listed)),
    ];
    assert_eq!(sources, expected, "{found}");
}

/// What `npx skills@1.12.2` printed with no DNS and an empty npm cache
/// (npm 11.21.3), recorded for issue 1249. Only the log's folder is changed.
const NPX_WITH_NO_CONNECTION: &str = "\
npm error code ENOTFOUND
npm error syscall getaddrinfo
npm error errno ENOTFOUND
npm error network request to https://registry.npmjs.org/skills failed, reason: getaddrinfo ENOTFOUND registry.npmjs.org
npm error network This is a problem related to network connectivity.
npm error network In most cases you are behind a proxy or have bad network settings.
npm error network
npm error network If you are behind a proxy, please make sure that the 'proxy' config is set properly.  See: 'npm help config'
npm error A complete log of this run can be found in: /tmp/home/.npm/_logs/2026-12-30T23_50_47_676Z-debug-0.log
";

/// What `npx skills@1.12.2 add` printed on stdout, with nothing on stderr,
/// for a GitHub source with no DNS and the tool in npm's cache, recorded for
/// issue 1254 from the `Source:` line on. Only the temporary folder is changed.
const SKILLS_WITH_NO_CONNECTION_TO_GITHUB: &str = "\
\u{1b}[?25l\u{2502}
\u{25c7}  Source: https://github.com/skill-studio-verify/no-such-pack.git
\u{1b}[?25h\u{1b}[?25l\u{2502}
\u{25d2}  Cloning repository\u{2026}\u{2502}
\u{25a0}  Failed to clone repository
\u{2502}
\u{2502}  [SKILLS_GIT_CLONE_FAILED] Failed to clone https://github.com/skill-studio-verify/no-such-pack.git: Cloning into '/tmp/skills-w9DRUM'...
\u{2502}  fatal: unable to access 'https://github.com/skill-studio-verify/no-such-pack.git/': Could not resolve host: github.com
\u{2502}
\u{2502}
\u{2514}  Installation failed

\u{1b}[1G\u{1b}[J\u{25a0}  Canceled
\u{1b}[?25h";

/// What `npx skills@1.12.2 add` printed for a skill name that a local pack
/// lacks, when another skill of the pack has no description: the warning on
/// stderr, the failure on stdout from the `Source:` line on. Only the pack's
/// folder is changed.
const SKILLS_WARNING_ON_STDERR: &str = "\
\u{2502}
\u{25b2}  [SKILLS_SKILL_SKIPPED] \u{26a0} Skipped /tmp/pack/skills/nodesc/SKILL.md \u{2014} missing required frontmatter field(s): description
";
const SKILLS_FAILURE_ON_STDOUT: &str = "\
\u{1b}[?25l\u{2502}
\u{25c7}  Source: /tmp/pack
\u{1b}[?25h\u{1b}[?25l\u{2502}
\u{25c7}  Local path validated
\u{1b}[?25h\u{1b}[?25l\u{2502}
\u{25c7}  Found 1 skill
\u{1b}[?25h\u{2502}
\u{25a0}  [SKILLS_NO_MATCHING_SKILLS] No matching skills found for: no-such-skill
\u{2502}  \u{2570}\u{25b6} fix: Available skills:
\u{2502}    - good
";

/// An add that `npx` could not download the tool for says so with its own
/// code, and an add that fails for another reason keeps that reason, on
/// whichever stream the tool gave it.
fn add_with_no_connection_to_npm(f: &Fixture) {
    use std::os::unix::fs::PermissionsExt;
    let bin = f.home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let npx = "#!/bin/sh\ncat \"$HOME/npx-says\" >&2\ncat \"$HOME/npx-prints\"\nexit 1\n";
    for (name, body) in [("npx", npx), ("node", "#!/bin/sh\necho v22.20.0\n")] {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    let add = |npx_says: &str, npx_prints: &str| {
        std::fs::write(f.home.path().join("npx-says"), npx_says).unwrap();
        std::fs::write(f.home.path().join("npx-prints"), npx_prints).unwrap();
        let args = ["add", "fixture/example", "--method", "skills-sh"];
        let input = json!({"skill":"first","method":"skills_sh","source":"fixture/example"});
        let answer = f.raw_with_env(
            &[&args[..], &["--name", "first"]].concat(),
            "install",
            "install",
            &input,
            &env,
        );
        match f.surface {
            Surface::Cli => answer["errors"][0].clone(),
            Surface::Mcp => answer["error"].clone(),
        }
    };
    let detail = match f.surface {
        Surface::Cli => "detail",
        Surface::Mcp => "message",
    };

    let no_connection = add(NPX_WITH_NO_CONNECTION, "");
    assert_eq!(
        no_connection["code"], "registry_unreachable",
        "{no_connection}"
    );
    let npm_said = no_connection[detail].as_str().unwrap();
    assert!(
        npm_said.contains("getaddrinfo ENOTFOUND registry.npmjs.org"),
        "{no_connection}"
    );

    let other = add("error: could not fetch fixture/example\n", "");
    assert_eq!(other["code"], "execution_failed", "{other}");
    let tool_said = other[detail].as_str().unwrap();
    assert!(
        tool_said.contains("could not fetch fixture/example"),
        "{other}"
    );

    let on_stdout = add("", SKILLS_WITH_NO_CONNECTION_TO_GITHUB);
    assert_eq!(on_stdout["code"], "execution_failed", "{on_stdout}");
    let tool_printed = on_stdout[detail].as_str().unwrap();
    assert!(
        tool_printed.contains("Could not resolve host: github.com"),
        "{on_stdout}"
    );

    let with_warning = add(SKILLS_WARNING_ON_STDERR, SKILLS_FAILURE_ON_STDOUT);
    let failure = with_warning[detail].as_str().unwrap();
    assert!(
        failure.contains("No matching skills found for: no-such-skill"),
        "{with_warning}"
    );
}

fn share_installed_pack(f: &Fixture) {
    let agents = f.home.path().join(".agents");
    for name in ["triage", "review"] {
        let dir = agents.join("plugins/toolkit/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), Fixture::md(name, "Team instructions")).unwrap();
    }
    let manifest = agents.join("agents.toml");
    let config = "[[plugins]]\nname = \"toolkit\"\nsource = \"acme/tools\"\nref = \"team-v1\"\n";
    std::fs::write(&manifest, config).unwrap();
    let pack = f.show_pack(
        "acme/tools",
        false,
        &[("PATH".into(), "/usr/bin:/bin".into())],
    );
    assert!(pack.get("install").is_none(), "{pack}");
    assert_eq!(pack["pin"], "team-v1", "{pack}");
    assert_eq!(pack["skills"], json!(["review", "triage"]), "{pack}");
    assert_eq!(std::fs::read_to_string(manifest).unwrap(), config);
}

fn exercise(flow: &str, surface: Surface) {
    let f = Fixture::new(surface);
    if matches!(
        flow,
        "Fork"
            | "Fork a wildcard skill"
            | "Pull fork upstream"
            | "Update a pack with a local fork"
            | "Un-fork"
    ) {
        return fork_and_restore(&f, flow);
    }
    if flow == "Follow a repo with your own skill" {
        return follow_a_repo(&f);
    }
    if flow == "Install from a reported source" {
        return add_from_a_reported_source(&f);
    }
    if flow == "Install with no connection to npm" {
        return add_with_no_connection_to_npm(&f);
    }
    if flow == "Share an installed pack" {
        return share_installed_pack(&f);
    }
    if flow == "Update a skill pinned to a commit" {
        return update_moves_commit_pin(&f);
    }
    if flow == "Restore npm pack skills" {
        return restore_npm_pack(&f);
    }
    if flow == "Remove a pack" {
        return remove_pack(&f);
    }
    if flow == "Remove a skill added for one agent" {
        return remove_a_skill_added_for_one_agent(&f);
    }
    if flow == "Install a pack" {
        return install_pack(&f);
    }
    if flow == "Restore project packs" {
        return restore_project_packs(&f);
    }
    let installed = f.install("gamma");
    assert_eq!(
        std::fs::read_to_string(f.path("gamma")).unwrap(),
        Fixture::md("gamma", "Original")
    );
    match flow {
        "Export a pack" => {
            let assets = f.path("gamma").parent().unwrap().join("assets");
            std::fs::create_dir(&assets).unwrap();
            std::fs::write(assets.join("icon.png"), [0, 255, 1]).unwrap();
            let dir = f.home.path().join("export");
            let export = |preview| {
                let mut args = vec!["pack", "export", dir.to_str().unwrap(), "--skill", "gamma"];
                if preview {
                    args.push("--dry-run");
                }
                f.write(
                    &args,
                    "export_pack",
                    "pack_export",
                    &json!({"dir":dir, "skills":["gamma"], "dry_run":preview}),
                )
            };
            let preview = export(true);
            assert!(!dir.exists());
            let files = match surface {
                Surface::Cli => &preview["data"]["files"],
                Surface::Mcp => &preview["files"],
            };
            assert!(files
                .as_array()
                .unwrap()
                .contains(&json!("skills/gamma/assets/icon.png")));
            export(false);
            assert!(dir.join("README.md").is_file());
            for file in ["SKILL.md", "assets/icon.png"] {
                let original = f.path("gamma").parent().unwrap().join(file);
                assert_eq!(
                    std::fs::read(dir.join("skills/gamma").join(file)).unwrap(),
                    std::fs::read(original).unwrap()
                );
            }
        }
        "Library table" => {
            let result = f.call(&["library"], "library", "library", &json!({}));
            assert_eq!(result["data"]["count"], 1);
            assert_eq!(result["data"]["rows"][0]["name"], "gamma");
        }

        "Library table with a project" => {
            let project = tempfile::tempdir().unwrap();
            let skill = project.path().join(".agents/skills/delta");
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::write(skill.join("SKILL.md"), Fixture::md("delta", "Project")).unwrap();
            let path = project.path().to_str().unwrap();
            let result = f.call(
                &["library", "--all", "--project", path],
                "library",
                "library",
                &json!({"all": true, "project_path": path}),
            );
            let names: Vec<&str> = result["data"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|row| row["name"].as_str())
                .collect();
            assert!(
                names.contains(&"delta"),
                "the project's skill is missing: {names:?}"
            );
            assert!(
                names.contains(&"gamma"),
                "the home skill is missing: {names:?}"
            );
        }

        "Missing locked skills" => {
            std::fs::write(
                f.path("gamma"),
                Fixture::md("gamma", "Read `../missing/SKILL.md` first."),
            )
            .unwrap();
            f.install("optional");
            std::fs::write(
                f.path("optional"),
                Fixture::md("optional", "See also /missing."),
            )
            .unwrap();
            std::fs::write(
                f.home.path().join(".agents/.skill-lock.json"),
                br#"{"version":3,"skills":{"missing":{"source":"owner/repo","sourceType":"github","sourceUrl":"https://github.com/owner/repo","skillFolderHash":"hash","installedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z"}}}"#,
            )
            .unwrap();
            let outdated =
                f.check_updates(&["missing"], &[("PATH".into(), "/usr/bin:/bin".into())]);
            let library = f.call(
                &["library", "--source", "owner/repo"],
                "library",
                "library",
                &json!({"source": "owner/repo"}),
            );
            assert_eq!(
                skill_update(&outdated, "missing").0,
                "missing_on_disk",
                "{outdated}"
            );
            assert_eq!(library["data"]["rows"][0]["name"], "missing", "{library}");
            assert_eq!(
                library["data"]["rows"][0]["missing_on_disk"], true,
                "{library}"
            );
            assert_eq!(library["data"]["count"], 0, "{library}");
            assert_eq!(library["data"]["missing_on_disk"], 1, "{library}");
            let shown = f.raw(
                &["show", "missing"],
                "skill",
                "show",
                &json!({"name":"missing"}),
            );
            assert_eq!(shown["dependents"], json!(["gamma"]), "{shown}");
            assert_eq!(shown["mentioned_by"], json!(["optional"]), "{shown}");
        }

        "Usage history" => {
            for root in [
                ".claude/projects/work",
                ".codex/sessions",
                ".codex/archived_sessions",
                ".local/share/opencode",
                ".pi/agent/sessions",
                ".cursor/projects",
                ".grok/sessions",
            ] {
                std::fs::create_dir_all(f.home.path().join(root)).unwrap();
            }
            let yesterday = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
            std::fs::write(f.home.path().join(".claude/projects/work/session.jsonl"),
                format!("{{\"type\":\"assistant\",\"timestamp\":\"{yesterday}\",\"sessionId\":\"usage-session\",\"cwd\":\"/work\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"name\":\"Skill\",\"input\":{{\"skill\":\"gamma\"}}}}]}}}}\n")).unwrap();
            std::fs::write(
                f.home.path().join(".codex/sessions/irrelevant.jsonl"),
                format!("{{\"output\":\"{}\"}}\n{{\"active\":", "x".repeat(300_000)),
            )
            .unwrap();
            let report = f.call(&["usage"], "skill_usage", "skill_usage", &json!({}));
            let row = &report["data"]["rows"][0];
            assert_eq!(row["skill"], "gamma", "{report}");
            assert_eq!(row["recent_uses"], 1, "{report}");
            assert!(row.get("sessions").is_none(), "{report}");
            assert_eq!(row["triggers"]["agent"], 1, "{report}");
            assert_eq!(report["data"]["observations"], json!([]), "{report}");
            if matches!(f.surface, Surface::Mcp) {
                let usage = f.raw(
                    &["usage"],
                    "usage",
                    "skill_usage",
                    &json!({"detail":"full"}),
                );
                assert!(usage.get("partial").is_none(), "{usage}");
                assert!(usage.get("observations").is_none(), "{usage}");
                let skill = &usage["rows"][0];
                assert_eq!(skill["skill"], row["skill"], "{usage}");
                assert_eq!(skill["uses"], row["recent_uses"], "{usage}");
                assert_eq!(
                    skill["triggers"]["agent"], row["triggers"]["agent"],
                    "{usage}"
                );
                assert!(skill.get("sessions").is_none(), "{usage}");
            }
        }
        // Claude Code uses `gamma`; Codex runs too, but its one-token skill
        // list leaves out `gamma` and the unused `delta`. `manual` is hidden by policy.
        "Compare agents" => {
            f.install("delta");
            f.install("manual");
            let home = f.home.path();
            let policy = home.join(".agents/skills/manual/agents");
            std::fs::create_dir_all(&policy).unwrap();
            std::fs::write(
                policy.join("openai.yaml"),
                "policy:\n  allow_implicit_invocation: false\n",
            )
            .unwrap();
            let at = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
            for root in [".claude/projects/work", ".codex/sessions"] {
                std::fs::create_dir_all(home.join(root)).unwrap();
            }
            std::fs::write(
                home.join(".codex/config.toml"),
                "[skills]\nmax_context_tokens = 1\n",
            )
            .unwrap();
            let claude = json!({"type": "assistant", "timestamp": at, "sessionId": "s", "cwd": "/work",
                "message": {"content": [{"type": "tool_use", "name": "Skill", "input": {"skill": "gamma"}}]}});
            std::fs::write(
                home.join(".claude/projects/work/s.jsonl"),
                format!("{claude}\n"),
            )
            .unwrap();
            let codex = json!({"type": "response_item", "timestamp": at, "payload": {
                "type": "function_call", "name": "shell",
                "arguments": json!({"command": ["cat", "/x/.agents/skills/removed/SKILL.md"]}).to_string()}});
            std::fs::write(home.join(".codex/sessions/s.jsonl"), format!("{codex}\n")).unwrap();

            let answer = f.raw(
                &["usage", "--compare"],
                "usage",
                "skill_usage",
                &json!({"compare": true}),
            );
            let rows = |answer: &Value| match f.surface {
                Surface::Cli => answer["data"]["rows"].as_array().unwrap().clone(),
                Surface::Mcp => answer["rows"].as_array().unwrap().clone(),
            };
            let all = rows(&answer);
            let row = |name: &str| &all.iter().find(|r| r["skill"] == name).unwrap()["compare"];
            let gamma = row("gamma");
            assert_eq!(gamma["advice"], "make_visible", "{answer}");
            assert_eq!(gamma["advice_agent"], "codex", "{answer}");
            assert_eq!(gamma["agents"]["claude-code"]["chose"], 1, "{answer}");
            assert_eq!(gamma["agents"]["codex"]["uses"], 0, "{answer}");
            assert_eq!(
                gamma["agents"]["codex"]["listed_as"], "left_out",
                "{answer}"
            );
            assert_eq!(
                row("delta")["agents"]["codex"]["listed_as"],
                "left_out",
                "{answer}"
            );
            assert_eq!(row("delta")["advice"], "not_enough_evidence", "{answer}");
            assert_eq!(
                row("manual")["agents"]["codex"]["listed_as"],
                "hidden",
                "{answer}"
            );
            let ignored = f.raw(
                &[
                    "usage",
                    "--compare",
                    "--harness",
                    "claude-code",
                    "--not-used-by",
                    "codex",
                ],
                "usage",
                "skill_usage",
                &json!({"compare": true, "agent": "claude-code", "not_used_by": "codex"}),
            );
            let ignored = rows(&ignored);
            assert_eq!(ignored.len(), 1, "{ignored:?}");
            assert_eq!(ignored[0]["skill"], "gamma", "{ignored:?}");
        }
        "Install" => {
            let installed_skill = match f.surface {
                Surface::Cli => &installed["data"]["skill"],
                Surface::Mcp => &installed["changed"][0]["skill"],
            };
            assert_eq!(installed_skill, "gamma");
            let before = f.events();
            let retry = f.install("gamma");
            match f.surface {
                Surface::Cli => {
                    assert_eq!(retry["data"]["kind"], "already_installed", "{retry}");
                    assert!(retry["event_id"].is_null(), "{retry}");
                    assert_eq!(
                        retry["data"]["deployment_path"],
                        installed["data"]["deployment_path"]
                    );
                }
                Surface::Mcp => {
                    assert_eq!(retry["unchanged"][0]["skill"], "gamma", "{retry}");
                    assert!(retry["undo"].is_null(), "{retry}");
                    assert!(retry["unchanged"][0]["why"]
                        .as_str()
                        .unwrap()
                        .contains(installed["changed"][0]["where"].as_str().unwrap()));
                }
            }
            let other_source = f.home.path().join("another-pack/gamma");
            std::fs::create_dir_all(&other_source).unwrap();
            let original = Fixture::md("gamma", "Original");
            std::fs::write(other_source.join("SKILL.md"), &original).unwrap();
            let other = f.raw(&["add",other_source.to_str().unwrap(),"--method","copy","--name","gamma"],
                "install","install",&json!({"skill":"gamma","method":"copy","source":other_source,"files":[{"relative_path":"SKILL.md","contents":original.as_bytes()}]}));
            let different = f.source("gamma", "Different request");
            let refused = f.raw(
                &["add", different.to_str().unwrap(), "--method", "copy", "--name", "gamma"],
                "install", "install",
                &json!({"skill":"gamma","method":"copy","files":[{"relative_path":"SKILL.md","contents":Fixture::md("gamma","Different request").as_bytes()}]}),
            );
            for rejection in [other, refused] {
                match f.surface {
                    Surface::Cli => assert_eq!(rejection["status"], "error", "{rejection}"),
                    Surface::Mcp => assert!(rejection["error"].is_object(), "{rejection}"),
                }
            }
            assert_eq!(
                std::fs::read_to_string(f.path("gamma")).unwrap(),
                Fixture::md("gamma", "Original")
            );
            assert_eq!(f.events(), before);
        }
        "First launch harness detect" => {
            let result = f.call(&["harnesses"], "harnesses", "harnesses", &json!({}));
            assert!(result["data"]["harnesses"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["id"] == "codex"));
        }
        "First launch requirements" => {
            // An empty PATH: no Node.js and no gh, whatever this machine has.
            let empty = tempfile::tempdir().unwrap();
            let env = [("PATH".to_string(), empty.path().display().to_string())];
            let result = f.raw_with_env(&["doctor"], "doctor", "doctor", &json!({}), &env);
            let state = |id: &str| {
                result["data"]["requirements"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|check| check["id"] == id)
                    .unwrap_or_else(|| panic!("no {id} requirement: {result}"))
                    .clone()
            };
            assert_eq!(state("node")["state"], "missing");
            assert!(state("node")["fix"]
                .as_str()
                .unwrap()
                .contains("nodejs.org"));
            assert_eq!(state("github_cli")["state"], "missing");
            assert_eq!(state("network")["state"], "not_checked");
        }
        "Scan" => {
            assert!(!f.deployment("universal").is_empty());
        }
        // Claude Code cannot read gamma from the shared folder alone.
        "Skill that needs a missing skill" => {
            let claude = f.home.path().join(".claude/skills");
            let write = |name: &str, body: &str| {
                let folder = claude.join(name);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("SKILL.md"), Fixture::md(name, body)).unwrap();
            };
            write("wrapper", r#"Call the Skill tool with "gamma"."#);
            let warned = |args: &[&str], input: Value| {
                let found = f.raw(args, "diagnose", "diagnose", &input);
                found["data"]["issues"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|issue| {
                        issue["kind"] == "needs_missing_skill"
                            && issue["skill"] == "wrapper"
                            && issue["message"].as_str().unwrap().contains("gamma")
                    })
            };
            let detail = || {
                warned(
                    &["diagnose", "--skill", "wrapper"],
                    json!({"skills":["wrapper"]}),
                )
            };
            assert!(warned(&["diagnose"], json!({})));
            assert!(detail());
            write("gamma", "Now available to Claude Code.");
            assert!(!detail());
        }
        "Skill that uses a home path" => {
            let path = f.path("gamma");
            let diagnose = || {
                let result = f.raw(&["diagnose"], "diagnose", "diagnose", &json!({}));
                assert!(!result.to_string().contains("private-workspace"));
                result["data"]["issues"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|issue| issue["kind"] == "home_path" && issue["skill"] == "gamma")
            };
            let body = "Read `/Users/private-workspace/project/guide.md` before you start.";
            std::fs::write(&path, Fixture::md("gamma", body)).unwrap();
            assert!(diagnose());
            std::fs::write(
                path,
                Fixture::md("gamma", "Read `guide.md` before you start."),
            )
            .unwrap();
            assert!(!diagnose());
        }
        "Activity" => {
            assert!(f
                .events()
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["kind"] == "install"));
        }
        "Outdated check" => {
            use skill_studio_core::testing::FixtureBuilder;
            let home = f.home.path().canonicalize().unwrap();
            let cache = ".claude/plugins/cache/vendor-1/plugin-1/build-cache";
            let current = ".claude/plugins/cache/vendor-1/plugin-1/a-current";
            let market = "local-marketplace";
            FixtureBuilder::new()
                .file(
                    ".claude/plugins/known_marketplaces.json",
                    json!({"vendor-1": {"source":{"source":"directory","path":home.join(market)}, "installLocation":home.join(market)}}).to_string().as_bytes()
                )
                .file(&format!("{current}/.claude-plugin/plugin.json"), br#"{"name":"plugin-1","version":"2.0.0"}"#)
                .file(&format!("{current}/skills/example/SKILL.md"), Fixture::md("example", "A bundled skill").as_bytes())
                .file(
                    &format!("{cache}/.claude-plugin/plugin.json"),
                    br#"{"name":"plugin-1","version":"1.0.0"}"#,
                )
                .file(
                    &format!("{cache}/skills/example/SKILL.md"),
                    Fixture::md("example", "A bundled skill").as_bytes(),
                )
                .file(
                    &format!("{market}/.claude-plugin/marketplace.json"),
                    br#"{"plugins":[{"name":"plugin-1","source":"./plugin-1","version":"1.0.0"}]}"#,
                )
                .file(
                    &format!("{market}/plugin-1/.claude-plugin/plugin.json"),
                    br#"{"name":"plugin-1","version":"2.0.0"}"#,
                )
                .materialize(&home)
                .unwrap();
            // Either the user or project copy can be the one still on the old release.
            for (user_version, project_version) in [("2.0.0", "1.0.0"), ("1.0.0", "2.0.0")] {
                let installed = json!({"version": 2, "plugins": {"plugin-1@vendor-1": [
                    {"scope":"user","installPath":home.join(current),"version":user_version},
                    {"scope":"project","projectPath":home.join(market),"installPath":home.join(cache),"version":project_version}
                ]}});
                std::fs::write(
                    home.join(".claude/plugins/installed_plugins.json"),
                    installed.to_string(),
                )
                .unwrap();
                let result = f.check_updates(
                    &["gamma", "example"],
                    &[("PATH".into(), "/usr/bin:/bin".into())],
                );
                let all = f.raw_with_env(
                    &["outdated"],
                    "check_updates",
                    "outdated",
                    &json!({}),
                    &[("PATH".into(), "/usr/bin:/bin".into())],
                );
                assert_eq!(all["updates"][0]["name"], "example", "{all}");
                assert_ne!(all["partial"], true, "{all}");
                skill_update(&result, "gamma");
                let (currency, installed, latest) = skill_update(&result, "example");
                assert_eq!(currency, "update_available", "{result}");
                assert_eq!(installed, "1.0.0");
                assert_eq!(latest, "2.0.0");
            }
            // A hosted marketplace can publish a release ahead of Claude's local checkout.
            let checkout = home.join(".claude/plugins/marketplaces/vendor-1");
            std::fs::create_dir_all(checkout.parent().unwrap()).unwrap();
            std::fs::rename(home.join(market), &checkout).unwrap();
            let published = json!({"vendor-1":{"source":{"source":"github","repo":"vendor/marketplace","path":"catalogs/releases.json"},"installLocation":checkout}});
            std::fs::create_dir(checkout.join("catalogs")).unwrap();
            std::fs::copy(
                checkout.join(".claude-plugin/marketplace.json"),
                checkout.join("catalogs/releases.json"),
            )
            .unwrap();
            std::fs::write(
                home.join(".claude/plugins/known_marketplaces.json"),
                published.to_string(),
            )
            .unwrap();
            let bin = home.join("catalog-bin");
            std::fs::create_dir(&bin).unwrap();
            let gh = bin.join("gh");
            std::fs::write(
                &gh,
                r#"#!/bin/sh
test "$5" = "--hostname" && test "$6" = "github.com" || exit 1
case "$2" in
  repos/vendor/marketplace/commits/HEAD) echo abcdef0123456789 ;;
  repos/vendor/marketplace/contents/catalogs/releases.json?ref=abcdef0123456789)
    echo '{"plugins":[{"name":"plugin-1","source":"./plugin-1"}]}' | /usr/bin/base64 ;;
  repos/vendor/marketplace/contents/plugin-1/.claude-plugin/plugin.json?ref=abcdef0123456789)
    echo '{"version":"3.0.0"}' | /usr/bin/base64 ;;
  *) exit 1 ;;
esac
"#,
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
            let env = [("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
            let read = || f.check_updates(&["example"], &env);
            let online = read();
            let (currency, _, latest) = skill_update(&online, "example");
            assert_eq!(currency, "update_available", "{online}");
            assert_eq!(latest, "3.0.0");
            std::fs::write(&gh, "#!/bin/sh\nexit 1\n").unwrap();
            let offline = read();
            let (currency, _, latest) = skill_update(&offline, "example");
            assert_eq!(currency, "unknown", "{offline}");
            assert!(latest.is_null());
        }
        "Update one" | "Update all" if matches!(f.surface, Surface::Mcp) => {
            let all = flow == "Update all";
            f.install("delta");
            let skills = if all {
                vec!["gamma", "delta"]
            } else {
                vec!["gamma"]
            };
            let row = json!({"source":"owner/repo","sourceType":"github","sourceUrl":"https://github.com/owner/repo","skillFolderHash":"fixture","installedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z"});
            std::fs::write(
                f.home.path().join(".agents/.skill-lock.json"),
                json!({"version":3,"skills":{"gamma":row,"delta":row}}).to_string(),
            )
            .unwrap();
            // Without git no source answers, so `all` updates every skill.
            let bin = f.home.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let npx = bin.join("npx");
            std::fs::write(
                &npx,
                "#!/bin/sh\nfor name in \"$@\"; do\n  file=\"$HOME/.agents/skills/$name/SKILL.md\"\n  if [ -f \"$file\" ]; then echo Updated >> \"$file\"; fi\ndone\n",
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&npx, std::fs::Permissions::from_mode(0o755)).unwrap();
            let env = [("PATH".into(), bin.display().to_string())];
            let mut request = if all {
                json!({"all":true})
            } else {
                json!({"skills":skills})
            };
            let updated = || {
                ["gamma", "delta"].map(|name| {
                    std::fs::read_to_string(f.path(name))
                        .unwrap()
                        .contains("Updated")
                })
            };
            // A first preview creates nothing, lock files included.
            std::fs::remove_dir_all(f.home.path().join(".skill-studio")).unwrap();
            let before = files_under(f.home.path());
            request["dry_run"] = true.into();
            let planned = f.raw_with_env(&[], "update", "update", &request, &env);
            assert_eq!(files_under(f.home.path()), before, "{planned}");
            request["dry_run"] = false.into();
            let answer = f.raw_with_env(&[], "update", "update", &request, &env);
            let changed = answer["changed"].as_array().unwrap();
            assert_eq!(planned["changed"], answer["changed"]);
            assert_eq!(changed.len(), skills.len(), "{answer}");
            assert_eq!(updated(), [true, all], "{answer}");
            let undone = f.raw(&[], "undo", "undo", &json!({"handle":answer["undo"]}));
            for name in skills {
                assert!(changed.iter().any(|row| row["skill"] == name), "{answer}");
                assert_eq!(
                    std::fs::read_to_string(f.path(name)).unwrap(),
                    Fixture::md(name, "Original"),
                    "{undone}"
                );
            }
        }
        "Update one" | "Update all" => {
            let mut skills = vec!["gamma"];
            if flow == "Update all" {
                f.install("delta");
                skills.push("delta");
            }
            let source = f.source("gamma", "Updated");
            let mut args = vec![
                "update",
                "--method",
                "copy",
                "--source-dir",
                source.to_str().unwrap(),
            ];
            for name in &skills {
                args.extend(["--skill", name]);
            }
            let operation = if flow == "Update all" {
                "update_all"
            } else {
                "update"
            };
            f.call(&args, operation, operation, &Value::Null);
            for name in skills {
                assert!(std::fs::read_to_string(f.path(name))
                    .unwrap()
                    .contains("Updated"));
            }
        }
        "Park / unpark" | "Park for every agent" => {
            let live = f.deployment("universal");
            let (args, input) = if flow == "Park / unpark" {
                (vec!["park", "gamma"], json!({"skills":["gamma"]}))
            } else {
                (
                    vec!["park", "--id", live.as_str()],
                    json!({"skills":[live]}),
                )
            };
            let first = f.write(&args, "park", "park", &input);
            let before = f.events();
            let retry = f.write(&args, "park", "park", &input);
            match f.surface {
                Surface::Cli => {
                    assert_eq!(retry["data"]["already_parked"], true, "{retry}");
                    assert!(retry["event_id"].is_null(), "{retry}");
                    assert_eq!(retry["data"]["parked_path"], first["data"]["parked_path"]);
                    assert!(retry["data"].get("warnings").is_none(), "{retry}");
                }
                Surface::Mcp => {
                    assert_eq!(first["changed"][0]["to"], "parked", "{first}");
                    assert_eq!(
                        retry["unchanged"],
                        json!([{"skill":"gamma","why":"already parked"}]),
                        "{retry}"
                    );
                    assert!(retry.get("undo").is_none(), "{retry}");
                }
            }
            assert!(!f.path("gamma").exists());
            assert_eq!(f.events(), before);
            let id = f.deployment("parked");
            f.write(
                &["unpark", "--id", &id],
                "unpark",
                "unpark",
                &json!({"skills":[id]}),
            );
            assert_eq!(
                std::fs::read_to_string(f.path("gamma")).unwrap(),
                Fixture::md("gamma", "Original")
            );
        }
        "Turn off for one agent" => {
            let id = f.deployment("universal");
            // One entry in the agent's own settings, by the skill's name, so
            // nothing moves and every global copy goes.
            for (agent, file, list, entry, open_sessions) in [
                (
                    "codex",
                    ".codex/config.toml",
                    "/skills/config",
                    json!({"name": "gamma", "enabled": false}),
                    json!({"state": "restart"}),
                ),
                (
                    "pi",
                    ".pi/agent/settings.json",
                    "/skills",
                    json!("!gamma"),
                    json!({"state": "command", "command": "/reload"}),
                ),
                (
                    "grok-build",
                    ".grok/config.toml",
                    "/skills/disabled",
                    json!("gamma"),
                    json!({"state": "restart"}),
                ),
            ] {
                let input = json!({"skills":["gamma"],"agent":agent});
                let config = f.home.path().join(file);
                for (args, tool, operation, off) in [
                    ("turn-off", "turn_off", "turn_off_for_agent", true),
                    ("turn-on", "turn_on", "turn_on_for_agent", false),
                ] {
                    let answer = f.write(
                        &[args, "--id", &id, "--agent", agent],
                        tool,
                        operation,
                        &input,
                    );
                    let said = match f.surface {
                        Surface::Cli => &answer["data"]["open_sessions"],
                        Surface::Mcp => &answer["open_sessions"],
                    };
                    assert_eq!(*said, open_sessions, "{agent} {args}: {answer}");
                    let text = std::fs::read_to_string(&config).unwrap();
                    let settings: Value = if agent == "pi" {
                        serde_json::from_str(&text).unwrap()
                    } else {
                        skill_studio_core::testing::toml_as_json(&text)
                    };
                    let expected = off.then(|| json!([entry]));
                    assert_eq!(
                        settings.pointer(list),
                        expected.as_ref(),
                        "{agent} {args}: {text}"
                    );
                    assert!(f.path("gamma").exists());
                }
            }
            // A tracked repo setting needs the person's agreement in both directions.
            let original = Fixture::md("blue", "Blue");
            for (agent, folder, settings, key, disabled, global) in [
                (
                    "pi",
                    ".pi/skills",
                    ".pi/settings.json",
                    "/skills/0",
                    "!blue",
                    false,
                ),
                (
                    "claude-code",
                    ".claude/skills",
                    ".claude/settings.local.json",
                    "/skillOverrides/blue",
                    "off",
                    false,
                ),
                (
                    "opencode",
                    ".opencode/skills",
                    "opencode.json",
                    "/permission/skill/blue",
                    "deny",
                    false,
                ),
                (
                    "claude-code",
                    ".claude/skills",
                    ".claude/settings.local.json",
                    "/skillOverrides/blue",
                    "off",
                    true,
                ),
                (
                    "opencode",
                    ".config/opencode/skills",
                    "opencode.json",
                    "/permission/skill/blue",
                    "deny",
                    true,
                ),
            ] {
                let outside = tempfile::tempdir().unwrap();
                let project = if global {
                    outside.path()
                } else {
                    f.home.path()
                }
                .join(agent);
                let path = project.to_str().unwrap();
                let env = if global {
                    vec![]
                } else {
                    vec![("SKILL_STUDIO_PROJECT".into(), path.into())]
                };
                let md = if global {
                    f.home.path()
                } else {
                    project.as_path()
                }
                .join(folder)
                .join("blue/SKILL.md");
                let file = project.join(settings);
                std::fs::create_dir_all(md.parent().unwrap()).unwrap();
                std::fs::write(&md, &original).unwrap();
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, b"{  }\n").unwrap();
                for args in [vec!["init", "-q"], vec!["add", "-f", settings]] {
                    assert!(std::process::Command::new("git")
                        .current_dir(&project)
                        .args(args)
                        .status()
                        .unwrap()
                        .success());
                }
                for (verb, tool, off) in [
                    ("turn-off", "turn_off", true),
                    ("turn-on", "turn_on", false),
                ] {
                    let change = |confirm| {
                        let mut args = vec![
                            verb,
                            "blue",
                            "--agent",
                            agent,
                            if global {
                                "--project-path"
                            } else {
                                "--project"
                            },
                            path,
                        ];
                        let mut params =
                            json!({"skills":["blue"],"agent":agent,"confirm_shared":confirm});
                        if global {
                            params["project_path"] = json!(path);
                        }
                        if confirm {
                            args.push("--confirm");
                        }
                        f.raw_with_env(&args, tool, verb, &params, &env)
                    };
                    let before = std::fs::read(&file).unwrap();
                    let refused = change(false);
                    assert!(
                        refused["status"] == "error" || refused["error"].is_object(),
                        "{refused}"
                    );
                    assert_eq!(std::fs::read(&file).unwrap(), before);
                    let answer = change(true);
                    let after = std::fs::read(&file).unwrap();
                    let value: Value = serde_json::from_slice(&after).unwrap();
                    assert_eq!(
                        value.pointer(key).and_then(Value::as_str) == Some(disabled),
                        off,
                        "{agent}: {answer}"
                    );
                    assert_eq!(std::fs::read_to_string(&md).unwrap(), original);
                    if off {
                        let event = answer["event_id"].as_str().unwrap_or_default();
                        let mut undo = json!({"handle":answer["undo"]});
                        if global {
                            undo["project_path"] = json!(path);
                        }
                        let undone = f.raw_with_env(
                            &["undo", event, "--project", path],
                            "undo",
                            "undo",
                            &undo,
                            &env,
                        );
                        assert_eq!(std::fs::read(&file).unwrap(), before, "{agent}: {undone}");
                        let again = change(true);
                        assert_eq!(std::fs::read(&file).unwrap(), after, "{again}");
                    }
                }
                if global {
                    std::fs::remove_file(&md).unwrap();
                }
            }
        }
        "Split" => {
            let id = f.deployment("universal");
            // MCP's split gives every agent that reads the shared copy its own.
            let split = f.write(
                &[
                    "split",
                    "--deployment-id",
                    &id,
                    "--harness",
                    "claude-code",
                    "--harness",
                    "codex",
                ],
                "split",
                "split",
                &json!({"skills":["gamma"]}),
            );
            assert!(!f.path("gamma").exists());
            // The CLI copies to the named agents; MCP to the agents that read
            // the shared folder, which here does not include Claude Code.
            let roots: &[&str] = match f.surface {
                Surface::Cli => &[".claude/skills", ".codex/skills"],
                Surface::Mcp => &[".codex/skills"],
            };
            for root in roots {
                assert!(f.home.path().join(root).join("gamma/SKILL.md").exists());
            }
            if matches!(f.surface, Surface::Mcp) {
                f.write(&[], "undo", "undo", &json!({"handle":split["undo"]}));
                assert!(f.path("gamma").exists());
                assert!(!f.home.path().join(".codex/skills/gamma").exists());
            }
        }
        "Remove + undo" | "Undo from Activity" => {
            let removed =
                match f.surface {
                    Surface::Cli => f.call(
                        &["remove", "--id", &f.deployment("universal")],
                        "remove",
                        "remove",
                        &json!({}),
                    ),
                    Surface::Mcp => {
                        let skill = f.raw(&[], "skill", "skill", &json!({"name":"gamma"}));
                        let copy = skill["copies"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|c| c["where"] == "global")
                            .unwrap();
                        let target = json!({"skills":[copy["ref"]]});
                        if flow == "Remove + undo" {
                            let mut preview = target.clone();
                            preview["dry_run"] = json!(true);
                            let plan = f.write(&[], "remove", "remove", &preview);
                            assert!(plan["files"].as_array().unwrap().iter().any(|file| file
                                ["path"]
                                .as_str()
                                .unwrap()
                                .contains(".agents/skills/gamma")));
                            assert!(plan["undo"].is_null());
                            assert_eq!(
                                std::fs::read_to_string(f.path("gamma")).unwrap(),
                                Fixture::md("gamma", "Original")
                            );
                        }
                        f.write(&[], "remove", "remove", &target)
                    }
                };
            assert!(!f.path("gamma").exists());
            let event = match f.surface {
                Surface::Cli => removed["event_id"].as_str().unwrap(),
                Surface::Mcp => removed["undo"].as_str().unwrap(),
            };
            let restore = || {
                f.call(
                    &["restore", "--event-id", event],
                    "restore_event",
                    "restore_event",
                    &json!({"event_id":event,"force":false}),
                )
            };
            if flow == "Remove + undo" && matches!(f.surface, Surface::Mcp) {
                f.write(&[], "undo", "undo", &json!({"handle":event}));
            } else if flow == "Undo from Activity" {
                let first = restore();
                let history = f.events();
                let foreign = tempfile::tempdir().unwrap();
                std::fs::write(foreign.path().join("sentinel"), b"separate recovery").unwrap();
                undo_fixtures::stuck_plan(f.home.path(), foreign.path());
                let retry = restore();
                assert_eq!(retry["data"]["already_restored"], true, "{retry}");
                assert_eq!(retry["data"]["restore_event_id"], first["event_id"]);
                assert!(retry["event_id"].is_null(), "{retry}");
                assert_eq!(f.events(), history);
            } else {
                restore();
            }
            assert_eq!(
                std::fs::read_to_string(f.path("gamma")).unwrap(),
                Fixture::md("gamma", "Original")
            );
        }
        "Stuck recovery" => {
            let foreign = tempfile::tempdir().unwrap();
            std::fs::write(foreign.path().join("sentinel"), b"foreign bytes stay").unwrap();
            undo_fixtures::stuck_plan(f.home.path(), foreign.path());
            let id = f.deployment("universal");
            let remove = |expect_ok: bool| {
                let args = ["remove", "--id", id.as_str()];
                let input = json!({"skills":["gamma"],"where":"global"});
                if expect_ok {
                    f.write(&args, "remove", "remove", &input)
                } else {
                    f.raw(&args, "remove", "remove", &input)
                }
            };
            let blocked = remove(false);
            let error = match f.surface {
                Surface::Cli => &blocked["errors"][0],
                Surface::Mcp => &blocked["error"],
            };
            assert_eq!(error["code"], "recovery_pending", "{blocked}");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains("unrecoverable-fixture"), "{message}");
            assert!(message.contains("failed recovery runs: 1"), "{message}");
            assert!(f.path("gamma").exists());

            let listed = f.call(
                &["recovery", "list"],
                "recovery_list",
                "recovery_list",
                &json!({}),
            );
            let plan = &listed["data"]["plans"][0];
            assert_eq!(plan["id"], "unrecoverable-fixture", "{listed}");
            assert_eq!(plan["status"], "interrupted");
            assert_eq!(plan["recovery_attempts"], 1);
            let sentinel = foreign.path().join("sentinel");
            assert_eq!(plan["touched_paths"][0], sentinel.to_str().unwrap());

            let dropped = f.call(
                &["recovery", "drop", "unrecoverable-fixture"],
                "recovery_drop",
                "recovery_drop",
                &json!({"plan_id":"unrecoverable-fixture"}),
            );
            assert_eq!(dropped["data"]["plan"]["status"], "dropped", "{dropped}");
            let events = f.events();
            let event = events
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["kind"] == "recovery_plan_dropped")
                .unwrap_or_else(|| panic!("no drop event: {events}"));
            assert_eq!(event["id"], dropped["event_id"]);
            let after = f.call(
                &["recovery", "list"],
                "recovery_list",
                "recovery_list",
                &json!({}),
            );
            assert_eq!(after["data"]["plans"], json!([]), "{after}");

            remove(true);
            assert!(!f.path("gamma").exists());
            assert_eq!(std::fs::read(&sentinel).unwrap(), b"foreign bytes stay");
        }
        "Invocation policy" => {
            let result = f.call(
                &["invocation", "gamma", "--manual"],
                "invocation",
                "invocation",
                &json!({"skill":"gamma","policy":"user-only"}),
            );
            assert_eq!(result["data"]["skills"][0]["mismatch"], false, "{result}");
            assert!(std::fs::read_to_string(f.path("gamma"))
                .unwrap()
                .contains("disable-model-invocation: true"));
            let yaml = f.path("gamma").parent().unwrap().join("agents/openai.yaml");
            assert!(std::fs::read_to_string(yaml)
                .unwrap()
                .contains("allow_implicit_invocation: false"));
        }
        "Invocation check" => {
            std::fs::write(
                f.path("gamma"),
                Fixture::md("gamma", "Original").replace(
                    "description:",
                    "disable-model-invocation: true\ndescription:",
                ),
            )
            .unwrap();
            let result = f.call(
                &["invocation", "gamma"],
                "invocation",
                "invocation",
                &json!({"skill":"gamma"}),
            );
            assert_eq!(result["data"]["skills"][0]["mismatch"], true, "{result}");

            f.write(
                &["park", "gamma"],
                "park",
                "park",
                &json!({"skills":["gamma"]}),
            );
            let audit = f.raw(
                &["invocation", "--mismatches"],
                "skills",
                "invocation",
                &json!({"mismatches": true}),
            );
            let (rows, name) = match f.surface {
                Surface::Cli => (&audit["data"]["skills"], "skill"),
                Surface::Mcp => (&audit["skills"], "name"),
            };
            let gamma = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row[name] == "gamma")
                .unwrap();
            assert!(
                gamma["manual"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("cursor")),
                "{audit}"
            );
            assert!(
                gamma["auto"].as_array().unwrap().contains(&json!("codex")),
                "{audit}"
            );
        }
        "Fix" | "Frontmatter repair" => {
            std::fs::write(f.home.path().join(".agents/skill-studio.json"), "{}").unwrap();
            let malformed = "---\nname: gamma\ndescription: Use this: when broken\n---\nBody\n";
            std::fs::write(f.path("gamma"), malformed).unwrap();
            if flow == "Fix" {
                let copy = f.home.path().join(".codex/skills/gamma");
                std::fs::create_dir_all(&copy).unwrap();
                std::fs::write(copy.join("SKILL.md"), malformed).unwrap();
                let fixed = f.write(
                    &["fix", "--skill", "gamma"],
                    "fix",
                    "fix_skill",
                    &json!({"skills":["gamma"]}),
                );
                let paths = [f.path("gamma"), copy.join("SKILL.md")];
                for path in &paths {
                    assert!(!std::fs::read_to_string(path)
                        .unwrap()
                        .contains("description: Use this:"));
                }
                if matches!(f.surface, Surface::Mcp) {
                    assert_eq!(fixed["changed"].as_array().unwrap().len(), 2, "{fixed}");
                    assert!(fixed.get("left").is_none(), "{fixed}");
                    f.write(&[], "undo", "undo", &json!({"handle":fixed["undo"]}));
                } else {
                    let applied = fixed["data"]["applied"].as_array().unwrap();
                    assert_eq!(applied.len(), 2, "{fixed}");
                    let ids: Vec<_> = applied.iter().map(|repair| &repair["event_id"]).collect();
                    assert_eq!(fixed["event_ids"], json!(ids), "{fixed}");
                    assert_eq!(fixed["data"]["unrepaired"], json!([]), "{fixed}");
                    for id in fixed["event_ids"].as_array().unwrap() {
                        f.call(
                            &["restore", "--event-id", id.as_str().unwrap()],
                            "restore_event",
                            "restore_event",
                            &json!({"event_id":id}),
                        );
                    }
                }
                for path in &paths {
                    assert_eq!(std::fs::read_to_string(path).unwrap(), malformed);
                }
            } else if matches!(f.surface, Surface::Mcp) {
                // MCP repairs headers through `fix`; the preview tools are gone.
                f.write(&[], "fix", "fix", &json!({"skills":["gamma"]}));
                let fixed = std::fs::read_to_string(f.path("gamma")).unwrap();
                assert!(!fixed.contains("description: Use this:"));
            } else {
                let id = f.deployment("universal");
                let preview = f.call(
                    &["preview-repair", "--deployment-id", &id],
                    "preview_frontmatter_repair",
                    "preview_frontmatter_repair",
                    &json!({"deployment_id":id}),
                );
                let file = f.home.path().join("preview.json");
                std::fs::write(&file, serde_json::to_vec(&preview["data"]).unwrap()).unwrap();
                f.call(
                    &["apply-repair", "--preview-json", file.to_str().unwrap()],
                    "apply_frontmatter_repair",
                    "apply_frontmatter_repair",
                    &json!({"preview":preview["data"],"mode":"apply-fix"}),
                );
                let fixed = std::fs::read_to_string(f.path("gamma")).unwrap();
                assert_ne!(fixed, malformed);
                assert!(!fixed.contains("description: Use this:"));
            }
        }
        _ => panic!("flow has no executable scenario: {flow}"),
    }
}

struct Coverage {
    flow: &'static str,
    cli: &'static str,
    mcp: &'static str,
}

macro_rules! executable_coverage {
    ($($flow:literal => ($cli:ident, $mcp:ident)),* $(,)?) => {
        $(
            #[test]
            fn $cli() { exercise($flow, Surface::Cli); }
            #[test]
            fn $mcp() { exercise($flow, Surface::Mcp); }
        )*
        const COVERAGE: &[Coverage] = &[$(
            Coverage { flow: $flow, cli: stringify!($cli), mcp: stringify!($mcp) },
        )*];
    };
}

// Usage history must preserve uses and their triggers on both surfaces.
// Failure means a headless adapter loses evidence from the shared report.
executable_coverage! {
    "Update a pack with a local fork" => (cli_pack_update_preserves_fork_edits, mcp_pack_update_preserves_fork_edits),
    "Pull fork upstream" => (cli_pull_merges_upstream_and_undo_recovers_edits, mcp_pull_merges_upstream_and_undo_recovers_edits),
    "Un-fork" => (cli_unfork_reinstalls_and_undo_recovers_the_fork, mcp_unfork_reinstalls_and_undo_recovers_the_fork),
    "Fork" => (cli_fork_keeps_edits_and_restores_the_owner, mcp_fork_keeps_edits_and_restores_the_owner),
    "Follow a repo with your own skill" => (cli_your_own_skill_follows_a_repo_and_keeps_its_text, mcp_your_own_skill_follows_a_repo_and_keeps_its_text),
    "Fork a wildcard skill" => (cli_fork_wildcard_keeps_edits_and_restores_the_owner, mcp_fork_wildcard_keeps_edits_and_restores_the_owner),
    "Share an installed pack" => (cli_shares_the_installed_pack_at_its_pin, mcp_shares_the_installed_pack_at_its_pin),
    "Restore npm pack skills" => (cli_restores_npm_pack_and_undo_keeps_the_dependency, mcp_restores_npm_pack_and_undo_keeps_the_dependency),
    "Remove a pack" => (cli_removes_pack_and_preserves_edits, mcp_removes_pack_and_preserves_edits),
    "Export a pack" => (cli_exports_skill_files_to_a_new_pack, mcp_exports_skill_files_to_a_new_pack),
    "Install a pack" => (cli_installs_and_undoes_a_pack, mcp_installs_and_undoes_a_pack),
    "Restore project packs" => (cli_restores_locked_packs_and_undo_keeps_the_lock, mcp_restores_locked_packs_and_undo_keeps_the_lock),
    "Library table" => (cli_library_reports_shared_skill, mcp_library_reports_shared_skill),
    "Library table with a project" => (cli_library_with_a_project_reports_its_skills_or_names_the_missing_one, mcp_library_with_a_project_reports_its_skills_or_names_the_missing_one),
    "Missing locked skills" => (cli_reports_missing_locked_skills, mcp_reports_missing_locked_skills),
    "Usage history" => (cli_usage_history_counts_uses_or_names_the_missing_evidence, mcp_usage_history_counts_uses_or_names_the_missing_evidence),
    "Compare agents" => (cli_compare_names_the_agent_that_does_not_see_a_used_skill, mcp_compare_names_the_agent_that_does_not_see_a_used_skill),
    "Invocation policy" => (cli_invocation_manual_sets_both_keys_or_names_the_auto_copy, mcp_invocation_manual_sets_both_keys_or_names_the_auto_copy),
    "Invocation check" => (cli_invocation_check_reports_mismatch_or_names_the_missing_policy, mcp_invocation_check_reports_mismatch_or_names_the_missing_policy),
    "First launch harness detect" => (cli_harness_detection_reports_codex_or_names_the_missing_agent, mcp_harness_detection_reports_codex_or_names_the_missing_agent),
    "First launch requirements" => (cli_doctor_names_missing_node_and_gh_with_their_fix, mcp_doctor_names_missing_node_and_gh_with_their_fix),
    "Scan" => (cli_scan_reports_shared_gamma_or_names_the_missing_deployment, mcp_scan_reports_shared_gamma_or_names_the_missing_deployment),
    "Skill that needs a missing skill" => (cli_diagnose_names_the_skill_that_is_not_installed, mcp_diagnose_names_the_skill_that_is_not_installed),
    "Skill that uses a home path" => (cli_warns_without_exposing_the_home_path, mcp_warns_without_exposing_the_home_path),
    "Activity" => (cli_activity_contains_install_or_names_the_missing_event, mcp_activity_contains_install_or_names_the_missing_event),
    "Outdated check" => (cli_outdated_reports_gamma_or_names_the_missing_result, mcp_outdated_reports_gamma_or_names_the_missing_result),
    "Install" => (cli_install_writes_gamma_or_names_the_missing_bytes, mcp_install_writes_gamma_or_names_the_missing_bytes),
    "Install from a reported source" => (cli_reported_source_installs_nothing_until_allowed, mcp_reported_source_installs_nothing_until_allowed),
    "Install with no connection to npm" => (cli_add_names_the_missing_connection_to_npm, mcp_add_names_the_missing_connection_to_npm),
    "Update one" => (cli_update_replaces_gamma_bytes_or_names_the_stale_copy, mcp_update_replaces_gamma_bytes_or_names_the_stale_copy),
    "Update all" => (cli_update_all_replaces_each_copy_or_names_the_stale_skill, mcp_update_all_replaces_each_copy_or_names_the_stale_skill),
    "Update a skill pinned to a commit" => (cli_update_moves_a_commit_pin_and_installs_the_newest_files, mcp_update_moves_a_commit_pin_and_installs_the_newest_files),
    "Park / unpark" => (cli_park_unpark_moves_and_restores_gamma_or_names_the_wrong_path, mcp_park_unpark_moves_and_restores_gamma_or_names_the_wrong_path),
    "Park for every agent" => (cli_park_all_removes_and_restores_shared_bytes_or_names_the_wrong_path, mcp_park_all_removes_and_restores_shared_bytes_or_names_the_wrong_path),
    "Turn off for one agent" => (cli_agent_off_changes_only_its_settings_or_names_the_moved_skill, mcp_agent_off_changes_only_its_settings_or_names_the_moved_skill),
    "Split" => (cli_split_writes_claude_and_codex_copies_or_names_the_missing_copy, mcp_split_writes_claude_and_codex_copies_or_names_the_missing_copy),
    "Remove + undo" => (cli_remove_restore_recovers_gamma_bytes_or_names_the_missing_restore, mcp_remove_restore_recovers_gamma_bytes_or_names_the_missing_restore),
    "Remove a skill added for one agent" => (cli_removes_and_restores_a_skill_added_for_one_agent, mcp_removes_and_restores_a_skill_added_for_one_agent),
    "Fix" => (cli_fix_repairs_yaml_or_names_the_still_broken_header, mcp_fix_repairs_yaml_or_names_the_still_broken_header),
    "Undo from Activity" => (cli_activity_undo_restores_gamma_or_names_the_missing_bytes, mcp_activity_undo_restores_gamma_or_names_the_missing_bytes),
    "Frontmatter repair" => (cli_repair_applies_preview_or_names_the_unchanged_header, mcp_repair_applies_preview_or_names_the_unchanged_header),
    "Stuck recovery" => (cli_recovery_drop_unblocks_writes_or_names_the_stuck_plan, mcp_recovery_drop_unblocks_writes_or_names_the_stuck_plan),
}

#[test]
fn every_desktop_flow_has_named_executable_cli_and_mcp_coverage_or_an_explicit_gap() {
    let docs = include_str!("../../../docs/flows.md");
    let mut seen = std::collections::BTreeSet::new();
    for row in docs
        .split("## Timing")
        .next()
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("| "))
        .skip(2)
    {
        let columns: Vec<_> = row.split('|').map(str::trim).collect();
        assert_eq!(
            columns.len(),
            11,
            "flow needs named executable coverage: {}",
            columns[1]
        );
        if columns[7].starts_with("Gap: ") {
            assert!(columns[7].len() > 35);
            assert_eq!(columns[5], "Unavailable");
            assert_eq!(columns[6], "Unavailable");
            assert_eq!(columns[8], "Unavailable");
            assert_eq!(columns[9], "Unavailable");
            continue;
        }
        let coverage = COVERAGE
            .iter()
            .find(|case| case.flow == columns[1])
            .unwrap_or_else(|| panic!("no executable scenarios for {}", columns[1]));
        assert_eq!(columns[8], coverage.cli);
        assert_eq!(columns[9], coverage.mcp);
        assert!(seen.insert(coverage.flow), "duplicate flow");
    }
    assert_eq!(
        seen.len(),
        COVERAGE.len(),
        "an executable flow disappeared from the docs"
    );
}

/// The CLI help and MCP tool snapshots are generated from the binaries. Match
/// their names only in the corresponding columns of the flow tables, so a
/// passing reference in some other flow's explanation cannot cover a command.
#[test]
fn every_cli_command_and_mcp_tool_has_a_documented_flow() {
    use std::collections::{BTreeMap, BTreeSet};

    let help: BTreeMap<&str, String> =
        serde_json::from_str(include_str!("../../../.gate/snapshots/cli.snap")).unwrap();
    let mut commands: BTreeSet<_> = help.keys().copied().collect();
    commands.remove("<root>");
    let tools: Vec<Value> =
        serde_json::from_str(include_str!("../../../.gate/snapshots/mcp.snap")).unwrap();
    let mut missing_tools: BTreeSet<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .chain(skill_studio_mcp::DEV_TOOLS.iter().copied())
        .collect();
    let mut covered = BTreeSet::new();
    let mut columns = None;
    for row in include_str!("../../../docs/flows.md").lines() {
        if !row.starts_with('|') {
            columns = None;
            continue;
        }
        // A literal pipe in an example is escaped in Markdown.
        let row = row.replace(r"\|", " or ");
        let cells: Vec<_> = row.split('|').map(str::trim).collect();
        if let Some(cli) = cells.iter().position(|cell| *cell == "CLI") {
            columns = cells
                .iter()
                .position(|cell| matches!(*cell, "MCP" | "MCP tool"))
                .map(|mcp| (cli, mcp));
            continue;
        }
        let Some((cli, mcp)) = columns else { continue };
        for tool in cells[mcp].split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_') {
            missing_tools.remove(tool);
        }
        let cli = cells[cli];
        let fragments: Vec<_> = if cli.contains('`') {
            cli.split('`').skip(1).step_by(2).collect()
        } else {
            vec![cli]
        };
        for command in fragments
            .into_iter()
            .flat_map(|s| s.split(" / "))
            .flat_map(|s| s.split(", "))
        {
            let command = command.strip_prefix("skill-studio ").unwrap_or(command);
            for name in &commands {
                if command
                    .strip_prefix(*name)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with(' '))
                {
                    covered.insert(*name);
                }
            }
        }
    }
    let missing_commands: Vec<_> = commands.difference(&covered).collect();
    assert!(
        missing_commands.is_empty() && missing_tools.is_empty(),
        "flows.md needs rows for CLI {missing_commands:?} and MCP {missing_tools:?}"
    );
}

#[test]
fn cli_quarantine_sweep_removes_the_expired_copy_and_keeps_the_installed_skill() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".agents/skills");
    let installed = root.join("gamma");
    let expired = root.join(".skill-studio-quarantine/gamma-00000000000000000000000000");
    for dir in [&installed, &expired] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), Fixture::md("gamma", "Sweep test")).unwrap();
    }
    let result = headless::cli(home.path(), &["sweep-quarantine"]);
    assert_eq!(result["status"], "ok", "{result}");
    assert!(!expired.exists());
    assert!(installed.join("SKILL.md").is_file());
}

#[test]
fn cli_and_mcp_write_the_same_scrubbed_problem_report() {
    let home = tempfile::tempdir().unwrap();
    let stale = home.path().join("private-project-name");
    let env = [(
        "SKILL_STUDIO_PROJECT".to_owned(),
        stale.display().to_string(),
    )];
    let failure = headless::mcp_with_env(home.path(), "overview", &serde_json::json!({}), &env);
    let text = failure["result"]["content"][0]["text"].as_str().unwrap();
    let visible: serde_json::Value = serde_json::from_str(text).unwrap();
    let id = visible["error"]["correlation_id"].as_str().unwrap();
    assert_eq!(visible["error"]["code"], "invalid_scope");
    assert_eq!(
        id,
        failure["result"]["_meta"]["skill-studio/correlation_id"]
    );
    let req = serde_json::json!({"correlation_id": id, "error_code": "invalid_scope"});
    let mcp = headless::mcp_with_env(home.path(), "report_problem", &req, &env);
    let saved = std::path::Path::new(
        mcp["result"]["structuredContent"]["data"]["path"]
            .as_str()
            .unwrap(),
    );
    let reports = home
        .path()
        .canonicalize()
        .unwrap()
        .join(".agents/skill-studio-reports");
    assert_eq!(saved.parent(), Some(reports.as_path()));
    let expected = serde_json::json!({
        "correlation_id": id, "operation": null, "error_code": "invalid_scope", "version": env!("CARGO_PKG_VERSION")
    });
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(saved).unwrap()).unwrap();
    assert_eq!(report, expected);

    let cli = headless::cli(
        home.path(),
        &[
            "report-problem",
            id,
            "--error-code",
            "invalid_scope",
            "--project",
            stale.to_str().unwrap(),
        ],
    );
    let path = std::path::Path::new(cli["data"]["path"].as_str().unwrap());
    assert_eq!(path.parent(), Some(reports.as_path()));
    assert_ne!(saved, path);
    assert_eq!(std::fs::read(saved).unwrap(), std::fs::read(path).unwrap());
}

#[test]
fn outdated_finds_an_older_project_copy_when_the_global_copy_is_current() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new(Surface::Cli);
    let home = fixture.home.path().canonicalize().unwrap();
    let project = home.join("project");
    for (root, ledger, pin) in [
        (&home, home.join(".agents"), "current"),
        (&project, project.clone(), "old"),
    ] {
        let copy = root.join(".agents/skills/shared");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(copy.join("SKILL.md"), Fixture::md("shared", "Shared")).unwrap();
        let beside = root.join(".agents/skills/beside");
        std::fs::create_dir_all(&beside).unwrap();
        std::fs::write(beside.join("SKILL.md"), Fixture::md("beside", "Beside")).unwrap();
        std::fs::write(
            ledger.join("agents.toml"),
            "[[skills]]\nname='shared'\nsource='org/pack'\n[[skills]]\nname='beside'\nsource='org/pack'\n",
        )
        .unwrap();
        let lock = format!(
            "[skills.shared]\nsource='org/pack'\nresolved_url='https://github.com/org/pack'\nresolved_path='skills/shared'\nresolved_commit='{pin}'\n[skills.beside]\nsource='org/pack'\nresolved_url='https://github.com/org/pack'\nresolved_path='skills/beside'\nresolved_commit='current'\n"
        );
        std::fs::write(ledger.join("agents.lock"), lock).unwrap();
    }
    let gh = home.join("gh");
    std::fs::write(
        &gh,
        "#!/bin/sh\nprintf 'current\\t2026-01-01T00:00:00Z\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = [
        ("PATH".to_owned(), home.display().to_string()),
        (
            "SKILL_STUDIO_PROJECT".to_owned(),
            project.display().to_string(),
        ),
    ];
    let cli = headless::cli_with_env(
        &home,
        &[
            "outdated",
            "--skill",
            "shared",
            "--detail",
            "full",
            "--project",
            project.to_str().unwrap(),
        ],
        &env,
    );
    let mcp = headless::mcp_with_env(
        &home,
        "check_updates",
        &json!({"skills":["shared"],"detail":"full"}),
        &env,
    );
    for answer in [&cli, &mcp["result"]["structuredContent"]] {
        let (currency, installed, latest) = skill_update(answer, "shared");
        assert_eq!(currency, "update_available", "{answer}");
        assert_eq!(installed, "old");
        assert_eq!(latest, "current");
    }

    // The suggested command should select just the outdated skill.
    for tool in ["node", "npx"] {
        std::fs::write(home.join(tool), "#!/bin/sh\necho v20.0.0\n").unwrap();
        std::fs::set_permissions(home.join(tool), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let shown = crate::test_home::command(env!("CARGO_BIN_EXE_skill-studio"), &home)
        .args(["outdated", "--project", project.to_str().unwrap()])
        .args(["--home", home.to_str().unwrap()])
        .envs(env.iter().cloned())
        .output()
        .unwrap();
    let shown = String::from_utf8(shown.stdout).unwrap();
    let last = shown.trim_end().lines().last().unwrap();
    let (_, update) = last.split_once("skill-studio ").unwrap();
    let mut args: Vec<_> = update.split_whitespace().collect();
    // There is no git here to check the files for edits with.
    args.extend(["--dry-run", "--overwrite-edits"]);
    let plan = headless::cli_request(&home, &args, &env, false);
    let steps = plan["data"]["steps"].as_array().unwrap();
    assert!(steps.iter().all(|step| step["skill"] == "shared"));
    assert!(
        steps
            .iter()
            .any(|step| step["skill"] == "shared" && step["state"]["state"] == "planned"),
        "{shown}\n{plan}"
    );
}
