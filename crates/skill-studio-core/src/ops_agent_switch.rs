//! Turns one skill off or on for one agent through that agent's own setting:
//! Codex `[[skills.config]]`, Claude Code `skillOverrides`, `OpenCode`
//! `permission.skill`. The skill's files, its other readers and its updates
//! stay as they are.
//!
//! Undo makes the opposite edit (`ops_undo_move`) instead of putting a saved
//! file back: agents write these files too, so an old copy would lose edits.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::dto::{DeploymentDto, InstalledSkillDto};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventRecord};
use crate::harness::deployment_visible_to;
use crate::identity::{AgentId, EventId, RootKind, RootScope, SkillName};
use crate::listing_setting_edit as settings;
use crate::ports::{MutationSession, OpContext, Runtime};

/// One skill's entry in one agent's settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Switch {
    pub(crate) agent: AgentId,
    pub(crate) skill: SkillName,
    /// The copy's `SKILL.md`, which Codex's rule names. The others go by name.
    skill_md: PathBuf,
    /// The project of a project copy.
    project: Option<PathBuf>,
}

impl Switch {
    /// The switch that hides `copy` from `agent`, or `None` when that agent
    /// has no switch of its own or does not read the copy. Claude Code and
    /// `OpenCode` go by name in every project, so a project copy has none.
    pub(crate) fn find(
        rt: &Runtime,
        skill: &InstalledSkillDto,
        copy: &DeploymentDto,
        agent: &AgentId,
    ) -> Option<Self> {
        let by_path = agent.as_str() == AgentId::CODEX;
        let by_name = matches!(agent.as_str(), AgentId::CLAUDE_CODE | AgentId::OPEN_CODE);
        if !(by_path || by_name && copy.root.scope == RootScope::Global)
            || copy.plugin.is_some()
            || copy.root.kind == RootKind::Parked
        {
            return None;
        }
        let facts = rt.ports.catalog.get(agent)?;
        let files = files_of(copy);
        skill
            .deployments
            .iter()
            .any(|other| {
                other.root.kind != RootKind::Parked
                    && !other.symlink_is_broken
                    && files_of(other) == files
                    && deployment_visible_to(other, facts)
            })
            .then(|| Self {
                agent: agent.clone(),
                skill: skill.name.clone(),
                skill_md: files.join("SKILL.md"),
                project: match &copy.root.scope {
                    RootScope::Global => None,
                    RootScope::Project(project) => Some(project.0.clone()),
                },
            })
    }

    /// The change `row` recorded.
    fn recorded(row: &EventRecord) -> Option<Self> {
        Some(Self {
            agent: row.harness.clone()?,
            skill: row.skill.clone(),
            skill_md: PathBuf::from(row.payload["skill_md"].as_str()?),
            project: row.project_path.clone(),
        })
    }

    /// The settings file this switch edits.
    pub(crate) fn file(&self, rt: &Runtime) -> PathBuf {
        match self.agent.as_str() {
            AgentId::CODEX => rt.scope.codex_home.join("config.toml"),
            AgentId::CLAUDE_CODE => rt
                .scope
                .global_root_path(Path::new(".claude"))
                .join("settings.json"),
            _ => crate::opencode_config::opencode_json_path(&opencode_dir(rt)),
        }
    }

    /// The line that turns the skill off, for a file the user must edit.
    fn rule(&self) -> String {
        let name = &self.skill.0;
        match self.agent.as_str() {
            AgentId::CODEX => format!(
                "[[skills.config]]\npath = \"{}\"\nenabled = false\n",
                self.skill_md.display()
            ),
            AgentId::CLAUDE_CODE => format!("\"skillOverrides\": {{\"{name}\": \"off\"}}"),
            _ => format!("\"permission\": {{\"skill\": {{\"{name}\": \"deny\"}}}}"),
        }
    }

    /// Whether the agent's settings hide the skill now.
    pub(crate) fn is_off(&self, rt: &Runtime) -> bool {
        settings::file_contents(rt, &self.file(rt))
            .ok()
            .flatten()
            .is_some_and(|text| self.is_off_in(rt, &text))
    }

    fn is_off_in(&self, rt: &Runtime, text: &[u8]) -> bool {
        let name = &self.skill.0;
        match self.agent.as_str() {
            AgentId::CODEX => std::str::from_utf8(text)
                .ok()
                .and_then(|text| text.parse().ok())
                .is_some_and(|doc| {
                    crate::ops::codex_disables(rt.ports.fs.as_ref(), &doc, &self.skill_md, name)
                }),
            AgentId::CLAUDE_CODE => serde_json::from_slice::<Value>(text).is_ok_and(|root| {
                root["skillOverrides"][name] == crate::harness_switch::CLAUDE_SKILL_OVERRIDE_OFF
            }),
            _ => crate::opencode_config::parse_skill_rules(text).is_denied(name),
        }
    }

