//! Invocation checks and journaled edits for all installed copies.
use crate::dto::DriftState;
use crate::frontmatter::InvocationPolicy;
use crate::identity::Fingerprint;
use crate::identity::{AgentId, DeploymentId, DeploymentMutability, EventId, PlanId, SkillName};
use crate::ops::{Operation, Outcome};
use crate::ports::{MutationSession, OpContext, PlanStatus, Runtime};
use crate::view::ViewList;
use crate::{CoreError, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
/// Check a scope or set invocation for one skill.
pub struct InvocationRequest {
    /// The name of the folder that holds `SKILL.md`; required for writes.
    pub skill: Option<SkillName>,
    /// Absent checks only. A policy writes all copies of the named skill.
    pub policy: Option<InvocationPolicy>,
    /// Desktop edits one exact copy.
    pub deployment_id: Option<DeploymentId>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
/// Effective model invocation support for one harness.
pub enum InvocationMode {
    /// Only explicit invocation.
    Manual,
    /// Model invocation is allowed.
    Auto,
    /// No verified skill-owned control.
    Unsupported,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
/// One harness reading an installed copy.
pub struct InvocationDeployment {
    /// Installed copy identity.
    pub deployment_id: DeploymentId,
    /// Harness that reads this copy.
    pub harness: AgentId,
    /// Copy directory.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
    /// Mode this harness reads.
    pub mode: InvocationMode,
    /// Why the harness cannot use this copy now, whatever its mode says. Not
    /// in the JSON; `scan` has it.
    #[serde(skip)]
    #[schemars(skip)]
    pub off: Option<CopyOff>,
}

/// Why an installed copy is out of reach of a harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOff {
    /// Parked for every harness.
    Parked,
    /// Turned off for this harness.
    TurnedOff,
    /// A link whose target is missing.
    BrokenLink,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
/// Invocation agreement across a skill's copies.
pub struct SkillInvocationReport {
    /// Installed skill name.
    pub skill: SkillName,
    /// Per-harness modes.
    pub deployments: Vec<InvocationDeployment>,
    /// One harness reads this skill as auto and another as manual; `unsupported` does not count.
    pub mismatch: bool,
    /// Agents that load a copy, also those that read another agent's folder
    /// and have no row here. Not in the JSON; `scan` has it.
    #[serde(skip)]
    #[schemars(skip)]
    pub loaded_by: Vec<AgentId>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
/// Scope invocation report and undo event ids.
pub struct InvocationReport {
    /// Checked skills.
    pub skills: Vec<SkillInvocationReport>,
    /// Changes that can be undone through `restore_event`.
    pub event_ids: Vec<EventId>,
    /// Whether the check read every skill folder. Not in the JSON, which
    /// says `partial` as its status. A change is never partial.
    #[serde(skip)]
    #[schemars(skip)]
    pub completeness: crate::dto::Completeness,
}
impl Outcome for InvocationReport {
    const LISTS: &'static [ViewList<'static>] = &[ViewList::new("/skills", &["/skill"])];

    fn status(&self) -> crate::ops::OpStatus {
        self.completeness.into()
    }

    fn event_ids(&self) -> Vec<EventId> {
        self.event_ids.clone()
    }
}

/// Check invocation, or set both skill-owned controls under the write lease.
pub fn invocation(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InvocationRequest,
) -> Result<InvocationReport, CoreError> {
    let mut event_ids = Vec::new();
    rt.run(Operation::Invocation, ctx, || {
        if let Some(policy) = req.policy {
            let skill = req.skill.clone().ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidRequest,
                    "choose a skill to set invocation",
                )
            })?;
            let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&skill))?;
            let targets: Vec<_> = session
                .fresh
                .skills
                .iter()
                .filter(|s| s.name == skill)
                .flat_map(|s| &s.deployments)
                .filter(|d| req.deployment_id.as_ref().is_none_or(|id| id == &d.id))
                .cloned()
                .collect();
            if !session.fresh.skills.iter().any(|s| s.name == skill) {
                return Err(crate::missing_skill::missing_skill(rt, ctx, &skill.0));
            }
            if targets.is_empty() {
                return Err(session
                    .fresh
                    .missing_target(format_args!("matching installed copy of {skill}")));
            }
            let fs = rt.ports.fs.as_ref();
            let mut edits = Vec::new();
            for d in &targets {
                let dir = fs
                    .canonicalize(&d.path)
                    .map_err(|e| CoreError::io(&d.path, e))?;
                crate::ports::confine(&rt.scope, fs, &dir)?;
                let mut owner =
                    folder_owner(fs, &session.fresh, &dir).or((!is_link(d)).then(|| d.clone()));
                if owner.is_none() {
                    // A link can point at a skill folder with another name,
                    // which a scan for this name does not hold. Scan every
                    // skill under the lease already held.
                    session.fresh =
                        crate::ops::scan_inner(rt, ctx, &crate::dto::ScanRequest::default())?;
                    owner = folder_owner(fs, &session.fresh, &dir);
                }
                let Some(owner) = owner else {
                    return Err(
                        CoreError::new(ErrorCode::Unsupported, "skill is read only").at(&dir)
                    );
                };
                if crate::ops::plugin_owns_path(rt, &dir)
                    || owner.plugin.is_some()
                    || (owner.mutability != DeploymentMutability::Mutable
                        && !matches!(
                            owner.owner_kind,
                            crate::identity::LifecycleOwnerKind::Manual
                                | crate::identity::LifecycleOwnerKind::InRepo
                        ))
                {
                    return Err(
                        CoreError::new(ErrorCode::Unsupported, "skill is read only").at(&dir)
                    );
                }
                if edits.iter().any(|(path, _, _)| path == &dir) {
                    continue;
                }
                let writes = plan_setting_writes(fs, &dir, policy)?;
                edits.push((dir, owner, writes));
            }
            for (dir, d, writes) in edits {
                let Some(((primary, _, primary_text), secondary)) = writes.split_first() else {
                    continue;
                };
                let paths: Vec<_> = writes.iter().map(|(path, _, _)| path.clone()).collect();
                let id = rt.ports.ids.next_event_id();
                let manifest = session.store.backup_paths(&session.guard, &id, &paths)?;
                let fingerprint = manifest
                    .entries
                    .iter()
                    .find(|entry| entry.original == *primary)
                    .and_then(|entry| entry.fingerprint.as_ref());
                // The inverse guards the bytes we intend to publish. A concurrent edit
                // after the write must never become part of the expected Undo state.
                let post: Vec<_> = secondary
                    .iter()
                    .map(|(path, _, text)| {
                        (
                            path.clone(),
                            Ok(Some(crate::events::file_fingerprint(text.as_bytes()))),
                        )
                    })
                    .collect();
                let mut inverse = crate::events::with_secondary_post(
                    crate::events::restore_backup_inverse(
                        primary,
                        fingerprint,
                        Some(&crate::events::file_fingerprint(primary_text.as_bytes())),
                    ),
                    &post,
                );
                inverse["invocation_files"] = true.into();
                session.store.record(
                    &session.guard,
                    &id,
                    &crate::events::EventDraft {
                        kind: crate::events::EventKind::InvocationChange,
                        skill: skill.clone(),
                        harness: d.harness,
                        scope: Some(crate::ops::scope_label(&d.root.scope).to_owned()),
                        project_path: match d.root.scope {
                            crate::identity::RootScope::Global => None,
                            crate::identity::RootScope::Project(project) => Some(project.0),
                        },
                        payload: serde_json::json!({"deployment_id":d.id, "policy":policy}),
                        inverse: Some(inverse),
                        backup_dir: Some(manifest.backup_dir),
                    },
                )?;
                write_setting(rt, &session, PlanId(id.0.clone()), &dir, writes)?;
                session.store.finish(
                    &session.guard,
                    &id,
                    crate::events::EventStatus::Done,
                    None,
                )?;
                event_ids.push(id);
            }
            session.finish(rt, ctx);
        }
        let inventory = crate::ops::scan(
            rt,
            ctx,
            &crate::dto::ScanRequest {
                skills: req.skill.iter().cloned().collect(),
                timings: false,
                ..Default::default()
            },
        )?;
        if let Some(skill) = req.skill.as_ref().filter(|_| inventory.skills.is_empty()) {
            return Err(crate::missing_skill::missing_skill(rt, ctx, &skill.0));
        }
        let completeness = if req.policy.is_some() {
            crate::dto::Completeness::Complete
        } else {
            inventory.completeness
        };
        let mut skills = Vec::new();
        for skill in inventory.skills {
            let mut rows = Vec::new();
            let agents = rt.ports.catalog.facts.iter().filter(|facts| {
                let mut copies = skill.deployments.iter();
                copies.any(|d| crate::ops_skill_links::agent_loads_copy(d, facts))
            });
            let loaded_by = agents.map(|facts| facts.id.clone()).collect();
            for d in skill.deployments {
                for read in deployment_invocation(rt, &d) {
                    rows.push(read?);
                }
            }
            let reads = |mode| rows.iter().any(|row| row.mode == mode);
            skills.push(SkillInvocationReport {
                skill: skill.name,
                mismatch: reads(InvocationMode::Manual) && reads(InvocationMode::Auto),
                deployments: rows,
                loaded_by,
            });
        }
        Ok(InvocationReport {
            skills,
            event_ids: std::mem::take(&mut event_ids),
            completeness,
        })
    })
    .map_err(|error| error.with_completed_events(event_ids))
}

