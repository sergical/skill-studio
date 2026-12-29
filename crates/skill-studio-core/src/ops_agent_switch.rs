//! Turns one skill off or on for one agent through that agent's own setting:
//! Codex `[[skills.config]]`, Claude Code `skillOverrides`, `OpenCode`
//! `permission.skill`, pi `skills` and Grok Build `[skills] disabled`. The
//! skill's files, its other readers and its updates stay as they are.
//!
//! A global skill goes off by name, so every global copy of it goes. A
//! project copy has a switch only in Codex, by path.
//!
//! Undo makes the opposite edit (`ops_undo_move`) instead of putting a saved
//! file back: agents write these files too, so an old copy would lose edits.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::dto::{DeploymentDto, InstalledSkillDto};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventRecord};
use crate::harness::deployment_visible_to;
use crate::harness_switch::{self, AgentRules, SkillCopy};
use crate::identity::{AgentId, EventId, RootKind, RootScope, SkillName};
use crate::listing_setting_edit as settings;
use crate::ports::{MutationSession, OpContext, Runtime};

/// One skill's entry in one agent's settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Switch {
    pub(crate) agent: AgentId,
    pub(crate) skill: SkillName,
    /// Every global copy the agent reads, or the one project copy.
    copies: Vec<SwitchCopy>,
    /// The rule names the copy's `SKILL.md`, not the skill: Codex, for a
    /// project copy and for changes an older build recorded.
    by_path: bool,
    /// The project of a project copy.
    project: Option<PathBuf>,
}

