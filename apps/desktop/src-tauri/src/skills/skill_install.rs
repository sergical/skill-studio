// ============================================================================
// Skills Module - skill_install
// `add_skill`'s new home: a thin adapter over `skill_studio_core::ops::install`
// (unit 3.5c). Every method - `Copy`, `Dotagents`, `SkillsSh` - funnels
// through that one op, run inside `tauri::async_runtime::spawn_blocking` so
// a `gh` fetch, an `npx` shell-out, or a file copy never sits on the UI
// task, the same shape `harness_first_run.rs`'s `detect_with_runtime`
// already uses.
//
// Old path deleted in this unit: `skill_add.rs`'s own `add_via_copy`/
// `add_via_dotagents`/`add_via_skills_sh` (direct `std::fs`/`npx` calls,
// duplicating what `ops::install` and `ops_install_cli.rs` now own) and
// `skill_install_plan.rs` (superseded by `ops_install_cli::cli_args_and_cwd`,
// except the one unrelated Un-fork argv builder now living in
// `skill_fork.rs`).
//
// `Universal` is the `skills` CLI's interactive pick, where the shared
// `.agents/skills` folder is always included: the request installs for
// `universal` plus `request.agents`, and `request.link_mode` says whether
// Claude Code, pi, and Grok Build get a link to that copy or a real folder
// of their own. `PerHarness` (Copy only) installs for `request.agents`
// alone, each with a real folder in its own skills folder.
// ============================================================================

use std::path::{Path, PathBuf};

use crate::timing_log::CommandError;
use skill_studio_core::dto::{
    InstallFile, InstallHarnessResult, InstallMethod, InstallOutcome, InstallRequest,
};
use skill_studio_core::identity::{
    CorrelationId, ProjectRef, RootScope, SkillName, UNIVERSAL_ROOT_RELATIVE,
};
use skill_studio_core::ops::{self, Operation};
use skill_studio_core::ports::{OpContext, Runtime};

use super::agents::AgentId;
use super::github_lookup::CommitLookup;
use super::github_skill_listing::GithubSkillEntry;
use super::skill_deployment::SkillDestination;
use super::skill_dto::{
    AddSkillRequest, AddSkillResult, AddSkillsRequest, InstallScope, ParsedSkillSource,
    ParsedSkillSourceKind,
};
use super::skill_fork::{RepoSnapshot, UpstreamFetch};
use super::skill_fork_registry::AddMethod;
use super::skill_trust_policy::{
    normalize_dotagents_source_identity, UNTRUSTED_DOTAGENTS_SOURCE_MESSAGE,
    UNTRUSTED_DOTAGENTS_SOURCE_PREFIX,
};

/// `AddMethod` (the desktop's own request enum) -> `InstallMethod` (the
/// op's). Same three cases, by name - `ops_install_cli.rs` and CLI's own
/// `From<clap's AddMethod> for InstallMethod` are the model.
fn core_method(method: AddMethod) -> InstallMethod {
    match method {
        AddMethod::Copy => InstallMethod::Copy,
        AddMethod::Dotagents => InstallMethod::Dotagents,
        AddMethod::SkillsSh => InstallMethod::SkillsSh,
    }
}

/// `AgentId` (the desktop's catalog id) -> `skill_studio_core::identity::AgentId`
/// (the op's harness newtype), by the catalog's own CLI name string - the
/// same conversion the desktop's other core adapters use.
pub(crate) fn core_harness(agent: AgentId) -> Result<skill_studio_core::identity::AgentId, String> {
    skill_studio_core::identity::AgentId::parse_harness(agent.cli_name()).map_err(|e| e.message)
}

/// Moved from `skill_add.rs`'s `derive_copy_name`, unchanged: `skill_name`
/// wins when the sheet set one; otherwise the source's own last path
/// segment. `Dotagents`/`SkillsSh` always require an explicit `skill_name`
/// already (`AddSkillSheet.tsx` fills it before submit), so this mainly
/// matters for a bare Copy request.
fn derive_name(source: &ParsedSkillSource) -> Result<String, String> {
    if let Some(name) = &source.skill_name {
        if !name.is_empty() {
            return Ok(name.clone());
        }
    }
    match source.kind {
        ParsedSkillSourceKind::Github => source
            .path
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .map(std::string::ToString::to_string)
            .or_else(|| {
                source
                    .repo
                    .as_deref()
                    .and_then(|r| r.rsplit('/').next())
                    .map(std::string::ToString::to_string)
            })
            .ok_or_else(|| "Could not determine a skill name".to_string()),
        ParsedSkillSourceKind::Local => source
            .local_path
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|s| s.to_str())
            .map(std::string::ToString::to_string)
            .ok_or_else(|| "Could not determine a skill name".to_string()),
        ParsedSkillSourceKind::Git => Err("Copy is not supported for git sources".to_string()),
    }
}

/// `path`'s lexically-existing prefix, canonicalized, plus the remaining
/// (not-yet-created) components appended back on - the deleted
/// `skill_add.rs`'s `resolve_existing_path_prefix`, moved here unchanged.
/// A Copy destination normally doesn't exist yet, so a plain
/// `fs::canonicalize` would fail on it; this instead resolves as far as the
/// filesystem allows (following any symlink on the way, notably a
/// symlinked `.agents` or `.claude`) and reattaches the rest lexically.
fn resolve_existing_prefix(path: &Path) -> std::io::Result<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match std::fs::canonicalize(&existing) {
            Ok(canonical) => {
                let mut resolved = canonical;
                for part in missing.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = existing.file_name().map(std::ffi::OsStr::to_os_string) else {
                    return Err(error);
                };
                existing.pop();
                missing.push(name);
            }
            Err(error) => return Err(error),
        }
    }
}

fn path_is_within(path: &Path, directory: &Path) -> bool {
    path == directory || path.starts_with(directory)
}

/// Refuses a local Copy `source` that is, or resolves through a symlink to,
/// the destination itself or an ancestor of `scope_root`/`destination` -
/// moved from `skill_add.rs`'s `validate_local_copy_destinations`, restated
/// from the source's own point of view per the review's item 1. Runs before
/// `read_skill_files` reads a single byte, so a source that would otherwise
/// leak the whole home directory or project root into a skill folder is
/// rejected up front. Returns the source's own canonical path for the caller
/// to walk.
fn guard_local_copy_source(
    source: &Path,
    scope_root: &Path,
    destination: &Path,
) -> Result<PathBuf, String> {
    let canonical_source = std::fs::canonicalize(source)
        .map_err(|e| format!("Could not resolve {}: {e}", source.display()))?;
    for candidate in [scope_root, destination] {
        let resolved = resolve_existing_prefix(candidate)
            .map_err(|e| format!("Could not resolve {}: {e}", candidate.display()))?;
        if path_is_within(&resolved, &canonical_source) {
            return Err(format!(
                "Local Copy source must not be the destination or an ancestor of it: {}",
                canonical_source.display()
            ));
        }
    }
    Ok(canonical_source)
}