/// A file, what it held when it was read, and its new text.
pub(crate) type SettingWrite = (PathBuf, crate::fsops::ReadStamp, String);

/// The writes that put `policy` into the skill folder `dir`, a real path.
/// Leaves out a file that already says it.
pub(crate) fn plan_setting_writes(
    fs: &dyn crate::ports::ScopeFs,
    dir: &Path,
    policy: InvocationPolicy,
) -> Result<Vec<SettingWrite>, CoreError> {
    let agents = dir.join("agents");
    if fs
        .symlink_metadata(&agents)
        .is_ok_and(|facts| facts.kind == crate::ports::FileKind::Symlink)
    {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "Agent settings are linked; edit their owner.",
        )
        .at(&agents));
    }
    let root = crate::fsops::Root::open(fs, dir.to_path_buf())
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    let mut writes = Vec::new();
    for (name, is_md) in [("SKILL.md", true), ("agents/openai.yaml", false)] {
        let path = dir.join(name);
        root.confine(Path::new(name))
            .map_err(|e| CoreError::new(ErrorCode::InvalidRequest, e.to_string()))?;
        if fs
            .symlink_metadata(&path)
            .is_ok_and(|f| f.kind == crate::ports::FileKind::Symlink)
        {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                "invocation file is a symlink; edit its owner",
            )
            .at(&path));
        }
        let stamp = crate::fsops::read_stamp(fs, &path)
            .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
        let bytes = match fs.read_capped(&path, crate::ops::SKILL_MD_MAX_BYTES) {
            Ok(bytes) => bytes,
            Err(e) if !is_md && e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(CoreError::io(&path, e)),
        };
        let text = String::from_utf8(bytes)
            .map_err(|e| CoreError::new(ErrorCode::InvalidRequest, e.to_string()).at(&path))?;
        let updated = if is_md {
            crate::invocation::rewrite_invocation_frontmatter(&text, policy)
        } else {
            crate::invocation::rewrite_codex_yaml(&text, policy == InvocationPolicy::UserOnly)
        }
        .map_err(|e| CoreError::new(ErrorCode::InvalidRequest, e).at(&path))?;
        if updated != text {
            writes.push((path, stamp, updated));
        }
    }
    Ok(writes)
}

