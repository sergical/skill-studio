// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Given 400- and 4,000-skill estates across the harness roots with 20% linked from
//! the shared root, full and usage scans read each `SKILL.md`
//! once and list each directory once. The counts must not grow with
//! links or harnesses. With a scan memo, a rescan reads only the
//! `SKILL.md` files that changed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use skill_studio_core::bench_estate::estate;
use skill_studio_core::dto::{Completeness, DoctorRequest, ScanRequest};
use skill_studio_core::harness::{HarnessCatalog, RootRole, ScopeLevel};
use skill_studio_core::identity::{MOVE_ASIDE_DIR_NAME, PARKED_ROOT_RELATIVE};
use skill_studio_core::ops::{doctor, scan, scan_for_usage, scan_for_usage_counts};
use skill_studio_core::ops_skill_links::{skill_links, SkillLinksRequest};
use skill_studio_core::ports::{
    DirEntryFacts, ExclusiveGuard, FileFacts, Ports, Runtime, ScopeFs, ScopedPath,
};
use skill_studio_core::scan_memo::ScanMemo;
use skill_studio_core::scope::{ProjectSelection, RuntimeScope};
use skill_studio_core::testing::golden::{ctx, materialized_ports, unique_temp_dir};
use skill_studio_core::testing::FakeClock;

use skill_studio_host::{default_ports_for_scope, FileLease, RealFs};

/// Records directory listings and counts successful content reads, including
/// repeated reads of the same file. Byte counts use the actual payload. The
/// memo tests also track reads of `SKILL.md` separately from supporting files.
#[derive(Default)]
struct CountingFs {
    inner: Option<Arc<dyn ScopeFs>>,
    canonicalize: AtomicU64,
    symlink_metadata: AtomicU64,
    read_link: AtomicU64,
    read_dir_calls: Mutex<Vec<PathBuf>>,
    ancestor_holds: AtomicU64,
    files_read: AtomicU64,
    bytes_read: AtomicU64,
    write_atomic: AtomicU64,
    rename: AtomicU64,
    skill_md_reads: AtomicU64,
    /// One call to fail, as a call does when the process has too many open
    /// files.
    fail: Mutex<Option<FailCall>>,
}

/// Fails the call to `method` on `path` after `skip` calls to it succeeded.
struct FailCall {
    method: &'static str,
    path: PathBuf,
    skip: u32,
}

impl CountingFs {
    fn wrap(inner: Arc<dyn ScopeFs>) -> Self {
        CountingFs {
            inner: Some(inner),
            ..Default::default()
        }
    }

    fn inner(&self) -> &dyn ScopeFs {
        self.inner.as_deref().expect("CountingFs::wrap sets inner")
    }

    fn count(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::SeqCst);
    }

    fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::SeqCst)
    }

    fn record_read(&self, path: &Path, len: usize) {
        Self::count(&self.files_read);
        self.bytes_read.fetch_add(len as u64, Ordering::SeqCst);
        if path.ends_with("SKILL.md") {
            Self::count(&self.skill_md_reads);
        }
    }

    fn fail_call(&self, method: &'static str, path: &Path) -> std::io::Result<()> {
        let mut fail = self.fail.lock().expect("fail lock");
        let Some(call) = fail.as_mut() else {
            return Ok(());
        };
        if call.method != method || call.path != path {
            return Ok(());
        }
        if call.skip > 0 {
            call.skip -= 1;
            return Ok(());
        }
        *fail = None;
        Err(std::io::Error::other("too many open files"))
    }
}