/// The permission bits of a file read from disk, for `InstallFile::mode`;
/// `None` off Unix.
#[allow(clippy::unnecessary_wraps)] // `None` off Unix
fn unix_mode(metadata: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// Reads `dir` into the `InstallFile` list `InstallMethod::Copy` stages -
/// same walk as the CLI's own `read_skill_files` (`apps/cli/src/main.rs`),
/// duplicated rather than shared across the crate boundary the CLI binary
/// and the desktop crate don't otherwise cross.
fn read_skill_files(dir: &Path) -> Result<Vec<InstallFile>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<InstallFile>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                walk(root, &path, out)?;
            } else if file_type.is_file() {
                let mode = unix_mode(&entry.metadata()?);
                let contents = std::fs::read(&path)?;
                let relative_path = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                out.push(InstallFile {
                    relative_path,
                    contents,
                    mode,
                });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out).map_err(|e| format!("Could not read {}: {e}", dir.display()))?;
    Ok(out)
}

/// `Copy`-method file gathering: a `Local` source is walked directly (no
/// network), a `Github` source is fetched into a scratch `tempdir` - once,
/// via `snapshot` when a batch install already opened one, otherwise one
/// `fetch_skill_dir` call - then walked the same way. `ops::install` stages
/// and swaps the resulting bytes atomically; this function's only job is
/// turning a source into the `Vec<InstallFile>` it stages from.
///
/// `pub(crate)`: `skill_add_operation.rs`'s batch worker shares this with
/// `add_skill_with_runtime` below, rather than each maintaining its own copy.
///
/// `scope_root`/`destination` are only used by the `Local` branch, to run
/// `guard_local_copy_source` before any read - see that function's doc.
pub(crate) fn gather_copy_files(
    source: &ParsedSkillSource,
    scope_root: &Path,
    destination: &Path,
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
    snapshot: Option<&dyn RepoSnapshot>,
) -> Result<Vec<InstallFile>, String> {
    match source.kind {
        ParsedSkillSourceKind::Local => {
            let path = source
                .local_path
                .as_deref()
                .ok_or("A local source needs a path")?;
            let canonical = guard_local_copy_source(Path::new(path), scope_root, destination)?;
            read_skill_files(&canonical)
        }
        ParsedSkillSourceKind::Github => {
            let repo = source.repo.clone().ok_or("A GitHub source needs a repo")?;
            let path = source.path.clone().unwrap_or_default();
            let staging =
                tempfile::tempdir().map_err(|e| format!("Could not create a scratch dir: {e}"))?;
            if let Some(snapshot) = snapshot {
                snapshot.copy_dir(&path, staging.path())?;
            } else {
                let commit = match &source.git_ref {
                    Some(r) => r.clone(),
                    // A store install sends the bare skill name as `path`.
                    // GitHub has no commit for a path the skill does not
                    // live at, so the tarball comes from the repo's latest
                    // commit and `locate_extracted_skill_dir` finds the
                    // skill in it by name.
                    None => match lookup.latest_commit(&repo, &path, None)? {
                        Some((sha, _)) => sha,
                        None => lookup
                            .latest_commit(&repo, "", None)?
                            .map(|(sha, _)| sha)
                            .ok_or("Could not determine the skill's latest commit")?,
                    },
                };
                fetch.fetch_skill_dir(&repo, &path, &commit, staging.path())?;
            }
            read_skill_files(staging.path())
        }
        ParsedSkillSourceKind::Git => Err("Copy is not supported for git sources".to_string()),
    }
}

/// One batch entry's request, built from the batch's shared source plus the
/// entry's own folder/name - moved from `skill_add.rs`'s `request_for_entry`,
/// unchanged. `skill_add_operation.rs`'s batch worker loops this per
/// `GithubSkillEntry` rather than threading a second request shape through
/// `ops::install`.
pub(crate) fn request_for_entry(
    batch: &AddSkillsRequest,
    entry: &GithubSkillEntry,
) -> AddSkillRequest {
    let mut source = batch.source.clone();
    source.path = Some(entry.path.clone()).filter(|p| !p.is_empty());
    source.skill_name = Some(entry.name.clone());
    AddSkillRequest {
        source,
        method: batch.method,
        destination: batch.destination,
        agents: batch.agents.clone(),
        link_mode: batch.link_mode,
        scope: batch.scope,
        project_path: batch.project_path.clone(),
    }
}

/// Downloads a Copy batch's shared repo once so `gather_copy_files` can copy
/// each entry's folder out of the same snapshot instead of refetching -
/// moved from `skill_add.rs`'s `open_repo_snapshot`. Non-Copy methods and a
/// fetcher with no bulk mode (`open_repo` returning `Ok(None)`) both fall
/// back to one `fetch_skill_dir` call per entry inside `gather_copy_files`.
pub(crate) fn open_batch_snapshot(
    request: &AddSkillsRequest,
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
) -> Result<Option<Box<dyn RepoSnapshot>>, String> {
    if !matches!(request.method, AddMethod::Copy) {
        return Ok(None);
    }
    let repo = request
        .source
        .repo
        .clone()
        .ok_or("A GitHub source needs a repo")?;
    let path = request.source.path.clone().unwrap_or_default();
    let commit = match &request.source.git_ref {
        Some(r) => r.clone(),
        None => lookup
            .latest_commit(&repo, &path, None)?
            .map(|(sha, _)| sha)
            .ok_or_else(|| format!("Could not determine {repo}'s latest commit"))?,
    };
    fetch.open_repo(&repo, &commit)
}

/// The `Dotagents`/`SkillsSh` source argument `ops::install` passes on to
/// `ops_install_cli::cli_args_and_cwd` as `req.source` - `Github` and `Git`
/// both resolve to a plain string the CLI accepts as `add <source>`; `Local`
/// never reaches a CLI-shelling method (the sheet only offers Copy for a
/// local path).
fn cli_source_arg(source: &ParsedSkillSource) -> Option<String> {
    match source.kind {
        ParsedSkillSourceKind::Github => source.repo.clone(),
        ParsedSkillSourceKind::Git => source.url.clone(),
        ParsedSkillSourceKind::Local => None,
    }
}

/// The validated skill directory name a request will install under -
/// shared by `build_install_request` and `install_one`'s pre-read local
/// Copy guard, which needs the same name to compute the destination the
/// guard checks the source against before `build_install_request` runs.
fn derive_and_validate_name(request: &AddSkillRequest) -> Result<String, String> {
    let name = derive_name(&request.source)?;
    Ok(super::skill_path_validation::validate_skill_dir_name(&name)?.to_string())
}

