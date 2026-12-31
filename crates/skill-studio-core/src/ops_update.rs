//! `ops::update`: refreshes one already-installed skill in place, by
//! [`InstallMethod::Copy`], `Dotagents`, or `SkillsSh` - the same three
//! methods `ops_install` writes, reusing its lease/journal/registry helpers
//! (`crate::ops_install::{journal_root, ensure_journal_root, scope_root,
//! registry_path, read_registry_document, write_registry_document,
//! method_wire_name, copy_deployment_id}`, all made `pub(crate)` for this
//! module - see that module's own doc for what each one does).
//!
//! Every method takes the per-scope exclusive lease
//! ([`crate::ports::MutationSession::begin`]), records an `update` journal
//! row - a backup of the *existing* destination (never "absent", unlike
//! install's: `update` only ever runs over a deployment already on disk) and
//! the `restore_backup` inverse that undoes it - before the first byte
//! moves. See `docs/flows.md` for operation guarantees.
//!
//! `Copy` re-stages fresh `req.files` beside the destination and swaps them
//! in through [`crate::fsops::swap`], which - since a folder already sits at
//! `final_name` this time - takes its own "exchange, then move the old one
//! into `quarantine_dir`" path, so the previous tree lands in
//! [`crate::doctor::QUARANTINE_DIR_NAME`] - the same folder the doctor
//! prune and check sweep, not an update-specific name - rather than being
//! deleted. [`crate::fsops::swap`]'s `quarantine_dir` is confined under the
//! same [`crate::fsops::Root`] as `stage`/`final_name` (see that function's
//! own doc), so it cannot resolve to the desktop's separate
//! `<home>/.agents/skills-trash` without changing that primitive's contract
//! - the brief for this unit named `skills-trash` as the model location, but
//!   this reuses `fsops::swap`'s own quarantine convention instead of
//!   widening the primitive; see the unit's PR body for that deviation.
//!
//! `SkillsSh` re-runs `npx skills update <name>` and `Dotagents` re-runs
//! `npx -y @sentry/dotagents install`, in place over the existing
//! destination - not staged, for the same reason `ops_install`'s own CLI
//! methods are not: redirecting the CLI into a temporary home to force a
//! stage-and-swap would fight its own layout assumptions (see the shared
//! brief's Correction section, and `ops_install`'s module doc). The journal
//! row's backup of the destination, taken before this call, is what stands
//! in for the "old tree" a crash mid-CLI-call would otherwise lose.
//!
//! Both tools write the source's files whole, so the manual or automatic
//! setting a person chose is written into the new files right after
//! ([`crate::invocation_setting`]), before the row is finished: one undo takes
//! back both.
//!
//! `Dotagents` never uses `dotagents add`: in dotagents 3.1.0 `add` looks
//! for plugins before skills and fails on a repo whose marketplace lists
//! `"source": "./"` (upstream getsentry/dotagents#198), and it ignores the
//! entry's `path`. The skill is already declared as a `[[skills]]` entry in
//! the scope's `agents.toml`, so an update sets that entry's `ref` (only
//! when the caller resolved a newer commit) and runs `install`, which
//! fetches whatever the entry now names. The journal row backs up the
//! folder, `agents.toml` and `agents.lock` in one call, so undo puts all
//! three back together. `install` refreshes every declared entry in that
//! scope; entries without a `ref` float to their latest commit on any
//! install - that is dotagents' own rule, not something this op adds.
//!
//! Because dotagents has no targeted update, the row also backs up every other
//! skill, plugin and subagent the install can replace or delete
//! ([`InstallPaths`]), and records each one's post-write fingerprint
//! (`secondary_post`) so undo refuses over a later edit. A folder the install
//! creates is recorded for removal, but not one that it moved there from an
//! agent's own folder. When such a move filled the place of a skill the
//! install deleted, undo refuses until the person moves theirs (`moved_in`).
//! Agent settings that dotagents merges hooks or MCP servers into are outside
//! this list of skill, plugin and subagent installs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::dto::{InstallMethod, UpdateAllItem, UpdateAllOutcome, UpdateOutcome, UpdateRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{fingerprint_path, EventDraft, EventKind, EventStatus};
use crate::files_before::{FilesBefore, Look};
use crate::fsops::{self, Root};
use crate::identity::{EventId, PlanId, RootScope, SkillName, UNIVERSAL_ROOT_RELATIVE};
use crate::invocation_setting::SettingsBeforeUpdate;
use crate::journal::{FsJournal, PlanWriter};
use crate::ops::Operation;
use crate::ops_install;
use crate::ports::{
    ExclusiveGuard, FileKind, MutationSession, OpContext, PlanStatus, Runtime, ScopeFs,
};

/// The `npx` argv `update_via_cli` hands the spawner, and the process cwd to
/// run it in: skills.sh from `skill_lifecycle.rs`'s `skills_sh_update_args`
/// (`npx skills update <name> [--global]`), dotagents as `npx -y
/// @sentry/dotagents [--project] install` - never `add`, see the module doc.
/// Both run with the process cwd set to the project path for a
/// project-scope update (`commands.rs`'s `run_update_skill`:
/// `command.current_dir(project_path)`), the same fix `install`'s own
/// `cli_args_and_cwd` carries for a project-scope install (`skills@1.12.2`
/// has no `--cwd` flag). `skills update` without a scope flag means scope
/// "both", so a project update names `--project` to leave the global copy of
/// the same name alone.
fn update_cli_args_and_cwd(
    method: InstallMethod,
    skills: &[SkillName],
    scope: &RootScope,
) -> (Vec<String>, Option<PathBuf>) {
    let cwd = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.clone()),
    };
    match method {
        InstallMethod::SkillsSh => {
            let mut args = vec![
                crate::skills_cli_agents::SKILLS_CLI_PACKAGE.to_string(),
                "update".to_string(),
            ];
            args.extend(skills.iter().map(|skill| skill.0.clone()));
            args.push(
                match scope {
                    RootScope::Global => "--global",
                    RootScope::Project(_) => "--project",
                }
                .to_string(),
            );
            (args, cwd)
        }
        InstallMethod::Dotagents => {
            let mut args = vec!["-y".to_string(), "@sentry/dotagents".to_string()];
            if matches!(scope, RootScope::Project(_)) {
                args.push("--project".to_string());
            }
            args.push("install".to_string());
            (args, cwd)
        }
        InstallMethod::Copy => (Vec::new(), None),
    }
}

/// The inverse key for the shared folders that hold a skill dotagents moved
/// there from an agent's own folder.
const MOVED_IN: &str = "moved_in";

/// What a `Dotagents` update decided before its journal row exists.
struct DotagentsPlan {
    /// `agents.toml`, or the file its link resolves to, so undo restores the
    /// real file and the link survives.
    config: PathBuf,
    /// `agents.lock`, or the file its link resolves to.
    lock: PathBuf,
    /// The folder holding `agents.toml` and `agents.lock`, before link resolution.
    dir: PathBuf,
    /// Named entries and locked wildcard members that the same install refreshes.
    declared: Vec<String>,
    /// Shared folders that a park or split deliberately removed.
    folders_to_keep_absent: Vec<PathBuf>,
    /// `agents.toml` as read, written back when the install fails.
    original_config: String,
    /// `agents.toml` and `agents.lock` as they were when the folders this
    /// install rewrites were listed.
    files_when_listed: DotagentsFiles,
    /// The edited `agents.toml` text to write once the row is recorded;
    /// `None` when no new ref is pinned.
    edited_config: Option<String>,
}

/// Reads the declarations that select `req.skill`. For a named entry,
/// a request with `ref_pin` sets that entry's `ref`
/// with `toml_edit`, so comments and formatting survive. Writes nothing:
/// `update` calls this before `backup_paths`, so a refusal leaves no
/// journal row.
fn plan_dotagents_update(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    req: &UpdateRequest,
) -> Result<DotagentsPlan, CoreError> {
    let project = match &req.scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.as_path()),
    };
    let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
    let config = crate::ports::resolve_config_link(fs, &dir.join("agents.toml"))?;
    let text = match fs.read_capped(&config, crate::dotagents_ledger::DOTAGENTS_FILE_MAX_BYTES) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|e| {
            CoreError::new(
                ErrorCode::InvalidRequest,
                format!("{} is not valid UTF-8: {e}", config.display()),
            )
            .at(&config)
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "{} does not exist; there is nothing to update",
                    config.display()
                ),
            )
            .at(&config))
        }
        Err(e) => return Err(CoreError::io(&config, e)),
    };
    let mut doc = text.parse::<toml_edit::DocumentMut>().map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            format!("Invalid TOML: {}", e.message()),
        )
        .at(&config)
    })?;
    let mut declared: Vec<String> = doc
        .get("skills")
        .and_then(toml_edit::Item::as_array_of_tables)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("name").and_then(toml_edit::Item::as_str))
        .map(str::to_string)
        .collect();
    if declared.iter().any(|name| name == "*") {
        declared.retain(|name| name != "*");
        let wildcard_skills = crate::dotagents_ledger::read_dotagents_ledger(fs, &dir)?
            .into_iter()
            .filter(|row| row.supplied_by_wildcard && !row.has_manifest_row);
        declared.extend(wildcard_skills.map(|row| row.name));
    }
    if !declared.contains(&req.skill.0) {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "{} has no [[skills]] entry for {}; dotagents install would not update it",
                config.display(),
                req.skill.0
            ),
        )
        .at(&config));
    }
    let edited_config = if let Some(commit) = &req.ref_pin {
        let entry = doc
            .get_mut("skills")
            .and_then(toml_edit::Item::as_array_of_tables_mut)
            .and_then(|rows| {
                rows.iter_mut().find(|row| {
                    row.get("name").and_then(toml_edit::Item::as_str) == Some(req.skill.0.as_str())
                })
            })
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "A separate pin for {} needs a named dotagents declaration",
                        req.skill.0
                    ),
                )
                .at(&config)
            })?;
        entry["ref"] = toml_edit::value(commit.as_str());
        Some(doc.to_string())
    } else {
        None
    };
    Ok(DotagentsPlan {
        config,
        lock: crate::ports::resolve_config_link(fs, &dir.join("agents.lock"))?,
        dir,
        declared,
        folders_to_keep_absent: Vec::new(),
        files_when_listed: read_dotagents_files(rt, &req.scope),
        original_config: text,
        edited_config,
    })
}

/// Every path besides the updated skill's own folder that one `dotagents
/// install` of a scope can replace or delete. The backup, the check for a
/// change since the person confirmed and the check for local edits all read
/// this one list.
#[derive(Default)]
pub(crate) struct InstallPaths {
    /// Skill folders under the Universal root.
    skills: Vec<PathBuf>,
    /// Files and bundles dotagents generates, by path and display name.
    pub(crate) generated: BTreeMap<PathBuf, String>,
}

impl InstallPaths {
    fn all(&self) -> impl Iterator<Item = &PathBuf> {
        self.skills.iter().chain(self.generated.keys())
    }

    /// Compare skills with Git and generated files with the last install.
    /// Ignore Finder and Python caches only inside installed plugin bundles.
    pub(crate) fn hash(&self, fs: &dyn ScopeFs, path: &Path) -> Option<String> {
        if self.generated.contains_key(path) {
            let hashes = crate::events::fingerprint_path_with(fs, path, is_bundle(path)).ok()??;
            return Some(
                hashes
                    .installed
                    .unwrap_or(hashes.exact)
                    .bare_hex()
                    .to_owned(),
            );
        }
        crate::tree_hash::tree_hash_ignoring_junk(fs, path).ok()
    }
}

fn is_bundle(path: &Path) -> bool {
    path.parent().is_some_and(|p| p.ends_with("plugins"))
}

