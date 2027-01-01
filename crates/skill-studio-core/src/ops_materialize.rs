//! Agent skills folders that link the whole shared skills folder.
//!
//! An agent such as Claude Code can read `~/.claude/skills`, a link to
//! `~/.agents/skills`. One skill cannot be turned off for that agent alone
//! until the link becomes a real folder of one link per skill: a
//! conversion (`explode_shared_dir`). After it, removing one skill's link
//! (`unlink_harness`) turns that skill off for that agent only. Repairing a
//! broken skill link removes it or points it at a healthy copy.
//!
//! Each change records its Activity row before its first write. The links
//! inside a converted folder are written relative to the folder, the way
//! `npx skills` writes them, and the folder is built under a temporary name
//! beside the link it replaces, so the link targets are right before the
//! folder is published. Undo of a link change and recovery of an
//! interrupted conversion also live here, so the desktop, CLI and MCP undo
//! these rows the same way.

use std::cell::Cell;
use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

use crate::dto::RestoreOutcome;
use crate::events::{EventDraft, EventKind, EventRecord, EventStatus};
use crate::fsops::Root;
use crate::identity::{AgentId, EventId, SkillName};
use crate::ops::Operation;
use crate::ports::{
    ConvertedRoot, ExclusiveGuard, FileKind, HistoryStore, MutationSession, OpContext, Runtime,
    ScopeFs,
};
use crate::scope::NormalizedScope;
use crate::{CoreError, ErrorCode};

const STAGING_PREFIX: &str = ".skill-studio-materialize-";
const ABSENT: &str = "absent";
/// A crash test's hook error with this prefix stops the op where it is,
/// with no cleanup, the way a killed process would.
pub const INJECTED_CRASH: &str = "injected crash";

thread_local! {
    static LINK_UNDO_CRASH: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Stops the next link Undo at `phase`, the way a killed process would, and
/// restores the previous setting when dropped. For crash tests. Undo itself
/// is [`crate::ops::restore_event`].
#[doc(hidden)]
pub struct LinkUndoCrash {
    previous: Option<&'static str>,
}

impl Drop for LinkUndoCrash {
    fn drop(&mut self) {
        LINK_UNDO_CRASH.with(|slot| slot.set(self.previous));
    }
}

#[doc(hidden)]
pub fn crash_link_undo_at(phase: &'static str) -> LinkUndoCrash {
    LinkUndoCrash {
        previous: LINK_UNDO_CRASH.with(|slot| slot.replace(Some(phase))),
    }
}

fn link_undo_crash(phase: &str) -> Result<(), CoreError> {
    if LINK_UNDO_CRASH.with(|slot| slot.get() == Some(phase)) {
        Err(CoreError::new(ErrorCode::Internal, INJECTED_CRASH))
    } else {
        Ok(())
    }
}

pub(crate) type Phase<'a> = &'a dyn Fn(&str) -> Result<(), CoreError>;

/// Convert one agent folder that links the whole shared skills folder.
#[derive(Debug, Clone)]
pub struct ConvertRootRequest {
    /// The agent skills folder, currently a link.
    pub root: PathBuf,
    /// The agent that reads it.
    pub harness: AgentId,
}

/// Convert an agent folder, then turn off one skill in it.
#[derive(Debug, Clone)]
pub struct ConvertThenTurnOffRequest {
    /// The agent skills folder, currently a link.
    pub root: PathBuf,
    /// The shared skills folder the link points at.
    pub shared_root: PathBuf,
    /// The skill to turn off.
    pub skill: SkillName,
    /// The agent that reads the folder.
    pub harness: AgentId,
    /// The selected copy's id.
    pub deployment_id: String,
    /// The selected copy's path: `root/skill`.
    pub deployment_path: PathBuf,
    /// `global` or `project`.
    pub scope: String,
    /// The project, for a project copy.
    pub project_path: Option<PathBuf>,
}

/// What to do with a broken skill link.
#[derive(Debug, Clone)]
pub enum RepairLinkAction {
    /// Remove the link.
    Remove,
    /// Point the link at this healthy copy.
    Relink {
        /// The copy's folder.
        target: PathBuf,
    },
}

/// Repair one broken skill link.
#[derive(Debug, Clone)]
pub struct RepairLinkRequest {
    /// The link.
    pub link: PathBuf,
    /// The skill it belongs to.
    pub skill: SkillName,
    /// The agent that reads it.
    pub harness: AgentId,
    /// Remove or point elsewhere.
    pub action: RepairLinkAction,
}

/// Converts `req.root` into a folder of one link per skill.
pub fn convert_root(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ConvertRootRequest,
) -> Result<EventId, CoreError> {
    let mut session = MutationSession::begin_without_scan(rt, ctx)?;
    let id = rt.ports.ids.next_event_id();
    convert(
        rt,
        &session.guard,
        session.store.as_mut(),
        &req.root,
        &req.harness,
        &id,
        &|_| Ok(()),
    )?;
    session.finish(rt, ctx);
    Ok(id)
}

/// Records the combined intent, converts the root, then removes only the
/// selected skill's link. A failed turn-off rolls the conversion back.
pub fn convert_root_then_turn_off(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ConvertThenTurnOffRequest,
) -> Result<EventId, CoreError> {
    rt.run(Operation::TurnOffForAgent, ctx, || {
        convert_root_then_turn_off_with_phases(rt, ctx, req, &|_| Ok(()))
    })
}

/// [`convert_root_then_turn_off`] that calls `phase` between its steps, for
/// crash tests. A hook error starting with [`INJECTED_CRASH`] stops there.
#[doc(hidden)]
pub fn convert_root_then_turn_off_with_phases(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ConvertThenTurnOffRequest,
    phase: Phase<'_>,
) -> Result<EventId, CoreError> {
    if req.deployment_path != req.root.join(&req.skill.0) {
        return Err(
            invalid("The selected copy is not in this agent folder").at(&req.deployment_path)
        );
    }
    let mut session = MutationSession::begin_without_scan(rt, ctx)?;
    let fs = rt.ports.fs.as_ref();
    let resolved = fs
        .canonicalize(&req.root)
        .map_err(|e| CoreError::io(&req.root, e))?;
    let shared = fs
        .canonicalize(&req.shared_root)
        .map_err(|e| CoreError::io(&req.shared_root, e))?;
    if resolved != shared {
        return Err(CoreError::new(
            ErrorCode::StaleProposal,
            format!(
                "{} no longer points at {}",
                req.root.display(),
                req.shared_root.display()
            ),
        )
        .at(&req.root));
    }
    let intent = rt.ports.ids.next_event_id();
    let conversion = rt.ports.ids.next_event_id();
    let store = session.store.as_mut();
    let guard = &session.guard;
    store.record(
        guard,
        &intent,
        &EventDraft {
            kind: EventKind::MaterializeThenDisable,
            skill: req.skill.clone(),
            harness: Some(req.harness.clone()),
            scope: Some(req.scope.clone()),
            project_path: req.project_path.clone(),
            payload: json!({
                "root": req.root,
                "shared_root": req.shared_root,
                "skill": req.skill.0,
                "harness": req.harness.as_str(),
                "deployment_id": req.deployment_id,
                "deployment_path": req.deployment_path,
                "materialize_event_id": conversion.0,
            }),
            inverse: None,
            backup_dir: None,
        },
    )?;
    phase("intent_recorded")?;
    if let Err(error) = convert(
        rt,
        guard,
        store,
        &req.root,
        &req.harness,
        &conversion,
        phase,
    ) {
        if !is_crash(&error) {
            store.finish(guard, &intent, EventStatus::Failed, None)?;
        }
        return Err(error);
    }
    phase("conversion_completed")?;
    phase("before_disable")?;
    match turn_off_link(rt, guard, store, &req.root, &req.skill, &req.harness, phase) {
        Ok(_) => {
            phase("disable_completed")?;
            store.finish(guard, &intent, EventStatus::Done, None)?;
        }
        Err(error) if is_crash(&error) => return Err(error),
        Err(error) => {
            return match undo_unchanged_conversion(rt, guard, store, &req.root, &conversion) {
                Ok(true) => {
                    store.finish(guard, &intent, EventStatus::Failed, None)?;
                    Err(CoreError::new(
                        error.code,
                        format!(
                            "Could not turn off {} after the conversion, so the conversion was undone: {}",
                            req.skill, error.message
                        ),
                    ))
                }
                Ok(false) | Err(_) => Err(CoreError::new(
                    error.code,
                    format!(
                        "The folder was converted, but turning off {} did not finish. The next change finishes it: {}",
                        req.skill, error.message
                    ),
                )),
            };
        }
    }
    session.finish(rt, ctx);
    Ok(intent)
}

/// Removes or repoints one broken skill link.
pub fn repair_link(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RepairLinkRequest,
) -> Result<EventId, CoreError> {
    rt.run(Operation::FixSkill, ctx, || repair_link_body(rt, ctx, req))
}

fn repair_link_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RepairLinkRequest,
) -> Result<EventId, CoreError> {
    let mut session = MutationSession::begin_without_scan(rt, ctx)?;
    let fs = rt.ports.fs.as_ref();
    let link = &req.link;
    let literal = read_link_entry(fs, link)?;
    let pre = fingerprint(fs, link)?;
    let (kind, payload) = match &req.action {
        RepairLinkAction::Remove => (EventKind::RepairRemoveLink, json!({ "link": link })),
        RepairLinkAction::Relink { target } => {
            // The new link may only point at a copy inside the scope.
            crate::ports::confine(&rt.scope, fs, target)?;
            (
                EventKind::RepairRelinkLink,
                json!({ "link": link, "target": target }),
            )
        }
    };
    let id = rt.ports.ids.next_event_id();
    let draft = EventDraft {
        kind,
        skill: req.skill.clone(),
        harness: Some(req.harness.clone()),
        scope: None,
        project_path: None,
        payload,
        inverse: Some(recreate_inverse(link, &literal, &pre)),
        backup_dir: None,
    };
    session.store.record(&session.guard, &id, &draft)?;
    let (handle, entry) = bind(fs, &rt.scope, link)?;
    let writer = handle.writer();
    let written = match &req.action {
        RepairLinkAction::Remove => writer
            .fsops_remove_file(&entry)
            .map_err(|e| CoreError::io(link, e)),
        // The new link replaces the broken one in one rename, so the agent
        // never sees the skill missing.
        RepairLinkAction::Relink { target } => {
            let staged = relink_staging(&entry, &id);
            writer
                .fsops_symlink(target, &staged)
                .and_then(|()| writer.fsops_rename(&staged, &entry))
                .map_err(|e| {
                    let _ = writer.fsops_remove_file(&staged);
                    CoreError::io(link, e)
                })
        }
    };
    finish_link_event(
        fs,
        &session.guard,
        session.store.as_mut(),
        &id,
        link,
        written,
    )?;
    session.finish(rt, ctx);
    Ok(id)
}

