//! Text for the commands that list things: `scan`, `library`, `usage`,
//! `listing`, `sessions`, `extras`, `events` and `pack list`. Each starts
//! with what the list says, then the first rows, then how to get the rest.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use skill_studio_core::agent::copy_ref::copy_ref;
use skill_studio_core::agent::skill_lists::ListedAs;
use skill_studio_core::agent::usage::UsageAnswer;
use skill_studio_core::agent::usage_compare::{SkillCompare, UsageAdvice};
use skill_studio_core::dto::{
    Completeness, DriftState, EventDto, Inventory, Observation, RestoreCapability,
};
use skill_studio_core::extras::ExtrasReport;
use skill_studio_core::identity::{EventId, LifecycleOwnerKind, RootScope};
use skill_studio_core::library::{LibraryCopyStatus, LibraryReport, LibraryRequest, LibraryRow};
use skill_studio_core::listing_visibility::{
    HarnessListing, ListingEntry, ListingEvidence, ListingReport, ListingState,
};
use skill_studio_core::ops::UndoEffect;
use skill_studio_core::ops_invocation::{
    CopyOff, InvocationDeployment, InvocationMode, InvocationReport, SkillInvocationReport,
};
use skill_studio_core::pack::PackReport;
use skill_studio_core::scope::ScopePathDisplay;
use skill_studio_core::skill_sessions::{actions, SkillSessionFlag, SkillSessionsReport};
use skill_studio_core::usage_window::UsageWindow;
use skill_studio_host::{SkillUsageRow, UsageReport};

use crate::text::{
    agent_name, all_rows, also_undoes, command, command_keeping, counted, fold_home, grouped,
    joined, more, shell_word, table, undo_command, View, MAY_MISS,
};

/// The flag that chooses which days a use counts in. `usage --compare` does
/// not take `--since` or `--until`.
const DAYS: &[&str] = &["--days"];

/// Under every count of skills, so it is never read as all an agent has.
const NOT_COUNTED: &str = "Skills that MCP servers serve are not counted.";

/// `scan`: one row per skill. When the user asked for skills by name, every
/// copy with the id that `park`, `unpark` and `remove` take.
pub(super) fn scan_text(inventory: &Inventory, asked: bool, view: &View<'_>) -> String {
    let skills = &inventory.skills;
    if asked && skills.is_empty() && inventory.lock_only.is_empty() {
        return view.may_miss().to_owned();
    }
    let copies: usize = skills.iter().map(|skill| skill.deployments.len()).sum();
    let mut out = format!(
        "{} {} in Global and {}.\n",
        view.style
            .bold(&format!("{} installed.", counted(skills.len(), "skill"))),
        if copies == 1 {
            "1 copy".to_owned()
        } else {
            format!("{} copies", grouped(copies as u64))
        },
        counted(inventory.projects.len(), "project"),
    );
    out.push_str(view.may_miss());
    if asked {
        for skill in skills {
            let _ = writeln!(
                out,
                "\n{}  from {}",
                view.style.bold(&skill.name.0),
                skill.source
            );
            let shown = skill.deployments.len().min(view.rows());
            for copy in &skill.deployments[..shown] {
                let status = copy
                    .copy_status
                    .zip(copy.harness.as_ref())
                    .map(|(status, agent)| {
                        format!("  {}: {}", agent_name(agent.as_str()), status.as_str())
                    })
                    .unwrap_or_default();
                let _ = writeln!(out, "  {}{status}", view.home.display_path(&copy.path));
                if let Some(origin) = &copy.parked_origin {
                    let from = match &origin.scope {
                        RootScope::Global => "Global".to_owned(),
                        RootScope::Project(project) => view.home.display_path(&project.0),
                    };
                    let owner = copy.parked_owner_kind.unwrap_or(copy.owner_kind);
                    let _ = writeln!(out, "    parked from {from}, {}", owner_words(owner));
                }
                let _ = writeln!(
                    out,
                    "    {}",
                    view.style.dim(&format!("--ref {}", copy_ref(&copy.id)))
                );
            }
            out.push_str(&more(view.style, shown, skill.deployments.len()));
        }
    } else if !skills.is_empty() {
        let shown = skills.len().min(view.rows());
        let mut rows = vec![["Skill", "Copies", "Source"].map(str::to_owned)];
        rows.extend(skills[..shown].iter().map(|skill| {
            [
                skill.name.0.clone(),
                skill.deployments.len().to_string(),
                skill.source.clone(),
            ]
        }));
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &rows),
            more(view.style, shown, skills.len())
        );
        let _ = writeln!(
            out,
            "\nWhere one skill is: {}",
            command(&format!("scan --skill {}", shell_word(&skills[0].name.0)))
        );
    }
    let names: Vec<String> = inventory
        .lock_only
        .iter()
        .map(|entry| entry.name.0.clone())
        .collect();
    out.push_str(&view.names("In a lock file, but the folder is missing", &names));
    let _ = writeln!(out, "\n{}", view.style.dim(NOT_COUNTED));
    out
}

/// What the scan could not read, for stderr: each message once.
pub(super) fn scan_notes(observations: &[Observation], view: &View<'_>) -> String {
    let mut times: BTreeMap<&str, usize> = BTreeMap::new();
    for observation in observations {
        *times.entry(&observation.message).or_default() += 1;
    }
    let mut out = String::new();
    for (message, count) in times.iter().take(view.rows()) {
        let message = fold_home(message, view.home);
        let _ = match count {
            1 => writeln!(out, "note: {message}"),
            count => writeln!(out, "note: {message} ({count} times)"),
        };
    }
    out.push_str(&more(view.style, times.len().min(view.rows()), times.len()));
    out
}

fn owner_words(owner: LifecycleOwnerKind) -> &'static str {
    match owner {
        LifecycleOwnerKind::SkillsSh => "installed by skills.sh",
        LifecycleOwnerKind::Dotagents | LifecycleOwnerKind::WildcardDotagents => {
            "installed by dotagents"
        }
        LifecycleOwnerKind::InRepo => "part of its repository",
        LifecycleOwnerKind::Manual => "added by hand",
        LifecycleOwnerKind::Copy => "installed as a copy",
        LifecycleOwnerKind::Fork => "a fork",
        LifecycleOwnerKind::Plugin => "installed by a plugin",
        LifecycleOwnerKind::Ambiguous => "with more than one owner",
    }
}

