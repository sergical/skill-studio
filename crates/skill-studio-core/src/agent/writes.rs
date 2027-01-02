//! The schema 2 writes that apply at once, and `undo`
//! (docs/spec-agent-surface.md, rules 5 and 6).
//!
//! Every write answers with one [`WriteAnswer`]: what changed, what was
//! already so, the item that failed and the items not tried when a batch
//! stopped part way, and `undo`: one handle that reverses everything the
//! call changed.
//!
//! An undo handle is the history ids of the changes the call made, oldest
//! first, joined by commas. A handle of one change is that change's id, the
//! same `undo` the `history` and `skill` reads show. `undo` reverses the
//! changes newest first: a park by turning the copy back on, a turn-on by
//! parking the copy again (`ops_undo_move`, the same moves `ops::restore_event`
//! runs for the CLI and desktop), and every other change through its
//! recorded undo (`ops::restore_event`).

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::where_label::ProjectNames;
use crate::dto::{
    AgentSwitched, DeploymentDto, InstalledSkillDto, Inventory, OpenSessions, RestoreRequest,
    SkillException,
};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventKind, EventRecord};
use crate::identity::{DeploymentId, EventId};
use crate::ops::{self, Outcome, MAX_BATCH_ITEMS};
use crate::ops_undo_move;
use crate::ports::{HistoryAccess, MutationSession, OpContext, Runtime};

/// Most changes one undo handle names.
pub const MAX_UNDO_CHANGES: usize = 2 * MAX_BATCH_ITEMS;

/// Input of `park` and `unpark`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsWriteRequest {
    /// Skill names, or copy refs from `skill`, up to 100. Every one is
    /// checked before anything changes.
    pub skills: Vec<String>,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
}

/// Input of `remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveSkillsRequest {
    /// Up to 100 names, or copy refs or full ids from `skill`.
    pub skills: Vec<String>,
    /// If a name has several copies, the location from `skill`, e.g. `global` or `project:app`.
    #[serde(default)]
    pub r#where: Option<String>,
    /// `full` raises the answer size limit to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Preview the files this would remove, move or edit.
    #[serde(default)]
    pub dry_run: bool,
}

/// Input of `remove_pack`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemovePackRequest {
    /// Source from `packs`.
    pub pack: String,
    /// Limit to this repo. Repeat for Undo and Redo.
    #[serde(default)]
    pub project_path: Option<std::path::PathBuf>,
    /// `full` shows more paths and skipped skills.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Preview without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Input of `undo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UndoRequest {
    /// Repeat the absolute repo path for a project change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<std::path::PathBuf>,
    /// The `undo` of a write's answer, or of a change in `history`. Without it:
    /// everything the last command on this computer changed, whoever ran it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// Undo even when the files changed since; the current files are kept
    /// in the history first.
    #[serde(default)]
    pub force: bool,
    /// `full` raises the answer's size limit from 4 KB to 32 KB.
    #[serde(default)]
    pub detail: AnswerDetail,
    /// Change nothing, not even history; answer what the call would do.
    #[serde(default)]
    pub dry_run: bool,
}

/// The answer of an undoable schema 2 write.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WriteAnswer {
    /// Changes in order.
    pub changed: Vec<Change>,
    /// Total if `changed` was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_total: Option<usize>,
    /// Already as requested.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<Unchanged>,
    /// For `fix`: problems it could not fix, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Left>,
    /// For `update`: skills left alone because their source has nothing newer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_to_date: Option<usize>,
    /// Skipped by reason, largest group first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedSkills>,
    /// Total reasons if cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_total: Option<usize>,
    /// Failed item. Undo covers earlier changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failed>,
    /// Items not tried after the failure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub not_tried: Vec<String>,
    /// What the agent's open sessions do now: `updated`, `terminal_updated`
    /// (restart those another app runs), type `command`, or `restart`. Tell
    /// the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_sessions: Option<OpenSessions>,
    /// Tell the person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub warnings: Vec<String>,
    /// Preview only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
    /// Paths affected in preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileChange>,
    /// Total paths if cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_total: Option<usize>,
    /// Pass to `undo` to reverse all changes, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
    /// Some of the disk or history could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read, or what was cut.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
    /// What the operations this call ran answer to [`Outcome::changed`].
    /// It is not part of the answer.
    #[serde(skip)]
    pub(crate) did_change: bool,
    /// `left` had rows before the size limit cut them. Not part of the answer.
    #[serde(skip)]
    pub(crate) problems_left: bool,
    /// The call ran an installer, so a skill that was already there does not
    /// show that the installer worked. Not part of the answer.
    #[serde(skip)]
    pub(crate) ran_installer: bool,
}

impl Outcome for WriteAnswer {
    fn changed(&self) -> bool {
        self.did_change && !self.dry_run
    }
}

impl AnswerPayload for WriteAnswer {
    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }

    // `finish` turns a call where nothing worked into an error, so an answer
    // with a failed item did a part of its work.
    fn exit_status(&self) -> i32 {
        if self.failed.is_some() {
            ErrorCode::Incomplete.exit_status()
        } else {
            i32::from(self.problems_left)
        }
    }
}

