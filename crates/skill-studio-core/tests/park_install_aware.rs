// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr
)]

//! Real-disk tests for install-aware Park (#389): a parked skill must stay
//! parked when its installer runs again. The dotagents stub below stands in
//! for the real `dotagents`: `remove` edits `agents.toml` and `agents.lock`
//! the way the real command does, and `install` recreates every listed,
//! non-excluded skill. Each test names the flow, what must hold, and what a
//! failure means.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use skill_studio_core::dto::{DeploymentDto, ListEventsRequest, ParkRequest, ScanRequest};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{RootKind, RootScope};
use skill_studio_core::ops;
use skill_studio_core::ports::{
    CancelToken, NeverCancel, Ports, ProcessOutput, ProcessSpawner, ProcessSpec, Runtime,
};
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, unique_temp_dir};
use skill_studio_core::testing::{FakeClock, FakeIds, FakeToolLookup, RecordingSink};
use skill_studio_core::CoreError;

use skill_studio_host::{FileLease, RealFs, SqliteHistoryOpener};

const DOTAGENTS: &str = "/fake/bin/dotagents";
const NPX: &str = "/fake/bin/npx";

/// One `dotagents` run the stub saw.
#[derive(Clone)]
struct Call {
    args: Vec<String>,
}

/// A fake `dotagents` over the temp home. `wildcard_pool` is what a
/// `name = "*"` entry's source holds. Like the real command, `remove` asks
/// "Add to exclude list?" unless `-y` is given, and with no terminal it exits
/// 0 and changes nothing.
struct FakeDotagents {
    home: PathBuf,
    wildcard_pool: Vec<String>,
    calls: Mutex<Vec<Call>>,
    /// Exit code `remove` reports; non-zero also changes nothing.
    remove_exit: AtomicI32,
    /// Drops `-y` before `remove` looks at its arguments.
    ignore_yes: AtomicBool,
    /// Panics inside `remove`: the process dies after the copy moved.
    crash_in_remove: AtomicBool,
    /// `remove` leaves the skill's `agents.lock` row in place.
    keep_lock_row: AtomicBool,
    /// `remove` never writes `agents.toml`, as real dotagents does with a
    /// multi-line `exclude` or CRLF line endings.
    leave_toml: AtomicBool,
    /// A failed `remove` leaves a folder at the skill's own path, so the
    /// rollback cannot move the parked copy back.
    block_move_back: AtomicBool,
    /// `remove` also writes an unrelated skill into `agents.toml`, as another
    /// tool editing the file at the same time would.
    add_unrelated_entry: AtomicBool,
    exclude_unrelated: AtomicBool,
    /// `remove` rewrites the files, then exits non-zero.
    fail_after_edit: AtomicBool,
}