/// `library`: one row per skill, most used first unless the user sorted. For
/// skills asked for by name, each agent's copy.
pub(super) fn library_text(
    report: &LibraryReport,
    request: &LibraryRequest,
    view: &View<'_>,
) -> String {
    let asked = !request.skills.is_empty();
    let filtered =
        request.source.is_some() || request.copy_status.is_some() || !request.modes.is_empty();
    if asked && report.rows.is_empty() && report.count == 0 && !filtered {
        let names = joined(&request.skills);
        let place = match (request.all, view.partial) {
            (_, true) => " in the folders that could be read",
            (true, false) => "",
            (false, false) => " in the shared folder",
        };
        let verdict = view.style.bold(&format!("Not found{place}: {names}."));
        if request.all {
            return format!("{verdict}\n");
        }
        let mut everywhere = "library --all".to_owned();
        for name in &request.skills {
            let _ = write!(everywhere, " --skill {}", shell_word(name));
        }
        return format!(
            "{verdict}\n\nLook in every folder: {}\n",
            command_keeping(&everywhere, &["--days", "--since", "--until"])
        );
    }
    let mut out = format!(
        "{} {} used {}.\n",
        view.style
            .bold(&format!("{}.", counted(report.count, "skill"))),
        grouped(report.used as u64),
        window_words(&report.window)
    );
    let mut rows: Vec<_> = report.rows.iter().collect();
    if request.sort.is_none() {
        rows.sort_by(|a, b| b.uses.cmp(&a.uses).then_with(|| a.name.cmp(&b.name)));
    }
    if asked {
        for row in rows {
            out.push_str(&library_skill(row, view));
        }
    } else if !rows.is_empty() {
        let shown = rows.len().min(view.rows());
        let mut cells = vec![["Skill", "Uses", "Used by", "Source"].map(str::to_owned)];
        cells.extend(rows[..shown].iter().map(|row| {
            [
                library_name(row),
                grouped(u64::from(row.uses)),
                uses_by_agent(&row.agents),
                row.source.clone().unwrap_or_else(|| "-".to_owned()),
            ]
        }));
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &cells),
            more(view.style, shown, rows.len())
        );
    }
    if report.missing_on_disk > 0 {
        let _ = writeln!(
            out,
            "\n{} in a lock file, but the folder is missing.",
            counted(report.missing_on_disk, "skill")
        );
    }
    if report.partial {
        out.push_str("\nSome skills or history could not be read, so counts may be low.\n");
    }
    let _ = writeln!(out, "\n{}", view.style.dim(NOT_COUNTED));
    out
}

fn library_name(row: &LibraryRow) -> String {
    if row.missing_on_disk {
        format!("{} (folder missing)", row.name)
    } else if row.parked {
        format!("{} (parked)", row.name)
    } else {
        row.name.clone()
    }
}

/// One skill of `library`: its uses, copy and mode for each agent.
fn library_skill(row: &LibraryRow, view: &View<'_>) -> String {
    let mut out = format!("\n{}", view.style.bold(&library_name(row)));
    if let Some(source) = &row.source {
        let _ = write!(out, "  from {source}");
    }
    out.push('\n');
    let used = row.agents.iter().filter(|(_, uses)| **uses > 0);
    let agents: BTreeSet<&String> = used
        .map(|(agent, _)| agent)
        .chain(row.copies.keys())
        .chain(row.modes.keys())
        .collect();
    let mut cells = vec![["Agent", "Uses", "Copy", "Mode"].map(str::to_owned)];
    let total = agents.len();
    let shown = total.min(view.rows());
    cells.extend(agents.into_iter().take(shown).map(|agent| {
        [
            agent_name(agent).to_owned(),
            grouped(u64::from(row.agents.get(agent).copied().unwrap_or(0))),
            match row.copies.get(agent) {
                Some(LibraryCopyStatus::Link) => "link to the shared folder",
                Some(LibraryCopyStatus::Same) => "same as the shared folder",
                Some(LibraryCopyStatus::Old) => "missed the last update",
                Some(LibraryCopyStatus::Changed) => "changed",
                None => "-",
            }
            .to_owned(),
            // The mode a copy is set to, also when the agent has it turned off.
            match row.modes.get(agent) {
                Some(InvocationMode::Manual) => "manual",
                Some(InvocationMode::Auto) => "automatic",
                Some(InvocationMode::Unsupported) | None => "-",
            }
            .to_owned(),
        ]
    }));
    out.push_str(&table(view.style, &cells));
    out.push_str(&more(view.style, shown, total));
    if !row.missing_on_disk {
        let _ = writeln!(
            out,
            "\nIts folders: {}",
            command(&format!("scan --skill {}", shell_word(&row.name)))
        );
    }
    out
}

/// `usage`: the most used skills, then the ones with no recorded use. That
/// is a lead, never a reason to park: only `usage --compare` weighs every
/// agent and the skills that name it. With `top` the report holds the most
/// used skills only, so it cannot say how many there are. `days` is what
/// `--compare` counts, which takes no `--since` or `--until`.
pub(super) fn usage_text(report: &UsageReport, days: u32, top: bool, view: &View<'_>) -> String {
    let unused: BTreeSet<&str> = report.unused.iter().map(String::as_str).collect();
    let mut idle: Vec<&SkillUsageRow> = Vec::new();
    let mut unknown: Vec<&SkillUsageRow> = Vec::new();
    let mut used: Vec<&SkillUsageRow> = Vec::new();
    for row in &report.rows {
        if row.recent_uses > 0 {
            used.push(row);
        } else if unused.contains(row.skill.as_str()) {
            idle.push(row);
        } else {
            unknown.push(row);
        }
    }
    used.sort_by(|a, b| {
        b.recent_uses
            .cmp(&a.recent_uses)
            .then_with(|| a.skill.cmp(&b.skill))
    });
    let window = window_words(&report.window);
    let mut parts = vec![format!("{} not used", grouped(idle.len() as u64))];
    if !unknown.is_empty() {
        parts.push(format!(
            "{} with usage unknown",
            grouped(unknown.len() as u64)
        ));
    }
    let mut out = if top {
        let verdict = format!("The {} used most {window}.", counted(used.len(), "skill"));
        format!("{}\n", view.style.bold(&verdict))
    } else {
        format!(
            "{} {}.\n",
            view.style.bold(&format!(
                "{} of {} used {window}.",
                grouped(used.len() as u64),
                counted(report.rows.len(), "skill")
            )),
            joined(&parts)
        )
    };
    if !used.is_empty() {
        let shown = used.len().min(view.rows());
        let mut rows = vec![["Most used", "Uses", "Last used", "Used by"].map(str::to_owned)];
        rows.extend(used[..shown].iter().map(|row| {
            [
                row.skill.clone(),
                grouped(u64::from(row.recent_uses)),
                day(row.last_used.as_deref()),
                uses_by_agent(&row.agents),
            ]
        }));
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &rows),
            more(view.style, shown, used.len())
        );
    }
    for (title, rows) in [("Not used", &idle), ("Usage unknown", &unknown)] {
        if rows.is_empty() {
            continue;
        }
        let shown = rows.len().min(view.rows());
        let _ = writeln!(out, "\n{}", view.style.bold(title));
        let width = rows[..shown]
            .iter()
            .map(|row| row.skill.chars().count())
            .max()
            .unwrap_or(0);
        for row in &rows[..shown] {
            let before = match &row.last_used {
                Some(at) => format!("last used {}", day(Some(at))),
                None => String::new(),
            };
            let _ = writeln!(
                out,
                "{}",
                format!("  {:<width$}  {before}", row.skill).trim_end()
            );
        }
        out.push_str(&more(view.style, shown, rows.len()));
    }
    if !idle.is_empty() {
        let _ = writeln!(
            out,
            "\nNo recorded use is not a reason to park. What to do with each skill, and why{}: {}",
            if report.window.days.is_some() {
                String::new()
            } else {
                format!(", from the last {}", counted(days as usize, "day"))
            },
            command_keeping("usage --compare", DAYS)
        );
    }
    if report.partial {
        out.push_str("\nSome history could not be read, so counts may be low:\n");
        let shown = report.observations.len().min(view.rows());
        for observation in &report.observations[..shown] {
            let _ = writeln!(
                out,
                "  {}: {}",
                view.home.display_path(&observation.path),
                observation.reason
            );
        }
        out.push_str(&more(view.style, shown, report.observations.len()));
    }
    let _ = writeln!(out, "\n{}", view.style.dim(NOT_COUNTED));
    out
}

