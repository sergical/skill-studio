//! `ops::install`: puts one skill on disk by [`InstallMethod::Copy`],
//! `Dotagents`, or `SkillsSh`, all through one write path.
//!
//! Every method takes the per-scope exclusive lease
//! ([`crate::ports::MutationSession::begin`]), which sweeps
//! [`journal_root`]'s `Copy` staging journal for a previous crash's stray
//! plan before returning - see that function's doc. `install` then records
//! an `install` journal row - the destination's backup (normally "absent",
//! see `docs/flows.md`) and the inverse that
//! undoes a completed install - before the first byte moves. `Copy` stages
//! its folder beside the destination and swaps it into place
//! through [`crate::fsops`], journaled through [`journal_root`]'s
//! `FsJournal`. Dotagents Add runs in a temporary home. Only the
//! requested skill and its entries are published. Skills.sh writes directly.
//!
//! Trust: a `Dotagents` install's identity is always derived from `req.source`
//! itself (never the caller's own `trust_identity`, which a caller could
//! otherwise omit to skip the gate) - it must already be trusted (recorded
//! by an earlier confirmed install) or the call must itself set
//! `trust_confirmed`; otherwise nothing is written and
//! [`InstallOutcome::NeedsTrust`] is returned. `Copy` and `SkillsSh` still
//! honor an explicit `req.trust_identity` the same way, for a caller that
//! wants the gate on a source of its own. Ported from the desktop's
//! `skill_trust_policy.rs`, minus its `WriteLeaseGuard`-specific entry
//! points (this op always already holds the exclusive lease itself).
//!
//! Linking: `req.harnesses` is the `skills` CLI's `--agent` set, and
//! [`crate::install_targets`] turns it into the folders to write - the
//! shared copy, a relative link or a real copy per harness with its own
//! folder, and a reported skip. The native `Copy` method writes that plan
//! itself; `SkillsSh` passes the same set to the CLI and then makes any
//! link the CLI left out. `Dotagents` ignores the set except for its links.
//!
//! Preferences: `install` (when `save_as_preference`) and
//! [`install_preferences`] read and write `preferred_method`/
//! `preferred_harnesses` in `<scope>/.agents/skill-studio.json`, merged in
//! alongside whatever other top-level keys that document already carries -
//! `serde_json`'s `preserve_order` feature and `Map::shift_remove` (never
//! `Map::remove`) keep every other untouched key's own position stable
//! across a write. The shared registry writer owns the version check and
//! the atomic replacement for CLI, MCP and desktop changes.

pub(crate) mod dotagents;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use regex::Regex;

use crate::dto::{
    InstallFile, InstallHarnessResult, InstallMethod, InstallOutcome, InstallPreferences,
    InstallRequest,
};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventRecord, EventStatus};
use crate::fsops::{self, Root};
use crate::identity::EventId;
use crate::identity::{
    AgentFolder, AgentId, LifecycleOwnerKind, RootScope, SkillDestination, SkillName,
};
use crate::install_targets::{self, InstallPlan, StepAction};
use crate::journal::{FsJournal, PlanWriter};
use crate::lock_file::{read_lock_entry_value, LockRowUndo};
use crate::ops::Operation;
use crate::ops_install_cli::{
    install_via_cli, install_via_cli_batch, may_be_a_website, validate_cli_install, CliTarget,
};
use crate::ports::{
    self, ExclusiveGuard, FileKind, MutationSession, OpContext, PlanStatus, Runtime, ScopeFs,
};
use crate::reported_sources::refuse_reported;

/// `<home>/.agents/skill-studio-journal` - the [`FsJournal`] root
/// [`crate::ports::MutationSession::begin`] reconciles for every op, and the
/// root `install_copy` stages/swaps `Copy`'s writes through. Distinct from
/// `.agents/skills` (the universal root itself) so a journal plan directory
/// never looks like an installed skill to `scan`.
///
/// Always rooted under the scope *home*, not a project: a `FsJournal` root
/// is only bookkeeping for the stage/swap primitive, not where its writes
/// land (that's `universal_root`, passed separately to `PlanWriter::begin`),
/// so one home-rooted journal lets `begin` sweep it on every call regardless
/// of which scope - home or a project - the op in progress targets.
pub(crate) fn journal_root(home: &Path) -> PathBuf {
    home.join(".agents").join("skill-studio-journal")
}

/// Brings up `<home>/.agents` and [`journal_root`] - always rooted at the
/// scope home (see `journal_root`'s own doc), so a project-scope install
/// must create this even though its own `targets.universal_root` never
/// reaches the home tree. `confine`'s own canonicalize needs its immediate
/// parent to already exist, so this brings `<home>/.agents` up first, one
/// level at a time, before confining the journal root itself.
pub(crate) fn ensure_journal_root(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
) -> Result<(), CoreError> {
    let home_agents_dir = rt.scope.home.lexical.join(".agents");
    let scoped_home_agents_dir = ports::confine(&rt.scope, fs, &home_agents_dir)?;
    fs.create_dir_all(guard, &scoped_home_agents_dir)
        .map_err(|e| CoreError::io(&home_agents_dir, e))?;
    let root = journal_root(&rt.scope.home.lexical);
    let scoped_journal_root = ports::confine(&rt.scope, fs, &root)?;
    fs.create_dir_all(guard, &scoped_journal_root)
        .map_err(|e| CoreError::io(&root, e))
}

pub(crate) use crate::registry::skill_registry_path as registry_path;

pub(crate) fn scope_root(rt: &Runtime, scope: &RootScope) -> PathBuf {
    match scope {
        RootScope::Global => rt.scope.home.lexical.clone(),
        RootScope::Project(project) => project.0.clone(),
    }
}

pub(crate) use crate::registry::{
    read_skill_registry as read_registry_document,
    write_skill_registry_locked as write_registry_document,
};

/// Normalizes a `trust_identity` for lookup/storage: trims whitespace, drops
/// a leading `git:` protocol tag (a `Dotagents` git-URL source's
/// `req.source` carries one - `skill_add.rs`'s `format!("git:{url}")` - but
/// the desktop's own stored identity never does, per
/// `normalize_git_url_identity`), drops a trailing `/` and `.git`, lowercases.
/// Mirrors the desktop's `skill_trust_policy::normalize_dotagents_source_identity`/
/// `normalize_git_url_identity` byte-for-byte, minus the multi-line/empty
/// rejection (an empty identity is never gated by this op) - a source
/// already trusted through the desktop must not re-prompt here (R8).
fn normalize_identity(identity: &str) -> String {
    identity
        .trim()
        .strip_prefix("git:")
        .unwrap_or_else(|| identity.trim())
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_ascii_lowercase()
}

/// True when `identity` is already recorded as trusted in the registry
/// document's `trusted_dotagents_sources` array - the same key the
/// desktop's `ForkRegistry.trusted_dotagents_sources` reads and writes.
fn is_trusted(document: &serde_json::Map<String, serde_json::Value>, identity: &str) -> bool {
    document
        .get("trusted_dotagents_sources")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(identity)))
}

/// Adds `identity` to the registry document's `trusted_dotagents_sources`
/// array, deduplicated, preserving every other key already in `document`.
fn record_trusted(document: &mut serde_json::Map<String, serde_json::Value>, identity: &str) {
    let mut list: Vec<String> = document
        .get("trusted_dotagents_sources")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if !list.iter().any(|s| s == identity) {
        list.push(identity.to_string());
    }
    document.insert(
        "trusted_dotagents_sources".to_string(),
        serde_json::Value::Array(list.into_iter().map(serde_json::Value::String).collect()),
    );
}

pub(crate) fn method_wire_name(method: InstallMethod) -> &'static str {
    match method {
        InstallMethod::Copy => "copy",
        InstallMethod::Dotagents => "dotagents",
        InstallMethod::SkillsSh => "skills_sh",
    }
}

fn method_from_wire_name(name: &str) -> Option<InstallMethod> {
    match name {
        "copy" => Some(InstallMethod::Copy),
        "dotagents" => Some(InstallMethod::Dotagents),
        "skills_sh" => Some(InstallMethod::SkillsSh),
        _ => None,
    }
}

/// Builds the same `dep:v1/{scope}/{slot}/{destination}/{name}/{project}/
/// {lexical-entry}` id the desktop's `skill_deployment::deployment_id` does,
/// via `ops::deployment_id`, for one real folder a `Copy` install wrote:
/// the shared copy (`Universal`, slot `universal`) or a harness's own copy
/// (`PerHarness`, slot the key of the folder that holds it).
pub(crate) fn copy_deployment_id(
    scope: &RootScope,
    skill: &SkillName,
    path: &Path,
    destination: SkillDestination,
    slot: &str,
) -> String {
    let scope_label = crate::ops::scope_label(scope);
    let project_path = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.to_string_lossy()),
    };
    crate::ops::deployment_id(
        &skill.0,
        scope_label,
        destination,
        slot,
        project_path.as_deref(),
        path,
    )
    .as_str()
    .to_string()
}

/// Reads `preferred_method`/`preferred_harnesses` from the scope's
/// registry document. Falls back to an environment default - `SkillsSh`
/// when `npx` resolves on `PATH` (through [`crate::ports::Ports::tools`]),
/// `Copy` otherwise - and no pre-selected harnesses, when nothing has been
/// saved yet. Ported from the desktop's `add_method_defaults.rs`, reduced
/// to the one fact `install`'s method default actually needs: whether the
/// CLIs this build's `Dotagents`/`SkillsSh` methods shell out to
/// (`npx ...`) can run at all.
pub fn install_preferences(
    rt: &Runtime,
    ctx: &OpContext,
    scope: &RootScope,
) -> Result<InstallPreferences, CoreError> {
    rt.run(Operation::InstallPreferences, ctx, || {
        install_preferences_body(rt, scope)
    })
}

fn install_preferences_body(
    rt: &Runtime,
    scope: &RootScope,
) -> Result<InstallPreferences, CoreError> {
    let root = scope_root(rt, scope);
    let fs = rt.ports.fs.as_ref();
    let document = read_registry_document(fs, &root)?;
    let method = document
        .get("preferred_method")
        .and_then(serde_json::Value::as_str)
        .and_then(method_from_wire_name);
    let harnesses = document
        .get("preferred_harnesses")
        .and_then(|v| serde_json::from_value::<Vec<AgentId>>(v.clone()).ok())
        .map(|ids| crate::install_targets::without_repeats(&ids));
    if let (Some(method), Some(harnesses)) = (method, harnesses) {
        return Ok(InstallPreferences {
            method,
            harnesses,
            saved: true,
        });
    }
    Ok(InstallPreferences {
        method: if crate::install_tools::node_on_path(rt) {
            InstallMethod::SkillsSh
        } else {
            InstallMethod::Copy
        },
        harnesses: Vec::new(),
        saved: false,
    })
}