/// One thing a write changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Where the copy was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub from: Option<String>,
    /// Where the copy is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub to: Option<String>,
    /// Where the change happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: Option<String>,
    /// For `undo`: the change it reversed (`park`, `split`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub undid: Option<String>,
    /// For `set_mode`: the mode the skill has now, `manual` or `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// For `turn_off`: the agents that still read the skill.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_by: Vec<String>,
    /// For `fix`: what was wrong and is now fixed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed: Option<String>,
    /// For `set_review`: the review date now, or `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

/// A path a dry run would change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileChange {
    /// added, removed, changed or moved
    pub change: String,
    /// `~` is the home.
    #[schemars(extend("x-untrusted" = true))]
    pub path: String,
    /// Where `moved` goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub to: Option<String>,
}

/// The options every schema 2 write takes.
pub trait WriteOptions {
    /// The answer's size limit.
    fn detail(&self) -> AnswerDetail;
    /// Whether to show the change instead of making it.
    fn dry_run(&self) -> bool;
}

macro_rules! write_options {
    ($($request:ty),*) => {$(
        impl WriteOptions for $request {
            fn detail(&self) -> AnswerDetail {
                self.detail
            }
            fn dry_run(&self) -> bool {
                self.dry_run
            }
        }
    )*};
}

write_options!(
    RemovePackRequest,
    RemoveSkillsRequest,
    SkillsWriteRequest,
    UndoRequest,
    crate::agent::agent_writes::AgentWriteRequest,
    crate::agent::agent_writes::SetModeRequest,
    crate::agent::skill_writes::FixRequest,
    crate::agent::skill_writes::SplitSkillsRequest,
    crate::agent::skill_writes::SetReviewRequest
);

/// A problem `fix` found and could not fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Left {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// What is wrong and why Skill Studio did not change it. It can quote
    /// names and paths.
    #[schemars(extend("x-untrusted" = true))]
    pub why: String,
}

/// Skills skipped for one reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkippedSkills {
    /// Why. It can quote names, paths and commands.
    #[schemars(extend("x-untrusted" = true))]
    pub why: String,
    /// How many skills.
    pub total: usize,
    /// The first of them by name; every one with `detail: "full"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub skills: Vec<String>,
}

/// An item that was already as asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unchanged {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Why nothing was written: `already parked`, `already undone`, ...
    pub why: String,
}

/// The item that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Failed {
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Stable error code.
    #[schemars(with = "String")]
    pub code: ErrorCode,
    /// Failure reason.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
}

/// The note a write's answer carries when its rows were cut.
pub const CUT_ROWS_NOTE: &str =
    "Some rows were cut to fit the size limit. history lists every change; detail: \"full\" shows more.";

/// The note a dry run's answer carries when its rows were cut: it saved
/// no history to list them.
pub const DRY_RUN_CUT_ROWS_NOTE: &str =
    "Some rows were cut to fit the size limit. detail: \"full\" shows more, and a smaller batch shows every path.";

/// The note an undo's answer carries when some of what it reversed cannot
/// be redone.
pub const NO_REDO_NOTE: &str =
    "Some of these changes cannot be redone: their undo recorded no way back. `undo` covers the rest.";

/// Room kept for `untrusted` and the cut note when fitting rows.
const RESERVE_BYTES: usize = 512;

impl WriteAnswer {
    /// Sets `undo` from the history ids this call wrote, oldest first.
    fn with_undo(mut self, ids: &[EventId]) -> Self {
        self.undo = undo_handle(ids);
        self
    }

    /// The answer, or the failure as the call's error when no item
    /// finished: a call that did nothing reads as a failed call, not as a
    /// success. The message keeps what the failed item says it did.
    pub(crate) fn finish(
        self,
        rt: &Runtime,
        ctx: &OpContext,
        ids: &[EventId],
        detail: AnswerDetail,
    ) -> Result<Self, CoreError> {
        // Collect folder warnings before turning a total failure into an
        // error, so MCP and desktop still see them on the failed response.
        let mut answer = self.with_reconcile_warnings(ctx);
        answer.problems_left = !answer.left.is_empty();
        let nothing_worked = answer.changed.is_empty()
            && ids.is_empty()
            && (answer.unchanged.is_empty() || answer.ran_installer);
        if nothing_worked {
            if let Some(failed) = &answer.failed {
                let mut error =
                    CoreError::new(failed.code, format!("{}: {}", failed.skill, failed.message));
                if !answer.warnings.is_empty() {
                    error.detail = Some(answer.warnings.join("\n"));
                }
                if rt.ports.fs.is_dry_run() {
                    return Err(error);
                }
                return Err(error.after_batch_changes(answer.did_change));
            }
        }
        // A preview still needs its file list before it can budget rows.
        if rt.ports.fs.is_dry_run() {
            Ok(answer)
        } else {
            let whole = ids.last().and_then(|id| ops::undo_whole(rt, id).ok());
            let ids = whole.map_or_else(|| ids.to_vec(), |whole| vec![whole.code]);
            Ok(answer.with_undo(&ids).fit(detail))
        }
    }