/// `request.scope`'s filesystem root (home or project) - shared by
/// `build_install_request` and `install_one`'s pre-read local Copy guard.
fn request_scope_root(request: &AddSkillRequest, rt: &Runtime) -> Result<PathBuf, String> {
    match request.scope {
        InstallScope::Global => Ok(rt.scope.home.lexical.clone()),
        InstallScope::Project => Ok(PathBuf::from(
            request
                .project_path
                .clone()
                .ok_or("Project scope needs a project path")?,
        )),
    }
}

/// Builds the op's own request from the desktop's wire request plus the
/// files a `Copy` install already gathered. `harnesses` is `universal`
/// followed by `request.agents`, or `request.agents` alone for `PerHarness`.
///
/// `pub(crate)`: shared with `skill_add_operation.rs`'s batch worker.
pub(crate) fn build_install_request(
    request: &AddSkillRequest,
    files: Vec<InstallFile>,
) -> Result<InstallRequest, String> {
    let name = derive_and_validate_name(request)?;
    let per_harness = request.destination == SkillDestination::PerHarness;
    let harnesses = (!per_harness)
        .then(|| {
            Ok(skill_studio_core::identity::AgentId::from(
                skill_studio_core::install_targets::UNIVERSAL_TARGET,
            ))
        })
        .into_iter()
        .chain(request.agents.iter().copied().map(core_harness))
        .collect::<Result<Vec<_>, _>>()?;
    let scope = match request.scope {
        InstallScope::Global => RootScope::Global,
        InstallScope::Project => RootScope::Project(ProjectRef(PathBuf::from(
            request
                .project_path
                .clone()
                .ok_or("Project scope needs a project path")?,
        ))),
    };
    // `ops::install` only ever derives a Dotagents identity from `req.source`
    // itself (never a caller-set `trust_identity`, see that op's own doc);
    // `Copy`/`SkillsSh` have no such built-in gate, so this is the only place
    // either one reaches the trust prompt - the Skill Store's `skills-sh`
    // install and "Promote to global"'s `copy` install both need this to see
    // `NeedsTrust` for an untrusted GitHub/git source (review item 4).
    let trust_identity = match request.method {
        AddMethod::Copy | AddMethod::SkillsSh => {
            normalize_dotagents_source_identity(&request.source)
        }
        AddMethod::Dotagents => None,
    };
    Ok(InstallRequest {
        skill: SkillName(name),
        method: core_method(request.method),
        scope,
        harnesses,
        files,
        source: if request.method == AddMethod::Copy {
            match request.source.kind {
                ParsedSkillSourceKind::Local => {
                    let source = request
                        .source
                        .local_path
                        .as_deref()
                        .ok_or("A local source needs a path")?;
                    Some(
                        std::fs::canonicalize(source)
                            .map_err(|e| e.to_string())?
                            .to_string_lossy()
                            .into_owned(),
                    )
                }
                ParsedSkillSourceKind::Github => {
                    let repo = request
                        .source
                        .repo
                        .as_deref()
                        .ok_or("A GitHub source needs a repo")?;
                    let mut origin =
                        reqwest::Url::parse("https://github.com").map_err(|e| e.to_string())?;
                    origin.set_path(repo);
                    {
                        let mut query = origin.query_pairs_mut();
                        if let Some(path) = &request.source.path {
                            query.append_pair("path", path);
                        }
                        if let Some(revision) = &request.source.git_ref {
                            query.append_pair("ref", revision);
                        }
                    }
                    Some(origin.into())
                }
                ParsedSkillSourceKind::Git => {
                    return Err("Copy is not supported for git sources".into())
                }
            }
        } else {
            cli_source_arg(&request.source)
        },
        trust_identity,
        trust_confirmed: false,
        allow_reported_source: false,
        save_as_preference: true,
        link_mode: request.link_mode,
        destination: if per_harness {
            skill_studio_core::identity::SkillDestination::PerHarness
        } else {
            skill_studio_core::identity::SkillDestination::Universal
        },
    })
}

/// `ops::install`'s two outcomes, reshaped for the two callers that need to
/// tell them apart: `add_skill` (surfaces `NeedsTrust` as a plain error -
/// see the module doc) and the operation worker (surfaces it as a
/// structured `AddSkillUntrustedSource` phase event instead).
pub(crate) enum InstallAdapterOutcome {
    Result(AddSkillResult),
    NeedsTrust { identity: String },
}

/// The plain-error text `add_skill` returns for `NeedsTrust`: the
/// `SkillStoreInstallFlow`/"Promote to global" call sites (decision in
/// `launch-3-5c.md`: "go through the same adapter") have no operation event
/// stream to read a structured `NeedsTrust` from, so this string - built
/// from the same `UNTRUSTED_DOTAGENTS_SOURCE_MESSAGE` copy the operation
/// flow's toast already uses - is this unit's whole answer for them. Real
/// interactive retry UI for these two entry points is deferred; see
/// `issue-3.5c-followup-a.md`.
pub(crate) fn needs_trust_message(identity: &str) -> String {
    format!(
        "{UNTRUSTED_DOTAGENTS_SOURCE_PREFIX}: {UNTRUSTED_DOTAGENTS_SOURCE_MESSAGE} ({identity})"
    )
}

/// Turns the op's outcome into the sheet's `AddSkillResult`. Link and copy
/// problems the op reports become `warning`, not an error - the install
/// already succeeded and the skill is on disk and usable.
///
/// `pub(crate)`: shared with `skill_add_operation.rs`'s batch worker.
pub(crate) fn finish_install(
    method: AddMethod,
    outcome: InstallOutcome,
    reconcile_warnings: &[String],
) -> InstallAdapterOutcome {
    let tool = match method {
        AddMethod::Copy => "copy",
        AddMethod::Dotagents => "dotagents",
        AddMethod::SkillsSh => "skills-sh",
    };
    let (skill, deployment_path, harness_results) = match outcome {
        InstallOutcome::Installed {
            skill,
            deployment_path,
            harness_results,
            ..
        } => (skill, deployment_path, harness_results),
        InstallOutcome::AlreadyInstalled { skill, .. } => {
            return InstallAdapterOutcome::Result(AddSkillResult {
                name: skill.0,
                tool: tool.to_string(),
                command: format!("ops::install ({tool})"),
                already_installed: true,
                deployments_created: Vec::new(),
                warning: joined_warnings(reconcile_warnings),
            });
        }
        InstallOutcome::NeedsTrust { identity } => {
            return InstallAdapterOutcome::NeedsTrust { identity };
        }
    };

    let mut deployments_created = vec![deployment_path.to_string_lossy().into_owned()];
    let mut warnings = Vec::new();
    for result in harness_results {
        match result {
            InstallHarnessResult::Linked { path, .. }
            | InstallHarnessResult::Copied { path, .. }
                if path == deployment_path => {}
            InstallHarnessResult::Linked { path, .. } => {
                deployments_created.push(path.to_string_lossy().into_owned());
            }
            InstallHarnessResult::Copied {
                harness,
                path,
                link_failed,
            } => {
                if link_failed {
                    warnings.push(format!(
                        "{}: the link failed, so the skill was copied instead",
                        harness.as_str()
                    ));
                }
                deployments_created.push(path.to_string_lossy().into_owned());
            }
            InstallHarnessResult::Skipped { reason, .. } => {
                warnings.push(format!("skipped: {reason}"));
            }
            InstallHarnessResult::ReadsShared { .. } => {}
        }
    }
    warnings.extend(reconcile_warnings.iter().cloned());

    InstallAdapterOutcome::Result(AddSkillResult {
        name: skill.0,
        tool: tool.to_string(),
        command: format!("ops::install ({tool})"),
        already_installed: false,
        deployments_created,
        warning: joined_warnings(&warnings),
    })
}

