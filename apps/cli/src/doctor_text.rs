//! `doctor` for a person: the verdict, one entry per problem with its next
//! step, then one row per agent. `--json` keeps a row for
//! every agent and project.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use skill_studio_core::doctor::DoctorInvariant;
use skill_studio_core::dto::{DoctorReport, DoctorViolation, Severity};
use skill_studio_core::harness::CatalogAgent;
use skill_studio_core::identity::RootScope;
use skill_studio_core::listing_cost::ListingCost;
use skill_studio_core::requirements::{RequirementCheck, RequirementState};
use skill_studio_core::scope::ScopePathDisplay;

/// Paths shown under one problem before the rest become a count.
const EXAMPLES: usize = 5;

/// The whole report. `home` is folded to `~` in every path.
pub(super) fn doctor_text(report: &DoctorReport, home: &Path) -> String {
    let mut problems = unmet_requirements(&report.requirements);
    problems.extend(violation_problems(
        &report.violations,
        Severity::Error,
        home,
    ));
    problems.extend(budget_problems(&report.listing_cost, "over_limit", home));
    problems.extend(violation_problems(
        &report.violations,
        Severity::Warning,
        home,
    ));
    problems.extend(budget_problems(&report.listing_cost, "near_limit", home));

    let verdict = match problems.len() {
        0 => "No problems found.".to_owned(),
        1 => "1 thing needs attention.".to_owned(),
        n => format!("{n} things need attention."),
    };
    let projects = project_count(&report.listing_cost);
    let places = if projects == 0 {
        String::new()
    } else {
        format!(" in Global and {}", counted(projects, "project"))
    };
    let mut out = format!(
        "{verdict} Checked {}{places}.\n",
        counted(report.checked as usize, "skill")
    );
    for problem in &problems {
        let _ = write!(out, "\n{problem}");
    }
    for note in violation_problems(&report.violations, Severity::Off, home) {
        let _ = write!(out, "\n{note}");
    }
    out.push_str(&skill_list_table(&report.listing_cost));
    out.push_str(&tools(&report.requirements));
    out.push_str("\nEvery project, a page at a time: add --json to this command.\n");
    out
}

/// One entry per kind of violation, with the first few paths.
fn violation_problems(
    violations: &[DoctorViolation],
    severity: Severity,
    home: &Path,
) -> Vec<String> {
    let mut groups: Vec<(DoctorInvariant, Vec<&DoctorViolation>)> = Vec::new();
    for violation in violations.iter().filter(|v| v.severity == severity) {
        match groups
            .iter_mut()
            .find(|(invariant, _)| *invariant == violation.invariant)
        {
            // One linked folder can stop several checks and gets a row for each.
            Some((_, rows)) if rows.contains(&violation) => {}
            Some((_, rows)) => rows.push(violation),
            None => groups.push((violation.invariant, vec![violation])),
        }
    }
    let word = match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Off => "note",
    };
    groups
        .into_iter()
        .map(|(invariant, rows)| {
            let mut text = format!(
                "{word}: {} ({})\n",
                check_words(invariant),
                counted(rows.len(), "place")
            );
            for row in rows.iter().take(EXAMPLES) {
                let detail = row.detail.replace(&home.display().to_string(), "~");
                let _ = writeln!(text, "  {}", home.display_path(&row.path));
                let _ = writeln!(text, "    {detail}");
            }
            if rows.len() > EXAMPLES {
                let _ = writeln!(text, "  and {} more", rows.len() - EXAMPLES);
            }
            if severity != Severity::Off {
                let _ = writeln!(text, "  {}", next_step(invariant));
            }
            text
        })
        .collect()
}

/// What each check looks at. The row's detail says what is wrong there, so
/// these never claim a finding of their own.
fn check_words(invariant: DoctorInvariant) -> &'static str {
    match invariant {
        DoctorInvariant::LinkResolvesInRoot => "skill links",
        DoctorInvariant::RegistryEntryHasFolder => "recorded copies and forks",
        DoctorInvariant::LockfileEntryHasFolder => "lock file entries",
        DoctorInvariant::NoFolderInTwoStates => "skills in two states at once",
        DoctorInvariant::QuarantineWithinCap => "recovery folders",
        DoctorInvariant::JournalHasNoOpenPlan => "unfinished changes in history",
    }
}

