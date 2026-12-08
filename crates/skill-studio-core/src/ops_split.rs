//! `split`: replaces one Universal skill folder with a real copy in each
//! chosen harness's own skills folder.
//!
//! Harnesses the caller does not choose lose the skill: the Universal folder
//! and every per-skill link into it go away. Codex's config turns a skill off
//! by path, so a Codex copy of a skill it had off is on again: the op writes
//! no harness config. It never
//! touches `.skill-lock.json`, so `npx skills update` keeps pointing at a
//! Universal copy that no longer exists. Each copy gets a `copies` registry
//! row, which `ops::update_split_copies` reads to refresh them.

use std::path::{Path, PathBuf};

use crate::dto::{SplitCopy, SplitOutcome, SplitRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventStatus};
use crate::identity::{AgentId, BackingRelationship, RootKind, RootScope};
use crate::ops::Operation;
use crate::ports::{FileKind, MutationSession, OpContext, Runtime, ScopeFs};

/// The line every surface shows after a split.
pub const SPLIT_UPDATE_NOTE: &str =
    "npx skills update only updates the Universal copy. Skill Studio updates unedited copies from the same source. Undo updates from Activity. Copies from another source stay unchanged and keep Update available.";

/// The skills folder `harness` reads in `scope`, or `None` for a harness
/// `split` does not write to.
///
/// Global roots follow the scope's own overrides where the core has one
/// (`codex_home`, `opencode_config_root`). Claude Code and Grok Build use
/// the home default: the core reads no environment variable, and neither
/// `CLAUDE_CONFIG_DIR` nor `GROK_HOME` reaches it through the scope.
pub fn split_target_root(rt: &Runtime, scope: &RootScope, harness: &AgentId) -> Option<PathBuf> {
    let agent = crate::harness::registered_harness(harness.as_str())
        .filter(|row| row.supports_install())?
        .agent;
    Some(match scope {
        RootScope::Global => rt.scope.global_root_path(Path::new(agent.global_path())),
        RootScope::Project(project) => project.0.join(agent.project_path()),
    })
}

/// Splits a Universal deployment into one real copy per chosen harness.
///
/// Preconditions, all checked before the first write: exclusive lease; the
/// deployment resolves exactly once, lives at the Universal root, and holds
/// its own bytes (so parked, plugin, and link deployments are refused);
/// `harnesses` is non-empty and names only harnesses `split` can write to;
/// no chosen harness reads its skills folder through a whole-folder link
/// into the Universal root; and nothing but a link into this Universal
/// folder already sits at a copy's destination.
///
/// Sequence: back up the Universal folder, record the journal row, remove
/// every link into the folder, write each copy, then move the Universal
/// folder into the Universal root's quarantine (pruned by the same caps as
/// `remove`'s). Undo (`restore_event`) writes the Universal folder back from
/// the backup, removes the copies, and recreates the links.
pub fn split(rt: &Runtime, ctx: &OpContext, req: &SplitRequest) -> Result<SplitOutcome, CoreError> {
    rt.run(Operation::Split, ctx, || {
        split_body(rt, ctx, req, None).map(|(outcome, _)| outcome)
    })
}

/// The second half of `turn_off_for_agent`: runs inside the split's session,
/// after the copies are written and before the split row finishes, so the
/// split and the park are one lease and one journal row.
pub(crate) struct AgentOffHook<'a> {
    pub agent: &'a AgentId,
    /// Parks the agent's new copy and returns where it went. An `Err` rolls
    /// the whole split back. Receives the plan built under the lease.
    pub park: &'a ParkHook<'a>,
}

type ParkHook<'a> = dyn Fn(
        &Runtime,
        &OpContext,
        &mut MutationSession,
        &crate::identity::EventId,
        &crate::ops_agent_off::Plan,
    ) -> Result<crate::ops::ParkedCopy, CoreError>
    + 'a;