    /// A converted folder the commit could not update is part of this
    /// answer, the same warning the CLI's envelope carries.
    fn with_reconcile_warnings(mut self, ctx: &OpContext) -> Self {
        for warning in ctx.take_warnings() {
            if !self.warnings.contains(&warning) {
                self.warnings.push(warning);
            }
        }
        self
    }

    /// Cuts `unchanged`, then `left`, then `files`, then `changed`, then the
    /// names in `skipped`, from the end until the answer fits `detail`. Then
    /// it shortens the message of `failed`, and cuts `skipped`, `warnings`
    /// and `not_tried` last. The outcome, `failed`, `undo` and the counts always
    /// stay: an answer that does not fit would hide a change that was made.
    pub(crate) fn fit(mut self, detail: AnswerDetail) -> Self {
        let budget = detail.budget_bytes().saturating_sub(RESERVE_BYTES);
        let size = |answer: &Self| serde_json::to_string(answer).map_or(0, |text| text.len());
        if size(&self) <= budget {
            return self;
        }
        let total = self.changed.len();
        while size(&self) > budget && !self.unchanged.is_empty() {
            self.unchanged.pop();
        }
        while size(&self) > budget && !self.left.is_empty() {
            self.left.pop();
        }
        let files = self.files.len();
        while size(&self) > budget && !self.files.is_empty() {
            self.files.pop();
            self.files_total = Some(files);
        }
        while size(&self) > budget && !self.changed.is_empty() {
            self.changed.pop();
            self.changed_total = Some(total);
        }
        while size(&self) > budget {
            let Some(longest) = self
                .skipped
                .iter_mut()
                .max_by_key(|group| group.skills.len())
                .filter(|group| !group.skills.is_empty())
            else {
                break;
            };
            longest.skills.pop();
        }
        while size(&self) > budget {
            let Some(failed) = self.failed.as_mut().filter(|f| f.message.len() > 200) else {
                break;
            };
            let half = failed.message.floor_char_boundary(failed.message.len() / 2);
            failed.message.truncate(half);
            failed.message.push('…');
        }
        let reasons = self.skipped.len();
        while size(&self) > budget && !self.skipped.is_empty() {
            self.skipped.pop();
            self.skipped_total = Some(reasons);
        }
        while size(&self) > budget && !self.warnings.is_empty() {
            self.warnings.pop();
        }
        while size(&self) > budget && !self.not_tried.is_empty() {
            self.not_tried.pop();
        }
        let note = if self.dry_run {
            DRY_RUN_CUT_ROWS_NOTE
        } else {
            CUT_ROWS_NOTE
        };
        self.notes.push(note.to_owned());
        self
    }
}

/// The handle that undoes `ids`, oldest first; `None` for no change.
pub fn undo_handle(ids: &[EventId]) -> Option<String> {
    (!ids.is_empty()).then(|| {
        ids.iter()
            .map(|id| id.0.as_str())
            .collect::<Vec<_>>()
            .join(",")
    })
}

/// The ids an undo handle names, oldest first: of a command, or of changes.
pub fn parse_undo_handle(handle: &str) -> Result<Vec<EventId>, CoreError> {
    let invalid = || {
        CoreError::new(
            ErrorCode::InvalidRequest,
            "This is not an undo handle. Pass the undo of a write's answer, or of a change in history.",
        )
    };
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for part in handle.split(',').map(str::trim) {
        if part.len() != 26 || !part.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(invalid());
        }
        if seen.insert(part) {
            ids.push(EventId(part.to_owned()));
        }
    }
    if ids.len() > MAX_UNDO_CHANGES {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!("An undo handle names at most {MAX_UNDO_CHANGES} changes."),
        ));
    }
    Ok(ids)
}

pub(crate) fn find_copy<'a>(
    inventory: &'a Inventory,
    id: &DeploymentId,
) -> Option<&'a DeploymentDto> {
    inventory
        .skills
        .iter()
        .flat_map(|skill| &skill.deployments)
        .find(|copy| copy.id == *id)
}

/// `parked`, or `parked/<agent>` for a copy parked from an agent's own folder.
pub(crate) fn parked_label(from: &DeploymentDto) -> String {
    match from.root.kind.owner() {
        Some(agent) => format!("parked/{agent}"),
        None => "parked".to_owned(),
    }
}

/// Whether `remove` got a copy ref or a full ID instead of a skill name.
fn names_one_copy(input: &str) -> bool {
    crate::agent::copy_ref::looks_like_copy_ref(input) || input.starts_with(DeploymentId::PREFIX)
}

