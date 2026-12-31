//! Pack actions: add, update, remove, or switch the source of the skills of
//! one pack in one call.
//! Each call plans first and returns only the plan on a dry run. A real run
//! gives the steps to the core ops (`install_batch`, `update_all`, `remove_batch`),
//! so each skill gets its own journal event and undo, and the owner tool
//! (`npx skills`, dotagents) writes its own files. Skills of one source and
//! scope share one `npx` call (#687).
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::{
    ExpectedFolder, InstallLinkMode, InstallMethod, InstallOutcome, InstallRequest, Inventory,
    UpdateRequest,
};
use crate::error::{CoreError, ErrorCode, ErrorEntry};
use crate::identity::{
    AgentId, BackingRelationship, DeploymentId, EventId, RootKind, RootScope, SkillDestination,
    SkillName,
};
use crate::install_targets::UNIVERSAL_TARGET;
use crate::ops::{OpStatus, Operation, Outcome};
use crate::pack::{self, git_url, Pack, PackKind, PackRemote, PackSkill, RemoteError, RemoteState};
use crate::ports::{HistoryAccess, OpContext, Runtime, ScopeFs};

/// Input for `pack_add`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackAddRequest {
    /// Git source as `npx skills add` takes it: `owner/repo` or a git URL.
    pub source: String,
    /// Skills to install. Empty: every skill of the pack that is not
    /// installed yet, which needs git access to list them.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Branch, tag, or commit to pin the pack to.
    #[serde(default)]
    pub ref_pin: Option<String>,
    /// Agents to link, in the `skills` CLI's `--agent` spelling. Every skill
    /// also gets the shared `.agents/skills` copy that update and remove use.
    /// Empty: the shared copy only.
    #[serde(default)]
    pub harnesses: Vec<AgentId>,
    /// Install into this tracked project. Absent: the home.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

impl PackAddRequest {
    pub(crate) fn install_request(&self, step: &PackStep) -> InstallRequest {
        let harnesses: Vec<AgentId> = std::iter::once(AgentId::from(UNIVERSAL_TARGET))
            .chain(self.harnesses.iter().cloned())
            .collect();
        let source = match &self.ref_pin {
            Some(git_ref) => format!("{}#{git_ref}", self.source),
            None => self.source.clone(),
        };
        InstallRequest {
            skill: SkillName(step.skill.clone()),
            method: InstallMethod::SkillsSh,
            scope: step.scope.clone(),
            harnesses,
            link_mode: InstallLinkMode::Link,
            destination: SkillDestination::Universal,
            files: Vec::new(),
            source: Some(source),
            trust_identity: None,
            trust_confirmed: false,
            allow_reported_source: false,
            save_as_preference: false,
        }
    }
}

/// Input for `pack_update`. Give `source`, `skills` or both, or `all` alone.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackUpdateRequest {
    /// Pack source as `pack_list` reports it.
    #[serde(default)]
    pub source: Option<String>,
    /// Update every installed pack.
    #[serde(default)]
    pub all: bool,
    /// Only these skills, by name. Without `source`, from any pack.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Also update skills with local edits, which the new files replace.
    /// Undo puts the edits back.
    #[serde(default)]
    pub overwrite_edits: bool,
    /// Also update skills from a source reported for malware. Set only after
    /// the person saw the `reported_source` error and asked to update anyway.
    #[serde(default)]
    pub allow_reported_source: bool,
}

/// Input for `pack_remove`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackRemoveRequest {
    /// Pack source as `pack_list` reports it.
    pub source: String,
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Input for `pack_switch_source`.
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct PackSwitchSourceRequest {
    /// Pack source as `pack_list` reports it.
    pub source: String,
    /// Git source to install the skills from instead, usually your fork of
    /// the pack: `owner/repo` or a git URL, with `#ref` to pin a branch or tag.
    pub to: String,
    /// Only these skills of the pack. Empty: every skill of the pack.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Only this tracked project. Absent: the home and every tracked project.
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    /// Return the plan and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// What one step does to one skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PackStepAction {
    /// Install the skill.
    Install,
    /// Update the skill from its source.
    Update,
    /// Remove the skill.
    Remove,
    /// Merge upstream changes into an editable local fork.
    PullUpstream,
    /// Install the skill from another source over its current copy.
    SwitchSource,
}

/// Where one step is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PackStepState {
    /// Dry run: the step would run.
    Planned,
    /// The step ran. `restore_event` with this event undoes it.
    Done {
        /// The per-skill journal event.
        event_id: EventId,
    },
    /// The step does not run.
    Skipped {
        /// Why, in one sentence.
        reason: String,
    },
    /// The step ran and failed.
    Failed {
        /// Stable code of the failure.
        code: ErrorCode,
        /// The per-skill op's message, with any child process output.
        #[schemars(extend("x-untrusted" = true))]
        reason: String,
    },
}

/// One skill in a pack action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackStep {
    /// Pack source.
    #[schemars(extend("x-untrusted" = true))]
    pub source: String,
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Global or one project.
    pub scope: RootScope,
    /// What the step does.
    pub action: PackStepAction,
    /// How this planned update changes automatic invocation in SKILL.md.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_change: Option<String>,
    /// Where the step is.
    pub state: PackStepState,
    /// Relative paths to resolve in a skipped fork's draft, or that both
    /// sides changed and a finished pull could not merge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub conflicts: Vec<String>,
    /// The change that an update recorded and that left this skill as it was.
    /// One `dotagents install` can still have changed other skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchanged_by: Option<EventId>,
    /// The change that a failed update wrote before it failed.
    #[serde(skip)]
    pub failed_after: Option<EventId>,
}

/// Result of `pack_add`, `pack_update`, and `pack_remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackActionReport {
    /// The call changed nothing.
    pub dry_run: bool,
    /// One step per skill.
    pub steps: Vec<PackStep>,
    /// Skills left out of `steps` because their source has nothing newer.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub up_to_date: usize,
    /// Skills that no step names and that dotagents rewrites with them.
    #[serde(skip)]
    pub others_refreshed: usize,
    /// The sentence that names each commit pin in `agents.toml` the update
    /// moves, also in `summary`. Empty when it moves none.
    #[serde(skip)]
    pub moved_pins: String,
    /// The revision seen when listing the pack to install.
    #[serde(skip)]
    pub(crate) revision: Option<String>,
    /// What the pack ships separately from its skills.
    #[serde(skip)]
    pub(crate) subagents_note: Option<String>,
    /// One line for a person or agent.
    pub summary: String,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde calls skip_serializing_if with a reference"
)]
fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl PackStep {
    /// The owner tool ran for it, also when that changed nothing.
    fn worked(&self) -> bool {
        matches!(self.state, PackStepState::Done { .. }) || self.unchanged_by.is_some()
    }
}

impl Outcome for PackActionReport {
    /// A skill whose source has nothing newer counts as updated.
    fn changed(&self) -> bool {
        let pulled = |step: &PackStep| {
            matches!(&step.state, PackStepState::Skipped { reason }
                if [FORK_UP_TO_DATE, FORK_NEEDS_RESOLVING].contains(&reason.as_str()))
        };
        !self.dry_run
            && (self.up_to_date != 0 || self.steps.iter().any(|step| step.worked() || pulled(step)))
    }

    fn status(&self) -> OpStatus {
        if self.errors().is_empty() {
            OpStatus::Ok
        } else if self.steps.iter().any(PackStep::worked) {
            OpStatus::Partial
        } else {
            OpStatus::Error
        }
    }

    fn errors(&self) -> Vec<ErrorEntry> {
        self.steps
            .iter()
            .filter_map(|step| match &step.state {
                PackStepState::Failed { code, reason } => Some(ErrorEntry {
                    busy: None,
                    code: *code,
                    message: "A pack step failed.".into(),
                    path: None,
                    detail: Some(format!("{}: {reason}", step.skill)),
                }),
                _ => None,
            })
            .collect()
    }
}

