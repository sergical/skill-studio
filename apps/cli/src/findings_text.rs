//! Text for the commands that look for problems: `diagnose`, `conflicts`,
//! `outdated` and `links`. Each starts with the verdict, then names the
//! skills to look at, then the command for the next step.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;

use skill_studio_core::dto::{
    ConflictReport, DeploymentDto, Diagnosis, Issue, IssueKind, Severity,
};
use skill_studio_core::frontmatter_repair::UNQUOTED_COLON_NOTE;
use skill_studio_core::identity::{RootScope, SkillName};
use skill_studio_core::ops::{OutdatedReport, UpdatedElsewhere};
use skill_studio_core::ops_skill_links::{
    LinkState, ResolvedLink, SkillLinksReport, SkillLinksRequest,
};
use skill_studio_core::plugin_release::InstalledPlugin;
use skill_studio_core::scope::ScopePathDisplay;
use skill_studio_core::skill_links::LinkStrength;
use skill_studio_core::skill_update_check::{Currency, OutdatedRecord};

use crate::text::{
    agent_name, command, counted, fold_home, grouped, joined, more, shell_word, table, View,
};

/// `diagnose`: one row per skill, first those that may be malicious, then the
/// broken ones. When the user asked for
/// skills by name, every problem of each with its paths.
pub(super) fn diagnose_text(diagnosis: &Diagnosis, asked: &[SkillName], view: &View<'_>) -> String {
    let mut by_skill: BTreeMap<&str, Vec<&Issue>> = BTreeMap::new();
    let mut notes = 0;
    for issue in &diagnosis.issues {
        if issue.severity == Severity::Off {
            notes += 1;
        // A folder that was not read belongs to no skill; it is listed below.
        } else if issue.kind != IssueKind::RootUnreadable {
            by_skill.entry(&issue.skill.0).or_default().push(issue);
        }
    }
    let (hiding, others): (Vec<_>, Vec<_>) = by_skill
        .into_iter()
        .partition(|(_, issues)| issues.iter().any(|i| i.kind == IssueKind::HiddenCode));
    let (broken, warned): (Vec<_>, Vec<_>) = others
        .into_iter()
        .partition(|(_, issues)| is_broken(issues));
    let broken_too = hiding.iter().filter(|(_, issues)| is_broken(issues));
    let mut verdict = match (broken.len() + broken_too.count(), warned.len()) {
        (0, 0) if !hiding.is_empty() => String::new(),
        (0, 0) => view.nothing("No problems found.").to_owned(),
        (0, w) => format!("{} to look at, none broken.", counted(w, "skill")),
        (b, 0) => format!("{} broken.", counted(b, "skill")),
        (b, w) => format!(
            "{} broken, {} to look at.",
            counted(b, "skill"),
            grouped(w as u64)
        ),
    };
    if !hiding.is_empty() {
        let count = counted(hiding.len(), "skill");
        verdict.insert_str(0, &format!("{count} may be malicious. "));
    }
    let checked: BTreeSet<&SkillName> = diagnosis
        .inventory
        .skills
        .iter()
        .map(|skill| &skill.name)
        .chain(
            diagnosis
                .inventory
                .lock_only
                .iter()
                .map(|entry| &entry.name),
        )
        .collect();
    let mut out = String::new();
    if asked.is_empty() || asked.iter().any(|name| checked.contains(name)) {
        let _ = writeln!(
            out,
            "{} Checked {}.",
            view.style.bold(verdict.trim_end()),
            counted(checked.len(), "skill")
        );
    }
    let mut unread: Vec<String> = diagnosis
        .inventory
        .unread_roots
        .iter()
        .map(|folder| view.home.display_path(folder))
        .collect();
    if unread.is_empty() {
        let about_folders = diagnosis
            .issues
            .iter()
            .filter(|issue| issue.kind == IssueKind::RootUnreadable);
        unread.extend(about_folders.map(|issue| fold_home(&issue.message, view.home)));
    }
    if !unread.is_empty() {
        let shown = unread.len().min(view.rows());
        let _ = writeln!(out, "\n{}", view.style.bold("Folders not read"));
        for folder in &unread[..shown] {
            let _ = writeln!(out, "  {folder}");
        }
        out.push_str(&more(view.style, shown, unread.len()));
    }
    if !asked.is_empty() {
        for name in asked {
            if !checked.contains(name) {
                let missing = if view.partial {
                    "was not found in the folders that could be read"
                } else {
                    "is not installed"
                };
                let _ = writeln!(out, "{} {missing}.", name.0);
            }
        }
        for (name, issues) in hiding.iter().chain(&broken).chain(&warned) {
            let _ = write!(out, "\n{}", skill_problems(diagnosis, name, issues, view));
        }
        return out;
    }
    let mut all = hiding.iter().chain(&broken).chain(&warned);
    let example = all.next().map(|(name, _)| *name);
    if !hiding.is_empty() {
        out.push_str(&problem_list("May be malicious", hiding, view));
        let _ = writeln!(out, "  {HIDDEN_CODE_NEXT}");
    }
    out.push_str(&problem_list("Broken", broken, view));
    out.push_str(&problem_list("To look at", warned, view));
    if notes > 0 {
        let _ = writeln!(
            out,
            "\nNot counted: {} that need no action, in {}.",
            counted(notes, "note"),
            command("diagnose --json")
        );
    }
    if let Some(name) = example {
        let _ = writeln!(
            out,
            "\nPaths and fixes for one skill: {}",
            command(&format!("diagnose --skill {}", shell_word(name)))
        );
    }
    out
}