/// `usage --compare`: every skill by what to do with it, the ones to act on
/// first. For one skill, what each agent sees and did.
pub(super) fn compare_text(answer: &UsageAnswer, asked: bool, view: &View<'_>) -> String {
    let mut by_advice: Vec<(UsageAdvice, Vec<(&str, &SkillCompare)>)> = [
        UsageAdvice::Park,
        UsageAdvice::MakeVisible,
        UsageAdvice::TurnOff,
        UsageAdvice::ManualOnly,
        UsageAdvice::NotEnoughEvidence,
        UsageAdvice::Keep,
    ]
    .into_iter()
    .map(|advice| (advice, Vec::new()))
    .collect();
    for row in &answer.rows {
        let (Some(skill), Some(compare)) = (&row.skill, &row.compare) else {
            continue;
        };
        if let Some((_, rows)) = by_advice
            .iter_mut()
            .find(|(advice, _)| *advice == compare.advice)
        {
            rows.push((skill, compare));
        }
    }
    let mut out = String::new();
    if asked {
        for (advice, rows) in &by_advice {
            for (skill, compare) in rows {
                out.push_str(&compared_skill(skill, *advice, compare, view));
            }
        }
        if out.is_empty() {
            out.push_str("No skill matches.\n");
        }
    } else {
        let acts = |advice: UsageAdvice| {
            !matches!(advice, UsageAdvice::Keep | UsageAdvice::NotEnoughEvidence)
        };
        let to_do: usize = by_advice
            .iter()
            .filter(|(advice, _)| acts(*advice))
            .map(|(_, rows)| rows.len())
            .sum();
        let count = |wanted: UsageAdvice| {
            by_advice
                .iter()
                .find(|(advice, _)| *advice == wanted)
                .map_or(0, |(_, rows)| rows.len())
        };
        let verdict = if to_do == 0 {
            view.verdict(
                "Nothing to change.",
                "Nothing to change in what could be read.",
            )
            .to_owned()
        } else {
            format!("{} to change.", counted(to_do, "skill"))
        };
        let _ = writeln!(
            out,
            "{} {} to keep, {} without enough history to tell.",
            view.style.bold(&verdict),
            grouped(count(UsageAdvice::Keep) as u64),
            grouped(count(UsageAdvice::NotEnoughEvidence) as u64)
        );
        let mut example = None;
        for (advice, rows) in &by_advice {
            if rows.is_empty() {
                continue;
            }
            let _ = writeln!(out, "\n{}", view.style.bold(advice_words(*advice)));
            let shown = rows.len().min(view.rows());
            let width = rows[..shown]
                .iter()
                .map(|(skill, _)| skill.chars().count())
                .max()
                .unwrap_or(0);
            for (skill, compare) in &rows[..shown] {
                let _ = writeln!(out, "  {skill:<width$}  {}", compare.why);
            }
            out.push_str(&more(view.style, shown, rows.len()));
            example = example.or_else(|| rows.first().map(|(skill, _)| *skill));
        }
        if let Some(skill) = example {
            let _ = writeln!(
                out,
                "\nWhat each agent sees of one skill: {}",
                command_keeping(
                    &format!("usage --compare --skill {}", shell_word(skill)),
                    DAYS
                )
            );
        }
    }
    for note in &answer.notes {
        let _ = writeln!(out, "{}", view.style.dim(&format!("note: {note}")));
    }
    out
}

fn compared_skill(
    skill: &str,
    advice: UsageAdvice,
    compare: &SkillCompare,
    view: &View<'_>,
) -> String {
    let mut out = format!(
        "{}\n  {}\n",
        view.style
            .bold(&format!("{skill}: {}", advice_words(advice).to_lowercase())),
        compare.why
    );
    if let Some(days) = compare.days_here {
        let _ = writeln!(out, "  Installed {} ago.", counted(days as usize, "day"));
    }
    let mut rows = vec![["Agent", "Uses", "You asked", "It chose", "Sees"].map(str::to_owned)];
    let shown = compare.agents.len().min(view.rows());
    rows.extend(compare.agents.iter().take(shown).map(|(agent, side)| {
        let sees = match (side.listed_as, side.shown_chars, side.full_chars) {
            (Some(ListedAs::Shortened), Some(shown), Some(full)) => {
                format!("{shown} of {full} description characters")
            }
            (Some(ListedAs::Shortened), ..) => "part of the description".to_owned(),
            (Some(ListedAs::Full), ..) => "the full description".to_owned(),
            (Some(ListedAs::NameOnly), ..) => "only the name".to_owned(),
            (Some(ListedAs::NameAndPath), ..) => "the name and path".to_owned(),
            (Some(ListedAs::LeftOut), ..) => "over budget".to_owned(),
            (Some(ListedAs::Hidden), ..) => "hidden".to_owned(),
            (None, ..) => "not known".to_owned(),
        };
        [
            agent_name(agent).to_owned(),
            side.uses.to_string(),
            side.asked.to_string(),
            side.chose.to_string(),
            sees,
        ]
    }));
    out.push_str(&table(view.style, &rows));
    out.push_str(&more(view.style, shown, compare.agents.len()));
    if !compare.linked_from.is_empty() {
        let _ = writeln!(out, "  Named by {}.", joined(&compare.linked_from));
    }
    out
}

