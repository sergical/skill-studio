//! Install-aware Park for skills dotagents manages (#389).
//!
//! `dotagents install` copies every skill `agents.toml` lists into
//! `~/.agents/skills` on every run, so a parked copy would come back at the
//! next install. Park therefore runs `dotagents remove <name> -y` (it drops
//! the entry, or adds the name to a `name = "*"` entry's `exclude`, and
//! deletes the skill's `agents.lock` row), and turning the skill on edits
//! `agents.toml` and `agents.lock` back: dotagents has no command for that.
//!
//! `park` plans first ([`plan_park`]), so a refusal leaves no journal row;
//! the edits to `agents.toml` go through `toml_edit`, which keeps comments
//! and formatting.

use std::path::{Path, PathBuf};

use crate::dotagents_ledger::{normalize_path, sources_match, wildcard_selects};
use crate::dto::DeploymentDto;
use crate::error::{CoreError, ErrorCode};
use crate::identity::{LifecycleOwnerKind, RootScope, SkillName};
use crate::ports::{ExclusiveGuard, OpContext, ProcessSpec, Runtime, ScopeFs};

/// A file's text before an edit, to write back when a later step fails.
/// `None` text means the file did not exist.
pub(crate) struct FileSnapshot {
    path: PathBuf,
    text: Option<String>,
}

/// A `name = "*"` entry that supplied the skill, found again by what it
/// says rather than by position: entries move when the person edits the file.
#[derive(Clone)]
struct WildcardRef {
    source: String,
    path: Option<String>,
    /// Whether the entry supplied the skill. The other recorded entry is the
    /// one `dotagents remove` excludes; turn-on lifts it but does not count it
    /// as a reason dotagents would manage the skill.
    supplies: bool,
    /// Whether the entry had an `exclude` key before the park. Turn-on keeps
    /// that key, and the line and comment it carried, when the list ends up
    /// empty.
    had_exclude: bool,
}

/// What `agents.lock` records about the skill: the fields dotagents matches
/// wildcard entries on.
struct Locked {
    source: String,
    resolved_path: Option<String>,
}

/// What Park must undo in dotagents' files for one skill.
pub(crate) struct DotagentsPark {
    /// The program that runs dotagents: `dotagents` itself, or `npx`.
    program: PathBuf,
    /// Arguments before the dotagents ones; `-y @sentry/dotagents` for `npx`.
    prefix_args: Vec<String>,
    /// `agents.toml`, or the file its link resolves to.
    pub(crate) config: PathBuf,
    /// `agents.lock`, or the file its link resolves to.
    pub(crate) lock: PathBuf,
    /// Project `.agents/.gitignore`: `remove` regenerates it from remaining
    /// managed artifacts. Global scope keeps a different ignore file that
    /// `remove` does not rewrite.
    gitignore: PathBuf,
    /// The files as read, written back when `dotagents remove` fails.
    originals: Vec<FileSnapshot>,
    /// The skill's own `[[skills]]` entry, kept so turn-on can put it back.
    /// `None` when a wildcard entry supplies the skill.
    entry: Option<String>,
    /// The skill's `[skills.<name>]` table in `agents.lock`. `remove` deletes
    /// it, and with no row dotagents treats the skill as new.
    lock_entry: Option<String>,
    /// The skill's lock fields, read before `remove` deletes the row.
    locked: Option<Locked>,
    /// The `name = "*"` entries that supply the skill and did not exclude it
    /// yet. `remove` adds the exclude to one of them; turn-on lifts it from
    /// these entries only, so an exclude the person wrote stays.
    wildcards: Vec<WildcardRef>,
}

/// The `dotagents` fields a park row records for turn-on.
pub(crate) struct RecordedDotagents {
    pub(crate) config: PathBuf,
    pub(crate) lock: Option<PathBuf>,
    pub(crate) gitignore: Option<PathBuf>,
    /// The files as the park left them. `None` for a row from before this
    /// was recorded; turn-on then edits the files.
    after: Option<PostPark>,
    entry: Option<String>,
    lock_entry: Option<String>,
    wildcards: Vec<WildcardRef>,
}

/// A content hash of each file after `dotagents remove` ran, or `ABSENT`.
/// A file that still has its hash at turn-on was touched by nothing else, so
/// the backed-up original goes back byte for byte.
struct PostPark {
    config: String,
    lock: String,
    gitignore: String,
}

const ABSENT: &str = "absent";

fn content_hash(text: Option<&str>) -> String {
    text.map_or_else(
        || ABSENT.to_string(),
        |text| {
            crate::identity::Fingerprint::of_bytes(text.as_bytes())
                .bare_hex()
                .to_string()
        },
    )
}

impl DotagentsPark {
    /// The files the park row backs up: `.gitignore` only when it exists.
    pub(crate) fn backup_paths(&self) -> Vec<PathBuf> {
        self.originals
            .iter()
            .map(|file| file.path.clone())
            .collect()
    }

    /// The `payload.dotagents_after` value: what the three files hold once
    /// `dotagents remove` has run. `None` when a file cannot be read, or when
    /// anything beyond this skill's own entries changed while the command
    /// ran: turn-on then edits the files, because restoring a backup would
    /// drop that other change.
    pub(crate) fn payload_after(
        &self,
        rt: &Runtime,
        skill: &SkillName,
    ) -> Option<serde_json::Value> {
        let fs = rt.ports.fs.as_ref();
        let after_text = |path: &Path| read_text(fs, path).ok();
        let before_text = |path: &Path| {
            self.originals
                .iter()
                .find(|file| file.path == path)
                .and_then(|file| file.text.clone())
        };
        let (config, lock, ignore) = (
            after_text(&self.config)?,
            after_text(&self.lock)?,
            after_text(&self.gitignore)?,
        );
        let name = skill.0.as_str();
        let only_own_entries_gone = removed_only(
            before_text(&self.config).as_deref(),
            config.as_deref(),
            |text| config_shape(text, name, &self.wildcards),
        ) && removed_only(
            before_text(&self.lock).as_deref(),
            lock.as_deref(),
            |text| lock_shape(text, name),
        ) && removed_only(
            before_text(&self.gitignore).as_deref(),
            ignore.as_deref(),
            |text| Some(ignore_shape(text, name)),
        );
        only_own_entries_gone.then(|| {
            serde_json::json!({
                "config": content_hash(config.as_deref()),
                "lock": content_hash(lock.as_deref()),
                "gitignore": content_hash(ignore.as_deref()),
            })
        })
    }

    /// The `payload.dotagents` value the park row records.
    pub(crate) fn payload(&self) -> serde_json::Value {
        let wildcards: Vec<serde_json::Value> = self
            .wildcards
            .iter()
            .map(|w| {
                serde_json::json!({
                    "source": w.source,
                    "path": w.path,
                    "supplies": w.supplies,
                    "had_exclude": w.had_exclude,
                })
            })
            .collect();
        serde_json::json!({
            "config": self.config,
            "lock": self.lock,
            "gitignore": self.gitignore,
            "entry": self.entry,
            "lock_entry": self.lock_entry,
            "wildcards": wildcards,
        })
    }
}

/// True when `after` is `before` apart from the skill's own entries, as
/// `shape` sees them. An absent file only matches an absent file.
fn removed_only(
    before: Option<&str>,
    after: Option<&str>,
    shape: impl Fn(&str) -> Option<serde_json::Value>,
) -> bool {
    match (before, after) {
        (None, None) => true,
        (Some(before), Some(after)) => {
            let before = shape(before);
            before.is_some() && before == shape(after)
        }
        _ => false,
    }
}