fn is_broken(issues: &[&Issue]) -> bool {
    issues.iter().any(|issue| issue.severity == Severity::Error)
}

fn problem_list(title: &str, mut skills: Vec<(&str, Vec<&Issue>)>, view: &View<'_>) -> String {
    if skills.is_empty() {
        return String::new();
    }
    // The skills with the most copies to look at come first.
    skills.sort_by_key(|(name, issues)| (std::cmp::Reverse(issues.len()), *name));
    let mut out = format!("\n{}\n", view.style.bold(title));
    let shown = skills.len().min(view.rows());
    let width = skills[..shown]
        .iter()
        .map(|(name, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    for (name, issues) in &skills[..shown] {
        let words: Vec<String> = grouped_issues(issues)
            .into_iter()
            .map(|(_, words, rows)| match rows.len() {
                1 => words,
                n if rows[0].kind == IssueKind::Drift => {
                    format!("its copies differ in {n} places")
                }
                n => format!("{words} ({n} copies)"),
            })
            .map(|words| fold_home(&words, view.home))
            .collect();
        let _ = writeln!(out, "  {name:<width$}  {}", words.join("; "));
    }
    out.push_str(&more(view.style, shown, skills.len()));
    out
}

/// Issues that say the same thing, worst first.
fn grouped_issues<'a>(issues: &[&'a Issue]) -> Vec<(Severity, String, Vec<&'a Issue>)> {
    let mut groups: Vec<(Severity, String, Vec<&Issue>)> = Vec::new();
    for issue in issues {
        let words = issue_words(issue);
        match groups.iter_mut().find(|(_, other, _)| *other == words) {
            Some((_, _, rows)) => rows.push(issue),
            None => groups.push((issue.severity, words, vec![issue])),
        }
    }
    groups.sort_by_key(|(severity, _, _)| *severity != Severity::Error);
    groups
}

fn issue_words(issue: &Issue) -> String {
    match issue.kind {
        IssueKind::HiddenCode => {
            "a script hides the code it runs, as malicious skills do".to_owned()
        }
        IssueKind::BrokenLink => "a link to a folder that is missing".to_owned(),
        IssueKind::UnreadableLink => "a link that cannot be read".to_owned(),
        IssueKind::RepairableFrontmatter => {
            "a header some agents cannot read; Skill Studio can fix it".to_owned()
        }
        IssueKind::Drift => "its copies differ".to_owned(),
        IssueKind::ParkedCopyLeftBehind => "a parked copy next to a live one".to_owned(),
        IssueKind::NoFolder => "in a lock file, but its folder is missing".to_owned(),
        IssueKind::SpecViolation => header_words(&issue.message),
        IssueKind::LinkedRoot
        | IssueKind::RootUnreadable
        | IssueKind::Duplicate
        | IssueKind::Parked
        | IssueKind::Disabled => issue.message.clone(),
    }
}