impl FakeDotagents {
    fn new(home: &Path, wildcard_pool: &[&str]) -> Arc<Self> {
        Arc::new(FakeDotagents {
            home: home.to_path_buf(),
            wildcard_pool: wildcard_pool.iter().map(|s| (*s).to_string()).collect(),
            calls: Mutex::new(Vec::new()),
            remove_exit: AtomicI32::new(0),
            ignore_yes: AtomicBool::new(false),
            crash_in_remove: AtomicBool::new(false),
            keep_lock_row: AtomicBool::new(false),
            leave_toml: AtomicBool::new(false),
            block_move_back: AtomicBool::new(false),
            add_unrelated_entry: AtomicBool::new(false),
            exclude_unrelated: AtomicBool::new(false),
            fail_after_edit: AtomicBool::new(false),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.args.clone())
            .collect()
    }

    fn toml_path(&self) -> PathBuf {
        self.home.join(".agents/agents.toml")
    }

    fn lock_path(&self) -> PathBuf {
        self.home.join(".agents/agents.lock")
    }

    fn skill_dir(&self, name: &str) -> PathBuf {
        self.home.join(".agents/skills").join(name)
    }

    fn write_lock_row(&self, name: &str, source: &str) {
        let lock = std::fs::read_to_string(self.lock_path()).unwrap_or_default();
        if !lock.contains(&format!("[skills.{name}]")) {
            let lock = format!("{lock}[skills.{name}]\nsource = \"{source}\"\n");
            std::fs::write(self.lock_path(), lock).unwrap();
        }
    }

    /// `remove` for the config in `dir`, whose skills live in `skills_dir`.
    /// Like the real command, a `name = "*"` entry supplies the skill only
    /// when its `source` equals the skill's `agents.lock` source and it does
    /// not exclude the name; the exclude goes to the first such entry, and
    /// is not written when that entry's list spans several lines.
    fn remove(dir: &Path, skills_dir: &Path, name: &str, keep_lock_row: bool, leave_toml: bool) {
        let toml_path = dir.join("agents.toml");
        let lock_path = dir.join("agents.lock");
        let text = std::fs::read_to_string(&toml_path).unwrap();
        let mut doc = text.parse::<toml_edit::DocumentMut>().unwrap();
        let lock = std::fs::read_to_string(&lock_path).unwrap_or_default();
        let mut lock_doc = lock.parse::<toml_edit::DocumentMut>().unwrap();
        let locked_source = lock_doc
            .get("skills")
            .and_then(toml_edit::Item::as_table)
            .and_then(|skills| skills.get(name))
            .and_then(|row| row.get("source"))
            .and_then(toml_edit::Item::as_str)
            .map(str::to_string);
        let rows = doc
            .get_mut("skills")
            .and_then(toml_edit::Item::as_array_of_tables_mut)
            .unwrap();
        let explicit = rows
            .iter()
            .position(|row| row.get("name").and_then(toml_edit::Item::as_str) == Some(name));
        let mut write_toml = !leave_toml;
        if let Some(index) = explicit {
            rows.remove(index);
        } else {
            let wildcard = rows
                .iter_mut()
                .find(|row| {
                    row.get("name").and_then(toml_edit::Item::as_str) == Some("*")
                        && row.get("source").and_then(toml_edit::Item::as_str)
                            == locked_source.as_deref()
                        && !row
                            .get("exclude")
                            .and_then(toml_edit::Item::as_array)
                            .is_some_and(|list| list.iter().any(|item| item.as_str() == Some(name)))
                })
                .unwrap();
            if wildcard.get("exclude").is_none() {
                wildcard["exclude"] = toml_edit::value(toml_edit::Array::new());
            }
            let exclude = wildcard["exclude"].as_array_mut().unwrap();
            if exclude.to_string().contains('\n') {
                write_toml = false;
            } else {
                exclude.push(name.to_string());
            }
        }
        if write_toml {
            std::fs::write(&toml_path, doc.to_string()).unwrap();
        }
        std::fs::remove_dir_all(skills_dir.join(name)).ok();
        let gitignore = skills_dir.with_file_name(".gitignore");
        if let Ok(text) = std::fs::read_to_string(&gitignore) {
            let kept: Vec<&str> = text
                .lines()
                .filter(|line| *line != format!("/skills/{name}"))
                .collect();
            std::fs::write(&gitignore, format!("{}\n", kept.join("\n"))).unwrap();
        }
        if !keep_lock_row {
            if let Some(skills) = lock_doc
                .get_mut("skills")
                .and_then(toml_edit::Item::as_table_mut)
            {
                skills.remove(name);
                // dotagents leaves the emptied table behind as a bare `[skills]`.
                skills.set_implicit(false);
            }
            std::fs::write(&lock_path, lock_doc.to_string()).unwrap();
        }
    }

    fn install(&self) {
        let text = std::fs::read_to_string(self.toml_path()).unwrap();
        let doc = text.parse::<toml_edit::DocumentMut>().unwrap();
        let mut wanted: Vec<(String, String)> = Vec::new();
        for row in doc
            .get("skills")
            .and_then(toml_edit::Item::as_array_of_tables)
            .unwrap()
        {
            let source = row
                .get("source")
                .and_then(toml_edit::Item::as_str)
                .unwrap()
                .to_string();
            match row.get("name").and_then(toml_edit::Item::as_str).unwrap() {
                "*" => {
                    let excluded: Vec<&str> = row
                        .get("exclude")
                        .and_then(toml_edit::Item::as_array)
                        .map(|list| list.iter().filter_map(|item| item.as_str()).collect())
                        .unwrap_or_default();
                    wanted.extend(
                        self.wildcard_pool
                            .iter()
                            .filter(|name| !excluded.contains(&name.as_str()))
                            .map(|name| (name.clone(), source.clone())),
                    );
                }
                name => wanted.push((name.to_string(), source)),
            }
        }
        for (name, source) in wanted {
            let dir = self.skill_dir(&name);
            if !dir.exists() {
                write_skill(&dir, &name);
            }
            self.write_lock_row(&name, &source);
        }
    }
}

fn env_value<'a>(spec: &'a ProcessSpec, key: &str) -> Option<&'a str> {
    spec.env
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

