//! Dry runs (#952): the real write on dry-run ports.
//!
//! [`DryRun::runtime`] gives a write the same scope on ports that keep
//! every change in memory: the filesystem layer of [`crate::dry_run_fs`],
//! a history that reads the real one and keeps new rows, backups and claims
//! in memory, no notices, no scan cache, no telemetry, and a process runner
//! that starts nothing. The write runs its own code, so its answer is the
//! answer it would give; [`DryRun::answer`] then drops `undo` and
//! `open_sessions`, and adds the paths it would change.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::agent::agent_answer::AnswerDetail;
use crate::agent::writes::{FileChange, WriteAnswer, WriteOptions};
use crate::dry_run_fs::{DryRunFs, PathChange};
use crate::error::{CoreError, ErrorCode};
use crate::events::{
    fingerprint_path, BackupEntry, BackupManifest, EventDraft, EventFilter, EventKind, EventRecord,
    EventStatus,
};
use crate::fsops::StageFile;
use crate::identity::{EventId, Fingerprint};
use crate::ports::{
    CancelToken, ConvertedRoot, CoreNotice, EventSink, ExclusiveGuard, FileKind, HeldRestoreClaim,
    HistoryAccess, HistoryOpener, HistoryStore, IdSource, LeaseProvider, NoopTelemetry, OpContext,
    ProcessOutput, ProcessSpawner, ProcessSpec, Runtime, ScopeFs,
};
use crate::scope::NormalizedScope;

/// A dry run's ports, kept to build its answer.
pub struct DryRun {
    fs: Arc<DryRunFs>,
    ids: Arc<NewIds>,
    hidden: Vec<PathBuf>,
    home: PathBuf,
}

/// The real id source, keeping each id it gives the dry run: the real call
/// gets other ids, so a path named after one is shown as `<new id>`.
struct NewIds {
    real: Arc<dyn IdSource>,
    given: Mutex<Vec<String>>,
}

impl IdSource for NewIds {
    fn next_event_id(&self) -> EventId {
        let id = self.real.next_event_id();
        lock(&self.given).push(id.0.clone());
        id
    }
}

impl DryRun {
    /// `rt` on dry-run ports. `leases` must take no exclusive lock and
    /// create no lock file: a dry run waits for a running write and blocks
    /// none. `umask` is the process file-creation mask, read once by the
    /// host; new files and folders in the preview take the mode the real
    /// write would leave under it.
    pub fn runtime(rt: &Runtime, leases: Arc<dyn LeaseProvider>, umask: u32) -> (Runtime, DryRun) {
        let fs = Arc::new(DryRunFs::new(rt.ports.fs.clone(), umask));
        let mut ports = rt.ports.clone();
        ports.fs = fs.clone();
        ports.history = Arc::new(DryRunHistory {
            real: rt.ports.history.clone(),
            fs: fs.clone(),
            memory: Arc::default(),
            clock: rt.ports.clock.clone(),
        });
        ports.leases = leases;
        ports.sink = Arc::new(NoNotices);
        ports.spawner = rt
            .ports
            .spawner
            .clone()
            .map(|real| Arc::new(ReadOnlyProcesses { real }) as Arc<dyn ProcessSpawner>);
        let ids = Arc::new(NewIds {
            real: rt.ports.ids.clone(),
            given: Mutex::default(),
        });
        ports.ids = ids.clone();
        ports.telemetry = Arc::new(NoopTelemetry);
        ports.scan_memo = None;
        ports.codex_reload = None;
        let scope = &rt.scope;
        let hidden = [
            Some(scope.history_root.clone()),
            scope.data_root.clone(),
            scope.cache_root.clone(),
            Some(crate::ops_install::journal_root(&scope.home.lexical)),
            Some(crate::ops_install::journal_root(&scope.home.canonical)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let dry = Runtime {
            scope: rt.scope.clone(),
            ports,
            fork_remote: None,
            pack_remote: None,
            too_old_node_in: rt.too_old_node_in.clone(),
        };
        let home = scope.home.canonical.clone();
        (
            dry,
            DryRun {
                fs,
                ids,
                hidden,
                home,
            },
        )
    }

    /// The write's answer as a dry run: `dry_run`, no `undo`, and the paths
    /// it would change outside Skill Studio's own folders.
    pub fn answer(&self, mut answer: WriteAnswer, detail: AnswerDetail) -> WriteAnswer {
        answer.undo = None;
        // Codex says whether its open sessions took a change only after it.
        answer.open_sessions = None;
        answer.dry_run = true;
        match self.fs.changes() {
            Ok(changes) => {
                answer.files = changes
                    .into_iter()
                    .filter_map(|change| self.file_change(change))
                    .collect();
            }
            Err(error) => answer
                .notes
                .push(format!("Could not list the paths it would change: {error}")),
        }
        answer.fit(detail)
    }

    fn file_change(&self, change: PathChange) -> Option<FileChange> {
        let (kind, path, to) = match change {
            PathChange::Added(path) => ("added", path, None),
            PathChange::Removed(path) => ("removed", path, None),
            PathChange::Changed(path) => ("changed", path, None),
            PathChange::Moved(from, to) => ("moved", from, Some(to)),
        };
        let hidden = |path: &Path| self.hidden.iter().any(|root| path.starts_with(root));
        if hidden(&path) && to.as_deref().is_none_or(hidden) {
            return None;
        }
        Some(FileChange {
            change: kind.to_owned(),
            path: self.show(&path),
            to: to.map(|to| self.show(&to)),
        })
    }

    fn show(&self, path: &Path) -> String {
        let mut shown = match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        };
        for id in lock(&self.ids.given).iter() {
            shown = shown.replace(id.as_str(), "<new id>");
        }
        shown
    }
}

struct NoNotices;

impl EventSink for NoNotices {
    fn notify(&self, _notice: CoreNotice) {}
}

/// Runs only processes that read: a dry run must not let `npx`, dotagents
/// or git write. A check such as `git ls-files` still runs, so the dry run
/// answers what the write would.
struct ReadOnlyProcesses {
    real: Arc<dyn ProcessSpawner>,
}

/// The `git` subcommands a write runs that only read. Not `status`: it
/// may rewrite the index.
const GIT_READS: &[&str] = &["ls-files", "ls-remote"];

fn reads_only(spec: &ProcessSpec) -> bool {
    let program = Path::new(&spec.program)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if spec.args == ["--version"] || program == "xcode-select" {
        return true;
    }
    if program != "git" {
        return false;
    }
    let mut args = spec.args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-C" | "-c" => {
                args.next();
            }
            option if option.starts_with('-') => {}
            command => return GIT_READS.contains(&command),
        }
    }
    false
}