/// dotagents 3.5.0 replaces declared bundles and removes dropped ones from
/// the lock. For Grok and subagents it also prunes marked entries on disk,
/// even after their lock rows are gone. Unmarked files belong to the person.
fn dotagents_install_paths(
    fs: &dyn ScopeFs,
    plan: &DotagentsPlan,
    universal_root: &Path,
    destination: &Path,
) -> Result<InstallPaths, CoreError> {
    let agents = universal_root.parent().unwrap_or(universal_root);
    let base = agents.parent().unwrap_or(agents);
    let manifest: toml::Table = toml::from_str(&plan.original_config)
        .map_err(|e| CoreError::new(ErrorCode::InvalidRequest, e.message()))?;
    let lock =
        crate::dotagents_ledger::read_toml::<toml::Table>(fs, &plan.lock)?.unwrap_or_default();
    let array = |key: &str| {
        manifest
            .get(key)
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
    };
    let enabled = |id: &str| array("agents").any(|value| value.as_str() == Some(id));
    let names = |key: &str| {
        let declared = array(key).filter_map(|row| row.get("name")?.as_str());
        let locked = lock
            .get(key)
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|t| t.keys().map(String::as_str));
        declared
            .chain(locked)
            .filter(|name| is_plain_name(name))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    };
    let entries = |dir: &Path| match fs.read_dir(dir) {
        Ok(entries) => Ok(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(CoreError::io(dir, e)),
    };
    let absent = |path: &Path| {
        fs.symlink_metadata(path)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    let mut generated = BTreeMap::new();
    let plugins = names("plugins");
    for (dir, grok) in [
        (agents.join("plugins"), false),
        (base.join(".grok/plugins"), true),
    ] {
        let mut bundles = plugins.clone();
        if grok {
            bundles.extend(
                entries(&dir)?
                    .into_iter()
                    .filter(|e| e.kind == FileKind::Dir)
                    .map(|e| e.name),
            );
        }
        for name in bundles {
            let folder = dir.join(&name);
            if !absent(&folder.join(".dotagents-managed"))
                || (absent(&folder) && (!grok || enabled("grok")))
            {
                generated.insert(folder, format!("the plugin {name}"));
            }
        }
    }
    // dotagents prunes a removed plugin's OpenCode data even when OpenCode
    // is disabled. Active plugins keep their data, regardless of the lock.
    const DATA_MARKER: &[u8] =
        b"Generated by dotagents. Plugin runtime data; removed when the plugin is uninstalled.\n";
    let data = agents.join("plugin-data");
    for entry in entries(&data)? {
        if entry.kind != FileKind::Dir
            || array("plugins")
                .any(|row| row.get("name").and_then(toml::Value::as_str) == Some(&entry.name))
        {
            continue;
        }
        let folder = data.join(&entry.name);
        if fs
            .read_capped(&folder.join(".dotagents-managed"), DATA_MARKER.len() as u64)
            .is_ok_and(|bytes| bytes == DATA_MARKER)
        {
            generated.insert(folder, format!("the data for plugin {}", entry.name));
        }
    }
    // A marketplace and its ownership marker are written and pruned together.
    for (id, dir) in [
        ("codex", agents.join("plugins")),
        ("claude", plan.dir.join(".claude-plugin")),
        ("cursor", plan.dir.join(".cursor-plugin")),
        ("copilot", plan.dir.join(".github/plugin")),
    ] {
        let file = dir.join("marketplace.json");
        let marker = dir.join("marketplace.json.dotagents-managed");
        if !absent(&marker) || (!plugins.is_empty() && enabled(id) && absent(&file)) {
            let label = format!("the {id} plugin list");
            generated.insert(file, label.clone());
            generated.insert(marker, label);
        }
    }
    let opencode = if plan.dir == base {
        ".opencode/agents"
    } else {
        ".config/opencode/agents"
    };
    let subagents = names("subagents");
    for (id, dir, ext) in [
        ("", agents.join("agents"), "md"),
        ("claude", base.join(".claude/agents"), "md"),
        ("cursor", base.join(".cursor/agents"), "md"),
        ("opencode", base.join(opencode), "md"),
        ("codex", base.join(".codex/agents"), "toml"),
    ] {
        if !id.is_empty() && !enabled(id) {
            continue;
        }
        let mut files = subagents.clone();
        let suffix = format!(".{ext}");
        for entry in entries(&dir)?
            .into_iter()
            .filter(|e| e.kind == FileKind::File)
        {
            if let Some(name) = entry.name.strip_suffix(&suffix) {
                files.insert(name.to_owned());
            }
        }
        for name in files {
            let path = dir.join(format!("{name}{suffix}"));
            if fs
                .read_capped(&path, crate::ops::SKILL_MD_MAX_BYTES)
                .map_or(true, |text| {
                    String::from_utf8_lossy(&text).lines().take(2).any(|line| {
                        line.trim_start_matches('\u{feff}')
                            == "# Generated by dotagents. Edit agents.toml instead."
                    })
                })
            {
                generated.insert(path, format!("the subagent {name}"));
            }
        }
    }
    let skills = names("skills")
        .into_iter()
        .filter(|name| name != "*")
        .map(|name| universal_root.join(name))
        .filter(|folder| folder != destination)
        .collect();
    Ok(InstallPaths { skills, generated })
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
}

/// A missing folder alone is not evidence of a split. Walk this skill's
/// history back to the last change to this particular shared path.
fn shared_folder_was_split(
    fs: &dyn ScopeFs,
    session: &MutationSession,
    skill: SkillName,
    folder: &Path,
) -> Result<bool, CoreError> {
    let mut filter = crate::events::EventFilter {
        skill: Some(skill),
        limit: 32,
        after: None,
    };
    // The folder is absent, so compare its parent when the recorded home or
    // project used another spelling (such as /tmp and /private/tmp on macOS).
    let canonical_parent = folder.parent().and_then(|p| fs.canonicalize(p).ok());
    loop {
        let rows = session.store.list(&filter)?;
        for row in &rows {
            if row.status != EventStatus::Done || row.reverted_by.is_some() {
                continue;
            }
            let field = match row.kind() {
                Some(EventKind::Split | EventKind::Remove) => "from",
                Some(EventKind::Install | EventKind::Update) => "destination",
                _ => continue,
            };
            let Some(recorded) = row.payload[field].as_str().map(Path::new) else {
                continue;
            };
            let same_folder = recorded == folder
                || (recorded.file_name() == folder.file_name()
                    && recorded
                        .parent()
                        .and_then(|p| fs.canonicalize(p).ok())
                        .is_some_and(|parent| Some(&parent) == canonical_parent.as_ref()));
            if same_folder {
                return Ok(row.kind() == Some(EventKind::Split));
            }
        }
        if rows.len() < filter.limit as usize {
            return Ok(false);
        }
        filter.after = rows.last().map(|row| row.id.clone());
    }
}

/// Removes copies the scope-wide install recreated for parked or split skills.
fn remove_recreated_shared_folders(
    rt: &Runtime,
    session: &MutationSession,
    folders: &[PathBuf],
) -> Result<(), CoreError> {
    for folder in folders {
        match rt.ports.fs.symlink_metadata(folder) {
            Ok(_) => {
                let trash = crate::park_move::move_to_trash(rt, session, folder)?;
                crate::park_move::remove_trash(rt, session, &trash);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(CoreError::io(folder, error)),
        }
    }
    Ok(())
}

/// Names of the skill-shaped entries directly under `universal_root`.
fn skill_folder_names(fs: &dyn ScopeFs, universal_root: &Path) -> Result<Vec<String>, CoreError> {
    let entries = match fs.read_dir(universal_root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(CoreError::io(universal_root, e)),
    };
    Ok(entries
        .into_iter()
        .filter(crate::ports::is_skill_shaped_entry)
        .map(|entry| entry.name)
        .collect())
}

/// A path the update backed up, with its fingerprint after the write.
type AfterWrite = (
    PathBuf,
    Result<Option<crate::identity::Fingerprint>, CoreError>,
);

/// The skills in the agents' own folders that `dotagents install` may move to
/// the shared one: it empties such a folder and puts a link in its place.
/// These are all the folders of dotagents 3.5.0 (`dist/targets/definitions`
/// and `skill-symlinks.js`). Codex, `OpenCode`, Pi and VS Code have none there.
fn own_skills_dotagents_may_move(
    rt: &Runtime,
    scope: &RootScope,
    plan: &DotagentsPlan,
    universal_root: &Path,
) -> Vec<PathBuf> {
    let fs = rt.ports.fs.as_ref();
    let base = ops_install::scope_root(rt, scope);
    // Claude Code and Cursor.
    let mut agents = vec![base.join(".claude")];
    if *scope == RootScope::Global {
        agents.push(rt.scope.copilot_home());
        // Antigravity.
        agents.push(base.join(".gemini/config"));
    } else {
        let config = plan.original_config.parse::<toml_edit::DocumentMut>();
        let config = config.unwrap_or_default();
        let named = config
            .get("symlinks")
            .and_then(|symlinks| symlinks.get("targets")?.as_array());
        let named = named.into_iter().flatten().filter_map(|name| name.as_str());
        agents.extend(named.map(|name| base.join(name)));
    }
    let mut skills = Vec::new();
    for folder in agents.iter().map(|agent| agent.join("skills")) {
        let names = skill_folder_names(fs, &folder).unwrap_or_default();
        skills.extend(names.iter().map(|name| folder.join(name)));
    }
    skills.retain(|skill| is_own_skill(fs, skill, universal_root));
    skills
}

/// Whether `skill` is in an agent's folder, and neither it nor that folder is
/// a link into the shared one.
fn is_own_skill(fs: &dyn ScopeFs, skill: &Path, universal_root: &Path) -> bool {
    let shared = fs.canonicalize(universal_root).unwrap_or_default();
    let outside = |path: &Path| {
        fs.canonicalize(path)
            .is_ok_and(|real| !real.starts_with(&shared))
    };
    outside(skill) && skill.parent().is_some_and(outside)
}

/// Refuses an undo, also with force, while a skill that the update moved in
/// (see [`MOVED_IN`]) is still where undo would put the old one back.
pub(crate) fn refuse_undo_over_a_moved_in_skill(
    fs: &dyn ScopeFs,
    inverse: &serde_json::Value,
) -> Result<(), CoreError> {
    let folders = inverse[MOVED_IN].as_array().into_iter().flatten();
    for folder in folders.filter_map(|folder| folder.as_str().map(Path::new)) {
        if fs.symlink_metadata(folder).is_ok() {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            return Err(CoreError::new(
                ErrorCode::DriftConflict,
                format!(
                    "dotagents moved your own skill {name} into this folder, and undo would write an old skill over it. Move or rename the folder, then undo again"
                ),
            )
            .at(folder));
        }
    }
    Ok(())
}

/// Patches the update row's inverse with what only the finished install can
/// say: each secondary path's post-write fingerprint (undo refuses when one
/// was edited since), and each folder the install created, which undo
/// removes. `is_new` is false for a folder that was there before, and for one
/// that dotagents moved there from an agent's own folder: undo must never
/// delete what the person wrote.
fn record_dotagents_side_effects(
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    id: &crate::identity::EventId,
    universal_root: &Path,
    (secondary_post, plugin_hashes): (&[AfterWrite], BTreeMap<PathBuf, String>),
    is_new: impl Fn(&Path) -> bool,
    changed: impl Fn(&PathBuf, &Option<crate::identity::Fingerprint>) -> bool,
) -> Result<(), CoreError> {
    let mut created = Vec::new();
    for name in skill_folder_names(fs, universal_root).unwrap_or_default() {
        let folder = universal_root.join(&name);
        if secondary_post.iter().any(|(path, _)| *path == folder) || !is_new(&folder) {
            continue;
        }
        let fingerprint = fingerprint_path(fs, &folder);
        created.push((folder, fingerprint));
    }
    let rewritten = secondary_post
        .iter()
        .filter(|(folder, after)| after.as_ref().map_or(true, |after| changed(folder, after)));
    let also_changed: Vec<_> = rewritten
        .chain(&created)
        .filter_map(|(folder, _)| folder.file_name()?.to_str())
        .collect();
    let mut patch = crate::events::with_created_paths(
        crate::events::with_secondary_post(serde_json::json!({}), secondary_post),
        &created,
    );
    if !plugin_hashes.is_empty() {
        patch["plugin_hashes"] = serde_json::json!(plugin_hashes);
    }
    if !also_changed.is_empty() {
        patch[crate::events::ALSO_CHANGED] = also_changed.into();
    }
    session.store.patch_inverse(&session.guard, id, patch)
}

/// The `<command> failed: <detail>` error for a non-zero CLI exit: the last
/// few stderr lines that say something, without the `npm notice`/`npm warn`
/// chatter `npx` prints around every run. The skills CLI gives its reason on
/// stdout instead ([`stdout_reason`]). When npm says it could not connect to
/// its registry, the error is [`ErrorCode::RegistryUnreachable`] instead; only
/// npm's stderr decides that.
pub(crate) fn cli_failure(command: &str, output: &crate::ports::ProcessOutput) -> CoreError {
    let mut lines: Vec<&str> = output
        .stderr
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with("npm notice") && !line.starts_with("npm warn")
        })
        .collect();
    if output.timed_out {
        return CoreError::new(
            ErrorCode::ExecutionFailed,
            format!("{command} failed: timed out"),
        );
    }
    if let Some(npm_lines) = registry_unreachable(&lines) {
        return CoreError::new(
            ErrorCode::RegistryUnreachable,
            crate::install_tools::registry_unreachable(command),
        )
        .with_detail(npm_lines);
    }
    // The host's `Ran:` line is the last one. The skills CLI puts its reason
    // on stdout after a code in brackets and only warnings on stderr, so that
    // reason takes their place. Stdout without a code is read only when stderr
    // says nothing else.
    let silent = lines.iter().all(|line| line.starts_with("Ran: "));
    let reason = stdout_reason(&output.stdout, silent);
    if !reason.is_empty() {
        lines.retain(|line| line.starts_with("Ran: "));
        lines.splice(0..0, reason.iter().map(String::as_str));
    }
    if lines.is_empty() {
        CoreError::new(
            ErrorCode::ExecutionFailed,
            format!("{command} failed: exit status {:?}", output.status),
        )
    } else {
        CoreError::new(ErrorCode::ExecutionFailed, format!("{command} failed"))
            .with_detail(lines[lines.len().saturating_sub(3)..].join(" "))
    }
}

/// The longest stdout line kept, in characters.
const STDOUT_LINE_CHARS: usize = 300;