/// What the user can do about a kind of violation today.
fn next_step(invariant: DoctorInvariant) -> &'static str {
    match invariant {
        DoctorInvariant::LinkResolvesInRoot => {
            "Put the linked folder back or inside your home folder, or delete the link."
        }
        DoctorInvariant::RegistryEntryHasFolder => {
            "Put the folder back, or see what changed: skill-studio events"
        }
        DoctorInvariant::LockfileEntryHasFolder => {
            "Install the skill again: skill-studio add <source> --name <skill>"
        }
        DoctorInvariant::NoFolderInTwoStates => {
            "The same skill also exists somewhere else: installed, parked or off. Find and compare that copy before you delete this one."
        }
        DoctorInvariant::QuarantineWithinCap => {
            "Delete the copies you no longer need. Undo cannot bring back a change without them."
        }
        DoctorInvariant::JournalHasNoOpenPlan => {
            "See the unfinished changes: skill-studio recovery list"
        }
    }
}

/// Each requirement that is not met, with its fix. A check that could not
/// run is left to the Tools list: it is not known to be a problem.
fn unmet_requirements(requirements: &[RequirementCheck]) -> Vec<String> {
    requirements
        .iter()
        .filter(|check| check.is_unmet())
        .map(|check| {
            let mut text = format!(
                "error: {}{} is {}\n  Needed for: {}\n",
                check.label,
                version(check),
                state_words(check.state),
                check.needed_for
            );
            if let Some(fix) = &check.fix {
                let _ = writeln!(text, "  {fix}");
            }
            text
        })
        .collect()
}

fn state_words(state: RequirementState) -> &'static str {
    match state {
        RequirementState::Ready => "ready",
        RequirementState::Missing => "missing",
        RequirementState::TooOld => "too old",
        RequirementState::NotSignedIn => "not signed in",
        RequirementState::Unreachable => "not reachable",
        RequirementState::NotChecked => "not checked",
    }
}

/// One entry per agent whose skill list has `warning` anywhere.
fn budget_problems(rows: &[ListingCost], warning: &str, home: &Path) -> Vec<String> {
    by_agent(rows)
        .into_values()
        .filter_map(|rows| {
            let hit: Vec<&ListingCost> = rows
                .into_iter()
                .filter(|row| row.warning.as_deref() == Some(warning))
                .collect();
            let worst = highest(&hit)?;
            let over = warning == "over_limit";
            let agent = agent_name(worst);
            let global = hit.iter().any(|row| row.scope == RootScope::Global);
            let projects = hit.len() - usize::from(global);
            let places = match (global, projects) {
                (true, 0) => "Global".to_owned(),
                (true, n) => format!("Global and {}", counted(n, "project")),
                (false, n) => counted(n, "project"),
            };
            let mut text = format!(
                "warning: {agent}'s skill list is {} its budget in {places}\n",
                if over { "over" } else { "close to" },
            );
            let _ = writeln!(
                text,
                "  Highest: {}, {}, about {} tokens (budget {})",
                match &worst.scope {
                    RootScope::Global => "Global".to_owned(),
                    RootScope::Project(project) => home.display_path(&project.0),
                },
                counted(worst.listed_skills, "skill"),
                grouped(tokens(worst)),
                grouped(worst.limit_tokens.unwrap_or_default()),
            );
            let source = Path::new(&worst.limit_source);
            if source.is_absolute() {
                let _ = writeln!(text, "  Budget set in {}", home.display_path(source));
            } else {
                let _ = writeln!(text, "  Budget from {}", worst.limit_source);
            }
            if over {
                let _ = writeln!(
                    text,
                    "  {agent} shortens descriptions or leaves skills out, so it can miss the right skill."
                );
            }
            // Both commands read only projects in their scope, and this one may
            // be known only because the user named it.
            let (scope, listing) = match &worst.scope {
                RootScope::Global => (String::new(), String::new()),
                RootScope::Project(project) => {
                    let project = shell_word(&home.display_path(&project.0));
                    (
                        format!(" --project {project}"),
                        format!(" --for-project {project}"),
                    )
                }
            };
            let _ = writeln!(text, "  See the list: skill-studio listing{scope}{listing}");
            let _ = writeln!(
                text,
                "  Find skills to park: skill-studio usage --compare{scope}"
            );
            Some(text)
        })
        .collect()
}