/// Why Undo of conversion `event` must wait, or `None` when it may run.
/// `force` never bypasses these: undoing would drop a turned-off skill or an
/// independent copy that lives in the converted folder.
pub fn conversion_undo_refusal(
    store: &dyn HistoryStore,
    fs: &dyn ScopeFs,
    scope: &NormalizedScope,
    event: &EventRecord,
) -> Result<Option<String>, CoreError> {
    if event.kind() != Some(EventKind::ExplodeSharedDir) {
        return Ok(None);
    }
    let home = &scope.home.lexical;
    let root = payload_path(event, "root")?;
    let off = store.converted_skills_off(&root)?;
    if !off.is_empty() {
        return Ok(Some(format!(
            "Cannot undo the folder conversion while these skills are turned off in it: {}. Turn them back on first.",
            off.join(", ")
        )));
    }
    let root_text = root.to_string_lossy();
    for copy in store.active_of_kind(EventKind::MakeIndependentCopy)? {
        if copy.payload["materialize_event_id"].as_str() == Some(event.id.0.as_str())
            || copy.payload["expected_root"].as_str() == Some(root_text.as_ref())
        {
            return Ok(Some(independent_copy_refusal(&copy.skill.0)));
        }
    }
    let registry = crate::registry::read_skill_registry(fs, home)?;
    let copies = registry.get("copies").and_then(Value::as_object);
    for record in copies.into_iter().flat_map(|copies| copies.values()) {
        let path = record["path"].as_str().map(Path::new);
        if record["disabled"] != true && path.and_then(Path::parent) == Some(root.as_path()) {
            let name = record["name"].as_str().unwrap_or_default();
            return Ok(Some(independent_copy_refusal(name)));
        }
    }
    let harness = event.payload["harness"]
        .as_str()
        .or_else(|| event.harness.as_ref().map(AgentId::as_str))
        .unwrap_or_default();
    if !harness.is_empty() {
        let parked = parked_skills_from_root(fs, scope, &root, harness);
        if !parked.is_empty() {
            return Ok(Some(format!(
                "Cannot undo the folder conversion while these skills are parked from it: {}. Unpark them first.",
                parked.join(", ")
            )));
        }
    }
    Ok(None)
}

/// Skills with an active parked copy whose origin marker names `root`.
pub(crate) fn parked_skills_from_root(
    fs: &dyn ScopeFs,
    scope: &NormalizedScope,
    root: &Path,
    harness: &str,
) -> Vec<String> {
    let Ok(want) = fs.canonicalize(root) else {
        return Vec::new();
    };
    let parked_root = scope
        .home
        .lexical
        .join(crate::identity::PARKED_ROOT_RELATIVE);
    let mut names = Vec::new();
    for slot in parked_slots_for_harness(fs, &parked_root, harness) {
        let origin_dir = slot.join(crate::park_layout::COPY_ORIGIN_DIR);
        let Ok(entries) = fs.read_dir(&origin_dir) else {
            continue;
        };
        for entry in entries {
            if entry.kind != FileKind::File {
                continue;
            }
            let marker = origin_dir.join(&entry.name);
            let copy = slot.join(&entry.name);
            if fs.symlink_metadata(&copy).is_err() {
                continue;
            }
            if let Some(origin) = origin_dir_for_park_slot(fs, scope, &slot, &marker) {
                if fs.canonicalize(&origin).ok().as_ref() == Some(&want) {
                    names.push(entry.name);
                }
            }
        }
    }
    names.sort();
    names
}

fn independent_copy_refusal(skill: &str) -> String {
    format!(
        "Cannot undo the folder conversion while {skill} has an independent copy in it. Undo the independent copy first."
    )
}

/// Whether `inverse` is a link inverse this module undoes.
pub(crate) fn is_link_inverse(inverse: &Value) -> bool {
    matches!(
        inverse["op"].as_str(),
        Some("recreate_symlink" | "remove_symlink")
    )
}

pub(crate) enum LinkUndo {
    Change,
    Resume(EventId),
    Finish(EventId),
}

/// Only the active history maintains imported links. Its lease is held
/// across both the filesystem change and the original history's commit.
pub(crate) struct ImportedLink<'a> {
    pub guard: &'a ExclusiveGuard,
    pub store: Box<dyn HistoryStore>,
    pub undo: LinkUndo,
}

fn conversion_stage(root: &Path, id: &EventId) -> Result<PathBuf, CoreError> {
    if id.0.is_empty() || !id.0.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid("The folder restore has no valid identifier."));
    }
    Ok(root.with_file_name(format!("{STAGING_PREFIX}{}", id.0)))
}

/// The import owns the live choices. Only the original history can verify
/// the literal link and the restore attempt whose exchange may have landed.
pub(crate) fn previous_conversion(
    rt: &Runtime,
    previous: &dyn HistoryStore,
    current: &dyn HistoryStore,
    row: &EventRecord,
    retry: Option<&EventRecord>,
    active: Option<&ConvertedRoot>,
) -> Result<Option<LinkUndo>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let root = payload_path(row, "root")?;
    let shared = payload_path(row, "shared_root")?;
    let literal = payload_path(row, "literal_root_target")?;
    let parent = root
        .parent()
        .ok_or_else(|| invalid("Missing agent folder"))?;
    let pre = crate::events::link_fingerprint(&literal);
    let mut expected = recreate_inverse(&root, &literal, pre.bare_hex());
    expected["post_fingerprint"] = row.payload["staged_fingerprint"].clone();
    if row.inverse.as_ref() != Some(&expected)
        || expected["post_fingerprint"]
            .as_str()
            .is_none_or(|s| crate::identity::Fingerprint::parse(s).is_err())
        || (literal != shared && literal != relative_link_target(fs, parent, &shared))
        || conversion_undo_refusal(previous, fs, &rt.scope, row)?.is_some()
        || conversion_undo_refusal(current, fs, &rt.scope, row)?.is_some()
    {
        return Ok(None);
    }
    let mut undo = LinkUndo::Change;
    if let Some(attempt) = retry {
        let stage = conversion_stage(&root, &attempt.id)?;
        if attempt.inverse.is_some() || attempt.payload["staged_restore_link"] != json!(stage) {
            return Ok(None);
        }
        if read_link_entry(fs, &root).ok().as_ref() == Some(&literal) {
            return Ok(
                (is_absent(fs, &stage) || mirrors_shared_folder(fs, &stage, row)?)
                    .then(|| LinkUndo::Finish(attempt.id.clone())),
            );
        }
        if !is_absent(fs, &stage) && read_link_entry(fs, &stage)? != literal {
            return Ok(None);
        }
        undo = LinkUndo::Resume(attempt.id.clone());
    }
    let Some(record) = active else {
        return Ok(None);
    };
    Ok(
        (mirrors_shared_folder(fs, &root, row)? && plan_root(rt, record, &[])?.is_empty())
            .then_some(undo),
    )
}

/// Undoes a link change for `restore_event`: recreates the removed link or
/// removes the created one, and records the `restore` row before it writes.
pub(crate) fn restore_link_event(
    rt: &Runtime,
    session: &mut MutationSession,
    target: &EventRecord,
    inverse: &Value,
    force: bool,
    imported: Option<ImportedLink<'_>>,
) -> Result<RestoreOutcome, CoreError> {
    undo_link(
        rt,
        &session.guard,
        session.store.as_mut(),
        target,
        inverse,
        force,
        imported,
    )
}