/// Up to two lines of a failed tool's stdout that say why it failed, cleaned:
/// no terminal control sequences, no frame or bullet characters at the start,
/// and no more than [`STDOUT_LINE_CHARS`] characters each. The skills CLI
/// starts its reason with a code in brackets, such as
/// `[SKILLS_GIT_CLONE_FAILED]`; the reason starts at the first such line.
/// Without one it is the last two lines when `uncoded` allows, else nothing.
fn stdout_reason(stdout: &str, uncoded: bool) -> Vec<String> {
    let lines: Vec<String> = stdout
        .lines()
        .map(|line| {
            // A spinner redraws its line: what stays on screen is the text
            // after the last return to the first column.
            let shown = line.rsplit('\r').next().unwrap_or(line);
            let shown = shown.rsplit("\u{1b}[1G").next().unwrap_or(shown);
            let mut text = String::new();
            let mut chars = shown.chars();
            while let Some(c) = chars.next() {
                if c == '\u{1b}' {
                    // `ESC [ ... <letter>`: a colour or cursor sequence.
                    if chars.next() == Some('[') {
                        for c in chars.by_ref() {
                            if ('@'..='~').contains(&c) {
                                break;
                            }
                        }
                    }
                } else if !c.is_control() {
                    text.push(c);
                }
            }
            let text = text
                .trim_start_matches(|c: char| {
                    c.is_whitespace() || (!c.is_ascii() && !c.is_alphanumeric())
                })
                .trim_end();
            match text.char_indices().nth(STDOUT_LINE_CHARS) {
                Some((end, _)) => format!("{}…", &text[..end]),
                None => text.to_owned(),
            }
        })
        .filter(|line| !line.is_empty())
        .collect();
    let coded = lines
        .iter()
        .position(|line| line.starts_with("[SKILLS_") && line.contains(']'));
    let start = match coded {
        Some(coded) => coded,
        None if uncoded => lines.len().saturating_sub(2),
        None => return Vec::new(),
    };
    lines.into_iter().skip(start).take(2).collect()
}

/// The codes npm gives a request that never reached its registry.
const NPM_NO_CONNECTION: [&str; 5] = [
    "ENOTFOUND",
    "EAI_AGAIN",
    "ECONNREFUSED",
    "ETIMEDOUT",
    "ENETUNREACH",
];

/// npm's own lines when `npx` could not download a tool because it could not
/// connect to its registry: `npm error code <one of NPM_NO_CONNECTION>` and
/// the line with `request to <url> failed, reason: <reason>` (the reason is
/// empty when a host name with two addresses refused both), then the host's
/// `Ran:` line. `None` for any other output, text in another language
/// included. Older npm, 10.2 for one, starts these lines with `npm ERR!`.
fn registry_unreachable(lines: &[&str]) -> Option<String> {
    fn said(line: &str) -> Option<&str> {
        line.strip_prefix("npm error ")
            .or_else(|| line.strip_prefix("npm ERR! "))
    }
    let code = lines.iter().find(|line| {
        said(line)
            .and_then(|said| said.strip_prefix("code "))
            .is_some_and(|code| NPM_NO_CONNECTION.contains(&code))
    })?;
    let request = lines.iter().find(|line| {
        said(line)
            .is_some_and(|said| said.contains("request to ") && said.contains(" failed, reason:"))
    })?;
    let ran = lines.last().filter(|line| line.starts_with("Ran: "));
    let kept: Vec<&str> = [Some(code), Some(request), ran]
        .into_iter()
        .flatten()
        .copied()
        .collect();
    Some(kept.join(" "))
}

/// `Dotagents`/`SkillsSh` preconditions (U5): a missing source or a host
/// build with no process spawner - `update` calls this before `backup_paths`
/// records anything, so either failure leaves no journal row, matching
/// `ops_install`'s own validation order.
fn validate_cli_request(rt: &Runtime, req: &UpdateRequest) -> Result<(), CoreError> {
    if req.method == InstallMethod::Dotagents && req.source.is_none() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "a dotagents update needs a source",
        ));
    }
    if req.method == InstallMethod::Copy {
        return Ok(());
    }
    if rt.ports.spawner.is_none() {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "this host build has no process spawner; dotagents/skills.sh updates are not available",
        ));
    }
    crate::install_tools::require_installer(
        rt,
        req.method,
        crate::install_tools::change_cwd(rt, &req.scope),
    )
}

/// `Dotagents`/`SkillsSh`: runs `req.method`'s argv (see
/// [`update_cli_args_and_cwd`]) through the process-spawner port and checks
/// the destination still exists afterward. Assumes [`validate_cli_request`]
/// already ran (`update` calls it before the first write).
fn update_via_cli(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
    from_source: Option<&str>,
    destination: &Path,
) -> Result<(), CoreError> {
    let spawner = rt.ports.spawner.as_ref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "this host build has no process spawner; dotagents/skills.sh updates are not available",
        )
    })?;
    let (args, cwd) = match from_source {
        Some(source) if req.method == InstallMethod::SkillsSh => {
            crate::ops_install_cli::cli_args_and_cwd(
                req.method,
                source,
                std::slice::from_ref(&req.skill),
                &req.scope,
                &[],
                crate::dto::InstallLinkMode::Link,
            )
        }
        _ => update_cli_args_and_cwd(req.method, std::slice::from_ref(&req.skill), &req.scope),
    };
    let cwd = cwd
        .or_else(|| (req.method == InstallMethod::SkillsSh).then(|| rt.scope.home.lexical.clone()));
    let spec = crate::skills_cli_agents::owner_tool_process(rt, args, cwd);
    let output = spawner.run(&spec, ctx.cancel.as_ref())?;
    if output.timed_out || output.status != Some(0) {
        let command = match (req.method, from_source) {
            (InstallMethod::Dotagents, _) => "dotagents install",
            (_, Some(_)) => "skills add",
            _ => "skills update",
        };
        return Err(cli_failure(command, &output));
    }
    if rt.ports.fs.symlink_metadata(destination).is_err() {
        return Err(
            CoreError::new(ErrorCode::Io, "the CLI removed the expected destination")
                .at(destination),
        );
    }
    Ok(())
}

/// The harness skills directories that already hold `<skill>` (as anything,
/// links included) before the CLI runs.
fn harness_dirs_holding(rt: &Runtime, scope: &RootScope, skill: &SkillName) -> Vec<PathBuf> {
    crate::ops::harness_own_skill_roots(rt, scope)
        .into_iter()
        .filter(|dir| rt.ports.fs.symlink_metadata(&dir.join(&skill.0)).is_ok())
        .collect()
}

/// `npx skills update` links the skill into every harness it knows, not only
/// the ones that had it. Removes each link that appeared during the update in
/// a harness folder that did not hold the skill before, so an update never
/// turns a harness on. A real folder there is not ours to delete: it stays,
/// with a warning.
fn remove_links_the_cli_added(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    scope: &RootScope,
    skill: &SkillName,
    held_before: &[PathBuf],
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    for dir in crate::ops::harness_own_skill_roots(rt, scope) {
        if held_before.contains(&dir) {
            continue;
        }
        let entry = dir.join(&skill.0);
        let Ok(facts) = fs.symlink_metadata(&entry) else {
            continue;
        };
        if facts.kind == FileKind::Symlink {
            let scoped = crate::ports::confine(&rt.scope, fs, &entry)?;
            fs.remove_file(guard, &scoped)
                .map_err(|e| CoreError::io(&entry, e))?;
        } else {
            // The core has no warning channel on `UpdateOutcome`; stderr is
            // the only place a CLI or desktop log picks this up.
            #[allow(clippy::print_stderr)]
            {
                eprintln!(
                "warning: skills update added {} in a harness that did not have {}; it is a real folder, so it stays",
                entry.display(),
                skill.0
            );
            }
        }
    }
    Ok(())
}

struct UpdatedCopy {
    content_hash: String,
    fingerprint: Option<crate::identity::Fingerprint>,
}

/// `Copy`: stages `files` under [`ops_install::journal_root`], then swaps it
/// into `<universal_root>/<skill>`, quarantining whatever already sat there
/// - see the module doc for why `QUARANTINE_DIR_NAME`, not the desktop's
///   `skills-trash`.
fn update_copy(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &ExclusiveGuard,
    universal_root: &Path,
    skill: &SkillName,
    files: &[crate::dto::InstallFile],
    before_swap: impl FnOnce(&UpdatedCopy) -> Result<(), CoreError>,
) -> Result<UpdatedCopy, CoreError> {
    let fs = rt.ports.fs.clone();
    ops_install::ensure_journal_root(rt, guard, fs.as_ref())?;
    let journal_root = ops_install::journal_root(&rt.scope.home.lexical);
    let journal = FsJournal::new(journal_root, fs.clone());

    let root = Root::open(fs.as_ref(), universal_root.to_path_buf())
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(universal_root))?;
    let plan_id = PlanId(rt.ports.ids.next_event_id().0);
    let plan = PlanWriter::begin(
        &journal,
        guard,
        plan_id,
        rt.ports.clock.now(),
        format!("update {}", skill.0),
        universal_root.to_path_buf(),
        Vec::new(),
    )
    .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;

    let contents: Vec<fsops::StageFile> = files
        .iter()
        .map(|f| fsops::StageFile {
            relative: f.relative_path.clone(),
            bytes: f.contents.clone(),
            mode: f.mode,
        })
        .collect();
    let staged = fsops::stage_files(&root, &plan, &contents)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(universal_root))?;
    let hash = crate::ops::skill_content_hash(fs.as_ref(), ctx, staged.path())?;
    let fingerprint = fingerprint_path(fs.as_ref(), staged.path())?;
    before_swap(&UpdatedCopy {
        content_hash: hash.clone(),
        fingerprint: fingerprint.clone(),
    })?;
    let final_name = Path::new(&skill.0);
    // Same directory the doctor prune and check sweep, not a
    // update-specific name: a quarantine folder the prune never sees would
    // grow unbounded.
    let quarantine_dir = Path::new(crate::doctor::QUARANTINE_DIR_NAME);
    fsops::swap(&root, &plan, final_name, &staged, quarantine_dir)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()).at(universal_root))?;
    plan.finish(PlanStatus::Done)
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    Ok(UpdatedCopy {
        content_hash: hash,
        fingerprint,
    })
}

/// `Copy` only: both registry documents `write_copy_registry` will later
/// mutate, read up front - `update` calls this before `backup_paths` (U4),
/// so an unreadable registry fails before the first write, the same
/// ordering `ops_install::install`'s own registry read already uses,
/// instead of after `update_copy` has already swapped the new tree in.
struct CopyRegistryRead {
    root: PathBuf,
    document: serde_json::Map<String, serde_json::Value>,
    home_document: Option<serde_json::Map<String, serde_json::Value>>,
}

impl CopyRegistryRead {
    /// The `registry_undo` entry for this update's `copies` row, recorded
    /// with the event before the write: the old row and no `expected`, so a
    /// crash before [`write_copy_registry`]'s guarded entry is patched in
    /// still lets undo put the old `content_hash` back with the old bytes.
    fn undo_before_write(&self, rt: &Runtime, deployment_id: &str) -> Option<serde_json::Value> {
        let home_doc = self.home_document.as_ref().unwrap_or(&self.document);
        let previous = home_doc.get("copies")?.get(deployment_id)?;
        let mut entry = ops_install::guarded_registry_undo(
            &rt.scope.home.lexical,
            "copies",
            deployment_id,
            Some(previous),
            None,
        );
        entry.as_object_mut()?.remove("expected");
        Some(entry)
    }
}

fn copy_registry_id(req: &UpdateRequest, destination: &Path) -> String {
    ops_install::copy_deployment_id(
        &req.scope,
        &req.skill,
        destination,
        crate::identity::SkillDestination::Universal,
        "universal",
    )
}

fn read_copy_registry(
    rt: &Runtime,
    fs: &dyn ScopeFs,
    scope: &RootScope,
) -> Result<CopyRegistryRead, CoreError> {
    let root = ops_install::scope_root(rt, scope);
    let home_root = rt.scope.home.lexical.clone();
    let document = ops_install::read_registry_document(fs, &root)?;
    let home_document = if root == home_root {
        None
    } else {
        Some(ops_install::read_registry_document(fs, &home_root)?)
    };
    Ok(CopyRegistryRead {
        root,
        document,
        home_document,
    })
}

/// `Copy` only: writes the `content_hash` `update_copy` produced (the same
/// key `ops_install::install_and_link` writes on first install, R1/R2
/// there) into the documents `read_copy_registry` already pulled before the
/// first write - only this write itself has to wait for the swap, since the
/// hash it records depends on the bytes the swap just landed.
fn write_copy_registry(
    session: &mut MutationSession,
    fs: &dyn ScopeFs,
    rt: &Runtime,
    req: &UpdateRequest,
    destination: &Path,
    mut read: CopyRegistryRead,
    content_hash: String,
) -> Result<Option<serde_json::Value>, CoreError> {
    let deployment_id = copy_registry_id(req, destination);
    let home_doc = read.home_document.as_mut().unwrap_or(&mut read.document);
    let mut undo = None;
    if let Some(serde_json::Value::Object(copies)) = home_doc.get_mut("copies") {
        if let Some(entry) = copies.get_mut(&deployment_id) {
            let previous = entry.clone();
            entry["content_hash"] = serde_json::Value::String(content_hash);
            undo = Some(ops_install::guarded_registry_undo(
                &rt.scope.home.lexical,
                "copies",
                &deployment_id,
                Some(&previous),
                Some(&*entry),
            ));
        }
    }
    if let Some(home_document) = read.home_document {
        ops_install::write_registry_document(
            &session.guard,
            fs,
            &rt.scope.home.lexical,
            home_document,
        )?;
    } else {
        ops_install::write_registry_document(&session.guard, fs, &read.root, read.document)?;
    }
    Ok(undo)
}