    fn rules_path(&self) -> &'static [&'static str] {
        if self.agent.as_str() == AgentId::CLAUDE_CODE {
            &["skillOverrides"]
        } else {
            &["permission", "skill"]
        }
    }

    /// The choice `text` holds for this skill, in an agent that goes by name.
    fn choice_in(&self, text: &[u8]) -> Option<Value> {
        if self.agent.as_str() == AgentId::CODEX {
            return None;
        }
        let root: Value = serde_json::from_slice(text).ok()?;
        self.rules_path()
            .iter()
            .try_fold(&root, |value, key| value.get(*key))?
            .get(&self.skill.0)
            .cloned()
    }

    /// The bytes to write over `old` so the skill is off, or on again.
    /// Fails when another rule in the file would still decide otherwise.
    /// `before` is the choice an undo puts back, such as `name-only`.
    fn edit(
        &self,
        rt: &Runtime,
        old: Option<&[u8]>,
        off: bool,
        before: Option<&Value>,
    ) -> Result<Vec<u8>, CoreError> {
        let file = self.file(rt);
        let name = self.skill.0.as_str();
        let by_hand = |why: &str| {
            CoreError::new(
                ErrorCode::Unsupported,
                format!("{why} in {}. Edit it by hand.", file.display()),
            )
        };
        let next = if self.agent.as_str() == AgentId::CODEX {
            let mut doc = std::str::from_utf8(old.unwrap_or_default())
                .ok()
                .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
                .ok_or_else(|| by_hand("Skill Studio cannot read the TOML"))?;
            let skills = doc.entry("skills").or_insert_with(|| {
                let mut table = toml_edit::Table::new();
                table.set_implicit(true);
                toml_edit::Item::Table(table)
            });
            let rows = skills
                .as_table_mut()
                .map(|table| {
                    table.entry("config").or_insert_with(|| {
                        toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new())
                    })
                })
                .and_then(toml_edit::Item::as_array_of_tables_mut)
                .ok_or_else(|| by_hand("Skill Studio cannot edit `skills.config` as written"))?;
            let fs = rt.ports.fs.as_ref();
            let wanted = crate::ops::codex_path_form(fs, &self.skill_md);
            rows.retain(|row| {
                row.get("path")
                    .and_then(toml_edit::Item::as_str)
                    .is_none_or(|path| crate::ops::codex_path_form(fs, Path::new(path)) != wanted)
            });
            if off {
                let mut row = toml_edit::Table::new();
                row["path"] = toml_edit::value(self.skill_md.to_string_lossy().into_owned());
                row["enabled"] = toml_edit::value(false);
                rows.push(row);
            }
            doc.to_string().into_bytes()
        } else {
            let mut root: Map<String, Value> = match old {
                Some(text) => serde_json::from_slice(text)
                    .map_err(|_| by_hand("Skill Studio cannot read the JSON"))?,
                None => Map::new(),
            };
            let claude = self.agent.as_str() == AgentId::CLAUDE_CODE;
            let mut rules = &mut root;
            for key in self.rules_path() {
                let item = rules
                    .entry(*key)
                    .or_insert_with(|| Value::Object(Map::new()));
                // OpenCode also takes one word for every skill: `"skill": "ask"`.
                if let (Value::String(word), "skill") = (&*item, *key) {
                    *item = serde_json::json!({ "*": word });
                }
                rules = item
                    .as_object_mut()
                    .ok_or_else(|| by_hand(&format!("`{key}` is not a list of rules")))?;
            }
            // The last match wins in OpenCode, so the rule goes at the end.
            rules.shift_remove(name);
            if off {
                rules.insert(name.to_owned(), if claude { "off" } else { "deny" }.into());
            } else if let Some(before) = before {
                rules.insert(name.to_owned(), before.clone());
            }
            let mut bytes = serde_json::to_vec_pretty(&root)
                .map_err(|e| CoreError::new(ErrorCode::Internal, e.to_string()))?;
            bytes.push(b'\n');
            bytes
        };
        if self.is_off_in(rt, &next) != off {
            return Err(by_hand("Another rule decides this skill"));
        }
        Ok(next)
    }

    /// Why this switch cannot be set from here, if it cannot.
    pub(crate) fn refusal(&self, rt: &Runtime, off: bool) -> Option<CoreError> {
        self.refusal_to(rt, off, None)
    }

    fn refusal_to(&self, rt: &Runtime, off: bool, before: Option<&Value>) -> Option<CoreError> {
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
                "{} is read-only or a link, so Skill Studio cannot change it.",
                file.display()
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
        self.set_to(rt, ctx, off, None)
    }

    fn set_to(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        off: bool,
        before: Option<&Value>,
    ) -> Result<Option<EventId>, CoreError> {
        let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&self.skill))?;
        if self.is_off(rt) == off && !self.only_jsonc(rt) {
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
                    "skill_md": self.skill_md,
                    "before": old.as_deref().and_then(|text| self.choice_in(text)),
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
        && Switch::recorded(newer) == Switch::recorded(row)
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
    Ok(switch
        .set_to(
            rt,
            ctx,
            off,
            Some(&row.payload["before"]).filter(|v| !v.is_null()),
        )?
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
