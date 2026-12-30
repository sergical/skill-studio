//! What every command's text output shares: color, counts, tables, short
//! lists that say how to get the rest, and commands to copy.
//! The rules are in `docs/cli-output.md`.

use std::fmt::Write;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use skill_studio_core::harness::CatalogAgent;

use crate::scope::full_path;

/// Rows a list prints when the user gives no `--limit`.
pub(crate) const DEFAULT_ROWS: usize = 10;

/// Under a count that may be too low.
pub(crate) const MAY_MISS: &str =
    "Some folders or settings files could not be read, so skills may be missing here.\n";

/// How a command prints: rows per list, the home folder that becomes `~`,
/// and color.
pub(crate) struct View<'a> {
    pub(crate) limit: Option<usize>,
    pub(crate) home: &'a Path,
    pub(crate) style: Style,
    /// Some folders could not be read, so finding nothing proves nothing.
    pub(crate) partial: bool,
}

impl View<'_> {
    pub(crate) fn rows(&self) -> usize {
        self.limit.unwrap_or(DEFAULT_ROWS)
    }

    /// The verdict when there is nothing to report.
    pub(crate) fn nothing<'v>(&self, verdict: &'v str) -> &'v str {
        if self.partial {
            "Nothing found, but some folders or settings files could not be read."
        } else {
            verdict
        }
    }

    /// `verdict` after a full read, `so_far` when there are rows to show but
    /// some folders could not be read.
    pub(crate) fn verdict<'v>(&self, verdict: &'v str, so_far: &'v str) -> &'v str {
        if self.partial {
            so_far
        } else {
            verdict
        }
    }

    /// The line under a count that may be too low.
    pub(crate) fn may_miss(&self) -> &'static str {
        if self.partial {
            MAY_MISS
        } else {
            ""
        }
    }

    /// Names in one line, cut like every other list.
    pub(crate) fn names(&self, title: &str, names: &[String]) -> String {
        if names.is_empty() {
            return String::new();
        }
        let shown = names.len().min(self.rows());
        format!(
            "\n{title}: {}\n{}",
            joined(&names[..shown]),
            more(self.style, shown, names.len())
        )
    }
}

/// Every code [`Style`] writes.
pub(crate) const COLOR_CODES: [&str; 5] =
    ["\x1b[0m", "\x1b[1m", "\x1b[2m", "\x1b[1;31m", "\x1b[1;33m"];

/// Color for stdout, or none: a pipe, `NO_COLOR` and `TERM=dumb` get plain
/// text, and `CLICOLOR_FORCE` keeps color in a pipe.
#[derive(Clone, Copy)]
pub(crate) struct Style {
    color: bool,
}

impl Style {
    pub(crate) fn stdout() -> Self {
        let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        let forced = std::env::var_os("CLICOLOR_FORCE")
            .is_some_and(|value| !value.is_empty() && value != "0");
        let dumb = std::env::var_os("TERM").is_some_and(|value| value == "dumb");
        Self {
            color: !set("NO_COLOR") && (forced || (!dumb && std::io::stdout().is_terminal())),
        }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    pub(crate) fn bold(self, text: &str) -> String {
        self.paint("1", text)
    }

    pub(crate) fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }

    pub(crate) fn error(self, text: &str) -> String {
        self.paint("1;31", text)
    }

    pub(crate) fn warning(self, text: &str) -> String {
        self.paint("1;33", text)
    }
}

/// `1 skill`, `2 skills`, `16,875 tokens`.
pub(crate) fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{} {noun}{plural}", grouped(count as u64))
}