/// The write step every `update` call shares, once its journal row is
/// already recorded: writes `req.method`'s fresh bytes over the existing
/// destination. Any failure here bubbles up so `update` can mark the row
/// `Failed`, matching `ops_install`'s F9. `copy_registry` is `Some` only for
/// `Copy` - `update` reads it before the first write (U4) and hands it here
/// to be written back once the swap has landed.
#[allow(clippy::too_many_arguments)]
fn update_write(
    rt: &Runtime,
    ctx: &OpContext,
    session: &mut MutationSession,
    req: &UpdateRequest,
    from_source: Option<&str>,
    universal_root: &Path,
    destination: &Path,
    copy_registry: Option<CopyRegistryRead>,
    dotagents: Option<&DotagentsPlan>,
    others: &InstallPaths,
    settings: &SettingsBeforeUpdate,
) -> Result<Option<serde_json::Value>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    // The folders are listed and compared once more at the last moment
    // before they are replaced: the backup took time, and it does not hold
    // an edit saved since.
    let refuse_changed = || {
        refuse_changed_folders(
            rt,
            req,
            &replaced_folders(rt, req, destination, others),
            others,
        )
    };
    match req.method {
        InstallMethod::Copy => {
            update_copy(
                rt,
                ctx,
                &session.guard,
                universal_root,
                &req.skill,
                &req.files,
                |_| refuse_changed(),
            )?;
            let content_hash = crate::ops::skill_content_hash(fs, ctx, destination)?;
            let read = copy_registry.ok_or_else(|| {
                CoreError::new(
                    ErrorCode::Io,
                    "a copy update reached its write step with no pre-read registry documents",
                )
            })?;
            write_copy_registry(session, fs, rt, req, destination, read, content_hash)
        }
        InstallMethod::Dotagents | InstallMethod::SkillsSh => {
            refuse_changed()?;
            if let Some(plan) = dotagents {
                // The install reads these files again. If they changed, it
                // rewrites folders that were neither listed nor backed up.
                if req.expected_folders.is_some()
                    && read_dotagents_files(rt, &req.scope) != plan.files_when_listed
                {
                    return Err(CoreError::new(
                        ErrorCode::StaleProposal,
                        format!(
                            "{} was left as it is: agents.toml or agents.lock changed while the update was being prepared",
                            req.skill.0
                        ),
                    )
                    .at(&plan.config));
                }
                if let Some(text) = &plan.edited_config {
                    // `plan.config` is already the file a link resolves to,
                    // so a linked `agents.toml` keeps its link.
                    let scoped = crate::ports::confine_write_through(&rt.scope, fs, &plan.config)?;
                    fs.write_atomic(&session.guard, &scoped, text.as_bytes())
                        .map_err(|e| CoreError::io(&plan.config, e))?;
                }
            }
            let held_before = harness_dirs_holding(rt, &req.scope, &req.skill);
            let refreshed = update_via_cli(rt, ctx, req, from_source, destination);
            // Also after a failed run: it can add links before it fails.
            let refreshed = if req.method == InstallMethod::SkillsSh {
                refreshed.and(remove_links_the_cli_added(
                    rt,
                    &session.guard,
                    &req.scope,
                    &req.skill,
                    &held_before,
                ))
            } else {
                refreshed
            };
            // Install can recreate a folder even when a later dependency fails.
            let refreshed = if let Some(plan) = dotagents {
                remove_recreated_shared_folders(rt, session, &plan.folders_to_keep_absent)
                    .and(refreshed)
            } else {
                refreshed
            };
            let kept = settings.keep(rt, ctx, session);
            let refreshed = refreshed.and(kept);
            if let Err(e) = refreshed {
                if let Some(plan) = dotagents.filter(|p| p.edited_config.is_some()) {
                    // Best effort: the original error is the one to report.
                    let _ = crate::ports::confine_write_through(&rt.scope, fs, &plan.config).map(
                        |scoped| {
                            fs.write_atomic(
                                &session.guard,
                                &scoped,
                                plan.original_config.as_bytes(),
                            )
                        },
                    );
                }
                return Err(e);
            }
            Ok(None)
        }
    }
}

/// Refreshes one already-installed skill by `req.method`, under the
/// exclusive lease over `req.scope`'s root - see the module doc for the
/// write shape each method takes.
pub fn update(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
) -> Result<UpdateOutcome, CoreError> {
    update_then_release(rt, ctx, req, None, &mut |_| {})
}

/// [`update`] for a `SkillsSh` skill, installing it from `from_source`
/// instead of its recorded source: `npx skills add <from_source> --skill
/// <name>` over the existing copy, which moves its lock row to that source.
/// The journal row backs up the folder and the lock row, so `restore_event`
/// puts the old source back. `pack_switch_source` calls this.
pub(crate) fn update_from_source(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
    from_source: &str,
) -> Result<UpdateOutcome, CoreError> {
    update_then_release(rt, ctx, req, Some(from_source), &mut |_| {})
}

/// A point inside [`update_body`] where the lease is held, for
/// [`update_all`] to see the scope exactly as this update does.
enum UpdateStage<'a> {
    /// `agents.toml` was read and checked; nothing is written yet.
    DotagentsPlanned(&'a DotagentsPlan),
    /// The write just returned; nothing else has run since.
    ToolReturned,
    /// The update succeeded and its row is done; the lease is not released yet.
    Written,
}

/// [`update`], calling `on_stage` at each [`UpdateStage`].
fn update_then_release(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
    from_source: Option<&str>,
    on_stage: &mut dyn FnMut(UpdateStage<'_>),
) -> Result<UpdateOutcome, CoreError> {
    rt.run(Operation::Update, ctx, || {
        refuse_parked(rt, req)?;
        update_body(rt, ctx, req, from_source, on_stage)
    })
}

/// Every path an update of `req` replaces, as it is on disk now:
/// `destination`; for a CLI method, the skill's real folder in an agent's
/// skills folder of the scope (the CLI rewrites a copy it made there, while
/// a link there shows `destination`'s own files), in each agent Skill Studio
/// knows or, for `SkillsSh`, each folder the skills CLI writes; and for
/// `Dotagents`, `others`, since one `dotagents install` rewrites everything
/// its scope declares.
fn replaced_folders(
    rt: &Runtime,
    req: &UpdateRequest,
    destination: &Path,
    others: &InstallPaths,
) -> Vec<PathBuf> {
    let mut folders = vec![destination.to_path_buf()];
    if req.method != InstallMethod::Copy {
        let fs = rt.ports.fs.as_ref();
        let entries: Vec<PathBuf> = if req.method == InstallMethod::SkillsSh {
            crate::skills_cli_agents::cli_update_targets(
                fs,
                &rt.scope,
                &req.scope,
                &crate::ops_remove::cli_sanitize_name(&req.skill.0),
            )
        } else {
            crate::ops::harness_own_skill_roots(rt, &req.scope)
                .into_iter()
                .map(|dir| dir.join(&req.skill.0))
                .collect()
        };
        let shared = fs.canonicalize(destination).ok();
        for entry in entries {
            let is_real_folder = fs
                .symlink_metadata(&entry)
                .is_ok_and(|facts| facts.kind != FileKind::Symlink);
            // Through a linked agent folder this is `destination` itself.
            let is_copy = is_real_folder && fs.canonicalize(&entry).ok() != shared;
            if is_copy && !folders.contains(&entry) {
                folders.push(entry);
            }
        }
    }
    for other in others.all() {
        if !folders.contains(other) {
            folders.push(other.clone());
        }
    }
    folders
}

/// The folders and files an update of `req` replaces, for a caller that shows them to
/// the user before the update and sends them back as
/// [`UpdateRequest::expected_folders`]. Reads only. A `Dotagents` request
/// whose `agents.toml` cannot be read names its own folders alone; the
/// update then fails on that file.
pub fn update_replaced_folders(rt: &Runtime, req: &UpdateRequest) -> Vec<PathBuf> {
    replaced_by_update(rt, req).0
}

/// [`update_replaced_folders`], and which of them one `dotagents install`
/// writes besides the skill itself.
pub(crate) fn replaced_by_update(
    rt: &Runtime,
    req: &UpdateRequest,
) -> (Vec<PathBuf>, InstallPaths) {
    let fs = rt.ports.fs.as_ref();
    let universal_root = ops_install::scope_root(rt, &req.scope).join(UNIVERSAL_ROOT_RELATIVE);
    let destination = universal_root.join(&req.skill.0);
    let others = match req.method {
        InstallMethod::Dotagents => plan_dotagents_update(rt, fs, req)
            .and_then(|plan| dotagents_install_paths(fs, &plan, &universal_root, &destination))
            .unwrap_or_default(),
        InstallMethod::Copy | InstallMethod::SkillsSh => InstallPaths::default(),
    };
    let folders = replaced_folders(rt, req, &destination, &others);
    (folders, others)
}

/// The other skills whose shared copies are among `folders`, a result of
/// [`update_replaced_folders`] in `scope`: one `dotagents install` rewrites
/// them too. Only skills that an update can name: not one with a `path:`
/// source or one that is not installed yet.
pub(crate) fn sibling_names(rt: &Runtime, scope: &RootScope, folders: &[PathBuf]) -> Vec<String> {
    // The skill's own shared copy is always first.
    let Some((shared, others)) = folders.split_first() else {
        return Vec::new();
    };
    let mut names: Vec<String> = others
        .iter()
        .filter(|folder| folder.parent() == shared.parent())
        .filter_map(|folder| Some(folder.file_name()?.to_str()?.to_owned()))
        .collect();
    if !names.is_empty() {
        let project = match scope {
            RootScope::Global => None,
            RootScope::Project(project) => Some(project.0.as_path()),
        };
        let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
        let ledger = crate::dotagents_ledger::read_dotagents_ledger(rt.ports.fs.as_ref(), &dir)
            .unwrap_or_default();
        names.retain(|name| {
            ledger
                .iter()
                .any(|row| row.name == *name && !row.is_local_path())
        });
    }
    names
}

/// Refuses when a folder this update replaces is not what the caller saw:
/// the user agreed to replace that content, not what is there now. Each of
/// `replaced` must be in `req.expected_folders` with the hash it has now. A
/// folder that was not listed, or cannot be hashed, is refused too; one that
/// is absent now and was not listed has nothing to lose and passes. Without
/// `expected_folders` nothing is compared.
fn refuse_changed_folders(
    rt: &Runtime,
    req: &UpdateRequest,
    replaced: &[PathBuf],
    others: &InstallPaths,
) -> Result<(), CoreError> {
    let Some(expected) = &req.expected_folders else {
        return Ok(());
    };
    let fs = rt.ports.fs.as_ref();
    for folder in replaced {
        let seen = expected.iter().find(|seen| seen.path == *folder);
        let now = others.hash(fs, folder);
        let absent = fs
            .symlink_metadata(folder)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let why = match (seen, now) {
            (Some(seen), Some(now)) if now == seen.tree_hash => continue,
            (None, _) if absent => continue,
            (None, _) => "was not checked before the update was confirmed",
            (Some(_), _) => "changed after the update was confirmed",
        };
        // Shown under the home as `~/...`: short, and still says which copy.
        let shown = folder.strip_prefix(&rt.scope.home.lexical).map_or_else(
            |_| folder.display().to_string(),
            |under_home| format!("~/{}", under_home.display()),
        );
        return Err(CoreError::new(
            ErrorCode::StaleProposal,
            format!("{} was left as it is: {shown} {why}", req.skill.0),
        )
        .at(folder));
    }
    Ok(())
}

/// Records what an update of `req` just left in the folders it replaced.
fn record_batch_writes(
    rt: &Runtime,
    req: &UpdateRequest,
    batch_wrote: &mut BTreeMap<PathBuf, String>,
) {
    if req.expected_folders.is_none() {
        return;
    }
    let (folders, others) = replaced_by_update(rt, req);
    for folder in folders {
        if let Some(hash) = others.hash(rt.ports.fs.as_ref(), &folder) {
            batch_wrote.insert(folder, hash);
        }
    }
}

/// `req` as a later request of a batch must see it: a folder an earlier
/// update of this batch wrote is expected as that update left it, not as
/// the user saw it before the batch.
fn with_batch_writes<'a>(
    req: &'a UpdateRequest,
    batch_wrote: &BTreeMap<PathBuf, String>,
) -> std::borrow::Cow<'a, UpdateRequest> {
    let Some(expected) = &req.expected_folders else {
        return std::borrow::Cow::Borrowed(req);
    };
    if batch_wrote.is_empty() {
        return std::borrow::Cow::Borrowed(req);
    }
    let mut folders: Vec<_> = expected
        .iter()
        .filter(|seen| !batch_wrote.contains_key(&seen.path))
        .cloned()
        .collect();
    folders.extend(
        batch_wrote
            .iter()
            .map(|(path, tree_hash)| crate::dto::ExpectedFolder {
                path: path.clone(),
                tree_hash: tree_hash.clone(),
            }),
    );
    std::borrow::Cow::Owned(UpdateRequest {
        expected_folders: Some(folders),
        ..req.clone()
    })
}

/// Refuses to update a skill whose Universal copy is parked: the skills CLI
/// would fetch it again and undo the park. Checked before anything runs, so
/// the CLI is never spawned and no journal row is written.
fn refuse_parked(rt: &Runtime, req: &UpdateRequest) -> Result<(), CoreError> {
    if is_parked(rt, &req.skill, &req.scope) {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "{} is parked, so Update leaves it alone; turn it on first",
                req.skill.0
            ),
        ));
    }
    Ok(())
}

/// The shared skills folder at `scope`. The skills CLI and dotagents update
/// only the copy in it, so an update needs that copy on disk.
fn shared_root(rt: &Runtime, scope: &RootScope) -> PathBuf {
    ops_install::scope_root(rt, scope).join(UNIVERSAL_ROOT_RELATIVE)
}