impl ScopeFs for CountingFs {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        Self::count(&self.canonicalize);
        self.fail_call("canonicalize", path)?;
        self.inner().canonicalize(path)
    }
    fn symlink_metadata(&self, path: &Path) -> std::io::Result<FileFacts> {
        Self::count(&self.symlink_metadata);
        self.fail_call("symlink_metadata", path)?;
        self.inner().symlink_metadata(path)
    }
    fn read_link(&self, path: &Path) -> std::io::Result<PathBuf> {
        Self::count(&self.read_link);
        self.inner().read_link(path)
    }
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntryFacts>> {
        self.read_dir_calls
            .lock()
            .expect("read_dir_calls lock")
            .push(path.to_path_buf());
        self.inner().read_dir(path)
    }
    fn ancestor_holds(&self, start: &Path, name: &str) -> std::io::Result<bool> {
        Self::count(&self.ancestor_holds);
        self.inner().ancestor_holds(start, name)
    }
    fn read_capped(&self, path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
        self.fail_call("read_capped", path)?;
        let bytes = self.inner().read_capped(path, max_bytes)?;
        self.record_read(path, bytes.len());
        Ok(bytes)
    }
    fn read_prefix(&self, path: &Path, limit: u64) -> std::io::Result<(Vec<u8>, bool)> {
        let result = self.inner().read_prefix(path, limit)?;
        self.record_read(path, result.0.len());
        Ok(result)
    }
    fn write_atomic(
        &self,
        guard: &ExclusiveGuard,
        path: &ScopedPath,
        bytes: &[u8],
    ) -> std::io::Result<()> {
        Self::count(&self.write_atomic);
        self.inner().write_atomic(guard, path, bytes)
    }
    fn rename(
        &self,
        guard: &ExclusiveGuard,
        from: &ScopedPath,
        to: &ScopedPath,
    ) -> std::io::Result<()> {
        Self::count(&self.rename);
        self.inner().rename(guard, from, to)
    }
    fn remove_file(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> std::io::Result<()> {
        self.inner().remove_file(guard, path)
    }
    fn create_dir_all(&self, guard: &ExclusiveGuard, path: &ScopedPath) -> std::io::Result<()> {
        self.inner().create_dir_all(guard, path)
    }
    fn symlink(
        &self,
        guard: &ExclusiveGuard,
        target: &ScopedPath,
        link: &ScopedPath,
    ) -> std::io::Result<()> {
        self.inner().symlink(guard, target, link)
    }
    fn fsops_device_inode(&self, path: &Path) -> std::io::Result<(u64, u64)> {
        self.inner().fsops_device_inode(path)
    }
    fn fsops_fsync_file(&self, path: &Path) -> std::io::Result<()> {
        self.inner().fsops_fsync_file(path)
    }
    fn fsops_fsync_dir(&self, path: &Path) -> std::io::Result<()> {
        self.inner().fsops_fsync_dir(path)
    }
    fn fsops_create_dir(&self, path: &Path) -> std::io::Result<()> {
        self.inner().fsops_create_dir(path)
    }
    fn fsops_write_new_file(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.inner().fsops_write_new_file(path, bytes)
    }
    fn fsops_write_new_file_with_mode(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: u32,
    ) -> std::io::Result<()> {
        self.inner()
            .fsops_write_new_file_with_mode(path, bytes, mode)
    }
    fn fsops_rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.inner().fsops_rename(from, to)
    }
    fn fsops_symlink(&self, target: &Path, link: &Path) -> std::io::Result<()> {
        self.inner().fsops_symlink(target, link)
    }
    fn fsops_remove_dir(&self, path: &Path) -> std::io::Result<()> {
        self.inner().fsops_remove_dir(path)
    }
    fn fsops_remove_file(&self, path: &Path) -> std::io::Result<()> {
        self.inner().fsops_remove_file(path)
    }
    fn fsops_exchange(&self, a: &Path, b: &Path) -> std::io::Result<()> {
        self.inner().fsops_exchange(a, b)
    }
    fn fsops_bind_root(&self, _root: &Path) -> std::io::Result<Option<Box<dyn ScopeFs + '_>>> {
        Ok(None)
    }
}

/// A fixture-rooted scope tracking `project_dirs` as explicit projects, the
/// same shape `benches/scan.rs`'s `scope_for` uses.
fn scope_for(home: &Path, project_dirs: &[PathBuf]) -> RuntimeScope {
    let mut scope = RuntimeScope::fixture(home);
    scope.projects = ProjectSelection::Explicit {
        paths: project_dirs.iter().map(|d| home.join(d)).collect(),
    };
    scope
}