/// Finishes or rolls back conversions a crash left `interrupted`, then
/// independent copies and their Undos (`ops_independent_copy`), which can
/// depend on a conversion. Content the record cannot account for stays as
/// it is, and its row stays interrupted. Returns whether anything changed,
/// and each row it left.
pub fn recover_interrupted_conversions(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
) -> (bool, Vec<(EventId, CoreError)>) {
    // Link rows first: a combined turn-off reads its link row's outcome.
    let rows = match store.interrupted_of_kinds(&[
        EventKind::UnlinkHarness,
        EventKind::RepairRemoveLink,
        EventKind::RepairRelinkLink,
        EventKind::ExplodeSharedDir,
        EventKind::MaterializeThenDisable,
        EventKind::ReconcileAddLink,
        EventKind::ReconcileRemoveStaleLink,
    ]) {
        Ok(mut rows) => {
            rows.sort_by_key(|row| row.kind().is_none_or(|kind| !LINK_KINDS.contains(&kind)));
            rows
        }
        Err(error) => return (false, vec![(EventId(String::new()), error)]),
    };
    let mut left = Vec::new();
    for row in &rows {
        let result = match row.kind() {
            Some(EventKind::ExplodeSharedDir) => recover_conversion(rt, guard, store, &row.id),
            Some(EventKind::MaterializeThenDisable) => recover_turn_off(rt, guard, store, row),
            Some(EventKind::ReconcileAddLink | EventKind::ReconcileRemoveStaleLink) => {
                settle_reconcile_row(rt.ports.fs.as_ref(), guard, store, row)
            }
            _ => settle_link_row(rt.ports.fs.as_ref(), &rt.scope, guard, store, row),
        };
        if let Err(error) = result {
            left.push((row.id.clone(), error));
        }
    }
    let converted = rows.len() > left.len();
    let (copied, copies_left) =
        crate::ops_independent_copy::recover_interrupted_copies(rt, guard, store);
    left.extend(copies_left);
    (converted || copied, left)
}

/// Runs the reconcile pass for a host that sees the shared folder change
/// outside a Skill Studio write: at startup, and when its file watcher
/// fires. Plans each converted folder without the write lease, and takes
/// the lease only when a link is missing or dead. A folder it cannot read
/// is a warning; later folders are still planned so one bad folder does
/// not leave another agent's missing link out of the next write's plan.
/// An older history without the converted-folder table is zero folders,
/// not a failed write: callers that reconcile before planning still run.
pub fn reconcile(rt: &Runtime, ctx: &OpContext) -> Result<(), CoreError> {
    let Some(store) = rt
        .ports
        .history
        .open(&rt.scope, crate::ports::HistoryAccess::ReadIfExists)?
    else {
        return Ok(());
    };
    // Missing or unreadable converted-folder storage: nothing to link.
    let Ok(roots) = store.converted_roots() else {
        return Ok(());
    };
    let mut drift = false;
    for record in roots {
        let off = match store.converted_skills_off(&record.root) {
            Ok(off) => off,
            Err(error) => {
                note_folder_warning(rt, ctx, &record.root, &error);
                continue;
            }
        };
        match plan_root(rt, &record, &off) {
            Ok(plan) if !plan.is_empty() => {
                drift = true;
                break;
            }
            Ok(_) => {}
            Err(error) => note_folder_warning(rt, ctx, &record.root, &error),
        }
    }
    drop(store);
    if drift {
        MutationSession::begin_without_scan(rt, ctx)?.finish(rt, ctx);
    }
    Ok(())
}

/// Pending reconcile link changes for `skill` under `shared_canonical`,
/// without writing. Turn-off `--dry-run` folds these into its reader list so
/// the preview matches confirm.
pub(crate) struct PendingLinkAdjustments {
    pub add: Vec<AgentId>,
    pub remove: Vec<AgentId>,
}

/// Agents that reconcile would still link (`add`) or whose skill link it
/// would remove (`remove`) for `skill` under the shared folder.
pub(crate) fn pending_link_adjustments(
    rt: &Runtime,
    shared_canonical: &Path,
    skill: &SkillName,
) -> PendingLinkAdjustments {
    let empty = PendingLinkAdjustments {
        add: Vec::new(),
        remove: Vec::new(),
    };
    let Ok(Some(store)) = rt
        .ports
        .history
        .open(&rt.scope, crate::ports::HistoryAccess::ReadIfExists)
    else {
        return empty;
    };
    let Ok(roots) = store.converted_roots() else {
        return empty;
    };
    let fs = rt.ports.fs.as_ref();
    let mut add = Vec::new();
    let mut remove = Vec::new();
    for record in roots {
        let Ok(shared) = fs.canonicalize(&record.shared_root) else {
            continue;
        };
        if shared != shared_canonical {
            continue;
        }
        let Ok(off) = store.converted_skills_off(&record.root) else {
            continue;
        };
        let Ok(plan) = plan_root(rt, &record, &off) else {
            continue;
        };
        let Ok(agent) = AgentId::parse(&record.harness) else {
            continue;
        };
        // Only count pending Adds/Removes when confirm could write the
        // folder. A read-only converted folder must not invent or drop
        // readers that make --dry-run disagree with --confirm.
        let can_write = fs.check_dir_write_access(&record.root).is_ok();
        for (name, change) in &plan {
            if name != skill {
                continue;
            }
            match change {
                LinkChange::Add(_) if can_write && !add.contains(&agent) => add.push(agent.clone()),
                LinkChange::Remove(_) if can_write && !remove.contains(&agent) => {
                    remove.push(agent.clone());
                }
                _ => {}
            }
        }
    }
    PendingLinkAdjustments { add, remove }
}

fn note_folder_warning(rt: &Runtime, ctx: &OpContext, folder: &Path, error: &CoreError) {
    ctx.note_warning(format!(
        "Could not update the agent links in {}: {}",
        rt.scope.display_path(folder),
        error.message
    ));
}

/// Keeps each converted agent folder in step with its shared folder
/// (spec-event-store.md "Reconciliation"): a link for every shared skill
/// the agent does not have turned off, and no link left to a shared skill
/// that is gone. Only a link named like the shared skill it points to is
/// touched: a real folder, a link to anywhere else, or a link under another
/// name stays as the user left it. A converted folder that is no longer a
/// folder, sits outside this scope, or whose shared folder is missing is
/// left whole. Each change records its Activity row before it writes.
/// Returns the skills whose links changed, and each folder it could not
/// finish.
pub(crate) fn reconcile_converted_roots(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
) -> (Vec<SkillName>, Vec<(PathBuf, CoreError)>) {
    let roots = match store.converted_roots() {
        Ok(roots) => roots,
        Err(error) => return (Vec::new(), vec![(PathBuf::new(), error)]),
    };
    let mut changed = Vec::new();
    let mut left = Vec::new();
    for record in &roots {
        if let Err(error) = reconcile_root(rt, guard, store, record, &mut changed) {
            left.push((record.root.clone(), error));
        }
    }
    (changed, left)
}

fn reconcile_root(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    record: &ConvertedRoot,
    changed: &mut Vec<SkillName>,
) -> Result<(), CoreError> {
    let off = store.converted_skills_off(&record.root)?;
    let plan = plan_root(rt, record, &off)?;
    if plan.is_empty() {
        return Ok(());
    }
    let harness = AgentId::parse(&record.harness)?;
    for (skill, change) in plan {
        if reconcile_link(rt, guard, store, record, &skill, &harness, &change)? {
            changed.push(skill);
        }
    }
    Ok(())
}

/// One link change [`plan_root`] read. A removal keeps the link text it saw,
/// so the remove can refuse when that entry was replaced since.
enum LinkChange {
    /// Remove the link only while its text is still this.
    Remove(PathBuf),
    /// Create a link to this shared skill folder.
    Add(PathBuf),
}