/// True when `skill` has no shared folder at `scope` for an update to
/// rewrite: it was turned off for an agent, split, or deleted. Any other read
/// error is left for the update to report. A name that is not one plain
/// folder name is never probed and returns false.
pub(crate) fn has_no_shared_copy(rt: &Runtime, skill: &SkillName, scope: &RootScope) -> bool {
    let mut parts = Path::new(&skill.0).components();
    if !matches!(parts.next(), Some(std::path::Component::Normal(_))) || parts.next().is_some() {
        return false;
    }
    rt.ports
        .fs
        .symlink_metadata(&shared_root(rt, scope).join(&skill.0))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// True when `skill`'s Universal copy at `scope` is parked, so Update must
/// leave it alone. A name that is not one folder name, such as one read from
/// a lock file, is never parked, so the check never looks outside the parked
/// root.
pub(crate) fn is_parked(rt: &Runtime, skill: &SkillName, scope: &RootScope) -> bool {
    let mut parts = std::path::Path::new(&skill.0).components();
    if !matches!(parts.next(), Some(std::path::Component::Normal(_))) || parts.next().is_some() {
        return false;
    }
    let fs = rt.ports.fs.as_ref();
    let parked_root = rt
        .scope
        .home
        .lexical
        .join(crate::identity::PARKED_ROOT_RELATIVE);
    let (project_key, legacy_flat) = match scope {
        RootScope::Global => (None, parked_root.join(&skill.0).join("SKILL.md")),
        RootScope::Project(project) => (
            Some(crate::park_layout::project_key(
                &fs.canonicalize(&project.0)
                    .unwrap_or_else(|_| project.0.clone()),
            )),
            PathBuf::new(),
        ),
    };
    let origin = crate::identity::RootRef {
        scope: scope.clone(),
        kind: crate::identity::RootKind::Universal,
    };
    let slot = crate::park_layout::parked_slot_dir(&parked_root, &origin, project_key.as_deref());
    slot.is_some_and(|slot| fs.symlink_metadata(&slot.join(&skill.0)).is_ok())
        || (!legacy_flat.as_os_str().is_empty() && fs.symlink_metadata(&legacy_flat).is_ok())
}

fn update_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &UpdateRequest,
    from_source: Option<&str>,
    on_stage: &mut dyn FnMut(UpdateStage<'_>),
) -> Result<UpdateOutcome, CoreError> {
    ctx.checkpoint()?;
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let step_start = clock.monotonic();
    let session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&req.skill));
    ctx.take_timing();
    let mut session = session?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let step_start = clock.monotonic();
    let mut prepared = prepare_update(rt, &mut session, req, from_source, on_stage)?;
    let written = update_write(
        rt,
        ctx,
        &mut session,
        req,
        from_source,
        &prepared.universal_root,
        &prepared.destination,
        prepared.copy_registry.take(),
        prepared.dotagents.as_ref(),
        &prepared.others,
        &prepared.settings,
    );
    if written.is_ok() {
        on_stage(UpdateStage::ToolReturned);
    }
    let outcome = finish_update(rt, &mut session, req, prepared, written)?;
    on_stage(UpdateStage::Written);
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "write", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "update",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok(outcome)
}

/// What [`prepare_update`] read and recorded for one skill before its
/// first write.
struct PreparedUpdate {
    id: EventId,
    universal_root: PathBuf,
    destination: PathBuf,
    tree_hash_before: String,
    lock_undo: Option<crate::lock_file::LockRowUndo>,
    backup_targets: Vec<PathBuf>,
    folders_before: Vec<String>,
    /// See [`own_skills_dotagents_may_move`].
    may_move: Vec<PathBuf>,
    copy_registry: Option<CopyRegistryRead>,
    dotagents: Option<DotagentsPlan>,
    /// What else a `Dotagents` install rewrites.
    others: InstallPaths,
    /// The manual or automatic setting of each folder it replaces.
    settings: SettingsBeforeUpdate,
    /// The fingerprint of each of `backup_targets` before the write.
    backed_up: BTreeMap<PathBuf, Option<crate::identity::Fingerprint>>,
    /// What else the tool may write.
    files_before: FilesBefore,
}

/// Checks `req` under the held lease and records its journal row - the
/// backup of the existing destination (and, for `Dotagents`, the files
/// `install` rewrites) and the inverse - before the first write.
fn prepare_update(
    rt: &Runtime,
    session: &mut MutationSession,
    req: &UpdateRequest,
    from_source: Option<&str>,
    on_stage: &mut dyn FnMut(UpdateStage<'_>),
) -> Result<PreparedUpdate, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let universal_root = shared_root(rt, &req.scope);
    let destination = universal_root.join(&req.skill.0);
    if fs.symlink_metadata(&destination).is_err() {
        return Err(CoreError::new(
            // A confirmed folder that is gone has changed since it was confirmed.
            if req.expected_folders.is_some() {
                ErrorCode::StaleProposal
            } else {
                ErrorCode::InvalidRequest
            },
            if req.method == InstallMethod::Copy {
                "update needs an existing shared copy; to update agent copies after a split, open this skill in Skill Studio and use Update"
            } else {
                "update needs an existing copy; none exists at this destination"
            },
        )
        .at(&destination));
    }
    let tree_hash_before = crate::tree_hash::tree_hash(fs, &destination)?;
    // `pack_switch_source` checks the new source it gives.
    if from_source.is_none() && !req.allow_reported_source {
        let (skill, scope) = (&req.skill.0, &req.scope);
        let listed =
            crate::reported_sources::update_skipped(rt, &session.fresh, req.method, skill, scope);
        if let Some((own, _)) = listed {
            return Err(crate::reported_sources::update_refused(own).at(&destination));
        }
    }

    // U5: both checks run before `backup_paths`, so a missing source or a
    // spawner-less host build leaves no journal row.
    validate_cli_request(rt, req)?;
    // U4: `Copy`'s registry documents are read here too, before the first
    // write, so an unreadable registry fails the same way - see
    // `read_copy_registry`'s own doc.
    let copy_registry = match req.method {
        InstallMethod::Copy => Some(read_copy_registry(rt, fs, &req.scope)?),
        InstallMethod::Dotagents | InstallMethod::SkillsSh => None,
    };
    // Same ordering for `Dotagents`: `agents.toml` is read, checked and
    // edited in memory here, so a missing entry fails before any row.
    let mut dotagents = match req.method {
        InstallMethod::Dotagents => Some(plan_dotagents_update(rt, fs, req)?),
        InstallMethod::Copy | InstallMethod::SkillsSh => None,
    };
    if let Some(plan) = &dotagents {
        on_stage(UpdateStage::DotagentsPlanned(plan));
    }

    let id = rt.ports.ids.next_event_id();
    // The row goes down before the first write, same as install's own F7 -
    // this time the backup captures the real tree already on disk (never
    // "absent": `update` refuses above when nothing is there yet), which is
    // what the crash-window test and `ops::restore_event` undo against. The
    // destination stays first: its entry is the row's primary path, and
    // `restore_event` puts every other entry - `Dotagents`' `agents.toml`
    // and `agents.lock` - back beside it.
    let lock_undo = if req.method == InstallMethod::SkillsSh {
        Some(crate::lock_file::LockRowUndo::before_write(
            fs,
            &rt.scope,
            &req.scope,
            &req.skill.0,
        )?)
    } else {
        None
    };
    let mut backup_targets = vec![destination.clone()];
    let mut folders_before = Vec::new();
    let mut may_move = Vec::new();
    let mut others = InstallPaths::default();
    if let Some(plan) = &mut dotagents {
        backup_targets.push(plan.config.clone());
        backup_targets.push(plan.lock.clone());
        others = dotagents_install_paths(fs, plan, &universal_root, &destination)?;
        for folder in &others.skills {
            let Some(name) = folder.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let skill = SkillName(name.to_owned());
            if has_no_shared_copy(rt, &skill, &req.scope)
                && (is_parked(rt, &skill, &req.scope)
                    || shared_folder_was_split(fs, session, skill, folder)?)
            {
                plan.folders_to_keep_absent.push(folder.clone());
            }
        }
        backup_targets.extend(others.all().cloned());
        folders_before = skill_folder_names(fs, &universal_root)?;
        may_move = own_skills_dotagents_may_move(rt, &req.scope, plan, &universal_root);
    }
    let mut replaced = replaced_folders(rt, req, &destination, &others);
    // The CLI deletes these; an undo puts back each one that is gone.
    let links = if req.method == InstallMethod::SkillsSh {
        let name = crate::ops_remove::cli_sanitize_name(&req.skill.0);
        crate::ops_remove::cli_shared_links(&rt.scope, fs, &req.scope, &name, &destination, &[])?
    } else {
        Vec::new()
    };
    // Before the backup row, so a refusal writes nothing.
    refuse_changed_folders(rt, req, &replaced, &others)?;
    let lock_row = lock_undo.as_ref().and_then(|lock| lock.previous.as_ref());
    // Only a skill has a setting to keep.
    replaced.retain(|path| !others.generated.contains_key(path));
    let settings = SettingsBeforeUpdate::read(rt, req, lock_row, &replaced);
    for folder in replaced {
        if !backup_targets.contains(&folder) {
            backup_targets.push(folder);
        }
    }
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &backup_targets)?;
    // `pre` is the backup's own fingerprint of the tree `update` is about to
    // overwrite - never `None` here, since `update` already refused above
    // when the destination did not exist. `None` would tell `restore_event`
    // the path was absent before this event, which would make undo *remove*
    // the restored tree instead of writing it back.
    let pre_fingerprint = manifest
        .entries
        .first()
        .and_then(|e| e.fingerprint.as_ref());
    let mut inverse = crate::events::restore_backup_inverse_with_links(
        &destination,
        pre_fingerprint,
        None,
        &links,
    );
    if let Some(lock) = &lock_undo {
        inverse["lock_row_undo"] = serde_json::json!(lock);
    }
    if let Some(entry) = copy_registry
        .as_ref()
        .and_then(|read| read.undo_before_write(rt, &copy_registry_id(req, &destination)))
    {
        inverse["registry_undo"] = serde_json::json!([entry]);
    }
    let draft = EventDraft {
        kind: EventKind::Update,
        skill: req.skill.clone(),
        harness: None,
        scope: Some(crate::ops::scope_label(&req.scope).to_string()),
        project_path: match &req.scope {
            RootScope::Global => None,
            RootScope::Project(p) => Some(p.0.clone()),
        },
        payload: serde_json::json!({
            "method": ops_install::method_wire_name(req.method),
            "destination": destination,
            "source": from_source.or(req.source.as_deref()),
            "tree_hash_before": tree_hash_before,
        }),
        inverse: Some(inverse),
        backup_dir: Some(manifest.backup_dir.clone()),
    };
    session.store.record(&session.guard, &id, &draft)?;
    let watched = files_the_tool_may_write(
        rt,
        req,
        &universal_root,
        &backup_targets,
        dotagents.as_ref(),
    );
    let files_before = FilesBefore::read(fs, watched);

    Ok(PreparedUpdate {
        id,
        files_before,
        universal_root,
        destination,
        tree_hash_before,
        lock_undo,
        backup_targets,
        folders_before,
        may_move,
        copy_registry,
        dotagents,
        others,
        settings,
        backed_up: manifest
            .entries
            .into_iter()
            .map(|entry| (entry.original, entry.fingerprint))
            .collect(),
    })
}

/// What tells whether a failed update of `req` left everything as it was.
/// `backup_targets` are the files it backed up.
fn files_the_tool_may_write(
    rt: &Runtime,
    req: &UpdateRequest,
    universal_root: &Path,
    backup_targets: &[PathBuf],
    dotagents: Option<&DotagentsPlan>,
) -> Vec<(PathBuf, Look)> {
    let agent_folders = crate::ops::harness_own_skill_roots(rt, &req.scope).into_iter();
    let look = |path: &PathBuf| match dotagents {
        // `dotagents install` writes this file before it writes anything in
        // an agent's own folders, such as its settings, links and skills. So
        // a run that did not write it touched none of them.
        Some(plan) if *path == plan.lock => Look::AnyWrite,
        // A swap can put the same bytes there, and then the registry changes.
        None if req.method == InstallMethod::Copy => Look::AnyWrite,
        _ => Look::Tree,
    };
    let mut watched: Vec<_> = backup_targets
        .iter()
        .map(|path| (path.clone(), look(path)))
        .collect();
    match req.method {
        InstallMethod::Copy => {}
        InstallMethod::SkillsSh => {
            let name = crate::ops_remove::cli_sanitize_name(&req.skill.0);
            let fs = rt.ports.fs.as_ref();
            let written =
                crate::skills_cli_agents::cli_update_targets(fs, &rt.scope, &req.scope, &name);
            let known = agent_folders.map(|folder| folder.join(&req.skill.0));
            watched.extend(written.into_iter().chain(known).map(|p| (p, Look::Names)));
        }
        InstallMethod::Dotagents => {
            watched.push((universal_root.to_path_buf(), Look::Names));
            // A `*` source can bring a skill of any name, so the install can
            // write over each folder there, also one that it never installed.
            let others = rt.ports.fs.read_dir(universal_root).unwrap_or_default();
            let others = others
                .into_iter()
                .filter(|entry| entry.kind == FileKind::Dir);
            watched.extend(
                others
                    .map(|entry| universal_root.join(entry.name))
                    .filter(|folder| !backup_targets.contains(folder))
                    .map(|folder| (folder, Look::AnyWrite)),
            );
            watched.extend(agent_folders.map(|folder| (folder, Look::Names)));
            // Plugins and subagents, which it writes before `agents.lock`.
            for name in ["plugins", "agents"] {
                watched.push((universal_root.with_file_name(name), Look::AnyWrite));
            }
        }
    }
    watched
}

