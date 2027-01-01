// ============================================================================
// skill_editor - which application "Open in editor" hands a skill folder to.
// macOS's `open -t` means the default *text* editor, which is TextEdit on a
// stock machine no matter how many code editors are installed, so the choice
// has to be made explicitly and remembered.
// ============================================================================

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::skills::skill_fork_registry::read_fork_registry_or_default;

/// One editor the user can pick, as offered to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EditorOption {
    /// The value to save: the macOS application name (without `.app`), an
    /// absolute path to a `.app` bundle, or the literal `$EDITOR`.
    pub app_name: String,
    /// What the picker shows.
    pub label: String,
}

/// Everything the Settings "Open in editor" card shows in one round trip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditorChoices {
    /// Label of the Automatic row: "Automatic (Grok Build)", or "System
    /// default" when no known editor is installed.
    pub automatic_label: String,
    /// Known editors found in the Applications folders, then the saved app
    /// when it isn't one of them.
    pub apps: Vec<EditorOption>,
    /// The `$EDITOR` row, when the login shell sets VISUAL or EDITOR.
    /// `app_name` is "$EDITOR", `label` is the command name.
    pub terminal: Option<EditorOption>,
    /// The saved choice, only while it is still usable (installed name,
    /// existing `.app` path, or "$EDITOR" with a terminal editor set);
    /// otherwise `None`, which is also what opening falls back to.
    pub selected: Option<String>,
}

/// What running "Open in editor" actually does, once the saved choice (or
/// its fallback) has been resolved.
pub enum EditorLaunch {
    /// `open -a <app> <folder>` - `app` is a bundle name or a `.app` path.
    /// Empty means no `-a` flag at all, so macOS picks per file type.
    Open(Vec<String>),
    /// Hand `command` to the user's terminal-file handler via a one-shot
    /// script, the way git runs `$EDITOR`.
    Terminal { command: String },
}

/// The editors worth offering, in the order the picker lists them. The first
/// field is the `.app` bundle name; the second is its display label, which
/// differs for VS Code (bundle "Visual Studio Code") and the `JetBrains` IDEs.
/// Grok Build installs as `Grok Build.app`; an updated install sits in
/// `Cursor.app`, because its updates never move the app.
const KNOWN_EDITORS: &[(&str, &str)] = &[
    ("Grok Build", "Grok Build"),
    ("Cursor", "Grok Build"),
    ("Visual Studio Code", "VS Code"),
    ("VSCodium", "VSCodium"),
    ("Zed", "Zed"),
    ("Windsurf", "Windsurf"),
    ("Sublime Text", "Sublime Text"),
    ("Nova", "Nova"),
    ("BBEdit", "BBEdit"),
    ("IntelliJ IDEA", "IntelliJ IDEA"),
    ("WebStorm", "WebStorm"),
    ("RustRover", "RustRover"),
    ("PyCharm", "PyCharm"),
];

/// Where macOS keeps application bundles, most specific first.
fn application_dirs(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join("Applications"),
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ]
}

/// Whether `<name>.app` exists in any of `dirs`.
fn is_installed_in(dirs: &[PathBuf], app_name: &str) -> bool {
    dirs.iter()
        .any(|dir| dir.join(format!("{app_name}.app")).exists())
}

/// Every known editor present in `dirs`, in `KNOWN_EDITORS` order. An empty
/// result is a normal answer, not an error: the picker then offers only the
/// system default. Two bundles with one label give one row, the first.
fn installed_editors_in(dirs: &[PathBuf]) -> Vec<EditorOption> {
    let mut apps: Vec<EditorOption> = KNOWN_EDITORS
        .iter()
        .filter(|(app_name, _)| is_installed_in(dirs, app_name))
        .map(|(app_name, label)| EditorOption {
            app_name: (*app_name).to_string(),
            label: (*label).to_string(),
        })
        .collect();
    apps.dedup_by(|next, kept| next.label == kept.label);
    apps
}

/// The file stem of a `.app` bundle path: `/Apps/Zed Preview.app` -> `Zed Preview`.
fn app_path_stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map_or_else(|| path.to_string(), |s| s.to_string_lossy().to_string())
}

/// The basename of a terminal editor command's first word:
/// `nvim` -> `nvim`, `code --wait` -> `code`, `/opt/homebrew/bin/nvim -p` -> `nvim`.
fn command_label(command: &str) -> String {
    let first_word = command.split_whitespace().next().unwrap_or(command);
    Path::new(first_word).file_name().map_or_else(
        || first_word.to_string(),
        |f| f.to_string_lossy().to_string(),
    )
}

