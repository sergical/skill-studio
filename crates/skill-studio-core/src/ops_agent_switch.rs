//! Turns one skill off or on for one agent through that agent's own setting:
//! Codex `[[skills.config]]`, Claude Code `skillOverrides`, `OpenCode`
//! `permission.skill`, pi `skills` and Grok Build `[skills] disabled`. The
//! skill's files, its other readers and its updates stay as they are.
//!
//! A global skill goes off by name, so every global copy of it goes. A
//! project copy has a switch only in Codex, by path.
//!
//! Undo (`ops_undo_move`) reverses the entries a change took out and put in,
//! in the file it wrote, instead of putting a saved file back: agents write
//! these files too, so an old copy would lose edits.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent_settings_entries::{lines, CodexRow, Edits, Entry, SettingsEntries};
use crate::dto::{DeploymentDto, InstalledSkillDto};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventRecord};
use crate::harness::deployment_visible_to;
use crate::harness_switch::{self, AgentRules, SkillCopy};
use crate::identity::{AgentId, EventId, RootKind, RootScope, SkillName};
use crate::listing_setting_edit as settings;
use crate::ports::{MutationSession, OpContext, Runtime};

/// The `permission.skill` value that hides a skill from `OpenCode`.
const OPENCODE_DENY: &str = "deny";

/// One skill's entry in one agent's settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Switch {
    pub(crate) agent: AgentId,
    pub(crate) skill: SkillName,
    /// Every global copy the agent reads, or the one project copy.
    copies: Vec<SwitchCopy>,
    /// The rule names the copy's `SKILL.md`, not the skill: Codex, for a
    /// project copy.
    by_path: bool,
    /// The project of a project copy.
    project: Option<PathBuf>,
}

/// One copy, as an agent's settings can name it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SwitchCopy {
    dir: PathBuf,
    /// `name` in the copy's header.
    header: Option<String>,
}

impl Switch {
    /// The switch that hides `copy` from `agent`, or `None` when that agent
    /// has no switch of its own or does not read the copy. The agents but
    /// Codex go by name only, so for them a project copy has none.
    pub(crate) fn find(
        rt: &Runtime,
        skill: &InstalledSkillDto,
        copy: &DeploymentDto,
        agent: &AgentId,
    ) -> Option<Self> {
        harness_switch::settings_file(agent)?;
        let global = copy.root.scope == RootScope::Global;
        if !(global || agent.as_str() == AgentId::CODEX) {
            return None;
        }
        let facts = rt.ports.catalog.get(agent)?;
        let reads = |other: &&DeploymentDto| {
            other.plugin.is_none()
                && other.root.kind != RootKind::Parked
                && !other.symlink_is_broken
                && deployment_visible_to(other, facts)
        };
        let files = files_of(copy);
        if copy.plugin.is_some()
            || copy.root.kind == RootKind::Parked
            || !skill
                .deployments
                .iter()
                .filter(reads)
                .any(|other| files_of(other) == files)
        {
            return None;
        }
        let as_copy = |other: &DeploymentDto, dir: &Path| SwitchCopy {
            dir: dir.to_path_buf(),
            header: crate::ops::skill_copy(other).header.map(str::to_owned),
        };
        Some(Self {
            agent: agent.clone(),
            skill: skill.name.clone(),
            copies: if global {
                skill
                    .deployments
                    .iter()
                    .filter(reads)
                    .filter(|other| other.root.scope == RootScope::Global)
                    .map(|other| as_copy(other, &other.path))
                    .collect()
            } else {
                vec![as_copy(copy, files)]
            },
            by_path: !global,
            project: match &copy.root.scope {
                RootScope::Global => None,
                RootScope::Project(project) => Some(project.0.clone()),
            },
        })
    }

    /// The settings file this switch edits.
    pub(crate) fn file(&self, rt: &Runtime) -> PathBuf {
        rt.scope.global_root_path(Path::new(
            harness_switch::settings_file(&self.agent).unwrap_or_default(),
        ))
    }