/// Records what only a finished update knows (lock row, fingerprints, tree
/// hash) and marks `prepared`'s row `Done`. When `written` failed the row is
/// `Failed`; if the tool had replaced files by then, undo gets the same facts
/// and the error names the row.
fn finish_update(
    rt: &Runtime,
    session: &mut MutationSession,
    req: &UpdateRequest,
    prepared: PreparedUpdate,
    written: Result<Option<serde_json::Value>, CoreError>,
) -> Result<UpdateOutcome, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let PreparedUpdate {
        id,
        universal_root,
        destination,
        tree_hash_before,
        mut lock_undo,
        backup_targets,
        folders_before,
        may_move,
        dotagents,
        others,
        backed_up,
        files_before,
        ..
    } = prepared;
    let mut moved_from = may_move;
    moved_from.retain(|skill| !is_own_skill(fs, skill, &universal_root));
    let mut moved_in: Vec<PathBuf> = moved_from
        .iter()
        .filter_map(|skill| Some(universal_root.join(skill.file_name()?)))
        .collect();
    if let Some(plan) = &dotagents {
        let locked = crate::dotagents_ledger::read_dotagents_ledger(fs, &plan.dir);
        let locked = locked.unwrap_or_default();
        moved_in.retain(|folder| {
            fs.symlink_metadata(folder).is_ok()
                && !locked.iter().any(|row| folder.ends_with(&row.name))
        });
    }
    let destination_moved_in = moved_in.contains(&destination);
    let written = if written.is_ok() && destination_moved_in {
        Err(CoreError::new(
            ErrorCode::Io,
            "dotagents deleted this skill, because its source no longer has it, and moved your own skill of the same name there",
        )
        .at(&destination))
    } else {
        written
    };
    let (registry_undo, failed) = match written {
        Ok(undo) => (undo, None),
        Err(e) => {
            // A stale proposal stops before the write: the change is the user's.
            let replaced = e.code != ErrorCode::StaleProposal
                && backed_up.iter().any(|(path, before)| {
                    fingerprint_path(fs, path).is_ok_and(|now| now != *before)
                });
            if !replaced {
                let same_contents = backed_up.iter().all(|(path, before)| {
                    fingerprint_path(fs, path).is_ok_and(|now| now == *before)
                });
                let same_lock_row = lock_undo.as_ref().is_none_or(|lock| {
                    crate::lock_file::read_lock_entry_value(fs, &lock.path, &lock.skill)
                        .is_ok_and(|row| row == lock.previous)
                });
                if same_contents && same_lock_row && files_before.are_unchanged(fs) {
                    let _ = session.store.patch_payload(
                        &session.guard,
                        &id,
                        serde_json::json!({ crate::events::ROLLED_BACK_PAYLOAD_KEY: true }),
                    );
                }
                let _ = session
                    .store
                    .finish(&session.guard, &id, EventStatus::Failed, None);
                return Err(e);
            }
            (None, Some(e))
        }
    };
    if let Some(entry) = registry_undo {
        // Adds `expected` to the entry recorded before the write, so undo
        // refuses when the row changed since. Only that row: the file holds
        // every other skill's row too.
        let _ = session.store.patch_inverse(
            &session.guard,
            &id,
            serde_json::json!({ "registry_undo": [entry] }),
        );
    }
    if let Some(plan) = &dotagents {
        // A path that now leads into the shared folder is no copy any more.
        let kept = |path: &&PathBuf| !moved_from.contains(path);
        let mut plugin_hashes = BTreeMap::new();
        let secondary_post: Vec<AfterWrite> = backup_targets[1..]
            .iter()
            .filter(kept)
            .map(|path| {
                let after = if moved_in.contains(path) {
                    // What dotagents left there itself is nothing.
                    Ok(None)
                } else if others.skills.contains(path)
                    && !plan.declared.iter().any(|name| path.ends_with(name))
                    && fs.symlink_metadata(path).is_ok()
                {
                    // dotagents only deletes a skill that `agents.toml` no
                    // longer has, so a change to it is the person's.
                    Ok(backed_up.get(path).cloned().flatten())
                } else if others.generated.contains_key(path) && is_bundle(path) {
                    crate::events::fingerprint_path_with(fs, path, true).map(|item| {
                        item.map(|hashes| {
                            if let Some(hash) = hashes.installed {
                                plugin_hashes.insert(path.clone(), hash.bare_hex().to_owned());
                            }
                            hashes.exact
                        })
                    })
                } else {
                    fingerprint_path(fs, path)
                };
                (path.clone(), after)
            })
            .collect();
        // Best-effort like the registry patch above: the install already
        // wrote, so the row must still finish for undo to find it.
        let _ = record_dotagents_side_effects(
            session,
            fs,
            &id,
            &universal_root,
            (&secondary_post, plugin_hashes),
            |folder| {
                let was_there = |name: &String| folder.ends_with(name);
                !folders_before.iter().any(was_there) && !moved_in.iter().any(|new| new == folder)
            },
            |folder, after| others.skills.contains(folder) && backed_up.get(folder) != Some(after),
        );
        if !moved_from.is_empty() {
            let restored: Vec<_> = backup_targets.iter().filter(kept).collect();
            let mut refused = moved_in;
            refused.retain(|folder| backup_targets.contains(folder));
            let _ = session.store.patch_inverse(
                &session.guard,
                &id,
                serde_json::json!({ "restore_paths": restored, MOVED_IN: refused }),
            );
        }
    } else if let agent_copies @ [_, ..] = &backup_targets[1..] {
        let after: Vec<_> = agent_copies
            .iter()
            .map(|path| (path.clone(), fingerprint_path(fs, path)))
            .collect();
        let _ = session.store.patch_inverse(
            &session.guard,
            &id,
            crate::events::with_secondary_post(serde_json::json!({}), &after),
        );
    }
    let tree_hash_after = crate::tree_hash::tree_hash(fs, &destination);
    let post_fingerprint = if destination_moved_in {
        Ok(None)
    } else {
        fingerprint_path(fs, &destination)
    };
    let lock_result = lock_undo
        .as_mut()
        .map(|lock| {
            lock.expected = crate::lock_file::read_lock_entry_value(fs, &lock.path, &lock.skill)?;
            session.store.patch_inverse(
                &session.guard,
                &id,
                serde_json::json!({"lock_row_undo":lock}),
            )
        })
        .transpose();
    let post_fingerprint = match post_fingerprint {
        Ok(post) => post,
        Err(error) => {
            session.store.patch_inverse(
                &session.guard,
                &id,
                serde_json::json!({
                    "post_fingerprint": crate::events::UNREADABLE_FINGERPRINT,
                }),
            )?;
            session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, None)?;
            return Err(update_verification_error(&error, &destination, id));
        }
    };
    if let Err(error) = lock_result {
        session
            .store
            .finish(&session.guard, &id, EventStatus::Failed, post_fingerprint)?;
        return Err(update_verification_error(&error, &destination, id));
    }
    if let Some(error) = failed {
        session
            .store
            .finish(&session.guard, &id, EventStatus::Failed, post_fingerprint)?;
        return Err(error.with_completed_events(vec![id]));
    }
    let tree_hash_after = match tree_hash_after {
        Ok(hash) => hash,
        Err(error) => {
            session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, post_fingerprint)?;
            return Err(update_verification_error(&error, &destination, id));
        }
    };
    session
        .store
        .finish(&session.guard, &id, EventStatus::Done, post_fingerprint)?;
    Ok(UpdateOutcome {
        event_id: id,
        skill: req.skill.clone(),
        deployment_path: destination,
        tree_hash_before,
        tree_hash_after,
    })
}

fn update_verification_error(error: &CoreError, destination: &Path, event: EventId) -> CoreError {
    CoreError::new(ErrorCode::Incomplete,
        format!("Skill updated, but verification failed: {error}. The failed event keeps its Undo backup.")
    ).at(destination).with_completed_events(vec![event])
}

/// What [`update_split_copies`] needs: the skill and scope its copies were
/// split in, and the one fetched version to write to every live copy.
#[derive(Debug, Clone)]
pub struct SplitCopiesUpdate {
    /// The split skill's folder name.
    pub skill: SkillName,
    /// The scope the skill was split in.
    pub scope: RootScope,
    /// The fetched files, written whole to each copy.
    pub files: Vec<crate::dto::InstallFile>,
    /// The fetched folder's git tree SHA. Written to the skill's
    /// `.skill-lock.json` row when every live copy updated, so the update
    /// check stops offering this version.
    pub lock_folder_hash: Option<String>,
}

/// Result of [`update_split_copies`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SplitCopiesOutcome {
    /// Copies now at the new version.
    pub updated: Vec<PathBuf>,
    /// Live copies left as they were, each with a plain reason.
    pub refused: Vec<(PathBuf, String)>,
    /// First error from reading or writing a copy, if a refusal was technical.
    pub copy_error_code: Option<ErrorCode>,
}

impl crate::ops::Outcome for SplitCopiesOutcome {
    fn changed(&self) -> bool {
        !self.updated.is_empty()
    }
}

/// Writes one fetched version of a split skill to every live split copy,
/// without recreating the shared Universal folder.
///
/// A copy is live when its home-registry `copies` row (written by `split`)
/// names this skill and scope, is not marked disabled, and its folder still
/// sits at the recorded path - a parked copy has moved away, so it is left
/// alone. A copy whose bytes differ from its recorded `content_hash` has
/// local edits: it is refused with a reason and the others still update.
///
/// Each copy is staged beside itself and swapped in, so one copy is never
/// half-written. A copy that fails to write goes into `refused` with the
/// error, and the loop goes on; hashes of the copies that did update are
/// always recorded. Only a registry or lock write failure is an `Err`.
pub fn update_split_copies(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SplitCopiesUpdate,
) -> Result<SplitCopiesOutcome, CoreError> {
    rt.run(Operation::Update, ctx, || {
        update_split_copies_body(rt, ctx, req)
    })
}