impl ProcessSpawner for ReadOnlyProcesses {
    fn run(
        &self,
        spec: &ProcessSpec,
        cancel: &dyn CancelToken,
    ) -> Result<ProcessOutput, CoreError> {
        if reads_only(spec) {
            self.real.run(spec, cancel)
        } else {
            Err(CoreError::new(
                ErrorCode::Unsupported,
                format!(
                    "A dry run cannot show what `{} {}` would change. Run it without dry_run, then undo it if needed.",
                    spec.program,
                    spec.args.join(" ")
                ),
            ))
        }
    }
}

/// What a dry run wrote to the history, kept in memory.
#[derive(Default)]
struct Memory {
    /// New rows, and copies of real rows the run changed.
    rows: BTreeMap<EventId, EventRecord>,
    backups: HashMap<String, (BackupManifest, HashMap<String, Saved>)>,
    converted: HashMap<PathBuf, Option<ConvertedRoot>>,
    converted_off: HashMap<PathBuf, BTreeSet<String>>,
}

enum Saved {
    File(Vec<u8>),
    Dir(Vec<StageFile>),
}

impl Saved {
    /// The bytes it holds, as the real store counts them for its limit.
    fn len(&self) -> u64 {
        let bytes = match self {
            Saved::File(bytes) => bytes.len(),
            Saved::Dir(files) => files.iter().map(|file| file.bytes.len()).sum(),
        };
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }
}

struct DryRunHistory {
    real: Arc<dyn HistoryOpener>,
    fs: Arc<DryRunFs>,
    memory: Arc<Mutex<Memory>>,
    clock: Arc<dyn crate::ports::Clock>,
}

impl HistoryOpener for DryRunHistory {
    fn guard_data_folder(&self) -> Result<Box<dyn Send>, CoreError> {
        self.real.guard_read_data_folder()
    }

    fn guard_read_data_folder(&self) -> Result<Box<dyn Send>, CoreError> {
        self.real.guard_read_data_folder()
    }