fn remove_target<'a>(
    missing: impl Fn(&str) -> CoreError,
    inventory: &'a Inventory,
    projects: &ProjectNames,
    input: &str,
    place: Option<&str>,
) -> Result<(&'a InstalledSkillDto, &'a DeploymentDto), CoreError> {
    let is_ref = names_one_copy(input);
    if let Some(place) = place {
        let mut matches = inventory
            .skills
            .iter()
            .filter(|s| s.name.0 == input)
            .flat_map(|s| s.deployments.iter().map(move |copy| (s, copy)))
            .filter(|(_, copy)| projects.copy_label(copy) == place);
        let target = matches.next().ok_or_else(|| {
            if is_ref {
                CoreError::new(
                    ErrorCode::InvalidRequest,
                    "Use where only with skill names. Check the location in skill, then pass the ref or full ID alone.",
                )
            } else {
                inventory.missing_target(format_args!("copy of {input} at {place}"))
            }
        })?;
        if matches.next().is_some() {
            return Err(CoreError::new(
                ErrorCode::AmbiguousTarget,
                format!("Several copies of {input} at {place}. Pass one ref from skill."),
            ));
        }
        Ok(target)
    } else if is_ref {
        crate::agent::resolve_copy(inventory, input)
    } else {
        let skill = inventory
            .skills
            .iter()
            .find(|skill| skill.name.0 == input)
            .ok_or_else(|| missing(input))?;
        match skill.remove_candidates().as_slice() {
            [copy] => Ok((skill, copy)),
            [] => Err(skill.remove_refusal()),
            several => {
                let places: Vec<_> = several
                    .iter()
                    .map(|copy| projects.copy_label(copy))
                    .collect();
                Err(CoreError::new(
                    ErrorCode::AmbiguousTarget,
                    format!(
                        "{input} has several copies. Say which with where: {}.",
                        places.join(", ")
                    ),
                ))
            }
        }
    }
}

/// The refs of the copies in `passed` that `remove` refuses and that nobody
/// would miss, by the rule of the `duplicate` call in `overview`.
fn refused_spare_copies(
    rt: &Runtime,
    ctx: &OpContext,
    inventory: &Inventory,
    passed: &[String],
) -> Vec<String> {
    use crate::agent::skill_facts::{duplicate_copies, extra_copy_blockers, is_needed_by_a_skill};
    let Ok(found) = crate::ops_skill_links::skill_links_by_name(rt, ctx, inventory) else {
        return Vec::new();
    };
    if inventory.completeness != crate::dto::Completeness::Complete || !found.unreadable.is_empty()
    {
        return Vec::new();
    }
    let mut refused: BTreeMap<&str, (&InstalledSkillDto, Vec<&DeploymentDto>)> = BTreeMap::new();
    for input in passed {
        if let Ok((skill, copy)) = crate::agent::resolve_copy(inventory, input.trim()) {
            if crate::ops_remove::check_removable(copy).is_err() {
                let (_, copies) = refused
                    .entry(&skill.name.0)
                    .or_insert_with(|| (skill, Vec::new()));
                copies.push(copy);
            }
        }
    }
    refused
        .into_iter()
        .filter(|(name, (skill, copies))| {
            let duplicates =
                duplicate_copies(&crate::skill_health::live_copies(skill), &rt.ports.catalog);
            copies
                .iter()
                .all(|copy| duplicates.iter().any(|extra| extra.id == copy.id))
                && extra_copy_blockers(skill, copies, &rt.ports.catalog).is_empty()
                && !is_needed_by_a_skill(&found.links, name)
        })
        .flat_map(|(_, (_, copies))| copies)
        .map(|copy| crate::agent::copy_ref::copy_ref(&copy.id))
        .collect()
}

/// Removes only explicitly selected copies. Validate every target
/// before starting any group of installer calls.
pub fn remove(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RemoveSkillsRequest,
) -> Result<WriteAnswer, CoreError> {
    rt.run(ops::Operation::Remove, ctx, || {
        ctx.checkpoint()?;
        if !(1..=MAX_BATCH_ITEMS).contains(&req.skills.len()) {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("Pass 1 to {MAX_BATCH_ITEMS} names or copy refs."),
            ));
        }
        // A ref must be unique across the inventory. Names can narrow the scan.
        let inputs = req.skills.iter().map(|input| input.trim());
        let names = if req.r#where.is_some() || !inputs.clone().any(names_one_copy) {
            inputs
                .map(|name| crate::identity::SkillName(name.to_owned()))
                .collect()
        } else {
            Vec::new()
        };
        let session = MutationSession::begin_for(rt, ctx, &names)?;
        let inventory = &session.fresh;
        let projects = ProjectNames::for_inventory(inventory);
        let mut targets = Vec::new();
        let mut changes = Vec::new();
        for input in &req.skills {
            let input = input.trim();
            let missing = |name: &str| crate::missing_skill::missing_skill(rt, ctx, name);
            let (skill, copy) =
                remove_target(missing, inventory, &projects, input, req.r#where.as_deref())?;
            crate::ops_remove::check_removable(copy).map_err(|refused| {
                // Names narrowed the scan, so a skill that needs this one may
                // be missing from it.
                if !names.is_empty() {
                    return refused;
                }
                let refs = refused_spare_copies(rt, ctx, inventory, &req.skills);
                if !refs.contains(&crate::agent::copy_ref::copy_ref(&copy.id)) {
                    return refused;
                }
                let mut park = serde_json::json!({ "skills": refs });
                if req.dry_run {
                    park["dry_run"] = true.into();
                }
                CoreError::new(
                    ErrorCode::Unsupported,
                    "remove does not take this extra copy, but park does. The fix parks every \
                     such copy you passed. Every agent keeps each skill through its other copy.",
                )
                .at(&copy.path)
                .with_fix(crate::error::FixCall::new("park", park))
            })?;
            if targets.contains(&copy.id) {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "Pass each copy only once.",
                ));
            }
            targets.push(copy.id.clone());
            changes.push(Change {
                skill: skill.name.0.clone(),
                r#where: Some(projects.copy_label(copy)),
                ..Change::default()
            });
        }
        remove_selected(
            rt,
            ctx,
            session,
            &targets,
            changes,
            WriteAnswer::default(),
            req.detail,
        )
    })
}

