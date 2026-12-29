//! Text for `status`, which plain `skill-studio` also prints.

use std::fmt::Write;

use skill_studio_host::StatusReport;

use crate::text::{command, counted, first_names, grouped, joined, table, View, DEFAULT_ROWS};

/// The counts that need the user, then the command for each. `one_project`:
/// the user named the projects to count uses in.
pub(super) fn status_text(report: &StatusReport, one_project: bool, view: &View<'_>) -> String {
    if report.skills == 0 && !report.partial() {
        return format!(
            "No skills installed.\n\nHow to add the skills of a repo: {}\n",
            command("pack add --help")
        );
    }
    let mut counts = Vec::new();
    let mut count = |number: usize, what: &str| {
        if number > 0 {
            counts.push(format!("{} {what}", grouped(number as u64)));
        }
    };
    count(report.may_be_malicious.len(), "may be malicious");
    count(report.broken.len(), "broken");
    count(report.to_look_at, "to look at");
    count(
        report.unused,
        &format!("not used in {} days", report.window_days),
    );
    let verdict = if counts.is_empty() {
        view.verdict("Nothing needs you.", "Nothing found so far.")
            .to_owned()
    } else {
        format!("{}.", joined(&counts))
    };
    let mut out = format!(
        "{}: {}\n",
        counted(report.skills, "skill"),
        view.style.bold(&verdict)
    );
    if report.partial() {
        out.push_str(
            "Some folders, settings files or history could not be read, so counts may be low.\n",
        );
    }
    for (title, names) in [
        ("May be malicious", &report.may_be_malicious),
        ("Broken", &report.broken),
    ] {
        if !names.is_empty() {
            let _ = write!(out, "\n{title}: {}\n", first_names(names));
        }
    }
    let mut next = vec![["Next".to_owned(), String::new()]];
    let mut row = |what: &str, args: &str| next.push([what.to_owned(), command(args)]);
    let longest = report.may_be_malicious.len().max(report.broken.len());
    if longest > DEFAULT_ROWS {
        let every = format!("diagnose --limit {longest}");
        row("What is wrong with each skill", &every);
    } else if longest > 0 || report.to_look_at > 0 {
        row("What is wrong with each skill", "diagnose");
    }
    if report.unread_folders {
        row("Which folders or files could not be read", "diagnose");
    }
    if report.unread_history {
        row("Which history could not be read", "usage");
    }
    // The advice of `--compare` counts uses in every project, whatever
    // `--project` says: a skill unused in one may be needed in another.
    if report.unused > 0 && one_project {
        row("Which skills are not used here", "usage");
    } else if report.unused > 0 {
        row("What to do about unused skills", "usage --compare");
    }
    row("Updates (asks GitHub)", "outdated");
    row("Every command", "--help");
    let _ = write!(out, "\n{}", table(view.style, &next));
    out
}
