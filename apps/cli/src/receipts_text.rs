//! Receipts: what a command that changes something prints when it is done.
//! Each says what changed, where, and the command that undoes exactly that.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use skill_studio_core::dto::{
    AgentOffCheck, AgentOffOutcome, AgentOnOutcome, BatchFailure, BatchParkOutcome,
    BatchUnparkOutcome, FixApplied, FixSkillOutcome, InstallHarnessResult, InstallOutcome,
    OpenSessions, ParkOutcome, RemoveOutcome, RepairOutcome, RestoreOutcome, SkillException,
    SplitOutcome, TurnOffWay, UnparkOutcome, UpdateAllOutcome, UpdateOutcome,
};
use skill_studio_core::frontmatter::InvocationPolicy;
use skill_studio_core::identity::{EventId, RootScope, SkillName};
use skill_studio_core::ops_fork::{ForkOutcome, PullResult, UnforkOutcome};
use skill_studio_core::ops_invocation::{InvocationMode, InvocationReport};
use skill_studio_core::ops_recovery::{RecoveryDropOutcome, RecoveryPlan, RecoveryReport};
use skill_studio_core::pack_action::{PackActionReport, PackStep, PackStepAction, PackStepState};
use skill_studio_core::pack_export::PackExportReport;
use skill_studio_core::ports::PlanStatus;
use skill_studio_core::review::{ReviewDueReport, ReviewOutcome};

use crate::text::{
    agent_name, also_undoes, command, counted, first_names, fold_home, joined, rerun_with,
    shell_word, table, View,
};

/// Undo commands, paths and reasons a receipt lists before it stops.
const RECEIPT_ROWS: usize = 10;

/// What a finished change prints, and the changes that can be undone.
#[derive(Default)]
pub(super) struct Receipt {
    pub(super) text: String,
    /// Each change, with the skills that `text` says it changed. Changes that
    /// one undo reverses together may each have an entry.
    pub(super) changes: Vec<(Vec<String>, EventId)>,
    /// Changes that left the skills they name as they were. The receipt offers
    /// their undo only when they wrote other skills.
    pub(super) unchanged: Vec<(Vec<String>, EventId)>,
    /// The change was itself an undo, so undoing it does the change again.
    pub(super) redo: bool,
}

impl Receipt {
    fn new(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }

    fn one(text: String, event: Option<&EventId>) -> Self {
        Self {
            text,
            changes: event
                .map(|id| (Vec::new(), id.clone()))
                .into_iter()
                .collect(),
            ..Receipt::default()
        }
    }
}

/// A change that history can undo.
pub(super) struct Undoable {
    /// The skills, or the folder when only one copy changed.
    pub(super) what: String,
    /// The skills that the receipt does not name and the undo changes too.
    pub(super) also: Vec<String>,
    pub(super) command: String,
}

/// The lines under a receipt.
pub(super) fn undo_text(receipt: &Receipt, undoable: &[Undoable]) -> String {
    let also = |change: &Undoable| match also_undoes(&change.also) {
        also if also.is_empty() => also,
        also => format!(" ({also})"),
    };
    match (receipt.changes.len(), undoable) {
        (0, []) => String::new(),
        (_, []) => "This cannot be undone.\n".to_owned(),
        (_, [change]) if receipt.redo => format!("Redo: {}\n", change.command),
        (_, [change]) => format!("Undo{}: {}\n", also(change), change.command),
        (_, several) => {
            let mut out = "\nUndo one:\n".to_owned();
            for change in several.iter().take(RECEIPT_ROWS) {
                let _ = writeln!(out, "  {}{}: {}", change.what, also(change), change.command);
            }
            if several.len() > RECEIPT_ROWS {
                let _ = writeln!(
                    out,
                    "  and {} more: {}",
                    several.len() - RECEIPT_ROWS,
                    command(&format!("events --limit {}", several.len()))
                );
            }
            out
        }
    }
}

/// Changes with the skills of each: one `dotagents install` updates several
/// skills as one change, and one undo reverses it for all of them.
fn by_change<'a>(
    done: impl IntoIterator<Item = (String, &'a EventId)>,
) -> Vec<(Vec<String>, EventId)> {
    let mut changes: Vec<(Vec<String>, EventId)> = Vec::new();
    for (name, event_id) in done {
        match changes.iter_mut().find(|(_, id)| id == event_id) {
            Some((names, _)) => names.push(name),
            None => changes.push((vec![name], event_id.clone())),
        }
    }
    changes
}

/// After an error that stopped a command part way.
pub(super) fn stopped(done: &[EventId]) -> Receipt {
    Receipt {
        text: "Part of the change was made before the error.\n".to_owned(),
        changes: done.iter().map(|id| (Vec::new(), id.clone())).collect(),
        ..Receipt::default()
    }
}