/// Plan against the inventory held by the removal lease. A dry run executes
/// the same removal in memory so its file list also covers the installer.
pub fn remove_pack(
    rt: &Runtime,
    ctx: &OpContext,
    req: &RemovePackRequest,
) -> Result<WriteAnswer, CoreError> {
    use crate::pack_action::{removal_plan, PackStepState};

    rt.run(ops::Operation::PackRemove, ctx, || {
        let scopes = crate::pack::selected_scopes(rt, req.project_path.as_deref())?;
        let mut session = MutationSession::begin(rt, ctx)?;
        let (report, inventory) =
            crate::pack::installed_from(rt, ctx, session.fresh, scopes, Some(&req.pack))?
                .report(rt, ctx, None, false)?;
        session.fresh = inventory;
        if report.packs.is_empty() {
            return Err(CoreError::new(
                ErrorCode::NotFound,
                format!(
                    "No installed pack has source {}. Use packs to list sources.",
                    req.pack
                ),
            ));
        }
        let (steps, targets) = removal_plan(rt, &report, &session.fresh)?;
        ops::check_batch_size(targets.len()).map_err(|mut error| {
            error.message.push_str(
                " Limit the pack with project_path or use remove with copy refs from skill.",
            );
            error
        })?;

        let projects = ProjectNames::for_inventory(&session.fresh);
        let mut changes = Vec::new();
        let mut skipped: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for step in steps {
            let place = projects.root_label(&step.root());
            if let PackStepState::Skipped { reason } = step.state {
                skipped
                    .entry(format!("{place}: {reason}"))
                    .or_default()
                    .push(step.skill);
            } else {
                changes.push(Change {
                    skill: step.skill,
                    r#where: Some(place),
                    ..Default::default()
                });
            }
        }
        let mut answer = WriteAnswer::default();
        for (why, mut skills) in skipped {
            let total = skills.len();
            if req.detail == AnswerDetail::Default {
                skills.truncate(5);
            }
            answer.skipped.push(SkippedSkills { why, total, skills });
        }
        answer
            .skipped
            .sort_by_key(|group| std::cmp::Reverse(group.total));
        remove_selected(rt, ctx, session, &targets, changes, answer, req.detail)
    })
}

fn remove_selected(
    rt: &Runtime,
    ctx: &OpContext,
    mut session: MutationSession,
    targets: &[DeploymentId],
    changes: Vec<Change>,
    mut answer: WriteAnswer,
    detail: AnswerDetail,
) -> Result<WriteAnswer, CoreError> {
    let results = crate::ops_remove::remove_in_session(rt, ctx, &mut session, targets);
    session.finish(rt, ctx);
    let mut ids = Vec::new();
    let mut first_error = None;
    // One installer run removes many skills, and its command line names them
    // all. Say each reason once, so the names still fit in the answer.
    let mut reasons: Vec<(String, Vec<String>)> = Vec::new();
    for (change, result) in changes.into_iter().zip(results) {
        match result {
            Ok(removed) => {
                ids.push(removed.event_id);
                answer.changed.push(change);
            }
            Err(error) => {
                ids.extend_from_slice(error.completed_events());
                let message = error.sanitized(&rt.scope).to_string();
                if first_error.is_none() {
                    answer.failed = Some(Failed {
                        skill: change.skill,
                        code: error.code,
                        message: message.clone(),
                    });
                    reasons.push((message, Vec::new()));
                    first_error = Some(error);
                } else {
                    match reasons.iter_mut().find(|(reason, _)| *reason == message) {
                        Some((_, skills)) => skills.push(change.skill),
                        None => reasons.push((message, vec![change.skill])),
                    }
                }
            }
        }
    }
    for (index, (reason, skills)) in reasons.into_iter().enumerate() {
        let skills = skills.join(", ");
        match (index, skills.as_str()) {
            (0, "") => {}
            (0, _) => answer
                .warnings
                .push(format!("{skills}: failed for the same reason.")),
            _ => answer.warnings.push(format!("{skills}: {reason}")),
        }
    }
    if ids.is_empty() {
        if let Some(mut error) = first_error {
            if !answer.warnings.is_empty() {
                let mut details = error.detail.take().into_iter().collect::<Vec<_>>();
                details.extend(answer.warnings);
                error.detail = Some(details.join("\n"));
            }
            return Err(error);
        }
    }
    // Groups run by scope. Undo reads the handle in reverse time order.
    ids.sort();
    answer.did_change = !ids.is_empty();
    answer.finish(rt, ctx, &ids, detail)
}