/// Installs the skills of one git pack with `npx skills add`.
pub fn pack_add(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackAddRequest,
    remote: Option<&dyn PackRemote>,
) -> Result<PackActionReport, CoreError> {
    pack_add_with_limit(rt, ctx, req, remote, false)
}

pub(crate) fn pack_add_with_limit(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackAddRequest,
    remote: Option<&dyn PackRemote>,
    bounded: bool,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackAdd, ctx, || {
        crate::reported_sources::refuse_reported(Some(&req.source), false)?;
        crate::ops_install_cli::refuse_pack_page(&req.source)?;
        let scope = match &req.project_path {
            Some(path) => pack::selected_scopes(rt, Some(path))?.remove(0).0,
            None => RootScope::Global,
        };
        crate::install_tools::require_skills_cli(rt, crate::install_tools::add_cwd(&scope))?;
        let mut revision = None;
        let (names, subagents) = if req.skills.is_empty() {
            let upstream = upstream_skills(req, remote, ctx)?;
            revision = Some(upstream.commit);
            (
                upstream
                    .skills
                    .into_iter()
                    .map(|skill| skill.name)
                    .collect::<BTreeSet<_>>(),
                upstream.subagents,
            )
        } else {
            (req.skills.iter().cloned().collect(), Vec::new())
        };
        let inventory = crate::ops::scan_named_for_report(rt, ctx, names.iter().cloned())?;
        let mut steps: Vec<PackStep> = names
            .into_iter()
            .map(|name| {
                let installed = inventory.skills.iter().any(|skill| {
                    skill.name.0 == name && skill.deployments.iter().any(|d| d.root.scope == scope)
                });
                PackStep {
                    invocation_change: None,
                    unchanged_by: None,
                    failed_after: None,
                    conflicts: Vec::new(),
                    source: req.source.clone(),
                    state: planned_or_skipped(
                        installed.then(|| "already installed here".to_string()),
                    ),
                    skill: name,
                    scope: scope.clone(),
                    action: PackStepAction::Install,
                }
            })
            .collect();
        if !req.dry_run {
            if bounded {
                let missing = steps
                    .iter()
                    .filter(|s| s.state == PackStepState::Planned)
                    .count();
                crate::ops::check_batch_size(missing).map_err(|mut error| {
                    error.message.push_str(
                        " Preview with dry_run to get names, then pass a subset in skills.",
                    );
                    error
                })?;
            }
            install_planned(rt, ctx, &mut steps, req);
        }
        let mut report = action_report(req.dry_run, PackStepAction::Install, steps);
        report.revision = revision;
        report.subagents_note = pack::subagents_note(&subagents);
        if let Some(note) = &report.subagents_note {
            report.summary = format!("{} The pack {note}.", report.summary);
        }
        Ok(report)
    })
}

/// Updates installed packs through their owner tools without a step limit.
/// Skips skills with local edits unless the request asks to overwrite them.
pub fn pack_update(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackUpdateRequest,
) -> Result<PackActionReport, CoreError> {
    pack_update_with_limit(rt, ctx, req, false)
}

/// Updates packs from MCP, refusing plans over the shared batch limit across all scopes before any owner tool runs, including on dry runs.
pub fn pack_update_bounded(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackUpdateRequest,
) -> Result<PackActionReport, CoreError> {
    pack_update_with_limit(rt, ctx, req, true)
}