fn shown(path: &Path, view: &View<'_>) -> String {
    fold_home(&path.display().to_string(), view.home)
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn paths(paths: &[PathBuf], view: &View<'_>) -> String {
    let mut out = String::new();
    for path in paths.iter().take(RECEIPT_ROWS) {
        let _ = writeln!(out, "  {}", shown(path, view));
    }
    if paths.len() > RECEIPT_ROWS {
        let _ = writeln!(out, "  and {} more", paths.len() - RECEIPT_ROWS);
    }
    out
}

/// `Parked 3 skills: a, b and c.`, or `Parked a.` for one.
fn named(verb: &str, names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("{verb} {one}.\n"),
        several => format!(
            "{verb} {}: {}.\n",
            counted(several.len(), "skill"),
            first_names(several)
        ),
    }
}

/// The skills a stopped batch did not reach. The error names the one it
/// stopped at.
fn not_tried(failure: Option<&BatchFailure>, names: &[SkillName]) -> String {
    let left: Vec<String> = failure
        .map(|failure| failure.skill.0.clone())
        .into_iter()
        .chain(names.iter().map(|name| name.0.clone()))
        .collect();
    if left.is_empty() {
        String::new()
    } else {
        format!("Not changed: {}.\n", first_names(&left))
    }
}

pub(super) fn parked(outcome: &ParkOutcome, view: &View<'_>) -> Receipt {
    let name = folder_name(&outcome.parked_path);
    let verb = if outcome.already_parked {
        format!("{name} is already parked.")
    } else {
        format!("Parked {name}.")
    };
    Receipt::one(
        format!("{verb}\n  {}\n", shown(&outcome.parked_path, view)),
        outcome.event_id.as_ref(),
    )
}

pub(super) fn parked_batch(outcome: &BatchParkOutcome, _view: &View<'_>) -> Receipt {
    let (already, moved): (Vec<_>, Vec<_>) =
        outcome.items.iter().partition(|item| item.already_parked);
    let names = |items: &[&ParkOutcome]| -> Vec<String> {
        items
            .iter()
            .map(|item| folder_name(&item.parked_path))
            .collect()
    };
    let mut text = named("Parked", &names(&moved));
    if !already.is_empty() {
        let _ = writeln!(text, "Already parked: {}.", first_names(&names(&already)));
    }
    text.push_str(&not_tried(outcome.failure.as_ref(), &outcome.not_tried));
    let newest = moved.last().and_then(|item| item.event_id.clone());
    Receipt {
        text,
        changes: newest.map(|id| (names(&moved), id)).into_iter().collect(),
        ..Receipt::default()
    }
}

pub(super) fn unparked(outcome: &UnparkOutcome, view: &View<'_>) -> Receipt {
    Receipt::one(
        format!(
            "Unparked {}.\n  {}\n",
            folder_name(&outcome.restored_path),
            shown(&outcome.restored_path, view)
        ),
        Some(&outcome.event_id),
    )
}

pub(super) fn unparked_batch(outcome: &BatchUnparkOutcome, _view: &View<'_>) -> Receipt {
    let names: Vec<String> = outcome
        .items
        .iter()
        .map(|item| folder_name(&item.restored_path))
        .collect();
    let mut text = named("Unparked", &names);
    text.push_str(&not_tried(outcome.failure.as_ref(), &outcome.not_tried));
    let newest = outcome.items.last().map(|item| item.event_id.clone());
    Receipt {
        text,
        changes: newest.map(|id| (names, id)).into_iter().collect(),
        ..Receipt::default()
    }
}

pub(super) fn removed(outcome: &RemoveOutcome, view: &View<'_>) -> Receipt {
    let mut text = format!("Removed {}.\n", outcome.skill.0);
    if let Some(path) = &outcome.quarantine_path {
        let _ = writeln!(
            text,
            "A copy is in the recovery folder: {}",
            shown(path, view)
        );
    }
    Receipt::one(text, Some(&outcome.event_id))
}

pub(super) fn installed(outcome: &InstallOutcome, view: &View<'_>) -> Receipt {
    match outcome {
        InstallOutcome::Installed {
            event_id,
            skill,
            deployment_path,
            harness_results,
            ..
        } => {
            let mut text = format!(
                "Installed {}.\n  {}\n",
                skill.0,
                shown(deployment_path, view)
            );
            if !harness_results.is_empty() {
                text.push('\n');
            }
            for result in harness_results {
                let _ = writeln!(text, "{}", agent_result(result, view));
            }
            Receipt::one(text, Some(event_id))
        }
        InstallOutcome::AlreadyInstalled {
            skill,
            deployment_path,
        } => Receipt::new(format!(
            "{} is already installed.\n  {}\n",
            skill.0,
            shown(deployment_path, view)
        )),
        InstallOutcome::NeedsTrust { identity } => Receipt::new(format!(
            "Nothing installed. You have not installed from {identity} before.\nIf you trust it: {}\n",
            rerun_with("--trust")
        )),
    }
}