/// One row per agent: its Global list and its highest project, each with the
/// budget that applies there. A project can set its own.
fn skill_list_table(rows: &[ListingCost]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let use_of = |row: Option<&ListingCost>| {
        row.map_or_else(
            || "-".to_owned(),
            |row| match row.limit_tokens {
                Some(limit) => format!("{} of {}", grouped(tokens(row)), grouped(limit)),
                None => grouped(tokens(row)),
            },
        )
    };
    let mut cells = vec![["Agent", "Skills", "Global", "Highest project"].map(str::to_owned)];
    for rows in by_agent(rows).into_values() {
        let (global, projects): (Vec<_>, Vec<_>) = rows
            .iter()
            .copied()
            .partition(|row| row.scope == RootScope::Global);
        let global = global.first().copied();
        cells.push([
            rows.first()
                .map(|row| agent_name(row).to_owned())
                .unwrap_or_default(),
            global.map_or_else(|| "-".to_owned(), |row| row.listed_skills.to_string()),
            use_of(global),
            use_of(highest(&projects)),
        ]);
    }
    let columns = if project_count(rows) > 0 { 4 } else { 3 };
    let widths: Vec<usize> = (0..columns)
        .map(|column| cells.iter().map(|row| row[column].len()).max().unwrap_or(0))
        .collect();
    let mut text = "\nSkill lists, in estimated tokens of the agent's budget\n".to_owned();
    for row in &cells {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(line, "  {cell:<width$}");
        }
        let _ = writeln!(text, "{}", line.trim_end());
    }
    text.push_str(
        "  From skill folders and recorded sessions. Skills that MCP servers serve are not counted.\n",
    );
    text
}

/// The tools Skill Studio uses, without the ones [`unmet_requirements`]
/// lists with their fix.
fn tools(requirements: &[RequirementCheck]) -> String {
    let mut text = String::new();
    for check in requirements.iter().filter(|check| !check.is_unmet()) {
        if text.is_empty() {
            text.push_str("\nTools\n");
        }
        let _ = writeln!(
            text,
            "  {}{}: {}",
            check.label,
            version(check),
            state_words(check.state)
        );
    }
    text
}

fn version(check: &RequirementCheck) -> String {
    check
        .version
        .as_deref()
        .map_or_else(String::new, |version| format!(" {version}"))
}

/// `path` as one shell word; `~/` stays outside the quotes so it expands.
fn shell_word(path: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+@".contains(c);
    let (home, rest) = path
        .strip_prefix("~/")
        .map_or(("", path), |rest| ("~/", rest));
    if rest.chars().all(plain) {
        path.to_owned()
    } else {
        format!("{home}'{}'", rest.replace('\'', "'\\''"))
    }
}

fn by_agent(rows: &[ListingCost]) -> BTreeMap<&str, Vec<&ListingCost>> {
    let mut agents: BTreeMap<&str, Vec<&ListingCost>> = BTreeMap::new();
    for row in rows {
        agents.entry(row.harness.as_str()).or_default().push(row);
    }
    agents
}

fn project_count(rows: &[ListingCost]) -> usize {
    by_agent(rows)
        .into_values()
        .map(|rows| {
            rows.iter()
                .filter(|row| row.scope != RootScope::Global)
                .count()
        })
        .max()
        .unwrap_or(0)
}

/// The row that uses most of its budget; without budgets, the longest list.
fn highest<'a>(rows: &[&'a ListingCost]) -> Option<&'a ListingCost> {
    rows.iter().copied().max_by(|a, b| {
        let (left, right) = (
            u128::from(tokens(a)) * u128::from(b.limit_tokens.unwrap_or(1)),
            u128::from(tokens(b)) * u128::from(a.limit_tokens.unwrap_or(1)),
        );
        left.cmp(&right)
    })
}

fn tokens(row: &ListingCost) -> u64 {
    row.estimated_model_tokens
        .unwrap_or(row.estimated_tokens_chars_div_4)
}

fn agent_name(row: &ListingCost) -> &str {
    CatalogAgent::all()
        .into_iter()
        .find(|agent| agent.cli_name() == row.harness.as_str())
        .map_or(row.harness.as_str(), |agent| agent.display_name())
}

fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{} {noun}{plural}", grouped(count as u64))
}

/// `16875` as `16,875`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