fn update_split_copies_body(
    rt: &Runtime,
    ctx: &OpContext,
    req: &SplitCopiesUpdate,
) -> Result<SplitCopiesOutcome, CoreError> {
    ctx.checkpoint()?;
    let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&req.skill))?;
    let fs = rt.ports.fs.as_ref();
    let home = &rt.scope.home.lexical;
    let mut document = ops_install::read_registry_document(fs, home)?;
    let scope_label = crate::ops::scope_label(&req.scope);
    let project_path = match &req.scope {
        RootScope::Global => None,
        RootScope::Project(p) => Some(p.0.to_string_lossy().into_owned()),
    };
    // Only copies split from the lock row's own source take this update; a
    // same-name copy installed from another repo must never be overwritten.
    let lock_source = match &req.scope {
        RootScope::Global => Some(
            crate::lock_file::read_lock_file(
                fs,
                &crate::lock_file::global_lock_file_path(&rt.scope),
            )
            .ok()
            .and_then(|lock| lock.skills.get(&req.skill.0).map(|e| e.source.clone())),
        ),
        RootScope::Project(_) => None,
    };
    let rows: Vec<(String, PathBuf, String, Option<String>)> = document
        .get("copies")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, row)| {
            let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str);
            text("name") == Some(req.skill.0.as_str())
                && text("scope") == Some(scope_label)
                && matches!(text("destination"), Some("per_harness" | "per-harness"))
                && text("project_path") == project_path.as_deref()
                && row.get("disabled").and_then(serde_json::Value::as_bool) != Some(true)
        })
        .filter_map(|(id, row)| {
            let path = PathBuf::from(row.get("path")?.as_str()?);
            let hash = row.get("content_hash")?.as_str()?.to_string();
            let source = row
                .get("split_source")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            Some((id.clone(), path, hash, source))
        })
        .filter(|(_, path, _, _)| {
            fs.symlink_metadata(path)
                .is_ok_and(|facts| facts.kind == FileKind::Dir)
        })
        .collect();

    let own_roots = crate::ops::harness_own_skill_roots(rt, &req.scope);
    let mut outcome = SplitCopiesOutcome::default();
    let mut candidates = Vec::new();
    for (id, path, recorded_hash, split_source) in rows {
        if let Some(lock_source) = &lock_source {
            if split_source.is_none() || split_source != *lock_source {
                outcome.refused.push((
                    path,
                    "this copy was not split from this skill's source, so the update left it as it is"
                        .to_string(),
                ));
                continue;
            }
        }
        // The swap happens in `path`'s parent, so a row whose path is not a
        // `<harness skills root>/<skill>` folder must not be swapped at all.
        let in_own_root = path.file_name().is_some_and(|n| n == req.skill.0.as_str())
            && path
                .parent()
                .is_some_and(|parent| own_roots.iter().any(|root| root == parent));
        if !in_own_root {
            outcome.refused.push((
                path,
                "this copy is not in one of the agent's own skill folders, so the update left it as it is"
                    .to_string(),
            ));
            continue;
        }
        match crate::ops::skill_content_hash(fs, ctx, &path) {
            Ok(hash) if hash == recorded_hash => candidates.push((id, path, recorded_hash)),
            Ok(_) => outcome.refused.push((
                path,
                "this copy has changes of its own, so the update left it as it is".to_string(),
            )),
            Err(error) => {
                outcome.copy_error_code.get_or_insert(error.code);
                outcome
                    .refused
                    .push((path, format!("could not write: {}", error.message)));
            }
        }
    }
    let Some((_, primary, _)) = candidates.first() else {
        session.finish(rt, ctx);
        return Ok(outcome);
    };
    let id = rt.ports.ids.next_event_id();
    let backup_targets: Vec<PathBuf> = candidates.iter().map(|(_, path, _)| path.clone()).collect();
    let manifest = session
        .store
        .backup_paths(&session.guard, &id, &backup_targets)?;
    let mut inverse = crate::events::restore_backup_inverse(
        primary,
        manifest
            .entries
            .first()
            .and_then(|entry| entry.fingerprint.as_ref()),
        None,
    );
    let rows_before: BTreeMap<_, _> = candidates
        .iter()
        .filter_map(|(copy_id, _, _)| {
            document
                .get("copies")?
                .get(copy_id)
                .map(|row| (copy_id.clone(), row.clone()))
        })
        .collect();
    inverse["registry_undo"] = serde_json::json!([]);
    inverse["restore_paths"] = serde_json::json!([]);
    session.store.record(
        &session.guard,
        &id,
        &EventDraft {
            kind: EventKind::Update,
            skill: req.skill.clone(),
            harness: None,
            scope: Some(scope_label.to_string()),
            project_path: match &req.scope {
                RootScope::Global => None,
                RootScope::Project(project) => Some(project.0.clone()),
            },
            payload: serde_json::json!({ "split_copies": true, "destinations": backup_targets }),
            inverse: Some(inverse.clone()),
            backup_dir: Some(manifest.backup_dir),
        },
    )?;
    let mut expected_posts = BTreeMap::new();

    let mut recovery_paths = Vec::new();
    let mut recovery_rows = Vec::new();
    for (copy_id, path, recorded_hash) in &candidates {
        match update_one_split_copy(
            rt,
            ctx,
            &session.guard,
            req,
            path,
            recorded_hash,
            |updated| {
                recovery_paths.push(path.clone());
                let mut row = rows_before[copy_id].clone();
                row["content_hash"] = serde_json::json!(updated.content_hash);
                recovery_rows.push(ops_install::guarded_registry_undo(
                    home,
                    "copies",
                    copy_id,
                    rows_before.get(copy_id),
                    Some(&row),
                ));
                expected_posts.insert(path.clone(), updated.fingerprint.clone());
                let primary = &recovery_paths[0];
                let pre = manifest
                    .entries
                    .iter()
                    .find(|entry| &entry.original == primary)
                    .and_then(|entry| entry.fingerprint.as_ref());
                inverse = crate::events::restore_backup_inverse(
                    primary,
                    pre,
                    expected_posts[primary].as_ref(),
                );
                inverse["restore_paths"] = serde_json::json!(recovery_paths);
                inverse["registry_undo"] = serde_json::json!(recovery_rows);
                let secondary = recovery_paths
                    .iter()
                    .skip(1)
                    .map(|p| (p.clone(), Ok(expected_posts[p].clone())))
                    .collect::<Vec<_>>();
                session.store.patch_inverse(
                    &session.guard,
                    &id,
                    crate::events::with_secondary_post(inverse.clone(), &secondary),
                )
            },
        ) {
            Ok(Ok(updated)) => {
                if let Some(row) = document
                    .get_mut("copies")
                    .and_then(|copies| copies.get_mut(copy_id))
                {
                    row["content_hash"] = serde_json::Value::String(updated.content_hash);
                }
                outcome.updated.push(path.clone());
            }
            Ok(Err(reason)) => outcome.refused.push((path.clone(), reason)),
            Err(error) => {
                outcome.copy_error_code.get_or_insert(error.code);
                outcome
                    .refused
                    .push((path.clone(), format!("could not write: {}", error.message)));
            }
        }
    }
    // Hashes of the copies that did swap are always recorded, even when a
    // later copy failed, or the next update would refuse them as edited.
    let mut result = Ok(());
    if !outcome.updated.is_empty() {
        result = ops_install::write_registry_document(&session.guard, fs, home, document);
    }
    // The lock row marks the skill current only when no copy was left behind,
    // so a partial update keeps offering Update.
    if result.is_ok() && outcome.refused.is_empty() && !outcome.updated.is_empty() {
        if let (Some(hash), RootScope::Global) = (&req.lock_folder_hash, &req.scope) {
            let path = crate::lock_file::global_lock_file_path(&rt.scope);
            if let Some(previous) =
                crate::lock_file::read_lock_entry_value(fs, &path, &req.skill.0)?
            {
                let mut expected = previous.clone();
                expected["skillFolderHash"] = serde_json::json!(hash);
                let lock_undo = crate::lock_file::LockRowUndo {
                    path: path.clone(),
                    skill: req.skill.0.clone(),
                    version: 3,
                    previous: Some(previous),
                    expected: Some(expected),
                };
                session.store.patch_inverse(
                    &session.guard,
                    &id,
                    serde_json::json!({ "lock_row_undo": lock_undo }),
                )?;
            }
            result = crate::lock_file::set_skill_folder_hash_with_undo(
                &session.guard,
                fs,
                &rt.scope,
                &path,
                &req.skill.0,
                hash,
            )
            .map(|_| ());
        }
    }
    session.store.finish(
        &session.guard,
        &id,
        if result.is_ok() {
            EventStatus::Done
        } else {
            EventStatus::Failed
        },
        recovery_paths
            .first()
            .and_then(|p| expected_posts[p].clone()),
    )?;
    session.finish(rt, ctx);
    result.map(|()| outcome)
}

/// Swaps the new files into one copy. The inner `Err` is a refusal with a
/// plain reason; the outer `Err` is a failed write.
fn update_one_split_copy(
    rt: &Runtime,
    ctx: &OpContext,
    guard: &ExclusiveGuard,
    req: &SplitCopiesUpdate,
    path: &Path,
    recorded_hash: &str,
    before_swap: impl FnOnce(&UpdatedCopy) -> Result<(), CoreError>,
) -> Result<Result<UpdatedCopy, String>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    if crate::ops::skill_content_hash(fs, ctx, path)? != recorded_hash {
        return Ok(Err(
            "this copy has changes of its own, so the update left it as it is".to_string(),
        ));
    }
    let Some(root) = path.parent() else {
        return Ok(Err("this copy has no parent folder".to_string()));
    };
    Ok(Ok(update_copy(
        rt,
        ctx,
        guard,
        root,
        &req.skill,
        &req.files,
        before_swap,
    )?))
}

/// Refuses more than [`crate::ops::MAX_BATCH_ITEMS`] requests before any runs.
/// Otherwise runs [`update`] once per entry in `requests`, each its own journal row
/// (`update`'s own lease/journal shape, taken and released per call - no
/// batch-wide lease), calling `on_outcome` as each one finishes so a caller
/// (the desktop's "update all") can update its list in place without
/// waiting for the whole batch - no UI-thread work is this crate's concern;
/// which thread a caller runs this loop on is tested where that caller
/// lives, per this unit's split.
pub fn update_all(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    on_outcome: impl FnMut(&SkillName, &Result<UpdateOutcome, CoreError>),
) -> Result<UpdateAllOutcome, CoreError> {
    crate::ops::check_batch_size(requests.len())?;
    update_all_unbounded(rt, ctx, requests, on_outcome)
}

/// [`update_all`] without the [`crate::ops::MAX_BATCH_ITEMS`] limit, for a
/// batch whose size was checked by the caller, or whose caller permits an
/// unlimited batch (the desktop's "Update all").
pub fn update_all_unbounded(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    mut on_outcome: impl FnMut(&SkillName, &Result<UpdateOutcome, CoreError>),
) -> Result<UpdateAllOutcome, CoreError> {
    update_all_with_request_index(rt, ctx, requests, |index, result| {
        on_outcome(&requests[index].skill, result);
    })
}

/// Reports each typed result with its position in the update request slice.
/// Requests that never ran do not call `on_outcome`.
pub(crate) fn update_all_with_request_index(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    mut on_outcome: impl FnMut(usize, &Result<UpdateOutcome, CoreError>),
) -> Result<UpdateAllOutcome, CoreError> {
    // Each `update` call files its own `Operation::Update` record as a nested
    // op under this one, so a failed item never fails the batch.
    rt.run(Operation::UpdateAll, ctx, || {
        Ok(update_all_body(rt, ctx, requests, &mut on_outcome))
    })
}

/// A successful `dotagents install` in one scope, and the tree hashes of the
/// skills it covered, taken before and right after it ran.
struct DotagentsBatch {
    scope: RootScope,
    event_id: crate::identity::EventId,
    hashes_before: BTreeMap<SkillName, String>,
    hashes_after: BTreeMap<SkillName, String>,
    /// `agents.toml` and `agents.lock` right after the install, so an edit
    /// to a later skill's source or ref makes it run its own install.
    files_after: DotagentsFiles,
}

type DotagentsFiles = [Option<Vec<u8>>; 2];

/// The scope's `agents.toml` and `agents.lock` bytes; `None` for one that is
/// missing or unreadable.
fn read_dotagents_files(rt: &Runtime, scope: &RootScope) -> DotagentsFiles {
    let fs = rt.ports.fs.as_ref();
    let project = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.as_path()),
    };
    let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
    ["agents.toml", "agents.lock"].map(|name| {
        let path = crate::ports::resolve_config_link(fs, &dir.join(name)).ok()?;
        fs.read_capped(&path, crate::dotagents_ledger::DOTAGENTS_FILE_MAX_BYTES)
            .ok()
    })
}

impl DotagentsBatch {
    /// The batch that covers `req`, when the skill's folder, `agents.toml` and
    /// `agents.lock` are still exactly what the install left. Anything that
    /// wrote them since (a restore, another app) makes `req` run its own
    /// install instead.
    fn covering<'a>(
        installed: &'a [DotagentsBatch],
        rt: &Runtime,
        req: &UpdateRequest,
    ) -> Option<&'a DotagentsBatch> {
        if req.method != InstallMethod::Dotagents || req.ref_pin.is_some() {
            return None;
        }
        let batch = installed.iter().find(|batch| batch.scope == req.scope)?;
        let after = batch.hashes_after.get(&req.skill)?;
        if read_dotagents_files(rt, &req.scope) != batch.files_after {
            return None;
        }
        let destination = ops_install::scope_root(rt, &req.scope)
            .join(UNIVERSAL_ROOT_RELATIVE)
            .join(&req.skill.0);
        let now = crate::tree_hash::tree_hash(rt.ports.fs.as_ref(), &destination).ok()?;
        (now == *after).then_some(batch)
    }
}

/// The covered outcome for `req`, checked under the scope's exclusive lease
/// so no other update can change the folder or `agents.toml` mid-check;
/// `None` when `req` must run its own update.
fn cover_under_lease(
    installed: &[DotagentsBatch],
    rt: &Runtime,
    req: &UpdateRequest,
) -> Option<Result<UpdateOutcome, CoreError>> {
    if !installed.iter().any(|batch| batch.scope == req.scope) {
        return None;
    }
    let _guard = crate::ports::acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope).ok()?;
    let batch = DotagentsBatch::covering(installed, rt, req)?;
    Some(refuse_parked(rt, req).map(|()| covered_by_install(req, batch, rt)))
}

/// Re-hashes each skill in `before` after the install, leaving out any whose
/// folder is gone or unreadable so it runs on its own.
fn hash_after_install(
    rt: &Runtime,
    scope: &RootScope,
    before: &BTreeMap<SkillName, String>,
) -> BTreeMap<SkillName, String> {
    let root = ops_install::scope_root(rt, scope).join(UNIVERSAL_ROOT_RELATIVE);
    before
        .keys()
        .filter_map(|skill| {
            let hash = crate::tree_hash::tree_hash(rt.ports.fs.as_ref(), &root.join(&skill.0));
            Some((skill.clone(), hash.ok()?))
        })
        .collect()
}

/// Hashes the destination of each later un-pinned dotagents request in
/// `scope` that the running install covers: declared in `agents.toml` and
/// passing the checks a single `update` runs. A skill whose hash fails is
/// left out, so it runs on its own.
fn hash_later_dotagents(
    rt: &Runtime,
    later: &[UpdateRequest],
    scope: &RootScope,
    declared: &[String],
) -> BTreeMap<SkillName, String> {
    let root = ops_install::scope_root(rt, scope).join(UNIVERSAL_ROOT_RELATIVE);
    later
        .iter()
        .filter(|req| {
            req.method == InstallMethod::Dotagents
                && req.ref_pin.is_none()
                && req.scope == *scope
                && declared.contains(&req.skill.0)
                && validate_cli_request(rt, req).is_ok()
        })
        .filter_map(|req| {
            let hash = crate::tree_hash::tree_hash(rt.ports.fs.as_ref(), &root.join(&req.skill.0));
            Some((req.skill.clone(), hash.ok()?))
        })
        .collect()
}

/// The outcome for a skill an earlier install in `batch` already refreshed.
fn covered_by_install(req: &UpdateRequest, batch: &DotagentsBatch, rt: &Runtime) -> UpdateOutcome {
    UpdateOutcome {
        event_id: batch.event_id.clone(),
        skill: req.skill.clone(),
        tree_hash_before: batch.hashes_before[&req.skill].clone(),
        tree_hash_after: batch.hashes_after[&req.skill].clone(),
        deployment_path: ops_install::scope_root(rt, &req.scope)
            .join(UNIVERSAL_ROOT_RELATIVE)
            .join(&req.skill.0),
    }
}