/// Every directory a correct scan must call `read_dir` on for this estate, by
/// canonical identity, derived from the catalog's own root declarations and
/// a plain (uncounted) walk of the materialized fixture: each harness root,
/// tracked-project root, and parked/move-aside root that actually exists on
/// disk, plus each directory entry those roots hold, resolved to its
/// canonical path so a symlinked skill's one real directory appears once,
/// however many roots link it. A scan's actual `read_dir` calls must be
/// canonicalized the same way before comparing against this set, since a
/// deduplicated symlinked skill is read through whichever root's literal
/// entry path the scan reaches it by first, not through its canonical path.
fn expected_dirs(home: &Path, project_dirs: &[PathBuf]) -> BTreeSet<PathBuf> {
    let catalog = HarnessCatalog::builtin();
    let mut candidate_roots: BTreeSet<PathBuf> = BTreeSet::new();
    candidate_roots.insert(home.join(PARKED_ROOT_RELATIVE));
    for facts in &catalog.facts {
        for root in &facts.roots {
            let tracked = matches!(
                root.role,
                RootRole::Own | RootRole::Universal | RootRole::Legacy | RootRole::PluginCache
            );
            if !tracked {
                continue;
            }
            match root.level {
                ScopeLevel::Global => {
                    candidate_roots.insert(home.join(&root.relative_path));
                }
                ScopeLevel::Project => {
                    for project in project_dirs {
                        candidate_roots.insert(home.join(project).join(&root.relative_path));
                    }
                }
            }
        }
    }

    // A root only gets `read_dir`'d when it (or its move-aside sibling)
    // really exists; `Path::exists` follows a symlinked root the same way
    // `read_dir` would, and reports false for a broken one the way a
    // resolved-not-found root would never be listed either.
    let mut existing_roots: Vec<PathBuf> = Vec::new();
    for root in &candidate_roots {
        if root.exists() {
            existing_roots.push(root.clone());
        }
        let move_aside = root.join(MOVE_ASIDE_DIR_NAME);
        if move_aside.exists() {
            existing_roots.push(move_aside);
        }
    }

    let mut expected = BTreeSet::new();
    for root in &existing_roots {
        expected.insert(root.canonicalize().unwrap_or_else(|_| root.clone()));
        let Ok(entries) = root.read_dir() else {
            continue;
        };
        for entry in entries.flatten() {
            let is_dir = entry
                .file_type()
                .is_ok_and(|t| t.is_dir() || t.is_symlink());
            if !is_dir {
                continue;
            }
            // A broken link resolves to neither a file nor a directory;
            // the scan never lists it, so it is not added here either.
            if let Ok(canonical) = entry.path().canonicalize() {
                if canonical.is_dir() {
                    expected.insert(canonical);
                }
            }
        }
    }
    expected
}

/// The full scan and the inventory behind library and usage reports take
/// different paths through project roots. Both must cover the whole home.
#[test]
#[allow(clippy::print_stderr)]
fn scan_reads_each_skill_md_once_and_lists_each_directory_once() {
    for count in [400, 4_000] {
        let generated = estate(count, 1);
        let dir = tempfile::tempdir().expect("create scan-work-count home");
        let home = dir.path().canonicalize().expect("canonicalize home");
        generated
            .builder
            .materialize(&home)
            .expect("materialize estate");
        let scope = scope_for(&home, &generated.project_dirs);
        let dirs = expected_dirs(&home, &generated.project_dirs);
        // Only real skill folders contribute bytes. A shared skill's links
        // resolve to one directory in this set.
        let mut expected_names = BTreeSet::new();
        let mut expected_bytes = 0;
        for dir in &dirs {
            let file = dir.join("SKILL.md");
            if file.is_file() {
                expected_names.insert(dir.file_name().unwrap().to_str().unwrap());
                expected_bytes += file.metadata().unwrap().len();
            }
        }
        assert_eq!(expected_names.len(), count);

        for query in ["scan", "scan_for_usage", "usage_counts"] {
            let ports = default_ports_for_scope(
                home.join(".leases"),
                Arc::new(HarnessCatalog::builtin()),
                &scope,
            );
            let mut rt = Runtime::new(&scope, ports).expect("runtime");
            let fs = Arc::new(CountingFs::wrap(rt.ports.fs));
            rt.ports.fs = fs.clone();
            let inventory = match query {
                "scan" => scan(&rt, &ctx(), &ScanRequest::default()),
                "usage_counts" => scan_for_usage_counts(&rt, &ctx()),
                _ => scan_for_usage(&rt, &ctx()),
            }
            .expect("scan");
            assert_eq!(
                inventory.completeness,
                Completeness::Complete,
                "{query}: {:?}",
                inventory.observations
            );
            assert!(inventory.unread_roots.is_empty());
            assert_eq!(inventory.skills.len(), count);
            let names: BTreeSet<_> = inventory.skills.iter().map(|s| s.name.0.as_str()).collect();
            assert_eq!(names, expected_names, "{query} missed fixture skills");

            let files = CountingFs::get(&fs.files_read);
            let bytes = CountingFs::get(&fs.bytes_read);
            eprintln!("{query}: {count} skills, {files} file reads, {bytes} bytes");
            assert_eq!((files, bytes), (count as u64, expected_bytes), "{query}");

            let calls = fs.read_dir_calls.lock().expect("read_dir_calls lock");
            // A linked directory may be listed via any of its aliases.
            let listed: BTreeSet<_> = calls.iter().map(|p| p.canonicalize().unwrap()).collect();
            assert_eq!(
                calls.len(),
                listed.len(),
                "{query} listed a directory twice"
            );
            if query == "usage_counts" {
                // The same installed names must be found without walking the
                // contents of each skill, even when several agents link to it.
                assert!(listed.iter().all(|dir| !dir.join("SKILL.md").is_file()));
            } else {
                assert_eq!(
                    listed, dirs,
                    "{query} listed different directories from the fixture"
                );
            }
        }
    }
}