/// Whether `value` names a `.app` bundle, case-insensitively - macOS's
/// default filesystem doesn't distinguish `.app`/`.App`/`.APP`.
fn has_app_extension(value: &str) -> bool {
    Path::new(value)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
}

/// Whether `value` is a `.app` bundle path that currently exists.
fn is_existing_app_path(value: &str) -> bool {
    has_app_extension(value) && Path::new(value).is_dir()
}

/// Whether a saved value is still something "Open in editor" can act on.
fn is_selected_usable(value: &str, installed: &[EditorOption], terminal: Option<&str>) -> bool {
    if value == "$EDITOR" {
        terminal.is_some()
    } else if has_app_extension(value) {
        is_existing_app_path(value)
    } else {
        installed.iter().any(|e| e.app_name == value)
    }
}

/// Store the choice in `home`'s registry, checking it against `dirs` and
/// `terminal`. `None` restores the system default.
fn set_preferred_editor_in(
    home: &Path,
    dirs: &[PathBuf],
    terminal: Option<&str>,
    value: Option<String>,
) -> Result<(), String> {
    let normalized = match value {
        None => None,
        Some(v) if v == "$EDITOR" => {
            if terminal.is_none() {
                return Err("No $VISUAL or $EDITOR is set in your login shell.".to_string());
            }
            Some(v)
        }
        Some(v) if has_app_extension(&v) => {
            let path = Path::new(&v);
            if !path.is_absolute() {
                return Err(format!("{v} must be an absolute path."));
            }
            if !path.is_dir() {
                return Err(format!("No app at {v}."));
            }
            // Don't let the same editor show up twice: a picked `.app` that
            // lives in a known Applications folder and matches a known
            // bundle name is saved as that name instead of its full path.
            let stem = app_path_stem(&v);
            let in_known_apps_dir = path
                .parent()
                .is_some_and(|parent| dirs.iter().any(|dir| dir.as_path() == parent));
            if in_known_apps_dir && KNOWN_EDITORS.iter().any(|(name, _)| *name == stem) {
                Some(stem)
            } else {
                Some(v)
            }
        }
        Some(v) if v.contains('/') => {
            return Err(format!("{v} must be an absolute path ending in .app."));
        }
        Some(v) => {
            if !is_installed_in(dirs, &v) {
                return Err(format!("{v} is not installed in Applications."));
            }
            Some(v)
        }
    };
    super::skill_fork_registry::update_fork_registry(home, |registry| {
        registry.preferred_editor.clone_from(&normalized);
    })
}

pub fn installed_editors(home: &Path) -> Vec<EditorOption> {
    installed_editors_in(&application_dirs(home))
}

pub fn preferred_editor(home: &Path) -> Option<String> {
    read_fork_registry_or_default(home).preferred_editor
}

pub fn set_preferred_editor(home: &Path, value: Option<String>) -> Result<(), String> {
    // Only worth asking the login shell when the new value actually needs it -
    // this runs on every save, and most saves are a known app or a path.
    let terminal = if value.as_deref() == Some("$EDITOR") {
        terminal_editor_command()
    } else {
        None
    };
    set_preferred_editor_in(home, &application_dirs(home), terminal.as_deref(), value)
}

// ----------------------------------------------------------------------------
// $VISUAL / $EDITOR, read from the user's login shell - an app launched from
// the Dock doesn't inherit them, so this has to run a shell and ask.
// ----------------------------------------------------------------------------

fn terminal_editor_command() -> Option<String> {
    skill_studio_host::terminal_editor_command()
}

// ----------------------------------------------------------------------------
// The Settings card's state and the launch decision behind "Open in editor".
// ----------------------------------------------------------------------------

fn editor_choices_from(
    dirs: &[PathBuf],
    saved: Option<String>,
    terminal_command: Option<&str>,
) -> EditorChoices {
    let installed = installed_editors_in(dirs);

    let automatic_label = match installed.first() {
        Some(first) => format!("Automatic ({})", first.label),
        None => "System default".to_string(),
    };

    let mut apps = installed.clone();
    if let Some(saved_value) = &saved {
        if is_existing_app_path(saved_value) && !apps.iter().any(|e| e.app_name == *saved_value) {
            apps.push(EditorOption {
                app_name: saved_value.clone(),
                label: app_path_stem(saved_value),
            });
        }
    }

    let terminal = terminal_command.map(|command| EditorOption {
        app_name: "$EDITOR".to_string(),
        label: command_label(command),
    });

    let selected = saved.filter(|value| is_selected_usable(value, &installed, terminal_command));

    EditorChoices {
        automatic_label,
        apps,
        terminal,
        selected,
    }
}