/// Installs one skill by `req.method` for `req.harnesses`, under the
/// exclusive lease over `req.scope`'s root - see the module doc for the
/// write shape each method takes, and [`crate::install_targets`] for where
/// each harness's copy or link goes.
pub fn install(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallRequest,
) -> Result<InstallOutcome, CoreError> {
    rt.run(Operation::Install, ctx, || {
        install_body(rt, ctx, req, false)
    })
}

/// Installs several skills, results in request order. Each group of
/// `SkillsSh` requests that share a source, scope, agents, link mode and
/// trust fields runs one `npx skills add` with a `--skill` per skill, so the
/// source is fetched once (#687). The group holds one lease and records one
/// journal row per skill, so each skill keeps its own undo. Every other
/// request, a website's skills ([`may_be_a_website`]) and a group of one go
/// through [`install`].
pub fn install_batch(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[InstallRequest],
) -> Vec<Result<InstallOutcome, CoreError>> {
    let mut results: Vec<Option<Result<InstallOutcome, CoreError>>> =
        requests.iter().map(|_| None).collect();
    for group in batch_groups(requests) {
        if let [only] = group.as_slice() {
            results[*only] = Some(install(rt, ctx, &requests[*only]));
            continue;
        }
        let batch: Vec<&InstallRequest> = group.iter().map(|&i| &requests[i]).collect();
        match rt.run(Operation::Install, ctx, || install_group(rt, ctx, &batch)) {
            Ok(outcomes) => {
                for (&i, outcome) in group.iter().zip(outcomes) {
                    results[i] = Some(outcome);
                }
            }
            Err(e) => {
                for &i in &group {
                    results[i] = Some(Err(e.for_each_item()));
                }
            }
        }
    }
    results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                Err(CoreError::new(
                    ErrorCode::Incomplete,
                    "install_batch left a request without a result",
                ))
            })
        })
        .collect()
}

/// Request indexes grouped for [`install_batch`]: requests that can share
/// one CLI call, each other request alone.
fn batch_groups(requests: &[InstallRequest]) -> Vec<Vec<usize>> {
    let batchable = |req: &InstallRequest| {
        req.method == InstallMethod::SkillsSh
            && req
                .source
                .as_deref()
                .is_some_and(|source| !may_be_a_website(source))
            && req.destination == SkillDestination::Universal
            && req.files.is_empty()
    };
    let same_call = |a: &InstallRequest, b: &InstallRequest| {
        a.source == b.source
            && a.scope == b.scope
            && a.harnesses == b.harnesses
            && a.link_mode == b.link_mode
            && a.trust_identity == b.trust_identity
            && a.trust_confirmed == b.trust_confirmed
            && a.allow_reported_source == b.allow_reported_source
            && a.save_as_preference == b.save_as_preference
    };
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, req) in requests.iter().enumerate() {
        let joined = batchable(req)
            && groups.iter_mut().any(|group| {
                let first = &requests[group[0]];
                let fits = batchable(first)
                    && same_call(first, req)
                    && group.iter().all(|&i| requests[i].skill != req.skill);
                if fits {
                    group.push(index);
                }
                fits
            });
        if !joined {
            groups.push(vec![index]);
        }
    }
    groups
}

/// One [`batch_groups`] group under one lease: every skill planned and
/// recorded first, then one CLI call, then each skill checked, linked and
/// finished on its own. A failed
/// call fails every row it covered, as a failed single install does.
fn install_group(
    rt: &Runtime,
    ctx: &OpContext,
    batch: &[&InstallRequest],
) -> Result<Vec<Result<InstallOutcome, CoreError>>, CoreError> {
    let first = batch[0];
    ctx.checkpoint()?;
    refuse_reported(first.source.as_deref(), first.allow_reported_source)?;
    install_targets::validate_harnesses(&first.harnesses)?;
    validate_cli_install(rt, first)?;
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let step_start = clock.monotonic();
    let names: Vec<SkillName> = batch.iter().map(|req| req.skill.clone()).collect();
    let session = MutationSession::begin_for(rt, ctx, &names);
    ctx.take_timing();
    let mut session = session?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let fs = rt.ports.fs.as_ref();
    let root = scope_root(rt, &first.scope);
    let home_root = rt.scope.home.lexical.clone();
    let mut document = read_registry_document(fs, &root)?;
    let mut home_document = if root == home_root {
        None
    } else {
        Some(read_registry_document(fs, &home_root)?)
    };
    // Same gate as `install_body`; every request in the group shares the
    // trust fields, so it runs once.
    if let Some(identity) = first.trust_identity.as_deref().map(normalize_identity) {
        let home_doc = home_document.as_mut().unwrap_or(&mut document);
        if !first.trust_confirmed && !is_trusted(home_doc, &identity) {
            return Ok(batch
                .iter()
                .map(|_| {
                    Ok(InstallOutcome::NeedsTrust {
                        identity: identity.clone(),
                    })
                })
                .collect());
        }
        if first.trust_confirmed {
            record_trusted(home_doc, &identity);
        }
    }

    let step_start = clock.monotonic();
    let mut results: Vec<Option<Result<InstallOutcome, CoreError>>> =
        batch.iter().map(|_| None).collect();
    let mut prepared: Vec<(usize, PreparedInstall)> = Vec::new();
    let checks = InstallChecks::default();
    for (index, req) in batch.iter().enumerate() {
        match prepare_install(rt, &mut session, fs, &root, req, &checks, false) {
            Ok(InstallPreparation::Ready(ready)) => prepared.push((index, *ready)),
            Ok(InstallPreparation::AlreadyInstalled(path)) => {
                results[index] = Some(Ok(InstallOutcome::AlreadyInstalled {
                    skill: req.skill.clone(),
                    deployment_path: path,
                }));
            }
            Err(e) => results[index] = Some(Err(e)),
        }
    }

    // Each prepared skill's link-step result, in `prepared` order. Skip
    // reasons depend on the scope and agent, never the skill, so every plan
    // in the group serves the same agents and one call covers them all.
    let mut linked: Vec<Result<LinkedSteps, CoreError>> = Vec::new();
    if let Some((_, ready)) = prepared.first() {
        let served = ready.plan.served_harnesses();
        let made_root = if ready.plan.shared.is_some() {
            crate::ops::ensure_dir_all(rt, &session, fs, &ready.plan.universal_root)
        } else {
            Ok(())
        };
        let targets: Vec<CliTarget<'_>> = prepared
            .iter()
            .map(|(index, ready)| CliTarget {
                skill: &batch[*index].skill,
                destination: &ready.destination,
            })
            .collect();
        let checks = match made_root
            .and_then(|()| install_via_cli_batch(rt, ctx, first, &targets, &served))
        {
            Ok(each) => each,
            Err(e) => targets.iter().map(|_| Err(e.for_each_item())).collect(),
        };
        let asked: Vec<SkillName> = targets.iter().map(|target| target.skill.clone()).collect();
        for ((index, ready), check) in prepared.iter_mut().zip(checks) {
            let req = batch[*index];
            let one_skill = ready.refuse_more_than_one_skill(fs, req, &asked);
            linked.push(
                one_skill
                    .and(check)
                    .and_then(|()| ready.follow_the_cli(fs, req))
                    .and_then(|()| link_steps(rt, &mut session, fs, req, &ready.plan)),
            );
        }
    }

    // The registry writes `install_and_link` makes for a skills.sh install,
    // once for the group: the saved preference (every request saves the
    // same one, so its undo goes on the first finished row, as a run of
    // single installs leaves it) and the home document of a project install.
    // Written before any row is marked done, so its failure fails every row
    // like a single install's would.
    let original_document = document.clone();
    let mut preference_undo = RegistryUndo::default();
    if first.save_as_preference && linked.iter().any(Result::is_ok) {
        save_preference(first, &mut document, &root, &mut preference_undo);
    }
    let registry_write = (|| {
        if document != original_document {
            write_registry_document(&session.guard, fs, &root, document)?;
        }
        if let Some(home_doc) = home_document.filter(|_| !prepared.is_empty()) {
            write_registry_document(&session.guard, fs, &home_root, home_doc)?;
        }
        Ok::<(), CoreError>(())
    })();
    let mut preference_undo = Some(preference_undo);
    let installed_origins = InstallerOrigins::default();
    for ((index, ready), steps) in prepared.into_iter().zip(linked) {
        let steps = match (&registry_write, steps) {
            (Err(e), _) => Err(e.for_each_item()),
            (Ok(()), Ok((results, _))) => Ok((results, preference_undo.take().unwrap_or_default())),
            (Ok(()), Err(e)) => Err(e),
        };
        results[index] = Some(finish_install(
            rt,
            &mut session,
            fs,
            batch[index],
            ready,
            steps,
            &installed_origins,
        ));
    }
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "write_and_link", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "install",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok(results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                Err(CoreError::new(
                    ErrorCode::Incomplete,
                    "install_group left a skill without a result",
                ))
            })
        })
        .collect())
}

struct PendingInstall {
    session: MutationSession,
    prepared: Box<PreparedInstall>,
    documents: RegistryDocuments,
    begin_step: crate::timing::StepTiming,
    step_start: std::time::Duration,
}

fn start_install(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallRequest,
    verified_revision: bool,
) -> Result<ControlFlow<InstallOutcome, PendingInstall>, CoreError> {
    ctx.checkpoint()?;
    refuse_reported(req.source.as_deref(), req.allow_reported_source)?;
    install_targets::validate_harnesses(&req.harnesses)?;
    // Before anything below creates so much as a directory: `ensure_dir_all`
    // (further down, via `install_and_link`) `mkdir -p`s
    // `<project>/.agents/skills`, which would silently create a missing
    // project directory as a side effect and mask this exact fault.
    validate_cli_install(rt, req)?;
    let clock = rt.ports.clock.as_ref();
    let step_start = clock.monotonic();
    let session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&req.skill));
    ctx.take_timing();
    let mut session = session?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let fs = rt.ports.fs.as_ref();
    let root = scope_root(rt, &req.scope);
    let home_root = rt.scope.home.lexical.clone();
    let mut document = read_registry_document(fs, &root)?;
    // R1: `copies` and the trust list are always the home registry's, never
    // a project's own `<project>/.agents/skill-studio.json` - the desktop's
    // ownership classifier (`ownership.rs::read_home_registry`) only ever
    // opens the home file, for either scope. `None` when this install's own
    // scope root already *is* the home root (Global), so `document` alone
    // stays the single copy written back - a second read+write of the same
    // file would race its own write-version bump.
    let mut home_document = if root == home_root {
        None
    } else {
        Some(read_registry_document(fs, &home_root)?)
    };

    // Trust: a `Dotagents` install's identity always comes from `req.source`
    // itself, never the caller's own `trust_identity` - a caller cannot skip
    // the gate by simply not setting it. `Copy`/`SkillsSh` still honor an
    // explicit `trust_identity`, for a caller that wants the same gate on a
    // source of its own.
    let trust_identity = match req.method {
        InstallMethod::Dotagents => req.source.as_deref().map(normalize_identity),
        InstallMethod::Copy | InstallMethod::SkillsSh => {
            req.trust_identity.as_deref().map(normalize_identity)
        }
    };
    if let Some(identity) = &trust_identity {
        let home_doc = home_document.as_mut().unwrap_or(&mut document);
        if !req.trust_confirmed && !is_trusted(home_doc, identity) {
            return Ok(ControlFlow::Break(InstallOutcome::NeedsTrust {
                identity: identity.clone(),
            }));
        }
        if req.trust_confirmed {
            record_trusted(home_doc, identity);
        }
    }

    let step_start = clock.monotonic();
    let prepared = match prepare_install(
        rt,
        &mut session,
        fs,
        &root,
        req,
        &InstallChecks::default(),
        verified_revision,
    )? {
        InstallPreparation::Ready(ready) => ready,
        InstallPreparation::AlreadyInstalled(deployment_path) => {
            return Ok(ControlFlow::Break(InstallOutcome::AlreadyInstalled {
                skill: req.skill.clone(),
                deployment_path,
            }))
        }
    };
    let documents = RegistryDocuments {
        scope: document,
        home: home_document,
    };
    Ok(ControlFlow::Continue(PendingInstall {
        session,
        prepared,
        documents,
        begin_step,
        step_start,
    }))
}