/// How one agent gets the installed skill.
fn agent_result(result: &InstallHarnessResult, view: &View<'_>) -> String {
    match result {
        InstallHarnessResult::ReadsShared { harness, .. } if harness.as_str() == "universal" => {
            "Agents that read that folder can use it.".to_owned()
        }
        InstallHarnessResult::ReadsShared { harness, .. } => {
            format!("{} reads that folder.", agent_name(harness.as_str()))
        }
        InstallHarnessResult::Linked { harness, path } => format!(
            "{} has a link: {}",
            agent_name(harness.as_str()),
            shown(path, view)
        ),
        InstallHarnessResult::Copied {
            harness,
            path,
            link_failed,
        } => format!(
            "{} has its own copy{}: {}",
            agent_name(harness.as_str()),
            if *link_failed {
                ", because the link failed"
            } else {
                ""
            },
            shown(path, view)
        ),
        InstallHarnessResult::Skipped { harness, reason } => {
            format!("{} was skipped: {reason}", agent_name(harness.as_str()))
        }
    }
}

pub(super) fn updated(outcome: &UpdateOutcome, view: &View<'_>) -> Receipt {
    if outcome.unchanged() {
        let text = format!(
            "{} is already up to date. Its files did not change.\n",
            outcome.skill.0
        );
        return Receipt {
            text,
            unchanged: vec![(Vec::new(), outcome.event_id.clone())],
            ..Receipt::default()
        };
    }
    Receipt::one(
        format!(
            "Updated {}.\n  {}\n",
            outcome.skill.0,
            shown(&outcome.deployment_path, view)
        ),
        Some(&outcome.event_id),
    )
}

pub(super) fn updated_all(outcome: &UpdateAllOutcome) -> Receipt {
    let (same, new): (Vec<_>, Vec<_>) = outcome
        .items
        .iter()
        .filter_map(|item| item.outcome.as_ref())
        .partition(|done| done.unchanged());
    let names = |items: &[&UpdateOutcome]| -> Vec<String> {
        items.iter().map(|item| item.skill.0.clone()).collect()
    };
    let mut text = named("Updated", &names(&new));
    if !same.is_empty() {
        let _ = writeln!(text, "Already up to date: {}.", first_names(&names(&same)));
    }
    for item in &outcome.items {
        if item.outcome.is_none() && item.error.is_none() {
            let reason = outcome
                .errors
                .get(&item.skill.0)
                .map_or("unknown error", String::as_str);
            let _ = writeln!(text, "Could not update {}: {reason}", item.skill.0);
        }
    }
    if !outcome.not_run.is_empty() {
        let names: Vec<String> = outcome.not_run.iter().map(|name| name.0.clone()).collect();
        let _ = writeln!(text, "Not tried: {}.", first_names(&names));
    }
    let events = |items: &[&UpdateOutcome]| {
        by_change(
            items
                .iter()
                .map(|done| (done.skill.0.clone(), &done.event_id)),
        )
    };
    let changes = events(&new);
    let unchanged = events(&same);
    Receipt {
        text,
        changes,
        unchanged,
        ..Receipt::default()
    }
}

/// `also` holds the skills that the change wrote beside its own.
pub(super) fn restored(outcome: &RestoreOutcome, also: &[SkillName], view: &View<'_>) -> Receipt {
    if outcome.already_restored {
        return Receipt::new("That change was already undone.\n".to_owned());
    }
    let mut text = "Undone.".to_owned();
    text.push_str(if outcome.restored_paths.is_empty() {
        "\n"
    } else {
        " This changed:\n"
    });
    text.push_str(&paths(&outcome.restored_paths, view));
    if !also.is_empty() {
        let names: Vec<String> = also.iter().map(|skill| skill.0.clone()).collect();
        let _ = writeln!(text, "It also undid the change to {}.", joined(&names));
    }
    if let Some(commit) = &outcome.pinned_commit {
        let _ = writeln!(
            text,
            "Pinned to {}, because the skill changed at its source.",
            short(commit)
        );
    }
    if let Some(switch) = &outcome.agent_switch {
        let agent = agent_name(switch.agent.as_str());
        let now = if switch.on { "On" } else { "Off" };
        text.push_str(&exceptions_text(&switch.exceptions, "it", view));
        if !switch.exceptions.iter().any(SkillException::is_everywhere) {
            let state = open_sessions_text(&switch.open_sessions, agent, now);
            let _ = writeln!(text, "{state}");
        }
    }
    Receipt {
        redo: true,
        ..Receipt::one(text, Some(&outcome.restore_event_id))
    }
}