fn advice_words(advice: UsageAdvice) -> &'static str {
    match advice {
        UsageAdvice::MakeVisible => "Make visible",
        UsageAdvice::TurnOff => "Turn off for one agent",
        UsageAdvice::ManualOnly => "Make manual only",
        UsageAdvice::Park => "Park",
        UsageAdvice::NotEnoughEvidence => "Not enough history",
        UsageAdvice::Keep => "Keep",
    }
}

/// Whether the last recorded session showed `entry` in another way than the
/// estimate. A Claude Code session says only that there was a description.
fn session_differs(entry: &ListingEntry) -> bool {
    let listed = |state| match state {
        ListingState::Omitted => ListingState::Hidden,
        ListingState::Truncated if entry.observed_description_chars.is_none() => {
            ListingState::Described
        }
        state => state,
    };
    entry
        .observed
        .is_some_and(|observed| listed(observed) != listed(entry.state))
}

fn listed_words(state: ListingState) -> &'static str {
    match state {
        ListingState::Described => "the description",
        ListingState::Truncated => "part of the description",
        ListingState::NameOnly => "only the name",
        ListingState::NameAndPath => "the name and path",
        ListingState::Omitted | ListingState::Hidden => "nothing",
    }
}

/// `listing`: one row per agent whose skill list can be estimated, then the
/// skills whose description it cuts, then what a recorded session showed.
/// For the other agents only the skills in their folders are known.
pub(super) fn listing_text(report: &ListingReport, view: &View<'_>) -> String {
    let count = |row: &HarnessListing, state: ListingState| {
        row.entries
            .iter()
            .filter(|entry| entry.state == state)
            .count()
    };
    // A skill without a description shows all it has, so nothing was cut.
    let is_cut = |entry: &ListingEntry| match entry.state {
        ListingState::Omitted | ListingState::Truncated => true,
        ListingState::NameOnly => entry.full_description_chars > 0,
        ListingState::Described | ListingState::NameAndPath | ListingState::Hidden => false,
    };
    let cut = |row: &HarnessListing| row.entries.iter().any(is_cut);
    let place = |row: &HarnessListing| match &row.scope {
        RootScope::Global => "Global".to_owned(),
        RootScope::Project(project) => view.home.display_path(&project.0),
    };
    let names = |rows: &[&HarnessListing]| {
        let names: BTreeSet<&str> = rows
            .iter()
            .map(|row| agent_name(row.harness.as_str()))
            .collect();
        let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        (names.len(), joined(&names))
    };
    let (estimated, folders): (Vec<&HarnessListing>, Vec<_>) = report
        .listings
        .iter()
        .partition(|row| row.evidence == ListingEvidence::Preview);
    let short: Vec<&HarnessListing> = estimated.iter().copied().filter(|row| cut(row)).collect();
    let verdict = match (names(&short), names(&estimated)) {
        ((0, _), (0, _)) => "What agents show of each skill is not known.".to_owned(),
        ((0, _), (_, all)) => view
            .verdict(
                &format!("Nothing is cut from the skill lists of {all}."),
                &format!("Nothing is cut from the skill lists of {all} in what could be read."),
            )
            .to_owned(),
        ((1, one), _) => format!("{one} cuts its skill list to fit the budget."),
        ((_, many), _) => format!("{many} cut their skill lists to fit the budget."),
    };
    let mut out = format!(
        "{} Estimated from skill folders and settings.\n",
        view.style.bold(&verdict)
    );
    out.push_str(view.may_miss());
    let shown = estimated.len().min(view.rows());
    let mut rows = vec![[
        "Agent",
        "In full",
        "Shortened",
        "Name only",
        "Name and path",
        "Left out",
        "Hidden",
        "Budget",
        "Where",
    ]
    .map(str::to_owned)];
    rows.extend(estimated[..shown].iter().map(|row| {
        [
            agent_name(row.harness.as_str()).to_owned(),
            count(row, ListingState::Described).to_string(),
            count(row, ListingState::Truncated).to_string(),
            count(row, ListingState::NameOnly).to_string(),
            count(row, ListingState::NameAndPath).to_string(),
            count(row, ListingState::Omitted).to_string(),
            count(row, ListingState::Hidden).to_string(),
            row.budget.map_or_else(
                || "-".to_owned(),
                |budget| {
                    format!(
                        "{} of {} {}",
                        grouped(row.full_size),
                        grouped(budget),
                        row.budget_unit
                    )
                },
            ),
            place(row),
        ]
    }));
    if !estimated.is_empty() {
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &rows),
            more(view.style, shown, estimated.len())
        );
    }
    for row in &short {
        out.push_str(&cut_skills(row, &place(row), is_cut, view));
    }
    for row in &estimated {
        out.push_str(&session_text(row, &place(row), view));
    }
    if !folders.is_empty() {
        let shown = folders.len().min(view.rows());
        let mut rows = vec![["Agent", "In its folders", "Hidden", "Where"].map(str::to_owned)];
        rows.extend(folders[..shown].iter().map(|row| {
            [
                agent_name(row.harness.as_str()).to_owned(),
                row.entries.len().to_string(),
                count(row, ListingState::Hidden).to_string(),
                place(row),
            ]
        }));
        let _ = write!(
            out,
            "\n{}\n{}{}",
            view.style
                .bold("Skills found, but not known how the agent shows them"),
            table(view.style, &rows),
            more(view.style, shown, folders.len())
        );
    }
    if !short.is_empty() {
        let _ = writeln!(
            out,
            "\nFind skills to park, to make room: {}",
            command("usage --compare")
        );
    }
    let _ = writeln!(out, "\n{}", view.style.dim(NOT_COUNTED));
    out
}

/// The skills one agent does not show in full, least shown first.
fn cut_skills(
    row: &HarnessListing,
    place: &str,
    is_cut: impl Fn(&ListingEntry) -> bool,
    view: &View<'_>,
) -> String {
    let mut entries: Vec<_> = row
        .entries
        .iter()
        .filter(|entry| is_cut(entry))
        .map(|entry| {
            let (order, words) = match entry.state {
                ListingState::Omitted => (0, "left out".to_owned()),
                ListingState::NameOnly => (1, "name only".to_owned()),
                _ => (
                    2,
                    format!(
                        "{} of {} description characters",
                        entry.shown_description_chars, entry.full_description_chars
                    ),
                ),
            };
            (order, entry.shown_description_chars, &entry.name, words)
        })
        .collect();
    entries.sort();
    let shown = entries.len().min(view.rows());
    let mut cells = vec![[
        format!("{} in {place}", agent_name(row.harness.as_str())),
        "Shows".to_owned(),
    ]];
    cells.extend(
        entries[..shown]
            .iter()
            .map(|(_, _, name, words)| [(*name).clone(), words.clone()]),
    );
    format!(
        "\n{}{}",
        table(view.style, &cells),
        more(view.style, shown, entries.len())
    )
}