/// The pack inventory already excluded existing skills. Resolve the
/// destinations without opening a new mutation session per skill.
pub(crate) fn preview_pack_skill(
    rt: &Runtime,
    req: &InstallRequest,
) -> Result<InstallPlan, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let plan = plan_install_request(rt, fs, &scope_root(rt, &req.scope), req)?;
    let (_, paths) = checked_install_paths(rt, fs, &plan)?;
    if let Some(existing) = paths.iter().find(|path| fs.symlink_metadata(path).is_ok()) {
        return Err(a_copy_exists(existing));
    }
    if let Some(existing) = folder_the_cli_takes_for(fs, &paths, &req.skill)? {
        return Err(a_copy_exists(&existing));
    }
    Ok(plan)
}

/// Runs the same checks, including trust and matching receipts, with a
/// memory-only journal. Stop before starting either external installer.
pub(crate) fn preview_install(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallRequest,
) -> Result<ControlFlow<InstallOutcome, (InstallPlan, Vec<PathBuf>)>, CoreError> {
    assert!(rt.ports.fs.is_dry_run());
    let mut pending = match start_install(rt, ctx, req, false)? {
        ControlFlow::Break(outcome) => return Ok(ControlFlow::Break(outcome)),
        ControlFlow::Continue(pending) => pending,
    };
    if req.method == InstallMethod::Copy {
        // Check the actual file writes in memory, including confinement.
        install_and_link(
            rt,
            ctx,
            &mut pending.session,
            rt.ports.fs.as_ref(),
            req,
            &mut pending.prepared,
            pending.documents,
        )?;
    }
    let records = pending
        .prepared
        .dotagents
        .map(crate::dotagents_saved_entries::AddPlan::paths)
        .unwrap_or_default();
    Ok(ControlFlow::Continue((pending.prepared.plan, records)))
}

fn install_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallRequest,
    verified_revision: bool,
) -> Result<InstallOutcome, CoreError> {
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let pending = match start_install(rt, ctx, req, verified_revision)? {
        ControlFlow::Break(outcome) => return Ok(outcome),
        ControlFlow::Continue(pending) => pending,
    };
    let PendingInstall {
        mut session,
        prepared,
        documents,
        begin_step,
        step_start,
    } = pending;
    let mut prepared = *prepared;
    let fs = rt.ports.fs.as_ref();
    // F9: `ensure_dir_all`, the writes, the links, and the registry write
    // all share this one fallible step, so any of their failures - not just
    // the first write's - marks the row `Failed` instead of leaving it
    // `Pending`.
    let linked = install_and_link(rt, ctx, &mut session, fs, req, &mut prepared, documents);
    let outcome = finish_install(
        rt,
        &mut session,
        fs,
        req,
        prepared,
        linked,
        &InstallerOrigins::default(),
    )?;
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "write_and_link", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "install",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok(outcome)
}

enum InstallPreparation {
    Ready(Box<PreparedInstall>),
    AlreadyInstalled(PathBuf),
}

type LockRows = Rc<BTreeMap<String, serde_json::Value>>;

/// What [`prepare_install`] decided for one request before its first
/// write: the plan, every path it writes, and its journal row.
struct PreparedInstall {
    dotagents: Option<crate::dotagents_saved_entries::AddPlan>,
    id: EventId,
    /// The name of the skill's folder: the requested one until [`Self::follow_the_cli`].
    skill: SkillName,
    root: PathBuf,
    plan: InstallPlan,
    /// [`InstallPlan::primary_path`].
    destination: PathBuf,
    written_paths: Vec<PathBuf>,
    /// The lock row the skills CLI writes for this skill, as it was before.
    lock_undo: Option<LockRowUndo>,
    /// Every row of that lock, as it was before; a batch shares them.
    lock_rows: LockRows,
    /// The folders the CLI wrote when the name fits more than one skill of the pack.
    folders_of_more_skills: BTreeSet<String>,
}

impl PreparedInstall {
    /// The CLI takes `core-test` for both `core test` and `core_test`, and writes both. The user
    /// asked for one, so that is an error, and [`finish_install`] removes them. Call it also when
    /// the CLI failed: it can have written both by then. `batch` holds the skills of the same CLI
    /// call, whose folders are not extra.
    fn refuse_more_than_one_skill(
        &mut self,
        fs: &dyn ScopeFs,
        req: &InstallRequest,
        batch: &[SkillName],
    ) -> Result<(), CoreError> {
        if req.method != InstallMethod::SkillsSh {
            return Ok(());
        }
        let others: BTreeSet<String> = batch
            .iter()
            .filter(|other| **other != req.skill)
            .map(|other| crate::ops_remove::cli_sanitize_name(&other.0))
            .collect();
        let mut folders = folders_the_cli_takes_for(fs, &self.written_paths, &req.skill)?;
        folders.retain(|folder| !others.contains(folder));
        if folders.len() < 2 {
            return Ok(());
        }
        let names: Vec<&str> = folders.iter().map(String::as_str).collect();
        let error = CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "The pack has more than one skill for the name \"{}\" ({}), so nothing was installed. Use the exact name from the pack.",
                req.skill.0,
                names.join(", ")
            ),
        );
        let planned = self.written_paths.clone();
        for folder in &folders {
            let more = planned.iter().map(|path| path.with_file_name(folder));
            self.written_paths.extend(more);
        }
        self.folders_of_more_skills = folders;
        Err(error)
    }

    /// The skills CLI names the folder after the `name` in the pack's `SKILL.md`, which is known
    /// only once it has run: `core_test` for `core-test`, `review` for `Review` where case counts.
    /// This moves the plan to that folder, so the result and Undo are about the files the CLI
    /// wrote. Call it only after the CLI succeeded: [`prepare_install`] refused any such folder
    /// that was there before, so one that is there now is this install's own.
    fn follow_the_cli(&mut self, fs: &dyn ScopeFs, req: &InstallRequest) -> Result<(), CoreError> {
        if req.method != InstallMethod::SkillsSh || fs.symlink_metadata(&self.destination).is_ok() {
            return Ok(());
        }
        let found = folder_the_cli_takes_for(fs, &self.written_paths, &req.skill)?;
        let Some(folder) = found.and_then(|path| Some(path.file_name()?.to_str()?.to_string()))
        else {
            return Ok(());
        };
        self.plan.rename_folder(&folder);
        self.destination.set_file_name(&folder);
        for path in &mut self.written_paths {
            path.set_file_name(&folder);
        }
        self.skill = SkillName(folder);
        Ok(())
    }
}

/// Refuses a skill whose folder the skills CLI would name differently, or a pattern such as
/// `core-*`, which it takes for every skill that matches: it would then write folders that were
/// not checked for a copy of the user's or backed up. Case alone is no other folder on a Mac.
fn refuse_a_name_the_cli_changes(skill: &SkillName) -> Result<(), CoreError> {
    let folder = crate::ops_remove::cli_sanitize_name(&skill.0);
    if folder.eq_ignore_ascii_case(&skill.0) {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::InvalidRequest,
        format!(
            "\"{}\" cannot be a skill's folder name, so nothing was installed. Name one skill by its folder name.",
            skill.0
        ),
    ))
}

/// The skills CLI ignores case and reads a run of `_` and `-` as one `-`.
fn name_as_the_cli_reads(name: &str) -> String {
    let words: Vec<&str> = name
        .split(['_', '-'])
        .filter(|word| !word.is_empty())
        .collect();
    words.join("-").to_lowercase()
}

/// Whether the CLI can have written the lock row `name` for `skill`: it keys the row by the
/// pack's own name, and the folder is that name sanitized.
fn is_a_lock_row_of(name: &str, skill: &SkillName) -> bool {
    let folder = crate::ops_remove::cli_sanitize_name(name);
    name_as_the_cli_reads(&folder) == name_as_the_cli_reads(&skill.0)
}

/// The rows of `folders` in the lock file of `lock`, each to go back to its value in `before`.
fn lock_rows_of(
    fs: &dyn ScopeFs,
    lock: &LockRowUndo,
    folders: &BTreeSet<String>,
    before: &BTreeMap<String, serde_json::Value>,
) -> Vec<LockRowUndo> {
    let rows = crate::lock_file::read_project_lock_entries::<serde_json::Value>(fs, &lock.path);
    let rows = rows.unwrap_or_default().into_iter();
    rows.filter(|(name, _)| folders.contains(&crate::ops_remove::cli_sanitize_name(name)))
        .map(|(name, row)| LockRowUndo {
            previous: before.get(&name).cloned(),
            expected: Some(row),
            skill: name,
            ..lock.clone()
        })
        .collect()
}

/// The folders beside the planned paths whose name the CLI takes for `skill`: it writes the
/// folder that the pack's own name gives, `core_test` for `core-test`.
fn folders_the_cli_takes_for(
    fs: &dyn ScopeFs,
    planned: &[PathBuf],
    skill: &SkillName,
) -> Result<BTreeSet<String>, CoreError> {
    let wanted = name_as_the_cli_reads(&skill.0);
    let mut found = BTreeSet::new();
    for dir in planned.iter().filter_map(|path| path.parent()) {
        let entries = match fs.read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(CoreError::io(dir, e)),
        };
        let names = entries.into_iter().map(|entry| entry.name);
        found.extend(names.filter(|name| name_as_the_cli_reads(name) == wanted));
    }
    Ok(found)
}