/// A TOML item as JSON, so two files compare by content and not by layout.
fn item_json(item: &toml_edit::Item) -> serde_json::Value {
    fn value_json(value: &toml_edit::Value) -> serde_json::Value {
        match value {
            toml_edit::Value::Array(items) => items.iter().map(value_json).collect(),
            toml_edit::Value::InlineTable(table) => table
                .iter()
                .map(|(key, value)| (key.to_string(), value_json(value)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            toml_edit::Value::String(text) => text.value().clone().into(),
            other => other.to_string().trim().to_string().into(),
        }
    }
    match item {
        toml_edit::Item::Value(value) => value_json(value),
        toml_edit::Item::Table(table) => table
            .iter()
            .map(|(key, item)| (key.to_string(), item_json(item)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        toml_edit::Item::ArrayOfTables(tables) => tables
            .iter()
            .map(|table| item_json(&toml_edit::Item::Table(table.clone())))
            .collect(),
        toml_edit::Item::None => serde_json::Value::Null,
    }
}

/// `agents.toml` without `skill`'s own row, and without `skill` in any
/// recorded wildcard's `exclude` list (an empty list reads as no list, and so does an empty
/// `skills` array: dotagents drops the key once the last row is gone).
fn config_shape(text: &str, skill: &str, wildcards: &[WildcardRef]) -> Option<serde_json::Value> {
    let doc = parse(Path::new("agents.toml"), text).ok()?;
    let mut shape = item_json(doc.as_item());
    if let Some(skills) = shape.get_mut("skills").and_then(|v| v.as_array_mut()) {
        skills.retain(|row| row.get("name").and_then(|n| n.as_str()) != Some(skill));
        for row in skills {
            let Some(row) = row.as_object_mut() else {
                continue;
            };
            let recorded = row.get("name").and_then(|v| v.as_str()) == Some("*")
                && wildcards.iter().any(|w| {
                    row.get("source")
                        .and_then(|v| v.as_str())
                        .is_some_and(|source| sources_match(source, &w.source))
                        && comparable_path(row.get("path").and_then(|v| v.as_str()))
                            == comparable_path(w.path.as_deref())
                });
            if !recorded {
                continue;
            }
            if let Some(exclude) = row.get_mut("exclude").and_then(|v| v.as_array_mut()) {
                exclude.retain(|item| item.as_str() != Some(skill));
            }
            if row
                .get("exclude")
                .and_then(|v| v.as_array())
                .is_some_and(Vec::is_empty)
            {
                row.remove("exclude");
            }
        }
    }
    if shape
        .get("skills")
        .and_then(|v| v.as_array())
        .is_some_and(Vec::is_empty)
    {
        shape.as_object_mut()?.remove("skills");
    }
    Some(shape)
}

/// `agents.lock` without `skill`'s row, and without an empty `skills` table
/// (dotagents leaves `skills = {}` where the file had none).
fn lock_shape(text: &str, skill: &str) -> Option<serde_json::Value> {
    let doc = parse(Path::new("agents.lock"), text).ok()?;
    let mut shape = item_json(doc.as_item());
    if let Some(skills) = shape.get_mut("skills").and_then(|v| v.as_object_mut()) {
        skills.remove(skill);
        if skills.is_empty() {
            shape.as_object_mut()?.remove("skills");
        }
    }
    Some(shape)
}

/// The ignore file's lines in file order, without the ones that name
/// `skill`. Git uses the last matching rule, so a reorder is a change.
fn ignore_shape(text: &str, skill: &str) -> serde_json::Value {
    let own = [format!("/skills/{skill}"), format!("/skills/{skill}/")];
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && !own.iter().any(|own| own == line))
        .collect();
    lines.into()
}

/// Reads back what [`DotagentsPark::payload`] recorded.
pub(crate) fn recorded(payload: &serde_json::Value) -> Option<RecordedDotagents> {
    let value = payload.get("dotagents")?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(|field| field.as_str())
            .map(str::to_string)
    };
    Some(RecordedDotagents {
        config: PathBuf::from(value.get("config")?.as_str()?),
        lock: text("lock").map(PathBuf::from),
        gitignore: text("gitignore").map(PathBuf::from),
        after: payload.get("dotagents_after").and_then(|after| {
            let hash = |key: &str| Some(after.get(key)?.as_str()?.to_string());
            Some(PostPark {
                config: hash("config")?,
                lock: hash("lock")?,
                gitignore: hash("gitignore")?,
            })
        }),
        entry: text("entry"),
        lock_entry: text("lock_entry"),
        wildcards: value
            .get("wildcards")
            .and_then(|rows| rows.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some(WildcardRef {
                            source: row.get("source")?.as_str()?.to_string(),
                            path: row
                                .get("path")
                                .and_then(|path| path.as_str())
                                .map(str::to_string),
                            // Older payloads recorded only entries that supply.
                            supplies: row
                                .get("supplies")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(true),
                            had_exclude: row
                                .get("had_exclude")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn manifest_dir(rt: &Runtime, scope: &RootScope) -> PathBuf {
    let project = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.as_path()),
    };
    crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project)
}

fn read_text(fs: &dyn ScopeFs, path: &Path) -> Result<Option<String>, CoreError> {
    let bytes = match fs.read_capped(path, crate::dotagents_ledger::DOTAGENTS_FILE_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    String::from_utf8(bytes).map(Some).map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!("{} is not valid UTF-8: {e}", path.display()),
        )
        .at(path)
    })
}

fn parse(path: &Path, text: &str) -> Result<toml_edit::DocumentMut, CoreError> {
    text.parse::<toml_edit::DocumentMut>().map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!("{} is not valid TOML: {e}", path.display()),
        )
        .at(path)
    })
}

fn read_manifest(
    fs: &dyn ScopeFs,
    config: &Path,
) -> Result<Option<(String, toml_edit::DocumentMut)>, CoreError> {
    let Some(text) = read_text(fs, config)? else {
        return Ok(None);
    };
    let doc = parse(config, &text)?;
    Ok(Some((text, doc)))
}

fn rows(doc: &toml_edit::DocumentMut) -> impl Iterator<Item = &toml_edit::Table> {
    doc.get("skills")
        .and_then(toml_edit::Item::as_array_of_tables)
        .into_iter()
        .flat_map(toml_edit::ArrayOfTables::iter)
}

fn row_str<'a>(row: &'a toml_edit::Table, key: &str) -> Option<&'a str> {
    row.get(key).and_then(toml_edit::Item::as_str)
}

fn row_name(row: &toml_edit::Table) -> Option<&str> {
    row_str(row, "name")
}

fn excludes(row: &toml_edit::Table, name: &str) -> bool {
    row.get("exclude")
        .and_then(toml_edit::Item::as_array)
        .is_some_and(|list| list.iter().any(|item| item.as_str() == Some(name)))
}

fn lists_explicitly(doc: &toml_edit::DocumentMut, name: &str) -> bool {
    rows(doc).any(|row| row_name(row) == Some(name))
}

/// dotagents' `wildcardContainsLockedSkill`: whether the `name = "*"` entry
/// `row` supplies the locked skill `name`. Lock rows without a
/// `resolved_path` count as supplied until `install` refreshes them.
fn wildcard_contains(row: &toml_edit::Table, name: &str, locked: &Locked) -> bool {
    row_name(row) == Some("*")
        && row_str(row, "source").is_some_and(|source| {
            wildcard_selects(
                source,
                row_str(row, "path"),
                excludes(row, name),
                &locked.source,
                locked.resolved_path.as_deref(),
            )
        })
}

/// A wildcard entry's `path` as dotagents compares it; no path equals `.`.
fn comparable_path(path: Option<&str>) -> String {
    normalize_path(path.unwrap_or_default())
}

/// Whether `row` is one of the recorded wildcard entries.
fn is_recorded(row: &toml_edit::Table, wildcards: &[WildcardRef]) -> bool {
    row_name(row) == Some("*")
        && row_str(row, "source").is_some_and(|source| {
            wildcards.iter().any(|w| {
                sources_match(&w.source, source)
                    && comparable_path(w.path.as_deref()) == comparable_path(row_str(row, "path"))
            })
        })
}

/// Whether the recorded entry that matches `row` had an `exclude` key before
/// the park.
fn had_exclude(row: &toml_edit::Table, wildcards: &[WildcardRef]) -> bool {
    row_str(row, "source").is_some_and(|source| {
        wildcards.iter().any(|w| {
            w.had_exclude
                && sources_match(&w.source, source)
                && comparable_path(w.path.as_deref()) == comparable_path(row_str(row, "path"))
        })
    })
}

/// Adds `name` to the `exclude` list of `row`, creating the list when the
/// entry has none. A multi-line list keeps its layout: the new item takes the
/// indent of the last one, and a comment after the last item's comma stays
/// on that line.
fn add_exclude(row: &mut toml_edit::Table, name: &str) {
    if row.get("exclude").is_none() {
        row["exclude"] = toml_edit::value(toml_edit::Array::new());
    }
    let Some(exclude) = row
        .get_mut("exclude")
        .and_then(toml_edit::Item::as_array_mut)
    else {
        return;
    };
    let layout = exclude.to_string();
    if !layout.contains('\n') {
        exclude.push(name);
        return;
    }
    let Some(last) = exclude.len().checked_sub(1) else {
        exclude.push(name);
        return;
    };
    let indent = exclude
        .get(last)
        .and_then(|item| item.decor().prefix())
        .and_then(toml_edit::RawString::as_str)
        .and_then(|prefix| {
            prefix
                .rsplit_once('\n')
                .map(|(_, indent)| indent.to_string())
        })
        .unwrap_or_default();
    let trailing = exclude.trailing().as_str().unwrap_or_default().to_string();
    let last_suffix = exclude
        .get(last)
        .and_then(|item| item.decor().suffix().cloned());
    exclude.push(name);
    if let Some(at) = trailing.find('\n') {
        if let Some(added) = exclude.get_mut(last + 1) {
            added
                .decor_mut()
                .set_prefix(format!("{}\n{indent}", &trailing[..at]));
        }
        exclude.set_trailing(trailing[at..].to_string());
        exclude.set_trailing_comma(true);
    } else {
        // No trailing comma: a comment after the last item stays on that
        // item's line, and the rest of its suffix (the line break before `]`
        // and any comment lines) moves to the new item.
        let last_suffix = last_suffix
            .and_then(|raw| raw.as_str().map(str::to_string))
            .unwrap_or_default();
        let (comment, rest) = last_suffix
            .find('\n')
            .map_or((last_suffix.as_str(), ""), |at| last_suffix.split_at(at));
        if let Some(added) = exclude.get_mut(last + 1) {
            added.decor_mut().set_prefix(format!("{comment}\n{indent}"));
            added
                .decor_mut()
                .set_suffix(if rest.is_empty() { "\n" } else { rest });
        }
        if let Some(item) = exclude.get_mut(last) {
            item.decor_mut().set_suffix("");
        }
    }
}

fn lock_table<'a>(doc: &'a toml_edit::DocumentMut, name: &str) -> Option<&'a toml_edit::Table> {
    doc.get("skills")
        .and_then(toml_edit::Item::as_table)
        .and_then(|skills| skills.get(name))
        .and_then(toml_edit::Item::as_table)
}

fn lock_table_text(doc: &toml_edit::DocumentMut, name: &str) -> Option<String> {
    lock_table(doc, name).map(ToString::to_string)
}

fn locked_from(doc: &toml_edit::DocumentMut, name: &str) -> Option<Locked> {
    let table = lock_table(doc, name)?;
    Some(Locked {
        source: row_str(table, "source")?.to_string(),
        resolved_path: row_str(table, "resolved_path").map(str::to_string),
    })
}