/// One copy, as an agent's settings can name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    /// The change `row` recorded. A row with no `copies` is from a build that
    /// wrote the skill's folder name, and for Codex the path.
    fn recorded(row: &EventRecord) -> Option<Self> {
        let agent = row.harness.clone()?;
        let copies = row.payload.get("copies");
        Some(Self {
            by_path: agent.as_str() == AgentId::CODEX
                && (row.project_path.is_some() || copies.is_none()),
            copies: match copies {
                Some(copies) => serde_json::from_value(copies.clone()).ok()?,
                None => vec![SwitchCopy {
                    dir: Path::new(row.payload["skill_md"].as_str()?)
                        .parent()?
                        .to_path_buf(),
                    header: None,
                }],
            },
            agent,
            skill: row.skill.clone(),
            project: row.project_path.clone(),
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

    /// Codex's rows that turn the skill off: selector key and value.
    fn codex_rows(&self) -> Vec<(&'static str, String)> {
        if self.by_path {
            self.skill_mds()
                .map(|path| ("path", path.to_string_lossy().into_owned()))
                .collect()
        } else {
            self.names()
                .into_iter()
                .map(|name| ("name", name))
                .collect()
        }
    }

    /// The lines that turn the skill off, for a file the user must edit.
    fn rule(&self) -> String {
        let names = self.names();
        let each = |line: &dyn Fn(&str) -> String| {
            names
                .iter()
                .map(|name| line(name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        match self.agent.as_str() {
            AgentId::CODEX => self
                .codex_rows()
                .iter()
                .map(|(key, value)| {
                    format!("[[skills.config]]\n{key} = \"{value}\"\nenabled = false\n")
                })
                .collect::<Vec<_>>()
                .concat(),
            AgentId::CLAUDE_CODE => format!(
                "\"skillOverrides\": {{{}}}",
                each(&|name| format!("\"{name}\": \"off\""))
            ),
            AgentId::PI => format!("\"skills\": [{}]", each(&|name| format!("\"!{name}\""))),
            AgentId::GROK_BUILD => format!(
                "[skills]\ndisabled = [{}]\n",
                each(&|name| format!("\"{name}\""))
            ),
            _ => format!(
                "\"permission\": {{\"skill\": {{{}}}}}",
                each(&|name| format!("\"{name}\": \"deny\""))
            ),
        }
    }

    /// Whether the agent's settings hide every copy now.
    pub(crate) fn is_off(&self, rt: &Runtime) -> bool {
        self.hidden_now(rt).all(|hidden| hidden)
    }

    /// Whether the agent's settings hide a copy now, so there is something to
    /// turn on.
    pub(crate) fn hides_a_copy(&self, rt: &Runtime) -> bool {
        self.hidden_now(rt).any(|hidden| hidden)
    }

    fn hidden_now(&self, rt: &Runtime) -> impl Iterator<Item = bool> {
        let text = settings::file_contents(rt, &self.file(rt)).ok().flatten();
        self.hidden_in(rt, text.as_deref().unwrap_or_default())
            .into_iter()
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

    /// Where Claude Code and `OpenCode` keep one choice per name.
    fn choices_path(&self) -> Option<&'static [&'static str]> {
        match self.agent.as_str() {
            AgentId::CLAUDE_CODE => Some(&["skillOverrides"]),
            AgentId::OPEN_CODE => Some(&["permission", "skill"]),
            _ => None,
        }
    }

    /// The choices `text` holds for this skill's names.
    fn choices_in(&self, text: &[u8]) -> Map<String, Value> {
        let choices = || {
            let root: Value = serde_json::from_slice(text).ok()?;
            let rules = self
                .choices_path()?
                .iter()
                .try_fold(&root, |value, key| value.get(*key))?;
            Some(
                self.names()
                    .into_iter()
                    .filter_map(|name| Some((name.clone(), rules.get(&name)?.clone())))
                    .collect(),
            )
        };
        choices().unwrap_or_default()
    }

    /// The bytes to write over `old` so the skill is off, or on again.
    /// Fails when another rule in the file would still decide otherwise.
    /// `before` holds the choices an undo puts back, such as `name-only`.
    fn edit(
        &self,
        rt: &Runtime,
        old: Option<&[u8]>,
        off: bool,
        before: &Map<String, Value>,
    ) -> Result<Vec<u8>, CoreError> {
        let file = self.file(rt);
        let by_hand = |why: &str| {
            CoreError::new(
                ErrorCode::Unsupported,
                format!("{why} in {}. Edit it by hand.", file.display()),
            )
        };
        let next = if matches!(self.agent.as_str(), AgentId::CODEX | AgentId::GROK_BUILD) {
            let mut doc = std::str::from_utf8(old.unwrap_or_default())
                .ok()
                .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
                .ok_or_else(|| by_hand("Skill Studio cannot read the TOML"))?;
            if self.agent.as_str() == AgentId::CODEX {
                self.edit_codex(rt, &mut doc, off).ok_or_else(|| {
                    by_hand("Skill Studio cannot edit `skills.config` as written")
                })?;
            } else {
                self.edit_grok(&mut doc, off).ok_or_else(|| {
                    by_hand("Skill Studio cannot edit `skills.disabled` as written")
                })?;
            }
            doc.to_string().into_bytes()
        } else {
            let mut root: Map<String, Value> = match old {
                Some(text) => serde_json::from_slice(text)
                    .map_err(|_| by_hand("Skill Studio cannot read the JSON"))?,
                None => Map::new(),
            };
            match self.choices_path() {
                Some(path) => self
                    .edit_choices(&mut root, path, off, before)
                    .map_err(|key| by_hand(&format!("`{key}` is not a list of rules")))?,
                None => self
                    .edit_pi(&mut root, off)
                    .ok_or_else(|| by_hand("`skills` is not a list"))?,
            }
            let mut bytes = serde_json::to_vec_pretty(&root)
                .map_err(|e| CoreError::new(ErrorCode::Internal, e.to_string()))?;
            bytes.push(b'\n');
            bytes
        };
        if !self.is_set_in(rt, &next, off) {
            return Err(by_hand("Another rule decides this skill"));
        }
        Ok(next)
    }

    /// Takes out every row for this skill, by name or by one of its paths,
    /// and adds the rows that turn it off. `None` when `skills.config` is not
    /// written as `[[skills.config]]`.
    fn edit_codex(&self, rt: &Runtime, doc: &mut toml_edit::DocumentMut, off: bool) -> Option<()> {
        let skills = doc.entry("skills").or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            toml_edit::Item::Table(table)
        });
        let rows = skills
            .as_table_mut()?
            .entry("config")
            .or_insert_with(|| toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new()))
            .as_array_of_tables_mut()?;
        let fs = rt.ports.fs.as_ref();
        let form = |path: &Path| crate::ops::codex_path_form(fs, path);
        let paths: Vec<PathBuf> = self.skill_mds().map(|path| form(&path)).collect();
        let names = if self.by_path {
            Vec::new()
        } else {
            self.names()
        };
        rows.retain(|row| {
            let selector = |key| row.get(key).and_then(toml_edit::Item::as_str);
            !selector("path").is_some_and(|path| paths.contains(&form(Path::new(path))))
                && !selector("name").is_some_and(|name| names.iter().any(|n| n == name.trim()))
        });
        if off {
            for (key, value) in self.codex_rows() {
                let mut row = toml_edit::Table::new();
                row[key] = toml_edit::value(value);
                row["enabled"] = toml_edit::value(false);
                rows.push(row);
            }
        }
        Some(())
    }

    /// Sets the skill's names in `[skills] disabled`. `None` when that is not
    /// a list.
    fn edit_grok(&self, doc: &mut toml_edit::DocumentMut, off: bool) -> Option<()> {
        let names = self.names();
        let skills = doc
            .entry("skills")
            .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
            .as_table_like_mut()?;
        let disabled = skills
            .entry("disabled")
            .or_insert_with(|| toml_edit::value(toml_edit::Array::new()))
            .as_array_mut()?;
        disabled.retain(|name| {
            name.as_str()
                .is_none_or(|name| !names.iter().any(|each| each == name))
        });
        if off {
            disabled.extend(names);
        }
        if disabled.is_empty() {
            skills.remove("disabled");
        }
        if skills.is_empty() {
            doc.remove("skills");
        }
        Some(())
    }

    /// Sets the skill's `!name` entries in pi's `skills`. `None` when that is
    /// not a list.
    fn edit_pi(&self, root: &mut Map<String, Value>, off: bool) -> Option<()> {
        let names = self.names();
        let entries = root
            .entry("skills")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()?;
        entries.retain(|entry| {
            let entry = entry.as_str().unwrap_or_default();
            // `pi config` writes `-path`.
            let by_path = entry.strip_prefix('-').is_some_and(|path| {
                self.copies
                    .iter()
                    .any(|copy| harness_switch::pi_path_is(path, &copy.dir))
            });
            !by_path
                && !entry
                    .strip_prefix('!')
                    .is_some_and(|name| names.iter().any(|each| each == name))
        });
        if off {
            entries.extend(names.iter().map(|name| format!("!{name}").into()));
        }
        if entries.is_empty() {
            root.shift_remove("skills");
        }
        Some(())
    }

    /// Sets the choice for each of the skill's names under `path`. Fails with
    /// the key that does not hold choices.
    fn edit_choices(
        &self,
        root: &mut Map<String, Value>,
        path: &[&'static str],
        off: bool,
        before: &Map<String, Value>,
    ) -> Result<(), &'static str> {
        let mut rules = root;
        for key in path {
            let item = rules
                .entry(*key)
                .or_insert_with(|| Value::Object(Map::new()));
            // OpenCode also takes one word for every skill: `"skill": "ask"`.
            if let (Value::String(word), "skill") = (&*item, *key) {
                *item = serde_json::json!({ "*": word });
            }
            rules = item.as_object_mut().ok_or(*key)?;
        }
        let word = if self.agent.as_str() == AgentId::CLAUDE_CODE {
            harness_switch::CLAUDE_SKILL_OVERRIDE_OFF
        } else {
            "deny"
        };
        for name in self.names() {
            // The last match wins in OpenCode, so the rule goes at the end.
            rules.shift_remove(&name);
            if off {
                rules.insert(name, word.into());
            } else if let Some(before) = before.get(&name) {
                rules.insert(name, before.clone());
            }
        }
        Ok(())
    }

    /// Why this switch cannot be set from here, if it cannot.
    pub(crate) fn refusal(&self, rt: &Runtime, off: bool) -> Option<CoreError> {
        self.refusal_to(rt, off, &Map::new())
    }

    fn refusal_to(
        &self,
        rt: &Runtime,
        off: bool,
        before: &Map<String, Value>,
    ) -> Option<CoreError> {
        let file = self.file(rt);
        let unsupported = |message| Some(CoreError::new(ErrorCode::Unsupported, message));
        if let Some(source) = chezmoi_whole_file(rt, &file) {
            return unsupported(format!(
                "chezmoi manages {}. {} {} in {}, then apply it.",
                file.display(),
                if off { "Add" } else { "Remove" },
                self.rule(),
                source.display()
            ));
        }
        if settings::editable_path(rt, &file).is_none() {
            return unsupported(format!(
                "{} is read-only or a link, so Skill Studio cannot change it. {} {} there by hand.",
                file.display(),
                if off { "Add" } else { "Remove" },
                self.rule()
            ));
        }
        if self.only_jsonc(rt) {
            return unsupported(format!(
                "OpenCode's settings are in opencode.jsonc. {} {} there by hand.",
                if off { "Add" } else { "Remove" },
                self.rule()
            ));
        }
        settings::file_contents(rt, &file)
            .and_then(|old| self.edit(rt, old.as_deref(), off, before))
            .err()
    }

    /// Whether the agent's settings are in a format Skill Studio does not read.
    pub(crate) fn only_jsonc(&self, rt: &Runtime) -> bool {
        self.agent.as_str() == AgentId::OPEN_CODE
            && crate::opencode_config::detect_config_kind(rt.ports.fs.as_ref(), &opencode_dir(rt))
                == Some(crate::opencode_config::OpencodeConfigKind::Jsonc)
    }

    /// Turns the skill off or on for the agent. `None` when it already is.
    pub(crate) fn set(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        off: bool,
    ) -> Result<Option<EventId>, CoreError> {
        self.set_to(rt, ctx, off, &Map::new())
    }

    fn set_to(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        off: bool,
        before: &Map<String, Value>,
    ) -> Result<Option<EventId>, CoreError> {
        let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&self.skill))?;
        let set = if off {
            self.is_off(rt)
        } else {
            !self.hides_a_copy(rt)
        };
        if set && !self.only_jsonc(rt) {
            return Ok(None);
        }
        if let Some(refused) = self.refusal_to(rt, off, before) {
            return Err(refused);
        }
        let file = self.file(rt);
        let old = settings::file_contents(rt, &file)?;
        let next = self.edit(rt, old.as_deref(), off, before)?;
        let id = rt.ports.ids.next_event_id();
        session.store.record(
            &session.guard,
            &id,
            &EventDraft {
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
                    // Builds before `copies` undo by this one.
                    "skill_md": self.skill_mds().next(),
                    "copies": self.copies,
                    "before": self.choices_in(old.as_deref().unwrap_or_default()),
                }),
                inverse: None,
                backup_dir: None,
            },
        )?;
        settings::write(rt, &mut session, &id, &file, old.as_deref(), &next)?;
        session.finish(rt, ctx);
        Ok(Some(id))
    }
}