pub(crate) fn folder_the_cli_takes_for(
    fs: &dyn ScopeFs,
    planned: &[PathBuf],
    skill: &SkillName,
) -> Result<Option<PathBuf>, CoreError> {
    let names = folders_the_cli_takes_for(fs, planned, skill)?;
    let mut paths = names
        .iter()
        .flat_map(|name| planned.iter().map(move |path| path.with_file_name(name)));
    Ok(paths.find(|path| fs.symlink_metadata(path).is_ok()))
}

/// Inverse field of an add: the lock rows from before it that the CLI can have replaced.
const LOCK_ROWS_BEFORE: &str = "lock_rows_before";

/// What an add left in the places that were empty when it began. The installer
/// can match several spellings, and can stop between a folder and its lock row.
struct AddRemains {
    paths: Vec<PathBuf>,
    rows: Vec<LockRowUndo>,
}

impl AddRemains {
    fn read(
        fs: &dyn ScopeFs,
        skill: &SkillName,
        method: InstallMethod,
        planned: &[PathBuf],
        lock: Option<&LockRowUndo>,
        before: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Self, CoreError> {
        let candidates = if method == InstallMethod::SkillsSh {
            let folders = folders_the_cli_takes_for(fs, planned, skill)?;
            folders
                .iter()
                .flat_map(|folder| planned.iter().map(move |path| path.with_file_name(folder)))
                .collect()
        } else {
            planned.to_vec()
        };
        let mut paths = Vec::new();
        for path in candidates {
            match fs.symlink_metadata(&path) {
                Ok(_) => paths.push(path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(CoreError::io(&path, e)),
            }
        }
        let mut rows = Vec::new();
        if let Some(lock) = lock {
            let current =
                crate::lock_file::read_project_lock_entries::<serde_json::Value>(fs, &lock.path)?;
            let names: BTreeSet<_> = current.keys().chain(before.keys()).collect();
            for name in names {
                if is_a_lock_row_of(name, skill) && current.get(name) != before.get(name) {
                    let previous = before.get(name).cloned();
                    rows.push(LockRowUndo {
                        skill: name.clone(),
                        expected: previous.clone(),
                        previous,
                        ..lock.clone()
                    });
                }
            }
        }
        Ok(Self { paths, rows })
    }

    fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.rows.is_empty()
    }
}

/// A stopped add has no receipt. Ask before removing anything now in its place,
/// since the person could have made it after the add stopped.
pub(crate) enum StoppedAdd {
    Other,
    Empty,
    Undo(serde_json::Value),
}

pub(crate) fn stopped_add_inverse(
    fs: &dyn ScopeFs,
    store: &dyn ports::HistoryStore,
    event: &EventRecord,
) -> Result<StoppedAdd, CoreError> {
    if event.kind() != Some(EventKind::Install)
        || !matches!(event.status, EventStatus::Failed | EventStatus::Interrupted)
    {
        return Ok(StoppedAdd::Other);
    }
    let method = event.payload["method"]
        .as_str()
        .and_then(method_from_wire_name);
    let (Some(inverse), Some(backup), Some(method)) = (&event.inverse, &event.backup_dir, method)
    else {
        return Ok(StoppedAdd::Other);
    };
    if event.payload["staged_dotagents"] == true && inverse.get("dotagents_saved_entries").is_none()
    {
        // The installer ran only in the stage. Anything now in the live
        // folder was written by someone else.
        return Ok(StoppedAdd::Empty);
    }
    if inverse.get("registry_undo").is_some() {
        return Ok(StoppedAdd::Other);
    }
    let planned: Vec<_> = store
        .read_manifest(backup)?
        .entries
        .into_iter()
        .map(|e| e.original)
        .collect();
    let before = serde_json::from_value(inverse[LOCK_ROWS_BEFORE].clone()).unwrap_or_default();
    let locks = LockRowUndo::from_inverse(inverse)?;
    let left = AddRemains::read(fs, &event.skill, method, &planned, locks.first(), &before)?;
    if left.is_empty() {
        return Ok(StoppedAdd::Empty);
    }
    let mut inverse = inverse.clone();
    let requested = Path::new(inverse["path"].as_str().unwrap_or_default());
    let destination = left
        .paths
        .iter()
        .find(|p| p.parent() == requested.parent())
        .map_or(requested, PathBuf::as_path);
    let others = left
        .paths
        .iter()
        .filter(|path| path.as_path() != destination);
    let copies = others
        .map(|path| serde_json::json!({ "path": path, "fingerprint": "absent" }))
        .collect();
    inverse["path"] = serde_json::json!(destination);
    inverse["remove_copies"] = copies;
    LockRowUndo::record(&mut inverse, &left.rows);
    Ok(StoppedAdd::Undo(inverse))
}

/// Undo of a stopped add names everything it would remove, because the user can have made it.
pub(crate) fn refuse_undo_of_a_stopped_add(
    fs: &dyn ScopeFs,
    inverse: &serde_json::Value,
) -> Result<(), CoreError> {
    let copies = crate::events::parse_restore_remove_copies(inverse);
    let destination = inverse["path"].as_str().map(PathBuf::from);
    let mut there = destination
        .into_iter()
        .chain(copies.into_iter().map(|(path, _)| path))
        .filter(|path| fs.symlink_metadata(path).is_ok());
    let Some(first) = there.next() else {
        return Ok(());
    };
    let rest: Vec<String> = there
        .map(|path| format!(" and {}", path.display()))
        .collect();
    let rest = rest.concat();
    Err(CoreError::restore_conflict(format!(
        "this add did not finish, so Skill Studio cannot tell whether the add or you made it; pass force to remove it{rest}"
    ))
    .at(&first))
}

fn a_copy_exists(path: &Path) -> CoreError {
    CoreError::new(
        ErrorCode::InvalidRequest,
        "a different copy already exists at this destination; install does not overwrite one",
    )
    .at(path)
}

/// The skill that `source` itself names, as in `owner/repo@core-test`, read the way the skills
/// CLI reads it: the CLI installs it as well as the skills in `--skill`. A version or a commit
/// after the `@` is a pin, not a skill.
#[allow(clippy::expect_used)]
fn skill_in_the_source(source: &str) -> Option<String> {
    static SHORTHAND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[^/:]+/[^/@:]+@([^:]+)$").expect("a fixed pattern"));
    static PIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(v?[0-9]+(\.[0-9]+)+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?|[0-9a-fA-F]{40})$")
            .expect("a fixed pattern")
    });
    if source.starts_with(['.', '/']) {
        return None;
    }
    let (address, fragment) = source.split_once('#').unwrap_or((source, ""));
    if let Some((_, skill)) = fragment
        .split_once('@')
        .filter(|(_, skill)| !skill.is_empty())
    {
        let decoded = percent_encoding::percent_decode_str(skill).decode_utf8();
        return Some(decoded.map_or_else(|_| skill.to_string(), Into::into));
    }
    let named = SHORTHAND.captures(address.trim_start_matches("github:"))?;
    let is_pin = fragment.is_empty() && PIN.is_match(&named[1]);
    (!is_pin).then(|| named[1].to_string())
}

/// The skill or pattern that `source` names when it is not `skill`: the CLI would write folders
/// that were not checked for a copy of the user's or backed up.
pub(crate) fn another_skill_in_the_source(source: &str, skill: &str) -> Option<String> {
    skill_in_the_source(source).filter(|named| !named.eq_ignore_ascii_case(skill))
}

fn refuse_another_skill_in_the_source(req: &InstallRequest) -> Result<(), CoreError> {
    let source = req.source.as_deref();
    let Some(named) = source.and_then(|source| another_skill_in_the_source(source, &req.skill.0))
    else {
        return Ok(());
    };
    Err(CoreError::new(
        ErrorCode::InvalidRequest,
        format!(
            "The source address names \"{named}\", not \"{}\", so nothing was installed. Remove \"@{named}\" from the address.",
            req.skill.0
        ),
    ))
}

/// Plans `req` under the held lease, refuses an existing copy or a path out
/// of the scope, and records its journal row - the backup of every path the
/// plan writes and the inverse - before the first byte moves (F7).
fn prepare_install(
    rt: &Runtime,
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    root: &Path,
    req: &InstallRequest,
    checks: &InstallChecks,
    verified_revision: bool,
) -> Result<InstallPreparation, CoreError> {
    let plan = plan_install_request(rt, fs, root, req)?;
    let mode = plan.mode;
    let (destination, written_paths) = checked_install_paths(rt, fs, &plan)?;
    if let Some(existing) = written_paths
        .iter()
        .find(|path| fs.symlink_metadata(path).is_ok())
    {
        if let Some(check) = checks.receipt_check(rt, session, req, &destination)? {
            if installed_request_matches(
                rt,
                session.store.as_ref(),
                req,
                &plan,
                &destination,
                &written_paths,
                check,
            )? {
                return Ok(InstallPreparation::AlreadyInstalled(destination));
            }
        }
        return Err(a_copy_exists(existing));
    }
    if req.method == InstallMethod::SkillsSh {
        if let Some(existing) = folder_the_cli_takes_for(fs, &written_paths, &req.skill)? {
            return Err(a_copy_exists(&existing));
        }
    }

    if req.method != InstallMethod::Copy {
        checks
            .node
            .get_or_init(|| {
                crate::install_tools::require_installer(
                    rt,
                    req.method,
                    crate::install_tools::add_cwd(&req.scope),
                )
            })
            .as_ref()
            .map_err(CoreError::for_each_item)?;
    }
    let id = rt.ports.ids.next_event_id();
    let dotagents = (req.method == InstallMethod::Dotagents)
        .then(|| dotagents::plan(rt, req))
        .transpose()?;
    // The row goes down before the first byte moves (F7): its backup is
    // whatever currently sits at every path the plan writes - normally
    // nothing, which `backup_paths` records as "absent", itself the
    // pre-state a later restore compares against - and its inverse
    // describes undoing a completed install.
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &written_paths)?;
    // R6: the shared `restore_backup` shape every other write-then-record op
    // uses - not a one-off `remove_install` shape nothing parses (`events.rs`
    // only recognizes `restore_backup`/`recreate_symlink`/`remove_symlink`).
    // `pre` is always `None` (absent): every written path was checked above
    // to not exist yet, so `backup_paths` already recorded it as "absent" in
    // the manifest this inverse's `backup_dir` points at. `post` and the
    // other written paths are patched in after the write, when their
    // fingerprints exist; Undo of an add that stopped before that works
    // them out in `stopped_add_inverse`.
    let mut inverse = crate::events::restore_backup_inverse(&destination, None, None);
    let lock_undo = (req.method == InstallMethod::SkillsSh)
        .then(|| LockRowUndo::before_write(fs, &rt.scope, &req.scope, &req.skill.0))
        .transpose()?;
    let lock_rows = match &lock_undo {
        Some(lock) => checks
            .lock_rows
            .get_or_init(|| {
                crate::lock_file::read_project_lock_entries(fs, &lock.path).map(Rc::new)
            })
            .as_ref()
            .map_err(CoreError::for_each_item)?
            .clone(),
        None => Rc::default(),
    };
    if let Some(lock) = &lock_undo {
        inverse["lock_row_undo"] = serde_json::json!(LockRowUndo {
            expected: lock.previous.clone(),
            ..lock.clone()
        });
        let may_be_replaced: BTreeMap<_, _> = lock_rows
            .iter()
            .filter(|(name, _)| is_a_lock_row_of(name, &req.skill))
            .collect();
        inverse[LOCK_ROWS_BEFORE] = serde_json::json!(may_be_replaced);
    }
    let mut payload = serde_json::json!({
        "method": method_wire_name(req.method),
        "destination": destination,
        "source": receipt_source(fs, req),
        "harnesses": install_targets::requested_harnesses(&req.harnesses),
        "link_mode": mode,
    });
    if dotagents.is_some() {
        payload["staged_dotagents"] = true.into();
    }
    if verified_revision {
        // Only the adapter that fetched this immutable revision can vouch for
        // these files. Inline MCP callers can supply an origin but not this receipt.
        let files: BTreeMap<_, _> = req
            .files
            .iter()
            .map(|file| (&file.relative_path, (file.contents.len() as u64, file.mode)))
            .collect();
        payload["revision_files"] = serde_json::json!(files);
    }
    let draft = EventDraft {
        kind: EventKind::Install,
        skill: req.skill.clone(),
        harness: None,
        scope: Some(crate::ops::scope_label(&req.scope).to_string()),
        project_path: match &req.scope {
            RootScope::Global => None,
            RootScope::Project(p) => Some(p.0.clone()),
        },
        payload,
        inverse: Some(inverse),
        backup_dir: Some(manifest.backup_dir.clone()),
    };
    session.store.record(&session.guard, &id, &draft)?;
    Ok(InstallPreparation::Ready(Box::new(PreparedInstall {
        dotagents,
        id,
        skill: req.skill.clone(),
        root: root.to_path_buf(),
        plan,
        destination,
        written_paths,
        lock_undo,
        lock_rows,
        folders_of_more_skills: BTreeSet::new(),
    })))
}