/// [`split`]'s body, for `turn_off_for_agent` too: the second value is where
/// the hook parked the agent's copy.
pub(crate) fn split_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SplitRequest,
    agent_off: Option<&AgentOffHook<'_>>,
) -> Result<(SplitOutcome, Option<PathBuf>), CoreError> {
    ctx.checkpoint()?;
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let step_start = clock.monotonic();
    let session = MutationSession::begin_for_deployment(rt, ctx, &req.deployment_id);
    ctx.take_timing();
    let mut session = session?;

    let deployment = session.resolve_exact(&req.deployment_id)?.clone();
    if deployment.root.kind != RootKind::Universal {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "only a Universal skill can be split; parked, plugin, and per-agent skills cannot",
        )
        .at(&deployment.path));
    }
    if deployment.backing != BackingRelationship::Canonical {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "only the Universal folder itself can be split, not a link to it",
        )
        .at(&deployment.path));
    }
    let skill = crate::ops::resolve_skill(&session.fresh, &deployment.id)?.clone();
    let agent_off_plan = if let Some(hook) = agent_off {
        Some(crate::ops_agent_off::plan_under_lease(
            rt,
            &session.fresh,
            &req.deployment_id,
            hook.agent,
        )?)
    } else {
        None
    };
    // Empty harnesses mean "every agent that still loads this skill after
    // session-start reconcile": MCP auto-split uses that so a Claude Code
    // link this begin just added is not dropped, and a denied reader is not
    // given a copy. A non-empty list is the caller's explicit choice
    // (CLI `split --harness`).
    let mut harnesses: Vec<AgentId> = Vec::new();
    if let Some(plan) = &agent_off_plan {
        harnesses.clone_from(&plan.harnesses);
    } else if req.harnesses.is_empty() {
        harnesses = crate::ops_agent_off::enabled_readers(rt, &skill, &deployment);
    } else {
        for harness in &req.harnesses {
            if !harnesses.contains(harness) {
                harnesses.push(harness.clone());
            }
        }
    }
    if harnesses.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "pick at least one agent to keep the skill; to drop it everywhere, use remove",
        ));
    }

    let fs = rt.ports.fs.as_ref();
    let registry_path = crate::ops_install::registry_path(&rt.scope.home.lexical);
    let registry_before = if let Some(hook) = agent_off {
        crate::ops_agent_off::refuse_shared_agent_roots(rt, &deployment.root.scope, hook.agent)?;
        match fs.read_capped(&registry_path, 8 * 1024 * 1024) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(CoreError::io(&registry_path, e)),
        }
    } else {
        None
    };
    let universal_root = deployment
        .path
        .parent()
        .ok_or_else(|| {
            CoreError::new(ErrorCode::Io, "a Universal folder copy path has no parent")
                .at(&deployment.path)
        })?
        .to_path_buf();
    let canonical_universal_root = fs
        .canonicalize(&universal_root)
        .map_err(|e| CoreError::io(&universal_root, e))?;
    let canonical_skill = fs
        .canonicalize(&deployment.path)
        .map_err(|e| CoreError::io(&deployment.path, e))?;

    let mut links: Vec<PathBuf> = crate::ops::find_all_links(&skill, &deployment.path, fs)
        .into_iter()
        .map(|d| d.path.clone())
        .collect();

    let mut copies: Vec<SplitCopy> = Vec::new();
    for harness in &harnesses {
        let root = split_target_root(rt, &deployment.root.scope, harness).ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidRequest,
                format!("split cannot write a copy for `{}`", harness.as_str()),
            )
        })?;
        refuse_whole_folder_link(fs, harness, &root, &canonical_universal_root)?;
        let target = root.join(&skill.name.0);
        if let Ok(facts) = fs.symlink_metadata(&target) {
            let links_here = facts.kind == FileKind::Symlink
                && fs.canonicalize(&target).ok().as_deref() == Some(canonical_skill.as_path());
            if !links_here {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "{} already exists and is not a link to this Universal skill; move or remove it first",
                        target.display()
                    ),
                )
                .at(&target));
            }
            if !links.contains(&target) {
                links.push(target.clone());
            }
        }
        copies.push(SplitCopy {
            harness: harness.clone(),
            path: target,
        });
    }

    // The copies are written from the backup, which cannot carry a link.
    if let Some(nested) = find_nested_symlink(fs, &deployment.path) {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "{} is a link inside the skill folder; split copies only regular files, so replace the link with a file first",
                nested.display()
            ),
        )
        .at(&nested));
    }

    let link_targets: Vec<(PathBuf, PathBuf)> = links
        .iter()
        .filter_map(|link| fs.read_link(link).ok().map(|target| (link.clone(), target)))
        .collect();
    let scoped_links = links
        .iter()
        .map(|link| crate::ports::confine(&rt.scope, fs, link))
        .collect::<Result<Vec<_>, _>>()?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let step_start = clock.monotonic();
    let scope_label = crate::ops::scope_label(&deployment.root.scope).to_string();
    let project_path = match &deployment.root.scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.clone()),
    };
    let quarantine_dir = universal_root.join(crate::doctor::QUARANTINE_DIR_NAME);
    let id = rt.ports.ids.next_event_id();
    let quarantine_target = quarantine_dir.join(format!("{}-{}", skill.name.0, id.0));

    let manifest =
        session
            .store
            .backup_paths(&session.guard, &id, std::slice::from_ref(&deployment.path))?;
    let backup_entry = manifest.entries.first().ok_or_else(|| {
        CoreError::new(ErrorCode::Io, "the backup manifest has no entry").at(&deployment.path)
    })?;
    let pre_fingerprint = backup_entry.fingerprint.clone().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Io,
            "the Universal folder vanished before its backup",
        )
        .at(&deployment.path)
    })?;
    let files = session
        .store
        .read_backup_files(&manifest.backup_dir, &backup_entry.relative)?;
    // Recorded before the write as the Universal folder's own fingerprint,
    // then replaced by each copy's real one once it is written (a copy has
    // no empty folders, so the two can differ). Undo compares against it to
    // see whether a copy was edited after the split.
    let copy_fingerprints: Vec<(PathBuf, crate::identity::Fingerprint)> = copies
        .iter()
        .map(|copy| (copy.path.clone(), pre_fingerprint.clone()))
        .collect();
    let inverse = crate::events::with_remove_copies(
        crate::events::restore_backup_inverse_with_links(
            &deployment.path,
            Some(&pre_fingerprint),
            None,
            &link_targets,
        ),
        &copy_fingerprints,
    );

    let mut payload = serde_json::json!({
        "deployment_id": deployment.id.as_str(),
        "from": deployment.path,
        "to": quarantine_target,
        "copies": copies,
        "links": links,
    });
    // Written with the row, before any copy exists, so a crash between the
    // split and the park still shows the row as one agent's turn-off.
    if let Some(hook) = agent_off {
        payload["agent_off"] = serde_json::json!({ "agent": hook.agent.as_str() });
    }
    let draft = EventDraft {
        kind: EventKind::Split,
        skill: skill.name.clone(),
        harness: agent_off.map(|hook| hook.agent.clone()),
        scope: Some(scope_label),
        project_path,
        payload,
        inverse: Some(inverse),
        backup_dir: Some(manifest.backup_dir.clone()),
    };
    session.store.record(&session.guard, &id, &draft)?;

    let write_result = write_split(
        rt,
        &session,
        fs,
        &SplitWrites {
            links: &links,
            scoped_links: &scoped_links,
            copies: &copies,
            files: &files,
            universal: &deployment.path,
            quarantine_dir: &quarantine_dir,
            quarantine_target: &quarantine_target,
        },
    );
    if let Err(e) = write_result {
        roll_back_split(rt, &session, fs, &copies, &link_targets);
        let _ = session
            .store
            .finish(&session.guard, &id, EventStatus::Failed, None);
        return Err(e);
    }
    let written: Vec<(PathBuf, crate::identity::Fingerprint)> = copies
        .iter()
        .filter_map(|copy| {
            crate::events::fingerprint_path(fs, &copy.path)
                .ok()
                .flatten()
                .map(|fingerprint| (copy.path.clone(), fingerprint))
        })
        .collect();
    let patch = crate::events::with_remove_copies(serde_json::json!({}), &written);
    let _ = session.store.patch_inverse(&session.guard, &id, patch);
    let parked_path = match (agent_off, agent_off_plan.as_ref()) {
        (Some(hook), Some(plan)) => match (hook.park)(rt, ctx, &mut session, &id, plan) {
            Ok(path) => Some(path),
            Err(e) => {
                let back =
                    put_universal_back(rt, &session, fs, &quarantine_target, &deployment.path);
                roll_back_split(rt, &session, fs, &copies, &link_targets);
                // Only a row whose folder is back is closed to Undo; if the
                // folder is stuck in quarantine, Undo on the row can still
                // recover it.
                let e = match back {
                    Ok(()) => {
                        let _ = session.store.patch_payload(
                            &session.guard,
                            &id,
                            serde_json::json!({ crate::events::ROLLED_BACK_PAYLOAD_KEY: true }),
                        );
                        e
                    }
                    Err(back) => CoreError::new(
                        e.code,
                        format!(
                            "{}; the skill is still in {}: {}",
                            e.message,
                            quarantine_target.display(),
                            back.message
                        ),
                    ),
                };
                let _ = session
                    .store
                    .finish(&session.guard, &id, EventStatus::Failed, None);
                return Err(e);
            }
        },
        _ => None,
    };
    // The parked copy has left its folder, so it gets no registry row.
    let registered: Vec<SplitCopy> = copies
        .iter()
        .filter(|copy| agent_off.is_none_or(|hook| &copy.harness != hook.agent))
        .cloned()
        .collect();
    let finalize = record_split_copies(
        rt,
        ctx,
        &session,
        fs,
        &deployment.root.scope,
        &skill.name,
        &registered,
    )
    .and_then(|()| {
        session
            .store
            .finish(&session.guard, &id, EventStatus::Done, None)
    });
    if let Err(error) = finalize {
        if let (Some(hook), Some(parked)) = (agent_off, parked_path.as_ref()) {
            let rollback = rollback_agent_off(
                rt,
                &mut session,
                &AgentOffRollback {
                    agent: hook.agent,
                    parked,
                    copies: &copies,
                    links: &link_targets,
                    universal: &deployment.path,
                    quarantined: &quarantine_target,
                    fingerprint: &pre_fingerprint,
                    registry_path: &registry_path,
                    registry_before: registry_before.as_deref(),
                },
            );
            let _ = session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, None);
            let message = match rollback {
                Ok(()) => {
                    let _ = session.store.patch_payload(
                        &session.guard,
                        &id,
                        serde_json::json!({ crate::events::ROLLED_BACK_PAYLOAD_KEY: true }),
                    );
                    format!(
                        "{}; all file changes rolled back (event {})",
                        error.message, id.0
                    )
                }
                Err(rollback) => format!(
                    "{}; rollback incomplete for event {}: {}; backup at {}, parked copy at {}",
                    error.message,
                    id.0,
                    rollback.message,
                    quarantine_target.display(),
                    parked.parked_dir.display()
                ),
            };
            return Err(CoreError::new(error.code, message));
        }
        return Err(error);
    }
    crate::ops_remove::prune_quarantine(rt, &mut session, fs, &quarantine_dir, &skill.name);
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "split", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "split",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok((
        SplitOutcome {
            event_id: id,
            deployment_id: deployment.id,
            skill: skill.name,
            copies,
            removed_links: links,
            quarantine_path: quarantine_target,
            update_note: SPLIT_UPDATE_NOTE.to_string(),
        },
        parked_path.map(|parked| parked.parked_dir),
    ))
}