fn joined_warnings(warnings: &[String]) -> Option<String> {
    (!warnings.is_empty()).then(|| warnings.join("; "))
}

// Review item 11: `add_skill_runs_on_a_blocking_thread_...` only proved
// where the injected `build_runtime` closure ran, not where `install_one`
// itself ran - a future edit could move the `install_one` call out of
// `spawn_blocking` and leave that test green. This thread-local is a
// same-thread relay: a test sets it from inside its `build_runtime` closure
// (which already runs on the `spawn_blocking` worker thread), and
// `install_one`, called synchronously afterward on that same OS thread,
// reads it back and records the thread it is actually running on. Moving
// `install_one` to a different thread than `build_runtime` leaves the probe
// unset, which the test treats as a failure. `#[cfg(test)]` only - zero
// cost and no surface in production.
#[cfg(test)]
thread_local! {
    static INSTALL_ONE_THREAD_PROBE: std::cell::RefCell<Option<std::sync::Arc<std::sync::Mutex<Option<std::thread::ThreadId>>>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_install_one_thread_probe(
    probe: std::sync::Arc<std::sync::Mutex<Option<std::thread::ThreadId>>>,
) {
    INSTALL_ONE_THREAD_PROBE.with(|cell| *cell.borrow_mut() = Some(probe));
}

/// One skill through [`install_many`]. Shared by `add_skill_with_runtime`
/// below and `skill_add_operation.rs`'s single worker.
pub(crate) fn install_one(
    rt: &Runtime,
    request: &AddSkillRequest,
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
    snapshot: Option<&dyn RepoSnapshot>,
) -> Result<InstallAdapterOutcome, CommandError> {
    #[cfg(test)]
    INSTALL_ONE_THREAD_PROBE.with(|cell| {
        if let Some(probe) = cell.borrow().as_ref() {
            *probe
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(std::thread::current().id());
        }
    });
    install_many(rt, std::slice::from_ref(request), fetch, lookup, snapshot)
        .pop()
        .unwrap_or_else(|| Err("install_many returned no result".into()))
}

/// Installs skills, results in request order: gathers `Copy` files
/// (against a batch's shared `snapshot` when given), builds each op request,
/// makes one `ops::install_batch` call - so skills.sh skills of one source
/// cost one `npx skills add` (#687) - then runs `finish_install` on each.
/// The one place the desktop calls the core install.
pub(crate) fn install_many(
    rt: &Runtime,
    requests: &[AddSkillRequest],
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
    snapshot: Option<&dyn RepoSnapshot>,
) -> Vec<Result<InstallAdapterOutcome, CommandError>> {
    install_entries(rt, requests, fetch, lookup, || Ok(snapshot))
}

type PinnedInstall = Option<(InstallOutcome, Vec<String>)>;

pub(crate) fn install_entries<'a>(
    rt: &Runtime,
    requests: &[AddSkillRequest],
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
    mut snapshot: impl FnMut() -> Result<Option<&'a dyn RepoSnapshot>, String>,
) -> Vec<Result<InstallAdapterOutcome, CommandError>> {
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let mut ready = Vec::new();
    let receipts: Vec<Result<PinnedInstall, CommandError>> = requests
        .iter()
        .map(|request| {
            let mut input = build_install_request(request, Vec::new())?;
            if request.method == AddMethod::Copy {
                let pinned = matches!(request.source.kind, ParsedSkillSourceKind::Github)
                    && request.source.git_ref.as_deref().is_some_and(|revision| {
                        matches!(revision.len(), 40 | 64)
                            && revision.bytes().all(|b| b.is_ascii_hexdigit())
                    });
                let root = request_scope_root(request, rt)?;
                let destination = root.join(UNIVERSAL_ROOT_RELATIVE).join(&input.skill.0);
                let mut gather = || {
                    gather_copy_files(
                        &request.source,
                        &root,
                        &destination,
                        fetch,
                        lookup,
                        snapshot()?,
                    )
                };
                if pinned {
                    let result = ops::install_revision_copy(rt, &ctx, input, || {
                        gather().map_err(|message| {
                            skill_studio_core::CoreError::new(
                                skill_studio_core::ErrorCode::ExecutionFailed,
                                message,
                            )
                        })
                    });
                    return super::core_runtime::finish_core_command_reporting(
                        Operation::Install,
                        rt,
                        &ctx,
                        result,
                    )
                    .map(|(outcome, warnings)| Some((outcome, warnings)));
                }
                input.files = gather()?;
            }
            ready.push(input);
            Ok(None)
        })
        .collect();
    let mut installed = ops::install_batch(rt, &ctx, &ready).into_iter();
    // `install_batch` reconciles once for the whole group. Take that warning
    // before each row's envelope does, so every skill that landed keeps it.
    let batch_warnings = ctx.take_warnings();
    let with_batch_warnings = |mut error: CommandError| {
        if !batch_warnings.is_empty() {
            error.message = if error.message.is_empty() {
                batch_warnings.join("; ")
            } else {
                format!("{}; {}", error.message, batch_warnings.join("; "))
            };
        }
        error
    };
    requests
        .iter()
        .zip(receipts)
        .map(|(request, receipt)| {
            let (outcome, warnings) = match receipt {
                Err(error) => return Err(with_batch_warnings(error)),
                Ok(Some(receipt)) => receipt,
                Ok(None) => {
                    let result = installed.next().ok_or_else(|| {
                        with_batch_warnings("install_batch returned too few results".into())
                    })?;
                    match super::core_runtime::finish_core_command_reporting(
                        Operation::Install,
                        rt,
                        &ctx,
                        result,
                    ) {
                        Ok((outcome, _)) => (outcome, batch_warnings.clone()),
                        Err(error) => return Err(with_batch_warnings(error)),
                    }
                }
            };
            Ok(finish_install(request.method, outcome, &warnings))
        })
        .collect()
}