fn plan_install_request(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    root: &Path,
    req: &InstallRequest,
) -> Result<InstallPlan, CoreError> {
    if req.method == InstallMethod::SkillsSh {
        refuse_a_name_the_cli_changes(&req.skill)?;
        refuse_another_skill_in_the_source(req)?;
    }
    let per_harness = req.destination == SkillDestination::PerHarness;
    if per_harness && req.method != InstallMethod::Copy {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "a per-agent destination needs the Copy method: the CLIs write the shared folder",
        ));
    }
    let harnesses = install_targets::requested_harnesses(&req.harnesses);
    let mode = if per_harness {
        crate::dto::InstallLinkMode::Copy
    } else {
        install_targets::effective_link_mode(req.method, &harnesses, &req.scope, req.link_mode)?
    };
    let mut plan = install_targets::plan_install(
        fs,
        root,
        &req.scope,
        &rt.scope,
        &req.skill,
        &harnesses,
        mode,
        req.destination,
        req.method,
    )?;
    // A skipped harness never reaches the skills CLI, so its folder must not
    // count toward the link mode: the CLI copies when it sees one distinct
    // folder. The native `Copy` method keeps the requested set's mode.
    let served_mode = if req.method == InstallMethod::SkillsSh {
        install_targets::effective_link_mode(
            req.method,
            &plan.served_harnesses(),
            &req.scope,
            req.link_mode,
        )?
    } else {
        mode
    };
    if served_mode != mode {
        plan = install_targets::plan_install(
            fs,
            root,
            &req.scope,
            &rt.scope,
            &req.skill,
            &harnesses,
            served_mode,
            req.destination,
            req.method,
        )?;
    }
    Ok(plan)
}

fn checked_install_paths(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    plan: &InstallPlan,
) -> Result<(PathBuf, Vec<PathBuf>), CoreError> {
    let destination = plan
        .primary_path()
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidRequest,
                "the chosen agents leave nothing to write",
            )
        })?
        .to_path_buf();
    let written_paths = plan.written_paths();
    for path in &written_paths {
        confine_planned(rt, fs, path)?;
    }
    Ok((destination, written_paths))
}

/// Installs a Copy from a revision the caller has resolved to a full commit ID.
/// Fetching happens only after a receipt miss, outside both scope leases.
pub fn install_revision_copy(
    rt: &Runtime,
    ctx: &OpContext,
    mut req: InstallRequest,
    fetch: impl FnOnce() -> Result<Vec<InstallFile>, CoreError>,
) -> Result<InstallOutcome, CoreError> {
    rt.run(Operation::Install, ctx, || {
        if req.method != InstallMethod::Copy || req.source.is_none() {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "A revision Copy needs its source and the Copy method",
            ));
        }
        if let Some(receipt) = installed_revision_receipt(rt, ctx, &req)? {
            return Ok(receipt);
        }
        req.files = fetch()?;
        install_body(rt, ctx, &req, true)
    })
}

/// Checks a Copy from an immutable upstream revision before the desktop fetches it.
/// The caller supplies a source identity that includes the revision and selected folder.
/// A miss falls through to the normal install after fetching, outside this read lease.
fn installed_revision_receipt(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallRequest,
) -> Result<Option<InstallOutcome>, CoreError> {
    ctx.checkpoint()?;
    let _folder = rt.ports.history.guard_read_data_folder()?;
    let _lease = ports::acquire_shared(rt.ports.leases.as_ref(), &rt.scope)?;
    let Some(store) = rt
        .ports
        .history
        .open(&rt.scope, ports::HistoryAccess::ReadIfExists)?
    else {
        return Ok(None);
    };
    let journal = FsJournal::new(journal_root(&rt.scope.home.lexical), rt.ports.fs.clone());
    if !store.pending()?.is_empty()
        || !store.held_restore_claims()?.is_empty()
        || !ports::Journal::pending(&journal)?.is_empty()
    {
        return Ok(None);
    }
    let fs = rt.ports.fs.as_ref();
    if let Some(identity) = &req.trust_identity {
        let home = read_registry_document(fs, &rt.scope.home.lexical)?;
        if !is_trusted(&home, &normalize_identity(identity)) {
            return Ok(None);
        }
    }
    let root = scope_root(rt, &req.scope);
    let plan = plan_install_request(rt, fs, &root, req)?;
    let (destination, paths) = checked_install_paths(rt, fs, &plan)?;
    Ok(installed_request_matches(
        rt,
        store.as_ref(),
        req,
        &plan,
        &destination,
        &paths,
        ReceiptCheck::PinnedRevision,
    )?
    .then(|| InstallOutcome::AlreadyInstalled {
        skill: req.skill.clone(),
        deployment_path: destination,
    }))
}

// A relative installer argument is interpreted in the external tool's cwd.
// Keep that physical origin on the receipt without changing the tool's argv.
fn receipt_source(fs: &dyn ScopeFs, req: &InstallRequest) -> Option<String> {
    let source = req.source.as_deref()?;
    let path = Path::new(source);
    if matches!(
        path.components().next(),
        Some(
            std::path::Component::CurDir
                | std::path::Component::ParentDir
                | std::path::Component::RootDir
        )
    ) {
        let local = match &req.scope {
            RootScope::Project(project) if req.method != InstallMethod::Copy => {
                project.0.join(path)
            }
            _ => path.to_path_buf(),
        };
        return fs
            .canonicalize(&local)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
    }
    Some(source.to_string())
}

#[derive(Default)]
struct InstallChecks {
    node: OnceCell<Result<(), CoreError>>,
    lock_rows: OnceCell<Result<LockRows, CoreError>>,
    origins: InstallerOrigins,
}

impl InstallChecks {
    fn receipt_check(
        &self,
        rt: &Runtime,
        session: &MutationSession,
        req: &InstallRequest,
        destination: &Path,
    ) -> Result<Option<ReceiptCheck<'_>>, CoreError> {
        if req.method == InstallMethod::Copy {
            return Ok(Some(ReceiptCheck::CopyFiles));
        }
        let deployment = session
            .fresh
            .skills
            .iter()
            .find(|skill| skill.name == req.skill)
            .and_then(|skill| {
                skill.deployments.iter().find(|deployment| {
                    same_install_entry(rt.ports.fs.as_ref(), &deployment.path, destination)
                })
            });
        let Some(deployment) = deployment else {
            return Ok(None);
        };
        use LifecycleOwnerKind as Owner;
        let managed = match req.method {
            InstallMethod::Dotagents => matches!(
                deployment.owner_kind,
                Owner::Dotagents | Owner::WildcardDotagents
            ),
            // A local skills.sh install, or a copy in a single agent folder, can lack a lock row.
            InstallMethod::SkillsSh => matches!(
                deployment.owner_kind,
                Owner::SkillsSh | Owner::Manual | Owner::InRepo
            ),
            InstallMethod::Copy => unreachable!(),
        };
        if !managed {
            return Ok(None);
        }
        Ok(Some(ReceiptCheck::Managed(
            self.origins.for_skill(rt, req)?,
        )))
    }
}

// A batch shares one installer and scope. Read its ledger once before planning
// retries, then once after the installer has written the new rows.
#[derive(Default)]
struct InstallerOrigins(OnceCell<Result<BTreeMap<String, serde_json::Value>, CoreError>>);

impl InstallerOrigins {
    fn for_skill(
        &self,
        rt: &Runtime,
        req: &InstallRequest,
    ) -> Result<Option<&serde_json::Value>, CoreError> {
        let entries = self
            .0
            .get_or_init(|| Self::read(rt, req))
            .as_ref()
            .map_err(CoreError::for_each_item)?;
        Ok(entries.get(&req.skill.0))
    }

    fn read(
        rt: &Runtime,
        req: &InstallRequest,
    ) -> Result<BTreeMap<String, serde_json::Value>, CoreError> {
        let fs = rt.ports.fs.as_ref();
        let project = match &req.scope {
            RootScope::Project(p) => Some(p.0.as_path()),
            RootScope::Global => None,
        };
        match req.method {
            InstallMethod::Dotagents => {
                let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
                let ledger = crate::dotagents_ledger::read_dotagents_ledger(fs, &dir)?;
                Ok(ledger
                    .into_iter()
                    .map(|row| {
                        let origin = serde_json::json!({
                            "source": row.source,
                            "path": row.path,
                            "ref": row.declared_ref,
                        });
                        (row.name, origin)
                    })
                    .collect())
            }
            InstallMethod::SkillsSh => {
                let path = project.map_or_else(
                    || crate::lock_file::global_lock_file_path(&rt.scope),
                    crate::lock_file::project_lock_file_path,
                );
                let rows =
                    crate::lock_file::read_project_lock_entries::<serde_json::Value>(fs, &path)?;
                Ok(rows
                    .into_iter()
                    .map(|(name, row)| {
                        let origin = serde_json::json!({
                            "source": row["source"],
                            "url": row["sourceUrl"],
                            "path": row["skillPath"],
                            "ref": row["ref"],
                        });
                        (name, origin)
                    })
                    .collect())
            }
            InstallMethod::Copy => unreachable!("Copy has no external installer"),
        }
    }
}