    /// Every name the skill goes by: its folder's, and each copy's header
    /// name where that differs. Agents differ in which of the two they match.
    fn names(&self) -> Vec<String> {
        let mut names = vec![self.skill.0.clone()];
        for header in self.copies.iter().filter_map(|copy| copy.header.as_deref()) {
            let name = if self.agent.as_str() == AgentId::GROK_BUILD {
                harness_switch::grok_name(header)
            } else {
                header.trim().to_owned()
            };
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    fn skill_mds(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.copies.iter().map(|copy| copy.dir.join("SKILL.md"))
    }

    /// The entries that turn the skill off.
    fn off_entries(&self) -> Vec<Entry> {
        if self.by_path {
            return self
                .skill_mds()
                .map(|path| Entry::Row(CodexRow::off("path", &path.to_string_lossy())))
                .collect();
        }
        self.names()
            .into_iter()
            .map(|name| match self.agent.as_str() {
                AgentId::CODEX => Entry::Row(CodexRow::off("name", &name)),
                AgentId::PI => Entry::Item(format!("!{name}")),
                AgentId::GROK_BUILD => Entry::Item(name),
                AgentId::CLAUDE_CODE => {
                    Entry::Choice(name, harness_switch::CLAUDE_SKILL_OVERRIDE_OFF.into())
                }
                _ => Entry::Choice(name, OPENCODE_DENY.into()),
            })
            .collect()
    }

    /// Whether the agent's settings hide every copy now.
    pub(crate) fn is_off(&self, rt: &Runtime) -> bool {
        self.is_set_in(rt, &current_text(rt, &self.file(rt)), true)
    }

    /// For each copy, whether the settings in `text` hide it.
    fn hidden_in(&self, rt: &Runtime, text: &[u8]) -> Vec<bool> {
        let rules = AgentRules::parse(self.agent.as_str(), text);
        self.copies
            .iter()
            .map(|copy| {
                rules.as_ref().is_some_and(|rules| {
                    rules.hides(
                        rt.ports.fs.as_ref(),
                        &SkillCopy {
                            dir: &copy.dir,
                            header: copy.header.as_deref(),
                            global: self.project.is_none(),
                        },
                    )
                })
            })
            .collect()
    }

    /// Whether the settings in `text` leave the skill `off`, or on.
    fn is_set_in(&self, rt: &Runtime, text: &[u8], off: bool) -> bool {
        self.hidden_in(rt, text).iter().all(|hidden| *hidden == off)
    }

    /// The bytes to write over `old` so the skill is off, or on again, and the
    /// edits that make them. Fails when another rule in the file would still
    /// decide otherwise. Turning off takes the skill's other entries out too,
    /// such as a `name-only` choice.
    fn edit(&self, rt: &Runtime, old: &[u8], off: bool) -> Result<(Vec<u8>, Edits), CoreError> {
        let file = self.file(rt);
        let fs = rt.ports.fs.as_ref();
        let form = |path: &Path| crate::ops::codex_path_form(fs, path);
        let paths: Vec<PathBuf> = self.skill_mds().map(|path| form(&path)).collect();
        let names = self.names();
        let is_name = |name: &str| !self.by_path && names.iter().any(|each| each == name);
        let is_about_the_skill = |entry: &Entry| match entry {
            Entry::Row(row) => {
                let path = row.path.as_deref().map(|path| form(Path::new(path)));
                path.is_some_and(|path| paths.contains(&path))
                    || row.name.as_deref().map(str::trim).is_some_and(is_name)
            }
            Entry::Item(item) if self.agent.as_str() == AgentId::PI => {
                // `pi config` writes `-path`.
                item.strip_prefix('!').is_some_and(is_name)
                    || item.strip_prefix('-').is_some_and(|path| {
                        self.copies
                            .iter()
                            .any(|copy| harness_switch::pi_path_is(path, &copy.dir))
                    })
            }
            Entry::Item(name) | Entry::Choice(name, _) => is_name(name),
        };
        let edited = || -> Result<(Vec<u8>, Edits), String> {
            let mut entries = SettingsEntries::parse(self.agent.as_str(), old)?;
            let removed = entries.take(is_about_the_skill)?;
            let added = if off { self.off_entries() } else { Vec::new() };
            for entry in &added {
                entries.put(entry)?;
            }
            Ok((entries.into_bytes()?, Edits { removed, added }))
        };
        let (next, edits) = edited().map_err(|why| edit_by_hand(&file, &why))?;
        if !self.is_set_in(rt, &next, off) {
            return Err(edit_by_hand(&file, "Another rule decides this skill"));
        }
        Ok((next, edits))
    }

    /// Why Skill Studio may not write the settings file, if it may not.
    fn closed(&self, rt: &Runtime, off: bool) -> Option<CoreError> {
        let verb = if off { "Add" } else { "Remove" };
        let rule = lines(self.agent.as_str(), &self.off_entries());
        closed_file(rt, &self.agent, &self.file(rt), &format!("{verb} {rule}"))
    }

    /// Why this switch cannot be set from here, if it cannot.
    pub(crate) fn refusal(&self, rt: &Runtime, off: bool) -> Option<CoreError> {
        self.closed(rt, off)
            .or_else(|| self.edit(rt, &current_text(rt, &self.file(rt)), off).err())
    }

    /// Turns the skill off or on for the agent. `None` when it already is.
    pub(crate) fn set(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        off: bool,
    ) -> Result<Option<EventId>, CoreError> {
        let session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&self.skill))?;
        let file = self.file(rt);
        if self.is_set_in(rt, &current_text(rt, &file), off) && !only_jsonc(rt, &self.agent, &file)
        {
            return Ok(None);
        }
        if let Some(closed) = self.closed(rt, off) {
            return Err(closed);
        }
        let old = settings::file_contents(rt, &file)?;
        let (next, edits) = self.edit(rt, old.as_deref().unwrap_or_default(), off)?;
        let draft = EventDraft {
            kind: if off {
                EventKind::AgentSwitchOff
            } else {
                EventKind::AgentSwitchOn
            },
            skill: self.skill.clone(),
            harness: Some(self.agent.clone()),
            scope: Some(
                if self.project.is_some() {
                    "project"
                } else {
                    "global"
                }
                .to_owned(),
            ),
            project_path: self.project.clone(),
            payload: serde_json::json!({
                "file": file,
                "skill_md": self.skill_mds().next(),
                "edits": edits,
            }),
            inverse: None,
            backup_dir: None,
        };
        write_change(rt, ctx, session, &draft, &file, old.as_deref(), &next).map(Some)
    }
}