/// Carries out [`plan_setting_writes`] for `dir`. The caller has recorded the
/// event that can undo them.
pub(crate) fn write_setting(
    rt: &Runtime,
    session: &MutationSession,
    plan_id: PlanId,
    dir: &Path,
    writes: Vec<SettingWrite>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    crate::ops_install::ensure_journal_root(rt, &session.guard, fs)?;
    let journal = crate::journal::FsJournal::new(
        crate::ops_install::journal_root(&rt.scope.home.lexical),
        rt.ports.fs.clone(),
    );
    // The write root is the folder above the skill, so a file the
    // journal keeps after an interrupted rollback stays outside it.
    let write_root = dir.parent().unwrap_or(dir).to_path_buf();
    let root = crate::fsops::Root::open(fs, write_root.clone())
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    let plan = crate::journal::PlanWriter::begin(
        &journal,
        &session.guard,
        plan_id,
        rt.ports.clock.now(),
        "invocation",
        write_root.clone(),
        Vec::new(),
    )?;
    let agents_dir = dir.join("agents");
    if writes
        .iter()
        .any(|(path, _, _)| path.parent() == Some(&agents_dir))
    {
        let agents = crate::ports::confine(&rt.scope, fs, &agents_dir)?;
        fs.create_dir_all(&session.guard, &agents)
            .map_err(|e| CoreError::io(&agents_dir, e))?;
    }
    for (path, stamp, text) in writes {
        crate::fsops::write_file(
            &root,
            &plan,
            path.strip_prefix(&write_root)
                .map_err(|e| CoreError::new(ErrorCode::InvalidRequest, e.to_string()))?,
            text.as_bytes(),
            &stamp,
        )
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    }
    plan.finish(PlanStatus::Done)?;
    Ok(())
}