/// Two copies can have the same mistake on different lines; the line is a
/// detail of the copy.
fn header_words(message: &str) -> String {
    match message {
        "missing required frontmatter field: description" => {
            "no description, so agents do not know when to use it".to_owned()
        }
        "missing required frontmatter field: name" => "no name in the header".to_owned(),
        _ if message.starts_with(INVALID_YAML) && message.ends_with(UNQUOTED_COLON_NOTE) => {
            "a value in the header has a colon and needs quotes".to_owned()
        }
        _ if message.starts_with(INVALID_YAML) => "agents cannot read the header".to_owned(),
        _ => message.to_owned(),
    }
}

const INVALID_YAML: &str = "invalid YAML frontmatter";

/// Every problem of one skill, with its paths and what to do.
fn skill_problems(diagnosis: &Diagnosis, name: &str, issues: &[&Issue], view: &View<'_>) -> String {
    let mut out = format!("{}\n", view.style.bold(name));
    for (severity, words, rows) in grouped_issues(issues) {
        let word = match severity {
            Severity::Error => view.style.error("error"),
            Severity::Warning | Severity::Off => view.style.warning("warning"),
        };
        let _ = writeln!(out, "  {word}: {}", fold_home(&words, view.home));
        let shown = rows.len().min(view.rows());
        let mut lock_entries = diagnosis
            .inventory
            .lock_only
            .iter()
            .filter(|entry| entry.name.0 == name);
        for issue in &rows[..shown] {
            let place = match issue.kind {
                IssueKind::NoFolder => lock_entries
                    .next()
                    .map(|entry| format!("{}, from {}", place(&entry.scope, view), entry.source)),
                IssueKind::Drift | IssueKind::ParkedCopyLeftBehind => {
                    Some(fold_home(&issue.message, view.home))
                }
                IssueKind::HiddenCode => copy_of(diagnosis, issue).map(|copy| {
                    let script = copy.hidden_code.as_deref().unwrap_or_default();
                    view.home.display_path(&copy.path.join(script))
                }),
                _ => copy_of(diagnosis, issue).map(|copy| view.home.display_path(&copy.path)),
            };
            if let Some(place) = place {
                let _ = writeln!(out, "    {place}");
            }
            if issue.message.starts_with(INVALID_YAML) {
                let _ = writeln!(out, "      {}", issue.message);
            }
        }
        out.push_str(&more(view.style, shown, rows.len()));
        if let Some(next) = next_step(rows[0].kind, name) {
            let _ = writeln!(out, "    {next}");
        }
    }
    out
}

/// `Global`, or the project's folder.
fn place(scope: &RootScope, view: &View<'_>) -> String {
    match scope {
        RootScope::Global => "Global".to_owned(),
        RootScope::Project(project) => view.home.display_path(&project.0),
    }
}

fn copy_of<'a>(diagnosis: &'a Diagnosis, issue: &Issue) -> Option<&'a DeploymentDto> {
    let id = issue.deployment_id.as_ref()?;
    diagnosis
        .inventory
        .skills
        .iter()
        .flat_map(|skill| &skill.deployments)
        .find(|copy| copy.id == *id)
}

/// Agents read this too, so it says not to run the script.
const HIDDEN_CODE_NEXT: &str =
    "Do not run the script. Check where the skill came from, or remove the skill.";

fn next_step(kind: IssueKind, name: &str) -> Option<String> {
    let name = shell_word(name);
    match kind {
        IssueKind::HiddenCode => Some(HIDDEN_CODE_NEXT.to_owned()),
        IssueKind::BrokenLink | IssueKind::UnreadableLink => {
            Some("Put the folder back, or delete the link.".to_owned())
        }
        IssueKind::SpecViolation => Some("Edit the header at the top of SKILL.md.".to_owned()),
        IssueKind::RepairableFrontmatter => Some(format!(
            "Fix it: {}",
            command(&format!("fix --skill {name}"))
        )),
        IssueKind::Drift => Some(format!(
            "See which copies match: {}",
            command(&format!("conflicts {name}"))
        )),
        IssueKind::ParkedCopyLeftBehind => {
            Some("Choose which copy to keep in the Skill Studio app.".to_owned())
        }
        IssueKind::NoFolder => Some("Install it again to get its folder back.".to_owned()),
        IssueKind::RootUnreadable
        | IssueKind::LinkedRoot
        | IssueKind::Duplicate
        | IssueKind::Parked
        | IssueKind::Disabled => None,
    }
}