fn pack_update_with_limit(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackUpdateRequest,
    bounded: bool,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackUpdate, ctx, || {
        let source = match (&req.source, req.all) {
            (Some(source), false) => Some(source.as_str()),
            (None, all) if all == req.skills.is_empty() => None,
            _ => {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "give one pack source, the names of skills, or all",
                ))
            }
        };
        // With `overwrite_edits`, an up-to-date skill can still have edits to
        // replace, and a pack or skill asked for by name is always reinstalled.
        // Those still ask the sources that say where a pinned commit moves to.
        let only_newer = req.all && !req.overwrite_edits;
        let sources = rt.pack_remote.as_deref().map(|remote| {
            if only_newer {
                pack::Sources::Updates(remote, req.allow_reported_source)
            } else {
                let skills = &req.skills;
                let listed = req.allow_reported_source;
                pack::Sources::MovedPins(
                    remote,
                    pack::Asked {
                        source,
                        skills,
                        listed,
                    },
                )
            }
        });
        let installed = pack::read_installed(rt, ctx, req.project_path.as_deref(), None)?;
        let mut hashes = BTreeMap::new();
        if only_newer && sources.is_some() {
            // Asking the sources takes seconds. Hashed before that, a folder
            // edited meanwhile no longer matches, and its update stops.
            for (name, scope) in installed.skills_sh() {
                ReplacedFolders::of(rt, name, scope, InstallMethod::SkillsSh, &mut hashes);
            }
        }
        let (mut report, inventory) = installed.report(rt, ctx, sources, false)?;
        if let Some(source) = source {
            report.packs.retain(|pack| {
                pack::source_identity(pack.kind, source)
                    == pack::source_identity(pack.kind, &pack.source)
            });
            if report.packs.is_empty() {
                return Err(pack::no_pack(source));
            }
        }
        let wanted = |name: &String| req.skills.is_empty() || req.skills.contains(name);
        if let Some(name) = req.skills.iter().find(|name| {
            !report
                .packs
                .iter()
                .any(|pack| pack.skills.iter().any(|skill| skill.name == **name))
        }) {
            return Err(no_source(&inventory, name));
        }
        let mut up_to_date = Vec::new();
        let mut moved_pins = Vec::new();
        let mut edit_check = EditCheck::default();
        let mut updates = Vec::new();
        let mut steps = Vec::new();
        let mut owners = Vec::new();
        let mut forks = Vec::new();
        let mut refreshed: BTreeSet<String> = BTreeSet::new();
        for pack in &report.packs {
            for skill in pack.skills.iter().filter(|skill| wanted(&skill.name)) {
                // One whose source gave no answer is updated, and one missing
                // from disk keeps its step, which says why it is skipped.
                let current = only_newer && skill.behind == Some(false);
                if current && (skill.forked || skill.path.is_some()) {
                    up_to_date.push(&skill.name);
                    continue;
                }
                if skill.forked {
                    let listed = !req.allow_reported_source
                        && crate::reported_sources::reported_upstream(
                            &pack.source,
                            pack.git_url.as_deref(),
                        );
                    if listed && !req.all {
                        return Err(crate::reported_sources::update_refused(true));
                    }
                    let skip = listed.then(|| crate::reported_sources::UPDATE_SKIPPED.to_string());
                    forks.push(step(pack, skill, PackStepAction::PullUpstream, skip));
                    continue;
                }
                let method = match pack.kind {
                    PackKind::Dotagents => InstallMethod::Dotagents,
                    _ => InstallMethod::SkillsSh,
                };
                let replaced = match pack.kind {
                    PackKind::SkillsSh | PackKind::Dotagents => Some(ReplacedFolders::of(
                        rt,
                        &skill.name,
                        &skill.scope,
                        method,
                        &mut hashes,
                    )),
                    PackKind::Plugin | PackKind::Npm => None,
                };
                let (name, scope) = (&skill.name, &skill.scope);
                let listed = (!req.allow_reported_source)
                    .then(|| {
                        crate::reported_sources::update_skipped(rt, &inventory, method, name, scope)
                    })
                    .flatten();
                if let (Some((own, _)), false) = (&listed, req.all) {
                    let mut refused = crate::reported_sources::update_refused(*own);
                    if let Some(path) = &skill.path {
                        refused = refused.at(path);
                    }
                    return Err(refused);
                }
                let unnamed = listed.map(|(_, why)| why.to_string()).or_else(|| {
                    let folders = replaced.as_ref()?;
                    folders.changes_unnamed(&req.skills)
                });
                if let (None, Some(folders), false, InstallMethod::Dotagents) =
                    (&unnamed, &replaced, req.overwrite_edits, method)
                {
                    // A skill that agents.toml no longer has lists only its own
                    // folder, so one skill's list can miss another's folders.
                    edit_check.add(rt, &skill.scope, folders)?;
                }
                updates.push((pack, skill, method, replaced, unnamed));
            }
        }
        let judged = updates
            .iter()
            .filter(|(_, _, _, replaced, _)| replaced.is_some() && !req.overwrite_edits);
        let scopes = judged.map(|(_, skill, ..)| skill.scope.clone()).collect();
        let edits = KnownEdits::after_recording(rt, ctx, scopes, edit_check)?;
        for (pack, skill, method, replaced, unnamed) in updates {
            let mut overwrites = unnamed;
            if let (None, Some(folders), false) = (&overwrites, &replaced, req.overwrite_edits) {
                let of = edits.of(&skill.scope, method);
                let losses = folders.loses_edits(rt, &skill.name, of, false);
                overwrites = (!losses.reasons.is_empty()).then(|| losses.reasons.join(". "));
            }
            let skip = match pack.kind {
                PackKind::Plugin => Some(format!(
                    "a plugin; the agent updates it with {}",
                    pack.update_commands.join(" or ")
                )),
                PackKind::Npm => Some(format!(
                    "comes from the npm package {}; update the package, then run npx skills sync",
                    pack.source
                )),
                PackKind::SkillsSh | PackKind::Dotagents => overwrites.or_else(|| {
                    cannot_update_reason(rt, method, &skill.name, &skill.scope).map(str::to_string)
                }),
            };
            let (pin, skip) = match (skip, moved_pin(pack, skill)) {
                (None, Ok(pin)) => (pin, None),
                (None, Err(unknown)) => (None, Some(unknown)),
                (skip, _) => (None, skip),
            };
            if let (Some(to), Some(from)) = (&pin, &pack.ref_pin) {
                let (from, to) = (short_commit(from), short_commit(to));
                moved_pins.push((steps.len(), format!("{} from {from} to {to}", skill.name)));
            }
            let mut expected = Vec::new();
            if let (None, Some(folders)) = (&skip, replaced) {
                refreshed.extend(folders.siblings);
                expected = folders.seen;
            }
            let mut update = step(pack, skill, PackStepAction::Update, skip);
            if req.dry_run && update.state == PackStepState::Planned {
                update
                    .invocation_change
                    .clone_from(&skill.invocation_change);
            }
            steps.push(update);
            owners.push(StepOwner {
                method,
                pin,
                expected,
            });
        }
        if bounded {
            crate::ops::check_batch_size(
                steps
                    .iter()
                    .filter(|step| step.state == PackStepState::Planned)
                    .count()
                    + forks.len(),
            )?;
        }
        require_installers(
            rt,
            steps.iter().zip(owners.iter().map(|owner| owner.method)),
        )?;
        if !req.dry_run {
            update_by_scope(rt, ctx, &mut steps, &owners, req.allow_reported_source);
            for step in &mut forks {
                if step.state == PackStepState::Planned {
                    pull_fork_step(rt, ctx, step, req.allow_reported_source);
                }
            }
        }
        for skill in steps
            .iter()
            .map(|step| &step.skill)
            .chain(up_to_date.iter().copied())
        {
            refreshed.remove(skill);
        }
        let installed = steps
            .iter()
            .zip(&owners)
            .any(|(step, owner)| owner.method == InstallMethod::Dotagents && step.worked());
        // A failed update puts `agents.toml` back.
        moved_pins.retain(|(step, _)| req.dry_run || steps[*step].worked());
        steps.extend(forks);
        let conflicts: usize = steps
            .iter()
            .filter(|step| matches!(step.state, PackStepState::Skipped { .. }))
            .map(|step| step.conflicts.len())
            .sum();
        let mut report = action_report(req.dry_run, PackStepAction::Update, steps);
        report.up_to_date = up_to_date.len();
        if !up_to_date.is_empty() {
            let skill = if report.steps.is_empty() {
                "skill"
            } else {
                "other skill"
            };
            let count = pack::plural(up_to_date.len(), skill);
            let are = if up_to_date.len() == 1 { "is" } else { "are" };
            let _ = write!(report.summary, " {count} {are} up to date.");
        }
        if (req.dry_run || installed) && !refreshed.is_empty() {
            report.others_refreshed = refreshed.len();
            let count = pack::plural(refreshed.len(), "other skill");
            let can = if req.dry_run {
                "can change"
            } else {
                "may have changed"
            };
            let _ = write!(
                report.summary,
                " dotagents updates all its skills at once, so {count} {can} too."
            );
        }
        if conflicts > 0 {
            let count = pack::plural(conflicts, "conflict");
            let _ = write!(report.summary, " Resolve {count} in the local forks.");
        }
        if !moved_pins.is_empty() {
            let moves = if req.dry_run { "moves" } else { "moved" };
            let pins: Vec<String> = moved_pins.into_iter().map(|(_, pin)| pin).collect();
            report.moved_pins = format!(
                "The update {moves} the commit that agents.toml pins: {}.",
                pins.join(", ")
            );
            let _ = write!(report.summary, " {}", report.moved_pins);
        }
        Ok(report)
    })
}

/// What one update replaces, and which edits it would lose.
#[derive(Debug, Clone)]
pub struct UpdateLosses {
    /// The folders it replaces, as they are now. One that cannot be read is
    /// left out, so an update that expects these folders refuses it.
    pub folders: Vec<ExpectedFolder>,
    /// Why it would lose edits, in the words [`pack_update`] skips a skill
    /// with, but naming every skill. Empty when it loses none; [`EDITED`] is
    /// the skill's own edits.
    pub reasons: Vec<String>,
    /// Whether an edit was found. Without one, `reasons` says what could not
    /// be compared.
    pub found: bool,
}

/// What each of `requests` would lose, by the comparison [`pack_update`]
/// makes, for a surface that asks the person before it updates.
pub fn update_losses(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
) -> Result<Vec<UpdateLosses>, CoreError> {
    let mut hashes = BTreeMap::new();
    let mut edit_check = EditCheck::default();
    let mut replaced = Vec::new();
    for request in requests {
        let folders = ReplacedFolders::of_request(rt, request, &mut hashes);
        if request.method == InstallMethod::Dotagents {
            edit_check.add(rt, &request.scope, &folders)?;
        }
        replaced.push((request, folders));
    }
    let scopes = requests.iter().map(|r| r.scope.clone()).collect();
    let edits = KnownEdits::after_recording(rt, ctx, scopes, edit_check)?;
    let losses = replaced.into_iter().map(|(request, folders)| {
        let of = edits.of(&request.scope, request.method);
        let Losses { reasons, found } = folders.loses_edits(rt, &request.skill.0, of, true);
        UpdateLosses {
            folders: folders.seen,
            reasons,
            found,
        }
    });
    Ok(losses.collect())
}

/// The local edits in the folders that updates replace.
struct KnownEdits {
    /// Skills whose files are not the ones their tool recorded.
    edited: BTreeSet<(RootScope, String)>,
    dotagents: BTreeMap<RootScope, BTreeMap<String, Edits>>,
}