/// Agents whose manual-only switch is `disable-model-invocation: true` in
/// `SKILL.md` and nothing else. Grok Build: measured with 2.0.31, where an
/// open session drops the skill from the model's list and `/name` still runs it.
pub(crate) fn manual_only_is_a_header_flag(harness: &str) -> bool {
    matches!(
        harness,
        AgentId::CLAUDE_CODE | AgentId::PI | AgentId::CURSOR | AgentId::GROK_BUILD
    )
}

pub(crate) fn opencode_manual_only(d: &crate::dto::DeploymentDto) -> bool {
    let manual = d
        .frontmatter
        .as_ref()
        .is_some_and(|f| f.disable_model_invocation == Some(true));
    d.frontmatter
        .as_ref()
        .and_then(|f| f.metadata.as_ref())
        .and_then(|m| m.get("opencode/autoinvoke"))
        .and_then(|v| match v {
            crate::yaml::Value::Bool(b) => Some(*b),
            crate::yaml::Value::U64(n @ (0 | 1)) => Some(*n == 1),
            crate::yaml::Value::I64(n @ (0 | 1)) => Some(*n == 1),
            _ => None,
        })
        .map_or(manual, |auto| !auto)
}

/// How each agent that reads this copy's folder invokes it, also when the
/// copy is off or parked now ([`InvocationDeployment::off`]).
pub(crate) fn deployment_invocation<'a>(
    rt: &'a Runtime,
    d: &'a crate::dto::DeploymentDto,
) -> impl Iterator<Item = Result<InvocationDeployment, CoreError>> + 'a {
    // A parked copy with no agent of its own came from the shared folder.
    let parked_shared = d.harness.is_none() && d.root.kind == crate::identity::RootKind::Parked;
    rt.ports
        .catalog
        .facts
        .iter()
        .filter(move |facts| {
            crate::harness::deployment_visible_to(d, facts)
                || parked_shared && facts.reads_universal_root.is_yes()
        })
        .map(move |facts| invocation_for_reader(rt, d, facts))
}

/// [`deployment_invocation`] for the agents that load the copy now, so a
/// control file nobody uses cannot fail the read.
pub(crate) fn copy_reader_modes<'a>(
    rt: &'a Runtime,
    d: &'a crate::dto::DeploymentDto,
) -> impl Iterator<Item = Result<InvocationDeployment, CoreError>> + 'a {
    rt.ports
        .catalog
        .facts
        .iter()
        .filter(move |facts| crate::ops_skill_links::agent_loads_copy(d, facts))
        .map(move |facts| invocation_for_reader(rt, d, facts))
}

