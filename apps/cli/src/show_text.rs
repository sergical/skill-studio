//! Text for `show`: everything about one skill.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;

use skill_studio_core::agent::skill_detail::{CopyKind, CopyState, SkillAnswer, SkillCopy};
use skill_studio_core::agent::skill_facts::{SkillStatus, UsageState};
use skill_studio_core::dto::AgentSetting;
use skill_studio_core::identity::EventId;
use skill_studio_core::ops::UndoEffect;
use skill_studio_core::ops_invocation::InvocationMode;
use skill_studio_core::scope::ScopePathDisplay;
use skill_studio_core::skill_evals::EvalScore;
use skill_studio_host::agent_reads::ShownSkill;

use crate::lists_text::{change_words, mode_words, uses_by_agent};
use crate::receipts_text::exceptions_text;
use crate::text::{
    agent_name, also_undoes, command, counted, fold_home, grouped, joined, more, shell_word, table,
    undo_command, View,
};

/// Is it used and does it work, then where it is, what is wrong, what
/// changed, and what the user can do. `effects` says what each undo changes.
pub(super) fn show_text(
    shown: &ShownSkill,
    effects: &BTreeMap<EventId, UndoEffect>,
    view: &View<'_>,
) -> String {
    let skill = &shown.skill;
    let verdict = format!("{}. {}", use_words(skill), health_words(skill, view));
    let mut out = format!("{}: {}\n", skill.name, view.style.bold(&verdict));
    if let Some(description) = &skill.description {
        let _ = writeln!(out, "{}", description.trim());
    }
    let mut about = vec![["About".to_owned(), String::new()]];
    let mut row = |what: &str, value: String| about.push([what.to_owned(), value]);
    match skill.source.as_deref() {
        Some("manual") => row("Source", "added by hand".to_owned()),
        Some(source) => row("Source", source.to_owned()),
        None => {}
    }
    if skill.uses > 0 {
        row("Used by", uses_by_agent(&skill.uses_by_agent));
    }
    if !skill.mentions.is_empty() {
        row("Mentions", names(&skill.mentions, view));
    }
    if !skill.dependents.is_empty() {
        row("Needed by", names(&skill.dependents, view));
    }
    if !skill.mentioned_by.is_empty() {
        row("Mentioned by", names(&skill.mentioned_by, view));
    }
    if let Some(date) = &skill.review_date {
        row("Review date", date.clone());
    }
    let _ = write!(out, "\n{}", table(view.style, &about));
    out.push_str(&eval_scores(&skill.evals, view));
    out.push_str(&copies(skill, view));
    out.push_str(&exceptions_text(&skill.exceptions, &skill.name, view));
    out.push_str(&problems(skill, view));
    out.push_str(&changes(skill, effects, view));
    let _ = write!(out, "\n{}", next(shown, view));
    out
}

/// As many names as a list shows, and how many it leaves out. The `links`
/// command under the answer has them all.
fn names(names: &[String], view: &View<'_>) -> String {
    let shown = names.len().min(view.rows());
    let left = names.len() - shown;
    match (shown, left) {
        (0, _) => counted(left, "skill"),
        (_, 0) => joined(names),
        _ => format!("{} and {left} more", names[..shown].join(", ")),
    }
}

fn use_words(skill: &SkillAnswer) -> String {
    let days = counted(skill.window_days as usize, "day");
    if skill.status.contains(&SkillStatus::Parked) {
        return "parked, so no agent can use it".to_owned();
    }
    match skill.usage {
        UsageState::Used if skill.uses == 1 => format!("used once in {days}"),
        UsageState::Used => format!("used {} times in {days}", grouped(u64::from(skill.uses))),
        UsageState::Unused => format!("not used in {days}"),
        UsageState::NoHistory => "not known if it is used".to_owned(),
    }
}

fn health_words(skill: &SkillAnswer, view: &View<'_>) -> String {
    let problems = skill.problems.len();
    if skill.status.contains(&SkillStatus::Missing) {
        "Its folder is missing, but a lock file lists it.".to_owned()
    } else if skill.status.contains(&SkillStatus::Broken) {
        format!("Broken: {}.", counted(problems, "problem"))
    } else if problems > 0 {
        format!("{} to look at.", counted(problems, "thing"))
    } else {
        view.verdict("No problems.", "No problems in what could be read.")
            .to_owned()
    }
}