/// Refuses a project whose git root is an ancestor: dotagents reads
/// `<git root>/agents.toml`, not the file in the project folder.
fn refuse_nested_project(
    rt: &Runtime,
    scope: &RootScope,
    skill: &SkillName,
) -> Result<(), CoreError> {
    let RootScope::Project(project) = scope else {
        return Ok(());
    };
    let fs = rt.ports.fs.as_ref();
    // A linked project folder sits in the repository its target does.
    let start = fs
        .canonicalize(&project.0)
        .unwrap_or_else(|_| project.0.clone());
    let git_root = start
        .ancestors()
        .find(|dir| fs.symlink_metadata(&dir.join(".git")).is_ok());
    match git_root {
        Some(root) if root != start => Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "dotagents reads agents.toml from the git root of a project, which is {}, not {}, so it cannot remove {} from here. Park it from a project opened at {}.",
                root.display(),
                start.display(),
                skill.0,
                root.display()
            ),
        )
        .at(&project.0)),
        _ => Ok(()),
    }
}

/// Decides whether parking `deployment` needs `dotagents remove`.
///
/// `None` when dotagents does not list the skill (so `install` would not
/// bring it back). Refuses when it does list the skill but neither
/// `dotagents` nor `npx` is on `PATH`: parking would leave a copy the next
/// `dotagents install` brings back. Also refuses a project that is not its
/// own git root.
pub(crate) fn plan_park(
    rt: &Runtime,
    deployment: &DeploymentDto,
    skill: &SkillName,
) -> Result<Option<DotagentsPark>, CoreError> {
    if !matches!(
        deployment.owner_kind,
        LifecycleOwnerKind::Dotagents
            | LifecycleOwnerKind::WildcardDotagents
            | LifecycleOwnerKind::Ambiguous
    ) {
        return Ok(None);
    }
    let fs = rt.ports.fs.as_ref();
    let dir = manifest_dir(rt, &deployment.root.scope);
    let config = crate::ports::resolve_config_link(fs, &dir.join("agents.toml"))?;
    let Some((original_config, doc)) = read_manifest(fs, &config)? else {
        return Ok(None);
    };
    let lock = crate::ports::resolve_config_link(fs, &dir.join("agents.lock"))?;
    let original_lock = read_text(fs, &lock)?;
    let lock_doc = match &original_lock {
        Some(text) => Some(parse(&lock, text)?),
        None => None,
    };
    let lock_entry = lock_doc
        .as_ref()
        .and_then(|doc| lock_table_text(doc, &skill.0));
    let locked = lock_doc.as_ref().and_then(|doc| locked_from(doc, &skill.0));
    let entry = rows(&doc)
        .find(|row| row_name(row) == Some(skill.0.as_str()))
        .map(ToString::to_string);
    let wildcards: Vec<WildcardRef> = match &locked {
        Some(locked) => rows(&doc)
            .filter(|row| wildcard_contains(row, &skill.0, locked))
            .filter_map(|row| {
                Some(WildcardRef {
                    source: row_str(row, "source")?.to_string(),
                    path: row_str(row, "path").map(str::to_string),
                    supplies: true,
                    had_exclude: row.get("exclude").is_some(),
                })
            })
            .collect(),
        None => Vec::new(),
    };
    if entry.is_none() && wildcards.is_empty() {
        return Ok(None);
    }
    let mut wildcards = wildcards;
    if let (None, Some(locked)) = (&entry, &locked) {
        // `dotagents remove` excludes the first `*` entry of the source, which
        // need not be one that supplies the skill; turn-on lifts that too.
        let target = rows(&doc)
            .find(|row| {
                row_name(row) == Some("*")
                    && row_str(row, "source").is_some_and(|s| sources_match(s, &locked.source))
            })
            .filter(|row| !excludes(row, &skill.0))
            .and_then(|row| {
                Some(WildcardRef {
                    source: row_str(row, "source")?.to_string(),
                    path: row_str(row, "path").map(str::to_string),
                    supplies: false,
                    had_exclude: row.get("exclude").is_some(),
                })
            });
        if let Some(target) = target {
            let known = wildcards.iter().any(|w| {
                sources_match(&w.source, &target.source)
                    && comparable_path(w.path.as_deref()) == comparable_path(target.path.as_deref())
            });
            if !known {
                wildcards.push(target);
            }
        }
    }
    refuse_nested_project(rt, &deployment.root.scope, skill)?;
    let tools = rt.ports.tools.as_ref();
    let (program, prefix_args) = tools
        .and_then(|tools| tools.find_binary("dotagents"))
        .map(|program| (program, Vec::new()))
        .or_else(|| {
            tools
                .and_then(|tools| tools.find_binary("npx"))
                .map(|program| {
                    (
                        program,
                        vec!["-y".to_string(), "@sentry/dotagents".to_string()],
                    )
                })
        })
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::Unsupported,
                format!(
                    "dotagents manages {} but is not installed here (neither `dotagents` nor `npx` is on PATH), so the next `dotagents install` would bring the copy back. Install dotagents, then park it again.",
                    skill.0
                ),
            )
            .at(&deployment.path)
        })?;
    let gitignore = crate::ports::resolve_config_link(
        fs,
        &match &deployment.root.scope {
            RootScope::Global => dir.join(".gitignore"),
            RootScope::Project(_) => dir.join(".agents").join(".gitignore"),
        },
    )?;
    // Turn on writes this file back through `confine_write_through`; a link
    // that leaves the home and projects would park the skill for good.
    crate::ports::confine(&rt.scope, fs, &gitignore).map_err(|e| {
        CoreError::new(
            e.code,
            format!(
                "dotagents' ignore file {} resolves outside the home and the configured projects, so the skill could not be turned on again: {}",
                gitignore.display(),
                e.message
            ),
        )
        .at(&deployment.path)
    })?;
    let mut originals = vec![
        FileSnapshot {
            path: config.clone(),
            text: Some(original_config),
        },
        FileSnapshot {
            path: lock.clone(),
            text: original_lock,
        },
    ];
    if let Some(text) = read_text(fs, &gitignore)? {
        originals.push(FileSnapshot {
            path: gitignore.clone(),
            text: Some(text),
        });
    }
    Ok(Some(DotagentsPark {
        program,
        prefix_args,
        config,
        lock,
        gitignore,
        originals,
        entry,
        lock_entry,
        locked,
        wildcards,
    }))
}

/// Runs `dotagents remove <name> -y` for the scope the copy came from, then
/// checks `agents.toml` really changed: dotagents exits 0 without a change
/// when it has to ask a question and has no terminal.
pub(crate) fn run_remove(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &ExclusiveGuard,
    plan: &DotagentsPark,
    skill: &SkillName,
    scope: &RootScope,
) -> Result<(), CoreError> {
    let spawner = rt.ports.spawner.as_ref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "this host build has no process spawner; parking a dotagents skill is not available",
        )
    })?;
    if rt.ports.fs.is_dry_run() {
        ctx.checkpoint()?;
        return preview_remove(rt, guard, plan, skill, scope);
    }
    let home = rt.scope.home.lexical.clone();
    let mut args = plan.prefix_args.clone();
    // With `--project` dotagents never reads `DOTAGENTS_HOME`, but one in the
    // environment must not leak in (an empty value removes the variable). A
    // global run needs it, or dotagents may pick another user-scope folder.
    let (cwd, dotagents_home) = match scope {
        RootScope::Global => (home.clone(), home.join(".agents").display().to_string()),
        RootScope::Project(project) => {
            args.push("--project".to_string());
            (project.0.clone(), String::new())
        }
    };
    args.extend(["remove".to_string(), skill.0.clone(), "-y".to_string()]);
    let mut env = vec![
        ("HOME".to_string(), home.display().to_string()),
        ("DOTAGENTS_HOME".to_string(), dotagents_home),
    ];
    // The plan runs dotagents through `npx` when it has these.
    if !plan.prefix_args.is_empty() {
        let (name, value) = crate::skills_cli_agents::NPX_REGISTRY_RETRIES;
        env.push((name.to_string(), value.to_string()));
    }
    let spec = ProcessSpec {
        program: plan.program.display().to_string(),
        args,
        cwd: Some(cwd),
        env,
        timeout_ms: 120_000,
    };
    let output = spawner.run(&spec, ctx.cancel.as_ref())?;
    if output.timed_out || output.status != Some(0) {
        return Err(crate::ops_update::cli_failure("dotagents remove", &output));
    }
    verify_removed(rt, guard, plan, skill)
}

/// Model the remove on the overlay after the skill folder has moved. The
/// next skill in a batch must see the edited manifest and lock.
fn preview_remove(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    plan: &DotagentsPark,
    skill: &SkillName,
    scope: &RootScope,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let Some((text, mut doc)) = read_manifest(fs, &plan.config)? else {
        return Err(
            CoreError::new(ErrorCode::NotFound, "dotagents manifest disappeared").at(&plan.config),
        );
    };
    let name = skill.0.as_str();
    if let Some(rows) = doc
        .get_mut("skills")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
    {
        rows.retain(|row| row_name(row) != Some(name));
        for row in rows
            .iter_mut()
            .filter(|row| is_recorded(row, &plan.wildcards))
        {
            add_exclude(row, name);
        }
    }
    ensure_lock_loadable(fs, plan)?;
    // Dotagents opens agents.toml with writeFile. write_in_place matches that;
    // write_atomic would also need the parent directory writable.
    write_dotagents_text(
        rt,
        guard,
        &plan.config,
        &render_checked(&plan.config, &doc, text.contains("\r\n"))?,
    )?;
    drop_lock_entry(rt, guard, plan, skill)?;
    // Removing an explicit project entry regenerates `.agents/.gitignore`
    // from remaining managed artifacts, as writeAgentsGitignore does.
    // Global removals and wildcard exclusions leave it alone.
    if matches!(scope, RootScope::Project(_)) && plan.entry.is_some() {
        let before = read_text(fs, &plan.gitignore)?;
        let after = render_agents_gitignore(&managed_ignore_artifacts(fs, plan, &doc)?);
        // Dotagents opens the ignore file for writing on every explicit
        // project removal, even when the generated bytes already match.
        if before.is_some() {
            require_in_place_write(fs, &plan.gitignore)?;
        }
        if before.as_deref() != Some(after.as_str()) {
            write_dotagents_text(rt, guard, &plan.gitignore, &after)?;
        }
    }
    verify_removed(rt, guard, plan, skill)
}