    fn open(
        &self,
        scope: &NormalizedScope,
        access: HistoryAccess,
    ) -> Result<Option<Box<dyn HistoryStore>>, CoreError> {
        let real_access = if access == HistoryAccess::Inspect {
            HistoryAccess::Inspect
        } else {
            HistoryAccess::ReadIfExists
        };
        let real = self.real.open(scope, real_access)?;
        let empty = lock(&self.memory).rows.is_empty();
        if real.is_none() && empty && access != HistoryAccess::ReadWrite {
            return Ok(None);
        }
        Ok(Some(Box::new(DryRunStore {
            real,
            fs: self.fs.clone(),
            memory: self.memory.clone(),
            clock: self.clock.clone(),
        })))
    }
}

fn lock<T>(memory: &Mutex<T>) -> MutexGuard<'_, T> {
    memory.lock().unwrap_or_else(PoisonError::into_inner)
}

struct DryRunStore {
    real: Option<Box<dyn HistoryStore>>,
    fs: Arc<DryRunFs>,
    memory: Arc<Mutex<Memory>>,
    clock: Arc<dyn crate::ports::Clock>,
}

impl DryRunStore {
    fn memory(&self) -> MutexGuard<'_, Memory> {
        lock(&self.memory)
    }

    /// Changes `id`'s row in memory, copying the real row first.
    fn change_row(
        &mut self,
        id: &EventId,
        change: impl FnOnce(&mut EventRecord) -> Result<bool, CoreError>,
    ) -> Result<bool, CoreError> {
        if !self.memory().rows.contains_key(id) {
            let real = match &self.real {
                Some(real) => real.get(id)?,
                None => None,
            };
            let row = real.ok_or_else(|| {
                CoreError::new(
                    ErrorCode::Internal,
                    format!("Activity event {} is not in the history", id.0),
                )
            })?;
            self.memory().rows.insert(id.clone(), row);
        }
        let mut memory = self.memory();
        let row = memory
            .rows
            .get_mut(id)
            .ok_or_else(|| CoreError::new(ErrorCode::Internal, "a dry run lost a history row"))?;
        change(row)
    }

    /// Real rows with the run's changes over them, plus the run's new rows
    /// that `keep` accepts.
    fn merged(
        &self,
        real: Vec<EventRecord>,
        keep: impl Fn(&EventRecord) -> bool,
    ) -> Vec<EventRecord> {
        let memory = self.memory();
        let mut rows: BTreeMap<EventId, EventRecord> =
            real.into_iter().map(|row| (row.id.clone(), row)).collect();
        for (id, row) in &memory.rows {
            if rows.contains_key(id) || keep(row) {
                rows.insert(id.clone(), row.clone());
            }
        }
        rows.into_values().filter(|row| keep(row)).collect()
    }

    fn save(&self, path: &Path) -> Result<Saved, CoreError> {
        let fs: &dyn ScopeFs = self.fs.as_ref();
        let facts = fs
            .symlink_metadata(path)
            .map_err(|e| CoreError::io(path, e))?;
        if facts.kind != FileKind::Dir {
            let bytes = fs
                .read_capped(path, crate::journal::MAX_BACKUP_BYTES)
                .map_err(|e| CoreError::io(path, e))?;
            return Ok(Saved::File(bytes));
        }
        let mut files = Vec::new();
        let mut stack = vec![PathBuf::new()];
        while let Some(relative) = stack.pop() {
            let dir = path.join(&relative);
            for entry in fs.read_dir(&dir).map_err(|e| CoreError::io(&dir, e))? {
                let child = relative.join(&entry.name);
                let at = path.join(&child);
                match entry.kind {
                    FileKind::Dir => stack.push(child),
                    FileKind::File => files.push(StageFile {
                        bytes: fs
                            .read_capped(&at, crate::journal::MAX_BACKUP_BYTES)
                            .map_err(|e| CoreError::io(&at, e))?,
                        mode: fs.symlink_metadata(&at).ok().and_then(|facts| facts.mode),
                        relative: child,
                    }),
                    FileKind::Symlink => files.push(StageFile {
                        bytes: fs
                            .read_link(&at)
                            .map_err(|e| CoreError::io(&at, e))?
                            .into_os_string()
                            .into_vec(),
                        mode: Some(crate::fsops::LINK_MODE),
                        relative: child,
                    }),
                    FileKind::Other => {}
                }
            }
        }
        Ok(Saved::Dir(files))
    }
}

fn not_saved(backup_dir: &str) -> CoreError {
    CoreError::new(
        ErrorCode::NotFound,
        format!("No backup is saved at {backup_dir}"),
    )
}