/// The link changes `record`'s folder needs, read only: each link to remove,
/// then each shared skill to link. A link to a turned-off skill is removed
/// too: an `npx skills update` run outside Skill Studio links the skill into
/// every agent folder.
fn plan_root(
    rt: &Runtime,
    record: &ConvertedRoot,
    off: &[String],
) -> Result<Vec<(SkillName, LinkChange)>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let root = &record.root;
    let is_dir = |path: &Path| {
        fs.symlink_metadata(path)
            .is_ok_and(|facts| facts.kind == FileKind::Dir)
    };
    let mut plan = Vec::new();
    if crate::ports::confine(&rt.scope, fs, root).is_err() || !is_dir(root) {
        return Ok(plan);
    }
    let Ok(shared) = fs.canonicalize(&record.shared_root) else {
        return Ok(plan);
    };
    if !is_dir(&shared) {
        return Ok(plan);
    }
    // One park-slot walk per converted folder. Calling the per-skill check
    // inside each link loop re-read every project marker for every live link.
    let parked: std::collections::BTreeSet<String> =
        parked_skills_from_root(fs, &rt.scope, root, &record.harness)
            .into_iter()
            .collect();
    for entry in fs.read_dir(root).map_err(|e| CoreError::io(root, e))? {
        if entry.kind != FileKind::Symlink {
            continue;
        }
        let Ok(seen) = fs.read_link(&root.join(&entry.name)) else {
            continue;
        };
        if !link_names_shared_skill(fs, root, &entry.name, &shared, &seen) {
            continue;
        }
        let dead = fs.canonicalize(&root.join(&entry.name)).is_err();
        // A same-name shared link that fills a parked agent slot must come
        // out again so Unpark can put the copy back (an outside update can
        // recreate that link).
        if dead || off.contains(&entry.name) || parked.contains(&entry.name) {
            plan.push((SkillName(entry.name.clone()), LinkChange::Remove(seen)));
        }
    }
    for entry in fs
        .read_dir(&shared)
        .map_err(|e| CoreError::io(&shared, e))?
    {
        let shared_skill = shared.join(&entry.name);
        let has_skill_md = fs
            .canonicalize(&shared_skill.join("SKILL.md"))
            .and_then(|path| fs.symlink_metadata(&path))
            .is_ok_and(|facts| facts.kind == FileKind::File);
        if entry.name.starts_with('.')
            || off.contains(&entry.name)
            || !has_skill_md
            || !is_absent(fs, &root.join(&entry.name))
            || parked.contains(&entry.name)
        {
            continue;
        }
        plan.push((SkillName(entry.name.clone()), LinkChange::Add(shared_skill)));
    }
    Ok(plan)
}

/// Global and every project parked slot for `harness`, regardless of which
/// projects the current scope selected.
fn parked_slots_for_harness(fs: &dyn ScopeFs, parked_root: &Path, harness: &str) -> Vec<PathBuf> {
    let mut slots = vec![parked_root.join(harness)];
    let projects = parked_root.join(crate::park_layout::PARKED_PROJECTS_DIR);
    let Ok(entries) = fs.read_dir(&projects) else {
        return slots;
    };
    for entry in entries {
        if entry.kind == FileKind::Dir {
            slots.push(projects.join(&entry.name).join(harness));
        }
    }
    slots
}

/// Absolute skills folder the park origin marker names for `slot`.
/// Global markers store the catalog spelling (e.g. `.claude/skills`); resolve
/// them with [`NormalizedScope::global_root_path`] so a custom agent home
/// matches Park and Unpark.
fn origin_dir_for_park_slot(
    fs: &dyn ScopeFs,
    scope: &NormalizedScope,
    slot: &Path,
    marker: &Path,
) -> Option<PathBuf> {
    let text = String::from_utf8(fs.read_capped(marker, 16 * 1024).ok()?).ok()?;
    let relative = text.lines().next()?.trim();
    if relative.is_empty() {
        return None;
    }
    // Project parks store the project path beside the slot: projects/<key>/.origin.
    let project_marker = slot
        .parent()
        .map(|key_dir| key_dir.join(crate::park_layout::PROJECT_ORIGIN_MARKER))?;
    if let Ok(bytes) = fs.read_capped(&project_marker, 16 * 1024) {
        let project = String::from_utf8(bytes).ok()?;
        let project = project.trim();
        if !project.is_empty() {
            return Some(PathBuf::from(project).join(relative));
        }
    }
    Some(scope.global_root_path(Path::new(relative)))
}

/// Adds `root/skill` as a link, or removes the stale link there when its
/// text is still the one the plan read. Neither row has an undo of its own:
/// the pass only follows the shared folder, so undoing the install or
/// removal that changed it reverses the link too, and turning a skill off
/// for one agent is its own
/// action. An undo handle here would also be the newest one after every
/// install, where an agent asked to undo the last change would pick it.
fn reconcile_link(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    record: &ConvertedRoot,
    skill: &SkillName,
    harness: &AgentId,
    change: &LinkChange,
) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let link = record.root.join(&skill.0);
    let (handle, entry) = bind(fs, &rt.scope, &link)?;
    let (kind, target) = match change {
        LinkChange::Add(target) => (EventKind::ReconcileAddLink, target.clone()),
        LinkChange::Remove(seen) => {
            if !planned_link_remains(fs, &entry, seen)? {
                return Ok(false);
            }
            (EventKind::ReconcileRemoveStaleLink, seen.clone())
        }
    };
    let id = rt.ports.ids.next_event_id();
    store.record(
        guard,
        &id,
        &EventDraft {
            kind,
            skill: skill.clone(),
            harness: Some(harness.clone()),
            scope: None,
            project_path: None,
            payload: json!({ "root": record.root, "link": link, "target": target }),
            inverse: None,
            backup_dir: None,
        },
    )?;
    if let LinkChange::Remove(seen) = change {
        // The row is pending and nothing is removed yet. Read the entry
        // again here, immediately before the unlink: the database write
        // above is long enough for an outside tool to replace the link.
        match planned_link_remains(fs, &entry, seen) {
            Ok(true) => {}
            Ok(false) => {
                store.forget_pending(guard, &id)?;
                return Ok(false);
            }
            Err(error) => {
                store.forget_pending(guard, &id)?;
                return Err(error);
            }
        }
    }
    let written = match change {
        LinkChange::Add(target) => handle
            .writer()
            .fsops_symlink(&relative_link_target(fs, &record.root, target), &entry),
        LinkChange::Remove(_) => handle.writer().fsops_remove_file(&entry),
    }
    .map_err(|e| CoreError::io(&link, e));
    let status = if written.is_ok() {
        EventStatus::Done
    } else {
        EventStatus::Failed
    };
    store.finish(guard, &id, status, None)?;
    written?;
    Ok(true)
}

fn planned_link_remains(fs: &dyn ScopeFs, link: &Path, seen: &Path) -> Result<bool, CoreError> {
    crate::fsops::link_text_unchanged(fs, link, seen).map_err(|error| fsops_error(link, error))
}

fn fsops_error(path: &Path, error: crate::fsops::FsOpsError) -> CoreError {
    match error {
        crate::fsops::FsOpsError::Io { path, source } => CoreError::io(path, source),
        other => CoreError::new(ErrorCode::Io, other.to_string()).at(path),
    }
}

/// Settles a reconcile row a crash left `interrupted` by whether its link
/// change is on disk.
fn settle_reconcile_row(
    fs: &dyn ScopeFs,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    row: &EventRecord,
) -> Result<(), CoreError> {
    let link = payload_path(row, "link")?;
    let added = row.kind() == Some(EventKind::ReconcileAddLink);
    let status = if is_absent(fs, &link) == added {
        EventStatus::Failed
    } else {
        EventStatus::Done
    };
    store.finish(guard, &row.id, status, None)
}

/// Where a relink stages the new link next to `link` before it renames it
/// into place.
fn relink_staging(link: &Path, id: &EventId) -> PathBuf {
    link.with_file_name(format!(".skill-studio-relink-{}", id.0))
}

const LINK_KINDS: [EventKind; 3] = [
    EventKind::UnlinkHarness,
    EventKind::RepairRemoveLink,
    EventKind::RepairRelinkLink,
];