struct AgentOffRollback<'a> {
    agent: &'a AgentId,
    parked: &'a crate::ops::ParkedCopy,
    copies: &'a [SplitCopy],
    links: &'a [(PathBuf, PathBuf)],
    universal: &'a Path,
    quarantined: &'a Path,
    fingerprint: &'a crate::identity::Fingerprint,
    registry_path: &'a Path,
    registry_before: Option<&'a [u8]>,
}

fn rollback_agent_off(
    rt: &Runtime,
    session: &mut MutationSession,
    state: &AgentOffRollback<'_>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let slot = state
        .copies
        .iter()
        .find(|copy| &copy.harness == state.agent)
        .ok_or_else(|| CoreError::new(ErrorCode::Io, "parked agent has no split destination"))?;
    crate::park_move::move_dir(rt, session, &state.parked.parked_dir, &slot.path)?;
    if let Some(note) = &state.parked.origin_note {
        let scoped = crate::ports::confine(&rt.scope, fs, note)?;
        fs.remove_file(&session.guard, &scoped)
            .map_err(|e| CoreError::io(note, e))?;
    }
    put_universal_back(rt, session, fs, state.quarantined, state.universal)?;
    roll_back_split(rt, session, fs, state.copies, state.links);
    if crate::events::fingerprint_path(fs, state.universal)?.as_ref() != Some(state.fingerprint) {
        return Err(
            CoreError::new(ErrorCode::Io, "shared skill was not restored").at(state.universal),
        );
    }
    for copy in state.copies {
        if fs
            .symlink_metadata(&copy.path)
            .is_ok_and(|facts| facts.kind != FileKind::Symlink)
        {
            return Err(CoreError::new(ErrorCode::Io, "split copy remains").at(&copy.path));
        }
    }
    for (link, target) in state.links {
        if fs.read_link(link).ok().as_ref() != Some(target) {
            return Err(CoreError::new(ErrorCode::Io, "original link was not restored").at(link));
        }
    }
    let registry = crate::ports::confine(&rt.scope, fs, state.registry_path)?;
    match state.registry_before {
        Some(bytes) => fs.write_atomic(&session.guard, &registry, bytes),
        None => match fs.remove_file(&session.guard, &registry) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
    }
    .map_err(|e| CoreError::io(state.registry_path, e))?;
    session.store.patch_payload(
        &session.guard,
        &state.parked.event_id,
        serde_json::json!({ crate::events::ROLLED_BACK_PAYLOAD_KEY: true }),
    )
}