pub(super) fn repaired(outcome: &RepairOutcome, _view: &View<'_>) -> Receipt {
    match outcome {
        RepairOutcome::Applied { event_id, .. } => {
            Receipt::one("Applied the repair.\n".to_owned(), Some(event_id))
        }
        RepairOutcome::AlreadyApplied { .. } => {
            Receipt::new("The file already has this repair. Nothing changed.\n".to_owned())
        }
    }
}

pub(super) fn fixed(outcome: &FixSkillOutcome, view: &View<'_>) -> Receipt {
    let name = &outcome.skill.0;
    let mut text = String::new();
    if !outcome.applied.is_empty() {
        let _ = writeln!(
            text,
            "Repaired the frontmatter of {name}{}.",
            match outcome.applied.len() {
                1 => String::new(),
                copies => format!(" in {copies} copies"),
            }
        );
    }
    if !outcome.unrepaired.is_empty() {
        let _ = writeln!(
            text,
            "{} in {name} for you to fix:",
            counted(outcome.unrepaired.len(), "problem")
        );
        for issue in &outcome.unrepaired {
            let _ = writeln!(text, "  {}: {}", shown(&issue.path, view), issue.message);
        }
    }
    if !outcome.conflicts.is_empty() {
        let _ = writeln!(
            text,
            "{name} has copies that differ. Compare them: {}",
            command(&format!("conflicts {}", shell_word(name)))
        );
    }
    if text.is_empty() {
        let _ = writeln!(text, "{name} has nothing to fix.");
    }
    Receipt {
        text,
        changes: outcome
            .applied
            .iter()
            // Without a name, each undo is labeled with the copy it changes.
            .map(|FixApplied::FrontmatterRepair { event_id, .. }| (Vec::new(), event_id.clone()))
            .collect(),
        ..Receipt::default()
    }
}

pub(super) fn split(outcome: &SplitOutcome, view: &View<'_>) -> Receipt {
    let mut text = format!(
        "Split {} into {}.\n",
        outcome.skill.0,
        match outcome.copies.len() {
            1 => "1 copy".to_owned(),
            copies => format!("{copies} copies"),
        }
    );
    for copy in &outcome.copies {
        let _ = writeln!(
            text,
            "  {}: {}",
            agent_name(copy.harness.as_str()),
            shown(&copy.path, view)
        );
    }
    let _ = writeln!(text, "{}", outcome.update_note);
    Receipt::one(text, Some(&outcome.event_id))
}

/// Whether the agent's open sessions use the change, or what the person does
/// first.
fn open_sessions_text(state: &OpenSessions, agent: &str, now: &str) -> String {
    match state {
        OpenSessions::Updated => format!("{now} from the next message in open sessions."),
        OpenSessions::TerminalUpdated => format!(
            "{now} from the next message in open {agent} terminal sessions. Restart {agent} in other apps."
        ),
        OpenSessions::Command { command } => {
            format!("Type {command} in open {agent} sessions to apply this.")
        }
        OpenSessions::Restart => format!("Restart open {agent} sessions to apply this."),
    }
}

/// Said when the user named a project and the change is to a global copy.
fn beyond_project(copy: &str, in_project: bool) -> &'static str {
    if in_project && copy.starts_with("dep:v1/global/") {
        "This is the global copy, so the change also applies outside the project.\n"
    } else {
        ""
    }
}

/// Where the change does not hold, one line each.
pub(super) fn exceptions_text(
    exceptions: &[SkillException],
    skill: &str,
    view: &View<'_>,
) -> String {
    let mut out = String::new();
    for by in exceptions {
        let said = by.sentence(skill, agent_name(by.agent.as_str()));
        let _ = writeln!(out, "{}", fold_home(&said, view.home));
    }
    out
}

fn project_suffix(project: Option<&Path>, view: &View<'_>) -> String {
    project
        .map(|path| format!(" in {}", shown(path, view)))
        .unwrap_or_default()
}