/// `conflicts`: one row per skill, or every version of the skill asked for.
pub(super) fn conflicts_text(
    report: &ConflictReport,
    asked: Option<&str>,
    view: &View<'_>,
) -> String {
    let mut skills: Vec<(&str, Vec<Vec<&Path>>)> = Vec::new();
    for (name, pairs) in pairs_by_skill(report) {
        skills.push((name, versions(&pairs)));
    }
    let bold = |text: &str| view.style.bold(text);
    if let Some(name) = asked {
        let Some((_, versions)) = skills.iter().find(|(skill, _)| *skill == name) else {
            return format!(
                "{}\n",
                bold(view.nothing(&format!("No copies of {name} differ.")))
            );
        };
        let mut out = format!(
            "{}\n",
            bold(&format!("{name} has {} versions.", versions.len()))
        );
        for (index, paths) in versions.iter().enumerate() {
            let _ = writeln!(
                out,
                "\n{}",
                bold(&format!(
                    "Version {}, {}",
                    index + 1,
                    if paths.len() == 1 {
                        "1 copy".to_owned()
                    } else {
                        format!("{} copies", paths.len())
                    }
                ))
            );
            let shown = paths.len().min(view.rows());
            for path in &paths[..shown] {
                let _ = writeln!(out, "  {}", view.home.display_path(path));
            }
            out.push_str(&more(view.style, shown, paths.len()));
        }
        if let [first, second, ..] = &versions[..] {
            let _ = writeln!(
                out,
                "\nCompare two: diff -r {} {}",
                shell_word(&first[0].to_string_lossy()),
                shell_word(&second[0].to_string_lossy())
            );
        }
        return out;
    }
    if skills.is_empty() {
        return format!("{}\n", bold(view.nothing("Every skill's copies match.")));
    }
    let copies = |versions: &[Vec<&Path>]| versions.iter().map(Vec::len).sum::<usize>();
    skills.sort_by_key(|(name, versions)| {
        (
            std::cmp::Reverse(versions.len()),
            std::cmp::Reverse(copies(versions)),
            *name,
        )
    });
    let verdict = if skills.len() == 1 {
        "1 skill has copies that differ.".to_owned()
    } else {
        format!(
            "{} skills have copies that differ.",
            grouped(skills.len() as u64)
        )
    };
    let shown = skills.len().min(view.rows());
    let mut rows = vec![["Skill", "Versions", "Copies"].map(str::to_owned)];
    rows.extend(skills[..shown].iter().map(|(name, versions)| {
        [
            (*name).to_owned(),
            versions.len().to_string(),
            copies(versions).to_string(),
        ]
    }));
    format!(
        "{}\n\n{}{}\nSee the versions of one skill: {}\n",
        bold(&verdict),
        table(view.style, &rows),
        more(view.style, shown, skills.len()),
        command(&format!("conflicts {}", shell_word(skills[0].0)))
    )
}

type Pairs<'a> = BTreeSet<(&'a Path, &'a Path)>;

fn pairs_by_skill(report: &ConflictReport) -> BTreeMap<&str, Pairs<'_>> {
    let mut skills: BTreeMap<&str, Pairs<'_>> = BTreeMap::new();
    for pair in &report.conflicts {
        let pairs = skills.entry(&pair.skill.0).or_default();
        pairs.insert((&pair.path_a, &pair.path_b));
        pairs.insert((&pair.path_b, &pair.path_a));
    }
    skills
}

/// The report has a row for every two copies that differ, so two copies with
/// no row between them are the same version. Most copies first.
fn versions<'a>(pairs: &Pairs<'a>) -> Vec<Vec<&'a Path>> {
    let paths: BTreeSet<&Path> = pairs.iter().map(|(path, _)| *path).collect();
    let mut versions: Vec<Vec<&Path>> = Vec::new();
    for path in paths {
        match versions
            .iter_mut()
            .find(|version| !pairs.contains(&(version[0], path)))
        {
            Some(version) => version.push(path),
            None => versions.push(vec![path]),
        }
    }
    versions.sort_by_key(|version| std::cmp::Reverse(version.len()));
    versions
}