/// Given the same 400-skill estate and a [`ScanMemo`], when the app rescans
/// and nothing changed, the second scan reads no `SKILL.md` and returns the
/// same skills. When one `SKILL.md` gets new bytes with the same size and
/// mtime, the usage read's scan with the same memo reads that one file again
/// (its ctime changed) and shows the new description, and the next rescan
/// reuses what it read. Fails if either scan does not use the memo, or if a
/// write that keeps size and mtime is hidden.
#[test]
fn a_rescan_with_a_scan_memo_reads_only_the_skill_md_that_changed() {
    let generated = estate(400, 1);
    let dir = unique_temp_dir("scan-memo");
    std::fs::create_dir_all(&dir).expect("create scan-memo home");
    let home = dir.canonicalize().expect("canonicalize home");
    generated
        .builder
        .materialize(&home)
        .expect("materialize 400-skill estate");

    let counting_fs = Arc::new(CountingFs::wrap(Arc::new(RealFs::new())));
    let rt = memo_runtime(&home, &generated.project_dirs, counting_fs.clone());

    let first = scan(&rt, &ctx(), &ScanRequest::default()).expect("first scan");
    let after_first = CountingFs::get(&counting_fs.skill_md_reads);
    assert_eq!(after_first, generated.stats.skill_count as u64);

    let second = scan(&rt, &ctx(), &ScanRequest::default()).expect("second scan");
    assert_eq!(
        CountingFs::get(&counting_fs.skill_md_reads),
        after_first,
        "a rescan of an unchanged estate must read no SKILL.md"
    );
    assert_eq!(skills(&second), skills(&first));

    let mut skill_mds: Vec<PathBuf> = std::fs::read_dir(home.join(".claude/skills"))
        .expect("list Claude skills")
        .flatten()
        .map(|entry| entry.path().join("SKILL.md"))
        .filter(|path| path.symlink_metadata().is_ok_and(|m| m.is_file()))
        .collect();
    skill_mds.sort();
    let skill_md = skill_mds
        .first()
        .expect("a Claude skill with its own SKILL.md");
    let before = std::fs::read_to_string(skill_md).expect("read SKILL.md");
    let mtime = filetime::FileTime::from_last_modification_time(
        &skill_md.metadata().expect("SKILL.md metadata"),
    );
    let at = before.find("description: ").expect("a description line") + "description: ".len();
    let (old, new) = if before[at..].starts_with('Z') {
        ("Z", "Y")
    } else {
        (&before[at..=at], "Z")
    };
    let after = format!("{}{new}{}", &before[..at], &before[at + old.len()..]);
    assert_eq!(after.len(), before.len());
    std::fs::write(skill_md, &after).expect("rewrite SKILL.md");
    filetime::set_file_mtime(skill_md, mtime).expect("restore SKILL.md mtime");

    let usage = scan_for_usage(&rt, &ctx()).expect("usage scan");
    let third = scan(&rt, &ctx(), &ScanRequest::default()).expect("third scan");
    assert_eq!(
        CountingFs::get(&counting_fs.skill_md_reads),
        after_first + 1,
        "the usage scan and the rescan must read again only the SKILL.md that changed"
    );
    // The truth for the changed estate: a scan without a memo.
    let fresh_ports = Ports {
        clock: Arc::new(FakeClock::at(
            chrono::Utc::now().timestamp_millis() as u64 + 3_600_000,
        )),
        ..materialized_ports(
            Arc::new(RealFs::new()),
            Arc::new(FileLease::new(home.join(".leases"))),
        )
    };
    let fresh_rt =
        Runtime::new(&scope_for(&home, &generated.project_dirs), fresh_ports).expect("runtime");
    let fresh = scan(&fresh_rt, &ctx(), &ScanRequest::default()).expect("scan without a memo");
    assert_ne!(
        skills(&fresh),
        skills(&first),
        "the rewrite must change the skills"
    );
    assert_eq!(
        skills(&usage),
        skills(&fresh),
        "the usage scan must return what a scan without a memo returns"
    );
    assert_eq!(
        skills(&third),
        skills(&fresh),
        "the rescan must return what a scan without a memo returns"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A runtime over `fs` with a [`ScanMemo`]. The fixture files were written
/// just now; a clock an hour ahead puts them outside the memo's racy window.
fn memo_runtime(home: &Path, project_dirs: &[PathBuf], fs: Arc<CountingFs>) -> Runtime {
    let an_hour_ahead = chrono::Utc::now().timestamp_millis() as u64 + 3_600_000;
    memo_runtime_at(
        home,
        project_dirs,
        fs,
        Arc::new(FakeClock::at(an_hour_ahead)),
        Arc::new(ScanMemo::new()),
    )
}

fn memo_runtime_at(
    home: &Path,
    project_dirs: &[PathBuf],
    fs: Arc<CountingFs>,
    clock: Arc<FakeClock>,
    memo: Arc<ScanMemo>,
) -> Runtime {
    let ports = Ports {
        clock,
        scan_memo: Some(memo),
        codex_reload: None,
        ..materialized_ports(fs, Arc::new(FileLease::new(home.join(".leases"))))
    };
    Runtime::new(&scope_for(home, project_dirs), ports).expect("runtime")
}

fn skills(inventory: &skill_studio_core::dto::Inventory) -> serde_json::Value {
    serde_json::to_value(&inventory.skills).expect("skills to JSON")
}

/// A small home: one Claude skill with a support file, a `spec.md` and a
/// link to the support file, and one whose folder holds a link to a file
/// that does not exist.
fn two_skill_home(name: &str) -> PathBuf {
    let dir = unique_temp_dir(name);
    let skills = dir.join(".claude/skills");
    for skill in ["notes", "linked"] {
        std::fs::create_dir_all(skills.join(skill)).expect("create skill folder");
        std::fs::write(
            skills.join(skill).join("SKILL.md"),
            format!("---\nname: {skill}\ndescription: The {skill} skill.\n---\nBody.\n"),
        )
        .expect("write SKILL.md");
    }
    std::fs::write(skills.join("notes/notes.md"), "Support text.\n").expect("write notes.md");
    std::fs::write(skills.join("notes/spec.md"), "Spec.\n").expect("write spec.md");
    std::os::unix::fs::symlink("notes.md", skills.join("notes/alias.md")).expect("link alias.md");
    std::os::unix::fs::symlink(dir.join("gone.md"), skills.join("linked/gone.md"))
        .expect("link to a missing file");
    dir.canonicalize().expect("canonicalize home")
}

/// Given a global skill that reads another by path, when links are resolved
/// with 1 tracked project and with 6, then resolving them looks up the same
/// number of paths: the copies are the same in every project. Fails if a
/// path is looked up again for each agent in each project.
#[test]
fn link_path_lookups_do_not_grow_with_the_number_of_projects() {
    let home = two_skill_home("skill-links-path-lookups");
    let skills = home.join(".claude/skills");
    std::fs::write(
        skills.join("notes/SKILL.md"),
        "---\nname: notes\ndescription: The notes skill.\n---\nRead `../linked/SKILL.md`.\n",
    )
    .expect("write a path link");
    let projects: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("p{n}"))).collect();
    for project in &projects {
        std::fs::create_dir_all(home.join(project)).expect("create project");
    }
    let lookups = |projects: &[PathBuf]| {
        let scope = scope_for(&home, projects);
        let counted = |links: bool| {
            let fs = Arc::new(CountingFs::wrap(Arc::new(RealFs::new())));
            let lease = Arc::new(FileLease::new(home.join(".leases")));
            let ports = materialized_ports(fs.clone(), lease);
            let rt = Runtime::new(&scope, ports).expect("runtime");
            if links {
                let report = skill_links(&rt, &ctx(), &SkillLinksRequest::default());
                let report = report.expect("skill links");
                assert_eq!(report.links.len(), 1, "{report:?}");
                assert_eq!(report.scopes.len(), projects.len() + 1);
            } else {
                scan(&rt, &ctx(), &ScanRequest::default()).expect("scan");
            }
            CountingFs::get(&fs.canonicalize) + CountingFs::get(&fs.symlink_metadata)
        };
        counted(true) - counted(false)
    };
    assert_eq!(lookups(&projects[..1]), lookups(&projects));
}