/// The GitHub-facing pair `Copy` needs, same shape `skill_add.rs`'s
/// `resolve_fetch_and_lookup` used - boxed so a real `add_skill` and a test
/// can hand this function the same signature.
pub(crate) type GithubTools = (Box<dyn UpstreamFetch + Send>, Box<dyn CommitLookup + Send>);

/// The command body, run inside `spawn_blocking` - `build_runtime` is
/// injectable so a unit test can prove this whole call, including the
/// runtime build and `ops::install`'s own CLI shell-out, never runs on the
/// calling task (`harness_first_run.rs::detect_with_runtime`'s pattern).
pub(crate) async fn add_skill_with_runtime(
    build_runtime: impl FnOnce() -> Result<Runtime, String> + Send + 'static,
    request: AddSkillRequest,
    github: GithubTools,
) -> Result<AddSkillResult, CommandError> {
    let joined = crate::timing_log::spawn_blocking_in_span(move || {
        let rt = build_runtime()?;
        let (fetch, lookup) = github;
        match install_one(&rt, &request, fetch.as_ref(), lookup.as_ref(), None)? {
            InstallAdapterOutcome::Result(result) => Ok(result),
            InstallAdapterOutcome::NeedsTrust { identity } => Err(CommandError::with_code(
                skill_studio_core::error::ErrorCode::InvalidRequest,
                needs_trust_message(&identity),
            )),
        }
    })
    .await;
    crate::timing_log::join_result_to_err("add_skill", joined)
}

/// The GitHub-facing pair both add commands run with: the real `gh`-backed
/// implementations, or ones that fail with "Run Check for updates first" when `gh`
/// isn't resolvable. Moved from `skill_add.rs`, unchanged.
pub(crate) fn resolve_fetch_and_lookup(app: &tauri::AppHandle) -> Result<GithubTools, String> {
    use tauri::Manager;
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    Ok(
        if let Some(gh_bin) = super::github_lookup::resolve_gh_binary() {
            (
                Box::new(super::skill_fork::RealUpstreamFetch {
                    gh_bin: gh_bin.clone(),
                    cache_dir: app_data.join("skill-studio").join("cache"),
                }),
                Box::new(super::github_lookup::GhCommitLookup { gh_bin }),
            )
        } else {
            let message = "Run Check for updates first".to_string();
            (
                Box::new(Unavailable(message.clone())),
                Box::new(Unavailable(message)),
            )
        },
    )
}

struct Unavailable(String);

impl CommitLookup for Unavailable {
    fn latest_commit(
        &self,
        _repo: &str,
        _path: &str,
        _until: Option<&str>,
    ) -> Result<Option<(String, String)>, String> {
        Err(self.0.clone())
    }
}

impl UpstreamFetch for Unavailable {
    fn fetch_skill_dir(
        &self,
        _repo: &str,
        _path: &str,
        _commit: &str,
        _into: &Path,
    ) -> Result<(), String> {
        Err(self.0.clone())
    }
}