/// Parks each skill (by name or copy ref) for every agent.
pub fn park(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SkillsWriteRequest,
) -> Result<WriteAnswer, CoreError> {
    let batch = ops::park_targets(rt, ctx, &req.skills)?;
    let names = ProjectNames::for_inventory(&batch.inventory);
    let mut answer = WriteAnswer {
        did_change: batch.items.iter().any(Outcome::changed),
        ..WriteAnswer::default()
    };
    let mut ids = Vec::new();
    let mut warnings: Vec<(String, Vec<&str>)> = Vec::new();
    for ((skill, id), outcome) in batch.targets.iter().zip(batch.items) {
        let copy = find_copy(&batch.inventory, id);
        for warning in outcome.warnings {
            match warnings.iter_mut().find(|(text, _)| *text == warning) {
                Some((_, skills)) => skills.push(&skill.0),
                None => warnings.push((warning, vec![&skill.0])),
            }
        }
        match outcome.event_id {
            Some(event) => {
                ids.push(event);
                answer.changed.push(Change {
                    skill: skill.0.clone(),
                    from: copy.map(|copy| names.copy_label(copy)),
                    to: copy.map(parked_label),
                    ..Change::default()
                });
            }
            None => answer.unchanged.push(Unchanged {
                skill: skill.0.clone(),
                why: "already parked".to_owned(),
            }),
        }
    }
    answer.warnings = warnings
        .into_iter()
        .map(|(text, skills)| format!("{}: {text}", skills.join(", ")))
        .collect();
    answer.failed = batch.failure.map(failed);
    answer.not_tried = batch.not_tried.into_iter().map(|name| name.0).collect();
    answer.finish(rt, ctx, &ids, req.detail)
}

/// Turns each parked skill (by name or a parked copy's ref) back on for
/// every agent.
pub fn unpark(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SkillsWriteRequest,
) -> Result<WriteAnswer, CoreError> {
    let batch = ops::unpark_targets(rt, ctx, &req.skills)?;
    let names = ProjectNames::for_inventory(&batch.inventory);
    let mut answer = WriteAnswer {
        did_change: batch.items.iter().any(Outcome::changed),
        ..WriteAnswer::default()
    };
    let mut ids = Vec::new();
    for ((skill, id), outcome) in batch.targets.iter().zip(batch.items) {
        let copy = find_copy(&batch.inventory, id);
        ids.push(outcome.event_id);
        answer.changed.push(Change {
            skill: skill.0.clone(),
            from: copy.map(|copy| names.copy_label(copy)),
            to: copy
                .and_then(|copy| copy.parked_origin.as_ref())
                .map(|origin| names.root_label(origin)),
            ..Change::default()
        });
    }
    answer.failed = batch.failure.map(failed);
    answer.not_tried = batch.not_tried.into_iter().map(|name| name.0).collect();
    answer.finish(rt, ctx, &ids, req.detail)
}

fn failed(failure: crate::dto::BatchFailure) -> Failed {
    Failed {
        skill: failure.skill.0,
        code: failure.error.code,
        message: failure.error.message,
    }
}

/// How one recorded change is reversed.
enum Reverse {
    /// A later change already moved the copy back.
    Done,
    /// Move the parked or turned-on copy back (`ops_undo_move`).
    Move,
    /// Apply the change's recorded undo.
    Restore,
}

/// Checks that `row` can be reversed, before anything changes.
fn reverse_of(
    store: &dyn crate::ports::HistoryStore,
    row: &EventRecord,
) -> Result<Reverse, CoreError> {
    let refused = |why: &str| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("The {} of {} cannot be undone: {why}", row.kind, row.skill),
        )
    };
    let moves = ops_undo_move::is_move(row);
    match ops_undo_move::undo_capability(store, row)? {
        crate::dto::RestoreCapability::Yes => Ok(if moves {
            Reverse::Move
        } else {
            Reverse::Restore
        }),
        crate::dto::RestoreCapability::Reverted { .. } => Ok(if moves {
            Reverse::Done
        } else {
            Reverse::Restore
        }),
        crate::dto::RestoreCapability::BackupExpired { .. } => Err(CoreError::new(
            ErrorCode::BackupExpired,
            crate::backup_retention::BACKUP_EXPIRED_REASON,
        )),
        crate::dto::RestoreCapability::NotCompleted { status } => {
            Err(refused(&format!("it did not finish ({status}).")))
        }
        crate::dto::RestoreCapability::NoInverse if row.changed_nothing() => {
            Err(refused(crate::events::CHANGED_NOTHING_REASON))
        }
        crate::dto::RestoreCapability::NoInverse | crate::dto::RestoreCapability::UnknownKind => {
            Err(refused("this build has no undo for it."))
        }
    }
}