/// Moves the quarantined Universal folder back to its place, after a failed
/// park step that ran once `write_split` had already emptied it.
fn put_universal_back(
    rt: &Runtime,
    session: &MutationSession,
    fs: &dyn ScopeFs,
    quarantined: &Path,
    universal: &Path,
) -> Result<(), CoreError> {
    let scoped_from = crate::ports::confine(&rt.scope, fs, quarantined)?;
    let scoped_to = crate::ports::confine(&rt.scope, fs, universal)?;
    fs.rename(&session.guard, &scoped_from, &scoped_to)
        .map_err(|e| CoreError::io(universal, e))
}

/// Records each copy in the home registry's `copies` map, the same row
/// `install` writes for a per-harness copy, so `ops::update_split_copies`
/// can find every copy of the skill later.
fn record_split_copies(
    rt: &Runtime,
    ctx: &OpContext,
    session: &MutationSession,
    fs: &dyn ScopeFs,
    scope: &RootScope,
    skill: &crate::identity::SkillName,
    copies: &[SplitCopy],
) -> Result<(), CoreError> {
    let home = &rt.scope.home.lexical;
    let mut document = crate::ops_install::read_registry_document(fs, home)?;
    // The lock row's source says which upstream these copies came from, so a
    // later update only touches copies of that same source, never a
    // same-name copy installed from somewhere else.
    let split_source = match scope {
        RootScope::Global => {
            crate::lock_file::read_lock_file(fs, &crate::lock_file::lock_file_path(home))
                .ok()
                .and_then(|lock| lock.skills.get(&skill.0).map(|entry| entry.source.clone()))
        }
        RootScope::Project(_) => None,
    };
    for copy in copies {
        let (id, _) = crate::ops_install::record_copy(
            fs,
            ctx,
            &mut document,
            scope,
            skill,
            &copy.path,
            Some(&copy.harness),
        )?;
        if let Some(source) = &split_source {
            if let Some(row) = document
                .get_mut("copies")
                .and_then(|copies| copies.get_mut(&id))
            {
                row["split_source"] = serde_json::Value::String(source.clone());
            }
        }
    }
    crate::ops_install::write_registry_document(&session.guard, fs, home, document)
}

