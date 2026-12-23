//! What `--help` prints: the commands grouped by what the user wants to do,
//! and, for each command, its own options before the ones every command has.

use std::fmt::Write as _;

use clap::Command;

/// Commands by what they are for, in the order a person needs them. A command
/// that is in no group is listed under "Other".
const GROUPS: &[(&str, &[&str])] = &[
    ("Start here", &["status", "show", "doctor"]),
    (
        "Find what to clean up",
        &[
            "usage",
            "diagnose",
            "conflicts",
            "outdated",
            "links",
            "library",
            "scan",
        ],
    ),
    (
        "Change a skill",
        &[
            "park",
            "unpark",
            "turn-off",
            "turn-on",
            "invocation",
            "fix",
            "remove",
            "review",
        ],
    ),
    ("Install and update", &["add", "update", "fork", "pack"]),
    ("Go back", &["undo", "events", "restore", "recovery"]),
    (
        "See what agents see",
        &["sessions", "listing", "extras", "served-skills"],
    ),
    (
        "Skill Studio itself",
        &["mcp", "telemetry", "feedback", "report-problem"],
    ),
];

const EXAMPLES: &str = "\
Examples:
  skill-studio show my-skill                 Everything about one skill
  skill-studio usage --compare               Which skills to keep or park, and why
  skill-studio library --sort uses --top 10  Which skills did I use most, and where are they from?
  skill-studio diagnose                      What is broken?
  skill-studio park my-skill                 Turn a skill off for every agent
  skill-studio undo                          Take back the last change

`skill-studio <command> --help` explains one command. Add --json to get one JSON document.";

const LIBRARY_EXAMPLES: &str = "\
Examples:
  Which skills did I use most, and where are they from?
      skill-studio library --days 7 --sort uses --top 10
  Which skills do I have, also outside the shared folder?
      skill-studio library --all
  Which copies of a pack did not get the last update?
      skill-studio library --source <owner/repo> --copy-status old
  How many skills come from each source?
      skill-studio library --count-by source --limit 0 --json
  Which skills does Claude Code read as manual and Codex as auto?
      skill-studio library --mode claude-code=manual --mode codex=auto

Uses = loads in the window, once per session. A sub-agent log is its own session. Resumed or forked session copies, and names no longer in the library, do not count.
JSON fields: count = matching rows after scope and filters, before --top; name = skill; library = shared folder; agents = loads by agent; source null = not installed from a repo; modes = manual/auto; copies = link/same/old/changed.";

/// The options that mean the same in every command that has them, in the
/// order `--help` lists them.
const COMMON: &[&str] = &[
    "json", "limit", "fields", "count_by", "cursor", "projects", "home", "time",
];

/// `cli` with the help text users read.
pub(crate) fn with_help(cli: Command) -> Command {
    let template = commands_by_group(&cli);
    common_options_last(cli)
        .mut_subcommand("library", |library| library.after_help(LIBRARY_EXAMPLES))
        .help_template(template)
        .after_help(EXAMPLES)
}

fn commands_by_group(cli: &Command) -> String {
    let header = cli.get_styles().get_header();
    let literal = cli.get_styles().get_literal();
    let visible = || {
        cli.get_subcommands()
            .filter(|command| !command.is_hide_set())
    };
    let width = visible().map(|command| command.get_name().len()).max();
    let width = width.unwrap_or_default();
    let grouped = |name: &str| GROUPS.iter().any(|(_, names)| names.contains(&name));
    let other: Vec<&str> = visible()
        .map(Command::get_name)
        .filter(|name| !grouped(name))
        .collect();

    let mut out = "{about}\n\n{usage-heading} {usage}\n".to_owned();
    for (title, names) in GROUPS.iter().copied().chain([("Other", other.as_slice())]) {
        let commands = names.iter().filter_map(|name| cli.find_subcommand(name));
        let mut commands = commands.filter(|command| !command.is_hide_set()).peekable();
        if commands.peek().is_none() {
            continue;
        }
        let _ = writeln!(out, "\n{header}{title}:{header:#}");
        for command in commands {
            let about = command.get_about().map(ToString::to_string);
            let _ = write!(
                out,
                "  {literal}{:width$}{literal:#}  {}",
                command.get_name(),
                about.unwrap_or_default()
            );
            for alias in command.get_visible_aliases() {
                let _ = write!(out, " [alias: {alias}]");
            }
            out.push('\n');
        }
    }
    let _ = write!(
        out,
        "\n{header}Options:{header:#}\n{{options}}{{after-help}}"
    );
    out
}

fn common_options_last(command: Command) -> Command {
    command
        .mut_args(|arg| {
            let Some(place) = COMMON.iter().position(|id| arg.get_id() == *id) else {
                return arg;
            };
            let arg = if arg.get_id() == "json" && arg.get_help().is_none() {
                arg.help("Print the result as JSON")
            } else {
                arg
            };
            // After every option of the command's own.
            arg.help_heading("Common options")
                .display_order(1000 + place)
        })
        .mut_subcommands(common_options_last)
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    use super::*;

    fn unexplained(command: &Command, path: &str) -> Vec<String> {
        let path = format!("{path} {}", command.get_name());
        let args = command.get_arguments().filter(|arg| {
            !arg.is_hide_set() && arg.get_help().is_none() && arg.get_long_help().is_none()
        });
        let mut found: Vec<String> = args.map(|arg| format!("{path} {arg}")).collect();
        for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            found.extend(unexplained(sub, &path));
        }
        found
    }

    /// Flow: `--help` for any command a user can see.
    /// Expectation: every argument and option says what it does.
    /// Failure means the help shows a bare name, as `invocation --manual` did.
    #[test]
    fn every_option_in_the_help_says_what_it_does() {
        let cli = with_help(crate::Cli::command());
        assert_eq!(unexplained(&cli, ""), Vec::<String>::new());
    }
}