/// The skills a recorded session showed in another way than the estimate.
fn session_text(row: &HarnessListing, place: &str, view: &View<'_>) -> String {
    let Some(session) = &row.observed_session else {
        return String::new();
    };
    let differ: Vec<_> = row
        .entries
        .iter()
        .filter(|entry| session_differs(entry))
        .collect();
    let agent = agent_name(row.harness.as_str());
    let when = match &session.at {
        Some(at) => format!("of {}", day(Some(at))),
        None => "without a date".to_owned(),
    };
    if differ.is_empty() {
        return format!("\nThe {agent} session {when} in {place} matches the estimate.\n");
    }
    let shown = differ.len().min(view.rows());
    let mut cells = vec![["Skill", "That session showed", "Estimate now"].map(str::to_owned)];
    cells.extend(differ[..shown].iter().map(|entry| {
        [
            entry.name.clone(),
            listed_words(entry.observed.unwrap_or(ListingState::Hidden)).to_owned(),
            listed_words(entry.state).to_owned(),
        ]
    }));
    format!(
        "\n{}\n{}{}",
        view.style.bold(&format!(
            "The {agent} session {when} in {place} differs for {}",
            counted(differ.len(), "skill")
        )),
        table(view.style, &cells),
        more(view.style, shown, differ.len())
    )
}

pub(super) fn actions_text(report: &actions::Report, view: &View<'_>) -> String {
    let prs = &report.prs;
    let pushes = &report.pushes.counts;
    let mut out = format!(
        "Pull requests: {} confirmed, {} failed, {} unknown.\nGit pushes: {} confirmed, {} unchanged, {} failed, {} unknown.\nLocal sessions modified in the last {} days, up to {} per agent.\n",
        prs.confirmed, prs.failed, prs.unknown, pushes.confirmed, report.pushes.unchanged, pushes.failed, pushes.unknown, report.history_days, report.limit_per_agent
    );
    if let Some(window) = &report.window {
        let _ = writeln!(
            out,
            "Calls in the last {}. Excluded {} without a recorded time.",
            counted(window.days as usize, "day"),
            counted(window.undated, "attempt")
        );
    }
    let _ = writeln!(out, "{}", report.coverage);
    for (agent, count) in &report.sessions_read {
        let _ = writeln!(
            out,
            "  {}: {} read",
            agent_name(agent.as_str()),
            counted(*count, "session")
        );
    }
    for (counts, heading) in [
        (prs, "Used before confirmed PRs"),
        (pushes, "Used before confirmed pushes"),
    ] {
        let mut skills: Vec<_> = counts.confirmed_by_skill.iter().collect();
        skills.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let shown = skills.len().min(view.rows());
        if shown > 0 {
            let mut rows = vec![["Skill", heading].map(str::to_owned)];
            for (name, count) in &skills[..shown] {
                rows.push([(*name).clone(), format!("{count} of {}", counts.confirmed)]);
            }
            let _ = write!(
                out,
                "\n{}{}",
                table(view.style, &rows),
                more(view.style, shown, skills.len())
            );
        }
    }
    let total = report.attempts.len();
    let shown = total.min(view.rows());
    if shown > 0 {
        let mut rows =
            vec![["Session", "Action", "Result", "Skills used before the call"].map(str::to_owned)];
        for a in &report.attempts[..shown] {
            rows.push([
                format!("{} {}", agent_name(a.harness.as_str()), a.session),
                match a.action {
                    actions::Action::PrCreate => "Create PR",
                    actions::Action::Push => "Git push",
                }
                .into(),
                format!("{:?}", a.status),
                if a.skills_before.is_empty() {
                    "None recorded".into()
                } else {
                    a.skills_before.join(", ")
                },
            ]);
        }
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &rows),
            more(view.style, shown, total)
        );
    }
    out
}

/// `sessions`: what each agent's recent sessions say, then the skills to act
/// on.
pub(super) fn sessions_text(report: &SkillSessionsReport, view: &View<'_>) -> String {
    let read: usize = report.agents.iter().map(|agent| agent.sessions_read).sum();
    let mut out = format!(
        "{} From the last {} days.\n",
        view.style
            .bold(&format!("{} read.", counted(read, "session"))),
        report.history_days
    );
    out.push_str(view.may_miss());
    let mut rows =
        vec![["Agent", "Sessions", "Used a skill", "Maybe missed one"].map(str::to_owned)];
    let mut silent = Vec::new();
    for agent in &report.agents {
        let name = agent_name(agent.harness.as_str()).to_owned();
        if agent.sessions_read == 0 {
            silent.push(name);
            continue;
        }
        let known =
            agent.records == skill_studio_core::skill_sessions::SessionRecords::ListingAndUses;
        let cell = |count: usize| {
            if known {
                grouped(count as u64)
            } else {
                "-".to_owned()
            }
        };
        rows.push([
            name,
            grouped(agent.sessions_read as u64),
            cell(agent.sessions_with_use),
            cell(agent.sessions_with_miss),
        ]);
    }
    let agents = rows.len() - 1;
    let shown = agents.min(view.rows());
    if agents > 0 {
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &rows[..=shown]),
            more(view.style, shown, agents)
        );
    }
    if !silent.is_empty() {
        let _ = writeln!(out, "  No saved sessions read for {}.", joined(&silent));
    }
    let groups = [
        (
            SkillSessionFlag::PossiblyMissed,
            "Maybe missed: a first prompt matched the description, and no skill ran",
        ),
        (
            SkillSessionFlag::UsedWhileNameOnly,
            "Used while the agent saw only its name",
        ),
        (
            SkillSessionFlag::ListedNeverUsed,
            "In nearly every session's skill list, never used",
        ),
        (
            SkillSessionFlag::NotDescribedNow,
            "Description not in the current skill list",
        ),
        (
            SkillSessionFlag::NotReachable,
            "Installed where the agent does not read it",
        ),
    ];
    for (flag, title) in groups {
        let mut by_skill: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for skill in report.skills.iter().filter(|s| s.flags.contains(&flag)) {
            let agents = by_skill.entry(&skill.name).or_default();
            let agent = agent_name(skill.harness.as_str()).to_owned();
            if !agents.contains(&agent) {
                agents.push(agent);
            }
        }
        if by_skill.is_empty() {
            continue;
        }
        let shown = by_skill.len().min(view.rows());
        let _ = writeln!(
            out,
            "\n{}",
            view.style
                .bold(&format!("{title} ({})", grouped(by_skill.len() as u64)))
        );
        let width = by_skill
            .keys()
            .take(shown)
            .map(|name| name.chars().count())
            .max()
            .unwrap_or(0);
        for (name, agents) in by_skill.iter().take(shown) {
            let _ = writeln!(out, "  {name:<width$}  {}", joined(agents));
        }
        out.push_str(&more(view.style, shown, by_skill.len()));
    }
    out
}