/// How agents did on the skill's own cases, one row per model.
pub(super) fn eval_scores(scores: &[EvalScore], view: &View<'_>) -> String {
    let shown = scores.len().min(view.rows());
    let mut rows = vec![["Eval scores", "With", "Without", "Cases", "Ran"].map(str::to_owned)];
    rows.extend(scores[..shown].iter().map(|score| {
        let changed = if score.same_text {
            ""
        } else {
            ", SKILL.md changed since"
        };
        [
            score.model.clone(),
            format!("{:.2}", score.with_skill),
            format!("{:.2}", score.without_skill),
            score.cases.to_string(),
            format!("{}{changed}", score.ran_on),
        ]
    }));
    let table = table(view.style, &rows);
    if table.is_empty() {
        return table;
    }
    format!("\n{table}{}", more(view.style, shown, scores.len()))
}

fn copies(skill: &SkillAnswer, view: &View<'_>) -> String {
    let copies = &skill.copies;
    let shown = copies.len().min(view.rows());
    let mut rows = vec![["Folder", "Copy", "Read by", "Invocation"].map(str::to_owned)];
    rows.extend(copies[..shown].iter().map(|copy| {
        let mut state = vec![match copy.kind {
            CopyKind::Link => "link",
            CopyKind::Copy => "own files",
            CopyKind::BrokenLink => "broken link",
        }];
        state.extend(copy.status.iter().map(|status| match status {
            CopyState::Parked => "parked",
            // The settings that do it stand below the table.
            CopyState::TurnedOff => "turned off for an agent",
            CopyState::Old => "missed the last update",
            CopyState::Changed => "changed",
            CopyState::Differs => "differs from the shared folder",
        }));
        let readers: Vec<String> = copy
            .agents
            .keys()
            .map(|agent| agent_name(agent).to_owned())
            .collect();
        [
            folder(copy, view),
            state.join(", "),
            if readers.is_empty() {
                "no agent".to_owned()
            } else {
                joined(&readers)
            },
            invocation(copy),
        ]
    }));
    let table = table(view.style, &rows);
    if table.is_empty() {
        return table;
    }
    let mut out = format!("\n{table}{}", more(view.style, shown, copies.len()));
    let mut files = BTreeSet::new();
    // An exception names its file, and the project too.
    let is_said = |by: &AgentSetting| {
        let mut exceptions = skill.exceptions.iter();
        exceptions.any(|said| said.agent == by.agent && said.file.as_ref() == Some(&by.file))
    };
    let off_by = copies.iter().flat_map(|copy| &copy.off_by);
    for by in off_by.filter(|by| !is_said(by)) {
        let file = view.home.display_path(&by.file);
        let line = format!(
            "{file} turns it off for {}.\n",
            agent_name(by.agent.as_str())
        );
        if files.insert(line.clone()) {
            out.push_str(&line);
        }
    }
    out
}