pub fn editor_choices(home: &Path) -> EditorChoices {
    editor_choices_from(
        &application_dirs(home),
        preferred_editor(home),
        terminal_editor_command().as_deref(),
    )
}

/// The launch decision for a saved choice (or its fallback): the first
/// installed known editor, else no `-a` flag at all so macOS picks per file
/// type. `-t` is deliberately not used - it means `TextEdit` on a stock machine
/// and refuses folders outright.
///
/// `terminal_editor` is a closure rather than an already-read value: it
/// starts the user's login shell, which can take up to `SHELL_PROBE_TIMEOUT`,
/// so it must only run when the saved choice is actually `$EDITOR` - not on
/// every "Open in editor" for a known app or path.
fn resolve_editor_launch(
    selected: Option<&str>,
    installed: &[EditorOption],
    terminal_editor: impl FnOnce() -> Option<String>,
) -> EditorLaunch {
    match selected {
        Some("$EDITOR") => {
            if let Some(command) = terminal_editor() {
                return EditorLaunch::Terminal { command };
            }
        }
        Some(value) if is_existing_app_path(value) => {
            return EditorLaunch::Open(vec!["-a".to_string(), value.to_string()]);
        }
        Some(value) if installed.iter().any(|e| e.app_name == value) => {
            return EditorLaunch::Open(vec!["-a".to_string(), value.to_string()]);
        }
        _ => {}
    }
    match installed.first() {
        Some(first) => EditorLaunch::Open(vec!["-a".to_string(), first.app_name.clone()]),
        None => EditorLaunch::Open(Vec::new()),
    }
}

pub fn editor_launch(home: &Path) -> EditorLaunch {
    resolve_editor_launch(
        preferred_editor(home).as_deref(),
        &installed_editors(home),
        terminal_editor_command,
    )
}

/// Single-quotes `value` for a POSIX shell, escaping any `'` as `'\''`.
fn shell_single_quote(value: &str) -> String {
    value.replace('\'', "'\\''")
}

/// Where the script should `cd` to and what it should hand the editor: the
/// path itself and `.` for a folder, or its parent and the file's own name
/// for a file - `cd`-ing into a file's parent instead of the file "opens the
/// file" the way a `SKILL.md` link expects, not its containing folder.
fn terminal_launch_target(path: &Path) -> (PathBuf, String) {
    if path.is_dir() {
        (path.to_path_buf(), ".".to_string())
    } else {
        let dir = path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let name = path
            .file_name()
            .map_or_else(|| ".".to_string(), |f| f.to_string_lossy().to_string());
        (dir, name)
    }
}

/// The `.command` script that `open` hands to the user's terminal-file
/// handler (Terminal by default): it removes itself, `cd`s into `folder`,
/// then `eval`s the editor command against `target` the way git runs
/// `$EDITOR`, so an argument-bearing value like `code --wait` still works.
/// `target` is kept in its own single-quoted variable `T` and referenced as
/// `"$T"` rather than interpolated into the double-quoted `eval` string
/// directly - otherwise a `$(...)` or backtick in a file name would expand
/// before `eval` runs.
fn terminal_launch_script(folder: &Path, target: &str, command: &str) -> String {
    format!(
        "#!/bin/sh\nrm -f -- \"$0\"\ncd -- '{}' || exit 1\nED='{}'\nT='{}'\neval \"exec $ED \\\"$T\\\"\"\n",
        shell_single_quote(&folder.display().to_string()),
        shell_single_quote(command),
        shell_single_quote(target)
    )
}

/// Writes `terminal_launch_script`'s output to a uniquely named, owner-only
/// executable file in the temp dir and returns its path. `path` is the skill
/// path "Open in editor" was given - a folder or a `SKILL.md` file.
pub fn write_terminal_launch_script(path: &Path, command: &str) -> Result<PathBuf, String> {
    let (folder, target) = terminal_launch_target(path);
    write_launch_script(
        "skill-studio-edit",
        &terminal_launch_script(&folder, &target, command),
    )
}