#[derive(Clone, Copy)]
enum ReceiptCheck<'a> {
    CopyFiles,
    PinnedRevision,
    Managed(Option<&'a serde_json::Value>),
}

/// An existing directory can belong to another source. Match the last successful
/// install at this path and its on-disk results before treating a retry as done.
fn installed_request_matches(
    rt: &Runtime,
    store: &dyn ports::HistoryStore,
    req: &InstallRequest,
    plan: &InstallPlan,
    destination: &Path,
    paths: &[PathBuf],
    check: ReceiptCheck<'_>,
) -> Result<bool, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let Some(row) = last_install_at(fs, store, &req.skill, destination)? else {
        return Ok(false);
    };
    let requested: BTreeSet<_> = install_targets::requested_harnesses(&req.harnesses)
        .into_iter()
        .collect();
    let saved = serde_json::from_value::<BTreeSet<AgentId>>(row.payload["harnesses"].clone()).ok();
    let source = receipt_source(fs, req);
    if (req.source.is_some() && source.is_none())
        || row.payload["method"] != method_wire_name(req.method)
        || row.payload["source"] != serde_json::json!(source)
        || row.payload["link_mode"] != serde_json::json!(plan.mode)
        || saved.as_ref() != Some(&requested)
    {
        return Ok(false);
    }
    let Some(inverse) = &row.inverse else {
        return Ok(false);
    };
    if let ReceiptCheck::Managed(current) = check {
        if let Some(recorded) = inverse.get("installer_origin") {
            if recorded != current.unwrap_or(&serde_json::Value::Null) {
                return Ok(false);
            }
        } else {
            let Some(origin) = current else {
                return Ok(false);
            };
            // An old receipt had only the request source. Accept it when the
            // installer still identifies the same upstream.
            let kind = if req.method == InstallMethod::SkillsSh {
                crate::pack::PackKind::SkillsSh
            } else {
                crate::pack::PackKind::Dotagents
            };
            let identity =
                |v: &str| crate::pack::source_identity(kind, v.strip_prefix("git:").unwrap_or(v));
            let Some(source) = source.as_deref() else {
                return Ok(false);
            };
            if ![&origin["source"], &origin["url"]]
                .into_iter()
                .filter_map(|v| v.as_str())
                .any(|v| identity(v) == identity(source))
            {
                return Ok(false);
            }
        }
    }
    let saved = crate::events::parse_restore_remove_copies(inverse);
    if saved.len() + 1 != paths.len() {
        return Ok(false);
    }
    for path in paths {
        let expected = if path == destination {
            inverse["post_fingerprint"].as_str()
        } else {
            saved
                .iter()
                .find(|(p, _)| same_install_entry(fs, p, path))
                .map(|(_, hash)| hash.as_str())
        };
        let live = if req.method == InstallMethod::Copy
            && fs
                .symlink_metadata(path)
                .is_ok_and(|m| m.kind == FileKind::Dir)
        {
            let Some(files) =
                expected_copy_files(req, &row, matches!(check, ReceiptCheck::PinnedRevision))
            else {
                return Ok(false);
            };
            matching_copy_fingerprint(rt, path, files)?
        } else {
            crate::events::fingerprint_path(fs, path)?
        };
        if expected.is_none()
            || live.as_ref().map(crate::identity::Fingerprint::bare_hex) != expected
        {
            return Ok(false);
        }
    }
    Ok(true)
}

struct ExpectedCopyFile<'a> {
    len: u64,
    mode: Option<u32>,
    bytes: Option<&'a [u8]>,
}

fn expected_copy_files<'a>(
    req: &'a InstallRequest,
    row: &EventRecord,
    pinned_revision: bool,
) -> Option<BTreeMap<PathBuf, ExpectedCopyFile<'a>>> {
    if pinned_revision {
        let files: BTreeMap<PathBuf, (u64, Option<u32>)> =
            serde_json::from_value(row.payload["revision_files"].clone()).ok()?;
        return Some(
            files
                .into_iter()
                .map(|(path, (len, mode))| {
                    (
                        path,
                        ExpectedCopyFile {
                            len,
                            mode,
                            bytes: None,
                        },
                    )
                })
                .collect(),
        );
    }
    let files: BTreeMap<_, _> = req
        .files
        .iter()
        .map(|file| {
            (
                file.relative_path.clone(),
                ExpectedCopyFile {
                    len: file.contents.len() as u64,
                    mode: file.mode,
                    bytes: Some(&file.contents),
                },
            )
        })
        .collect();
    (files.len() == req.files.len()).then_some(files)
}

fn matching_copy_fingerprint(
    rt: &Runtime,
    destination: &Path,
    mut wanted: BTreeMap<PathBuf, ExpectedCopyFile<'_>>,
) -> Result<Option<crate::identity::Fingerprint>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let scoped = ports::confine(&rt.scope, fs, destination)?;
    let bound = scoped.root().join(scoped.in_root());
    let Some(dir) = fs
        .fsops_open_dir(&bound)
        .map_err(|e| CoreError::io(destination, e))?
    else {
        return Ok(None);
    };
    let hash = copy_files_match(&*dir, Path::new(""), &mut wanted)?;
    Ok(hash.filter(|_| wanted.is_empty()))
}

// Compare the leaf itself. Links in two agent folders can point to the same
// target while representing different entries in the install receipt.
fn same_install_entry(fs: &dyn ScopeFs, left: &Path, right: &Path) -> bool {
    left == right
        || (left.file_name() == right.file_name()
            && left
                .parent()
                .and_then(|p| fs.canonicalize(p).ok())
                .zip(right.parent().and_then(|p| fs.canonicalize(p).ok()))
                .is_some_and(|(left, right)| left == right))
}

fn last_install_at(
    fs: &dyn ScopeFs,
    store: &dyn ports::HistoryStore,
    name: &SkillName,
    destination: &Path,
) -> Result<Option<EventRecord>, CoreError> {
    let mut filter = crate::events::EventFilter {
        skill: Some(name.clone()),
        limit: 32,
        after: None,
        changes_only: false,
    };
    loop {
        let rows = store.list(&filter)?;
        for row in rows.iter().filter(|r| r.reverted_by.is_none()) {
            let field = match row.kind() {
                Some(EventKind::Install) => "destination",
                Some(EventKind::Remove | EventKind::Split | EventKind::Park) => "from",
                _ => continue,
            };
            if row.payload[field]
                .as_str()
                .is_some_and(|p| same_install_entry(fs, Path::new(p), destination))
            {
                return Ok((row.kind() == Some(EventKind::Install)
                    && row.status == EventStatus::Done)
                    .then(|| row.clone()));
            }
        }
        if rows.len() < filter.limit as usize {
            return Ok(None);
        }
        filter.after = rows.last().map(|v| v.id.clone());
    }
}

fn copy_files_match(
    dir: &dyn crate::ports::DirHandle,
    relative: &Path,
    wanted: &mut BTreeMap<PathBuf, ExpectedCopyFile<'_>>,
) -> Result<Option<crate::identity::Fingerprint>, CoreError> {
    let mut entries = dir.entries().map_err(|e| CoreError::io(relative, e))?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut framed = vec![b'D'];
    for entry in entries {
        let path = relative.join(&entry.name);
        let child = match entry.kind {
            FileKind::Dir => {
                let dir = dir
                    .open_dir(&entry.name)
                    .map_err(|e| CoreError::io(&path, e))?;
                let Some(hash) = copy_files_match(&*dir, &path, wanted)? else {
                    return Ok(None);
                };
                hash
            }
            FileKind::File => {
                let Some(file) = wanted.remove(path.as_path()) else {
                    return Ok(None);
                };
                let (bytes, mode) = match dir.read_file(&entry.name, file.len) {
                    Ok(result) => result,
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Ok(None),
                    Err(e) => return Err(CoreError::io(&path, e)),
                };
                if bytes.len() as u64 != file.len
                    || file.bytes.is_some_and(|expected| expected != bytes)
                    || file.mode.is_some_and(|m| mode & 0o777 != m & 0o777)
                {
                    return Ok(None);
                }
                crate::events::fingerprint_file(&mut bytes.as_slice(), bytes.len() as u64, &path)?
            }
            _ => return Ok(None),
        };
        crate::events::add_directory_child(&mut framed, &entry.name, &child);
    }
    Ok(Some(crate::identity::Fingerprint::of_bytes(&framed)))
}

/// Marks `prepared`'s row `Done` with the fingerprints only a finished
/// install knows, or - when `linked` failed - removes what it wrote and
/// marks the row `Failed`.
fn finish_install(
    rt: &Runtime,
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    req: &InstallRequest,
    prepared: PreparedInstall,
    linked: Result<(Vec<InstallHarnessResult>, RegistryUndo), CoreError>,
    origins: &InstallerOrigins,
) -> Result<InstallOutcome, CoreError> {
    let PreparedInstall {
        id,
        skill,
        destination,
        written_paths,
        lock_undo,
        lock_rows,
        folders_of_more_skills,
        ..
    } = prepared;
    match linked {
        Err(e) => {
            // Nothing found in a live folder after a staged installer failed
            // can be assumed to be ours. A partial publication has an inverse.
            if req.method != InstallMethod::Dotagents {
                remove_written(rt, session, fs, &written_paths);
            }
            if let Some(lock) = &lock_undo {
                let rows = lock_rows_of(fs, lock, &folders_of_more_skills, &lock_rows);
                let _ = LockRowUndo::apply(&rows, &session.guard, fs, &rt.scope);
            }
            // A later successful add must not make a failed one look undoable.
            // With an interrupted add the installer can still be running.
            if AddRemains::read(
                fs,
                &req.skill,
                req.method,
                &written_paths,
                lock_undo.as_ref(),
                &lock_rows,
            )
            .is_ok_and(|left| left.is_empty())
            {
                let _ = session.store.patch_payload(
                    &session.guard,
                    &id,
                    serde_json::json!({crate::events::ROLLED_BACK_PAYLOAD_KEY: true}),
                );
            }
            let _ = session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, None);
            Err(e)
        }
        Ok((harness_results, registry_undo)) => {
            let mut inverse_patch = written_inverse_patch(fs, &destination, &written_paths);
            // Not the path of the row's first record when the CLI named the folder itself.
            inverse_patch["path"] = serde_json::json!(destination);
            inverse_patch["registry_undo"] = registry_undo.to_json();
            if let Some(mut lock) = lock_undo {
                lock.follow_the_cli(fs, &skill.0, &lock_rows);
                if let Ok(row) = read_lock_entry_value(fs, &lock.path, &lock.skill) {
                    lock.expected = row;
                    inverse_patch["lock_row_undo"] = serde_json::json!(lock);
                }
            }
            if req.method != InstallMethod::Copy {
                if let Ok(origin) = origins.for_skill(rt, req) {
                    inverse_patch["installer_origin"] = serde_json::json!(origin);
                }
            }
            let _ = session
                .store
                .patch_inverse(&session.guard, &id, inverse_patch);
            session
                .store
                .finish(&session.guard, &id, EventStatus::Done, None)?;
            Ok(InstallOutcome::Installed {
                event_id: id,
                skill,
                deployment_path: destination,
                linked_harnesses: linked_harnesses(&harness_results, req.method),
                harness_results,
            })
        }
    }
}