/// Whether `row` is one of this module's changes.
pub(crate) fn is_switch(row: &EventRecord) -> bool {
    matches!(
        row.kind(),
        Some(EventKind::AgentSwitchOff | EventKind::AgentSwitchOn)
    )
}

/// Whether `newer` set the same entry as `row` the other way.
pub(crate) fn reverses(row: &EventRecord, newer: &EventRecord) -> bool {
    is_switch(row)
        && is_switch(newer)
        && newer.kind != row.kind
        && Switch::recorded(newer)
            .zip(Switch::recorded(row))
            .is_some_and(|(newer, row)| {
                newer.agent == row.agent
                    && newer.skill == row.skill
                    && newer.project == row.project
                    && (!(newer.by_path && row.by_path) || newer.copies == row.copies)
            })
}

/// Makes the opposite edit of `row`. `None` when it is already made.
pub(crate) fn reverse(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
) -> Result<Option<(EventId, PathBuf)>, CoreError> {
    let switch = Switch::recorded(row).ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("The {} of {} names no agent setting.", row.kind, row.skill),
        )
    })?;
    let off = row.kind() == Some(EventKind::AgentSwitchOn);
    // A row with no `copies` recorded one choice, for the folder's name.
    let before = match &row.payload["before"] {
        Value::Null => Map::new(),
        Value::Object(choices) if row.payload.get("copies").is_some() => choices.clone(),
        choice => Map::from_iter([(switch.skill.0.clone(), choice.clone())]),
    };
    Ok(switch
        .set_to(rt, ctx, off, &before)?
        .map(|id| (id, switch.file(rt))))
}

fn files_of(copy: &DeploymentDto) -> &Path {
    copy.resolved_path.as_deref().unwrap_or(&copy.path)
}

fn opencode_dir(rt: &Runtime) -> PathBuf {
    rt.scope.global_root_path(Path::new(".config/opencode"))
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