/// A `.command` script that hands every absolute path in `paths` to the
/// editor in one `eval`, for the side-by-side conflict flow: unlike
/// [`terminal_launch_script`], it never `cd`s anywhere, since two conflicting
/// copies rarely share a parent directory. Each path gets its own
/// single-quoted variable for the same reason `terminal_launch_script` does:
/// a `$(...)` or backtick in a path must not expand before `eval` runs.
fn terminal_launch_script_multi(paths: &[PathBuf], command: &str) -> String {
    let mut vars = String::new();
    let mut refs = String::new();
    for (index, path) in paths.iter().enumerate() {
        let _ = writeln!(
            vars,
            "T{index}='{}'",
            shell_single_quote(&path.display().to_string())
        );
        // Escaped like `terminal_launch_script`'s single `\"$T\"`: this
        // reference sits inside the outer double-quoted `eval "..."` string.
        let _ = write!(refs, " \\\"$T{index}\\\"");
    }
    format!(
        "#!/bin/sh\nrm -f -- \"$0\"\nED='{}'\n{vars}eval \"exec $ED{refs}\"\n",
        shell_single_quote(command)
    )
}

/// Writes a uniquely named, owner-only executable `.command` script for the
/// side-by-side terminal-editor launch.
fn write_terminal_launch_script_multi(paths: &[PathBuf], command: &str) -> Result<PathBuf, String> {
    write_launch_script(
        "skill-studio-edit-multi",
        &terminal_launch_script_multi(paths, command),
    )
}

/// Writes `script` to a uniquely named, owner-only executable file in the
/// temp dir under `prefix`, shared by the single-path and side-by-side
/// launch scripts.
fn write_launch_script(prefix: &str, script: &str) -> Result<PathBuf, String> {
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = std::env::temp_dir().join(format!("{prefix}-{pid}-{nanos}.command"));
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        Some(std::fs::Permissions::from_mode(0o700))
    };
    #[cfg(not(unix))]
    let permissions = None;
    crate::atomic_file::replace(
        &path,
        script.as_bytes(),
        permissions,
        crate::atomic_file::Sync::None,
    )
    .map_err(|error| format!("Failed to write launch script: {error}"))?;
    Ok(path)
}