/// [`ports::confine`] for a path whose folders `install` has yet to make:
/// the nearest existing ancestor of the parent stands in for the parent, so
/// a harness folder under a link out of the scope is refused before the
/// journal row and the first write.
pub(crate) fn confine_planned(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    path: &Path,
) -> Result<(), CoreError> {
    let parent = path.parent().unwrap_or(path);
    let resolved_parent = crate::ops::codex_path_form(fs, parent);
    let lexical_ok = path.is_absolute()
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir);
    if lexical_ok && rt.scope.contains(path) && rt.scope.contains(&resolved_parent) {
        return Ok(());
    }
    Err(CoreError::new(ErrorCode::InvalidRequest, "path lies outside the scope").at(path))
}

/// Best-effort cleanup after a failed install. Every path in `written` was
/// absent before the install began, so whatever is there now is this
/// install's own (or its CLI's). Links go before the shared folder they
/// point at.
pub(crate) fn remove_written(
    rt: &Runtime,
    session: &MutationSession,
    fs: &dyn ScopeFs,
    written: &[PathBuf],
) {
    for path in written.iter().rev() {
        let Ok(facts) = fs.symlink_metadata(path) else {
            continue;
        };
        if facts.kind == FileKind::Dir {
            crate::ops_remove::remove_tree_best_effort(fs, path);
        } else if let Ok(scoped) = ports::confine(&rt.scope, fs, path) {
            let _ = fs.remove_file(&session.guard, &scoped);
        }
    }
}

/// The inverse fields only a finished install knows: the primary folder's
/// fingerprint, and every other written link or folder with its own, for
/// undo to drift-check and remove.
pub(crate) fn written_inverse_patch(
    fs: &dyn ScopeFs,
    destination: &Path,
    written: &[PathBuf],
) -> serde_json::Value {
    let fingerprint = |path: &Path| crate::events::fingerprint_path(fs, path).ok().flatten();
    let others: Vec<(PathBuf, crate::identity::Fingerprint)> = written
        .iter()
        .filter(|p| p.as_path() != destination)
        .filter_map(|p| fingerprint(p).map(|f| (p.clone(), f)))
        .collect();
    let post =
        fingerprint(destination).map_or_else(|| "absent".to_string(), |f| f.bare_hex().to_string());
    crate::events::with_remove_copies(serde_json::json!({ "post_fingerprint": post }), &others)
}

/// Harnesses with their own folder that now see the skill through a link:
/// a new per-skill link, or a whole-folder link into the shared folder.
fn linked_harnesses(results: &[InstallHarnessResult], method: InstallMethod) -> Vec<AgentId> {
    results
        .iter()
        .filter_map(|r| match r {
            InstallHarnessResult::Linked { harness, .. } => Some(harness.clone()),
            InstallHarnessResult::ReadsShared { harness, .. }
                if install_targets::has_own_folder(harness, method) =>
            {
                Some(harness.clone())
            }
            _ => None,
        })
        .collect()
}

/// `install`'s two registry documents, bundled so `install_and_link` stays
/// under clippy's argument-count lint. `scope` is `req.scope`'s own
/// registry (preferences); `home`, when `Some`, is the scope home's, for a
/// project install whose scope root differs from home - see `install`'s own
/// doc on why the two can diverge (R1).
struct RegistryDocuments {
    scope: serde_json::Map<String, serde_json::Value>,
    home: Option<serde_json::Map<String, serde_json::Value>>,
}

/// Each harness's step after the shared copy exists: a link, a copy, a
/// skip, or a harness that reads the shared folder. Returns one result per
/// step and every real folder written, with the harness whose own folder
/// holds it (`None` for the shared copy) - the native method records each in
/// `copies`.
fn link_steps(
    rt: &Runtime,
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    req: &InstallRequest,
    plan: &InstallPlan,
) -> Result<LinkedSteps, CoreError> {
    let native = req.method == InstallMethod::Copy;
    // Every real folder this install wrote, with the harness whose own
    // folder holds it (`None` for the shared copy) - the native method
    // records each in `copies`.
    let mut real_folders: Vec<(PathBuf, Option<AgentId>)> =
        plan.shared.iter().map(|p| (p.clone(), None)).collect();
    let mut results = Vec::with_capacity(plan.steps.len());
    for step in &plan.steps {
        let harness = step.harness.clone();
        let result = match &step.action {
            StepAction::ReadsShared { path } => InstallHarnessResult::ReadsShared {
                harness,
                path: path.clone(),
            },
            StepAction::Skip { reason } => InstallHarnessResult::Skipped {
                harness,
                reason: reason.clone(),
            },
            StepAction::Copy { dir, path } => {
                if native {
                    crate::ops::ensure_dir_all(rt, session, fs, dir)?;
                    install_copy(rt, &session.guard, dir, &req.skill, &req.files)?;
                } else if fs.symlink_metadata(path).is_err() {
                    return Err(CoreError::new(
                        ErrorCode::Io,
                        "the CLI did not create the expected agent copy",
                    )
                    .at(path));
                }
                real_folders.push((path.clone(), Some(harness.clone())));
                InstallHarnessResult::Copied {
                    harness,
                    path: path.clone(),
                    link_failed: false,
                }
            }
            StepAction::Link { dir, link } => {
                let shared = plan.shared.as_deref().ok_or_else(|| {
                    CoreError::new(ErrorCode::Io, "a link step needs the shared copy")
                })?;
                match link_or_copy(rt, session, fs, req, shared, dir, link)? {
                    LinkResult::Linked => InstallHarnessResult::Linked {
                        harness,
                        path: link.clone(),
                    },
                    LinkResult::Copied => {
                        real_folders.push((link.clone(), Some(harness.clone())));
                        InstallHarnessResult::Copied {
                            harness,
                            path: link.clone(),
                            link_failed: true,
                        }
                    }
                }
            }
        };
        results.push(result);
    }

    Ok((results, real_folders))
}

/// [`link_steps`]' result: one per harness step, and every real folder.
type LinkedSteps = (Vec<InstallHarnessResult>, Vec<(PathBuf, Option<AgentId>)>);

/// Writes `req`'s method and agents into `document` as the scope's saved
/// install preference, recording each key's old value in `undo`.
fn save_preference(
    req: &InstallRequest,
    document: &mut serde_json::Map<String, serde_json::Value>,
    scope_root: &Path,
    undo: &mut RegistryUndo,
) {
    for (key, value) in [
        (
            "preferred_method",
            serde_json::Value::String(method_wire_name(req.method).to_string()),
        ),
        (
            "preferred_harnesses",
            serde_json::to_value(&req.harnesses).unwrap_or(serde_json::Value::Array(Vec::new())),
        ),
    ] {
        undo.push(scope_root, key, None, document.get(key));
        document.insert(key.to_string(), value);
    }
}

/// The write-and-link step every `install` call shares, once its journal
/// row is already recorded: writes `req.method`'s bytes, makes each
/// harness's link or copy, and writes the registry document(s) back - any
/// failure here bubbles up so `install` can mark the row `Failed` (F9).
fn install_and_link(
    rt: &Runtime,
    ctx: &OpContext,
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    req: &InstallRequest,
    prepared: &mut PreparedInstall,
    documents: RegistryDocuments,
) -> Result<(Vec<InstallHarnessResult>, RegistryUndo), CoreError> {
    let RegistryDocuments {
        scope: mut document,
        home: mut home_document,
    } = documents;
    // Compared against after every mutation below, so an install that never
    // touches `document` itself (no `save_as_preference`, and either not a
    // `Copy` or a `Copy` whose `copies` entry lands in `home_document`
    // instead) skips the scope write entirely, rather than creating
    // `<scope>/.agents/skill-studio.json` holding nothing but a bumped
    // `write_version`.
    let original_document = document.clone();
    let native = req.method == InstallMethod::Copy;
    if prepared.plan.shared.is_some() {
        crate::ops::ensure_dir_all(rt, session, fs, &prepared.plan.universal_root)?;
    }

    if let Some(initial) = &prepared.dotagents {
        dotagents::install(rt, ctx, session, req, prepared, initial)?;
    } else if !native {
        let served = prepared.plan.served_harnesses();
        let ran = install_via_cli(rt, ctx, req, &served, &prepared.destination);
        let one_skill = prepared.refuse_more_than_one_skill(fs, req, &[]);
        one_skill.and(ran)?;
        prepared.follow_the_cli(fs, req)?;
    }
    let plan = &prepared.plan;
    if native && plan.shared.is_some() {
        install_copy(
            rt,
            &session.guard,
            &plan.universal_root,
            &req.skill,
            &req.files,
        )?;
    }
    let (results, real_folders) = link_steps(rt, session, fs, req, plan)?;

    let mut undo = RegistryUndo::default();
    if req.save_as_preference {
        save_preference(req, &mut document, &prepared.root, &mut undo);
    }
    if native {
        let home_root = rt.scope.home.lexical.clone();
        let home_doc = home_document.as_mut().unwrap_or(&mut document);
        for (path, harness) in &real_folders {
            let folder = harness
                .as_ref()
                .map(|agent| crate::ops::own_folder_holding(rt, &req.scope, agent, path));
            let (id, replaced) = record_copy(
                fs,
                ctx,
                home_doc,
                &req.scope,
                &req.skill,
                path,
                folder.as_ref(),
            )?;
            undo.push(&home_root, "copies", Some(&id), replaced.as_ref());
        }
    }
    if document != original_document {
        write_registry_document(&session.guard, fs, &prepared.root, document)?;
    }
    if let Some(home_doc) = home_document {
        // A project-scope install never otherwise touches the home root, but
        // `write_registry_document_locked` already creates
        // `<home>/.agents` itself before writing the file into it, so this
        // needs no `ensure_dir_all` call of its own.
        write_registry_document(&session.guard, fs, &rt.scope.home.lexical, home_doc)?;
    }

    Ok((results, undo))
}