impl KnownEdits {
    /// Looks in `scopes`, once every folder an update replaces is recorded in
    /// [`ReplacedFolders`]: an edit saved after that is either found here, or
    /// its folder no longer matches and the update refuses it.
    fn after_recording(
        rt: &Runtime,
        ctx: &OpContext,
        scopes: BTreeSet<RootScope>,
        edit_check: EditCheck,
    ) -> Result<Self, CoreError> {
        let edited = if scopes.is_empty() {
            BTreeSet::new()
        } else {
            // Every source: another tool can hold the only record of an edit
            // to a folder an update replaces.
            pack::read_installed_in(rt, ctx, scopes)?.edited()
        };
        let dotagents = edit_check.ask_sources(rt, ctx)?;
        Ok(Self { edited, dotagents })
    }

    /// The edits known of each skill of `scope`, by name.
    fn of<'a>(
        &'a self,
        scope: &'a RootScope,
        method: InstallMethod,
    ) -> impl Fn(&str) -> Option<&'a Edits> {
        move |name| {
            if self.edited.contains(&(scope.clone(), name.to_string())) {
                return Some(&Edits::Found);
            }
            // Only dotagents compares a skill with this source.
            self.dotagents
                .get(scope)
                .filter(|_| method == InstallMethod::Dotagents)?
                .get(name)
        }
    }
}

/// The newest commit of `skill`'s source, when an update moves the commit
/// that `agents.toml` pins it to ([`crate::dotagents_ledger::update_moves_pin`])
/// and the source has other files for the skill there, the same test that
/// `update --all` picks its skills with. `Err` says why the source could not
/// tell, in the words a skipped step gives.
fn moved_pin(pack: &Pack, skill: &PackSkill) -> Result<Option<String>, String> {
    let pin = pack
        .ref_pin
        .as_deref()
        .filter(|pin| pack.kind == PackKind::Dotagents && crate::ops_fork::is_full_commit(pin));
    // Only a pin that an update moves is compared with its source.
    match (pin, &pack.remote) {
        (Some(pin), RemoteState::Checked { commit }) if skill.behind == Some(true) => {
            Ok(Some(commit.clone()).filter(|commit| commit != pin))
        }
        (Some(pin), RemoteState::Failed { reason }) => Err(format!(
            "agents.toml pins it to {}, and its source did not say what is newer: {reason}",
            short_commit(pin)
        )),
        _ => Ok(None),
    }
}

fn short_commit(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// What one update step runs with.
struct StepOwner {
    method: InstallMethod,
    /// The commit the update moves the skill's `ref` in `agents.toml` to.
    pin: Option<String>,
    /// The folders it replaces as the plan saw them. An edit saved after
    /// that stops the update.
    expected: Vec<ExpectedFolder>,
}

/// Why one update would lose edits, and whether any edit was really found.
#[derive(Default)]
struct Losses {
    reasons: Vec<String>,
    found: bool,
}

/// Every folder one update replaces.
struct ReplacedFolders {
    seen: Vec<ExpectedFolder>,
    shared: PathBuf,
    /// Real folders of the same skill in agents' own skill folders.
    copies: Vec<PathBuf>,
    /// The skills that one `dotagents install` rewrites with it, and that an
    /// update can name.
    siblings: Vec<String>,
    /// Installed plugin bundles and generated subagents, by path.
    generated: BTreeMap<PathBuf, String>,
}

impl ReplacedFolders {
    /// `hashes` keeps each folder's hash: every dotagents skill of a scope
    /// replaces the same folders.
    fn of(
        rt: &Runtime,
        name: &str,
        scope: &RootScope,
        method: InstallMethod,
        hashes: &mut BTreeMap<PathBuf, Option<String>>,
    ) -> Self {
        let request = UpdateRequest {
            skill: SkillName(name.to_string()),
            method,
            scope: scope.clone(),
            files: Vec::new(),
            source: None,
            ref_pin: None,
            expected_folders: None,
            allow_reported_source: false,
        };
        Self::of_request(rt, &request, hashes)
    }

    fn of_request(
        rt: &Runtime,
        request: &UpdateRequest,
        hashes: &mut BTreeMap<PathBuf, Option<String>>,
    ) -> Self {
        let (folders, others) = crate::ops_update::replaced_by_update(rt, request);
        let siblings = crate::ops_update::sibling_names(rt, &request.scope, &folders);
        let fs = rt.ports.fs.as_ref();
        let seen = folders
            .iter()
            .filter_map(|path| {
                let hash = hashes
                    .entry(path.clone())
                    .or_insert_with(|| others.hash(fs, path));
                Some(ExpectedFolder {
                    path: path.clone(),
                    tree_hash: hash.clone()?,
                })
            })
            .collect();
        let mut folders = folders.into_iter();
        // The shared copy is always first.
        let shared = folders.next().unwrap_or_default();
        let root = shared.parent();
        let copies = folders
            .filter(|folder| folder.parent() != root)
            .filter(|folder| !others.generated.contains_key(folder))
            .collect();
        Self {
            seen,
            shared,
            copies,
            siblings,
            generated: others.generated,
        }
    }

    /// Every folder it replaces that agents share, by skill name.
    fn shared_skills(&self) -> impl Iterator<Item = (&str, &ExpectedFolder)> {
        let root = self.shared.parent();
        self.seen
            .iter()
            .filter(move |folder| folder.path.parent() == root)
            .filter_map(|folder| Some((folder.path.file_name()?.to_str()?, folder)))
    }

    /// Every reason this update would lose edits: in the skill itself, in the
    /// skills, plugins and subagents that the same `dotagents install` rewrites, or in the
    /// agents' own copies that are not what the shared one is. `name_all` names every skill,
    /// also this one, so all skills of one install give the same reason.
    fn loses_edits<'a>(
        &self,
        rt: &Runtime,
        skill: &str,
        of: impl Fn(&str) -> Option<&'a Edits>,
        name_all: bool,
    ) -> Losses {
        let mut losses = Losses::default();
        let mut own = match of(skill) {
            Some(Edits::Found) => {
                losses.found = true;
                Some(EDITED.to_string())
            }
            Some(Edits::NotChecked(why)) => {
                Some(format!("could not be checked for local edits: {why}"))
            }
            None => None,
        };
        let mut found = Vec::new();
        let mut not_checked: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let listed = |name: &str| name_all || name != skill;
        let skills = self.shared_skills().map(|(name, _)| name);
        let generated: BTreeSet<_> = self.generated.values().map(String::as_str).collect();
        for sibling in skills
            .filter(|name| listed(name))
            .chain(generated.iter().copied())
        {
            match of(sibling) {
                Some(Edits::Found) => found.push(sibling),
                Some(Edits::NotChecked(why)) => {
                    not_checked.entry(why).or_default().push(sibling);
                }
                None => {}
            }
        }
        // The names, when any is another skill. A list with this skill in it
        // says its own reason too.
        let mut list = |mut names: Vec<&str>| {
            if !names.iter().any(|name| *name != skill) {
                return None;
            }
            if names.contains(&skill) {
                own = None;
            }
            if !name_all {
                return Some(first_five(&names));
            }
            names.sort_unstable();
            Some(names.join(", "))
        };
        // An outside install can refresh a local plugin without changing the lock.
        let changes = if found.iter().any(|name| generated.contains(name)) {
            "changes"
        } else {
            "the local edits"
        };
        if let Some(names) = list(found) {
            losses.reasons.push(format!(
                "dotagents updates all its skills at once, and that would overwrite {changes} in {names}"
            ));
            losses.found = true;
        }
        for (why, siblings) in not_checked {
            if let Some(names) = list(siblings) {
                losses.reasons.push(format!(
                    "dotagents updates all its skills at once, and {names} could not be checked for local edits: {why}"
                ));
            }
        }
        if let Some(own) = own {
            losses.reasons.insert(0, own);
        }
        if let Some(copy) = self.other_copies(rt) {
            losses.reasons.push(copy);
            losses.found = true;
        }
        losses
    }

    /// Says which agents' own copies are not what the shared one is.
    fn other_copies(&self, rt: &Runtime) -> Option<String> {
        let hash = |folder: &Path| {
            let seen = self.seen.iter().find(|seen| seen.path == folder)?;
            Some(&seen.tree_hash)
        };
        let shared = hash(&self.shared)?;
        let home = &rt.scope.home.lexical;
        let fs = rt.ports.fs.as_ref();
        let untouched_eve = |copy| {
            crate::skills_cli_agents::is_untouched_eve_copy(fs, &self.shared, copy) == Some(true)
        };
        let differing: Vec<String> = self
            .copies
            .iter()
            .filter(|copy| hash(copy) != Some(shared) && !untouched_eve(copy))
            .map(|copy| {
                copy.strip_prefix(home).map_or_else(
                    |_| copy.display().to_string(),
                    |under_home| format!("~/{}", under_home.display()),
                )
            })
            .collect();
        match &differing[..] {
            [] => None,
            [copy] => Some(format!(
                "the copy in {copy} is not the same as the shared one, and this would overwrite it"
            )),
            copies => Some(format!(
                "the copies in {} are not the same as the shared one, and this would overwrite them",
                copies.join(", ")
            )),
        }
    }

    /// Why an update by name would change skills that `named` leaves out.
    fn changes_unnamed(&self, named: &[String]) -> Option<String> {
        if named.is_empty() {
            return None;
        }
        let others: Vec<&str> = self
            .siblings
            .iter()
            .filter(|sibling| !named.contains(sibling))
            .map(String::as_str)
            .collect();
        if others.is_empty() {
            return None;
        }
        Some(format!(
            "dotagents updates all its skills at once, so this would also change {}; name them too, or update all",
            first_five(&others)
        ))
    }
}