/// Given a global skill, when `doctor` estimates what each agent lists with 1
/// tracked project and with 6, then it reads each `SKILL.md` the same number
/// of times. Fails if a global skill is read again for each project.
#[test]
fn doctor_reads_of_a_global_skill_do_not_grow_with_the_number_of_projects() {
    let home = two_skill_home("doctor-global-reads");
    let shared = home.join(".agents/skills");
    std::fs::create_dir_all(&shared).expect("create the shared folder");
    std::fs::rename(home.join(".claude/skills/notes"), shared.join("notes"))
        .expect("share a skill");
    let projects: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("p{n}"))).collect();
    for project in &projects {
        std::fs::create_dir_all(home.join(project)).expect("create project");
    }
    let reads = |projects: &[PathBuf]| {
        let fs = Arc::new(CountingFs::wrap(Arc::new(RealFs::new())));
        let lease = Arc::new(FileLease::new(home.join(".leases")));
        let ports = materialized_ports(fs.clone(), lease);
        let rt = Runtime::new(&scope_for(&home, projects), ports).expect("runtime");
        let request = DoctorRequest {
            skip_requirements: true,
        };
        let report = doctor(&rt, &ctx(), &request).expect("doctor");
        let codex: Vec<_> = report
            .listing_cost
            .iter()
            .filter(|row| row.harness.as_str() == "codex")
            .map(|row| row.listed_skills)
            .collect();
        assert_eq!(codex, vec![1; projects.len() + 1], "{report:?}");
        CountingFs::get(&fs.skill_md_reads)
    };
    assert_eq!(reads(&projects[..1]), reads(&projects));
    std::fs::remove_dir_all(&home).ok();
}