fn invocation_for_reader(
    rt: &Runtime,
    d: &crate::dto::DeploymentDto,
    facts: &crate::harness::HarnessFacts,
) -> Result<InvocationDeployment, CoreError> {
    let manual = match facts.id.as_str() {
        id if manual_only_is_a_header_flag(id) => Some(
            d.frontmatter
                .as_ref()
                .is_some_and(|f| f.disable_model_invocation == Some(true)),
        ),
        AgentId::OPEN_CODE => Some(opencode_manual_only(d)),
        AgentId::CODEX => Some(codex_manual_only(rt, d)?),
        _ => None,
    };
    let mode = match manual {
        Some(true) => InvocationMode::Manual,
        Some(false) => InvocationMode::Auto,
        None => InvocationMode::Unsupported,
    };
    let off = if d.root.kind == crate::identity::RootKind::Parked {
        Some(CopyOff::Parked)
    } else if d.symlink_is_broken {
        Some(CopyOff::BrokenLink)
    } else if crate::ops_skill_links::off_for(d, facts) {
        Some(CopyOff::TurnedOff)
    } else {
        None
    };
    Ok(InvocationDeployment {
        off,
        deployment_id: d.id.clone(),
        harness: facts.id.clone(),
        path: d.path.clone(),
        mode,
    })
}

fn codex_manual_only(rt: &Runtime, d: &crate::dto::DeploymentDto) -> Result<bool, CoreError> {
    let bytes = match rt.ports.fs.read_capped(
        &d.path.join("agents/openai.yaml"),
        crate::ops::SKILL_MD_MAX_BYTES,
    ) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(CoreError::io(&d.path, e)),
    };
    let text = String::from_utf8_lossy(&bytes);
    let codex: serde_json::Value = if text.trim().is_empty() {
        serde_json::Value::Null
    } else {
        crate::yaml::from_str(&text)
            .map_err(|e| CoreError::new(ErrorCode::InvalidRequest, e.to_string()).at(&d.path))?
    };
    Ok(codex
        .get("policy")
        .and_then(|p| p.get("allow_implicit_invocation"))
        .and_then(serde_json::Value::as_bool)
        == Some(false))
}

/// The installed copy whose own folder, not a link, is `dir`.
fn folder_owner(
    fs: &dyn crate::ports::ScopeFs,
    inventory: &crate::dto::Inventory,
    dir: &Path,
) -> Option<crate::dto::DeploymentDto> {
    inventory
        .skills
        .iter()
        .flat_map(|s| &s.deployments)
        .find(|d| !is_link(d) && fs.canonicalize(&d.path).is_ok_and(|path| path == dir))
        .cloned()
}

fn is_link(d: &crate::dto::DeploymentDto) -> bool {
    d.is_symlink || d.backing == crate::identity::BackingRelationship::LinkedTo
}

/// Checks the exact files a recorded invocation policy change will restore.
pub fn invocation_file_drift(
    rt: &Runtime,
    inverse: &serde_json::Value,
) -> Result<DriftState, CoreError> {
    let (Some(path), Some(post)) = (
        inverse["path"].as_str(),
        inverse["post_fingerprint"].as_str(),
    ) else {
        return Ok(DriftState::Unchecked);
    };
    let matches = |path: &Path, expected: &str| -> Result<bool, CoreError> {
        if crate::ports::confine_recorded_file(&rt.scope, rt.ports.fs.as_ref(), path).is_err() {
            return Ok(false);
        }
        let fingerprint = crate::events::fingerprint_path(rt.ports.fs.as_ref(), path)?;
        Ok(fingerprint.as_ref().map_or("absent", Fingerprint::bare_hex) == expected)
    };
    if !matches(Path::new(path), post)? {
        return Ok(DriftState::Drifted);
    }
    for (other, expected) in crate::events::parse_restore_secondary_post(inverse) {
        if !matches(&other, &expected)? {
            return Ok(DriftState::Drifted);
        }
    }
    Ok(DriftState::Clean)
}