pub(super) fn turned_off(
    outcome: &AgentOffOutcome,
    in_project: bool,
    project: Option<&Path>,
    view: &View<'_>,
) -> Receipt {
    let agent = agent_name(outcome.agent.as_str());
    let mut text = format!(
        "Turned off {} for {agent}{}{}.\n",
        outcome.skill.0,
        project_suffix(project, view),
        SkillException::headline(&outcome.exceptions)
    );
    text.push_str(beyond_project(outcome.deployment_id.as_str(), in_project));
    if let Some(file) = &outcome.settings_file {
        let _ = writeln!(text, "  {}", shown(file, view));
    }
    text.push_str(&exceptions_text(
        &outcome.exceptions,
        &outcome.skill.0,
        view,
    ));
    if let Some(path) = &outcome.parked_path {
        if !outcome.copies.is_empty() {
            text.push_str("The shared folder is now one copy per agent. ");
        }
        let _ = writeln!(text, "{agent}'s copy is parked:\n  {}", shown(path, view));
    }
    if let Some(note) = &outcome.update_note {
        let _ = writeln!(text, "{note}");
    }
    let _ = writeln!(
        text,
        "{} A session that already used the skill may keep following it.",
        open_sessions_text(&outcome.open_sessions, agent, "Off")
    );
    Receipt::one(text, Some(&outcome.event_id))
}

/// `turn-off --dry-run`: what turning it off would do, then the command.
/// `run` is that command without `--confirm`, and `copy` the ID of the copy
/// that was checked. The skill's name can fit other copies too.
pub(super) fn turn_off_check(
    check: &AgentOffCheck,
    skill: &str,
    copy: &str,
    agent: &str,
    run: &str,
    in_project: bool,
    view: &View<'_>,
) -> String {
    let agent = agent_name(agent);
    let beyond = beyond_project(copy, in_project);
    if let Some(refusal) = &check.refusal {
        let mut out = format!(
            "Cannot turn off {skill} for {agent} alone. {}\n",
            refusal.reason
        );
        if refusal.off_everywhere {
            let _ = writeln!(
                out,
                "For every agent: {}",
                command(&format!("park --id {}", shell_word(copy)))
            );
        }
        return out;
    }
    if let Some(file) = &check.settings_file {
        let (warning, confirm) = match check.git_tracked {
            Some(true) => (format!("Git tracks this file. Sharing the change affects everyone using {agent} in this repo.\n"), " --confirm"),
            None if check.project.is_some() => (format!("Could not check whether Git tracks this file. Sharing the change affects everyone using {agent} in this repo.\n"), " --confirm"),
            _ => (String::new(), ""),
        };
        return format!(
            "This would turn off {skill} for {agent} in its settings: {}\n{beyond}{warning}{}Do it: {}{confirm}\n",
            shown(file, view),
            exceptions_text(&check.exceptions, skill, view),
            command(run)
        );
    }
    let split = check.way == TurnOffWay::Split;
    let mut out = if split {
        format!(
            "This would replace the shared folder with one copy per agent and park {agent}'s copy.\nThe copies would no longer get updates from their source.\n"
        )
    } else {
        format!("This would park {agent}'s own copy.\n")
    };
    if check.git_tracked == Some(true) {
        out.push_str("Git tracks the folder, so the move shows as deleted files.\n");
    }
    out.push_str(beyond);
    let confirm = if split { " --confirm" } else { "" };
    let _ = writeln!(out, "Do it: {}", command(&format!("{run}{confirm}")));
    out
}

/// `copy` is the ID that was turned on.
pub(super) fn turned_on(
    outcome: &AgentOnOutcome,
    copy: &str,
    in_project: bool,
    project: Option<&Path>,
    view: &View<'_>,
) -> Receipt {
    let agent = agent_name(outcome.agent.as_str());
    let place = project_suffix(project, view);
    let skill = &outcome.skill.0;
    let except = SkillException::headline(&outcome.exceptions);
    let still_off = outcome.restored_path.is_some() && outcome.open_sessions.is_none();
    let verb = if still_off {
        format!("Put back the {agent} copy of {skill}, but {agent}'s settings still turn the skill off.")
    } else if outcome.event_id.is_some() {
        format!("Turned on {skill} for {agent}{place}{except}.")
    } else {
        format!("{skill} is already on for {agent}{place}{except}.")
    };
    let place = outcome
        .restored_path
        .as_ref()
        .or(outcome.settings_file.as_ref());
    let place = place.map_or_else(String::new, |path| format!("  {}\n", shown(path, view)));
    let mut text = format!("{verb}\n{place}");
    // A parked copy has a global ID wherever it came from, and its path is above.
    if outcome.event_id.is_some() && outcome.restored_path.is_none() {
        text.push_str(beyond_project(copy, in_project));
    }
    text.push_str(&exceptions_text(&outcome.exceptions, skill, view));
    if still_off {
        let id = outcome.agent.as_str();
        let again = command(&format!("turn-on {} --agent {id}", shell_word(skill)));
        let _ = writeln!(text, "Turn it on: {again}");
    }
    if let Some(state) = &outcome.open_sessions {
        let _ = writeln!(text, "{}", open_sessions_text(state, agent, "On"));
    }
    Receipt::one(text, outcome.event_id.as_ref())
}