fn first_five(names: &[&str]) -> String {
    let (shown, more) = names.split_at(names.len().min(5));
    let shown = shown.join(", ");
    match more.len() {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Whether `folder` holds the files with the tree hash `source`, leaving out
/// the manual or automatic setting, which an update keeps.
fn is_source(fs: &dyn ScopeFs, folder: &ExpectedFolder, source: &str) -> bool {
    folder.tree_hash == source
        || crate::invocation_setting::is_source_apart_from_setting(fs, &folder.path, source)
            .unwrap_or(false)
}

/// What the check for local edits says about a dotagents skill that is not
/// known to be as it was installed.
enum Edits {
    Found,
    /// Why it could not be compared.
    NotChecked(String),
}

/// One installed skill: its scope, its name, its path in the source, its folder as the plan saw it.
type InstalledTree = (RootScope, String, String, ExpectedFolder);

/// The last install in this scope that Undo has not reversed. A plugin has
/// generated manifests and each agent gets a different rendering of a
/// subagent. Comparing with Git would flag even a fresh install as edited.
fn last_install(rt: &Runtime, root: &Path) -> Result<BTreeMap<PathBuf, String>, CoreError> {
    use crate::events::{parse_restore_secondary_post, EventFilter, EventKind};
    let Some(store) = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)?
    else {
        return Ok(BTreeMap::new());
    };
    let mut filter = EventFilter {
        limit: 32,
        ..EventFilter::default()
    };
    loop {
        let rows = store.list(&filter)?;
        for row in &rows {
            if row.in_effect()
                && row.kind() == Some(EventKind::Update)
                && row.payload["method"] == "dotagents"
                && row.payload["destination"]
                    .as_str()
                    .and_then(|p| Path::new(p).parent())
                    == Some(root)
            {
                let Some(inverse) = &row.inverse else {
                    return Ok(BTreeMap::new());
                };
                let mut hashes: BTreeMap<_, _> =
                    parse_restore_secondary_post(inverse).into_iter().collect();
                if let Some(plugins) = inverse["plugin_hashes"].as_object() {
                    for (path, hash) in plugins {
                        if let Some(hash) = hash.as_str() {
                            hashes.insert(PathBuf::from(path), hash.to_owned());
                        }
                    }
                }
                return Ok(hashes);
            }
        }
        if rows.len() < filter.limit as usize {
            return Ok(BTreeMap::new());
        }
        filter.after = rows.last().map(|row| row.id.clone());
    }
}

/// Checks skills against their installed commits and generated files against
/// what the last update left on disk, once per scope.
#[derive(Default)]
struct EditCheck {
    /// The folders already added.
    checked: BTreeSet<PathBuf>,
    /// The answers that needed no source.
    edits: BTreeMap<RootScope, BTreeMap<String, Edits>>,
    by_commit: BTreeMap<(String, String), Vec<InstalledTree>>,
}

impl EditCheck {
    /// Adds the skills of `scope` that share a root with `folders`.
    fn add(
        &mut self,
        rt: &Runtime,
        scope: &RootScope,
        folders: &ReplacedFolders,
    ) -> Result<(), CoreError> {
        let unchecked: Vec<_> = folders
            .shared_skills()
            .filter(|(_, folder)| self.checked.insert(folder.path.clone()))
            .collect();
        if unchecked.is_empty() {
            return Ok(());
        }
        let fs = rt.ports.fs.as_ref();
        let project = match scope {
            RootScope::Global => None,
            RootScope::Project(project) => Some(project.0.as_path()),
        };
        let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
        let ledger = crate::dotagents_ledger::read_dotagents_ledger(fs, &dir)?;

        let edits = self.edits.entry(scope.clone()).or_default();
        if !folders.generated.is_empty() {
            let previous = last_install(rt, folders.shared.parent().unwrap_or(&folders.shared))?;
            let lock = crate::ports::resolve_config_link(fs, &dir.join("agents.lock"))?;
            let same_lock = previous.get(&lock).is_some_and(|saved| {
                crate::events::fingerprint_path(fs, &lock)
                    .is_ok_and(|now| now.is_some_and(|hash| hash.bare_hex() == saved))
            });
            for folder in &folders.seen {
                let Some(name) = folders.generated.get(&folder.path) else {
                    continue;
                };
                match previous.get(&folder.path) {
                    Some(hash) if *hash == folder.tree_hash => {}
                    Some(_) if !same_lock => {
                        edits.insert(
                            name.clone(),
                            Edits::NotChecked(
                                "the dotagents lock changed since the last Skill Studio update"
                                    .into(),
                            ),
                        );
                    }
                    Some(_) => {
                        edits.insert(name.clone(), Edits::Found);
                    }
                    None => {
                        edits.entry(name.clone()).or_insert_with(|| {
                            Edits::NotChecked(
                                "Skill Studio has no previous install to compare with".into(),
                            )
                        });
                    }
                }
            }
        }
        for (name, folder) in unchecked {
            let Some(row) = ledger.iter().find(|row| row.name == name) else {
                let why = "dotagents did not install it, and its folder already has files";
                edits.insert(name.to_string(), Edits::NotChecked(why.to_string()));
                continue;
            };
            if row.is_local_path() {
                let sources = row.local_source_folders(&dir);
                // While its source is its own folder, that folder is the only copy
                // of the files. dotagents keeps it when agents.toml still says so,
                // and replaces or deletes it otherwise.
                let kept = match row.declared_source.as_deref() {
                    Some(source) => {
                        crate::dotagents_ledger::local_source_folder(source, &dir).as_ref()
                            == Some(&folder.path)
                    }
                    None => {
                        row.supplied_by_wildcard
                            || ["path:skills/", "path:.agents/skills/"]
                                .iter()
                                .any(|own| row.source.starts_with(own))
                    }
                };
                let moved = !kept && sources.contains(&folder.path);
                let same = |source: &PathBuf| {
                    crate::tree_hash::tree_hash_ignoring_junk(fs, source)
                        .is_ok_and(|now| is_source(fs, folder, &now))
                };
                if moved {
                    let why = "agents.toml no longer names its folder as its source";
                    edits.insert(name.to_string(), Edits::NotChecked(why.to_string()));
                } else if !sources.iter().any(same) {
                    let why = format!("its files are not the ones in its source, {}", row.source);
                    edits.insert(name.to_string(), Edits::NotChecked(why));
                }
                continue;
            }
            let url = match &row.resolved_url {
                Some(url) => Ok(url.clone()),
                None => crate::ops_fork::scope_git(&row.source),
            };
            if let (Some(commit), Ok(url)) = (row.installed_commit.clone(), url) {
                self.by_commit.entry((url, commit)).or_default().push((
                    scope.clone(),
                    row.name.clone(),
                    row.path.clone(),
                    folder.clone(),
                ));
            } else {
                let why = "dotagents recorded no Git commit for it";
                edits.insert(name.to_string(), Edits::NotChecked(why.to_string()));
            }
        }
        Ok(())
    }

    /// Each scope's skills, plugins and subagents with edits or no comparison.
    fn ask_sources(
        self,
        rt: &Runtime,
        ctx: &OpContext,
    ) -> Result<BTreeMap<RootScope, BTreeMap<String, Edits>>, CoreError> {
        let fs = rt.ports.fs.as_ref();
        let mut edits = self.edits;
        let compared = crate::skill_update_check::run_pooled_by(
            pack::CLONE_POOL_SIZE,
            self.by_commit.into_iter().collect(),
            ctx.cancel.as_ref(),
            |((url, commit), rows)| {
                let paths: Vec<&str> = rows.iter().map(|(_, _, path, _)| path.as_str()).collect();
                let trees = match &rt.fork_remote {
                    Some(remote) => remote.trees_at(&url, &paths, &commit, ctx.cancel.as_ref()),
                    None => Err(CoreError::new(
                        ErrorCode::Unsupported,
                        crate::install_tools::GIT_MISSING,
                    )),
                };
                (rows, trees)
            },
        );
        ctx.checkpoint()?;
        for (rows, trees) in compared.into_iter().flatten() {
            let found: Vec<Option<Edits>> = match trees {
                Ok(trees) => rows
                    .iter()
                    .zip(trees)
                    .map(|((_, _, _, installed), upstream)| {
                        (!is_source(fs, installed, &upstream)).then_some(Edits::Found)
                    })
                    .collect(),
                Err(error) => rows
                    .iter()
                    .map(|_| Some(Edits::NotChecked(error.message.clone())))
                    .collect(),
            };
            for ((scope, name, _, _), found) in rows.into_iter().zip(found) {
                if let Some(found) = found {
                    edits.entry(scope).or_default().insert(name, found);
                }
            }
        }
        Ok(edits)
    }
}

/// Why an update by name has nothing to do: the skill is not installed, or
/// no tool recorded where it came from.
fn no_source(inventory: &Inventory, name: &str) -> CoreError {
    if inventory.skills.iter().any(|skill| skill.name.0 == name) {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("{name} has no recorded source to update it from; install it again from where it came from"),
        )
    } else {
        inventory.missing_skill(name)
    }
}