/// Refuses a harness whose skills folder is itself a link into the
/// Universal root: its copy would land inside the folder being split.
pub(crate) fn refuse_whole_folder_link(
    fs: &dyn ScopeFs,
    harness: &AgentId,
    root: &Path,
    canonical_universal_root: &Path,
) -> Result<(), CoreError> {
    if is_whole_folder_link(fs, root, canonical_universal_root) {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "{} is a link to the Universal folder, so {} has no folder of its own to copy into. \
                 Use \"Convert to per-skill links…\" first. Note: `dotagents sync` may undo that \
                 conversion, because it moves a real skills folder back into .agents/skills.",
                root.display(),
                harness.as_str()
            ),
        )
        .at(root));
    }
    Ok(())
}

/// Whether the skills folder `root` resolves into the Universal root.
pub(crate) fn is_whole_folder_link(
    fs: &dyn ScopeFs,
    root: &Path,
    canonical_universal_root: &Path,
) -> bool {
    fs.canonicalize(root)
        .is_ok_and(|canonical_root| canonical_root.starts_with(canonical_universal_root))
}

struct SplitWrites<'a> {
    links: &'a [PathBuf],
    scoped_links: &'a [crate::ports::ScopedPath],
    copies: &'a [SplitCopy],
    files: &'a [crate::fsops::StageFile],
    universal: &'a Path,
    quarantine_dir: &'a Path,
    quarantine_target: &'a Path,
}