/// Given a skill folder where one filesystem call fails once during a scan
/// with a [`ScanMemo`] (a file read, the `spec.md` check, a link lookup),
/// when the app rescans, the rescan reads that folder again and returns the
/// same skills as a scan in which no call failed. The stamp itself reads
/// each path first, so `skip` lets that call through and fails the facts
/// read. Fails if the memo keeps a result from a failed call.
#[test]
fn a_scan_memo_does_not_keep_facts_from_a_failed_call() {
    let home = two_skill_home("scan-memo-failed-call");
    let notes = home.join(".claude/skills/notes");
    let clean_rt = memo_runtime(
        &home,
        &[],
        Arc::new(CountingFs::wrap(Arc::new(RealFs::new()))),
    );
    let clean = skills(&scan(&clean_rt, &ctx(), &ScanRequest::default()).expect("clean scan"));

    for (method, path, skip) in [
        ("read_capped", notes.join("notes.md"), 0),
        ("symlink_metadata", notes.join("spec.md"), 1),
        ("canonicalize", notes.join("alias.md"), 1),
    ] {
        let counting_fs = Arc::new(CountingFs::wrap(Arc::new(RealFs::new())));
        let rt = memo_runtime(&home, &[], counting_fs.clone());
        *counting_fs.fail.lock().expect("fail lock") = Some(FailCall {
            method,
            path: path.clone(),
            skip,
        });
        let failed = scan(&rt, &ctx(), &ScanRequest::default()).expect("scan with a failed call");
        assert!(
            counting_fs.fail.lock().expect("fail lock").is_none(),
            "{method} on {} was not called {} times",
            path.display(),
            skip + 1
        );
        assert_ne!(
            skills(&failed),
            clean,
            "a failed {method} must change the facts"
        );
        let rescan = scan(&rt, &ctx(), &ScanRequest::default()).expect("rescan");
        assert_eq!(skills(&rescan), clean, "after a failed {method}");
    }

    std::fs::remove_dir_all(&home).ok();
}