fn pull_fork_step(rt: &Runtime, ctx: &OpContext, step: &mut PackStep, allowed: bool) {
    let request = crate::ops_fork::PullUpstreamRequest {
        fork: crate::ops_fork::ForkRequest {
            skill: SkillName(step.skill.clone()),
            deployment_id: None,
        },
        keep_mine: false,
    };
    let pull = ctx
        .checkpoint()
        .and_then(|()| crate::ops_fork::pull_upstream_with_approval(rt, ctx, &request, allowed));
    step.state = match pull {
        Ok(pull) => {
            step.conflicts = pull.conflicts;
            match pull.event_id {
                Some(event_id) => PackStepState::Done { event_id },
                None if pull.draft.is_some() => PackStepState::Skipped {
                    reason: FORK_NEEDS_RESOLVING.into(),
                },
                None => PackStepState::Skipped {
                    reason: FORK_UP_TO_DATE.into(),
                },
            }
        }
        Err(error) => cancelled_or_failed(&error),
    };
}

/// Removes every skill of one pack through its owner tool. Skips skills with
/// local edits: the owner tool deletes the folder, so they would be lost.
pub fn pack_remove(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackRemoveRequest,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackRemove, ctx, || {
        let (report, inventory) = pack::build(
            rt,
            ctx,
            req.project_path.as_deref(),
            Some(&req.source),
            None,
            false,
        )?;
        if report.packs.is_empty() {
            return Err(pack::no_pack(&req.source));
        }
        let mut steps = Vec::new();
        let mut targets = Vec::new();
        let mut methods = Vec::new();
        for pack in &report.packs {
            for skill in &pack.skills {
                let target = removable(&inventory, skill);
                let skip = match (pack.kind, &target) {
                    _ if skill.forked => Some("a local fork; un-fork it before removing it with the pack".into()),
                    (PackKind::Plugin, _) => Some("a plugin; remove it in the agent".to_string()),
                    (PackKind::Npm, _) => Some(format!(
                        "comes from the npm package {}; remove the package, then run npx skills sync",
                        pack.source
                    )),
                    (_, None) => Some("no copy in .agents/skills to remove".to_string()),
                    (_, Some(_)) => edited_reason(skill),
                };
                steps.push(step(pack, skill, PackStepAction::Remove, skip));
                targets.push(target);
                methods.push(match pack.kind {
                    PackKind::Dotagents => InstallMethod::Dotagents,
                    _ => InstallMethod::SkillsSh,
                });
            }
        }
        require_installers(rt, steps.iter().zip(methods))?;
        if !req.dry_run {
            // A planned step always has a target; without one it was skipped.
            let (mut planned, ids): (Vec<&mut PackStep>, Vec<DeploymentId>) = steps
                .iter_mut()
                .zip(targets)
                .filter(|(step, _)| step.state == PackStepState::Planned)
                .filter_map(|(step, target)| Some((step, target?)))
                .unzip();
            match crate::ops::remove_batch(rt, ctx, &ids) {
                Ok(results) => {
                    for (step, result) in planned.into_iter().zip(results) {
                        step.state = match result {
                            Ok(outcome) => PackStepState::Done {
                                event_id: outcome.event_id,
                            },
                            Err(error) => cancelled_or_failed(&error),
                        };
                    }
                }
                Err(error) => {
                    for step in &mut planned {
                        step.state = cancelled_or_failed(&error);
                    }
                }
            }
        }
        Ok(action_report(req.dry_run, PackStepAction::Remove, steps))
    })
}