impl ProcessSpawner for FakeDotagents {
    fn run(
        &self,
        spec: &ProcessSpec,
        _cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, CoreError> {
        let mut spec = spec.clone();
        if spec.program == NPX {
            let wrapper: Vec<String> = spec.args.drain(..2).collect();
            assert_eq!(wrapper, ["-y", "@sentry/dotagents"]);
        } else {
            assert_eq!(spec.program, DOTAGENTS);
        }
        let spec = &spec;
        self.calls.lock().unwrap().push(Call {
            args: spec.args.clone(),
        });
        let mut status = 0;
        match spec.args.iter().position(|arg| arg == "remove") {
            Some(index) => {
                assert!(
                    !self.crash_in_remove.load(Ordering::SeqCst),
                    "the process died inside dotagents remove"
                );
                status = self.remove_exit.load(Ordering::SeqCst);
                let failing_edit = self.fail_after_edit.load(Ordering::SeqCst);
                if failing_edit {
                    status = 0;
                }
                let confirmed = spec.args.iter().any(|arg| arg == "-y")
                    && !self.ignore_yes.load(Ordering::SeqCst);
                if status == 0 && confirmed {
                    let name = &spec.args[index + 1];
                    if spec.args.iter().any(|arg| arg == "--project") {
                        let project = spec.cwd.clone().unwrap();
                        assert_eq!(env_value(spec, "DOTAGENTS_HOME"), Some(""));
                        Self::remove(
                            &project,
                            &project.join(".agents/skills"),
                            name,
                            self.keep_lock_row.load(Ordering::SeqCst),
                            self.leave_toml.load(Ordering::SeqCst),
                        );
                    } else {
                        let dir = PathBuf::from(env_value(spec, "DOTAGENTS_HOME").unwrap());
                        Self::remove(
                            &dir,
                            &dir.join("skills"),
                            name,
                            self.keep_lock_row.load(Ordering::SeqCst),
                            self.leave_toml.load(Ordering::SeqCst),
                        );
                    }
                }
                if failing_edit {
                    status = 3;
                }
            }
            None => self.install(),
        }
        if status == 0 && self.add_unrelated_entry.load(Ordering::SeqCst) {
            let toml = std::fs::read_to_string(self.toml_path()).unwrap();
            let toml = toml + "\n[[skills]]\nname = \"extra\"\nsource = \"owner/extra\"\n";
            std::fs::write(self.toml_path(), toml).unwrap();
        }
        if status == 0 && self.exclude_unrelated.load(Ordering::SeqCst) {
            let text = read(&self.toml_path());
            std::fs::write(
                self.toml_path(),
                text.replace("exclude = []", "exclude = [\"foo\"]"),
            )
            .unwrap();
        }
        if status != 0 && self.block_move_back.load(Ordering::SeqCst) {
            write_skill(&self.skill_dir("foo"), "foo");
        }
        Ok(ProcessOutput {
            status: Some(status),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        })
    }
}

/// Runs `dotagents install` through the stub, as a person would in a terminal.
fn dotagents_install(stub: &FakeDotagents) {
    let spec = ProcessSpec {
        program: DOTAGENTS.to_string(),
        args: vec!["install".to_string()],
        cwd: None,
        env: Vec::new(),
        timeout_ms: 1_000,
    };
    stub.run(&spec, &NeverCancel).unwrap();
}

fn write_skill(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: a parkable skill\n---\nBody.\n"),
    )
    .unwrap();
}