/// Given a skill folder that holds a link to a missing file, when the app
/// rescans with a [`ScanMemo`], the rescan reads that `SKILL.md` again (a
/// link target the stamp cannot read is never kept), while the other skill
/// comes from the memo. Fails if such a folder is kept.
#[test]
fn a_scan_memo_does_not_keep_a_folder_with_an_unreadable_link_target() {
    let home = two_skill_home("scan-memo-dangling-link");
    let counting_fs = Arc::new(CountingFs::wrap(Arc::new(RealFs::new())));
    let rt = memo_runtime(&home, &[], counting_fs.clone());

    scan(&rt, &ctx(), &ScanRequest::default()).expect("first scan");
    assert_eq!(CountingFs::get(&counting_fs.skill_md_reads), 2);
    scan(&rt, &ctx(), &ScanRequest::default()).expect("rescan");
    assert_eq!(
        CountingFs::get(&counting_fs.skill_md_reads),
        3,
        "only the folder with the missing link target is read again"
    );

    std::fs::remove_dir_all(&home).ok();
}

/// The newest mtime or ctime of any entry under `dir`, in whole
/// milliseconds rounded up.
fn newest_change_ms(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(dir).expect("metadata");
    let ns = |secs: i64, nsec: i64| secs as u64 * 1_000_000_000 + nsec as u64;
    let mut newest = ns(meta.mtime(), meta.mtime_nsec())
        .max(ns(meta.ctime(), meta.ctime_nsec()))
        .div_ceil(1_000_000);
    if meta.is_dir() {
        for entry in std::fs::read_dir(dir).expect("list").flatten() {
            newest = newest.max(newest_change_ms(&entry.path()));
        }
    }
    newest
}

/// Given a home whose files were written just now, when the app scans with
/// a [`ScanMemo`], it keeps nothing until 2 s after the newest change in a
/// folder, then reuses the kept result for less than 10 minutes, and reads
/// the folder again at 10 minutes or when the clock is set back below a
/// time it saw. (The
/// `linked` skill holds a link to a missing file and is read on every
/// scan.) Fails if either limit moves, or if a kept result outlives them.
#[test]
fn a_scan_memo_waits_two_seconds_before_it_keeps_and_reads_again_after_ten_minutes() {
    let home = two_skill_home("scan-memo-time");
    let counting_fs = Arc::new(CountingFs::wrap(Arc::new(RealFs::new())));
    let changed = newest_change_ms(&home.join(".claude/skills/notes"));
    let clock = Arc::new(FakeClock::at(changed + 1_999));
    let memo = Arc::new(ScanMemo::new());
    let rt = memo_runtime_at(&home, &[], counting_fs.clone(), clock.clone(), memo.clone());
    let reads = |rt: &Runtime| {
        let before = CountingFs::get(&counting_fs.skill_md_reads);
        scan(rt, &ctx(), &ScanRequest::default()).expect("scan");
        CountingFs::get(&counting_fs.skill_md_reads) - before
    };
    let ms = std::time::Duration::from_millis;

    assert_eq!(reads(&rt), 2);
    assert_eq!(
        reads(&rt),
        2,
        "a folder changed 1.999 s ago must not be kept"
    );
    clock.advance(ms(2));
    assert_eq!(
        reads(&rt),
        2,
        "this scan keeps the folder changed 2.001 s ago"
    );
    assert_eq!(reads(&rt), 1, "a kept folder must not be read again");
    clock.advance(ms(10 * 60 * 1_000 - 1));
    assert_eq!(
        reads(&rt),
        1,
        "a result kept 9:59.999 ago must still be used"
    );
    clock.advance(ms(1));
    assert_eq!(
        reads(&rt),
        2,
        "a result kept 10 minutes ago must be read again"
    );
    assert_eq!(reads(&rt), 1);

    // The last store was at `changed + 2_001 + 10 min`. Use the result 9
    // minutes later, then set the clock back 8 minutes: its age reads as 1
    // minute, but the memo saw a later time, so it reads again.
    clock.advance(ms(9 * 60 * 1_000));
    assert_eq!(reads(&rt), 1);
    let behind = Arc::new(FakeClock::at(changed + 2_001 + 19 * 60 * 1_000 - 1_000));
    let rt_behind = memo_runtime_at(&home, &[], counting_fs.clone(), behind, memo.clone());
    assert_eq!(
        reads(&rt_behind),
        1,
        "a scan whose clock reads 1 s behind another's must still use the memo"
    );
    let set_back = Arc::new(FakeClock::at(changed + 2_001 + 11 * 60 * 1_000));
    let rt_set_back = memo_runtime_at(&home, &[], counting_fs.clone(), set_back, memo);
    assert_eq!(
        reads(&rt_set_back),
        2,
        "a clock set back below a time the memo saw must end every kept result"
    );

    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn a_watched_edit_lists_only_its_root_and_a_full_check_recovers_a_missed_change() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let claude = home.join(".claude/skills");
    let codex = home.join(".codex/skills");
    let write = |root: &Path, name: &str, description: &str| {
        let folder = root.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("SKILL.md");
        std::fs::write(
            &file,
            format!("---\nname: {name}\ndescription: {description}\n---\n"),
        )
        .unwrap();
        file
    };
    let parked_projects = home.join(".agents/skills-parked/projects");
    std::fs::create_dir_all(&parked_projects).unwrap();
    write(&claude, "alpha", "first");
    write(&codex, "beta", "second");
    let fs = Arc::new(CountingFs::wrap(Arc::new(RealFs::new())));
    let rt = memo_runtime(&home, &[], fs.clone());
    let mut watched = skill_studio_core::ops::WatchedRoots::default();
    watched.scan(&rt, &ctx(), None).unwrap();
    let change = write(&claude, "alpha", "new description");
    fs.read_dir_calls.lock().unwrap().clear();
    let updated = watched
        .scan(&rt, &ctx(), Some(&BTreeSet::from([change])))
        .unwrap();
    let directories = fs.read_dir_calls.lock().unwrap().clone();
    assert!(directories.contains(&claude));
    assert!(!directories.contains(&parked_projects));
    assert!(
        !directories.iter().any(|p| p.starts_with(&codex)),
        "{directories:?}"
    );
    assert_eq!(
        updated.skills,
        scan(&rt, &ctx(), &ScanRequest::default()).unwrap().skills
    );
    write(&codex, "missed", "added without a watch event");
    let recovered = watched.scan(&rt, &ctx(), None).unwrap();
    assert!(recovered
        .skills
        .iter()
        .any(|skill| skill.name.0 == "missed"));
    assert_eq!(
        recovered.skills,
        scan(&rt, &ctx(), &ScanRequest::default()).unwrap().skills
    );
}