/// Settles a link change a crash left `interrupted` by what is on disk. A
/// link that is still as it was means the change never ran; anything else
/// means it ran, and its Undo puts the old link back.
fn settle_link_row(
    fs: &dyn ScopeFs,
    scope: &NormalizedScope,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    row: &EventRecord,
) -> Result<(), CoreError> {
    let inverse = row
        .inverse
        .as_ref()
        .filter(|inverse| is_link_inverse(inverse))
        .ok_or_else(|| ambiguous("has no link to put back"))?;
    let (Some(link), Some(pre)) = (
        inverse["link"].as_str(),
        inverse["pre_fingerprint"].as_str(),
    ) else {
        return Err(ambiguous("does not say what the link was"));
    };
    let link = PathBuf::from(link);
    if row.kind() == Some(EventKind::RepairRelinkLink) {
        let staged = relink_staging(&link, &row.id);
        if fs
            .symlink_metadata(&staged)
            .is_ok_and(|facts| facts.kind == FileKind::Symlink)
        {
            let (handle, entry) = bind(fs, scope, &staged)?;
            handle
                .writer()
                .fsops_remove_file(&entry)
                .map_err(|e| CoreError::io(&staged, e))?;
        }
    }
    let live = fingerprint(fs, &link)?;
    if live == pre {
        return store.finish(guard, &row.id, EventStatus::Failed, None);
    }
    store.patch_inverse(guard, &row.id, json!({ "post_fingerprint": live }))?;
    store.finish(guard, &row.id, EventStatus::Done, None)?;
    if row.kind() == Some(EventKind::UnlinkHarness) {
        if let (Some(root), Some(name)) = (link.parent(), link.file_name()) {
            if store.converted_root(root)?.is_some() {
                store.set_converted_skill_off(guard, root, &name.to_string_lossy(), true)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn convert(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    root: &Path,
    harness: &AgentId,
    id: &EventId,
    phase: Phase<'_>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let literal = read_link_entry(fs, root)?;
    let shared_root = fs.canonicalize(root).map_err(|e| CoreError::io(root, e))?;
    if !shared_root.ends_with(".agents/skills") {
        return Err(invalid(format!(
            "{} does not point into a .agents/skills folder",
            root.display()
        ))
        .at(root));
    }
    let parent = root
        .parent()
        .ok_or_else(|| invalid("The agent folder has no parent folder").at(root))?;
    let staging = parent.join(format!("{STAGING_PREFIX}{}", id.0));
    let pre = fingerprint(fs, root)?;
    let (stage_root, stage_entry) = bind(fs, &rt.scope, &staging)?;
    build_link_folder(fs, stage_root.writer(), &stage_entry, &shared_root)?;
    let staged = fingerprint(fs, &staging)?;
    store
        .record(
            guard,
            id,
            &EventDraft {
                kind: EventKind::ExplodeSharedDir,
                skill: SkillName(String::new()),
                harness: Some(harness.clone()),
                scope: None,
                project_path: None,
                payload: json!({
                    "root": root,
                    "shared_root": shared_root,
                    "staging": staging,
                    "literal_root_target": literal,
                    "staged_fingerprint": staged,
                }),
                inverse: Some(recreate_inverse(root, &literal, &pre)),
                backup_dir: None,
            },
        )
        .inspect_err(|_| {
            let _ = remove_link_folder(fs, stage_root.writer(), &stage_entry);
        })?;
    phase("materialize_staged")?;
    let (root_handle, root_entry) = bind(fs, &rt.scope, root)?;
    let published = (|| {
        // Check the link again right before it goes, so a change since the
        // caller's check is not replaced.
        if fs.canonicalize(root).map_err(|e| CoreError::io(root, e))? != shared_root
            || read_link_entry(fs, root)? != literal
        {
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                format!("{} changed since it was checked", root.display()),
            )
            .at(root));
        }
        root_handle
            .writer()
            .fsops_remove_file(&root_entry)
            .map_err(|e| CoreError::io(root, e))?;
        phase("materialize_root_removed")?;
        root_handle
            .writer()
            .fsops_rename_new(&stage_entry, &root_entry)
            .map_err(|e| CoreError::io(root, e))?;
        let _ = root_handle.writer().fsops_fsync_dir(parent);
        phase("materialize_published")
    })();
    if let Err(error) = published {
        if is_crash(&error) {
            return Err(error);
        }
        if is_absent(fs, root) {
            let _ = root_handle.writer().fsops_symlink(&literal, &root_entry);
        }
        let _ = remove_link_folder(fs, stage_root.writer(), &stage_entry);
        store.finish(guard, id, EventStatus::Failed, None)?;
        return Err(error);
    }
    let finished = finish_conversion(fs, guard, store, id, root, harness.as_str(), &shared_root);
    if let Err(error) = finished {
        let _ = remove_link_folder(fs, root_handle.writer(), &root_entry);
        let _ = root_handle.writer().fsops_symlink(&literal, &root_entry);
        let _ = store.unregister_converted_root(guard, root);
        let _ = store.finish(guard, id, EventStatus::Failed, None);
        return Err(error);
    }
    Ok(())
}

fn finish_conversion(
    fs: &dyn ScopeFs,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    id: &EventId,
    root: &Path,
    harness: &str,
    shared_root: &Path,
) -> Result<(), CoreError> {
    let post = fingerprint(fs, root)?;
    store.patch_inverse(guard, id, json!({ "post_fingerprint": post }))?;
    store.register_converted_root(
        guard,
        &ConvertedRoot {
            root: root.to_path_buf(),
            harness: harness.to_owned(),
            shared_root: shared_root.to_path_buf(),
            created_by: Some(id.0.clone()),
        },
    )?;
    store.finish(guard, id, EventStatus::Done, None)
}

/// Removes `root/skill`, which must be a link, and records it turned off.
fn turn_off_link(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    root: &Path,
    skill: &SkillName,
    harness: &AgentId,
    phase: Phase<'_>,
) -> Result<EventId, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let link = root.join(&skill.0);
    let literal = read_link_entry(fs, &link)?;
    let pre = fingerprint(fs, &link)?;
    let id = rt.ports.ids.next_event_id();
    store.record(
        guard,
        &id,
        &EventDraft {
            kind: EventKind::UnlinkHarness,
            skill: skill.clone(),
            harness: Some(harness.clone()),
            scope: None,
            project_path: None,
            payload: json!({ "root": root }),
            inverse: Some(recreate_inverse(&link, &literal, &pre)),
            backup_dir: None,
        },
    )?;
    let (handle, entry) = bind(fs, &rt.scope, &link)?;
    let removed = handle
        .writer()
        .fsops_remove_file(&entry)
        .map_err(|e| CoreError::io(&link, e));
    if removed.is_ok() {
        phase("disable_link_removed")?;
    }
    finish_link_event(fs, guard, store, &id, &link, removed)?;
    if store.converted_root(root)?.is_some() {
        store.set_converted_skill_off(guard, root, &skill.0, true)?;
    }
    Ok(id)
}

fn finish_link_event(
    fs: &dyn ScopeFs,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    id: &EventId,
    link: &Path,
    result: Result<(), CoreError>,
) -> Result<(), CoreError> {
    match result {
        Ok(()) => {
            let post = fingerprint(fs, link)?;
            store.patch_inverse(guard, id, json!({ "post_fingerprint": post }))?;
            store.finish(guard, id, EventStatus::Done, None)
        }
        Err(error) => {
            let _ = store.finish(guard, id, EventStatus::Failed, None);
            Err(error)
        }
    }
}

/// Undoes a just-finished conversion whose folder nothing has changed since.
pub(crate) fn undo_unchanged_conversion(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    root: &Path,
    conversion: &EventId,
) -> Result<bool, CoreError> {
    let Some(event) = store.get(conversion)? else {
        return Ok(false);
    };
    let Some(inverse) = event.inverse.clone() else {
        return Ok(false);
    };
    if event.status != EventStatus::Done {
        return Ok(false);
    }
    let fs = rt.ports.fs.as_ref();
    let unchanged = inverse["post_fingerprint"].as_str() == Some(fingerprint(fs, root)?.as_str())
        || (conversion_undo_refusal(store, fs, &rt.scope, &event)?.is_none()
            && mirrors_shared_folder(fs, root, &event)?);
    if !unchanged {
        return Ok(false);
    }
    undo_link(rt, guard, store, &event, &inverse, false, None)?;
    Ok(true)
}

fn undo_link(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    target: &EventRecord,
    inverse: &Value,
    force: bool,
    mut imported: Option<ImportedLink<'_>>,
) -> Result<RestoreOutcome, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let link = inverse["link"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| CoreError::new(ErrorCode::Internal, "The link Undo names no link"))?;
    let conversion = target.kind() == Some(EventKind::ExplodeSharedDir);
    if let Some(reason) = conversion_undo_refusal(store, fs, &rt.scope, target)? {
        return Err(CoreError::new(ErrorCode::Unsupported, reason).at(&link));
    }
    if conversion {
        let foreign = links_the_shared_folder_lacks(fs, &link, target)?;
        if !foreign.is_empty() {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                format!(
                    "{} has links that the shared folder does not have: {}. Remove them, then undo again.",
                    link.display(),
                    foreign.join(", ")
                ),
            )
            .at(&link));
        }
    }
    let live = fingerprint(fs, &link)?;
    let undo = imported.as_ref().map(|link| &link.undo);
    let published = matches!(undo, Some(LinkUndo::Finish(_)));
    let imported_folder = conversion && imported.is_some();
    if published {
        if inverse["pre_fingerprint"] != live {
            return Err(CoreError::restore_conflict("The restored agent link changed.").at(&link));
        }
    } else if let Some(expected) = inverse["post_fingerprint"].as_str() {
        if live != expected && !force && !(conversion && mirrors_shared_folder(fs, &link, target)?)
        {
            return Err(CoreError::restore_conflict(
                "the link changed since this change; pass force to restore anyway",
            )
            .at(&link));
        }
    }
    let recreate = inverse["op"] == "recreate_symlink";
    let link_target = if recreate {
        Some(
            inverse["target"]
                .as_str()
                .map(PathBuf::from)
                .ok_or_else(|| {
                    CoreError::new(ErrorCode::Internal, "The link Undo names no target")
                })?,
        )
    } else {
        None
    };
    // Whatever stands at the path now must be a link, or for a conversion a
    // folder of only links: a real file or folder there is never replaced.
    let present = fs.symlink_metadata(&link).ok().map(|facts| facts.kind);
    match present {
        None | Some(FileKind::Symlink) => {}
        Some(FileKind::Dir) if conversion && only_links(fs, &link)? => {}
        Some(_) => {
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                format!(
                    "{} now holds a real file or folder. Move it aside, then undo again.",
                    link.display()
                ),
            )
            .at(&link))
        }
    }
    let displaced = match present {
        Some(FileKind::Symlink) => Some(fs.read_link(&link).map_err(|e| CoreError::io(&link, e))?),
        _ => None,
    };
    // Redo puts back what this Undo displaced. Undo of a conversion has no
    // Redo: run Convert again.
    let mirror = match (&displaced, recreate) {
        _ if conversion => None,
        (Some(old), _) => Some(recreate_inverse(&link, old, &live)),
        (None, true) => Some(remove_inverse(&link, &live)),
        (None, false) => None,
    }
    .map(|mirror| carry_recorded_parent(inverse, &link, mirror));
    // Bind before the restore row. A refusal must leave the original change
    // undoable; claiming first shows it as reverted until the next write.
    let (handle, entry) = bind_link(fs, rt, &link, inverse)?;
    let restore_id = if let Some(LinkUndo::Finish(id) | LinkUndo::Resume(id)) = undo {
        id.clone()
    } else {
        let restore_id = rt.ports.ids.next_event_id();
        let mut payload = json!({ "target_event": target.id.0 });
        if imported_folder {
            payload["staged_restore_link"] = json!(conversion_stage(&link, &restore_id)?);
        }
        store.record(
            guard,
            &restore_id,
            &EventDraft {
                kind: EventKind::Restore,
                skill: target.skill.clone(),
                harness: target.harness.clone(),
                scope: target.scope.clone(),
                project_path: target.project_path.clone(),
                payload,
                inverse: mirror.clone(),
                backup_dir: None,
            },
        )?;
        restore_id
    };
    if !store.claim_revert(guard, &target.id, &restore_id)? {
        store.finish(guard, &restore_id, EventStatus::Failed, None)?;
        return Err(CoreError::new(
            ErrorCode::AlreadyReverted,
            "this event was already reverted",
        ));
    }
    // An exchange can already have landed when a later step fails. Keep
    // the attempt available for retry until both histories agree.
    if imported_folder {
        restore_shared_folder(
            fs,
            handle.writer(),
            target,
            &restore_id,
            &entry,
            &live,
            published,
        )?;
    }
    let written = (|| {
        if published || imported_folder {
            return Ok(());
        }
        // Recording the claim takes time. The link we are about to remove
        // must still be the one we saved for Redo.
        if let Some(seen) = &displaced {
            if crate::events::link_fingerprint(seen).bare_hex() != live
                || !planned_link_remains(fs, &entry, seen)?
            {
                return Err(CoreError::restore_conflict("the link changed during Undo").at(&link));
            }
        }
        match present {
            Some(FileKind::Symlink) => handle
                .writer()
                .fsops_remove_file(&entry)
                .map_err(|e| CoreError::io(&link, e))?,
            Some(FileKind::Dir) => remove_link_folder(fs, handle.writer(), &entry)?,
            _ => {}
        }
        if let Some(link_target) = &link_target {
            handle
                .writer()
                .fsops_symlink(link_target, &entry)
                .map_err(|e| CoreError::io(&link, e))?;
        }
        Ok(())
    })();
    if let Err(error) = written {
        store.release_revert(guard, &target.id, &restore_id)?;
        store.finish(guard, &restore_id, EventStatus::Failed, None)?;
        return Err(error);
    }
    if !conversion && (mirror.is_some() || published) {
        let post = fingerprint(fs, &link)?;
        if imported.is_some() && inverse["pre_fingerprint"] != post {
            return Err(CoreError::restore_conflict("The restored agent link changed.").at(&link));
        }
        store.patch_inverse(guard, &restore_id, json!({ "post_fingerprint": post }))?;
    }
    let skill_mark = if conversion {
        None
    } else {
        match (link.parent(), link.file_name()) {
            (Some(root), Some(name)) if store.converted_root(root)?.is_some() => {
                Some((root.to_path_buf(), name.to_string_lossy().into_owned()))
            }
            _ => None,
        }
    };
    if imported_folder {
        if let Some(active) = imported.as_mut() {
            active
                .store
                .unregister_converted_root(active.guard, &link)?;
        }
        store.finish_conversion_undo(guard, &restore_id, &target.id, &link, &|| {
            link_undo_crash("before_restore_commit")
        })?;
    } else if let Some((root, name)) = skill_mark {
        // The active choice must land first. If the app quits before the
        // old choice and receipt commit together, the pending mirror and
        // the actual link let a retry finish without replacing the link.
        if let Some(active) = imported.as_mut() {
            active
                .store
                .set_converted_skill_off(active.guard, &root, &name, !recreate)?;
        }
        store.finish_setting_converted_skill_off(
            guard,
            &restore_id,
            &root,
            &name,
            !recreate,
            &|| link_undo_crash("before_restore_commit"),
        )?;
    } else {
        store.finish(guard, &restore_id, EventStatus::Done, None)?;
    }
    if conversion && !imported_folder {
        if let Some(record) = store.converted_root(&link)? {
            // A later conversion of the same folder keeps its own record.
            if record.created_by.as_deref() == Some(target.id.0.as_str()) {
                store.unregister_converted_root(guard, &link)?;
            }
        }
    }
    Ok(RestoreOutcome {
        pinned_commit: None,
        already_restored: false,
        restore_event_id: restore_id,
        reverted_event_id: target.id.clone(),
        restored_paths: vec![link],
        also_reverted: Vec::new(),
        agent_switch: None,
    })
}