fn runtime(home: &Path, spawner: Arc<dyn ProcessSpawner>, dotagents_on_path: bool) -> Runtime {
    runtime_with_projects(home, spawner, dotagents_on_path, Vec::new())
}

fn runtime_with_projects(
    home: &Path,
    spawner: Arc<dyn ProcessSpawner>,
    dotagents_on_path: bool,
    projects: Vec<PathBuf>,
) -> Runtime {
    let binaries: &[(&str, &str)] = if dotagents_on_path {
        &[("dotagents", DOTAGENTS)]
    } else {
        &[]
    };
    runtime_with_tools(home, spawner, binaries, projects)
}

fn runtime_with_tools(
    home: &Path,
    spawner: Arc<dyn ProcessSpawner>,
    binaries: &[(&str, &str)],
    projects: Vec<PathBuf>,
) -> Runtime {
    let mut tools = FakeToolLookup::default();
    for (name, path) in binaries {
        tools
            .binaries
            .insert((*name).to_string(), PathBuf::from(path));
    }
    let ports = Ports {
        fs: Arc::new(RealFs::new()),
        clock: Arc::new(FakeClock::at(0)),
        ids: Arc::new(FakeIds::default()),
        leases: Arc::new(FileLease::new(home.join(".leases"))),
        history: Arc::new(SqliteHistoryOpener::new(
            home.join(".history").join("events.sqlite3"),
        )),
        sink: Arc::new(RecordingSink::default()),
        spawner: Some(spawner),
        discovery: None,
        tools: Some(Arc::new(tools)),
        catalog: Arc::new(HarnessCatalog::builtin()),
        telemetry: Arc::new(skill_studio_core::ports::NoopTelemetry),
        scan_memo: None,
        codex_reload: None,
    };
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit { paths: projects };
    Runtime::new(&scope, ports).unwrap()
}

fn copies(rt: &Runtime, name: &str) -> Vec<DeploymentDto> {
    ops::scan(rt, &ctx(), &ScanRequest::default())
        .unwrap()
        .skills
        .into_iter()
        .filter(|skill| skill.name.0 == name)
        .flat_map(|skill| skill.deployments)
        .collect()
}

fn live_copy(rt: &Runtime, name: &str) -> DeploymentDto {
    copies(rt, name)
        .into_iter()
        .find(|d| d.root.kind == RootKind::Universal)
        .unwrap_or_else(|| panic!("no live Universal copy of {name}"))
}

fn live_project_copy(rt: &Runtime, name: &str) -> DeploymentDto {
    copies(rt, name)
        .into_iter()
        .find(|d| {
            matches!(d.root.scope, RootScope::Project(_)) && d.root.kind == RootKind::Universal
        })
        .unwrap_or_else(|| panic!("no live project copy of {name}"))
}

const EXPLICIT_TOML: &str = "# my dotagents setup\nversion = 1\n\n[[skills]]\nname = \"foo\"\nsource = \"owner/foo\"\n\n[[skills]]\nname = \"bar\"\nsource = \"owner/bar\"\n";
const FOO_LOCK: &str = "[skills.foo]\nsource = \"owner/foo\"\n";

/// A temp home where dotagents has installed `foo` and `bar` from `toml`.
fn dotagents_home(label: &str, toml: &str) -> (PathBuf, Arc<FakeDotagents>) {
    dotagents_home_with_pool(label, toml, &["foo", "bar"])
}