pub(super) fn forked(outcome: &ForkOutcome, view: &View<'_>) -> Receipt {
    let fork = &outcome.fork;
    if fork.linked {
        let name = folder_name(&fork.skill_dir);
        return Receipt::one(
            format!(
                "{name} now follows {} in {}, from {}. Your text is unchanged.\nTo get later changes: skill-studio fork pull {name}\n",
                if fork.path == "." { "the root folder" } else { &fork.path },
                fork.repo,
                short(&fork.base_commit),
            ),
            Some(&outcome.event_id),
        );
    }
    Receipt::one(
        format!(
            "Forked {} from {}. Edit it here:\n  {}\n",
            folder_name(&outcome.fork.skill_dir),
            outcome.fork.origin_source,
            shown(&outcome.fork.skill_dir, view)
        ),
        Some(&outcome.event_id),
    )
}

/// The first seven characters of a commit.
fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

pub(super) fn pulled(outcome: &PullResult, view: &View<'_>) -> Receipt {
    if let Some(draft) = &outcome.draft {
        let mut text = format!(
            "Upstream changed the same lines as your edits, so nothing changed yet.\n{} to resolve:\n",
            counted(outcome.conflicts.len(), "file")
        );
        for path in &outcome.conflicts {
            let _ = writeln!(text, "  {path}");
        }
        let _ = writeln!(
            text,
            "\n  Draft: {}\n  Upstream before: {}\n  Upstream now: {}\n\n{}",
            shown(&draft.folder, view),
            shown(&draft.old_upstream, view),
            shown(&draft.new_upstream, view),
            draft.how_to_resolve
        );
        return Receipt::one(text, None);
    }
    let mut text = if outcome.event_id.is_none() {
        format!(
            "Already up to date with the source, at {}.\n",
            short(&outcome.to_commit)
        )
    } else {
        format!(
            "Pulled {} to {}: {} changed, {} added, {} removed.\n",
            short(&outcome.from_commit),
            short(&outcome.to_commit),
            outcome.merged.len(),
            outcome.added.len(),
            outcome.removed.len()
        )
    };
    if !outcome.conflicts.is_empty() {
        let _ = writeln!(
            text,
            "Both sides changed {} that could not be fully merged. Check:",
            counted(outcome.conflicts.len(), "file")
        );
        for path in &outcome.conflicts {
            let _ = writeln!(text, "  {path}");
        }
    }
    if let Some(message) = outcome
        .message
        .as_ref()
        .filter(|_| outcome.event_id.is_some())
    {
        let _ = writeln!(text, "{message}");
    }
    if let Some(steps) = &outcome.dotfiles_steps {
        let _ = writeln!(text, "\n{steps}");
    }
    Receipt::one(text, outcome.event_id.as_ref())
}

pub(super) fn unforked(outcome: &UnforkOutcome, _view: &View<'_>) -> Receipt {
    let name = &outcome.skill.0;
    Receipt::one(
        match outcome.owner {
            Some(_) => {
                format!("Reinstalled {name} from its original source. It is no longer a fork.\n")
            }
            None => format!("{name} no longer follows a repo. Your text is unchanged.\n"),
        },
        Some(&outcome.event_id),
    )
}

pub(super) fn reviewed(outcome: &ReviewOutcome, _view: &View<'_>) -> Receipt {
    let text = match &outcome.review_date {
        Some(date) => format!("Review {} on {date}.\n", outcome.skill),
        None => format!("{} has no review date now.\n", outcome.skill),
    };
    Receipt::one(text, outcome.event_id.as_ref())
}