#[tauri::command]
pub async fn add_skill(
    trace: crate::timing_log::IpcTrace,
    request: AddSkillRequest,
    app: tauri::AppHandle,
) -> Result<AddSkillResult, String> {
    let github = resolve_fetch_and_lookup(&app)?;
    crate::timing_log::time_command_async(
        &app,
        trace,
        "add_skill",
        add_skill_with_runtime(super::core_runtime::build_runtime_write, request, github),
    )
    .await
    .map_err(crate::timing_log::CommandError::into_ipc_rejection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::harness::HarnessCatalog;
    use skill_studio_core::ports::{Ports, Runtime};
    use skill_studio_core::RuntimeScope;
    use std::sync::Arc;

    use super::super::test_support::fixture_runtime as test_runtime;

    struct NeverFetch;
    impl UpstreamFetch for NeverFetch {
        fn fetch_skill_dir(&self, _: &str, _: &str, _: &str, _: &Path) -> Result<(), String> {
            panic!("fetch should not have been called");
        }
    }
    struct NeverLookup;
    impl CommitLookup for NeverLookup {
        fn latest_commit(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
        ) -> Result<Option<(String, String)>, String> {
            panic!("lookup should not have been called");
        }
    }
    fn never_github() -> GithubTools {
        (Box::new(NeverFetch), Box::new(NeverLookup))
    }

    fn local_source(dir: &Path, name: &str) -> ParsedSkillSource {
        ParsedSkillSource {
            kind: ParsedSkillSourceKind::Local,
            repo: None,
            path: None,
            git_ref: None,
            skill_name: Some(name.to_string()),
            url: None,
            local_path: Some(dir.to_string_lossy().into_owned()),
        }
    }

    fn copy_request(source_dir: &Path, name: &str) -> AddSkillRequest {
        AddSkillRequest {
            source: local_source(source_dir, name),
            method: AddMethod::Copy,
            destination: SkillDestination::Universal,
            agents: vec![],
            link_mode: skill_studio_core::dto::InstallLinkMode::Link,
            scope: InstallScope::Global,
            project_path: None,
        }
    }

    fn github_source(repo: &str, name: &str) -> ParsedSkillSource {
        ParsedSkillSource {
            kind: ParsedSkillSourceKind::Github,
            repo: Some(repo.to_string()),
            path: None,
            git_ref: None,
            skill_name: Some(name.to_string()),
            url: None,
            local_path: None,
        }
    }

    /// The Skill Store's real request shape (`SkillStoreInstallFlow.tsx`):
    /// `method: "skills-sh"` against a GitHub source.
    fn skills_sh_request(repo: &str, name: &str) -> AddSkillRequest {
        AddSkillRequest {
            source: github_source(repo, name),
            method: AddMethod::SkillsSh,
            destination: SkillDestination::Universal,
            agents: vec![],
            link_mode: skill_studio_core::dto::InstallLinkMode::Link,
            scope: InstallScope::Global,
            project_path: None,
        }
    }

    /// "Promote to global"'s real method (`skill-location-actions.ts:227`)
    /// is `copy` against a `local` source, which never carries a repository
    /// identity to gate (`normalize_dotagents_source_identity` returns
    /// `None` for `Local` - promoting an already-installed local skill has
    /// nothing remote left to trust). This helper instead pairs `Copy` with
    /// a GitHub source, the only shape that exercises the same `trust_identity`
    /// threading `build_install_request` now does for `Copy`/`SkillsSh` (item
    /// 4): a Copy install of an *un-promoted* GitHub source still needs the
    /// same gate. See the module's test for the exact deviation this covers.
    fn copy_github_request(repo: &str, name: &str) -> AddSkillRequest {
        let mut request = skills_sh_request(repo, name);
        request.method = AddMethod::Copy;
        request
    }

    /// A `UpstreamFetch`/`CommitLookup` pair that actually succeeds, for a
    /// `Copy` request whose files are gathered before `ops::install`'s trust
    /// check runs (unlike `Dotagents`/`SkillsSh`, `Copy` always reads its
    /// source first - see `install_one`), so `NeverFetch`/`NeverLookup` would
    /// panic on it even when the write itself is later refused.
    struct StubFetch;
    impl UpstreamFetch for StubFetch {
        fn fetch_skill_dir(
            &self,
            _repo: &str,
            _path: &str,
            _commit: &str,
            into: &Path,
        ) -> Result<(), String> {
            super::super::test_support::write_skill(into, "visual-recap");
            Ok(())
        }
    }
    struct StubLookup;
    impl CommitLookup for StubLookup {
        fn latest_commit(
            &self,
            _repo: &str,
            _path: &str,
            _until: Option<&str>,
        ) -> Result<Option<(String, String)>, String> {
            Ok(Some((
                "deadbeef".to_string(),
                "2024-01-01T00:00:00Z".to_string(),
            )))
        }
    }
    /// Answers only for the repo root, like GitHub for a store install's
    /// bare skill name when the skill lives at `skills/<name>`.
    struct RootOnlyLookup;
    impl CommitLookup for RootOnlyLookup {
        fn latest_commit(
            &self,
            _repo: &str,
            path: &str,
            _until: Option<&str>,
        ) -> Result<Option<(String, String)>, String> {
            Ok(path
                .is_empty()
                .then(|| ("headsha".to_string(), "2024-01-01T00:00:00Z".to_string())))
        }
    }
    struct RecordingFetch(std::sync::Mutex<Option<String>>);
    impl UpstreamFetch for RecordingFetch {
        fn fetch_skill_dir(
            &self,
            _repo: &str,
            _path: &str,
            commit: &str,
            into: &Path,
        ) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(commit.to_string());
            super::super::test_support::write_skill(into, "find-bugs");
            Ok(())
        }
    }

    /// Flow: a Copy install from the store sends `path: "find-bugs"` with no
    /// ref, and GitHub has no commit for that path because the skill lives
    /// at `skills/find-bugs`. Expect the files read from the tarball at the
    /// repo's latest commit. Catches an install that fails with "Could not
    /// determine the skill's latest commit" before the by-name search runs.
    #[test]
    fn copy_install_of_a_bare_skill_name_fetches_the_repo_head_when_the_path_has_no_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut source = github_source("getsentry/skills", "find-bugs");
        source.path = Some("find-bugs".to_string());
        let fetch = RecordingFetch(std::sync::Mutex::new(None));

        let files = gather_copy_files(
            &source,
            tmp.path(),
            &tmp.path().join("dest"),
            &fetch,
            &RootOnlyLookup,
            None,
        )
        .unwrap();

        assert_eq!(fetch.0.lock().unwrap().as_deref(), Some("headsha"));
        assert!(!files.is_empty(), "the skill's files must be read");
    }

    fn stub_github() -> GithubTools {
        (Box::new(StubFetch), Box::new(StubLookup))
    }

    /// `add_skill_runs_on_a_blocking_thread_not_the_ui_task_or_names_the_task_it_blocks`:
    /// same shape as `harness_first_run.rs`'s
    /// `detect_runs_the_probes_on_a_blocking_thread...` - the runtime-builder
    /// closure records the OS thread it ran on; under a `current_thread`
    /// Tokio runtime the test task is the only async worker, so a build that
    /// happened anywhere else must have gone through `spawn_blocking`. Fails
    /// (red-checked) if `add_skill_with_runtime` calls `build_runtime` or
    /// `ops::install` directly on the calling task instead of inside
    /// `spawn_blocking`.
    ///
    /// The `build_runtime` closure alone only proves where *it* ran - review
    /// item 11 - so this also arms `install_one`'s own
    /// `INSTALL_ONE_THREAD_PROBE` from inside that closure (which already
    /// runs on the `spawn_blocking` worker thread) and asserts `install_one`
    /// recorded a thread at all, and that it is the same one.
    #[tokio::test(flavor = "current_thread")]
    async fn add_skill_runs_on_a_blocking_thread_not_the_ui_task_or_names_the_task_it_blocks() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let source_dir = tmp.path().join("source");
        std::fs::create_dir_all(&home).unwrap();
        super::super::test_support::write_skill(&source_dir, "find-bugs");

        let rt = test_runtime(&home);
        let request = copy_request(&source_dir, "find-bugs");

        let test_task_thread = std::thread::current().id();
        let build_thread = Arc::new(std::sync::Mutex::new(None));
        let record_build_thread = Arc::clone(&build_thread);
        let install_thread = Arc::new(std::sync::Mutex::new(None));
        let record_install_thread = Arc::clone(&install_thread);

        let result = add_skill_with_runtime(
            move || {
                *record_build_thread.lock().unwrap() = Some(std::thread::current().id());
                set_install_one_thread_probe(record_install_thread);
                Ok(rt)
            },
            request,
            never_github(),
        )
        .await
        .unwrap();

        assert_eq!(result.name, "find-bugs");
        let recorded = build_thread
            .lock()
            .unwrap()
            .expect("the runtime builder never ran");
        assert_ne!(
            recorded, test_task_thread,
            "ops::install ran on the calling task ({test_task_thread:?}) instead of a \
             spawn_blocking pool thread"
        );
        let install_recorded = install_thread
            .lock()
            .unwrap()
            .expect("install_one never ran on the spawn_blocking worker thread");
        assert_eq!(
            install_recorded, recorded,
            "install_one ran on a different thread than build_runtime, so it did not run \
             inside the same spawn_blocking call"
        );
    }

    /// `store_install_of_an_untrusted_skills_sh_source_or_names_needs_trust_as_a_plain_error`:
    /// the Skill Store's real request (`SkillStoreInstallFlow.tsx:129`) is
    /// `method: "skills-sh"`, not `Dotagents` - fixed per review item 4/12, so
    /// this proves `build_install_request`'s explicit `trust_identity` for
    /// `SkillsSh` (not just core's own built-in `Dotagents` gate) reaches the
    /// prompt. The Store install flow has no operation event stream to read a
    /// structured `NeedsTrust` from (see the module doc), so it must see the
    /// same plain-error text `add_skill` returns for every other caller.
    #[tokio::test]
    async fn store_install_of_an_untrusted_skills_sh_source_or_names_needs_trust_as_a_plain_error()
    {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let rt = test_runtime(&home);
        let request = skills_sh_request("kentcdodds/kcd-skills", "visual-recap");

        let error = add_skill_with_runtime(move || Ok(rt), request, never_github())
            .await
            .unwrap_err()
            .message;

        assert!(
            error.starts_with(UNTRUSTED_DOTAGENTS_SOURCE_PREFIX),
            "unexpected error: {error}"
        );
        assert!(error.contains("kentcdodds/kcd-skills"), "{error}");
    }

    /// `confirm_add_skill_trust_retries_the_same_request_and_installs_or_names_the_changed_field`:
    /// replaces the dropped `trusted_retry_uses_the_same_request` (see
    /// `skill_add_operation.rs`'s own doc on why that one was cut) - a
    /// `Copy` install can be retried end to end with only this adapter's own
    /// fakes, unlike a `Dotagents`/`SkillsSh` retry which needs a real `npx`.
    /// First call is refused with `NeedsTrust`; recording trust the same way
    /// `confirm_add_skill_trust` does, then retrying the identical request
    /// with `trust_confirmed` true, must install.
    #[tokio::test]
    async fn confirm_add_skill_trust_retries_the_same_request_and_installs_or_names_the_changed_field(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let request = copy_github_request("kentcdodds/kcd-skills", "visual-recap");

        let rt = test_runtime(&home);
        let first_error = add_skill_with_runtime(move || Ok(rt), request.clone(), stub_github())
            .await
            .unwrap_err()
            .message;
        assert!(
            first_error.starts_with(UNTRUSTED_DOTAGENTS_SOURCE_PREFIX),
            "unexpected error: {first_error}"
        );
        assert!(
            first_error.contains("kentcdodds/kcd-skills"),
            "{first_error}"
        );

        super::super::skill_trust_policy::record_trusted_dotagents_source(
            &home,
            "kentcdodds/kcd-skills",
        )
        .unwrap();

        let rt = test_runtime(&home);
        let result = add_skill_with_runtime(move || Ok(rt), request, stub_github())
            .await
            .unwrap_or_else(|e| panic!("retry after trust should have installed, or names the field it still refused: {e}"));
        assert_eq!(result.name, "visual-recap");
    }

    // Review item 1: the deleted `skill_add.rs`'s four local-Copy-source
    // guard tests, restored against `gather_copy_files` directly (the guard
    // now lives in `guard_local_copy_source`, called from there before any
    // read) rather than the whole `add_skill` flow those originally ran
    // through - `gather_copy_files` is the one shared choke point both
    // `add_skill` and the background operation worker call through, so a
    // test here covers both.

    fn never_fetch_lookup() -> (NeverFetch, NeverLookup) {
        (NeverFetch, NeverLookup)
    }

    /// `local_copy_of_a_home_ancestor_is_refused_before_any_read_or_names_the_path`
    #[test]
    fn local_copy_of_a_home_ancestor_is_refused_before_any_read_or_names_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("SKILL.md"), "body").unwrap();
        let source = local_source(&home, "nested-copy");
        let destination = home.join(".agents/skills/nested-copy");
        let (fetch, lookup) = never_fetch_lookup();

        let error =
            gather_copy_files(&source, &home, &destination, &fetch, &lookup, None).unwrap_err();

        assert!(error.contains(&home.display().to_string()), "{error}");
        assert!(!home.join(".agents").exists());
    }

    /// `local_copy_of_a_symlink_into_a_destination_ancestor_is_refused_or_names_the_resolved_path`
    #[cfg(unix)]
    #[test]
    fn local_copy_of_a_symlink_into_a_destination_ancestor_is_refused_or_names_the_resolved_path() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let source_link = tmp.path().join("source-link");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("SKILL.md"), "body").unwrap();
        std::os::unix::fs::symlink(&home, &source_link).unwrap();
        let source = local_source(&source_link, "nested-copy");
        let destination = home.join(".agents/skills/nested-copy");
        let (fetch, lookup) = never_fetch_lookup();

        let error =
            gather_copy_files(&source, &home, &destination, &fetch, &lookup, None).unwrap_err();

        assert!(error.contains(&home.display().to_string()), "{error}");
        assert!(!home.join(".agents").exists());
    }

    /// `local_copy_of_the_destination_itself_is_refused_without_a_write_or_names_the_path`
    #[test]
    fn local_copy_of_the_destination_itself_is_refused_without_a_write_or_names_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let source = home.join(".agents/skills/existing");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("SKILL.md"), "body").unwrap();
        let parsed_source = local_source(&source, "existing");
        let (fetch, lookup) = never_fetch_lookup();

        let error =
            gather_copy_files(&parsed_source, &home, &source, &fetch, &lookup, None).unwrap_err();

        assert!(error.contains(&source.display().to_string()), "{error}");
        assert_eq!(
            std::fs::read_to_string(source.join("SKILL.md")).unwrap(),
            "body"
        );
        assert_eq!(
            std::fs::read_dir(source.parent().unwrap()).unwrap().count(),
            1
        );
    }

    /// `per_harness_request_names_only_the_ticked_harnesses_and_no_shared_folder_or_writes_a_copy_the_user_left_out`:
    /// a per-harness request for Codex must reach the core as `PerHarness`
    /// with Codex alone; the `universal` id a Universal request always adds
    /// would write the shared folder. Fails when the shared id stays in, or
    /// the destination is lost on the way to the core.
    #[test]
    fn per_harness_request_names_only_the_ticked_harnesses_and_no_shared_folder_or_writes_a_copy_the_user_left_out(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let mut per_harness = copy_request(tmp.path(), "find-bugs");
        per_harness.destination = SkillDestination::PerHarness;
        per_harness.agents = vec![AgentId::Codex];
        let universal = AddSkillRequest {
            destination: SkillDestination::Universal,
            ..copy_request(tmp.path(), "find-bugs")
        };

        let per_harness_req = build_install_request(&per_harness, Vec::new()).unwrap();
        let universal_req = build_install_request(&universal, Vec::new()).unwrap();

        assert_eq!(
            per_harness_req.destination,
            skill_studio_core::identity::SkillDestination::PerHarness
        );
        assert_eq!(
            per_harness_req
                .harnesses
                .iter()
                .map(skill_studio_core::identity::AgentId::as_str)
                .collect::<Vec<_>>(),
            vec!["codex"]
        );
        assert_eq!(
            universal_req
                .harnesses
                .iter()
                .map(skill_studio_core::identity::AgentId::as_str)
                .collect::<Vec<_>>(),
            vec!["universal"]
        );
    }

    /// Stands in for `npx skills add`: writes every `--skill` it names into
    /// the shared folder, and records each call.
    struct WritingSkillsCli {
        home: PathBuf,
        calls: std::sync::Mutex<Vec<Vec<String>>>,
    }

    impl skill_studio_core::ports::ProcessSpawner for WritingSkillsCli {
        fn run(
            &self,
            spec: &skill_studio_core::ports::ProcessSpec,
            _cancel: &dyn skill_studio_core::ports::CancelToken,
        ) -> Result<skill_studio_core::ports::ProcessOutput, skill_studio_core::CoreError> {
            self.calls.lock().unwrap().push(spec.args.clone());
            let root = spec.cwd.clone().unwrap_or_else(|| self.home.clone());
            for pair in spec.args.windows(2).filter(|w| w[0] == "--skill") {
                let dir = root.join(UNIVERSAL_ROOT_RELATIVE).join(&pair[1]);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    dir.join("SKILL.md"),
                    format!("---\nname: {}\ndescription: added\n---\n", pair[1]),
                )
                .unwrap();
            }
            Ok(skill_studio_core::ports::ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
            })
        }
    }

    /// Flow: Claude's split folder is read-only and an outside skill waits
    /// for a link; a Copy install then fails writing into the shared folder.
    /// Expectation: the failed install message still names the folder
    /// warning. Catches draining batch warnings before a `?` on the error.
    #[test]
    fn a_failed_batch_install_still_names_a_folder_warning() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        super::super::test_support::write_skill(&home.join(".agents/skills/alpha"), "alpha");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::os::unix::fs::symlink("../.agents/skills", home.join(".claude/skills")).unwrap();
        let rt = test_runtime(home);
        let ctx = skill_studio_core::ports::OpContext::uncancellable(
            skill_studio_core::identity::CorrelationId("install-warn".into()),
        );
        skill_studio_core::ops_materialize::convert_root(
            &rt,
            &ctx,
            &skill_studio_core::ops_materialize::ConvertRootRequest {
                root: home.join(".claude/skills"),
                harness: skill_studio_core::identity::AgentId::parse("claude-code").unwrap(),
            },
        )
        .unwrap();
        let outside = home.join(".agents/skills/delta");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("SKILL.md"),
            "---\nname: delta\ndescription: outside\n---\n",
        )
        .unwrap();
        let claude = home.join(".claude/skills");
        let shared = home.join(".agents/skills");
        let claude_mode = std::fs::metadata(&claude).unwrap().permissions().mode();
        let shared_mode = std::fs::metadata(&shared).unwrap().permissions().mode();
        let restore = |path: &std::path::Path, mode: u32| {
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            perms.set_mode(mode);
            let _ = std::fs::set_permissions(path, perms);
        };
        let make_readonly = |path: &std::path::Path| {
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o555);
            std::fs::set_permissions(path, perms).unwrap();
        };
        make_readonly(&claude);
        make_readonly(&shared);

        let source = tmp.path().join("src/epsilon");
        super::super::test_support::write_skill(&source, "epsilon");
        let results = install_many(
            &rt,
            &[copy_request(&source, "epsilon")],
            &NeverFetch,
            &NeverLookup,
            None,
        );

        let Err(err) = &results[0] else {
            restore(&claude, claude_mode);
            restore(&shared, shared_mode);
            panic!("expected a failed install with a folder warning");
        };
        let ok = err.message.contains("Could not update") || err.message.contains(".claude/skills");
        restore(&claude, claude_mode);
        restore(&shared, shared_mode);
        assert!(
            ok,
            "failed install must keep the folder warning: {}",
            err.message
        );
    }

    /// `install_many_adds_skills_sh_skills_of_one_repo_with_one_npx_call_or_names_the_extra_calls`
    /// (#687): the Add Skill sheet's multi-skill add of three skills from one
    /// repo runs one `npx skills add` with three `--skill` flags. Fails with
    /// three calls when the batch installs one skill at a time.
    #[test]
    fn install_many_adds_skills_sh_skills_of_one_repo_with_one_npx_call_or_names_the_extra_calls() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        super::super::skill_trust_policy::record_trusted_dotagents_source(home, "owner/pack")
            .unwrap();
        let cli = Arc::new(WritingSkillsCli {
            home: home.to_path_buf(),
            calls: std::sync::Mutex::new(Vec::new()),
        });
        let scope = RuntimeScope::fixture(home.to_path_buf());
        let db_path = scope.history_root.join("events.sqlite3");
        let mut ports: Ports = skill_studio_host::default_ports_with_history(
            home.join("leases"),
            Arc::new(HarnessCatalog::builtin()),
            db_path,
        );
        ports.spawner = Some(cli.clone());
        ports.tools = None;
        let mut rt = Runtime::new(&scope, ports).unwrap();
        let requests: Vec<AddSkillRequest> = ["alpha", "bravo", "charlie"]
            .iter()
            .map(|name| skills_sh_request("owner/pack", name))
            .collect();

        let results = install_many(&rt, &requests, &NeverFetch, &NeverLookup, None);

        for result in &results {
            assert!(
                matches!(result, Ok(InstallAdapterOutcome::Result(_))),
                "{:?}",
                result.as_ref().err()
            );
        }
        rt.ports.tools = Some(Arc::new(
            skill_studio_host::PathToolLookup::with_search_dirs(Vec::new()),
        ));
        let repeated = install_many(&rt, &requests, &NeverFetch, &NeverLookup, None);
        assert_eq!(repeated.len(), requests.len());
        for result in repeated {
            let Ok(InstallAdapterOutcome::Result(receipt)) = result else {
                panic!("a repeated Add should return the installed skill");
            };
            assert!(receipt.deployments_created.is_empty());
            assert!(home
                .join(".agents/skills")
                .join(receipt.name)
                .join("SKILL.md")
                .is_file());
        }
        let edited = home.join(".agents/skills/bravo/SKILL.md");
        std::fs::write(&edited, "My local edit").unwrap();
        let retried = install_many(&rt, &requests, &NeverFetch, &NeverLookup, None);
        assert!(
            matches!(retried[0], Ok(InstallAdapterOutcome::Result(ref r)) if r.already_installed)
        );
        assert!(retried[1].is_err());
        assert!(
            matches!(retried[2], Ok(InstallAdapterOutcome::Result(ref r)) if r.already_installed)
        );
        assert_eq!(std::fs::read_to_string(edited).unwrap(), "My local edit");
        let calls = cli.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "{calls:?}");
        for name in ["alpha", "bravo", "charlie"] {
            assert!(
                calls[0].windows(2).any(|w| w == ["--skill", name]),
                "{calls:?}"
            );
        }
    }
}