/// Opens every path in `paths` side by side in the user's chosen editor -
/// `open -a <app> path1 path2 ...` for an app, or one `eval` handed all the
/// paths for a terminal editor - the same way `git` opens a merge conflict.
/// Writes nothing to any of `paths` itself; used by the conflict flow after
/// its own write (frontmatter/fork markers) is already on disk.
pub fn open_paths_in_editor(home: &Path, paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("No paths to open".to_string());
    }
    let mut script_to_clean_up: Option<PathBuf> = None;
    let args: Vec<String> = match editor_launch(home) {
        EditorLaunch::Open(mut args) => {
            args.extend(paths.iter().map(|p| p.display().to_string()));
            args
        }
        EditorLaunch::Terminal { command } => {
            let script = write_terminal_launch_script_multi(paths, &command)?;
            let script_arg = script.display().to_string();
            script_to_clean_up = Some(script);
            vec![script_arg]
        }
    };
    let mut open = Command::new("open");
    open.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = skill_studio_host::spawn_retrying_busy(&mut open)
        .and_then(Child::wait_with_output)
        .map_err(|e| format!("Failed to open editor: {e}"))?;
    if !output.status.success() {
        if let Some(script) = &script_to_clean_up {
            let _ = std::fs::remove_file(script);
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("Failed to open editor: {stderr}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lone fake Applications folder, so a test never depends on what is
    /// actually installed on the machine running it.
    fn fake_applications(dir: &Path, apps: &[&str]) -> Vec<PathBuf> {
        for app in apps {
            std::fs::create_dir_all(dir.join(format!("{app}.app"))).expect("bundle");
        }
        vec![dir.to_path_buf()]
    }

    #[test]
    fn an_uninstalled_editor_is_refused_rather_than_saved() {
        let home = tempfile::tempdir().expect("temp home");
        let dirs = fake_applications(home.path(), &[]);
        let err = set_preferred_editor_in(home.path(), &dirs, None, Some("Zed".to_string()))
            .expect_err("uninstalled editor must be refused");
        assert!(err.contains("not installed"), "{err}");
        assert_eq!(preferred_editor(home.path()), None);
    }

    #[test]
    fn editor_var_only_asks_the_shell_when_it_is_the_saved_choice() {
        let installed: Vec<EditorOption> = vec![];

        let mut asked = false;
        let launch = resolve_editor_launch(Some("$EDITOR"), &installed, || {
            asked = true;
            Some("nvim".to_string())
        });
        assert!(asked, "must ask the shell for $EDITOR");
        assert!(matches!(launch, EditorLaunch::Terminal { command } if command == "nvim"));

        let mut asked_again = false;
        let launch = resolve_editor_launch(Some("Zed"), &installed, || {
            asked_again = true;
            None
        });
        assert!(
            !asked_again,
            "must not ask the shell for a non-$EDITOR choice"
        );
        assert!(matches!(launch, EditorLaunch::Open(args) if args.is_empty()));
    }

    #[test]
    fn set_preferred_editor_refuses_a_missing_app_path() {
        let home = tempfile::tempdir().expect("temp home");
        let dirs = fake_applications(home.path(), &[]);
        let missing = home.path().join("Nope.app").to_string_lossy().to_string();
        let err = set_preferred_editor_in(home.path(), &dirs, None, Some(missing)).unwrap_err();
        assert!(err.contains("No app at"), "{err}");
    }

    #[test]
    fn set_preferred_editor_refuses_a_relative_path() {
        let home = tempfile::tempdir().expect("temp home");
        let dirs = fake_applications(home.path(), &[]);
        let err =
            set_preferred_editor_in(home.path(), &dirs, None, Some("relative/dir".to_string()))
                .unwrap_err();
        assert!(err.contains("absolute path"), "{err}");
    }

    #[test]
    fn set_preferred_editor_refuses_editor_var_when_unset() {
        let home = tempfile::tempdir().expect("temp home");
        let dirs = fake_applications(home.path(), &[]);
        let err = set_preferred_editor_in(home.path(), &dirs, None, Some("$EDITOR".to_string()))
            .unwrap_err();
        assert!(err.contains("$VISUAL or $EDITOR"), "{err}");

        set_preferred_editor_in(
            home.path(),
            &dirs,
            Some("nvim"),
            Some("$EDITOR".to_string()),
        )
        .expect("accepted once a terminal editor is set");
        assert_eq!(preferred_editor(home.path()), Some("$EDITOR".to_string()));
    }

    #[test]
    fn terminal_launch_script_escapes_the_folder_target_and_command() {
        let folder = Path::new("/Users/me/My Skills/it's mine");
        let script = terminal_launch_script(folder, "sub's dir/$(x).md", "code --wait");
        assert!(script.contains("cd -- '/Users/me/My Skills/it'\\''s mine' || exit 1"));
        assert!(script.contains("ED='code --wait'"));
        assert!(script.starts_with("#!/bin/sh\n"));
        // The target lives in its own single-quoted variable, referenced as
        // `"$T"` rather than interpolated straight into the `eval` string -
        // otherwise a `$(...)` or backtick in a file name would expand before
        // `eval` runs.
        assert!(script.contains("T='sub'\\''s dir/$(x).md'"));
        assert!(script.contains("eval \"exec $ED \\\"$T\\\"\""));
        // The literal `$(x)` must appear only inside the single-quoted `T='…'`
        // assignment, never inside the `eval` line itself.
        let eval_line = script
            .lines()
            .find(|line| line.starts_with("eval "))
            .expect("eval line");
        assert!(!eval_line.contains("$(x)"));
    }

    /// Both conflicting paths land in one `eval`, each in its own quoted
    /// variable - so opening two copies side by side never merges their
    /// contents into a single shell argument.
    #[test]
    fn terminal_launch_script_multi_hands_both_paths_to_one_eval() {
        let paths = vec![
            PathBuf::from("/Users/me/skills/claude-copy/SKILL.md"),
            PathBuf::from("/Users/me/skills/codex-copy/SKILL.md"),
        ];
        let script = terminal_launch_script_multi(&paths, "nvim -p");
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains("ED='nvim -p'"));
        assert!(script.contains("T0='/Users/me/skills/claude-copy/SKILL.md'"));
        assert!(script.contains("T1='/Users/me/skills/codex-copy/SKILL.md'"));
        assert!(script.contains("eval \"exec $ED \\\"$T0\\\" \\\"$T1\\\"\""));
    }
}