/// How many requests from `start` share one `npx skills update` (#687):
/// consecutive `SkillsSh` requests with no ref pin, in `start`'s scope, with
/// distinct names. Only consecutive ones, so batching never reorders
/// requests that may write the same paths.
fn skills_sh_run(requests: &[UpdateRequest], start: usize) -> usize {
    let batchable =
        |req: &UpdateRequest| req.method == InstallMethod::SkillsSh && req.ref_pin.is_none();
    let first = &requests[start];
    if !batchable(first) {
        return 0;
    }
    let mut names = std::collections::HashSet::from([&first.skill]);
    let mut len = 1;
    while let Some(next) = requests.get(start + len) {
        if !batchable(next) || next.scope != first.scope || !names.insert(&next.skill) {
            break;
        }
        len += 1;
    }
    len
}

/// [`update_skills_sh_group`] for one run from [`skills_sh_run`], one result
/// per request. A failure before any row, such as a busy lease, is each
/// request's result.
fn update_skills_sh_run(
    rt: &Runtime,
    ctx: &OpContext,
    run: &[UpdateRequest],
    on_tool_returned: &mut dyn FnMut(&UpdateRequest),
) -> Vec<Result<UpdateOutcome, CoreError>> {
    let batch: Vec<&UpdateRequest> = run.iter().collect();
    // Each skill files its own `Operation::Update` record in a single
    // update; the run files one for the call it shares.
    match rt.run(Operation::Update, ctx, || {
        update_skills_sh_group(rt, ctx, &batch, on_tool_returned)
    }) {
        Ok(outcomes) => outcomes,
        Err(e) => run.iter().map(|_| Err(e.for_each_item())).collect(),
    }
}

/// One scope's `SkillsSh` updates under one lease: each skill is checked
/// and recorded (backup and lock row) first, then one CLI call updates them
/// all, then each skill is checked and finished on its own, so each keeps
/// its own undo. A failed call fails every row, as a failed single update
/// does.
fn update_skills_sh_group(
    rt: &Runtime,
    ctx: &OpContext,
    batch: &[&UpdateRequest],
    on_tool_returned: &mut dyn FnMut(&UpdateRequest),
) -> Result<Vec<Result<UpdateOutcome, CoreError>>, CoreError> {
    ctx.checkpoint()?;
    let clock = rt.ports.clock.as_ref();
    let op_start = clock.monotonic();
    let step_start = clock.monotonic();
    let names: Vec<SkillName> = batch.iter().map(|req| req.skill.clone()).collect();
    let session = MutationSession::begin_for(rt, ctx, &names);
    ctx.take_timing();
    let mut session = session?;
    let begin_step = crate::timing::step(clock, "begin_session", step_start);

    let step_start = clock.monotonic();
    let mut results: Vec<Option<Result<UpdateOutcome, CoreError>>> =
        batch.iter().map(|_| None).collect();
    let mut prepared: Vec<(usize, PreparedUpdate, Vec<PathBuf>)> = Vec::new();
    for (index, req) in batch.iter().enumerate() {
        let ready = refuse_parked(rt, req)
            .and_then(|()| prepare_update(rt, &mut session, req, None, &mut |_| {}));
        match ready {
            Ok(ready) => {
                let held_before = harness_dirs_holding(rt, &req.scope, &req.skill);
                prepared.push((index, ready, held_before));
            }
            Err(e) => results[index] = Some(Err(e)),
        }
    }
    // Again right before the one CLI call: preparing the later skills took
    // time, and a skill's backup does not hold an edit saved since.
    let mut ready = Vec::with_capacity(prepared.len());
    for (index, prepared_skill, held_before) in prepared {
        let listed_now = replaced_folders(
            rt,
            batch[index],
            &prepared_skill.destination,
            &prepared_skill.others,
        );
        match refuse_changed_folders(rt, batch[index], &listed_now, &prepared_skill.others) {
            Ok(()) => ready.push((index, prepared_skill, held_before)),
            Err(changed) => {
                results[index] = Some(finish_update(
                    rt,
                    &mut session,
                    batch[index],
                    prepared_skill,
                    Err(changed),
                ));
            }
        }
    }
    let prepared = ready;
    if !prepared.is_empty() {
        let skills: Vec<SkillName> = prepared
            .iter()
            .map(|(index, _, _)| batch[*index].skill.clone())
            .collect();
        let called = run_skills_update(rt, ctx, &skills, &batch[0].scope);
        let kept: Vec<_> = prepared
            .iter()
            .map(|(_, ready, _)| ready.settings.keep(rt, ctx, &session))
            .collect();
        if called.is_ok() {
            for (index, _, _) in &prepared {
                on_tool_returned(batch[*index]);
            }
        }
        for ((index, ready, held_before), kept) in prepared.into_iter().zip(kept) {
            let req = batch[index];
            // Also after a failed run: it can add links before it fails.
            let cleaned = remove_links_the_cli_added(
                rt,
                &session.guard,
                &req.scope,
                &req.skill,
                &held_before,
            );
            let written = match &called {
                Err(e) => Err(e.for_each_item()),
                Ok(()) if rt.ports.fs.symlink_metadata(&ready.destination).is_err() => Err(
                    CoreError::new(ErrorCode::Io, "the CLI removed the expected destination")
                        .at(&ready.destination),
                ),
                Ok(()) => cleaned.and(kept).map(|()| None),
            };
            results[index] = Some(finish_update(rt, &mut session, req, ready, written));
        }
    }
    session.finish(rt, ctx);
    let write_step = crate::timing::step(clock, "write", step_start);
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "update",
        op_start,
        vec![begin_step, write_step],
    ));
    Ok(results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                Err(CoreError::new(
                    ErrorCode::Incomplete,
                    "the batched update left a skill without a result",
                ))
            })
        })
        .collect())
}

/// `npx skills update <skills>... --global|--project` once, with the
/// project as cwd for a project scope and the home otherwise, as
/// [`update_via_cli`] runs it for one skill.
fn run_skills_update(
    rt: &Runtime,
    ctx: &OpContext,
    skills: &[SkillName],
    scope: &RootScope,
) -> Result<(), CoreError> {
    let spawner = rt.ports.spawner.as_ref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "this host build has no process spawner; dotagents/skills.sh updates are not available",
        )
    })?;
    let (args, cwd) = update_cli_args_and_cwd(InstallMethod::SkillsSh, skills, scope);
    let cwd = cwd.or_else(|| Some(rt.scope.home.lexical.clone()));
    let spec = crate::skills_cli_agents::owner_tool_process(rt, args, cwd);
    let output = spawner.run(&spec, ctx.cancel.as_ref())?;
    if output.timed_out || output.status != Some(0) {
        return Err(cli_failure("skills update", &output));
    }
    Ok(())
}

fn update_all_body(
    rt: &Runtime,
    ctx: &OpContext,
    requests: &[UpdateRequest],
    on_outcome: &mut impl FnMut(usize, &Result<UpdateOutcome, CoreError>),
) -> UpdateAllOutcome {
    let clock = rt.ports.clock.as_ref();
    let start = clock.monotonic();
    let mut items = Vec::with_capacity(requests.len());
    let mut errors = BTreeMap::new();
    // One `dotagents install` refreshes every declared skill in its scope, and
    // that update's journal row already backs up their folders. Later
    // requests the install covered reuse its row instead of installing again.
    let mut installed: Vec<DotagentsBatch> = Vec::new();
    let mut not_run = Vec::new();
    let mut batched: Vec<Option<Result<UpdateOutcome, CoreError>>> =
        requests.iter().map(|_| None).collect();
    // What this batch's own updates left in the folders they replaced, so a
    // later request that also names one of them is not refused over a change
    // the batch itself made: a dotagents install rewrites every declared
    // skill of its scope, and `dotagents sync` declares skills.sh skills too.
    let mut batch_wrote: BTreeMap<PathBuf, String> = BTreeMap::new();
    for (index, original) in requests.iter().enumerate() {
        let req = &*with_batch_writes(original, &batch_wrote);
        // A run of skills.sh requests starts here: one `npx skills update`
        // for the whole run, in request order. Its outcomes are reported as
        // the loop reaches them, before the next run or request starts.
        let run = if batched[index].is_none() && !ctx.cancel.is_cancelled() {
            skills_sh_run(requests, index)
        } else {
            0
        };
        if run > 1 {
            let members: Vec<UpdateRequest> = requests[index..index + run]
                .iter()
                .map(|member| with_batch_writes(member, &batch_wrote).into_owned())
                .collect();
            let outcomes = update_skills_sh_run(rt, ctx, &members, &mut |written| {
                record_batch_writes(rt, written, &mut batch_wrote);
            });
            for (slot, outcome) in batched[index..index + run].iter_mut().zip(outcomes) {
                *slot = Some(outcome);
            }
        }
        let is_dotagents = req.method == InstallMethod::Dotagents;
        let result = if let Some(done) = batched[index].take() {
            // The batch wrote this scope, so a cached dotagents install no
            // longer describes it.
            installed.retain(|batch| batch.scope != req.scope);
            done
        } else if let Some(covered) = cover_under_lease(&installed, rt, req) {
            // Already refreshed by a finished install, so cancel must still report it.
            covered
        } else {
            // Checked only between requests: a running install is never killed,
            // because a half-written skill is worse than a slow stop.
            if ctx.cancel.is_cancelled() {
                not_run.push(req.skill.clone());
                continue;
            }
            let mut hashes_before = BTreeMap::new();
            let mut snapshot = None;
            let result = update_then_release(rt, ctx, req, None, &mut |stage| match stage {
                UpdateStage::DotagentsPlanned(plan) => {
                    hashes_before = hash_later_dotagents(
                        rt,
                        &requests[index + 1..],
                        &req.scope,
                        &plan.declared,
                    );
                }
                // First thing after the tool returns, under the lease. A
                // request that reuses this install later writes nothing and
                // records nothing. A `Copy` update does more work between
                // its swap and this point, so it records nothing either: a
                // later request that names its folder is compared with what
                // the user confirmed, and can only be refused.
                UpdateStage::ToolReturned if req.method != InstallMethod::Copy => {
                    record_batch_writes(rt, req, &mut batch_wrote);
                }
                UpdateStage::Written if is_dotagents => {
                    snapshot = Some((
                        hash_after_install(rt, &req.scope, &hashes_before),
                        read_dotagents_files(rt, &req.scope),
                    ));
                }
                UpdateStage::ToolReturned | UpdateStage::Written => {}
            });
            // Any other write in the scope (another method, a failed or pinned
            // install) may have changed what the cached install left behind.
            installed.retain(|batch| batch.scope != req.scope);
            if let (Some((hashes_after, files_after)), Ok(outcome)) = (snapshot, &result) {
                installed.push(DotagentsBatch {
                    scope: req.scope.clone(),
                    event_id: outcome.event_id.clone(),
                    hashes_before,
                    hashes_after,
                    files_after,
                });
            }
            result
        };
        on_outcome(index, &result);
        match result {
            Ok(outcome) => items.push(UpdateAllItem {
                skill: req.skill.clone(),
                error: None,
                target_path: None,
                outcome: Some(outcome),
            }),
            Err(e) => {
                errors.insert(req.skill.0.clone(), e.text());
                items.push(UpdateAllItem {
                    skill: req.skill.clone(),
                    target_path: Some(
                        rt.scope
                            .display_path(&shared_root(rt, &req.scope).join(&req.skill.0)),
                    ),
                    error: Some(e.sanitized(&rt.scope)),
                    outcome: None,
                });
            }
        }
    }
    ctx.record_timing(crate::timing::op_timing(
        clock,
        "update_all",
        start,
        Vec::new(),
    ));
    UpdateAllOutcome {
        items,
        errors,
        not_run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ProjectRef;

    /// `update_cli_args_and_cwd_builds_skills_update_or_dotagents_install_and_never_dotagents_add`:
    /// table test over {global, project} x {`SkillsSh`, `Dotagents`}. Fails
    /// if dotagents ever goes back to `add`, which breaks on repos whose
    /// marketplace lists `"source": "./"`, or if the project scope loses its
    /// `--project` flag or its cwd.
    #[test]
    fn update_cli_args_and_cwd_builds_skills_update_or_dotagents_install_and_never_dotagents_add() {
        let skill = SkillName("alpha".to_string());
        let project = RootScope::Project(ProjectRef(PathBuf::from("/proj")));

        type Case<'a> = (
            &'a str,
            InstallMethod,
            &'a RootScope,
            Vec<&'a str>,
            Option<PathBuf>,
        );
        let cases: Vec<Case> = vec![
            (
                "skills.sh global",
                InstallMethod::SkillsSh,
                &RootScope::Global,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "update",
                    "alpha",
                    "--global",
                ],
                None,
            ),
            (
                "skills.sh project",
                InstallMethod::SkillsSh,
                &project,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "update",
                    "alpha",
                    "--project",
                ],
                Some(PathBuf::from("/proj")),
            ),
            (
                "dotagents global",
                InstallMethod::Dotagents,
                &RootScope::Global,
                vec!["-y", "@sentry/dotagents", "install"],
                None,
            ),
            (
                "dotagents project",
                InstallMethod::Dotagents,
                &project,
                vec!["-y", "@sentry/dotagents", "--project", "install"],
                Some(PathBuf::from("/proj")),
            ),
        ];

        for (label, method, scope, expected_args, expected_cwd) in cases {
            let (args, cwd) = update_cli_args_and_cwd(method, std::slice::from_ref(&skill), scope);
            let expected_args: Vec<String> = expected_args.into_iter().map(String::from).collect();
            assert_eq!(args, expected_args, "{label}: argv");
            assert_eq!(cwd, expected_cwd, "{label}: cwd");
        }
    }
}