/// `invocation <skill> --manual` or `--auto`: the copies that have the mode
/// now. History holds one change for each folder that was written.
pub(super) fn invocation_set(
    report: &InvocationReport,
    policy: InvocationPolicy,
    view: &View<'_>,
) -> Receipt {
    let mut out = String::new();
    for skill in &report.skills {
        let name = &skill.skill.0;
        let manual = policy == InvocationPolicy::UserOnly;
        let off = skill.deployments.iter().all(|copy| copy.off.is_some());
        let _ = match (off, manual, report.event_ids.is_empty()) {
            // The setting is saved, and says nothing until a copy is on.
            (true, true, _) => writeln!(
                out,
                "No agent can use {name} now. When it is on, agents use it only when you ask."
            ),
            (true, false, _) => writeln!(
                out,
                "No agent can use {name} now. When it is on, agents can pick it on their own."
            ),
            (false, true, false) => writeln!(out, "Agents now use {name} only when you ask."),
            (false, true, true) => writeln!(out, "Agents already use {name} only when you ask."),
            (false, false, false) => writeln!(out, "Agents can now pick {name} on their own."),
            (false, false, true) => {
                writeln!(out, "Agents can already pick {name} on their own.")
            }
        };
        let folders: BTreeSet<PathBuf> = skill
            .deployments
            .iter()
            .map(|copy| copy.path.clone())
            .collect();
        out.push_str(&paths(&folders.into_iter().collect::<Vec<_>>(), view));
        let unknown: BTreeSet<_> = skill
            .deployments
            .iter()
            .filter(|copy| copy.mode == InvocationMode::Unsupported)
            .map(|copy| agent_name(copy.harness.as_str()).to_owned())
            .collect();
        if !unknown.is_empty() {
            let agents = joined(&unknown.into_iter().collect::<Vec<_>>());
            let _ = writeln!(out, "This setting is not known to work in {agents}.");
        }
    }
    Receipt {
        text: out,
        changes: report
            .event_ids
            .iter()
            .map(|id| (Vec::new(), id.clone()))
            .collect(),
        ..Receipt::default()
    }
}

pub(super) fn review_due_text(report: &ReviewDueReport, view: &View<'_>) -> String {
    let mut out = if report.rows.is_empty() {
        "No skills are due for review.\n".to_owned()
    } else {
        format!(
            "{} due for review.\n\n",
            match report.rows.len() {
                1 => "1 skill is".to_owned(),
                count => format!("{count} skills are"),
            }
        )
    };
    let mut rows = vec![["Skill", "Review date", "Sessions, 30 days"].map(str::to_owned)];
    rows.extend(report.rows.iter().map(|row| {
        [
            row.skill.clone(),
            row.review_date.clone(),
            row.sessions.to_string(),
        ]
    }));
    out.push_str(&table(view.style, &rows));
    if report.partial {
        out.push_str("\nThe counts may be too low. These could not be read:\n");
        for observation in &report.observations {
            let _ = writeln!(
                out,
                "  {}: {}",
                shown(&observation.path, view),
                observation.reason
            );
        }
    }
    out
}

pub(super) fn pack_changed(report: &PackActionReport, view: &View<'_>) -> Receipt {
    let summary = report
        .summary
        .replace("; 0 skipped", "")
        .replace("; 0 failed", "");
    // An update that ran and found nothing new keeps its count.
    let not_run = |step: &PackStep| {
        matches!(step.state, PackStepState::Skipped { .. }) && step.unchanged_by.is_none()
    };
    let mut text = match report.up_to_date {
        0 if report.steps.iter().all(not_run) => "Nothing changed.\n".to_owned(),
        _ => format!("{summary}\n"),
    };
    let label = |step: &PackStep| {
        let mut label = step.skill.clone();
        if let Some(agent) = &step.agent {
            let _ = write!(label, " for {agent}");
        }
        if let RootScope::Project(project) = &step.scope {
            let _ = write!(label, " in {}", shown(&project.0, view));
        }
        label
    };
    let mut planned = Vec::new();
    let mut skipped: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut done = Vec::new();
    let mut same = Vec::new();
    for step in &report.steps {
        same.extend(step.unchanged_by.iter().map(|id| (label(step), id)));
        match &step.state {
            PackStepState::Planned => {
                planned.push(label(step));
                if let Some(change) = &step.invocation_change {
                    let _ = writeln!(text, "{}: {change}", label(step));
                }
            }
            PackStepState::Done { event_id } => done.push((label(step), event_id)),
            PackStepState::Skipped { reason } => {
                skipped.entry(reason).or_default().push(label(step));
            }
            // The error names the skill and says why.
            PackStepState::Failed { .. } => {}
        }
        if !step.conflicts.is_empty() {
            let files = step.conflicts.join(", ");
            if not_run(step) {
                let pull = command(&format!("fork pull {}", shell_word(&step.skill)));
                let _ = writeln!(
                    text,
                    "\nResolve in {}: {files}\n  To see the draft to edit: {pull}",
                    label(step)
                );
            } else {
                let _ = writeln!(
                    text,
                    "\nBoth sides changed, check in {}: {files}",
                    label(step)
                );
            }
        }
    }
    let updates = report
        .steps
        .iter()
        .any(|step| step.action == PackStepAction::Update);
    let keeps_edits = updates
        && skipped
            .keys()
            .any(|reason| reason.contains("local edits") || reason.contains("overwrite"));
    for (reason, names) in skipped {
        let _ = writeln!(text, "\nSkipped, {reason}:\n  {}", first_names(&names));
        // `fork` takes a global skill, and a pull merges into its edits.
        if let ([name], true) = (names.as_slice(), reason.starts_with("has local edits")) {
            let forkable = report.steps.iter().any(|step| {
                step.skill == *name
                    && step.scope == RootScope::Global
                    && step.action == PackStepAction::Update
            });
            if forkable {
                let fork = command(&format!("fork {}", shell_word(name)));
                let _ = writeln!(text, "  To keep the edits and still get updates: {fork}");
            }
        }
    }
    if keeps_edits {
        let _ = writeln!(
            text,
            "\nTo update them too: {}\n  Undo then puts the edits back.",
            rerun_with("--overwrite-edits")
        );
    }
    if !planned.is_empty() {
        let _ = writeln!(text, "\nSkills: {}", first_names(&planned));
    }
    let changes = by_change(done);
    // Several changes are named by the undo list under the receipt.
    if let [(names, _)] = changes.as_slice() {
        text = text.replacen('\n', &format!("\n  {}\n", first_names(names)), 1);
    }
    Receipt {
        text,
        changes,
        unchanged: by_change(same),
        ..Receipt::default()
    }
}