/// Each problem with the folder it is about, so that two copies with the
/// same problem read as two.
fn problems(skill: &SkillAnswer, view: &View<'_>) -> String {
    let shown = skill.problems.len().min(view.rows());
    let mut rows = vec![["Problem", "Folder"].map(str::to_owned)];
    rows.extend(skill.problems[..shown].iter().map(|problem| {
        let copy = skill
            .copies
            .iter()
            .find(|copy| problem.copy.as_ref() == Some(&copy.r#ref));
        [
            fold_home(problem.message.trim_end_matches('.'), view.home),
            copy.map_or_else(String::new, |copy| folder(copy, view)),
        ]
    }));
    let table = table(view.style, &rows);
    if table.is_empty() {
        return table;
    }
    format!("\n{table}{}", more(view.style, shown, skill.problems.len()))
}

fn folder(copy: &SkillCopy, view: &View<'_>) -> String {
    match &copy.path {
        Some(path) => view.home.display_path(Path::new(path)),
        None => copy.r#where.clone(),
    }
}

/// One mode when every agent reads the copy the same way, else the agents
/// that wait for the user.
fn invocation(copy: &SkillCopy) -> String {
    let in_mode = |wanted: Option<InvocationMode>| -> Vec<String> {
        copy.agents
            .iter()
            .filter(|(_, mode)| **mode == wanted)
            .map(|(agent, _)| agent_name(agent).to_owned())
            .collect()
    };
    let manual = in_mode(Some(InvocationMode::Manual));
    let auto = in_mode(Some(InvocationMode::Auto));
    let unknown = in_mode(None);
    let known = match (manual.is_empty(), auto.is_empty()) {
        (true, true) if unknown.is_empty() => return "-".to_owned(),
        (true, true) => return "not known".to_owned(),
        (true, false) => mode_words(&InvocationMode::Auto).to_owned(),
        (false, true) => mode_words(&InvocationMode::Manual).to_owned(),
        (false, false) => format!(
            "{} for {}, else {}",
            mode_words(&InvocationMode::Manual),
            joined(&manual),
            mode_words(&InvocationMode::Auto)
        ),
    };
    if unknown.is_empty() {
        known
    } else {
        format!("{known}; not known for {}", joined(&unknown))
    }
}

fn changes(
    skill: &SkillAnswer,
    effects: &BTreeMap<EventId, UndoEffect>,
    view: &View<'_>,
) -> String {
    let mut rows = vec![["Last changes", "", "Undo with"].map(str::to_owned)];
    rows.extend(skill.changes.iter().take(view.rows()).map(|change| {
        let agent = change
            .agent
            .as_deref()
            .map_or_else(String::new, |agent| format!(" for {}", agent_name(agent)));
        let status = change.status.as_deref().unwrap_or("done");
        let mut what = format!("{}{agent}", change_words(&change.kind, status));
        let undo = match &change.undo {
            None => "-".to_owned(),
            Some(_) if change.edited_since => "files changed since, so undo refuses".to_owned(),
            Some(id) => {
                let effect = effects.get(&EventId(id.clone()));
                let others: Vec<String> = effect
                    .iter()
                    .flat_map(|effect| &effect.also)
                    .map(|name| name.0.clone())
                    .collect();
                // Not after the command: a person pastes to the end of the line.
                match also_undoes(&others) {
                    also if also.is_empty() => {}
                    also => what = format!("{what} (undo {also})"),
                }
                let projects = effect.iter().flat_map(|effect| &effect.projects);
                undo_command(id, "", projects)
            }
        };
        [change.at.format("%Y-%m-%d").to_string(), what, undo]
    }));
    match table(view.style, &rows) {
        table if table.is_empty() => table,
        table => format!("\n{table}"),
    }
}

fn next(shown: &ShownSkill, view: &View<'_>) -> String {
    let skill = &shown.skill;
    let name = shell_word(&skill.name);
    let mut rows = vec![["Next".to_owned(), String::new()]];
    let mut row = |what: &str, args: &str| {
        rows.push([what.to_owned(), command(&format!("{args} {name}"))]);
    };
    if !skill.problems.is_empty() || skill.status.contains(&SkillStatus::Missing) {
        row("Paths and fixes", "diagnose --skill");
    }
    if skill.problems.iter().any(|problem| problem.fix.is_some()) {
        row("Repair what can be repaired", "fix --skill");
    }
    if shown.compared {
        row(
            "What each agent sees, and advice",
            "usage --compare --skill",
        );
    }
    // `park` and `unpark` take a name only when one copy matches.
    let parked = |copy: &&SkillCopy| copy.status.contains(&CopyState::Parked);
    match (
        shown.park_copies,
        skill.copies.iter().filter(parked).count(),
    ) {
        (0, 0) => {}
        (0, 1) => row("Turn it on again", "unpark"),
        (0, _) => row("IDs of its copies, for unpark --id", "scan --skill"),
        (1, _) => row("Turn it off for all agents", "park"),
        _ => row("IDs of its copies, for park --id", "scan --skill"),
    }
    if !skill.mentions.is_empty() || !skill.mentioned_by.is_empty() || !skill.dependents.is_empty()
    {
        row("Check links and source lines by agent", "links");
    }
    if !skill.changes.is_empty() {
        row("Every change", "events --skill");
    }
    table(view.style, &rows)
}