/// One registry key an install wrote, with the value it held before: the
/// `restore_backup` inverse's `registry_undo` list, which `restore_event`
/// replays through [`restore_registry`] so undo puts back the preferences
/// and drops the `copies` entries the install added.
#[derive(Debug, Default)]
pub(crate) struct RegistryUndo(Vec<serde_json::Value>);

impl RegistryUndo {
    /// `id` names one entry inside the `key` map (`copies`); `None` means the
    /// top-level `key` itself. `previous` is `None` when nothing was there.
    fn push(
        &mut self,
        root: &Path,
        key: &str,
        id: Option<&str>,
        previous: Option<&serde_json::Value>,
    ) {
        self.0.push(serde_json::json!({
            "root": root,
            "key": key,
            "id": id,
            "previous": previous,
        }));
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Array(self.0.clone())
    }
}

/// One `registry_undo` entry for a row an update or remove changed. Unlike
/// [`RegistryUndo::push`]'s install entries, it also records `expected`, the
/// row as that event left it (`None`: absent). [`registry_drift`]
/// compares it with the live row before undo, so a row someone else changed
/// since is never overwritten without `force`.
pub(crate) fn guarded_registry_undo(
    root: &Path,
    key: &str,
    id: &str,
    previous: Option<&serde_json::Value>,
    expected: Option<&serde_json::Value>,
) -> serde_json::Value {
    serde_json::json!({
        "root": root,
        "key": key,
        "id": id,
        "previous": previous,
        "expected": expected,
    })
}

/// The refusal for an undo whose `registry_undo` entries carry an `expected`
/// row that no longer matches the live registry. Entries without `expected`
/// (installs, older events) are never checked.
pub(crate) fn registry_drift(
    fs: &dyn ScopeFs,
    inverse: &serde_json::Value,
) -> Result<Option<CoreError>, CoreError> {
    let Some(edits) = inverse
        .get("registry_undo")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(None);
    };
    for edit in edits {
        let (Some(expected), Some(root), Some(key), Some(id)) = (
            edit.get("expected"),
            edit.get("root").and_then(serde_json::Value::as_str),
            edit.get("key").and_then(serde_json::Value::as_str),
            edit.get("id").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        let document = read_registry_document(fs, Path::new(root))?;
        let live = document
            .get(key)
            .and_then(|map| map.get(id))
            .unwrap_or(&serde_json::Value::Null);
        if live != expected {
            return Ok(Some(CoreError::restore_conflict(
                format!(
                    "the {key} registry row {id} changed since this event; pass force to restore anyway"
                ),
            )
            .at(registry_path(Path::new(root)))));
        }
    }
    Ok(None)
}

/// Replays an inverse's `registry_undo` list: each key goes back to its
/// recorded value, or is removed when it held none. An inverse without the
/// list (an older event) changes nothing. Only the recorded keys are
/// touched, so registry edits made since the install stay.
pub(crate) fn restore_registry(
    guard: &ExclusiveGuard,
    fs: &dyn ScopeFs,
    inverse: &serde_json::Value,
) -> Result<(), CoreError> {
    let Some(edits) = inverse
        .get("registry_undo")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    let root_of = |edit: &serde_json::Value| {
        edit.get("root")
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from)
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    for root in edits.iter().filter_map(root_of) {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    for root in roots {
        let mut document = read_registry_document(fs, &root)?;
        let original = document.clone();
        for edit in edits.iter().filter(|e| root_of(e).as_ref() == Some(&root)) {
            let Some(key) = edit.get("key").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if let (Some(id), Some(expected)) = (edit["id"].as_str(), edit.get("expected")) {
                let live = document
                    .get(key)
                    .and_then(|rows| rows.get(id))
                    .unwrap_or(&serde_json::Value::Null);
                if live != expected {
                    return Err(CoreError::restore_conflict(
                        "the registry row changed during restore; pass force to retry",
                    )
                    .at(registry_path(&root)));
                }
            }
            let previous = edit.get("previous").filter(|v| !v.is_null()).cloned();
            match edit.get("id").and_then(serde_json::Value::as_str) {
                None => match previous {
                    Some(value) => {
                        document.insert(key.to_string(), value);
                    }
                    None => {
                        document.shift_remove(key);
                    }
                },
                Some(id) => {
                    if previous.is_some() && !document.contains_key(key) {
                        document.insert(key.to_string(), serde_json::json!({}));
                    }
                    if let Some(rows) = document.get_mut(key) {
                        let map = rows.as_object_mut().ok_or_else(|| {
                            CoreError::new(
                                ErrorCode::Io,
                                format!("the {key} registry value must be a JSON object to restore row {id}"),
                            )
                            .at(registry_path(&root))
                        })?;
                        match previous {
                            Some(value) => {
                                map.insert(id.to_string(), value);
                            }
                            None => {
                                map.shift_remove(id);
                            }
                        }
                    }
                }
            }
        }
        if document != original {
            write_registry_document(guard, fs, &root, document)?;
        }
    }
    Ok(())
}

/// Adds the `copies` entry for one real folder the native method wrote.
/// R1: keyed by the deployment id, not the skill name - every consumer
/// (`ops.rs::classify_owner`'s `home_registry.copies.get(cx.id)`, the
/// desktop's `commands.rs`/`skill_harness_disable.rs`) looks this map up by
/// id, never by name. R2: a non-empty `content_hash` - the desktop's
/// `CopyDeploymentRecord` doc says empty is legacy-only, and destructive
/// mutations refuse it.
pub(crate) fn record_copy(
    fs: &dyn ScopeFs,
    ctx: &OpContext,
    home_doc: &mut serde_json::Map<String, serde_json::Value>,
    scope: &RootScope,
    skill: &SkillName,
    path: &Path,
    folder: Option<&AgentFolder>,
) -> Result<(String, Option<serde_json::Value>), CoreError> {
    let (destination, slot) = match folder {
        None => (SkillDestination::Universal, "universal".to_string()),
        Some(folder) => (SkillDestination::PerHarness, folder.key().to_string()),
    };
    let deployment_id = copy_deployment_id(scope, skill, path, destination, &slot);
    let content_hash = crate::ops::skill_content_hash(fs, ctx, path)?;
    let copies = home_doc
        .entry("copies".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let mut replaced = None;
    if let serde_json::Value::Object(copies) = copies {
        replaced = copies.insert(
            deployment_id.clone(),
            serde_json::json!({
                "deployment_id": deployment_id,
                "name": skill.0,
                "path": path,
                "scope": crate::ops::scope_label(scope),
                "destination": destination,
                "slot": slot,
                "project_path": match scope {
                    RootScope::Global => None,
                    RootScope::Project(p) => Some(p.0.clone()),
                },
                "content_hash": content_hash,
                "disabled": false,
            }),
        );
    }
    Ok((deployment_id, replaced))
}

/// `Copy`: stages `files` under [`journal_root`]'s [`FsJournal`], then
/// swaps the staged folder into `<skills_dir>/<skill>`. The journal's
/// own crash from a previous install is already swept by this call's
/// `MutationSession::begin`, so this only opens it, never reconciles it a
/// second time.
fn install_copy(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    skills_dir: &Path,
    skill: &SkillName,
    files: &[InstallFile],
) -> Result<(), CoreError> {
    let contents: Vec<fsops::StageFile> = files
        .iter()
        .map(|f| fsops::StageFile {
            relative: f.relative_path.clone(),
            bytes: f.contents.clone(),
            mode: f.mode,
        })
        .collect();
    install_files(
        rt,
        guard,
        skills_dir,
        skill,
        &contents,
        Some(Path::new(".skill-studio-install-quarantine")),
    )
}

fn install_files(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    skills_dir: &Path,
    skill: &SkillName,
    contents: &[fsops::StageFile],
    quarantine: Option<&Path>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.clone();
    // R1 fallout: this journal is always rooted under the scope home (see
    // the doc on `journal_root`'s only call site in `MutationSession::begin`),
    // never under the op's own target root - so for a project-scope install,
    // `<home>/.agents` was never brought up by the caller's own
    // `ensure_dir_all`, which only reaches the *project's* folders.
    ensure_journal_root(rt, guard, fs.as_ref())?;
    let journal_root = journal_root(&rt.scope.home.lexical);
    let journal = FsJournal::new(journal_root, fs.clone());

    let root = Root::open(fs.as_ref(), skills_dir.to_path_buf())
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(skills_dir))?;
    let plan_id = crate::identity::PlanId(rt.ports.ids.next_event_id().0);
    let plan = PlanWriter::begin(
        &journal,
        guard,
        plan_id,
        rt.ports.clock.now(),
        format!("install {}", skill.0),
        skills_dir.to_path_buf(),
        Vec::new(),
    )
    .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;

    let staged = fsops::stage_files(&root, &plan, contents)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(skills_dir))?;
    let final_name = Path::new(&skill.0);
    match quarantine {
        Some(dir) => fsops::swap(&root, &plan, final_name, &staged, dir),
        None => fsops::install_new(&root, &plan, final_name, &staged),
    }
    .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(skills_dir))?;
    plan.finish(PlanStatus::Done)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    Ok(())
}

enum LinkResult {
    Linked,
    Copied,
}

/// Makes the relative link `link` (inside the harness folder `dir`) to the
/// shared copy. A `Dotagents`/`SkillsSh` CLI may already have made it, or
/// copied a folder there after its own symlink failed; both count as done
/// (R3, mirrors the desktop's `skill_add::maybe_claude_code_symlink`). When
/// the symlink itself fails, the native method copies the folder instead,
/// the same fallback as the `skills` CLI.
fn link_or_copy(
    rt: &Runtime,
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    req: &InstallRequest,
    shared: &Path,
    dir: &Path,
    link: &Path,
) -> Result<LinkResult, CoreError> {
    if let Ok(existing) = fs.symlink_metadata(link) {
        return Ok(if existing.kind == FileKind::Symlink {
            LinkResult::Linked
        } else {
            LinkResult::Copied
        });
    }
    crate::ops::ensure_dir_all(rt, session, fs, dir)?;
    let scoped_target = ports::confine(&rt.scope, fs, shared)?;
    let scoped_link = ports::confine(&rt.scope, fs, link)?;
    let from = fs.canonicalize(dir).map_err(|e| CoreError::io(dir, e))?;
    let to = fs
        .canonicalize(shared)
        .map_err(|e| CoreError::io(shared, e))?;
    let relative = install_targets::relative_path(&from, &to);
    match fs.symlink_relative(&session.guard, &scoped_target, &relative, &scoped_link) {
        Ok(()) => Ok(LinkResult::Linked),
        Err(_) if req.method == InstallMethod::Copy => {
            install_copy(rt, &session.guard, dir, &req.skill, &req.files)?;
            Ok(LinkResult::Copied)
        }
        Err(e) => Err(CoreError::io(link, e)),
    }
}