/// One kind of thing an agent has set up: global names and project folders.
#[derive(Default)]
struct SetUp {
    global: BTreeSet<String>,
    projects: BTreeSet<String>,
}

/// `extras`: per agent, what is set up besides skills.
pub(super) fn extras_text(report: &ExtrasReport, view: &View<'_>) -> String {
    let kind_words = |kind: &str| match kind {
        "hook" => "hooks".to_owned(),
        "instruction" => "instruction files".to_owned(),
        "mcp_server" => "MCP servers".to_owned(),
        other => other.replace('_', " "),
    };
    if report.entries.is_empty() {
        return format!(
            "{}\n",
            view.style
                .bold(view.nothing("No hooks, MCP servers or instruction files found."))
        );
    }
    let mut groups: BTreeMap<(&str, &str), SetUp> = BTreeMap::new();
    // One file can hold the settings of every project, so it is read again
    // for each.
    let mut problems = BTreeSet::new();
    let mut found = 0;
    for entry in &report.entries {
        if entry.status != "found" {
            problems.insert(format!(
                "  {}: {}",
                view.home.display_path(&entry.path),
                entry.status
            ));
            continue;
        }
        found += 1;
        let SetUp { global, projects } = groups.entry((&entry.harness, &entry.kind)).or_default();
        match &entry.project {
            None => {
                global.insert(
                    entry
                        .name
                        .clone()
                        .unwrap_or_else(|| view.home.display_path(&entry.path)),
                );
            }
            Some(project) => {
                projects.insert(view.home.display_path(project));
            }
        }
    }
    let shown = groups.len().min(view.rows());
    let mut rows = vec![["Agent", "What", "Projects", "Global"].map(str::to_owned)];
    rows.extend(groups.iter().take(shown).map(|((agent, kind), set_up)| {
        let SetUp { global, projects } = set_up;
        let mut names: Vec<String> = global.iter().take(view.rows()).cloned().collect();
        if names.len() < global.len() {
            names.push(format!("{} more", global.len() - names.len()));
        }
        [
            agent_name(agent).to_owned(),
            kind_words(kind),
            projects.len().to_string(),
            if names.is_empty() {
                "-".to_owned()
            } else {
                names.join(", ")
            },
        ]
    }));
    let mut verdict = format!("{} set up besides skills.", counted(found, "thing"));
    if !problems.is_empty() {
        let _ = write!(
            verdict,
            " {} could not be read.",
            counted(problems.len(), "file")
        );
    }
    let longest = groups.values().map(|set_up| set_up.global.len()).max();
    let cut = if shown < groups.len() {
        more(view.style, shown, groups.len())
    } else if longest.is_some_and(|names| names > view.rows()) {
        let all = longest.unwrap_or(0).max(groups.len());
        format!("  {}\n", view.style.dim(&all_rows("every name", all)))
    } else {
        String::new()
    };
    let mut out = format!("{}\n", view.style.bold(&verdict));
    if !groups.is_empty() {
        let _ = write!(out, "\n{}{cut}", table(view.style, &rows));
    }
    if !problems.is_empty() {
        let shown = problems.len().min(view.rows());
        let _ = writeln!(out, "\n{}", view.style.bold("Not read"));
        for problem in problems.iter().take(shown) {
            let _ = writeln!(out, "{problem}");
        }
        out.push_str(&more(view.style, shown, problems.len()));
    }
    let _ = writeln!(
        out,
        "\nEvery file: {}",
        command(&format!(
            "extras --json=full --limit {}",
            report.entries.len()
        ))
    );
    out
}

/// `events`: one row per change, newest first, with the id Undo takes.
/// `events` holds one more than the list shows when there are older ones.
/// `after` says the list starts below a change the user named, and `drift`
/// that they asked which files changed since.
/// `effects` says what each undo changes.
pub(super) fn events_text(
    events: &[EventDto],
    effects: &BTreeMap<EventId, UndoEffect>,
    after: bool,
    drift: bool,
    view: &View<'_>,
) -> String {
    let shown = events.len().min(view.rows());
    let has_older = events.len() > shown;
    let events = &events[..shown];
    let Some(last) = events.last() else {
        return if after {
            "No older changes.\n".to_owned()
        } else {
            "No changes recorded.\n".to_owned()
        };
    };
    let verdict = match (after, has_older) {
        (true, _) => format!("{}, newest first.", counted(shown, "older change")),
        (false, true) => format!("The last {}, newest first.", counted(shown, "change")),
        (false, false) => format!("{}, newest first.", counted(shown, "change")),
    };
    let also = |event: &EventDto| {
        let skills = effects
            .get(&event.id)
            .filter(|_| event.restore == RestoreCapability::Yes)
            .map_or(&[][..], |effect| &effect.also);
        also_undoes(
            &skills
                .iter()
                .map(|skill| skill.0.clone())
                .collect::<Vec<_>>(),
        )
    };
    let mut rows = vec![["When (UTC)", "Change", "Skill", "Undo with"].map(str::to_owned)];
    rows.extend(events.iter().map(|event| {
        let agent = event.harness.as_ref().map_or_else(String::new, |agent| {
            format!(" for {}", agent_name(agent.as_str()))
        });
        let undo = match &event.restore {
            RestoreCapability::Yes => match event.drift {
                DriftState::Clean => format!("{}  files unchanged since", event.id.0),
                DriftState::Drifted => format!("{}  files changed since", event.id.0),
                DriftState::Unchecked => event.id.0.clone(),
            },
            RestoreCapability::Reverted { .. } => "undone".to_owned(),
            RestoreCapability::BackupExpired { .. } => "too old to undo".to_owned(),
            // The Change column says that it did not finish.
            RestoreCapability::NotCompleted { .. }
            | RestoreCapability::NoInverse
            | RestoreCapability::UnknownKind => "-".to_owned(),
        };
        let undo = match also(event) {
            also if also.is_empty() => undo,
            also => format!("{undo}  {also}"),
        };
        [
            event.ts.format("%Y-%m-%d %H:%M").to_string(),
            format!("{}{agent}", change_words(&event.kind, &event.status)),
            if event.skill.0.is_empty() {
                "-".to_owned()
            } else {
                event.skill.0.clone()
            },
            undo,
        ]
    }));
    let mut out = format!(
        "{}\n\n{}",
        view.style.bold(&verdict),
        table(view.style, &rows)
    );
    let undo = |drifted: bool| {
        events.iter().find(|event| {
            event.restore == RestoreCapability::Yes
                // The example is a change that finished.
                && event.status == "done"
                && (event.drift == DriftState::Drifted) == drifted
                // Undo never deletes an edited independent copy, forced or not.
                && !(drifted && event.kind == "make_independent_copy")
                && !(drifted
                    && effects
                        .get(&event.id)
                        .is_some_and(|effect| effect.refused_when_forced))
        })
    };
    out.push('\n');
    for (drifted, what, force) in [
        (false, "Undo a change", ""),
        (true, "Undo one and lose what changed since", " --force"),
    ] {
        let Some(event) = undo(drifted) else {
            continue;
        };
        let also = match also(event) {
            also if also.is_empty() => also,
            also => format!(" ({also})"),
        };
        let _ = writeln!(
            out,
            "{what}{also}: {}",
            undo_command(
                &event.id.0,
                force,
                effects
                    .get(&event.id)
                    .iter()
                    .flat_map(|effect| &effect.projects)
            )
        );
    }
    if has_older {
        let drift = if drift { " --check-drift" } else { "" };
        let _ = writeln!(
            out,
            "Older changes: {}",
            command_keeping(
                &format!("events --cursor {}{drift}", last.id.0),
                &["--skill", "--limit"]
            )
        );
    }
    out
}