/// Both names share a parent, so the relative links keep their meaning
/// throughout the exchange. A retry can finish removing the displaced links.
fn restore_shared_folder(
    fs: &dyn ScopeFs,
    writer: &dyn ScopeFs,
    target: &EventRecord,
    id: &EventId,
    root: &Path,
    live: &str,
    published: bool,
) -> Result<(), CoreError> {
    let stage = conversion_stage(root, id)?;
    let literal = payload_path(target, "literal_root_target")?;
    let changed =
        || CoreError::restore_conflict("The converted folder changed during Undo.").at(root);
    if !published {
        if is_absent(fs, &stage) {
            writer
                .fsops_symlink(&literal, &stage)
                .map_err(|e| CoreError::io(&stage, e))?;
        }
        if !planned_link_remains(fs, &stage, &literal)?
            || !mirrors_shared_folder(fs, root, target)?
            || fingerprint(fs, root)? != live
        {
            return Err(changed());
        }
        writer
            .fsops_exchange(&stage, root)
            .map_err(|e| CoreError::io(root, e))?;
    }
    if !planned_link_remains(fs, root, &literal)? {
        return Err(changed());
    }
    if !is_absent(fs, &stage) {
        let shared = payload_path(target, "shared_root")?;
        remove_verified_links(fs, writer, &stage, Some(&shared))?;
    }
    Ok(())
}

fn recover_conversion(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    id: &EventId,
) -> Result<(), CoreError> {
    let Some(event) = store.get(id)? else {
        return Ok(());
    };
    if event.kind() != Some(EventKind::ExplodeSharedDir) || event.status != EventStatus::Interrupted
    {
        return Ok(());
    }
    let fs = rt.ports.fs.as_ref();
    let root = payload_path(&event, "root")?;
    let shared_root = payload_path(&event, "shared_root")?;
    let staging = payload_path(&event, "staging")?;
    let literal = payload_path(&event, "literal_root_target")?;
    let staged = event.payload["staged_fingerprint"]
        .as_str()
        .ok_or_else(|| ambiguous("has no staged fingerprint"))?;
    if Some(staging.as_path())
        != root
            .parent()
            .map(|parent| parent.join(format!("{STAGING_PREFIX}{}", event.id.0)))
            .as_deref()
    {
        return Err(ambiguous("names an unexpected staging folder"));
    }
    let staging_kind = fs.symlink_metadata(&staging).ok().map(|facts| facts.kind);
    let staging_exact = staging_kind == Some(FileKind::Dir) && fingerprint(fs, &staging)? == staged;
    let staging_absent = is_absent(fs, &staging);
    let harness = event
        .harness
        .as_ref()
        .map_or("", AgentId::as_str)
        .to_owned();
    match fs.symlink_metadata(&root).map(|facts| facts.kind) {
        Ok(FileKind::Symlink) if read_link_entry(fs, &root)? == literal => {
            if staging_exact {
                let (handle, entry) = bind(fs, &rt.scope, &staging)?;
                remove_link_folder(fs, handle.writer(), &entry)?;
            } else if !staging_absent {
                return Err(ambiguous("found changed content in its staging folder"));
            }
            store.finish(guard, &event.id, EventStatus::Failed, None)
        }
        Ok(FileKind::Dir) => {
            if !staging_absent || fingerprint(fs, &root)? != staged {
                return Err(ambiguous("found unknown content in the agent folder"));
            }
            finish_conversion(fs, guard, store, &event.id, &root, &harness, &shared_root)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let (handle, entry) = bind(fs, &rt.scope, &root)?;
            if staging_exact {
                let (_, stage_entry) = bind(fs, &rt.scope, &staging)?;
                handle
                    .writer()
                    .fsops_rename_new(&stage_entry, &entry)
                    .map_err(|e| CoreError::io(&root, e))?;
                finish_conversion(fs, guard, store, &event.id, &root, &harness, &shared_root)
            } else if staging_absent {
                handle
                    .writer()
                    .fsops_symlink(&literal, &entry)
                    .map_err(|e| CoreError::io(&root, e))?;
                store.finish(guard, &event.id, EventStatus::Failed, None)
            } else {
                Err(ambiguous("found changed content in its staging folder"))
            }
        }
        Ok(_) => Err(ambiguous("found unknown content in the agent folder")),
        Err(error) => Err(CoreError::io(&root, error)),
    }
}

