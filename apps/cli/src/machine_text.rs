//! Text for the commands about this computer: `harnesses`, `capabilities`,
//! `install-preferences` and `health`.

use std::fmt::Write;

use skill_studio_core::dto::{CommandHealth, InstallMethod, InstallPreferences};
use skill_studio_core::harness::{
    Capabilities, HarnessDetection, HarnessReport, HarnessState, RootRole, RootSpec, ScopeLevel,
};

use crate::text::{
    agent_name, command_keeping, counted, first_names, fold_home, joined, table, View, DEFAULT_ROWS,
};

/// Which agents are on this computer, with their version and command.
pub(super) fn harnesses_text(report: &HarnessReport, view: &View<'_>) -> String {
    let found = report
        .harnesses
        .iter()
        .filter(|row| row.executable.is_some());
    let verdict = format!(
        "{} of {} found on this computer.",
        found.count(),
        counted(report.harnesses.len(), "agent")
    );
    let mut rows =
        vec![["Agent", "Status", "Version", "Installed with", "Command"].map(str::to_owned)];
    rows.extend(report.harnesses.iter().map(|row| {
        [
            row.display_name.clone(),
            status(row).to_owned(),
            row.version.value.as_deref().map_or("-", number).to_owned(),
            row.install_method
                .value
                .clone()
                .unwrap_or_else(|| "-".into()),
            executable(row, view),
        ]
    }));
    format!(
        "{}\n\n{}",
        view.style.bold(&verdict),
        table(view.style, &rows)
    )
}

fn status(row: &HarnessDetection) -> &'static str {
    match row.state {
        HarnessState::NotFound => "not found",
        HarnessState::DataOnly => "only its files",
        HarnessState::Installed => "installed",
        HarnessState::Configured => "set up",
        HarnessState::Used => "used",
    }
}

fn executable(row: &HarnessDetection, view: &View<'_>) -> String {
    let Some(path) = &row.executable else {
        return "-".into();
    };
    let path = fold_home(&path.display().to_string(), view.home);
    if row.executable_on_path == Some(false) {
        format!("{path} (not on PATH)")
    } else {
        path
    }
}

/// `2.1.354` out of `2.1.354 (Claude Code)`, `codex-cli 0.179.0` or `v2.6.6`.
fn number(version: &str) -> &str {
    version
        .split_whitespace()
        .map(|word| word.strip_prefix('v').unwrap_or(word))
        .find(|word| word.starts_with(|first: char| first.is_ascii_digit()))
        .unwrap_or(version)
}

/// Where each agent loads skills from, and what `--observe` and `--tool` found.
pub(super) fn capabilities_text(found: &Capabilities, view: &View<'_>) -> String {
    let mut rows = vec![["Agent", "Global folders", "Project folders"].map(str::to_owned)];
    rows.extend(found.harnesses.iter().map(|agent| {
        [
            agent_name(agent.harness.as_str()).to_owned(),
            folders(&agent.discovery, ScopeLevel::Global, "~/"),
            folders(&agent.discovery, ScopeLevel::Project, ""),
        ]
    }));
    let mut out = format!(
        "{}\n\n{}",
        view.style.bold("Where each agent loads skills from."),
        table(view.style, &rows)
    );
    let with_folder = |present: bool| -> Vec<String> {
        let agents = found.harnesses.iter().filter(|agent| {
            agent
                .observed
                .as_ref()
                .is_some_and(|seen| seen.config_present == present)
        });
        agents
            .map(|agent| agent_name(agent.harness.as_str()).to_owned())
            .collect()
    };
    for (what, agents) in [
        ("At least one global folder found", with_folder(true)),
        ("No global folder found", with_folder(false)),
    ] {
        if !agents.is_empty() {
            let _ = write!(out, "\n{what}: {}\n", joined(&agents));
        }
    }
    let mut tools = vec![["Tool", "Path"].map(str::to_owned)];
    tools.extend(found.tools.iter().map(|tool| {
        let path = tool.path.as_ref().map(|path| path.display().to_string());
        [
            tool.name.clone(),
            path.map_or_else(|| "not found".into(), |path| fold_home(&path, view.home)),
        ]
    }));
    if tools.len() > 1 {
        let _ = write!(out, "\n{}", table(view.style, &tools));
    }
    out
}