/// The words for a change. One that did not finish (`status` is `failed`,
/// `interrupted` or `pending`) starts with that word, so that no row reads
/// as done when it is not: `Failed: installed`.
pub(super) fn change_words(kind: &str, status: &str) -> String {
    let words = kind_words(kind);
    if status == "done" {
        return words;
    }
    let mut status = status.replace('_', " ");
    if let Some(first) = status.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    let mut lower = words.chars();
    match lower.next() {
        Some(first) => format!("{status}: {}{}", first.to_lowercase(), lower.as_str()),
        None => status,
    }
}

/// The app's words for each kind of change (`skill-history-restore-policy.ts`).
fn kind_words(kind: &str) -> String {
    match kind {
        "install" => "Installed",
        "remove" => "Removed",
        "update" => "Updated",
        "park" => "Parked",
        "unpark" => "Unparked",
        "harness_disable" | "agent_switch_off" => "Turned off",
        "harness_enable" | "agent_switch_on" => "Turned on",
        "move_aside_disable" => "Moved aside",
        "move_aside_restore" => "Moved back",
        "listing_setting_change" => "Agent setting changed",
        "mcp_server_change" => "MCP server command changed",
        "invocation_change" => "Invocation changed",
        "fork" => "Forked",
        "unlink_harness" => "Agent link removed",
        "relink_harness" => "Agent link restored",
        "explode_shared_dir" => "Whole-folder link converted",
        "materialize_then_disable" => "Agent copy turned off",
        "reconcile_remove_stale_link" => "Stale link removed",
        "reconcile_add_link" => "Agent link added",
        "repair_remove_link" => "Broken link removed",
        "repair_relink_link" => "Link repaired",
        "make_independent_copy" => "Independent copy created",
        "repair_skill_frontmatter" => "Frontmatter repaired",
        "review_date_change" => "Review date changed",
        "restore" => "Restored",
        "quarantine_prune" => "Quarantine pruned",
        "split" => "Split into agent copies",
        "recovery_plan_dropped" => "Recovery plan dropped",
        other => return other.replace('_', " "),
    }
    .to_owned()
}

/// `pack list`: one row per pack. For a pack asked for by name, or the only
/// one, its skills and commands. One source is several packs when projects
/// pin different versions of it.
pub(super) fn packs_text(report: &PackReport, asked: bool, view: &View<'_>) -> String {
    // The summary names the MCP argument; the CLI's flag follows below.
    let unchecked = " (pass remote to check)";
    let mut out = format!(
        "{}\n",
        view.style.bold(&report.summary.replace(unchecked, ""))
    );
    if report.completeness == Completeness::Partial {
        out.push_str(MAY_MISS);
    }
    if report.packs.is_empty() {
        return out;
    }
    if report.packs.len() > 1 && !asked {
        let shown = report.packs.len().min(view.rows());
        let mut rows = vec![["Pack", "State"].map(str::to_owned)];
        rows.extend(
            report.packs[..shown]
                .iter()
                .map(|pack| [pack.source.clone(), pack.summary.clone()]),
        );
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &rows),
            more(view.style, shown, report.packs.len())
        );
        let _ = writeln!(
            out,
            "\nThe skills of one pack: {}",
            command_keeping(
                &format!("pack show {}", shell_word(&report.packs[0].source)),
                &["--project-path"]
            )
        );
        if report.summary.contains(unchecked) {
            let _ = writeln!(
                out,
                "Check every pack for updates: {}",
                command_keeping("pack list --remote", &["--project-path"])
            );
        }
        return out;
    }
    for pack in &report.packs {
        let pin = pack
            .ref_pin
            .as_deref()
            .map_or_else(String::new, |pin| format!(" @ {pin}"));
        let _ = writeln!(
            out,
            "\n{}{pin}\n  {}",
            view.style.bold(&pack.source),
            pack.summary
        );
        let shown = pack.skills.len().min(view.rows());
        let mut rows = vec![["Skill", "State", "Where"].map(str::to_owned)];
        rows.extend(pack.skills[..shown].iter().map(|skill| {
            let mut state = Vec::new();
            if skill.forked {
                state.push("fork");
            }
            if skill.edited == Some(true) {
                state.push("edited");
            }
            if skill.behind == Some(true) {
                state.push("update available");
            }
            state.extend(skill.invocation_change.as_deref());
            [
                skill.name.clone(),
                if state.is_empty() {
                    "-".to_owned()
                } else {
                    state.join(", ")
                },
                match &skill.scope {
                    RootScope::Global => "Global".to_owned(),
                    RootScope::Project(project) => view.home.display_path(&project.0),
                },
            ]
        }));
        let _ = write!(
            out,
            "{}{}",
            table(view.style, &rows),
            more(view.style, shown, pack.skills.len())
        );
        if !pack.subagents_not_installed.is_empty() {
            let _ = writeln!(
                out,
                "\nSubagents not installed: {}",
                joined(&pack.subagents_not_installed)
            );
        }
        if let Some(original) = &pack.original {
            for (label, names) in [
                ("Differ from", &original.differs),
                ("Only in", &original.not_in_source),
            ] {
                if !names.is_empty() {
                    let _ = writeln!(out, "\n{label} {}: {}", original.source, joined(names));
                }
            }
        }
        if let Some(install) = &pack.install_command {
            let _ = writeln!(out, "\nInstall it elsewhere: {install}");
        }
        for update in &pack.update_commands {
            let _ = writeln!(out, "Update it: {update}");
        }
        if report.summary.contains(unchecked) {
            let _ = writeln!(
                out,
                "Check it for updates: {}",
                command_keeping(
                    &format!("pack show {} --remote", shell_word(&pack.source)),
                    &["--project-path"]
                )
            );
        }
    }
    out
}