/// The switches one call sets for one agent. Each is checked against the
/// settings as the ones before it leave them, because one rule by name can
/// decide several copies.
pub(crate) struct SwitchPlan {
    off: bool,
    /// The settings file with the planned switches set. `None` before the
    /// first.
    text: Option<Vec<u8>>,
}

impl SwitchPlan {
    pub(crate) fn new(off: bool) -> Self {
        Self { off, text: None }
    }

    /// Plans `switch`. False when the skill is already as asked by then.
    pub(crate) fn add(&mut self, rt: &Runtime, switch: &Switch) -> Result<bool, CoreError> {
        let file = switch.file(rt);
        let text = self.text.get_or_insert_with(|| current_text(rt, &file));
        if switch.is_set_in(rt, text, self.off) && !only_jsonc(rt, &switch.agent, &file) {
            return Ok(false);
        }
        if let Some(closed) = switch.closed(rt, self.off) {
            return Err(closed);
        }
        *text = switch.edit(rt, text, self.off)?.0;
        Ok(true)
    }

    /// Whether the planned switches hide `copy` from `agent` too.
    pub(crate) fn hides(&self, rt: &Runtime, agent: &AgentId, copy: &DeploymentDto) -> bool {
        self.text
            .as_deref()
            .and_then(|text| AgentRules::parse(agent.as_str(), text))
            .is_some_and(|rules| rules.hides(rt.ports.fs.as_ref(), &crate::ops::skill_copy(copy)))
    }
}