/// Fails when `path` exists and this process could not open it for an
/// in-place write the way dotagents' `writeFile` does.
fn require_in_place_write(fs: &dyn crate::ports::ScopeFs, path: &Path) -> Result<(), CoreError> {
    fs.check_file_write_access(path)
        .map_err(|e| CoreError::io(path, e))
}

/// Writes through [`ScopeFs::write_in_place`] so the preview matches
/// dotagents' `writeFile` permission rules.
fn write_dotagents_text(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    path: &Path,
    text: &str,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    if fs.symlink_metadata(path).is_ok() {
        require_in_place_write(fs, path)?;
    }
    let scoped = crate::ports::confine_write_through(&rt.scope, fs, path)?;
    fs.write_in_place(guard, &scoped, text.as_bytes())
        .map_err(|e| CoreError::io(path, e))
}

/// Dotagents' generated `.agents/.gitignore`: header, fixed paths, then
/// sorted skill, subagent and plugin lines for remaining managed artifacts.
fn render_agents_gitignore(artifacts: &ManagedIgnoreArtifacts) -> String {
    let mut lines = vec![
        "# Auto-generated by dotagents. Do not edit.".to_string(),
        "# Managed artifacts (installed by dotagents)".to_string(),
        "/skills/.dotagents-managed/".to_string(),
        "/plugin-data/".to_string(),
        "/plugin-mcp/".to_string(),
    ];
    for name in &artifacts.skills {
        lines.push(format!("/skills/{name}"));
    }
    for name in &artifacts.subagents {
        lines.push(format!("/agents/{name}.md"));
    }
    for name in &artifacts.plugins {
        lines.push(format!("/plugins/{name}/"));
    }
    lines.push(String::new());
    lines.join("\n")
}

struct ManagedIgnoreArtifacts {
    skills: Vec<String>,
    subagents: Vec<String>,
    plugins: Vec<String>,
}