#[test]
fn a_relative_agent_link_follows_its_recreated_shared_skill() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let claude = home.join(".claude/skills");
    let shared = home.join(".agents/skills");
    let folder = shared.join("shared-skill");
    let file = folder.join("SKILL.md");
    let dotfiles_root = home.join("dotfiles/config/claude-skills");
    std::fs::create_dir_all(&dotfiles_root).unwrap();
    std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&dotfiles_root, &claude).unwrap();
    std::fs::create_dir_all(&shared).unwrap();
    std::os::unix::fs::symlink(
        "../../../.agents/skills/shared-skill",
        claude.join("shared-skill"),
    )
    .unwrap();
    let codex = home.join(".codex/skills/shared-skill");
    std::fs::create_dir_all(&codex).unwrap();
    std::os::unix::fs::symlink(
        "../../../.agents/skills/shared-skill/SKILL.md",
        codex.join("SKILL.md"),
    )
    .unwrap();
    let rt = memo_runtime(
        &home,
        &[],
        Arc::new(CountingFs::wrap(Arc::new(RealFs::new()))),
    );
    let mut watched = skill_studio_core::ops::WatchedRoots::default();
    watched.scan(&rt, &ctx(), None).unwrap();
    std::fs::create_dir(&folder).unwrap();
    for add in [true, false, true] {
        if add {
            std::fs::write(
                &file,
                "---\nname: shared-skill\ndescription: Shared skill\n---\n",
            )
            .unwrap();
        } else {
            std::fs::remove_file(&file).unwrap();
        }
        let refreshed = watched
            .scan(&rt, &ctx(), Some(&BTreeSet::from([file.clone()])))
            .unwrap();
        assert_eq!(
            refreshed.skills,
            scan(&rt, &ctx(), &ScanRequest::default()).unwrap().skills
        );
    }
    // An editable source checkout can also be linked into the shared folder.
    std::fs::remove_dir_all(&folder).unwrap();
    let checkout = home.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    std::fs::write(
        checkout.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: Checkout copy\n---\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&checkout, &folder).unwrap();
    watched
        .scan(&rt, &ctx(), Some(&BTreeSet::from([folder.clone()])))
        .unwrap();
    std::fs::remove_file(&folder).unwrap();
    let removed = watched
        .scan(&rt, &ctx(), Some(&BTreeSet::from([folder])))
        .unwrap();
    assert_eq!(
        removed.skills,
        scan(&rt, &ctx(), &ScanRequest::default()).unwrap().skills
    );
}