/// Moves the skills of one skills.sh pack to another git source, such as
/// the user's fork. Each skill runs `npx skills add <to> --skill <name>`
/// over its copy, which moves its lock row to `to`; undo one with its
/// event. The old source is recorded as the pack's original, so a remote
/// `pack_show` of `to` compares the two. Skips skills with local edits,
/// which the new copy would overwrite.
pub fn pack_switch_source(
    rt: &Runtime,
    ctx: &OpContext,
    req: &PackSwitchSourceRequest,
) -> Result<PackActionReport, CoreError> {
    rt.run(Operation::PackSwitchSource, ctx, || {
        crate::reported_sources::refuse_reported(Some(&req.to), false)?;
        crate::ops_install_cli::refuse_pack_page(&req.to)?;
        let base = req.to.split_once('#').map_or(req.to.as_str(), |(base, _)| base);
        if git_url(base).is_none() {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("give the new source {} as owner/repo or a git URL", req.to),
            ));
        }
        if crate::pack_original::same_source(&req.to, &req.source) {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("the pack already comes from {}", req.to),
            ));
        }
        let (report, inventory) = pack::build(
            rt,
            ctx,
            req.project_path.as_deref(),
            Some(&req.source),
            None,
            false,
        )?;
        if report.packs.is_empty() {
            return Err(pack::no_pack(&req.source));
        }
        let unknown: Vec<&str> = req
            .skills
            .iter()
            .filter(|name| {
                !report
                    .packs
                    .iter()
                    .any(|pack| pack.skills.iter().any(|skill| &&skill.name == name))
            })
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            let mut message = format!(
                "{} has no installed skill named {}.",
                req.source,
                unknown.join(", ")
            );
            let skills = report.packs.iter().flat_map(|pack| &pack.skills);
            // A lock file can list a skill whose folder is gone.
            let names: Vec<&str> = skills
                .filter(|skill| skill.path.is_some())
                .map(|skill| skill.name.as_str())
                .collect();
            for name in unknown {
                if let Some(closest) = crate::dto::closest_name(names.iter().copied(), name) {
                    message.push_str(&[" Did you mean ", closest, "?"].concat());
                }
            }
            return Err(CoreError::new(ErrorCode::NotFound, message));
        }
        let mut steps = Vec::new();
        // Each step's original, with its own pack's pin: one source can be
        // pinned differently in the home and in each project.
        let mut origins = Vec::new();
        for pack in &report.packs {
            let origin = match &pack.ref_pin {
                Some(git_ref) => format!("{}#{git_ref}", pack.source),
                None => pack.source.clone(),
            };
            for skill in &pack.skills {
                if !req.skills.is_empty() && !req.skills.contains(&skill.name) {
                    continue;
                }
                let skip = match pack.kind {
                    _ if skill.forked => Some("a local fork; un-fork it before moving it with the pack".into()),
                    PackKind::SkillsSh if removable(&inventory, skill).is_none() => {
                        Some("no copy in .agents/skills to switch".to_string())
                    }
                    PackKind::SkillsSh => edited_reason(skill).or_else(|| {
                        crate::ops_install::another_skill_in_the_source(&req.to, &skill.name).map(
                            |named| format!("the new source names \"{named}\"; remove \"@{named}\" from it"),
                        )
                    }),
                    PackKind::Dotagents => Some(
                        "installed by dotagents, which keeps the source in agents.toml; change it there"
                            .to_string(),
                    ),
                    PackKind::Plugin => Some("a plugin; the agent picks its source".to_string()),
                    PackKind::Npm => Some(format!(
                        "comes from the npm package {}; change the package instead",
                        pack.source
                    )),
                };
                steps.push(step(pack, skill, PackStepAction::SwitchSource, skip));
                origins.push(origin.clone());
            }
        }
        require_installers(rt, steps.iter().map(|step| (step, InstallMethod::SkillsSh)))?;
        let moves: Vec<crate::pack_original::Move<'_>> = steps
            .iter()
            .zip(&origins)
            .filter(|(s, _)| s.state == PackStepState::Planned)
            .map(|(s, from)| crate::pack_original::Move {
                scope: &s.scope,
                skill: &s.skill,
                from,
            })
            .collect();
        let mut all_back = false;
        if !req.dry_run && !moves.is_empty() {
            // Recorded first, so a skill never sits on `to` without its
            // original. A record whose skill did not move stays stale: it
            // counts only while the lock row names `to`.
            all_back = crate::pack_original::record_moves(rt, &req.to, &moves)?;
        }
        drop(moves);
        if !req.dry_run {
            run_each(ctx, &mut steps, |step| {
                let request = UpdateRequest {
                    skill: SkillName(step.skill.clone()),
                    method: InstallMethod::SkillsSh,
                    scope: step.scope.clone(),
                    files: Vec::new(),
                    source: Some(step.source.clone()),
                    ref_pin: None,
                    expected_folders: None,
                    allow_reported_source: false,
                };
                crate::ops_update::update_from_source(rt, ctx, &request, &req.to)
                    .map(|outcome| outcome.event_id)
            });
        }
        let mut moved_from: Vec<&str> = steps
            .iter()
            .zip(&origins)
            .filter(|(s, _)| matches!(s.state, PackStepState::Done { .. }))
            .map(|(_, from)| from.as_str())
            .collect();
        moved_from.dedup();
        let moved = !moved_from.is_empty();
        let from = moved_from.join(" and ");
        let mut report = action_report(req.dry_run, PackStepAction::SwitchSource, steps);
        if moved && all_back {
            report.summary = format!(
                "{} {} was their original, so they show no original now.",
                report.summary, req.to
            );
        } else if moved {
            report.summary = format!(
                "{} {from} stays recorded as their original; pack show {} --remote compares the two.",
                report.summary, req.to
            );
        }
        Ok(report)
    })
}

/// Fails once, before the plan is shown, when the installer of a planned step
/// cannot run. Plugin and npm packs are already skipped.
fn require_installers<'a>(
    rt: &Runtime,
    steps: impl Iterator<Item = (&'a PackStep, InstallMethod)>,
) -> Result<(), CoreError> {
    steps
        .filter(|(step, _)| step.state == PackStepState::Planned)
        .try_for_each(|(step, method)| {
            let cwd = crate::install_tools::change_cwd(rt, &step.scope);
            crate::install_tools::require_installer(rt, method, cwd)
        })
}

fn upstream_skills(
    req: &PackAddRequest,
    remote: Option<&dyn PackRemote>,
    ctx: &OpContext,
) -> Result<pack::RemotePack, CoreError> {
    let remote = remote.ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "name the skills to add: this surface has no git access to list them",
        )
    })?;
    let url = git_url(&req.source).ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "cannot list the skills of {}; name them, or give owner/repo or a git URL",
                req.source
            ),
        )
    })?;
    let upstream = remote
        .fetch(&url, req.ref_pin.as_deref(), ctx.cancel.as_ref())
        .map_err(|err| match err {
            RemoteError::GitMissing => CoreError::new(ErrorCode::Unsupported, err.text(&url)),
            RemoteError::NoAccess => CoreError::new(ErrorCode::Io, err.text(&req.source)),
            RemoteError::Failed(_) => CoreError::new(ErrorCode::Io, err.text(&url)),
        })?;
    if upstream.skills.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!("{} has no SKILL.md at {}", req.source, upstream.commit),
        ));
    }
    Ok(upstream)
}

fn removable(inventory: &Inventory, skill: &PackSkill) -> Option<DeploymentId> {
    inventory
        .skills
        .iter()
        .filter(|found| found.name.0 == skill.name)
        .flat_map(|found| &found.deployments)
        .find(|d| {
            d.root.scope == skill.scope
                && d.root.kind == RootKind::Universal
                && d.backing == BackingRelationship::Canonical
                && d.owner_kind.is_mutable()
        })
        .map(|d| d.id.clone())
}

/// Why an update or a remove leaves alone a skill with local edits.
pub const EDITED: &str = "has local edits that this would overwrite or delete";

fn edited_reason(skill: &PackSkill) -> Option<String> {
    (skill.edited == Some(true)).then(|| EDITED.to_string())
}

/// Why an update leaves the skill as it is, so its step is skipped and
/// `outdated` does not name it in the update command.
pub(crate) fn cannot_update_reason(
    rt: &Runtime,
    method: InstallMethod,
    name: &str,
    scope: &RootScope,
) -> Option<&'static str> {
    let name = SkillName(name.to_string());
    if crate::ops_update::is_parked(rt, &name, scope) {
        return Some("parked, so Update leaves it alone; turn it on first");
    }
    (method == InstallMethod::SkillsSh && crate::ops_update::has_no_shared_copy(rt, &name, scope))
        .then_some("no shared copy in .agents/skills (turned off for an agent, split, or deleted), and npx skills updates only that copy; Update in the Skill Studio app also updates split copies")
}