fn recover_turn_off(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    store: &mut dyn HistoryStore,
    event: &EventRecord,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let root = payload_path(event, "root")?;
    let shared_root = payload_path(event, "shared_root")?;
    let deployment_path = payload_path(event, "deployment_path")?;
    let field = |key: &str| {
        event.payload[key]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ambiguous("is missing a field"))
    };
    let skill = SkillName(field("skill")?);
    let harness = AgentId::parse(&field("harness")?)?;
    let conversion = EventId(field("materialize_event_id")?);
    if deployment_path != root.join(&skill.0) {
        return Err(ambiguous("names a copy outside its agent folder"));
    }
    let root_is_original_link = || {
        fs.symlink_metadata(&root)
            .is_ok_and(|facts| facts.kind == FileKind::Symlink)
            && fs.canonicalize(&root).ok() == fs.canonicalize(&shared_root).ok()
    };
    let Some(mut converted) = store.get(&conversion)? else {
        if root_is_original_link() {
            return store.finish(guard, &event.id, EventStatus::Failed, None);
        }
        return Err(ambiguous(
            "lost its conversion row and the original link is gone",
        ));
    };
    if converted.status == EventStatus::Interrupted {
        recover_conversion(rt, guard, store, &conversion)?;
        converted = store
            .get(&conversion)?
            .ok_or_else(|| ambiguous("lost its conversion row"))?;
    }
    if fs
        .symlink_metadata(&root)
        .is_ok_and(|facts| facts.kind == FileKind::Symlink)
    {
        if root_is_original_link() {
            return store.finish(guard, &event.id, EventStatus::Failed, None);
        }
        return Err(ambiguous("found a different agent folder link"));
    }
    if converted.status != EventStatus::Done {
        return Err(ambiguous("has no finished conversion"));
    }
    match fs
        .symlink_metadata(&deployment_path)
        .map(|facts| facts.kind)
    {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            store.set_converted_skill_off(guard, &root, &skill.0, true)?;
            store.finish(guard, &event.id, EventStatus::Done, None)
        }
        Ok(FileKind::Symlink) => {
            if fs.canonicalize(&deployment_path).ok()
                != fs.canonicalize(&shared_root.join(&skill.0)).ok()
            {
                return Err(ambiguous("found a changed link for the selected copy"));
            }
            match turn_off_link(rt, guard, store, &root, &skill, &harness, &|_| Ok(())) {
                Ok(_) => store.finish(guard, &event.id, EventStatus::Done, None),
                Err(error) => {
                    if undo_unchanged_conversion(rt, guard, store, &root, &conversion)? {
                        store.finish(guard, &event.id, EventStatus::Failed, None)
                    } else {
                        Err(error)
                    }
                }
            }
        }
        Ok(_) => Err(ambiguous("found changed content for the selected copy")),
        Err(error) => Err(CoreError::io(&deployment_path, error)),
    }
}

/// Fills `folder` with one link per folder in `shared_root`, each written
/// relative to `folder`.
fn build_link_folder(
    fs: &dyn ScopeFs,
    writer: &dyn ScopeFs,
    folder: &Path,
    shared_root: &Path,
) -> Result<(), CoreError> {
    writer
        .fsops_create_dir(folder)
        .map_err(|e| CoreError::io(folder, e))?;
    let built = (|| {
        for entry in fs
            .read_dir(shared_root)
            .map_err(|e| CoreError::io(shared_root, e))?
        {
            let shared_entry = shared_root.join(&entry.name);
            // A skill linked into the shared folder (a local checkout) is a
            // skill too.
            let is_skill_dir = entry.kind == FileKind::Dir
                || (entry.kind == FileKind::Symlink
                    && fs
                        .canonicalize(&shared_entry)
                        .and_then(|resolved| fs.symlink_metadata(&resolved))
                        .is_ok_and(|facts| facts.kind == FileKind::Dir));
            if !is_skill_dir {
                continue;
            }
            let target = relative_link_target(fs, folder, &shared_entry);
            let link = folder.join(&entry.name);
            writer
                .fsops_symlink(&target, &link)
                .map_err(|e| CoreError::io(&link, e))?;
        }
        writer
            .fsops_fsync_dir(folder)
            .map_err(|e| CoreError::io(folder, e))
    })();
    if built.is_err() {
        let _ = remove_link_folder(fs, writer, folder);
    }
    built
}

/// Removes a folder that holds only links. Leaves anything else in place.
fn remove_link_folder(
    fs: &dyn ScopeFs,
    writer: &dyn ScopeFs,
    folder: &Path,
) -> Result<(), CoreError> {
    remove_verified_links(fs, writer, folder, None)
}

fn remove_verified_links(
    fs: &dyn ScopeFs,
    writer: &dyn ScopeFs,
    folder: &Path,
    shared: Option<&Path>,
) -> Result<(), CoreError> {
    let changed = || {
        CoreError::restore_conflict("The folder no longer holds the expected skill links.")
            .at(folder)
    };
    if fs
        .symlink_metadata(folder)
        .map_err(|e| CoreError::io(folder, e))?
        .kind
        != FileKind::Dir
    {
        return Err(changed());
    }
    let mut links = Vec::new();
    for entry in fs.read_dir(folder).map_err(|e| CoreError::io(folder, e))? {
        let path = folder.join(&entry.name);
        let seen = read_link_entry(fs, &path)?;
        if shared.is_some_and(|dir| !link_names_shared_skill(fs, folder, &entry.name, dir, &seen)) {
            return Err(changed());
        }
        links.push((path, seen));
    }
    for (path, seen) in links {
        if !planned_link_remains(fs, &path, &seen)? {
            return Err(changed());
        }
        writer
            .fsops_remove_file(&path)
            .map_err(|e| CoreError::io(&path, e))?;
    }
    writer
        .fsops_remove_dir(folder)
        .map_err(|e| CoreError::io(folder, e))
}

/// Links in converted `folder` that the whole-folder link of `conversion`
/// would not bring back: each one that leads anywhere but the shared skill
/// of the same name. `force` never removes these.
fn links_the_shared_folder_lacks(
    fs: &dyn ScopeFs,
    folder: &Path,
    conversion: &EventRecord,
) -> Result<Vec<String>, CoreError> {
    if fs.symlink_metadata(folder).map(|facts| facts.kind).ok() != Some(FileKind::Dir) {
        return Ok(Vec::new());
    }
    let shared_root = payload_path(conversion, "shared_root")?;
    let mut foreign = Vec::new();
    for entry in fs.read_dir(folder).map_err(|e| CoreError::io(folder, e))? {
        if entry.kind != FileKind::Symlink {
            continue;
        }
        // A broken link leads nowhere, so dropping it loses nothing.
        let Ok(resolved) = fs.canonicalize(&folder.join(&entry.name)) else {
            continue;
        };
        if fs.canonicalize(&shared_root.join(&entry.name)).ok() != Some(resolved) {
            foreign.push(entry.name);
        }
    }
    Ok(foreign)
}

/// Whether the converted `folder` holds nothing the shared folder of
/// `conversion` lacks: only links, each written to the shared skill of its
/// name. The reconcile pass keeps it so, so the links it added or removed
/// since the conversion are no reason to refuse that conversion's Undo.
fn mirrors_shared_folder(
    fs: &dyn ScopeFs,
    folder: &Path,
    conversion: &EventRecord,
) -> Result<bool, CoreError> {
    let Ok(shared) = fs.canonicalize(&payload_path(conversion, "shared_root")?) else {
        return Ok(false);
    };
    if fs.symlink_metadata(folder).map(|facts| facts.kind).ok() != Some(FileKind::Dir) {
        return Ok(false);
    }
    Ok(fs
        .read_dir(folder)
        .map_err(|e| CoreError::io(folder, e))?
        .iter()
        .all(|entry| {
            entry.kind == FileKind::Symlink
                && links_to_shared_skill(fs, folder, &entry.name, &shared)
        }))
}

/// Whether the link `folder/name` is written to point at the skill of the
/// same name in the canonical `shared` folder. Reads the link's text, not
/// where it resolves, so a dangling link to anywhere else never counts.
fn links_to_shared_skill(fs: &dyn ScopeFs, folder: &Path, name: &str, shared: &Path) -> bool {
    let Ok(target) = fs.read_link(&folder.join(name)) else {
        return false;
    };
    link_names_shared_skill(fs, folder, name, shared, &target)
}

fn link_names_shared_skill(
    fs: &dyn ScopeFs,
    folder: &Path,
    name: &str,
    shared: &Path,
    target: &Path,
) -> bool {
    let target = folder.join(target);
    target.file_name() == Some(std::ffi::OsStr::new(name))
        && target
            .parent()
            .and_then(|parent| fs.canonicalize(parent).ok())
            .is_some_and(|parent| parent == shared)
}

fn only_links(fs: &dyn ScopeFs, folder: &Path) -> Result<bool, CoreError> {
    Ok(fs
        .read_dir(folder)
        .map_err(|e| CoreError::io(folder, e))?
        .iter()
        .all(|entry| entry.kind == FileKind::Symlink))
}