/// What `file` holds now; empty when it is not there or cannot be read.
fn current_text(rt: &Runtime, file: &Path) -> Vec<u8> {
    settings::file_contents(rt, file)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn edit_by_hand(file: &Path, why: &str) -> CoreError {
    CoreError::new(
        ErrorCode::Unsupported,
        format!("{why} in {}. Edit it by hand.", file.display()),
    )
}

/// Why Skill Studio may not write `file`, the settings of `agent`, if it may
/// not. `by_hand` is the edit to make there instead.
fn closed_file(rt: &Runtime, agent: &AgentId, file: &Path, by_hand: &str) -> Option<CoreError> {
    let why = if let Some(source) = chezmoi_whole_file(rt, file) {
        format!(
            "chezmoi manages {}. {by_hand} in {}, then apply it.",
            file.display(),
            source.display()
        )
    } else if settings::editable_path(rt, file).is_none() {
        format!(
            "Skill Studio cannot change {}: it is read-only, a link or outside the home folder. {by_hand} there by hand.",
            file.display()
        )
    } else if only_jsonc(rt, agent, file) {
        format!("OpenCode's settings are in opencode.jsonc. {by_hand} there by hand.")
    } else {
        return None;
    };
    Some(CoreError::new(ErrorCode::Unsupported, why))
}

/// Whether the settings of `agent` next to `file` are in a format Skill
/// Studio does not read.
fn only_jsonc(rt: &Runtime, agent: &AgentId, file: &Path) -> bool {
    agent.as_str() == AgentId::OPEN_CODE
        && file.parent().is_some_and(|dir| {
            crate::opencode_config::detect_config_kind(rt.ports.fs.as_ref(), dir)
                == Some(crate::opencode_config::OpencodeConfigKind::Jsonc)
        })
}

/// Records `draft` and writes `next` over `file`, which held `old`.
fn write_change(
    rt: &Runtime,
    ctx: &OpContext,
    mut session: MutationSession,
    draft: &EventDraft,
    file: &Path,
    old: Option<&[u8]>,
    next: &[u8],
) -> Result<EventId, CoreError> {
    let id = rt.ports.ids.next_event_id();
    session.store.record(&session.guard, &id, draft)?;
    settings::write(rt, &mut session, &id, file, old, next)?;
    session.finish(rt, ctx);
    Ok(id)
}

/// Whether `row` is one of this module's changes.
pub(crate) fn is_switch(row: &EventRecord) -> bool {
    matches!(
        row.kind(),
        Some(EventKind::AgentSwitchOff | EventKind::AgentSwitchOn)
    )
}

/// The agent, settings file and edits that `row` recorded. A row with no
/// `edits` is from a release that made one edit: the skill's path for Codex,
/// or its folder name, where `before` holds the choice it replaced.
fn recorded(row: &EventRecord) -> Option<(&AgentId, PathBuf, Edits)> {
    let agent = row.harness.as_ref()?;
    let file = PathBuf::from(row.payload["file"].as_str()?);
    if let Some(edits) = row.payload.get("edits") {
        return Some((agent, file, serde_json::from_value(edits.clone()).ok()?));
    }
    let choice = |value: Value| Entry::Choice(row.skill.0.clone(), value);
    let rule = match agent.as_str() {
        AgentId::CODEX => Entry::Row(CodexRow::off("path", row.payload["skill_md"].as_str()?)),
        AgentId::CLAUDE_CODE => choice(harness_switch::CLAUDE_SKILL_OVERRIDE_OFF.into()),
        AgentId::OPEN_CODE => choice(OPENCODE_DENY.into()),
        _ => return None,
    };
    let before = Some(&row.payload["before"])
        .filter(|value| value.is_string())
        .map(|value| choice(value.clone()));
    let edits = if row.kind() == Some(EventKind::AgentSwitchOff) {
        Edits {
            removed: before.into_iter().collect(),
            added: vec![rule],
        }
    } else {
        Edits {
            removed: vec![before.unwrap_or(rule)],
            added: Vec::new(),
        }
    };
    Some((agent, file, edits))
}

/// Whether `newer` set the same entry as `row` the other way.
pub(crate) fn reverses(row: &EventRecord, newer: &EventRecord) -> bool {
    is_switch(row)
        && is_switch(newer)
        && newer.kind != row.kind
        && newer.skill == row.skill
        && newer.project_path == row.project_path
        && recorded(newer).zip(recorded(row)).is_some_and(
            |((agent, file, edits), (row_agent, row_file, row_edits))| {
                agent == row_agent && file == row_file && edits.overlaps(&row_edits)
            },
        )
}

/// Reverses the edits `row` recorded, in the file it recorded: the process
/// that made them may have had another home for the agent than this one.
/// `None` when they are already reversed.
pub(crate) fn reverse(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
) -> Result<Option<(EventId, PathBuf)>, CoreError> {
    let (agent, file, made) = recorded(row).ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("The {} of {} names no agent setting.", row.kind, row.skill),
        )
    })?;
    let session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&row.skill))?;
    let old = settings::file_contents(rt, &file)?;
    let (next, edits) = made
        .reverse_in(agent.as_str(), old.as_deref().unwrap_or_default())
        .map_err(|why| edit_by_hand(&file, &why))?;
    if edits.is_empty() && !only_jsonc(rt, agent, &file) {
        return Ok(None);
    }
    if let Some(closed) = closed_file(rt, agent, &file, &made.reverse_by_hand(agent.as_str())) {
        return Err(closed);
    }
    let draft = EventDraft {
        kind: if row.kind() == Some(EventKind::AgentSwitchOff) {
            EventKind::AgentSwitchOn
        } else {
            EventKind::AgentSwitchOff
        },
        skill: row.skill.clone(),
        harness: row.harness.clone(),
        scope: row.scope.clone(),
        project_path: row.project_path.clone(),
        payload: serde_json::json!({
            "file": file,
            "skill_md": row.payload["skill_md"],
            "edits": edits,
        }),
        inverse: None,
        backup_dir: None,
    };
    let id = write_change(rt, ctx, session, &draft, &file, old.as_deref(), &next)?;
    Ok(Some((id, file)))
}

fn files_of(copy: &DeploymentDto) -> &Path {
    copy.resolved_path.as_deref().unwrap_or(&copy.path)
}

/// The chezmoi source that renders all of `file`. A `modify_` script only
/// edits what the agent wrote, so it keeps a switch set here.
fn chezmoi_whole_file(rt: &Runtime, file: &Path) -> Option<PathBuf> {
    crate::listing_visibility::chezmoi_source(rt, file).filter(|source| {
        !source
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("modify_"))
    })
}