impl HistoryStore for DryRunStore {
    fn list(&self, filter: &EventFilter) -> Result<Vec<EventRecord>, CoreError> {
        let real = match &self.real {
            Some(real) => real.list(filter)?,
            None => Vec::new(),
        };
        let mut rows = self.merged(real, |row| {
            filter
                .skill
                .as_ref()
                .is_none_or(|skill| row.skill == *skill)
                && filter.after.as_ref().is_none_or(|after| row.id.0 < after.0)
                && !(filter.changes_only
                    && row.status == EventStatus::Done
                    && row.changed_nothing())
        });
        rows.reverse();
        rows.truncate(filter.limit as usize);
        Ok(rows)
    }

    fn get(&self, id: &EventId) -> Result<Option<EventRecord>, CoreError> {
        if let Some(row) = self.memory().rows.get(id) {
            return Ok(Some(row.clone()));
        }
        match &self.real {
            Some(real) => real.get(id),
            None => Ok(None),
        }
    }

    fn backup_paths(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        paths: &[PathBuf],
    ) -> Result<BackupManifest, CoreError> {
        let backup_dir = format!("backups/{}", id.0);
        let mut entries = Vec::new();
        let mut saved = HashMap::new();
        let mut total: u64 = 0;
        for (index, path) in paths.iter().enumerate() {
            let Some(fingerprint) = fingerprint_path(self.fs.as_ref(), path)? else {
                entries.push(BackupEntry {
                    original: path.clone(),
                    relative: String::new(),
                    fingerprint: None,
                    is_dir: false,
                });
                continue;
            };
            let name = path.file_name().map_or_else(
                || format!("path-{index}"),
                |name| name.to_string_lossy().into_owned(),
            );
            let relative = format!("{index}-{name}");
            let copy = self.save(path)?;
            total = total.saturating_add(copy.len());
            if total > crate::journal::MAX_BACKUP_BYTES {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "Backup exceeds the 64 MiB limit; write refused before changing the target.",
                ));
            }
            entries.push(BackupEntry {
                original: path.clone(),
                relative: relative.clone(),
                fingerprint: Some(fingerprint),
                is_dir: matches!(copy, Saved::Dir(_)),
            });
            saved.insert(relative, copy);
        }
        let manifest = BackupManifest {
            event_id: id.clone(),
            backup_dir: backup_dir.clone(),
            entries,
        };
        self.memory()
            .backups
            .insert(backup_dir, (manifest.clone(), saved));
        Ok(manifest)
    }

    fn record(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        draft: &EventDraft,
    ) -> Result<(), CoreError> {
        let row = EventRecord {
            id: id.clone(),
            ts: self.clock.now(),
            kind: draft.kind.as_str().to_owned(),
            skill: draft.skill.clone(),
            harness: draft.harness.clone(),
            scope: draft.scope.clone(),
            project_path: draft.project_path.clone(),
            payload: draft.payload.clone(),
            inverse: draft.inverse.clone(),
            backup_dir: draft.backup_dir.clone(),
            status: EventStatus::Pending,
            reverted_by: None,
            restorable: true,
        };
        self.memory().rows.insert(id.clone(), row);
        Ok(())
    }

    fn forget_pending(&mut self, _guard: &ExclusiveGuard, id: &EventId) -> Result<(), CoreError> {
        let mut memory = self.memory();
        if memory.rows.get(id).map(|row| row.status) != Some(EventStatus::Pending) {
            return Err(CoreError::new(
                ErrorCode::Internal,
                "Activity could not drop a row that is not still pending",
            ));
        }
        memory.rows.remove(id);
        Ok(())
    }

    fn finish(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        status: EventStatus,
        post_fingerprint: Option<Fingerprint>,
    ) -> Result<(), CoreError> {
        self.change_row(id, |row| {
            row.status = row.status.settle(status)?;
            if let (Some(fingerprint), Some(inverse)) = (
                post_fingerprint,
                row.inverse
                    .as_mut()
                    .and_then(serde_json::Value::as_object_mut),
            ) {
                inverse.insert(
                    "post_fingerprint".to_owned(),
                    fingerprint.bare_hex().to_owned().into(),
                );
            }
            Ok(true)
        })
        .map(|_| ())
    }

    fn claim_revert(
        &mut self,
        _guard: &ExclusiveGuard,
        target: &EventId,
        by: &EventId,
    ) -> Result<bool, CoreError> {
        self.change_row(target, |row| {
            if row.reverted_by.is_some() {
                return Ok(false);
            }
            row.reverted_by = Some(by.clone());
            Ok(true)
        })
    }

    fn release_revert(
        &mut self,
        _guard: &ExclusiveGuard,
        target: &EventId,
        restore: &EventId,
    ) -> Result<bool, CoreError> {
        self.change_row(target, |row| {
            if row.reverted_by.as_ref() != Some(restore) {
                return Ok(false);
            }
            row.reverted_by = None;
            Ok(true)
        })
    }

    fn pending(&self) -> Result<Vec<EventRecord>, CoreError> {
        let real = match &self.real {
            Some(real) => real.pending()?,
            None => Vec::new(),
        };
        Ok(self.merged(real, |row| row.status == EventStatus::Pending))
    }

    fn held_restore_claims(&self) -> Result<Vec<HeldRestoreClaim>, CoreError> {
        match &self.real {
            Some(real) => real.held_restore_claims(),
            None => Ok(Vec::new()),
        }
    }

    fn bind_original_backup(&mut self, event: &EventRecord) -> Result<bool, CoreError> {
        match &mut self.real {
            Some(real) => real.bind_original_backup(event),
            None => Ok(false),
        }
    }

    fn read_manifest(&self, backup_dir: &str) -> Result<BackupManifest, CoreError> {
        if let Some((manifest, _)) = self.memory().backups.get(backup_dir) {
            return Ok(manifest.clone());
        }
        match &self.real {
            Some(real) => real.read_manifest(backup_dir),
            None => Err(not_saved(backup_dir)),
        }
    }

    fn read_backup_bytes(&self, backup_dir: &str, relative: &str) -> Result<Vec<u8>, CoreError> {
        if let Some((_, saved)) = self.memory().backups.get(backup_dir) {
            return match saved.get(relative) {
                Some(Saved::File(bytes)) => Ok(bytes.clone()),
                _ => Err(not_saved(backup_dir)),
            };
        }
        match &self.real {
            Some(real) => real.read_backup_bytes(backup_dir, relative),
            None => Err(not_saved(backup_dir)),
        }
    }

    fn read_backup_files(
        &self,
        backup_dir: &str,
        relative: &str,
    ) -> Result<Vec<StageFile>, CoreError> {
        if let Some((_, saved)) = self.memory().backups.get(backup_dir) {
            return match saved.get(relative) {
                Some(Saved::Dir(files)) => Ok(files
                    .iter()
                    .map(|file| StageFile {
                        relative: file.relative.clone(),
                        bytes: file.bytes.clone(),
                        mode: file.mode,
                    })
                    .collect()),
                _ => Err(not_saved(backup_dir)),
            };
        }
        match &self.real {
            Some(real) => real.read_backup_files(backup_dir, relative),
            None => Err(not_saved(backup_dir)),
        }
    }

    fn patch_payload(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        patch: serde_json::Value,
    ) -> Result<(), CoreError> {
        self.change_row(id, |row| {
            merge_keys(&mut row.payload, patch);
            Ok(true)
        })
        .map(|_| ())
    }

    fn patch_inverse(
        &mut self,
        _guard: &ExclusiveGuard,
        id: &EventId,
        patch: serde_json::Value,
    ) -> Result<(), CoreError> {
        self.change_row(id, |row| {
            merge_keys(
                row.inverse.get_or_insert_with(|| serde_json::json!({})),
                patch,
            );
            Ok(true)
        })
        .map(|_| ())
    }

    fn interrupted_of_kinds(&self, kinds: &[EventKind]) -> Result<Vec<EventRecord>, CoreError> {
        let real = match &self.real {
            Some(real) => real.interrupted_of_kinds(kinds)?,
            None => Vec::new(),
        };
        Ok(self.merged(real, |row| {
            row.status == EventStatus::Interrupted
                && row.kind().is_some_and(|kind| kinds.contains(&kind))
        }))
    }

    fn active_of_kind(&self, kind: EventKind) -> Result<Vec<EventRecord>, CoreError> {
        let real = match &self.real {
            Some(real) => real.active_of_kind(kind)?,
            None => Vec::new(),
        };
        let mut rows = self.merged(real, |row| {
            row.kind() == Some(kind)
                && row.reverted_by.is_none()
                && row.status != EventStatus::Failed
        });
        rows.reverse();
        Ok(rows)
    }

    fn converted_root(&self, root: &Path) -> Result<Option<ConvertedRoot>, CoreError> {
        if let Some(record) = self.memory().converted.get(root) {
            return Ok(record.clone());
        }
        match &self.real {
            Some(real) => real.converted_root(root),
            None => Ok(None),
        }
    }

    fn converted_roots(&self) -> Result<Vec<ConvertedRoot>, CoreError> {
        let mut by_root = BTreeMap::new();
        if let Some(real) = &self.real {
            for record in real.converted_roots()? {
                by_root.insert(record.root.clone(), record);
            }
        }
        for (root, record) in &self.memory().converted {
            match record {
                Some(record) => {
                    by_root.insert(root.clone(), record.clone());
                }
                None => {
                    by_root.remove(root);
                }
            }
        }
        Ok(by_root.into_values().collect())
    }

    fn register_converted_root(
        &mut self,
        _guard: &ExclusiveGuard,
        record: &ConvertedRoot,
    ) -> Result<(), CoreError> {
        self.memory()
            .converted
            .insert(record.root.clone(), Some(record.clone()));
        Ok(())
    }

    fn unregister_converted_root(
        &mut self,
        _guard: &ExclusiveGuard,
        root: &Path,
    ) -> Result<(), CoreError> {
        let mut memory = self.memory();
        memory.converted.insert(root.to_path_buf(), None);
        memory
            .converted_off
            .insert(root.to_path_buf(), BTreeSet::new());
        Ok(())
    }

    fn set_converted_skill_off(
        &mut self,
        _guard: &ExclusiveGuard,
        root: &Path,
        skill: &str,
        off: bool,
    ) -> Result<(), CoreError> {
        let current = self.converted_skills_off(root)?;
        let mut memory = self.memory();
        let set = memory
            .converted_off
            .entry(root.to_path_buf())
            .or_insert_with(|| current.into_iter().collect());
        if off {
            set.insert(skill.to_owned());
        } else {
            set.remove(skill);
        }
        Ok(())
    }

    fn converted_skills_off(&self, root: &Path) -> Result<Vec<String>, CoreError> {
        if let Some(set) = self.memory().converted_off.get(root) {
            return Ok(set.iter().cloned().collect());
        }
        match &self.real {
            Some(real) => real.converted_skills_off(root),
            None => Ok(Vec::new()),
        }
    }

    fn finish_setting_converted_skill_off(
        &mut self,
        guard: &ExclusiveGuard,
        id: &EventId,
        root: &Path,
        skill: &str,
        off: bool,
        before_commit: &dyn Fn() -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        // Stage both changes, run the hook, then publish. A hook or settle
        // error leaves the prior mark and status.
        let was_off = self
            .converted_skills_off(root)?
            .iter()
            .any(|name| name == skill);
        let settled = {
            let prior = self.get(id)?.ok_or_else(|| {
                CoreError::new(
                    ErrorCode::Internal,
                    format!(
                        "Activity event {} disappeared before it could be finished",
                        id.0
                    ),
                )
            })?;
            prior.status.settle(EventStatus::Done)?
        };
        before_commit()?;
        self.set_converted_skill_off(guard, root, skill, off)?;
        if let Err(error) = self.change_row(id, |row| {
            row.status = settled;
            Ok(true)
        }) {
            self.set_converted_skill_off(guard, root, skill, was_off)?;
            return Err(error);
        }
        Ok(())
    }
}

fn merge_keys(target: &mut serde_json::Value, patch: serde_json::Value) {
    let (Some(target), serde_json::Value::Object(patch)) = (target.as_object_mut(), patch) else {
        return;
    };
    target.extend(patch);
}

/// Runs a schema 2 write, or its dry run when the request asks for one.
/// `leases` builds the dry run's leases (see [`DryRun::runtime`]).
/// `umask` is the process file-creation mask, read once by the host.
pub fn run_write<R: WriteOptions>(
    rt: &Runtime,
    ctx: &OpContext,
    request: &R,
    umask: u32,
    leases: impl FnOnce() -> Arc<dyn LeaseProvider>,
    write: impl FnOnce(&Runtime, &OpContext, &R) -> Result<WriteAnswer, CoreError>,
) -> Result<WriteAnswer, CoreError> {
    if !request.dry_run() {
        return write(rt, ctx, request);
    }
    let (dry_rt, dry) = DryRun::runtime(rt, leases(), umask);
    write(&dry_rt, ctx, request).map(|answer| dry.answer(answer, request.detail()))
}