/// `target` written relative to `link_dir`, or as given when the two share
/// nothing but the filesystem root (another volume).
pub(crate) fn relative_link_target(fs: &dyn ScopeFs, link_dir: &Path, target: &Path) -> PathBuf {
    let resolve = |dir: &Path| fs.canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let (Some(target_parent), Some(name)) = (target.parent(), target.file_name()) else {
        return target.to_path_buf();
    };
    if !link_dir.is_absolute() || !target.is_absolute() {
        return target.to_path_buf();
    }
    // The staging folder may not exist yet; resolve its parent.
    let from = match (link_dir.parent(), link_dir.file_name()) {
        (Some(parent), Some(leaf)) => resolve(parent).join(leaf),
        _ => resolve(link_dir),
    };
    let to = resolve(target_parent).join(name);
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    if shared < 2 {
        return target.to_path_buf();
    }
    let mut relative = PathBuf::new();
    for _ in shared..from.len() {
        relative.push("..");
    }
    for component in &to[shared..] {
        relative.push(component);
    }
    relative
}

fn recreate_inverse(link: &Path, target: &Path, pre: &str) -> Value {
    json!({
        "op": "recreate_symlink",
        "link": link,
        "target": target,
        "pre_fingerprint": pre,
        "post_fingerprint": Value::Null,
    })
}

fn remove_inverse(link: &Path, pre: &str) -> Value {
    json!({
        "op": "remove_symlink",
        "link": link,
        "pre_fingerprint": pre,
        "post_fingerprint": Value::Null,
    })
}

/// The only Undo and Redo a repair can authorize are the two directions
/// between its recorded link texts (or an empty slot for a removal).
pub(crate) fn repair_inverse(link: &Path, before: Option<&Path>, after: Option<&Path>) -> Value {
    let stamp = |target: Option<&Path>| {
        target.map_or_else(
            || ABSENT.to_owned(),
            |path| crate::events::link_fingerprint(path).bare_hex().to_owned(),
        )
    };
    let mut inverse = match before {
        Some(target) => recreate_inverse(link, target, &stamp(before)),
        None => remove_inverse(link, ABSENT),
    };
    inverse["post_fingerprint"] = Value::String(stamp(after));
    inverse
}

/// Binds a link Undo. A path inside the scope uses [`bind`]. A path whose
/// parent resolves outside the home is bound only when the row recorded that
/// parent and it is still the directory an agent skills folder resolves to.
/// The opened root is that one directory. Acceptance uses the parent of the
/// bound entry, the directory the write will use, so a skills folder that
/// moves while binding cannot send the write to another checkout.
fn bind_link<'a>(
    fs: &'a dyn ScopeFs,
    rt: &Runtime,
    link: &Path,
    inverse: &Value,
) -> Result<(Root<'a>, PathBuf), CoreError> {
    let bound = match bind(fs, &rt.scope, link) {
        Ok(bound) => bound,
        Err(error)
            if error.code == ErrorCode::InvalidRequest
                && error.message.contains("outside the scope") =>
        {
            match bind_recorded_skill_link(fs, rt, link, inverse)? {
                Some(bound) => bound,
                None => return Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    recorded_entry_parent(&bound.1, inverse, link)?;
    Ok(bound)
}

/// The bound entry is the path about to be written. When the row recorded a
/// real parent, that entry's parent must be that directory.
fn recorded_entry_parent(entry: &Path, inverse: &Value, link: &Path) -> Result<(), CoreError> {
    let Some(recorded) = recorded_parent(inverse, link) else {
        return Ok(());
    };
    if entry.parent() == Some(recorded.as_path()) {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::DriftConflict,
        "the skills folder no longer points where this change was recorded",
    )
    .at(link))
}

/// The recorded real parent from an older desktop row, when it is exactly
/// the directory `link`'s agent skills folder currently resolves to.
fn bind_recorded_skill_link<'a>(
    fs: &'a dyn ScopeFs,
    rt: &Runtime,
    link: &Path,
    inverse: &Value,
) -> Result<Option<(Root<'a>, PathBuf)>, CoreError> {
    let Some(recorded) = recorded_parent(inverse, link) else {
        return Ok(None);
    };
    let Some(parent) = link.parent() else {
        return Ok(None);
    };
    let Some(leaf) = link.file_name() else {
        return Ok(None);
    };
    let Some(root) = skill_root_holding(rt, link) else {
        return Ok(None);
    };
    let Ok(relative) = parent.strip_prefix(&root) else {
        return Ok(None);
    };
    if relative
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Ok(None);
    }
    let Ok(canonical_root) = fs.canonicalize(&root) else {
        return Ok(None);
    };
    let home = &rt.scope.home.canonical;
    if resolves_too_wide(&canonical_root, home) {
        return Ok(None);
    }
    let expected = if relative.as_os_str().is_empty() {
        canonical_root
    } else {
        canonical_root.join(relative)
    };
    let live = fs
        .canonicalize(parent)
        .map_err(|error| CoreError::io(parent, error))?;
    if live != expected || resolves_too_wide(&live, home) {
        return Ok(None);
    }
    if recorded != live {
        return Err(CoreError::new(
            ErrorCode::DriftConflict,
            "the skills folder no longer points where this change was recorded",
        )
        .at(link));
    }
    let handle = Root::open(fs, live)
        .map_err(|error| CoreError::new(ErrorCode::Io, error.to_string()).at(link))?;
    let entry = handle
        .confine(Path::new(leaf))
        .map_err(|error| CoreError::new(ErrorCode::InvalidRequest, error.to_string()).at(link))?;
    Ok(Some((handle, entry)))
}

fn recorded_parent(inverse: &Value, link: &Path) -> Option<PathBuf> {
    let path = link.to_str()?;
    inverse
        .get("undo_linked_parents")?
        .get(path)?
        .as_str()
        .map(PathBuf::from)
}

fn carry_recorded_parent(inverse: &Value, link: &Path, mut mirror: Value) -> Value {
    let Some(parent) = recorded_parent(inverse, link) else {
        return mirror;
    };
    let Some(path) = link.to_str() else {
        return mirror;
    };
    if let Some(object) = mirror.as_object_mut() {
        object.insert("undo_linked_parents".into(), json!({ path: parent }));
    }
    mirror
}

/// The longest catalog skills folder, global or in a selected project, that
/// contains `link`.
fn skill_root_holding(rt: &Runtime, link: &Path) -> Option<PathBuf> {
    let mut best: Option<PathBuf> = None;
    for root in crate::ops::skill_folder_paths(rt) {
        if link == root || !link.starts_with(&root) {
            continue;
        }
        let longer = best
            .as_ref()
            .is_none_or(|current| root.components().count() > current.components().count());
        if longer {
            best = Some(root);
        }
    }
    best
}

/// `canonical` would contain the home, or is the filesystem root.
fn resolves_too_wide(canonical: &Path, home: &Path) -> bool {
    canonical.parent().is_none() || (canonical != home && home.starts_with(canonical))
}

/// Binds `path` inside the scope root that holds it, for writes.
pub(crate) fn bind<'a>(
    fs: &'a dyn ScopeFs,
    scope: &NormalizedScope,
    path: &Path,
) -> Result<(Root<'a>, PathBuf), CoreError> {
    let scoped = crate::ports::confine(scope, fs, path)?;
    let root = Root::open(fs, scoped.root().to_owned())
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(path))?;
    let entry = root
        .confine(scoped.in_root())
        .map_err(|e| CoreError::new(ErrorCode::InvalidRequest, e.to_string()).at(path))?;
    Ok((root, entry))
}

pub(crate) fn read_link_entry(fs: &dyn ScopeFs, path: &Path) -> Result<PathBuf, CoreError> {
    let facts = fs
        .symlink_metadata(path)
        .map_err(|e| CoreError::io(path, e))?;
    if facts.kind != FileKind::Symlink {
        return Err(invalid(format!("{} is not a link", path.display())).at(path));
    }
    fs.read_link(path).map_err(|e| CoreError::io(path, e))
}

pub(crate) fn fingerprint(fs: &dyn ScopeFs, path: &Path) -> Result<String, CoreError> {
    Ok(crate::events::fingerprint_path(fs, path)?
        .map_or_else(|| ABSENT.to_owned(), |f| f.bare_hex().to_owned()))
}

pub(crate) fn is_absent(fs: &dyn ScopeFs, path: &Path) -> bool {
    fs.symlink_metadata(path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

pub(crate) fn payload_path(event: &EventRecord, key: &str) -> Result<PathBuf, CoreError> {
    event.payload[key]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| ambiguous(&format!("has no {key}")))
}

pub(crate) fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidRequest, message)
}

pub(crate) fn ambiguous(what: &str) -> CoreError {
    CoreError::new(
        ErrorCode::DriftConflict,
        format!("The interrupted change {what}; its files were left as they are"),
    )
}

pub(crate) fn is_crash(error: &CoreError) -> bool {
    error.message.starts_with(INJECTED_CRASH)
}