fn folders(roots: &[RootSpec], level: ScopeLevel, base: &str) -> String {
    let folders: Vec<_> = roots
        .iter()
        .filter(|root| root.level == level && root.role != RootRole::PluginCache)
        .map(|root| format!("{base}{}", root.relative_path))
        .collect();
    if folders.is_empty() {
        "-".into()
    } else {
        folders.join(", ")
    }
}

/// What the next add starts with.
pub(super) fn install_preferences_text(saved: &InstallPreferences, view: &View<'_>) -> String {
    let method = match saved.method {
        InstallMethod::SkillsSh => "skills.sh",
        InstallMethod::Dotagents => "dotagents",
        InstallMethod::Copy => "a plain copy",
    };
    let agents: Vec<_> = saved
        .harnesses
        .iter()
        .map(|agent| match agent.as_str() {
            "universal" => "agents that read .agents/skills".to_owned(),
            id => agent_name(id).to_owned(),
        })
        .collect();
    let agents = if agents.is_empty() {
        "no agents chosen".to_owned()
    } else {
        format!("for {}", joined(&agents))
    };
    let why = if saved.saved {
        "Saved from an earlier add."
    } else {
        "Nothing saved yet, so this is the default."
    };
    let answer = format!("The next add starts with {method}, {agents}.");
    format!("{}\n{why}\n", view.style.bold(&answer))
}

/// What the app ran in the last 7 days: failures first, then the slowest.
pub(super) fn health_text(commands: &[CommandHealth], view: &View<'_>) -> String {
    if commands.is_empty() {
        return "No app commands recorded in the last 7 days.\n".into();
    }
    let mut worst: Vec<_> = commands.iter().collect();
    worst.sort_by_key(|row| std::cmp::Reverse((row.failures, row.p95_ms)));
    let failed: Vec<_> = worst.iter().filter(|row| row.failures > 0).collect();
    let names: Vec<_> = failed.iter().map(|row| row.command.clone()).collect();
    let verdict = if names.is_empty() {
        "none failed.".to_owned()
    } else {
        format!("failures in {}.", first_names(&names))
    };
    let mut out = format!(
        "{} in the last 7 days: {}\n\n",
        counted(commands.len(), "app command"),
        view.style.bold(&verdict)
    );
    let mut rows =
        vec![["Command", "Runs", "Failed", "Usual time", "95% within"].map(str::to_owned)];
    rows.extend(worst.iter().take(DEFAULT_ROWS).map(|row| {
        [
            row.command.clone(),
            row.count.to_string(),
            row.failures.to_string(),
            time(row.p50_ms),
            time(row.p95_ms),
        ]
    }));
    out.push_str(&table(view.style, &rows));
    if let Some(left) = worst
        .len()
        .checked_sub(DEFAULT_ROWS)
        .filter(|left| *left > 0)
    {
        let rest = format!(
            "and {left} more: {}",
            command_keeping("health --json", &["--timing-log"])
        );
        let _ = writeln!(out, "  {}", view.style.dim(&rest));
    }
    for row in failed.iter().take(DEFAULT_ROWS) {
        if let Some(error) = &row.last_error {
            let error = fold_home(error, view.home);
            let _ = write!(out, "\nLast error in {}: {error}\n", row.command);
        }
    }
    out
}

/// `22 ms`, `6.4 s`, `6 min 38 s`.
fn time(ms: u64) -> String {
    match ms {
        0..1_000 => format!("{ms} ms"),
        1_000..60_000 => format!("{}.{} s", ms / 1_000, ms % 1_000 / 100),
        _ => format!("{} min {} s", ms / 60_000, ms % 60_000 / 1_000),
    }
}