pub(super) fn pack_export_text(report: &PackExportReport, view: &View<'_>) -> String {
    let mut out = format!("{}\n\n", fold_home(&report.summary, view.home));
    let mut rows = vec![["Skill", "Files", "Copied from"].map(str::to_owned)];
    rows.extend(report.skills.iter().map(|skill| {
        [
            skill.skill.clone(),
            skill.files.to_string(),
            shown(&skill.from, view),
        ]
    }));
    out.push_str(&table(view.style, &rows));
    let _ = writeln!(
        out,
        "\nAfter you push it, install it with: {}",
        report.install_command
    );
    if !report.dry_run {
        out.push_str("Undo does not cover these files. To take them back, delete them.\n");
    }
    out
}

pub(super) fn recovery_text(report: &RecoveryReport, view: &View<'_>) -> String {
    if report.plans.is_empty() {
        return "No interrupted changes. Nothing blocks a new change.\n".to_owned();
    }
    let mut out = match blocking(report) {
        0 => "A change did not finish. The next change first undoes it.\n".to_owned(),
        1 => "1 interrupted change blocks every new change.\n".to_owned(),
        count => format!("{count} interrupted changes block every new change.\n"),
    };
    for plan in &report.plans {
        out.push_str(&recovery_plan(plan, view));
        if plan.status == PlanStatus::Interrupted {
            let _ = writeln!(
                out,
                "  When these paths are right: {}",
                command(&format!("recovery drop {}", shell_word(&plan.id.0)))
            );
        } else {
            out.push_str("  Not tried yet: the next change first undoes this.\n");
        }
    }
    out
}

/// Changes that recovery tried to undo and could not. Only these stop every
/// write, and only these can be dropped.
fn blocking(report: &RecoveryReport) -> usize {
    let interrupted = |plan: &&RecoveryPlan| plan.status == PlanStatus::Interrupted;
    report.plans.iter().filter(interrupted).count()
}

/// `left` is what `recovery list` says after the drop, when it could be read.
pub(super) fn recovery_dropped(
    outcome: &RecoveryDropOutcome,
    left: Option<&RecoveryReport>,
    view: &View<'_>,
) -> Receipt {
    let next = match left.map(blocking) {
        Some(0) => "New changes can run again.".to_owned(),
        Some(1) => format!(
            "1 more still blocks every new change: {}",
            command("recovery list")
        ),
        Some(count) => format!(
            "{count} more still block every new change: {}",
            command("recovery list")
        ),
        None => format!("See if others are left: {}", command("recovery list")),
    };
    Receipt::new(format!(
        "Gave up the interrupted change. {next}\n{}\nThis cannot be undone.\n",
        recovery_plan(&outcome.plan, view)
    ))
}

fn recovery_plan(plan: &RecoveryPlan, view: &View<'_>) -> String {
    let mut out = format!(
        "\n{} ({})\n",
        plan.label,
        plan.created_at.format("%Y-%m-%d %H:%M UTC")
    );
    if let Some(error) = &plan.recovery_error {
        let _ = writeln!(
            out,
            "  Could not finish it after {}: {error}",
            match plan.recovery_attempts {
                1 => "1 try".to_owned(),
                tries => format!("{tries} tries"),
            }
        );
    }
    for path in &plan.touched_paths {
        let _ = writeln!(out, "  May be half done: {}", shown(path, view));
    }
    for backup in &plan.backups {
        let _ = writeln!(
            out,
            "  Saved copy of {}: {}",
            shown(&backup.original, view),
            shown(&backup.saved, view)
        );
    }
    out
}