/// Remaining managed skill, subagent and plugin names that
/// `writeAgentsGitignore` would keep after this remove.
fn managed_ignore_artifacts(
    fs: &dyn crate::ports::ScopeFs,
    plan: &DotagentsPark,
    doc: &toml_edit::DocumentMut,
) -> Result<ManagedIgnoreArtifacts, CoreError> {
    let Some(text) = read_text(fs, &plan.lock)? else {
        return Ok(ManagedIgnoreArtifacts {
            skills: Vec::new(),
            subagents: config_table_names(doc, "subagents"),
            plugins: managed_plugin_names(fs, plan, doc, None),
        });
    };
    let lock = parse(&plan.lock, &text)?;
    let mut skills: Vec<String> = lock
        .get("skills")
        .and_then(toml_edit::Item::as_table)
        .map(|skills| {
            skills
                .iter()
                .filter_map(|(name, _)| {
                    let source = rows(doc)
                        .find(|row| row_name(row) == Some(name))
                        .and_then(|row| row_str(row, "source"));
                    match source {
                        Some(source) if is_in_place_skill_source(source) => None,
                        _ => Some(name.to_string()),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    skills.sort();
    let mut subagents = lock_table_keys(&lock, "subagents");
    for name in config_table_names(doc, "subagents") {
        if !subagents.contains(&name) {
            subagents.push(name);
        }
    }
    subagents.sort();
    Ok(ManagedIgnoreArtifacts {
        skills,
        subagents,
        plugins: managed_plugin_names(fs, plan, doc, Some(&lock)),
    })
}

/// Plugin names `writeAgentsGitignore` would list after remove. Matches
/// dotagents `remove.js`: config plugins that are not same-project, plus
/// lock plugins whose source is not an in-place path (unless the config
/// already marked that name same-project).
fn managed_plugin_names(
    fs: &dyn crate::ports::ScopeFs,
    plan: &DotagentsPark,
    doc: &toml_edit::DocumentMut,
    lock: Option<&toml_edit::DocumentMut>,
) -> Vec<String> {
    let project_root = plan.config.parent();
    let same_project: std::collections::BTreeSet<String> = config_table_rows(doc, "plugins")
        .filter_map(|row| {
            let name = row_name(row)?;
            let source = row_str(row, "source")?;
            let path = row_str(row, "path");
            is_same_project_plugin_config(fs, project_root, name, source, path)
                .then(|| name.to_string())
        })
        .collect();
    let mut plugins: Vec<String> = config_table_rows(doc, "plugins")
        .filter_map(|row| {
            let name = row_name(row)?;
            (!same_project.contains(name)).then(|| name.to_string())
        })
        .collect();
    if let Some(lock) = lock {
        if let Some(table) = lock.get("plugins").and_then(toml_edit::Item::as_table) {
            for (name, item) in table {
                if same_project.contains(name) {
                    continue;
                }
                let source = item.as_table().and_then(|row| row_str(row, "source"));
                // Lock-only rows use `isInPlacePluginSource` only — not the
                // config-side same-project check (remove.js).
                if source.is_some_and(is_in_place_plugin_source) {
                    continue;
                }
                if !plugins.iter().any(|existing| existing == name) {
                    plugins.push(name.to_string());
                }
            }
        }
    }
    plugins.sort();
    plugins
}

fn lock_table_keys(lock: &toml_edit::DocumentMut, key: &str) -> Vec<String> {
    lock.get(key)
        .and_then(toml_edit::Item::as_table)
        .map(|table| table.iter().map(|(name, _)| name.to_string()).collect())
        .unwrap_or_default()
}

fn config_table_names(doc: &toml_edit::DocumentMut, key: &str) -> Vec<String> {
    config_table_rows(doc, key)
        .filter_map(|row| row_name(row).map(str::to_string))
        .collect()
}

fn config_table_rows<'a>(
    doc: &'a toml_edit::DocumentMut,
    key: &str,
) -> impl Iterator<Item = &'a toml_edit::Table> {
    doc.get(key)
        .and_then(toml_edit::Item::as_array_of_tables)
        .into_iter()
        .flat_map(toml_edit::ArrayOfTables::iter)
}

fn is_in_place_skill_source(source: &str) -> bool {
    source.starts_with("path:.agents/skills/") || source.starts_with("path:skills/")
}

/// Direct `path:.agents/plugins/...` sources live in the project tree and
/// must not be listed in `.agents/.gitignore` (dotagents `isInPlacePluginSource`).
fn is_in_place_plugin_source(source: &str) -> bool {
    let Some(path) = source.strip_prefix("path:") else {
        return false;
    };
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.strip_prefix("./").unwrap_or(&normalized);
    trimmed.starts_with(".agents/plugins/")
}

/// Dotagents `isSameProjectPluginConfig`: in-place plugin sources, or a
/// local `path:` whose resolved plugin directory sits under this project's
/// `.agents/plugins/` (including `path:.` with an optional `path` field).
fn is_same_project_plugin_config(
    fs: &dyn crate::ports::ScopeFs,
    project_root: Option<&Path>,
    name: &str,
    source: &str,
    plugin_path: Option<&str>,
) -> bool {
    if is_in_place_plugin_source(source) {
        return true;
    }
    let Some(project_root) = project_root else {
        return false;
    };
    let Some(rel) = source.strip_prefix("path:") else {
        return false;
    };
    let normalized = rel.replace('\\', "/");
    let source_rel = normalized.strip_prefix("./").unwrap_or(&normalized);
    let source_dir = if source_rel.is_empty() || source_rel == "." {
        project_root.to_path_buf()
    } else {
        project_root.join(source_rel)
    };
    let plugin_dir = if let Some(path) = plugin_path {
        source_dir.join(path.replace('\\', "/"))
    } else {
        let dir = source_dir.join(".agents").join("plugins").join(name);
        // Without an explicit `path`, the directory must already exist.
        if fs.symlink_metadata(&dir).is_err() {
            return false;
        }
        dir
    };
    let plugins_dir = project_root.join(".agents").join("plugins");
    path_is_under(&plugin_dir, &source_dir) && path_is_under(&plugin_dir, &plugins_dir)
}

/// Whether `child` resolves under `parent` (or is `parent` itself).
fn path_is_under(child: &Path, parent: &Path) -> bool {
    let Ok(rel) = child.strip_prefix(parent) else {
        return false;
    };
    !rel.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Dotagents refuses a lock whose skill rows fail its schema. Match that so
/// a dry run does not report success for a lock `remove` would reject.
fn ensure_lock_loadable(
    fs: &dyn crate::ports::ScopeFs,
    plan: &DotagentsPark,
) -> Result<(), CoreError> {
    let Some(text) = read_text(fs, &plan.lock)? else {
        return Ok(());
    };
    let lock = parse(&plan.lock, &text)?;
    let Some(skills) = lock.get("skills").and_then(toml_edit::Item::as_table) else {
        return Ok(());
    };
    for (name, item) in skills {
        let Some(row) = item.as_table() else {
            continue;
        };
        let Some(source) = row.get("source").and_then(|v| v.as_str()) else {
            return Err(CoreError::new(
                ErrorCode::Io,
                format!(
                    "agents.lock skill {name} has no source, so dotagents remove would refuse it"
                ),
            )
            .at(&plan.lock));
        };
        if source.starts_with("path:") {
            if row.get("resolved_url").is_some() {
                return Err(CoreError::new(
                    ErrorCode::Io,
                    format!(
                        "agents.lock skill {name} is a local path with resolved_url, so dotagents remove would refuse it"
                    ),
                )
                .at(&plan.lock));
            }
            if let Some(path) = row.get("resolved_path").and_then(|v| v.as_str()) {
                if !is_normalized_relative_lock_path(path) {
                    return Err(CoreError::new(
                        ErrorCode::Io,
                        format!(
                            "agents.lock skill {name} has an invalid resolved_path, so dotagents remove would refuse it"
                        ),
                    )
                    .at(&plan.lock));
                }
            }
            continue;
        }
        let has_url = row
            .get("resolved_url")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        if !has_url {
            return Err(CoreError::new(
                ErrorCode::Io,
                format!(
                    "agents.lock skill {name} needs resolved_url, so dotagents remove would refuse it"
                ),
            )
            .at(&plan.lock));
        }
        let resolved_path = row.get("resolved_path").and_then(|v| v.as_str());
        if is_well_known_lock_source(source) {
            if resolved_path.is_some() {
                return Err(CoreError::new(
                    ErrorCode::Io,
                    format!(
                        "agents.lock skill {name} is well-known and must not have resolved_path, so dotagents remove would refuse it"
                    ),
                )
                .at(&plan.lock));
            }
            continue;
        }
        match resolved_path {
            Some(path) if is_normalized_relative_lock_path(path) => {}
            Some(_) => {
                return Err(CoreError::new(
                    ErrorCode::Io,
                    format!(
                        "agents.lock skill {name} needs a normalized relative resolved_path, so dotagents remove would refuse it"
                    ),
                )
                .at(&plan.lock));
            }
            None => {
                return Err(CoreError::new(
                    ErrorCode::Io,
                    format!(
                        "agents.lock skill {name} needs resolved_path, so dotagents remove would refuse it"
                    ),
                )
                .at(&plan.lock));
            }
        }
    }
    Ok(())
}

/// HTTPS sources that are not GitHub/GitLab repository URLs are well-known
/// in dotagents-lib's `parseSource` (including `gist.github.com`); their
/// lock rows must not carry `resolved_path`.
fn is_well_known_lock_source(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    if !lower.starts_with("https://") {
        return false;
    }
    !is_github_or_gitlab_https_repo(&lower)
}

/// Match dotagents-lib's GitHub/GitLab HTTPS repository URL shapes (not
/// gist, raw, or pages hosts that merely contain the hostname substring).
/// GitLab owners may include nested groups (`group/subgroup/repo`).
fn is_github_or_gitlab_https_repo(lower_https: &str) -> bool {
    let without_ref = lower_https.split('@').next().unwrap_or(lower_https);
    if let Some(rest) = without_ref.strip_prefix("https://github.com/") {
        return hosted_repo_parts(rest, /*allow_nested_owner=*/ false).is_some();
    }
    if let Some(rest) = without_ref.strip_prefix("https://gitlab.com/") {
        return hosted_repo_parts(rest, /*allow_nested_owner=*/ true).is_some();
    }
    false
}

fn hosted_repo_parts(rest: &str, allow_nested_owner: bool) -> Option<()> {
    let path = rest.strip_suffix('/').unwrap_or(rest);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    if !allow_nested_owner && parts.len() != 2 {
        return None;
    }
    let repo = *parts.last()?;
    let owner = parts[..parts.len() - 1].join("/");
    let owner_ok = owner
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    let repo_ok = repo
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    (owner_ok && repo_ok).then_some(())
}

/// Dotagents' `resolved_path` schema: non-empty, relative, already
/// POSIX-normalized (`path.posix.normalize(path) === path`), and not a
/// `..` escape. `"."` and a trailing slash (e.g. `skills/alpha/`) are
/// valid when Node's POSIX normalize keeps them unchanged.
fn is_normalized_relative_lock_path(path: &str) -> bool {
    if path.is_empty() || path == ".." || path.starts_with("../") {
        return false;
    }
    if path.starts_with('/') || path.contains('\\') {
        return false;
    }
    // Drive-letter absolute or relative Windows roots (`C:\...`, `C:foo`).
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    posix_normalize(path) == path
}

/// Node `path.posix.normalize` for the lock-schema refine. Absolute paths
/// are rejected before this runs; only relative forms are compared.
fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let keep_trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.is_empty() || parts.last() == Some(&"..") {
                    parts.push("..");
                } else {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = parts.join("/");
    if out.is_empty() {
        out = ".".to_string();
    }
    if keep_trailing {
        // Node keeps `posix.normalize("./") === "./"` and other trailing slashes.
        out.push('/');
    }
    out
}

/// Whether `dotagents install` would no longer install the skill from `doc`.
fn is_removed(doc: &toml_edit::DocumentMut, plan: &DotagentsPark, skill: &SkillName) -> bool {
    let supplied = plan
        .locked
        .as_ref()
        .is_some_and(|locked| rows(doc).any(|row| wildcard_contains(row, &skill.0, locked)));
    !lists_explicitly(doc, &skill.0) && !supplied
}

fn verify_removed(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    plan: &DotagentsPark,
    skill: &SkillName,
) -> Result<(), CoreError> {
    let text = read_text(rt.ports.fs.as_ref(), &plan.config)?.unwrap_or_default();
    let doc = parse(&plan.config, &text)?;
    if is_removed(&doc, plan, skill) {
        return Ok(());
    }
    if !lists_explicitly(&doc, &skill.0)
        && exclude_where_supplied(rt, guard, plan, skill, doc, text.contains("\r\n"))?
    {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::Io,
        format!(
            "dotagents ran but agents.toml still lists {}, so the next `dotagents install` would bring the copy back",
            skill.0
        ),
    )
    .at(&plan.config))
}

/// `dotagents remove` does not always leave the skill unlisted:
/// - the skill had its own entry and a `*` entry from the same source, and
///   `remove` drops only the own entry, so `install` brings the skill back
///   through the `*` entry;
/// - its `exclude` list spans several lines, or the file has CRLF line ends,
///   and dotagents' line-based edit changes nothing;
/// - dotagents excluded the first `*` entry of that source, which is not the
///   one that supplies the skill (a different `path`).
///
/// Adds the name to the `exclude` of every `*` entry that still supplies the
/// skill, and drops the lock row if dotagents left it. Writes nothing and
/// returns `false` when that would not unlist the skill.
fn exclude_where_supplied(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    plan: &DotagentsPark,
    skill: &SkillName,
    mut doc: toml_edit::DocumentMut,
    crlf: bool,
) -> Result<bool, CoreError> {
    let Some(locked) = &plan.locked else {
        return Ok(false);
    };
    let supplying: Vec<usize> = rows(&doc)
        .enumerate()
        .filter(|(_, row)| wildcard_contains(row, &skill.0, locked))
        .map(|(index, _)| index)
        .collect();
    if let Some(list) = doc
        .get_mut("skills")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
    {
        for (index, row) in list.iter_mut().enumerate() {
            if supplying.contains(&index) {
                add_exclude(row, &skill.0);
            }
        }
    }
    if !is_removed(&doc, plan, skill) {
        return Ok(false);
    }
    write_text(
        rt,
        guard,
        &plan.config,
        &render_checked(&plan.config, &doc, crlf)?,
    )?;
    drop_lock_entry(rt, guard, plan, skill)?;
    Ok(true)
}

fn drop_lock_entry(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    plan: &DotagentsPark,
    skill: &SkillName,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let Some(text) = read_text(fs, &plan.lock)? else {
        return Ok(());
    };
    let mut doc = parse(&plan.lock, &text)?;
    let removed = doc
        .get_mut("skills")
        .and_then(toml_edit::Item::as_table_mut)
        .and_then(|skills| skills.remove(&skill.0))
        .is_some();
    if removed {
        let rendered = render_checked(&plan.lock, &doc, text.contains("\r\n"))?;
        if fs.is_dry_run() {
            write_dotagents_text(rt, guard, &plan.lock, &rendered)?;
        } else {
            write_text(rt, guard, &plan.lock, &rendered)?;
        }
    }
    Ok(())
}

impl DotagentsPark {
    /// The folder `dotagents remove` deletes for `skill`, when one exists.
    /// Taken from the scope, not from `.gitignore`: that file may be a link
    /// into another folder.
    pub(crate) fn live_folder(
        rt: &Runtime,
        scope: &RootScope,
        skill: &SkillName,
    ) -> Option<PathBuf> {
        let dir = manifest_dir(rt, scope);
        let agents = match scope {
            RootScope::Global => dir,
            RootScope::Project(_) => dir.join(".agents"),
        };
        let folder = agents.join("skills").join(&skill.0);
        rt.ports.fs.symlink_metadata(&folder).ok().map(|_| folder)
    }
}

/// Writes `agents.toml` and `agents.lock` back as `plan_park` read them.
pub(crate) fn restore_originals(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    plan: &DotagentsPark,
) -> Result<(), CoreError> {
    restore_files(rt, guard, &plan.originals)
}

/// Writes every snapshot back and reports the first failure after trying all.
pub(crate) fn restore_files(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    files: &[FileSnapshot],
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let mut first_error = None;
    for file in files {
        let result =
            crate::ports::confine_write_through(&rt.scope, fs, &file.path).and_then(|scoped| {
                match &file.text {
                    Some(text) => fs.write_atomic(guard, &scoped, text.as_bytes()),
                    None => fs.remove_file(guard, &scoped),
                }
                .map_err(|e| CoreError::io(&file.path, e))
            });
        if let Err(e) = result {
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// `doc` as text. `toml_edit` drops the `\r` of every line break on parse
/// except inside multi-line strings, so a file that had CRLF line endings gets
/// them back on each `\n` that has none.
fn render(doc: &toml_edit::DocumentMut, crlf: bool) -> String {
    let text = doc.to_string();
    if !crlf {
        return text;
    }
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut previous = '\0';
    for c in text.chars() {
        if c == '\n' && previous != '\r' {
            out.push('\r');
        }
        out.push(c);
        previous = c;
    }
    out
}

/// [`render`], refusing text that no longer parses: an edit that breaks the
/// file must fail the operation, not be written.
fn render_checked(
    path: &Path,
    doc: &toml_edit::DocumentMut,
    crlf: bool,
) -> Result<String, CoreError> {
    let text = render(doc, crlf);
    parse(path, &text).map_err(|e| {
        CoreError::new(
            ErrorCode::Io,
            format!(
                "the edited file would not be valid TOML, so nothing was written: {}",
                e.message
            ),
        )
        .at(path)
    })?;
    Ok(text)
}

fn write_text(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    path: &Path,
    text: &str,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let scoped = crate::ports::confine_write_through(&rt.scope, fs, path)?;
    fs.write_atomic(guard, &scoped, text.as_bytes())
        .map_err(|e| CoreError::io(path, e))
}

/// `comment` in front of `text`, with a line break between them unless `text`
/// already starts with one (after optional spaces): a comment runs to the end
/// of its line and must not swallow the next item or the closing bracket.
fn comment_before(comment: &str, text: &str) -> String {
    if comment.trim().is_empty()
        || text
            .trim_start_matches([' ', '\t'])
            .starts_with(['\n', '\r'])
    {
        format!("{comment}{text}")
    } else {
        format!("{comment}\n{text}")
    }
}

/// Takes `name` out of `exclude`, undoing [`add_exclude`]: the comment that
/// `add_exclude` moved into the item's prefix goes back to where it was, and
/// when the item was the last of a list with no trailing comma its line break
/// goes back to the new last item. Reports whether the name was there.
fn lift_exclude(exclude: &mut toml_edit::Array, name: &str) -> bool {
    let mut lifted = false;
    loop {
        let found = exclude.iter().position(|item| item.as_str() == Some(name));
        let Some(index) = found else {
            break;
        };
        lifted = true;
        let raw = |text: Option<&toml_edit::RawString>| {
            text.and_then(toml_edit::RawString::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let (prefix, suffix) = exclude
            .get(index)
            .map(|item| (raw(item.decor().prefix()), raw(item.decor().suffix())))
            .unwrap_or_default();
        exclude.remove(index);
        let Some((comment, _)) = prefix.split_once('\n') else {
            continue;
        };
        if let Some(next) = exclude.get_mut(index) {
            let next_prefix = raw(next.decor().prefix());
            next.decor_mut()
                .set_prefix(comment_before(comment, &next_prefix));
        } else if exclude.trailing_comma() {
            let trailing = exclude.trailing().as_str().unwrap_or_default().to_string();
            exclude.set_trailing(comment_before(comment, &trailing));
        } else if let Some(last) = exclude.len().checked_sub(1) {
            if let Some(item) = exclude.get_mut(last) {
                item.decor_mut()
                    .set_suffix(comment_before(comment, &suffix));
            }
        }
    }
    lifted
}

/// `skill` listed again in `doc`: the recorded `[[skills]]` entry added back,
/// and the name lifted from the `exclude` of the recorded wildcard
/// entries. Reports whether anything changed.
fn with_skill_back(
    doc: &mut toml_edit::DocumentMut,
    skill: &SkillName,
    entry: Option<&str>,
    wildcards: &[WildcardRef],
) -> Result<bool, CoreError> {
    let mut changed = false;
    if let Some(entry) = entry {
        if !lists_explicitly(doc, &skill.0) {
            let table = parse(Path::new("agents.toml"), entry)
                .map_err(|e| {
                    CoreError::new(
                        ErrorCode::Io,
                        format!("the recorded agents.toml entry is not valid: {}", e.message),
                    )
                })?
                .as_table()
                .clone();
            if doc.get("skills").is_none() {
                doc["skills"] = toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new());
            }
            if let Some(list) = doc
                .get_mut("skills")
                .and_then(toml_edit::Item::as_array_of_tables_mut)
            {
                list.push(table);
                changed = true;
            }
        }
    }
    if let Some(list) = doc
        .get_mut("skills")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
    {
        for row in list.iter_mut() {
            if !is_recorded(row, wildcards) {
                continue;
            }
            let Some(exclude) = row
                .get_mut("exclude")
                .and_then(toml_edit::Item::as_array_mut)
            else {
                continue;
            };
            if lift_exclude(exclude, &skill.0) {
                changed = true;
                if exclude.is_empty() && !had_exclude(row, wildcards) {
                    row.remove("exclude");
                }
            }
        }
    }
    Ok(changed)
}

/// Whether `dotagents install` would install `skill` from `doc`: an entry of
/// that name, or a recorded wildcard entry that supplies it and does not
/// exclude it.
fn listed_again(
    doc: &toml_edit::DocumentMut,
    skill: &SkillName,
    wildcards: &[WildcardRef],
) -> bool {
    let suppliers: Vec<WildcardRef> = wildcards.iter().filter(|w| w.supplies).cloned().collect();
    lists_explicitly(doc, &skill.0)
        || rows(doc).any(|row| is_recorded(row, &suppliers) && !excludes(row, &skill.0))
}

/// The `agents.lock` text with the skill's table back, or `None` when it is
/// there already.
fn with_lock_entry(
    path: &Path,
    text: &str,
    skill: &SkillName,
    lock_entry: &str,
) -> Result<Option<String>, CoreError> {
    let mut doc = parse(path, text)?;
    if lock_table_text(&doc, &skill.0).is_some() {
        return Ok(None);
    }
    let table = parse(path, lock_entry)?.as_table().clone();
    if doc.get("skills").is_none() {
        let mut skills = toml_edit::Table::new();
        skills.set_implicit(true);
        doc["skills"] = toml_edit::Item::Table(skills);
    }
    let Some(skills) = doc
        .get_mut("skills")
        .and_then(toml_edit::Item::as_table_mut)
    else {
        return Ok(None);
    };
    if skills.is_empty() {
        skills.set_implicit(true);
    }
    skills.insert(&skill.0, toml_edit::Item::Table(table));
    render_checked(path, &doc, text.contains("\r\n")).map(Some)
}

/// Lists `skill` again in `agents.toml`, `agents.lock` and `.gitignore`. It
/// runs before the folder moves back, so a failure here leaves the copy
/// parked and the turn-on can be tried again. `originals` are the files as
/// the park backed them up. Returns what it changed, for [`restore_files`]
/// if the move then fails; on an error it has already written back its own
/// edits.
pub(crate) fn turn_on(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    recorded: &RecordedDotagents,
    originals: &[FileSnapshot],
    skill: &SkillName,
) -> Result<Vec<FileSnapshot>, CoreError> {
    let mut changed = Vec::new();
    match turn_on_files(rt, guard, recorded, originals, skill, &mut changed) {
        Ok(()) => Ok(changed),
        Err(e) => {
            let _ = restore_files(rt, guard, &changed);
            Err(e)
        }
    }
}

/// The backed-up text of `path` when the file still holds exactly what the
/// park left (`post_park` is its recorded hash): nothing else touched it, so
/// the original goes back wholesale.
fn untouched_original<'a>(
    current: Option<&str>,
    post_park: Option<&str>,
    path: &Path,
    originals: &'a [FileSnapshot],
) -> Option<&'a str> {
    if content_hash(current) != post_park? {
        return None;
    }
    originals
        .iter()
        .find(|file| file.path == path)
        .and_then(|file| file.text.as_deref())
}

/// Writes `text` over `path` unless it is there already, noting what the
/// file held so a later failure can put it back.
fn write_back(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    path: &Path,
    current: Option<String>,
    text: &str,
    changed: &mut Vec<FileSnapshot>,
) -> Result<(), CoreError> {
    if current.as_deref() == Some(text) {
        return Ok(());
    }
    write_text(rt, guard, path, text)?;
    changed.push(FileSnapshot {
        path: path.to_path_buf(),
        text: current,
    });
    Ok(())
}

fn turn_on_files(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    recorded: &RecordedDotagents,
    originals: &[FileSnapshot],
    skill: &SkillName,
    changed: &mut Vec<FileSnapshot>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let after = recorded.after.as_ref();
    // Worked out before any file is written, so a merge that cannot be done
    // fails with agents.toml and agents.lock untouched.
    let ignore_input = recorded
        .gitignore
        .as_ref()
        .map(|path| read_text(fs, path))
        .transpose()?
        .flatten();
    let ignore_merge = planned_ignore_merge(recorded, originals, skill, ignore_input.clone())?;
    if let Some(current) = read_text(fs, &recorded.config)? {
        let wholesale = untouched_original(
            Some(&current),
            after.map(|a| a.config.as_str()),
            &recorded.config,
            originals,
        );
        if let Some(original) = wholesale {
            write_back(
                rt,
                guard,
                &recorded.config,
                Some(current),
                original,
                changed,
            )?;
        } else {
            let mut doc = parse(&recorded.config, &current)?;
            let edited = with_skill_back(
                &mut doc,
                skill,
                recorded.entry.as_deref(),
                &recorded.wildcards,
            )?;
            let has_record = recorded.entry.is_some() || !recorded.wildcards.is_empty();
            // Nothing is written yet: a turn-on that would not make dotagents
            // manage the skill again must leave the copy parked and the files alone.
            if has_record && !listed_again(&doc, skill, &recorded.wildcards) {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "agents.toml no longer has an entry that supplies {}, so dotagents would not manage it after turn-on. Add its entry back to agents.toml, then turn it on.",
                        skill.0
                    ),
                )
                .at(&recorded.config));
            }
            if edited {
                let rendered = render_checked(&recorded.config, &doc, current.contains("\r\n"))?;
                write_text(rt, guard, &recorded.config, &rendered)?;
                changed.push(FileSnapshot {
                    path: recorded.config.clone(),
                    text: Some(current),
                });
            }
        }
    }
    // A missing `agents.lock` stays missing: a file without `version = 1`
    // breaks every dotagents command, and dotagents writes its own.
    if let Some(lock) = &recorded.lock {
        if let Some(current) = read_text(fs, lock)? {
            let wholesale = untouched_original(
                Some(&current),
                after.map(|a| a.lock.as_str()),
                lock,
                originals,
            );
            if let Some(original) = wholesale {
                write_back(rt, guard, lock, Some(current), original, changed)?;
            } else if let Some(lock_entry) = &recorded.lock_entry {
                if let Some(text) = with_lock_entry(lock, &current, skill, lock_entry)? {
                    write_text(rt, guard, lock, &text)?;
                    changed.push(FileSnapshot {
                        path: lock.clone(),
                        text: Some(current),
                    });
                }
            }
        }
    }
    // The park backs `.gitignore` up only when it exists, so a row without
    // that backup leaves the file alone.
    if let Some(gitignore) = &recorded.gitignore {
        let current = read_text(fs, gitignore)?;
        let wholesale = untouched_original(
            current.as_deref(),
            after.map(|a| a.gitignore.as_str()),
            gitignore,
            originals,
        );
        if let Some(original) = wholesale {
            write_back(rt, guard, gitignore, current, original, changed)?;
        } else {
            let merge = if current == ignore_input {
                ignore_merge
            } else {
                planned_ignore_merge(recorded, originals, skill, current)?
            };
            if let Some((text, before)) = merge {
                write_text(rt, guard, gitignore, &text)?;
                changed.push(FileSnapshot {
                    path: gitignore.clone(),
                    text: Some(before),
                });
            }
        }
    }
    Ok(())
}

/// The merged ignore file and the text it replaces, when turn-on has to merge
/// the skill's lines back into a file that changed since the park. `None`
/// when the file goes back wholesale or already has every line.
fn planned_ignore_merge(
    recorded: &RecordedDotagents,
    originals: &[FileSnapshot],
    skill: &SkillName,
    current: Option<String>,
) -> Result<Option<(String, String)>, CoreError> {
    let Some(gitignore) = &recorded.gitignore else {
        return Ok(None);
    };
    let wholesale = untouched_original(
        current.as_deref(),
        recorded.after.as_ref().map(|a| a.gitignore.as_str()),
        gitignore,
        originals,
    );
    let original = originals
        .iter()
        .find(|file| &file.path == gitignore)
        .and_then(|file| file.text.as_deref());
    let (None, Some(current), Some(original)) = (wholesale, current, original) else {
        return Ok(None);
    };
    let own = [
        format!("/skills/{}", skill.0),
        format!("/skills/{}/", skill.0),
    ];
    let merged = with_lines_restored(original, &current, &own).map_err(|lines| {
        CoreError::new(
            ErrorCode::DriftConflict,
            format!(
                "the ignore file changed too much to merge safely; put these lines back by hand: {}",
                lines.join(", ")
            ),
        )
        .at(gitignore)
    })?;
    Ok(merged.map(|text| (text, current)))
}

/// The most cells the line alignment may use, about 16 MiB of table.
const IGNORE_ALIGN_CELL_CAP: usize = 4_000_000;

/// `current` with each of `own` that `original` had, and `current` lacks,
/// back at its place in `original`; `None` when nothing is missing. The
/// backup's other lines are aligned with `current` by longest common
/// subsequence, so a line that repeats is matched by order, not by text. A
/// restored line goes right after the current line aligned to its nearest
/// earlier backup line, else right before the one aligned to its nearest
/// later line, else at the end. Git takes the last rule that matches, so a
/// line put after a negation would change what is ignored. `Err` carries the
/// missing lines when alignment is too big or adjacent rule anchors have changed.
fn with_lines_restored(
    original: &str,
    current: &str,
    own: &[String],
) -> Result<Option<String>, Vec<String>> {
    let kept: Vec<&str> = current.lines().collect();
    let mut present: Vec<usize> = own
        .iter()
        .map(|line| kept.iter().filter(|k| k.trim_end() == line).count())
        .collect();
    let mut stay: Vec<&str> = Vec::new();
    // Each missing line with the count of surviving backup lines before it.
    let mut missing: Vec<(usize, &str)> = Vec::new();
    for line in original.lines().map(str::trim_end) {
        match own.iter().position(|o| o == line) {
            Some(i) if present[i] > 0 => present[i] -= 1,
            Some(_) => missing.push((stay.len(), line)),
            None => stay.push(line),
        }
    }
    if missing.is_empty() {
        return Ok(None);
    }
    let Some(align) = align_lines(&stay, &kept) else {
        return Err(missing
            .iter()
            .map(|(_, line)| (*line).to_string())
            .collect());
    };
    let mut inserts: Vec<(usize, usize, &str)> = missing
        .iter()
        .enumerate()
        .map(|(order, (k, line))| {
            let at = align[..*k]
                .iter()
                .rev()
                .find_map(|j| *j)
                .map(|j| j + 1)
                .or_else(|| align[*k..].iter().find_map(|j| *j))
                .unwrap_or(kept.len());
            (at, order, *line)
        })
        .collect();
    let is_rule = |line: &&str| {
        let line = line.trim_end();
        !line.is_empty() && !line.starts_with('#')
    };
    for ((k, _), (at, _, _)) in missing.iter().zip(&inserts) {
        let before = stay[..*k].iter().rposition(is_rule);
        let after = stay[*k..].iter().position(is_rule).map(|i| i + k);
        let current_before = kept[..*at].iter().rposition(is_rule);
        let current_after = kept[*at..].iter().position(is_rule).map(|i| i + at);
        let before_anchor = before.and_then(|i| align[i]);
        let after_anchor = after.and_then(|i| align[i]);
        if ((before.is_some() || after.is_some())
            && before_anchor.is_none()
            && after_anchor.is_none())
            || before_anchor != current_before
            || after_anchor != current_after
        {
            return Err(missing
                .iter()
                .map(|(_, line)| (*line).to_string())
                .collect());
        }
    }
    inserts.sort_unstable();
    let mut out: Vec<&str> = Vec::with_capacity(kept.len() + inserts.len());
    let mut pending = inserts.into_iter().peekable();
    for (i, line) in kept.iter().enumerate() {
        while let Some((_, _, restored)) = pending.next_if(|(at, _, _)| *at == i) {
            out.push(restored);
        }
        out.push(line);
    }
    out.extend(pending.map(|(_, _, restored)| restored));
    Ok(Some(format!("{}\n", out.join("\n"))))
}

/// For each line of `a`, the index of the line of `b` it is aligned with
/// (trailing whitespace ignored), by longest common subsequence. The common
/// start and end are matched first, so the table covers only what differs;
/// `None` when even that is over [`IGNORE_ALIGN_CELL_CAP`].
fn align_lines(backup: &[&str], current: &[&str]) -> Option<Vec<Option<usize>>> {
    let same = |old: &str, new: &str| old == new.trim_end();
    let mut align = vec![None; backup.len()];
    let limit = backup.len().min(current.len());
    let start = (0..limit)
        .take_while(|&k| same(backup[k], current[k]))
        .count();
    let end = (0..limit - start)
        .take_while(|&k| same(backup[backup.len() - 1 - k], current[current.len() - 1 - k]))
        .count();
    for (k, slot) in align.iter_mut().enumerate().take(start) {
        *slot = Some(k);
    }
    for k in 0..end {
        align[backup.len() - 1 - k] = Some(current.len() - 1 - k);
    }
    let old = &backup[start..backup.len() - end];
    let new = &current[start..current.len() - end];
    let (rows, cols) = (old.len(), new.len());
    if rows == 0 || cols == 0 {
        return Some(align);
    }
    if (rows + 1).checked_mul(cols + 1)? > IGNORE_ALIGN_CELL_CAP {
        return None;
    }
    // lcs[r * (cols + 1) + c]: common subsequence length of old[r..], new[c..].
    let at = |r: usize, c: usize| r * (cols + 1) + c;
    let mut lcs = vec![0u32; (rows + 1) * (cols + 1)];
    for r in (0..rows).rev() {
        for c in (0..cols).rev() {
            lcs[at(r, c)] = if same(old[r], new[c]) {
                lcs[at(r + 1, c + 1)] + 1
            } else {
                lcs[at(r + 1, c)].max(lcs[at(r, c + 1)])
            };
        }
    }
    let (mut r, mut c) = (0, 0);
    while r < rows && c < cols {
        if same(old[r], new[c]) {
            align[start + r] = Some(start + c);
            r += 1;
            c += 1;
        } else if lcs[at(r + 1, c)] >= lcs[at(r, c + 1)] {
            r += 1;
        } else {
            c += 1;
        }
    }
    Some(align)
}

/// The files a park backed up, read back from its backup folder, for
/// [`turn_on`]. Empty when the row has no backup or it cannot be read; the
/// turn-on then edits the files.
pub(crate) fn backed_up_files(
    store: &dyn crate::ports::HistoryStore,
    backup_dir: Option<&str>,
) -> Vec<FileSnapshot> {
    let Some(backup_dir) = backup_dir else {
        return Vec::new();
    };
    let Ok(manifest) = store.read_manifest(backup_dir) else {
        return Vec::new();
    };
    manifest
        .entries
        .into_iter()
        .filter(|entry| !entry.relative.is_empty() && !entry.is_dir)
        .filter_map(|entry| {
            let bytes = store.read_backup_bytes(backup_dir, &entry.relative).ok()?;
            Some(FileSnapshot {
                path: entry.original,
                text: Some(String::from_utf8(bytes).ok()?),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_on_refuses_comment_only_anchor_or_overrides_external_negation() {
        assert!(with_lines_restored(
            "unrelated\n# header\n/skills/foo\n!/skills/foo/\n",
            "unrelated\n!/skills/*/\n# header\n",
            &["/skills/foo".to_string()],
        )
        .is_err());
        assert!(with_lines_restored(
            "# header\n/skills/foo\n!/skills/foo/\n",
            "!/skills/*/\n# header\n",
            &["/skills/foo".to_string()],
        )
        .is_err());
    }

    fn restore_line(original: &str, current: &str, line: &str) -> String {
        with_lines_restored(original, current, &[line.to_string()])
            .unwrap()
            .unwrap_or_else(|| current.to_string())
    }

    fn big_ignore_file(lines: usize) -> String {
        let others: Vec<String> = (0..lines).map(|i| format!("/skills/other-{i}")).collect();
        format!("/skills/foo\n{}\n", others.join("\n"))
    }

    /// Flow: a 50k-line ignore file with a small edit in the middle. Expectation:
    /// the common start and end are trimmed, so the line still merges back.
    /// Failure: the alignment allocates a table over the whole file.
    #[test]
    fn a_large_ignore_file_with_a_small_edit_still_merges() {
        let original = big_ignore_file(50_000);
        let edited: Vec<&str> = original
            .lines()
            .skip(1)
            .map(|l| {
                if l == "/skills/other-25000" {
                    "# edited"
                } else {
                    l
                }
            })
            .collect();
        let current = edited.join("\n") + "\n";
        let merged = restore_line(&original, &current, "/skills/foo");
        assert!(merged.starts_with("/skills/foo\n/skills/other-0\n"));
        assert!(merged.contains("# edited\n"));
    }

    /// Flow: a 50k-line ignore file where most lines differ from the backup.
    /// Expectation: the merge is refused and names the missing line. Failure:
    /// a table of billions of cells is allocated.
    #[test]
    fn a_large_ignore_file_changed_too_much_is_refused() {
        let original = big_ignore_file(50_000);
        let changed: Vec<String> = (0..50_000).map(|i| format!("# changed {i}")).collect();
        let current = changed.join("\n") + "\n";
        let err =
            with_lines_restored(&original, &current, &["/skills/foo".to_string()]).unwrap_err();
        assert_eq!(err, ["/skills/foo"]);
    }

    /// Flow: the backup has the skill's rule twice, around a negation. Expectation:
    /// both come back at their own places. Failure: only the first returns and the
    /// folder shows up in git.
    #[test]
    fn every_removed_copy_of_the_rule_comes_back() {
        let original = "/skills/foo\n!/skills/foo/\n/skills/foo\n";
        let current = "!/skills/foo/\n# mine\n";
        assert_eq!(
            with_lines_restored(original, current, &["/skills/foo".to_string()])
                .unwrap()
                .unwrap(),
            "/skills/foo\n!/skills/foo/\n/skills/foo\n# mine\n"
        );
        let half = "/skills/foo\n!/skills/foo/\n# mine\n";
        assert_eq!(
            restore_line(original, half, "/skills/foo"),
            "/skills/foo\n!/skills/foo/\n/skills/foo\n# mine\n"
        );
    }

    /// Flow: the backup has `/skills/foo` then `!/skills/foo/`, and the file
    /// has since gained a comment. Expectation: the restored line lands before
    /// the negation. Failure: it is appended after it, so git ignores a folder
    /// that used to be visible.
    #[test]
    fn a_restored_ignore_line_goes_back_before_the_line_that_followed_it() {
        let original = "# top\n/skills/foo\n!/skills/foo/\n";
        let current = "# top\n!/skills/foo/\n# mine\n";
        assert_eq!(
            restore_line(original, current, "/skills/foo"),
            "# top\n/skills/foo\n!/skills/foo/\n# mine\n"
        );
        assert_eq!(
            restore_line("# top\n/skills/foo\n", "# top\n# mine\n", "/skills/foo"),
            "# top\n/skills/foo\n# mine\n"
        );
        assert_eq!(
            restore_line(
                "# group\n!/skills/foo/\n/skills/foo\n# group\n",
                "# group\n!/skills/foo/\n# group\n# mine\n",
                "/skills/foo"
            ),
            "# group\n!/skills/foo/\n/skills/foo\n# group\n# mine\n"
        );
        assert_eq!(
            restore_line("/skills/foo\n", "# mine", "/skills/foo"),
            "# mine\n/skills/foo\n"
        );
    }

    /// Flow: another tool swaps two unrelated negation rules while dotagents
    /// removes a skill's line. Expectation: the shapes differ, so no
    /// after-hashes are recorded. Failure: a sorted comparison hides the swap
    /// and turn-on restores the old file over it.
    #[test]
    fn a_reordered_ignore_file_is_not_only_the_skills_own_line_gone() {
        let before = "/skills/bar\n!/skills/bar\n/skills/foo\n";
        let swapped = "!/skills/bar\n/skills/bar\n";
        let kept = "/skills/bar\n!/skills/bar\n";
        let shape = |text: &str| Some(ignore_shape(text, "foo"));
        assert!(!removed_only(Some(before), Some(swapped), shape));
        assert!(removed_only(Some(before), Some(kept), shape));
    }

    /// Flow: a source in `agents.toml` and the same source in `agents.lock`
    /// are written in different shapes. Expectation: they match exactly when
    /// dotagents-lib's `normalizeSource` makes them equal. Failure: a `*`
    /// entry is not found for its skill, or a different source is taken for it.
    #[test]
    fn sources_match_as_dotagents_normalizes_them() {
        let same = [
            ("owner/repo", "https://github.com/owner/repo"),
            ("owner/repo", "https://github.com/owner/repo.git"),
            ("owner/repo", "http://github.com/owner/repo/"),
            ("owner/repo", "https://github.com/owner/repo@v1"),
            ("owner/repo", "git@github.com:owner/repo.git"),
            ("owner/repo", "owner/repo@abc123"),
            ("owner/repo", "@owner/repo"),
            ("group/sub/repo", "https://gitlab.com/group/sub/repo.git"),
            ("https://x.dev/a", "https://X.dev/a/"),
        ];
        for (a, b) in same {
            assert!(sources_match(a, b), "{a} should match {b}");
        }
        let different = [
            ("owner/repo", "github:owner/repo"),
            ("owner/repo", "ssh://git@github.com/owner/repo"),
            ("owner/repo", "https://www.github.com/owner/repo"),
            ("owner/repo", "owner/other"),
            ("owner/repo", "https://GitHub.com/owner/repo"),
            ("owner/repo", "HTTPS://github.com/owner/repo"),
            ("owner/repo", "git@GitHub.com:owner/repo"),
            ("owner/repo", "git@github.com:owner/repo/"),
            ("group/sub/repo", "git@gitlab.com:group/sub/repo/"),
            ("git:https://x.dev/r.git", "https://x.dev/r"),
            ("path:../skills", "../skills"),
            ("owner/repo", "owner/repo/nested"),
        ];
        for (a, b) in different {
            assert!(!sources_match(a, b), "{a} should not match {b}");
        }
    }

    /// Flow: a CRLF file with a `"""` value is edited and written back.
    /// Expectation: every line break is CRLF once, also inside the string, and
    /// the text still parses. Failure: `\r\r\n` makes the file invalid TOML.
    #[test]
    fn render_gives_crlf_back_without_doubling_it() {
        let text = "note = \"\"\"a\r\nb\"\"\"\r\n[[skills]]\r\nname = \"*\"\r\n";
        let doc = table(text);
        let rendered = render(&doc, true);
        assert_eq!(rendered, text);
        assert!(rendered.parse::<toml_edit::DocumentMut>().is_ok());
        assert_eq!(render(&doc, false).contains('\r'), text.contains("a\r\nb"));
    }

    fn table(text: &str) -> toml_edit::DocumentMut {
        text.parse().unwrap()
    }

    /// Flow: a recorded `*` entry is found again after the person rewrote its
    /// `path`. Expectation: paths compare as dotagents compares them
    /// (backslashes, `./`, trailing slash, no path equal to `.`). Failure: a
    /// turn-on skips the entry it must lift the exclude from.
    #[test]
    fn recorded_entries_match_through_path_normalization() {
        let recorded = |path: Option<&str>| {
            vec![WildcardRef {
                source: "owner/repo".to_string(),
                path: path.map(str::to_string),
                supplies: true,
                had_exclude: false,
            }]
        };
        let doc = table(
            "name = \"*\"\nsource = \"https://github.com/owner/repo\"\npath = \"./skills/\"\n",
        );
        assert!(is_recorded(doc.as_table(), &recorded(Some("skills"))));
        assert!(is_recorded(doc.as_table(), &recorded(Some("skills\\"))));
        assert!(!is_recorded(doc.as_table(), &recorded(Some("other"))));
        assert!(!is_recorded(doc.as_table(), &recorded(None)));
        let doc = table("name = \"*\"\nsource = \"owner/repo\"\n");
        assert!(is_recorded(doc.as_table(), &recorded(Some("."))));
        assert!(is_recorded(doc.as_table(), &recorded(None)));
    }
}

#[cfg(test)]
#[path = "ops_park_dotagents_exclude_properties.rs"]
mod exclude_properties;