/// `outdated`: the skills with an update, then why the rest could not be
/// checked, then the command that updates the skills in the table.
pub(super) fn outdated_text(report: &OutdatedReport, view: &View<'_>) -> String {
    let records = &report.records;
    let with = |currency: Currency| -> Vec<(&String, &OutdatedRecord)> {
        records
            .iter()
            .filter(|(_, record)| record.currency == currency)
            .collect()
    };
    let updates = with(Currency::UpdateAvailable);
    let unknown = with(Currency::Unknown);
    let missing = with(Currency::MissingOnDisk);
    let current = with(Currency::UpToDate).len();
    let untracked = with(Currency::NotTracked).len();

    let verdict = match updates.len() {
        0 if unknown.is_empty() => view.nothing("No updates.").to_owned(),
        0 => "No updates found, but some skills could not be checked.".to_owned(),
        n => format!("{} available.", counted(n, "update")),
    };
    let mut parts = vec![format!("{} up to date", grouped(current as u64))];
    if !unknown.is_empty() {
        parts.push(format!("{} not checked", grouped(unknown.len() as u64)));
    }
    if untracked > 0 {
        parts.push(format!(
            "{} with no source to check",
            grouped(untracked as u64)
        ));
    }
    let mut out = format!("{} {}.\n", view.style.bold(&verdict), joined(&parts));
    let mut next = String::new();

    if !updates.is_empty() {
        let short = |version: &Option<String>| match version.as_deref() {
            None | Some("unknown") => "-".to_owned(),
            Some(sha) if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => {
                sha[..7].to_owned()
            }
            Some(version) => version.to_owned(),
        };
        let shown = updates.len().min(view.rows());
        let mut rows = vec![["Skill", "Installed", "Latest", "Released"].map(str::to_owned)];
        rows.extend(updates[..shown].iter().map(|(name, record)| {
            [
                (*name).clone(),
                short(&record.installed_commit),
                short(&record.latest_commit),
                record
                    .latest_commit_at
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), |at| at.chars().take(10).collect()),
            ]
        }));
        let _ = write!(
            out,
            "\n{}{}",
            table(view.style, &rows),
            more(view.style, shown, updates.len())
        );
        let (elsewhere, listed): (BTreeSet<&String>, BTreeSet<&String>) = updates[..shown]
            .iter()
            .map(|(name, _)| *name)
            .partition(|name| report.updated_elsewhere.contains_key(*name));
        if !listed.is_empty() {
            let with: BTreeSet<&String> = listed
                .iter()
                .filter_map(|name| report.together.get(*name))
                .flatten()
                .filter(|name| !listed.contains(name))
                .collect();
            if !with.is_empty() {
                next = format!(
                    "\ndotagents updates all its skills at once, so this command names {} more.",
                    grouped(with.len() as u64)
                );
            }
            let names: Vec<String> = listed
                .into_iter()
                .chain(with)
                .map(|name| shell_word(name))
                .collect();
            let update = command(&format!("update {}", names.join(" ")));
            let _ = writeln!(next, "\nUpdate: {update}");
        }
        let mut plugins: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut pinned = Vec::new();
        let mut skipped: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for name in elsewhere {
            match &report.updated_elsewhere[name] {
                UpdatedElsewhere::Plugin(installs) => {
                    let update: Vec<String> = installs.iter().map(plugin_update).collect();
                    plugins
                        .entry(update.join(" && "))
                        .or_default()
                        .push(name.clone());
                }
                UpdatedElsewhere::Pinned => pinned.push(name.clone()),
                UpdatedElsewhere::Skipped(why) => {
                    skipped.entry(why).or_default().push(name.clone());
                }
            }
        }
        for (update, names) in plugins {
            let _ = writeln!(
                next,
                "\nFrom a plugin: {}. Update it: {update}",
                joined(&names)
            );
        }
        for (why, names) in skipped {
            let _ = writeln!(next, "\nUpdate skips {}: {why}.", joined(&names));
        }
        if !pinned.is_empty() {
            let _ = writeln!(
                next,
                "\nPinned in agents.toml: {}. Change ref there to update.",
                joined(&pinned)
            );
        }
    }

    if !unknown.is_empty() {
        let mut reasons: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, record) in &unknown {
            let reason = record.error.as_deref().map_or_else(
                || "No comparable version available.".to_owned(),
                |error| fold_home(without_project(error), view.home),
            );
            reasons.entry(reason).or_default().push((*name).clone());
        }
        let mut reasons: Vec<(String, Vec<String>)> = reasons.into_iter().collect();
        reasons.sort_by_key(|(_, names)| std::cmp::Reverse(names.len()));
        let _ = writeln!(out, "\n{}", view.style.bold("Not checked"));
        let shown = reasons.len().min(view.rows());
        for (reason, names) in &reasons[..shown] {
            let _ = writeln!(out, "  {}: {reason}", counted(names.len(), "skill"));
            let listed = names.len().min(view.rows());
            if listed > 0 {
                let _ = writeln!(out, "    {}", joined(&names[..listed]));
            }
            if listed < names.len() {
                let _ = write!(out, "  {}", more(view.style, listed, names.len()));
            }
        }
        out.push_str(&more(view.style, shown, reasons.len()));
    }
    let names: Vec<String> = missing.iter().map(|(name, _)| (*name).clone()).collect();
    out.push_str(&view.names("In a lock file, but the folder is missing", &names));
    out.push_str(&next);
    out
}