/// `16875` as `16,875`.
pub(crate) fn grouped(number: u64) -> String {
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

/// The agent's name as its maker writes it.
pub(crate) fn agent_name(id: &str) -> &str {
    CatalogAgent::all()
        .into_iter()
        .find(|agent| agent.cli_name() == id)
        .map_or(id, |agent| agent.display_name())
}

/// `a`, `a and b`, `a, b and c`.
pub(crate) fn joined(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The first ten names of a list, and how many it leaves out.
pub(crate) fn first_names(names: &[String]) -> String {
    match names.split_at_checked(DEFAULT_ROWS) {
        Some((shown, rest)) if !rest.is_empty() => {
            format!("{} and {} more", shown.join(", "), rest.len())
        }
        _ => joined(names),
    }
}

/// `text` with every path under `home` starting with `~`.
pub(crate) fn fold_home(text: &str, home: &Path) -> String {
    let home = home.display().to_string();
    if home.is_empty() || home == "/" {
        return text.to_owned();
    }
    text.replace(&format!("{home}/"), "~/")
}

/// Rows in aligned columns, indented two spaces. The first row is the
/// header, and a header without rows prints nothing. The last column is
/// never padded.
pub(crate) fn table<const N: usize>(style: Style, rows: &[[String; N]]) -> String {
    if rows.len() < 2 {
        return String::new();
    }
    let widths: Vec<usize> = (0..N)
        .map(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut text = String::new();
    for (index, row) in rows.iter().enumerate() {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(line, "  {cell:<width$}");
        }
        let line = line.trim_end();
        let _ = writeln!(
            text,
            "{}",
            if index == 0 {
                style.dim(line)
            } else {
                line.to_owned()
            }
        );
    }
    text
}

/// The line under a cut list: how many rows are left and the command that
/// prints them all. Empty when nothing was cut.
pub(crate) fn more(style: Style, shown: usize, total: usize) -> String {
    if shown >= total {
        return String::new();
    }
    let left = format!("and {} more", grouped((total - shown) as u64));
    format!("  {}\n", style.dim(&all_rows(&left, total)))
}

/// `what: <the command the user ran, with room for total rows>`.
pub(crate) fn all_rows(what: &str, total: usize) -> String {
    format!("{what}: {}", with_limit(std::env::args().skip(1), total))
}

/// The command the user ran, with `--limit total` in place of its own limit.
/// `invocation --manual` and `--auto` change skills, so the command that only
/// prints the rest leaves them out.
fn with_limit(args: impl Iterator<Item = String>, total: usize) -> String {
    let mut words = Vec::new();
    let mut args = args;
    while let Some(arg) = args.next() {
        if arg == "--limit" {
            args.next();
        } else if !arg.starts_with("--limit=") && arg != "--manual" && arg != "--auto" {
            words.push(shell_word(&arg));
        }
    }
    format!("{} {} --limit {total}", program(), words.join(" "))
}

/// A command the user can copy. It reads the same home and projects as the
/// command they ran.
pub(crate) fn command(args: &str) -> String {
    command_keeping(args, &[])
}

/// [`command`] that also keeps each of `flags` the user gave, such as the
/// days they asked about.
pub(crate) fn command_keeping(args: &str, flags: &[&str]) -> String {
    let kept = given_flags(std::env::args().skip(1), flags);
    format!("{} {args}{kept}", program())
}

/// The command that undoes `event_id`. `projects` are the ones it writes to,
/// which it needs when the user did not name them.
pub(crate) fn undo_command<'a>(
    event_id: &str,
    flags: &str,
    projects: impl IntoIterator<Item = &'a PathBuf>,
) -> String {
    let mut out = command(&format!("undo {event_id}{flags}"));
    for project in projects {
        let flag = format!(" --project {}", shell_word(&project.display().to_string()));
        if !out.contains(&flag) {
            out.push_str(&flag);
        }
    }
    out
}

/// What an undo changes beyond the skills the line already names.
pub(crate) fn also_undoes(skills: &[String]) -> String {
    match skills {
        [] => String::new(),
        [_] | [_, _] | [_, _, _] => format!("also undoes {}", joined(skills)),
        many => format!("also undoes {} more skills", many.len()),
    }
}

/// The command the user ran, with `flag` added. It is what they do next, so
/// it does not keep `--dry-run`.
pub(crate) fn rerun_with(flag: &str) -> String {
    let words: Vec<String> = std::env::args()
        .skip(1)
        .filter(|arg| arg != "--dry-run")
        .map(|arg| shell_word(&arg))
        .collect();
    format!("{} {} {flag}", program(), words.join(" "))
}

/// The flags of `ScopeArgs` that choose what is read, with full paths, and
/// `also` as the user gave them. Every one takes a value. `add --project-path` names a
/// project that other commands take as `--project`.
fn given_flags(args: impl Iterator<Item = String>, also: &[&str]) -> String {
    let mut flags = String::new();
    let mut args = args;
    while let Some(arg) = args.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
            None => (arg, None),
        };
        let flag = match flag.as_str() {
            "--project-path" => "--project".to_owned(),
            _ => flag,
        };
        let folder = ["--home", "--project", "--fixture"].contains(&flag.as_str());
        if folder || also.contains(&flag.as_str()) {
            if let Some(mut value) = value.or_else(|| args.next()) {
                if folder {
                    value = full_path(value.into()).display().to_string();
                }
                let _ = write!(flags, " {flag} {}", shell_word(&value));
            }
        }
    }
    flags
}

/// How the user started this command: npx installs no `skill-studio`.
fn program() -> &'static str {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let npx =
        var("npm_lifecycle_event") == "npx" && var("npm_lifecycle_script").contains("skill-studio");
    if npx {
        "npx skill-studio@latest"
    } else {
        "skill-studio"
    }
}

/// `text` as one shell word.
pub(crate) fn shell_word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+@=:,".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}