/// Links come down first: a Claude Code copy lands where its link was.
fn write_split(
    rt: &Runtime,
    session: &MutationSession,
    fs: &dyn ScopeFs,
    writes: &SplitWrites<'_>,
) -> Result<(), CoreError> {
    for (link, scoped_link) in writes.links.iter().zip(writes.scoped_links) {
        fs.remove_file(&session.guard, scoped_link)
            .map_err(|e| CoreError::io(link, e))?;
    }
    for copy in writes.copies {
        let root = copy.path.parent().unwrap_or(&copy.path);
        crate::ops::ensure_dir_all(rt, session, fs, root)?;
        crate::ops::restore_write_dir(rt, &session.guard, &copy.path, writes.files)?;
    }
    crate::ops::ensure_dir_all(rt, session, fs, writes.quarantine_dir)?;
    let scoped_from = crate::ports::confine(&rt.scope, fs, writes.universal)?;
    let scoped_to = crate::ports::confine(&rt.scope, fs, writes.quarantine_target)?;
    fs.rename(&session.guard, &scoped_from, &scoped_to)
        .map_err(|e| CoreError::io(writes.universal, e))
}

/// Undoes a split that failed part-way, best-effort: the caller still
/// returns the original error. A copy folder is new (its place held at most
/// a link), so any real folder there is ours to remove.
fn roll_back_split(
    rt: &Runtime,
    session: &MutationSession,
    fs: &dyn ScopeFs,
    copies: &[SplitCopy],
    link_targets: &[(PathBuf, PathBuf)],
) {
    for copy in copies {
        if fs
            .symlink_metadata(&copy.path)
            .is_ok_and(|facts| facts.kind == FileKind::Dir)
        {
            crate::ops_remove::remove_tree_best_effort(fs, &copy.path);
        }
    }
    for (link, target) in link_targets {
        if fs.symlink_metadata(link).is_err() {
            let _ = crate::ops::recreate_link(rt, &session.guard, link, target);
        }
    }
}

fn find_nested_symlink(fs: &dyn ScopeFs, dir: &Path) -> Option<PathBuf> {
    for entry in fs.read_dir(dir).ok()? {
        let child = dir.join(&entry.name);
        match entry.kind {
            FileKind::Symlink => return Some(child),
            FileKind::Dir => {
                if let Some(found) = find_nested_symlink(fs, &child) {
                    return Some(found);
                }
            }
            FileKind::File | FileKind::Other => {}
        }
    }
    None
}