/// The command that updates one plugin install. Claude Code compares it with
/// its own copy of the marketplace, so that is refreshed first, and finds a
/// project's install only from the project's folder.
fn plugin_update(install: &InstalledPlugin) -> String {
    let marketplace = shell_word(&install.marketplace);
    let plugin = shell_word(&format!("{}@{}", install.name, install.marketplace));
    let update = format!(
        "claude plugin marketplace update {marketplace} && claude plugin update {plugin} -s {}",
        shell_word(&install.scope)
    );
    match &install.project_path {
        Some(project) if install.scope != "user" => {
            format!("(cd {} && {update})", shell_word(project))
        }
        _ => update,
    }
}

/// An error about a project's lock file without the project's folder, so the
/// same reason in many projects is one row.
fn without_project(error: &str) -> &str {
    error
        .find("skills-lock.json ")
        .map_or(error, |at| &error[at..])
}

/// `links`: the links that do not work for some agent, then the ones that
/// could not be resolved. For one skill, every link the report holds, with
/// each agent by name.
pub(super) fn links_text(
    report: &SkillLinksReport,
    request: &SkillLinksRequest,
    view: &View<'_>,
) -> String {
    let asked = request.skill.as_deref();
    let mut broken = Vec::new();
    let mut mentions = Vec::new();
    let mut unknown = Vec::new();
    let mut working = Vec::new();
    for link in &report.links {
        let any = |wanted: fn(LinkState) -> bool| link.agents.iter().any(|a| wanted(a.state));
        if any(|state| !matches!(state, LinkState::Ok | LinkState::NotKnown)) {
            if matches!(link.strength, LinkStrength::Needs | LinkStrength::HandsOff) {
                broken.push(link);
            } else {
                mentions.push(link);
            }
        } else if any(|state| state == LinkState::NotKnown) {
            unknown.push(link);
        } else {
            working.push(link);
        }
    }
    let about = asked.map_or_else(String::new, |name| format!(" from or to {name}"));
    let incomplete = view.partial || !report.not_known.is_empty();
    let verdict = match broken.len() {
        0 if incomplete => {
            format!("No broken required link{about} found, but some skills were not read.")
        }
        0 if request.missing_only => format!("No broken required link{about} found."),
        0 if report.links.is_empty() => format!("No links{about}."),
        0 if mentions.is_empty() && unknown.is_empty() => format!("Every link{about} works."),
        0 => format!("No link{about} that a skill needs is known to be broken."),
        1 => format!("1 link{about} does not work for some agent."),
        n => format!(
            "{} links{about} do not work for some agent.",
            grouped(n as u64)
        ),
    };
    // With `--missing` the report holds only broken links, not the ones checked.
    let mut checked = Vec::new();
    if !request.missing_only {
        checked.push(format!("Checked {}", counted(report.links.len(), "link")));
    }
    if !mentions.is_empty() {
        checked.push(counted(mentions.len(), "broken mention"));
    }
    if !unknown.is_empty() {
        checked.push(format!("{} not known", grouped(unknown.len() as u64)));
    }
    let mut out = view.style.bold(&verdict);
    if !checked.is_empty() {
        let _ = write!(out, " {}.", checked.join(", "));
    }
    out.push('\n');
    let example = broken
        .iter()
        .chain(&mentions)
        .chain(&unknown)
        .next()
        .copied();
    if asked.is_some() {
        let all = [broken, mentions, unknown, working].concat();
        out.push_str(&link_table("", &all, true, view));
    } else {
        out.push_str(&link_table("", &broken, false, view));
        out.push_str(&link_table("Broken mentions", &mentions, false, view));
        out.push_str(&link_table("Not known", &unknown, false, view));
    }
    if !report.unverified.is_empty() {
        let shown = report.unverified.len().min(view.rows());
        let _ = writeln!(
            out,
            "\n{}",
            view.style
                .bold("Text that may name a skill, with no skill of that name")
        );
        for link in &report.unverified[..shown] {
            let _ = writeln!(
                out,
                "  {} says {}  {}:{}",
                link.from, link.to, link.evidence.file, link.evidence.line
            );
        }
        out.push_str(&more(view.style, shown, report.unverified.len()));
    }
    out.push_str(&view.names("Could not read", &report.not_known));
    if asked.is_none() {
        if let Some(link) = example {
            let agent = request.agent.as_ref().map_or_else(String::new, |agent| {
                format!(" --agent {}", shell_word(agent.as_str()))
            });
            let _ = writeln!(
                out,
                "\nEvery link of one skill: {}",
                command(&format!("links {}{agent}", shell_word(&link.from)))
            );
        }
    }
    out
}