/// Like [`dotagents_home`], with `pool` as what a `name = "*"` source holds.
fn dotagents_home_with_pool(
    label: &str,
    toml: &str,
    pool: &[&str],
) -> (PathBuf, Arc<FakeDotagents>) {
    let home = unique_temp_dir(label);
    std::fs::create_dir_all(home.join(".agents")).unwrap();
    std::fs::write(home.join(".agents/agents.toml"), toml).unwrap();
    let stub = FakeDotagents::new(&home, pool);
    dotagents_install(&stub);
    (home, stub)
}

/// A project at `project` whose `agents.toml` lists `foo`, with a live copy.
fn project_with_foo(project: &Path) {
    std::fs::create_dir_all(project).unwrap();
    std::fs::write(project.join("agents.toml"), EXPLICIT_TOML).unwrap();
    std::fs::write(project.join("agents.lock"), FOO_LOCK).unwrap();
    write_skill(&project.join(".agents/skills/foo"), "foo");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn statuses(rt: &Runtime) -> Vec<String> {
    ops::list_events(rt, &ctx(), &ListEventsRequest::default())
        .unwrap()
        .into_iter()
        .map(|event| event.status)
        .collect()
}

/// Flow: park a project skill when the project folder is a link into a
/// folder inside a bigger git repository. Expectation: park is refused with
/// the git root, as for the real path. Failure: the link hides the
/// repository, and dotagents edits the repository's `agents.toml`.
#[cfg(unix)]
#[test]
fn project_park_through_a_link_into_a_larger_repository_is_refused() {
    let home = unique_temp_dir("park_dotagents_linked");
    let repo = home.join("repo");
    let project = repo.join("packages/app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    project_with_foo(&project);
    let link = home.join("linked-app");
    std::os::unix::fs::symlink(&project, &link).unwrap();
    let stub = FakeDotagents::new(&home, &[]);
    let rt = runtime_with_projects(&home, stub.clone(), true, vec![link.clone()]);
    let live = live_project_copy(&rt, "foo");

    let err = ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: live.id,
        },
    )
    .unwrap_err();

    assert!(err.message.contains("git root"), "{}", err.message);
    assert!(stub.calls().is_empty());
    std::fs::remove_dir_all(&home).ok();
}

/// Flow: `.agents/.gitignore` is a link to a file outside the home and the
/// configured projects. Expectation: park refuses before anything moves or
/// dotagents runs. Failure: park succeeds and turn-on later fails at the
/// ignore file, leaving the skill parked.
#[cfg(unix)]
#[test]
fn an_ignore_file_link_leaving_the_scope_makes_park_refuse_and_nothing_moves() {
    let (home, stub) = dotagents_home("park_dotagents_ignore_outside", EXPLICIT_TOML);
    let outside = unique_temp_dir("park_dotagents_ignore_outside_target");
    std::fs::create_dir_all(&outside).unwrap();
    let target = outside.join("ignore");
    std::fs::write(&target, "/skills/foo\n").unwrap();
    std::os::unix::fs::symlink(&target, home.join(".agents/.gitignore")).unwrap();
    let rt = runtime(&home, stub.clone(), true);
    let calls_before = stub.calls().len();

    let err = ops::park(
        &rt,
        &ctx(),
        &ParkRequest {
            deployment_id: live_copy(&rt, "foo").id,
        },
    )
    .unwrap_err();

    assert!(err.message.contains("outside"), "{}", err.message);
    assert!(home.join(".agents/skills/foo/SKILL.md").exists());
    assert!(!home.join(".agents/skills-parked").exists());
    assert_eq!(stub.calls().len(), calls_before);
    assert_eq!(read(&target), "/skills/foo\n");
    assert!(statuses(&rt).is_empty());
    std::fs::remove_dir_all(&home).ok();
    std::fs::remove_dir_all(&outside).ok();
}