fn planned_or_skipped(skip: Option<String>) -> PackStepState {
    skip.map_or(PackStepState::Planned, |reason| PackStepState::Skipped {
        reason,
    })
}

fn step(pack: &Pack, skill: &PackSkill, action: PackStepAction, skip: Option<String>) -> PackStep {
    PackStep {
        conflicts: Vec::new(),
        invocation_change: None,
        unchanged_by: None,
        failed_after: None,
        source: pack.source.clone(),
        skill: skill.name.clone(),
        scope: skill.scope.clone(),
        action,
        state: planned_or_skipped(skip),
    }
}

/// Runs each planned step in order. After a cancel, the rest are skipped.
fn run_each(
    ctx: &OpContext,
    steps: &mut [PackStep],
    mut run: impl FnMut(&PackStep) -> Result<EventId, CoreError>,
) {
    for step in steps.iter_mut() {
        if step.state != PackStepState::Planned {
            continue;
        }
        step.state = match ctx.checkpoint().and_then(|()| run(step)) {
            Ok(event_id) => PackStepState::Done { event_id },
            Err(err) => cancelled_or_failed(&err),
        };
    }
}

/// Installs every planned step through [`crate::ops::install_batch`], so the
/// pack's source is fetched once per scope (#687). Each skill still gets its
/// own journal event.
fn install_planned(rt: &Runtime, ctx: &OpContext, steps: &mut [PackStep], req: &PackAddRequest) {
    if let Err(err) = ctx.checkpoint() {
        for step in steps.iter_mut() {
            if step.state == PackStepState::Planned {
                step.state = cancelled_or_failed(&err);
            }
        }
        return;
    }
    let planned: Vec<usize> = (0..steps.len())
        .filter(|&i| steps[i].state == PackStepState::Planned)
        .collect();
    let requests: Vec<InstallRequest> = planned
        .iter()
        .map(|&i| req.install_request(&steps[i]))
        .collect();
    let outcomes = crate::ops::install_batch(rt, ctx, &requests);
    for (&i, outcome) in planned.iter().zip(outcomes) {
        steps[i].state = match outcome {
            Ok(InstallOutcome::Installed { event_id, .. }) => PackStepState::Done { event_id },
            Ok(InstallOutcome::AlreadyInstalled { .. }) => PackStepState::Skipped {
                reason: "already installed".to_string(),
            },
            Ok(InstallOutcome::NeedsTrust { identity }) => PackStepState::Failed {
                code: ErrorCode::InvalidRequest,
                reason: format!("{identity} is not trusted yet"),
            },
            Err(err) => cancelled_or_failed(&err),
        };
    }
}

/// A step's state after `err`: skipped when the run was cancelled, failed
/// otherwise.
fn cancelled_or_failed(err: &CoreError) -> PackStepState {
    if err.code == ErrorCode::Cancelled {
        PackStepState::Skipped {
            reason: "cancelled".to_string(),
        }
    } else {
        PackStepState::Failed {
            code: err.code,
            reason: err.text(),
        }
    }
}

/// Runs one update batch per scope, keeping results tied to their requested
/// step when two owner tools claim the same skill name. `owners` holds
/// what each step runs with.
/// Why an update that ran left a skill as it was.
pub(crate) const ALREADY_UP_TO_DATE: &str = "already up to date";
/// The same for a local fork.
pub(crate) const FORK_UP_TO_DATE: &str = "the fork already has the latest upstream";
/// The fork is unchanged; its merge waits in a draft.
pub(crate) const FORK_NEEDS_RESOLVING: &str =
    "upstream changed the same lines as your edits, so your copy stays as it was";

fn update_by_scope(
    rt: &Runtime,
    ctx: &OpContext,
    steps: &mut [PackStep],
    owners: &[StepOwner],
    allow_reported_source: bool,
) {
    let mut by_scope: BTreeMap<RootScope, Vec<usize>> = BTreeMap::new();
    for (index, step) in steps.iter().enumerate() {
        if step.state == PackStepState::Planned {
            by_scope.entry(step.scope.clone()).or_default().push(index);
        }
    }
    for indexes in by_scope.into_values() {
        let requests: Vec<UpdateRequest> = indexes
            .iter()
            .map(|&i| UpdateRequest {
                skill: SkillName(steps[i].skill.clone()),
                method: owners[i].method,
                scope: steps[i].scope.clone(),
                files: Vec::new(),
                source: Some(steps[i].source.clone()),
                ref_pin: owners[i].pin.clone(),
                expected_folders: Some(owners[i].expected.clone()),
                allow_reported_source,
            })
            .collect();
        let batch = crate::ops_update::update_all_with_request_index(
            rt,
            ctx,
            &requests,
            |index, result| {
                let step = &mut steps[indexes[index]];
                step.state = match result {
                    Ok(done) if done.tree_hash_before == done.tree_hash_after => {
                        step.unchanged_by = Some(done.event_id.clone());
                        PackStepState::Skipped {
                            reason: ALREADY_UP_TO_DATE.to_string(),
                        }
                    }
                    Ok(done) => PackStepState::Done {
                        event_id: done.event_id.clone(),
                    },
                    Err(err) => {
                        step.failed_after = err.completed_events().last().cloned();
                        PackStepState::Failed {
                            code: err.code,
                            reason: err.text(),
                        }
                    }
                };
            },
        );
        for i in indexes {
            if let Err(err) = &batch {
                steps[i].state = PackStepState::Failed {
                    code: err.code,
                    reason: err.text(),
                };
            } else if steps[i].state == PackStepState::Planned {
                steps[i].state = PackStepState::Skipped {
                    reason: "cancelled".to_string(),
                };
            }
        }
    }
}

pub(crate) fn action_report(
    dry_run: bool,
    action: PackStepAction,
    steps: Vec<PackStep>,
) -> PackActionReport {
    let count = |want: fn(&PackStepState) -> bool| steps.iter().filter(|s| want(&s.state)).count();
    let planned = count(|s| matches!(s, PackStepState::Planned));
    let done = count(|s| matches!(s, PackStepState::Done { .. }));
    let skipped = count(|s| matches!(s, PackStepState::Skipped { .. }));
    let failed = count(|s| matches!(s, PackStepState::Failed { .. }));
    let (verb, past) = match action {
        PackStepAction::Install => ("install", "Installed"),
        PackStepAction::Update => ("update", "Updated"),
        PackStepAction::PullUpstream => ("pull", "Pulled"),
        PackStepAction::Remove => ("remove", "Removed"),
        PackStepAction::SwitchSource => ("switch", "Switched"),
    };
    let summary = if dry_run {
        format!(
            "Would {verb} {}; {skipped} skipped.",
            pack::plural(planned, "skill")
        )
    } else {
        format!(
            "{past} {}; {skipped} skipped; {failed} failed.",
            pack::plural(done, "skill")
        )
    };
    PackActionReport {
        dry_run,
        steps,
        up_to_date: 0,
        others_refreshed: 0,
        moved_pins: String::new(),
        revision: None,
        subagents_note: None,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use crate::pack::git_url;

    #[test]
    fn git_url_expands_github_shorthand_and_keeps_urls_or_refuses_local_paths() {
        assert_eq!(
            git_url("owner/repo").as_deref(),
            Some("https://github.com/owner/repo.git")
        );
        assert_eq!(
            git_url("https://gitlab.example.com/a/b.git").as_deref(),
            Some("https://gitlab.example.com/a/b.git")
        );
        assert_eq!(
            git_url("git@github.com:o/r.git").as_deref(),
            Some("git@github.com:o/r.git")
        );
        assert_eq!(git_url("./local/pack"), None);
        assert_eq!(git_url("/abs/pack"), None);
        assert_eq!(git_url("a/b/c"), None);
    }
}