/// What reversing one change did.
enum Reversed {
    Changed(Box<Change>, EventId, Option<AgentSwitched>),
    Unchanged,
}

fn reverse_one(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
    how: &Reverse,
    force: bool,
    projects: &ProjectNames,
    batch: Option<&mut crate::ports::BatchSession>,
) -> Result<Reversed, CoreError> {
    match how {
        Reverse::Done => Ok(Reversed::Unchanged),
        Reverse::Move => match ops_undo_move::move_back_in_batch(rt, ctx, row, batch)? {
            ops_undo_move::MoveBack::AlreadyBack => Ok(Reversed::Unchanged),
            ops_undo_move::MoveBack::Switched {
                event, switched, ..
            } => {
                let agent = row.harness.as_ref().map_or("", |agent| agent.as_str());
                let (from, to) = if row.kind() == Some(EventKind::AgentSwitchOff) {
                    ("off", "on")
                } else {
                    ("on", "off")
                };
                Ok(Reversed::Changed(
                    Box::new(Change {
                        skill: row.skill.0.clone(),
                        from: Some(format!("{from}/{agent}")),
                        to: Some(format!("{to}/{agent}")),
                        undid: Some(row.kind.clone()),
                        ..Change::default()
                    }),
                    event,
                    switched,
                ))
            }
            ops_undo_move::MoveBack::Moved {
                copy,
                event,
                switched,
                ..
            } => {
                let to = if row.kind() == Some(EventKind::Park) {
                    copy.parked_origin
                        .as_ref()
                        .map(|origin| projects.root_label(origin))
                } else {
                    Some(parked_label(&copy))
                };
                Ok(Reversed::Changed(
                    Box::new(Change {
                        skill: row.skill.0.clone(),
                        from: Some(projects.copy_label(&copy)),
                        to,
                        undid: Some(row.kind.clone()),
                        ..Change::default()
                    }),
                    event,
                    switched,
                ))
            }
        },
        Reverse::Restore => {
            let outcome = ops::restore_event(
                rt,
                ctx,
                &RestoreRequest {
                    event_id: row.id.clone(),
                    force,
                },
            )?;
            if outcome.already_restored {
                return Ok(Reversed::Unchanged);
            }
            let r#where = match (&row.project_path, row.scope.as_deref()) {
                (Some(project), _) => Some(format!("project:{}", projects.project_label(project))),
                (None, Some("global")) => Some("global".to_owned()),
                _ => None,
            };
            Ok(Reversed::Changed(
                Box::new(Change {
                    skill: row.skill.0.clone(),
                    r#where,
                    // A turn-off is recorded as a split that parks the agent's copy.
                    undid: Some(if row.payload["agent_off"].is_object() {
                        "turn_off".to_owned()
                    } else {
                        row.kind.clone()
                    }),
                    ..Change::default()
                }),
                outcome.restore_event_id,
                outcome.agent_switch,
            ))
        }
    }
}