fn link_table(title: &str, links: &[&ResolvedLink], each_agent: bool, view: &View<'_>) -> String {
    if links.is_empty() {
        return String::new();
    }
    let shown = links.len().min(view.rows());
    let mut cells = vec![["Skill", "", "Skill it names", "For", "Line"].map(str::to_owned)];
    cells.extend(links[..shown].iter().map(|link| {
        [
            link.from.clone(),
            strength_word(link.strength).to_owned(),
            link.to.clone(),
            link_states(link, each_agent, view),
            format!("{}:{}", link.evidence.file, link.evidence.line),
        ]
    }));
    let title = if title.is_empty() {
        String::new()
    } else {
        format!("{}\n", view.style.bold(title))
    };
    format!(
        "\n{title}{}{}",
        table(view.style, &cells),
        more(view.style, shown, links.len())
    )
}

fn strength_word(strength: LinkStrength) -> &'static str {
    match strength {
        LinkStrength::Needs => "needs",
        LinkStrength::HandsOff => "runs",
        LinkStrength::Mentions => "mentions",
        LinkStrength::Lists => "lists",
    }
}

/// What does not work and for which agents, or that all of it works. A
/// project is named only where it differs from Global. `each_agent` names
/// every agent and also says where a link works.
fn link_states(link: &ResolvedLink, each_agent: bool, view: &View<'_>) -> String {
    let mut states: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<String>)> = BTreeMap::new();
    for agent in &link.agents {
        let words = match agent.state {
            LinkState::Ok => "works",
            LinkState::Missing => "not installed",
            LinkState::Renamed => "has another name",
            LinkState::Off => "parked or off",
            LinkState::Elsewhere => "in a folder it does not read",
            LinkState::NotKnown => "not known",
        };
        let name = agent_name(agent.agent.as_str());
        let label = match &agent.scope {
            RootScope::Global => name.to_owned(),
            project @ RootScope::Project(_) => format!("{name} in {}", place(project, view)),
        };
        let (agents, labels) = states.entry(words).or_default();
        agents.insert(name);
        labels.insert(label);
    }
    if !each_agent && states.keys().all(|words| *words == "works") {
        return "works".to_owned();
    }
    if !each_agent {
        states.remove("works");
    }
    states
        .into_iter()
        .map(|(words, (agents, labels))| {
            if each_agent || labels.len() <= 2 {
                let labels: Vec<String> = labels.into_iter().collect();
                format!("{}: {words}", labels.join(", "))
            } else {
                format!("{}: {words}", counted(agents.len(), "agent"))
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}