/// `invocation`: who picks each skill, the ones agents disagree on first.
/// For the skill `asked` for, every copy and where it is.
pub(super) fn invocation_text(report: &InvocationReport, asked: bool, view: &View<'_>) -> String {
    if !asked {
        return modes_text(report.skills.iter().collect(), view);
    }
    let skills = report.skills.iter();
    let modes: Vec<String> = skills.map(|skill| skill_modes(skill, view)).collect();
    modes.join("\n")
}

/// `invocation --mismatches`: the same rows, only where agents disagree.
pub(super) fn mismatches_text(report: &InvocationReport, view: &View<'_>) -> String {
    modes_text(report.skills.iter().filter(|s| differs(s)).collect(), view)
}

/// Agents disagree on a skill that at least one of them can use.
fn differs(skill: &SkillInvocationReport) -> bool {
    skill.mismatch && skill.deployments.iter().any(|copy| copy.off.is_none())
}

fn only_parked(skill: &SkillInvocationReport) -> bool {
    let mut copies = skill.deployments.iter().peekable();
    copies.peek().is_some() && copies.all(|copy| copy.off == Some(CopyOff::Parked))
}

fn off_words(off: CopyOff) -> &'static str {
    match off {
        CopyOff::Parked => "parked",
        CopyOff::TurnedOff => "off",
        CopyOff::BrokenLink => "broken link",
    }
}

pub(super) fn mode_words(mode: &InvocationMode) -> &'static str {
    match mode {
        InvocationMode::Manual => "only when you ask",
        InvocationMode::Auto => "agent can pick it",
        InvocationMode::Unsupported => "not known",
    }
}

/// One skill of `invocation`: every copy, who reads it and how.
fn skill_modes(skill: &SkillInvocationReport, view: &View<'_>) -> String {
    let name = &skill.skill.0;
    let verdict = if only_parked(skill) {
        format!("{name} is parked, so no agent can use it.")
    } else if skill.deployments.iter().all(|copy| copy.off.is_some()) {
        format!("No agent can use {name} now.")
    } else if skill.mismatch {
        format!("{name} differs between agents or copies.")
    } else {
        view.verdict(
            &format!("Every agent treats {name} the same way."),
            &format!("No difference for {name} in what could be read."),
        )
        .to_owned()
    };
    let words = |copy: &InvocationDeployment| match copy.off {
        None => mode_words(&copy.mode).to_owned(),
        Some(off) => format!("{}; set to: {}", off_words(off), mode_words(&copy.mode)),
    };
    let shown = skill.deployments.len().min(view.rows());
    let mut cells = vec![["Agent", "Invocation", "Folder"].map(str::to_owned)];
    cells.extend(skill.deployments[..shown].iter().map(|copy| {
        [
            agent_name(copy.harness.as_str()).to_owned(),
            words(copy),
            view.home.display_path(&copy.path),
        ]
    }));
    format!(
        "{}\n{}\n{}{}",
        view.style.bold(&verdict),
        view.may_miss(),
        table(view.style, &cells),
        more(view.style, shown, skill.deployments.len())
    )
}

/// Each skill with the agents that wait for you and the ones that can pick
/// it, the skills agents disagree on first.
fn modes_text(mut skills: Vec<&SkillInvocationReport>, view: &View<'_>) -> String {
    let split = skills.iter().filter(|skill| differs(skill)).count();
    let same = "Every agent treats each skill the same way.";
    let verdict = match (split, skills.is_empty()) {
        (0, true) => view.nothing(same).to_owned(),
        (0, false) => view
            .verdict(same, "No differences in what could be read.")
            .to_owned(),
        (1, _) => "1 skill differs between agents or copies.".to_owned(),
        (split, _) => format!(
            "{} differ between agents or copies.",
            counted(split, "skill")
        ),
    };
    let mut out = format!("{}\n", view.style.bold(&verdict));
    if skills.is_empty() {
        return out;
    }
    out.push_str(view.may_miss());
    skills.sort_by_key(|skill| !differs(skill));
    let shown = skills.len().min(view.rows());
    let mut cells = vec![["Skill", "Only when you ask", "Agent can pick it"].map(str::to_owned)];
    cells.extend(skills[..shown].iter().map(|skill| {
        let parked = only_parked(skill);
        let agents = |mode: InvocationMode| {
            let names: BTreeSet<String> = skill
                .deployments
                .iter()
                .filter(|copy| copy.mode == mode && !parked)
                .map(|copy| {
                    let agent = agent_name(copy.harness.as_str());
                    copy.off.map_or_else(
                        || agent.to_owned(),
                        |off| format!("{agent} ({})", off_words(off)),
                    )
                })
                .collect();
            if names.is_empty() {
                "-".to_owned()
            } else {
                names.into_iter().collect::<Vec<_>>().join(", ")
            }
        };
        let name = &skill.skill.0;
        [
            if parked {
                format!("{name} (parked)")
            } else {
                name.clone()
            },
            agents(InvocationMode::Manual),
            agents(InvocationMode::Auto),
        ]
    }));
    let _ = write!(
        out,
        "\n{}{}",
        table(view.style, &cells),
        more(view.style, shown, skills.len())
    );
    out
}

/// `Claude Code 12, Codex 3`, most uses first.
pub(super) fn uses_by_agent(agents: &BTreeMap<String, u32>) -> String {
    let mut agents: Vec<(&String, &u32)> = agents.iter().filter(|(_, uses)| **uses > 0).collect();
    agents.sort_by_key(|(_, uses)| std::cmp::Reverse(**uses));
    if agents.is_empty() {
        return "-".to_owned();
    }
    agents
        .into_iter()
        .map(|(agent, uses)| format!("{} {uses}", agent_name(agent)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn window_words(window: &UsageWindow) -> String {
    // A plain date is midnight UTC in the report.
    let plain = |at: &Option<String>| {
        at.as_deref()
            .map(|at| at.strip_suffix("T00:00:00+00:00").unwrap_or(at).to_owned())
    };
    match (window.days, plain(&window.since), plain(&window.until)) {
        (Some(days), ..) => format!("in the last {}", counted(days as usize, "day")),
        (None, Some(since), Some(until)) => format!("from {since} to {until}"),
        (None, Some(since), None) => format!("since {since}"),
        (None, None, Some(until)) => format!("before {until}"),
        (None, None, None) => "in the recorded history".to_owned(),
    }
}

/// The date part of a timestamp.
fn day(at: Option<&str>) -> String {
    at.map_or_else(
        || "-".to_owned(),
        |at| at.get(..10).unwrap_or(at).to_owned(),
    )
}