/// Reverses every change an undo handle names, newest first. Every change
/// is checked before any is reversed. Its own answer carries the handle
/// that redoes them.
pub fn undo(rt: &Runtime, ctx: &OpContext, req: &UndoRequest) -> Result<WriteAnswer, CoreError> {
    let ids = if let Some(handle) = &req.handle {
        parse_undo_handle(handle)?
    } else {
        let id = ops::latest_undo(rt, ctx)?;
        let group = ops::undo_group(rt, &id)?;
        if group.is_empty() {
            vec![id]
        } else {
            group
        }
    };
    let rows = {
        let store = rt
            .ports
            .history
            .open(&rt.scope, HistoryAccess::ReadIfExists)?
            .ok_or_else(|| {
                CoreError::new(ErrorCode::NotFound, "This home has no recorded changes.")
            })?;
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        for id in &ids {
            let named = match store.get(id)? {
                Some(row) => vec![row],
                None => ops::changes_of_command(rt, store.as_ref(), id)?
                    .into_iter()
                    .map(|(row, _)| row)
                    .collect(),
            };
            if named.is_empty() {
                errors.push(CoreError::new(
                    ErrorCode::NotFound,
                    format!("No recorded change has the id {}.", id.0),
                ));
            }
            for row in named.into_iter().rev() {
                match reverse_of(store.as_ref(), &row) {
                    Ok(how) => rows.push((row, how)),
                    Err(error) => errors.push(error),
                }
            }
        }
        if let Some(error) = errors.into_iter().next() {
            return Err(error);
        }
        rows
    };
    let projects = ProjectNames::for_paths(
        &rows
            .iter()
            .filter_map(|(row, _)| row.project_path.clone())
            .collect::<Vec<_>>(),
    );
    let mut answer = WriteAnswer::default();
    let mut redo = Vec::new();
    let mut batch = ops_undo_move::move_batch(rows.iter().map(|(row, _)| row));
    let mut remaining = rows.iter().rev();
    // As in `ops::restore_event_and_batch`: the next undo reverses all of them.
    if rows.len() > 1 {
        ctx.set_batch(Some(rt.ports.ids.next_event_id()));
    }
    while let Some((row, how)) = remaining.next() {
        match reverse_one(rt, ctx, row, how, req.force, &projects, batch.as_mut()) {
            Ok(Reversed::Changed(change, event, switched)) => {
                answer.did_change = true;
                answer.changed.push(*change);
                if let Some(by) = switched {
                    let notes =
                        crate::ops_agent_switch::exception_notes(rt, &row.skill, &by.exceptions);
                    answer.warnings.extend(notes);
                    // Sessions have nothing to pick up when another file decides.
                    if !by.exceptions.iter().any(SkillException::is_everywhere) {
                        answer.open_sessions = answer.open_sessions.max(Some(by.open_sessions));
                    }
                }
                redo.push(event);
            }
            Ok(Reversed::Unchanged) => answer.unchanged.push(Unchanged {
                skill: row.skill.0.clone(),
                why: "already undone".to_owned(),
            }),
            Err(error) => {
                answer.did_change |= error.some_items_changed();
                let entry = error.sanitized(&rt.scope);
                answer.failed = Some(Failed {
                    skill: row.skill.0.clone(),
                    code: entry.code,
                    message: entry.message,
                });
                answer.not_tried = remaining.map(|(row, _)| row.skill.0.clone()).collect();
                break;
            }
        }
    }
    if let Some(batch) = batch {
        batch.finish(rt, ctx, !redo.is_empty());
    }
    ctx.set_batch(None);
    let kept = redoable(rt, &redo)?;
    if kept.len() < redo.len() {
        answer.notes.push(NO_REDO_NOTE.to_owned());
    }
    answer.finish(rt, ctx, &kept, req.detail)
}

/// The changes an undo wrote that `undo` can reverse in turn. Some undos,
/// such as the undo of an independent copy, record a change with no undo
/// of its own; a redo handle that named it would be refused whole.
fn redoable(rt: &Runtime, ids: &[EventId]) -> Result<Vec<EventId>, CoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let Some(store) = rt
        .ports
        .history
        .open(&rt.scope, HistoryAccess::ReadIfExists)?
    else {
        return Ok(Vec::new());
    };
    let mut kept = Vec::new();
    for id in ids {
        let Some(row) = store.get(id)? else { continue };
        if reverse_of(store.as_ref(), &row).is_ok() {
            kept.push(id.clone());
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        /// A long answer is cut, never lost: whatever an update of up to 100
        /// skills changed, skipped or failed at, the answer fits the limit and
        /// still holds the undo handle, the failure and every count.
        #[test]
        fn a_write_answer_always_fits_and_keeps_its_undo_and_counts(
            changes in 0..=100_usize,
            reasons in proptest::collection::vec(("[a-z\"é ]{1,300}", 1..=20_usize), 0..12),
            warnings in proptest::collection::vec("[a-z\"é ]{1,300}", 0..12),
            failure in proptest::option::of("[a-z\"é\n]{1,9000}"),
            full in any::<bool>(),
        ) {
            let detail = if full { AnswerDetail::Full } else { AnswerDetail::Default };
            let ids: Vec<_> = (0..changes).map(|n| EventId(format!("{n:026}"))).collect();
            let answer = WriteAnswer {
                changed: (0..changes)
                    .map(|n| Change { skill: format!("skill-{n}"), ..Change::default() })
                    .collect(),
                skipped: reasons
                    .iter()
                    .map(|(why, total)| SkippedSkills {
                        why: why.clone(),
                        total: *total,
                        skills: (0..*total).map(|n| format!("skipped-{n}")).collect(),
                    })
                    .collect(),
                warnings,
                failed: failure.map(|message| Failed {
                    skill: "broken".to_owned(),
                    code: ErrorCode::Internal,
                    message,
                }),
                ..WriteAnswer::default()
            }
            .with_undo(&ids);
            let undo = answer.undo.clone();
            let failed = answer.failed.is_some();
            let cut = answer.fit(detail);
            prop_assert!(serde_json::to_string(&cut).unwrap().len() < detail.budget_bytes());
            prop_assert_eq!(cut.undo, undo);
            prop_assert_eq!(cut.failed.is_some(), failed);
            prop_assert_eq!(cut.changed_total.unwrap_or(cut.changed.len()), changes);
            prop_assert_eq!(cut.skipped_total.unwrap_or(cut.skipped.len()), reasons.len());
            let message = cut.failed.map_or(0, |failed| failed.message.len());
            prop_assert!(cut.skipped_total.is_none() || message < 300);
        }
    }
}
