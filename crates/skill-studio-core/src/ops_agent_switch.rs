//! Turns one skill off or on for one agent through that agent's own setting:
//! Codex `[[skills.config]]`, Claude Code `skillOverrides`, `OpenCode`
//! `permission.skill`, pi `skills` and Grok Build `[skills] disabled`. The
//! skill's files, its other readers and its updates stay as they are.
//!
//! A global skill goes off by the name that agent knows it by
//! (`SkillCopy::names_for`), so every global copy of it goes. A project copy
//! uses the repo settings, or a path in Codex. Codex hides a plugin skill by a name
//! that leaves the user's own skill on; the other agents turn off only a
//! whole plugin ([`plugin_refusal`]).
//!
//! Agents and people write these files too, so an undo ([`reverse`]) puts
//! back as much as is still as the switch left it: the file, or the list the
//! entry is in, or only the entry.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent::agent_writes::label;
use crate::agent_settings_entries::{lines, CodexRow, Edits, Entry, SettingsEntries};
use crate::dto::{AgentSwitched, DeploymentDto, InstalledSkillDto, OpenSessions, SkillException};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind, EventRecord};
use crate::harness::{deployment_visible_to, root_visible_to, HarnessFacts};
use crate::harness_switch::{self, AgentSettings, SkillCopy};
use crate::identity::{AgentId, EventId, RootKind, RootScope, SkillName};
use crate::listing_setting_edit as settings;
use crate::ports::{FileKind, ItemSession, MutationSession, OpContext, Runtime};

/// The `permission.skill` value that hides a skill from `OpenCode`.
const OPENCODE_DENY: &str = "deny";

/// One skill's entry in one agent's settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Switch {
    pub(crate) agent: AgentId,
    pub(crate) skill: SkillName,
    /// Every global copy the agent reads, or the one project copy.
    copies: Vec<SwitchCopy>,
    /// The projects' own copies it reads, beside global ones.
    in_projects: Vec<SwitchCopy>,
    /// The rule names the copy's `SKILL.md`, not the skill: Codex, for a
    /// project copy.
    by_path: bool,
    /// Where the setting applies, independent of where the skill lives.
    pub(crate) project: Option<PathBuf>,
}

/// A [`SkillCopy`] of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SwitchCopy {
    dir: PathBuf,
    header: Option<String>,
    project: Option<PathBuf>,
    one_of_several: bool,
    plugin: Option<String>,
}

impl SwitchCopy {
    fn of(copy: SkillCopy<'_>) -> Self {
        Self {
            dir: copy.dir.to_path_buf(),
            header: copy.header.map(str::to_owned),
            project: copy.project.map(Path::to_path_buf),
            one_of_several: copy.one_of_several,
            plugin: copy.plugin.map(str::to_owned),
        }
    }

    fn named(&self) -> SkillCopy<'_> {
        SkillCopy {
            dir: &self.dir,
            header: self.header.as_deref(),
            project: self.project.as_deref(),
            one_of_several: self.one_of_several,
            plugin: self.plugin.as_deref(),
        }
    }

    /// Whether the settings of `agent` in `text` hide it.
    fn hidden_in(&self, rt: &Runtime, agent: &AgentId, text: &[u8]) -> bool {
        let fs = rt.ports.fs.as_ref();
        if let Some(project) = self
            .project
            .as_deref()
            .filter(|project| harness_switch::project_file(agent, project).is_some())
        {
            return AgentSettings::with_project(fs, &rt.scope, agent, project, text)
                .turned_off(fs, agent, &self.named())
                .is_some();
        }
        AgentSettings::with_own(fs, &rt.scope, agent, text, false)
            .everywhere(fs, agent.as_str(), &self.named())
            .is_some_and(|(off, _)| off)
    }
}

/// Where `agent` has `copies` otherwise than `on`, or off, once its own file
/// holds `text`. Off in pi is about global copies only, so it names each project
/// with a copy of its own, one of `in_projects`, that no setting turns off.
fn exceptions_with(
    rt: &Runtime,
    agent: &AgentId,
    copies: &[SwitchCopy],
    in_projects: &[SwitchCopy],
    text: &[u8],
    on: bool,
) -> Vec<SkillException> {
    let fs = rt.ports.fs.as_ref();
    let settings = match copies.first().and_then(|copy| copy.project.as_deref()) {
        Some(project) if harness_switch::project_file(agent, project).is_some() => {
            AgentSettings::with_project(fs, &rt.scope, agent, project, text)
        }
        _ => AgentSettings::with_own(fs, &rt.scope, agent, text, true),
    };
    let mut found = Vec::new();
    for copy in copies {
        for by in settings.exceptions(fs, agent, &copy.named(), on) {
            if !found.contains(&by) {
                found.push(by);
            }
        }
    }
    for copy in in_projects {
        let is_named = found.iter().any(|by| by.project == copy.project);
        let is_off = || settings.turned_off(fs, agent, &copy.named()).is_some();
        if !on && agent.as_str() == AgentId::PI && !is_named && !is_off() {
            found.push(SkillException {
                project: copy.project.clone(),
                on: Some(true),
                own_copy: true,
                ..SkillException::of(agent)
            });
        }
    }
    found
}

/// One sentence for each of `exceptions` to a change of `skill`.
pub(crate) fn exception_notes(
    rt: &Runtime,
    skill: &SkillName,
    exceptions: &[SkillException],
) -> Vec<String> {
    exceptions
        .iter()
        .map(|by| by.sentence(&skill.0, &label(rt, &by.agent)))
        .collect()
}

/// Every name `agent` knows `copies` by.
fn names_of(agent: &AgentId, copies: &[SwitchCopy]) -> Vec<String> {
    let mut names: Vec<String> = copies
        .iter()
        .flat_map(|copy| copy.named().names_for(agent.as_str()))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Why no entry by one of `names` is about `skill`, whose copies are `own`,
/// alone: `agent` knows another skill in its folders by it. Only a header can
/// give two folders one name.
fn shared_name(
    rt: &Runtime,
    agent: &AgentId,
    skill: &SkillName,
    own: &[SwitchCopy],
    names: &[String],
) -> Option<String> {
    if !matches!(agent.as_str(), AgentId::CODEX | AgentId::GROK_BUILD) {
        return None;
    }
    let fs = rt.ports.fs.as_ref();
    let files = |dir: &Path| fs.canonicalize(dir).ok();
    let own: Vec<_> = own.iter().map(|copy| files(&copy.dir)).collect();
    let facts = rt.ports.catalog.get(agent)?;
    for (_, kind, folder) in crate::ops::skills_folders(rt) {
        if !root_visible_to(&kind, facts) {
            continue;
        }
        for entry in fs.read_dir(&folder).unwrap_or_default() {
            let dir = folder.join(&entry.name);
            // A link to this skill under another name is this skill.
            if entry.name == skill.0 || own.contains(&files(&dir)) {
                continue;
            }
            let Ok(header) = header_of(rt, &dir) else {
                continue;
            };
            let copy = SkillCopy {
                dir: &dir,
                header: header.as_deref(),
                project: None,
                one_of_several: false,
                plugin: None,
            };
            let known = copy.names_for(agent.as_str());
            if let Some(name) = known.iter().find(|name| names.contains(name)) {
                return Some(format!(
                    "{} knows both {} and {} as {name}, so its settings cannot tell them apart. Give one of them another `name` in its SKILL.md first.",
                    label(rt, agent),
                    skill.0,
                    entry.name
                ));
            }
        }
    }
    None
}

/// `name` in the header of the `SKILL.md` in `dir`. Fails when there is no
/// such file.
fn header_of(rt: &Runtime, dir: &Path) -> std::io::Result<Option<String>> {
    let limit = harness_switch::HARNESS_CONFIG_MAX_BYTES;
    let text = rt.ports.fs.read_capped(&dir.join("SKILL.md"), limit)?;
    let header = crate::frontmatter::parse_frontmatter(&String::from_utf8_lossy(&text));
    Ok(header
        .as_frontmatter()
        .and_then(|header| header.name.clone()))
}

impl Switch {
    /// The switch that hides `copy` from `agent`, or `None` when that agent
    /// has no switch of its own or does not read the copy. Only Codex can address a plugin skill.
    pub(crate) fn find(
        rt: &Runtime,
        skill: &InstalledSkillDto,
        copy: &DeploymentDto,
        agent: &AgentId,
    ) -> Option<Self> {
        let global = copy.root.scope == RootScope::Global;
        let plugin_of = |copy: &DeploymentDto| copy.plugin.as_ref().map(|from| from.plugin.clone());
        let plugin = plugin_of(copy);
        if !harness_switch::has_setting_for(agent, global, plugin.is_some()) {
            return None;
        }
        let facts = rt.ports.catalog.get(agent)?;
        let reads = |other: &&DeploymentDto| {
            plugin_of(other) == plugin
                && other.root.kind != RootKind::Parked
                && !other.symlink_is_broken
                && deployment_visible_to(other, facts)
        };
        let files = files_of(copy);
        if copy.root.kind == RootKind::Parked
            || !skill
                .deployments
                .iter()
                .filter(reads)
                .any(|other| files_of(other) == files)
        {
            return None;
        }
        let as_copy =
            |other| SwitchCopy::of(crate::ops::skill_copy(&skill.deployments, other, facts));
        Some(Self {
            agent: agent.clone(),
            skill: skill.name.clone(),
            copies: if global {
                skill
                    .deployments
                    .iter()
                    .filter(reads)
                    .filter(|other| other.root.scope == RootScope::Global)
                    .map(as_copy)
                    .collect()
            } else {
                let mut selected = as_copy(copy);
                if agent.as_str() == AgentId::CODEX {
                    selected.dir = files.to_path_buf();
                }
                vec![selected]
            },
            in_projects: skill
                .deployments
                .iter()
                .filter(|other| global && plugin.is_none() && reads(other))
                .filter(|other| other.root.scope != RootScope::Global)
                .map(as_copy)
                .collect(),
            by_path: !global && agent.as_str() == AgentId::CODEX,
            project: match &copy.root.scope {
                RootScope::Global => None,
                RootScope::Project(project) => Some(project.0.clone()),
            },
        })
    }

    /// The two agents whose repo rules also apply to skills installed at home.
    /// A project copy has its own switch. Never silently choose that copy,
    /// fall back to a global edit or move a folder.
    pub(crate) fn for_home_skill(
        rt: &Runtime,
        skill: &InstalledSkillDto,
        only: Option<&crate::identity::DeploymentId>,
        agent: &AgentId,
        project: &Path,
    ) -> Result<Self, CoreError> {
        let root = rt
            .scope
            .projects
            .iter()
            .find(|p| p.lexical == project || p.canonical == project)
            .ok_or_else(|| {
                CoreError::new(ErrorCode::InvalidRequest, "Choose a project in this scan.")
            })?;
        crate::ops_agent_off::check_home_agent(rt, agent)?;
        let mut switch = skill
            .deployments
            .iter()
            .filter(|d| {
                d.root.scope == RootScope::Global
                    && d.plugin.is_none()
                    && only.is_none_or(|id| *id == d.id)
            })
            .find_map(|d| Self::find(rt, skill, d, agent))
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "Choose a global copy of {} that {} reads.",
                        skill.name,
                        label(rt, agent)
                    ),
                )
            })?;
        if switch.in_projects.iter().any(|c| {
            c.project
                .as_ref()
                .is_some_and(|p| p == &root.lexical || p == &root.canonical)
        }) {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                format!(
                    "{} has a copy of {} in this repo. Use that copy's switch.",
                    label(rt, agent),
                    skill.name
                ),
            ));
        }
        switch.in_projects.clear();
        switch.project = Some(root.lexical.clone());
        for copy in &mut switch.copies {
            copy.project.clone_from(&switch.project);
        }
        Ok(switch)
    }

    /// The settings file this switch edits.
    pub(crate) fn file(&self, rt: &Runtime) -> PathBuf {
        if let Some(file) = self
            .project
            .as_deref()
            .and_then(|p| harness_switch::project_file(&self.agent, p))
        {
            return file;
        }
        rt.scope.global_root_path(Path::new(
            harness_switch::settings_file(&self.agent).unwrap_or_default(),
        ))
    }

    fn skill_mds(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.copies.iter().map(|copy| copy.dir.join("SKILL.md"))
    }

    /// The entries that turn the skill off.
    fn off_entries(&self) -> Vec<Entry> {
        if self.by_path {
            return self
                .skill_mds()
                .map(|path| Entry::Row(CodexRow::path_off(path.to_string_lossy().into_owned())))
                .collect();
        }
        names_of(&self.agent, &self.copies)
            .into_iter()
            .map(|name| match self.agent.as_str() {
                AgentId::CODEX => Entry::Row(CodexRow::name_off(name)),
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

    /// Whether Git tracks this setting. Codex keeps a path in the user's own file.
    pub(crate) fn tracked(&self, rt: &Runtime, ctx: &OpContext) -> Option<bool> {
        let project = self.project.as_deref()?;
        let Some(file) = harness_switch::project_file(&self.agent, project) else {
            return Some(false);
        };
        crate::ops::git_tracks_path(rt, ctx, project, file.strip_prefix(project).ok()?)
    }

    /// Refuses a change that reaches everyone in the repo. A skill that is
    /// already as asked needs no change.
    pub(crate) fn require_confirmation(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        off: bool,
        flag: &str,
    ) -> Result<(), CoreError> {
        if self.is_set_in(rt, &current_text(rt, &self.file(rt)), off) {
            return Ok(());
        }
        let why = match self.tracked(rt, ctx) {
            Some(true) => "Git tracks",
            None if self.project.is_some() => "Could not check whether Git tracks",
            _ => return Ok(()),
        };
        Err(CoreError::new(ErrorCode::InvalidRequest, format!(
            "{why} {}. Sharing this change affects everyone using {} in this repo. Confirm with {flag}.",
            self.file(rt).display(), label(rt, &self.agent))))
    }

    /// Whether the settings in `text` leave the skill `off`, or on. It is off
    /// too when each of the agent's own agents has it off.
    fn is_set_in(&self, rt: &Runtime, text: &[u8], off: bool) -> bool {
        if self.project.is_some() && !self.by_path {
            return self
                .copies
                .iter()
                .all(|copy| copy.hidden_in(rt, &self.agent, text) == off);
        }
        self.copies.iter().all(|copy| {
            copy.hidden_in(rt, &self.agent, text) == off
                && self.rules_for_all(rt, text, copy, !off).is_empty()
        }) || off
            && self.copies.iter().all(|copy| {
                let of_copy = self.rules_for_all(rt, text, copy, true);
                !of_copy.is_empty()
            })
    }

    /// The rules that keep a copy otherwise than `off` once the file this
    /// switch edits holds `text`, in words: in that file, or in another that
    /// `agent` reads after it, such as an `opencode.jsonc`. A rule that counts
    /// in some places only is an exception, not one of these.
    fn rules_against(&self, rt: &Runtime, text: &[u8], off: bool) -> Option<String> {
        let fs = rt.ports.fs.as_ref();
        if self.project.is_some() && !self.by_path {
            return (!self.is_set_in(rt, text, off))
                .then(|| format!("{}'s settings for this repo", label(rt, &self.agent)));
        }
        let settings = AgentSettings::with_own(fs, &rt.scope, &self.agent, text, false);
        self.copies.iter().find_map(|copy| {
            let rules = self.rules_for_all(rt, text, copy, !off);
            let by = settings.everywhere(fs, self.agent.as_str(), &copy.named());
            if rules.is_empty() && by.is_some_and(|(is_off, _)| is_off) != off {
                let file = by.map_or_else(|| self.file(rt), |(_, file)| file.to_path_buf());
                return Some(file.display().to_string());
            }
            let said = rules.iter().map(|(file, own)| match own.as_slice() {
                [] => file.display().to_string(),
                own => format!("{} for {}", file.display(), own.join(", ")),
            });
            let said: Vec<String> = said.collect();
            (!said.is_empty()).then(|| said.join(" and "))
        })
    }

    /// [`AgentSettings::rules_against`] with `text` in the file this switch
    /// edits. The projects' files are read only when the home's leave no
    /// agent with the skill as asked.
    fn rules_for_all(
        &self,
        rt: &Runtime,
        text: &[u8],
        copy: &SwitchCopy,
        on: bool,
    ) -> Vec<(PathBuf, Vec<String>)> {
        let fs = rt.ports.fs.as_ref();
        let rules =
            |in_projects| {
                AgentSettings::with_own(fs, &rt.scope, &self.agent, text, in_projects)
                    .rules_against(fs, &self.agent, &copy.named(), on)
            };
        let in_home = rules(false);
        if in_home.is_empty() {
            return in_home;
        }
        rules(true)
    }

    /// Where the skill is otherwise than `on`, or off, now.
    pub(crate) fn exceptions(&self, rt: &Runtime, on: bool) -> Vec<SkillException> {
        let now = current_text(rt, &self.file(rt));
        exceptions_with(rt, &self.agent, &self.copies, &self.in_projects, &now, on)
    }

    /// That the skill is `on`, or off, already for `agent`, and where it is
    /// not. False beside it when there is such a place.
    pub(crate) fn already(&self, rt: &Runtime, on: bool, agent: &str) -> (String, bool) {
        let said = format!("already {} for {agent}", if on { "on" } else { "off" });
        let exceptions = self.exceptions(rt, on);
        let notes = exception_notes(rt, &self.skill, &exceptions);
        if notes.is_empty() {
            return (said, true);
        }
        let except = SkillException::headline(&exceptions);
        let said = format!("{said}{except}. {}", notes.join(" "));
        (said, false)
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
        let names = if self.by_path {
            Vec::new()
        } else {
            names_of(&self.agent, &self.copies)
        };
        let is_name = |name: &str| names.iter().any(|each| each == name);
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
            if added.is_empty() && !removed.is_empty() {
                entries.drop_empty_choices();
            }
            Ok((entries.into_bytes()?, Edits { removed, added }))
        };
        let (mut next, mut edits) = edited().map_err(|why| edit_by_hand(&file, &why))?;
        // Removing a local denial can uncover another denial in a lower-priority file.
        // Keep the exception in this repo, leaving the inherited rule alone.
        if !off
            && self.project.is_some()
            && matches!(
                self.agent.as_str(),
                AgentId::CLAUDE_CODE | AgentId::OPEN_CODE
            )
            && self.is_set_in(rt, &next, true)
        {
            let choice = if self.agent.as_str() == AgentId::CLAUDE_CODE {
                "on"
            } else {
                "allow"
            };
            let mut entries = SettingsEntries::parse(self.agent.as_str(), &next)
                .map_err(|why| edit_by_hand(&file, &why))?;
            for name in names {
                let entry = Entry::Choice(name, choice.into());
                entries
                    .put(&entry)
                    .map_err(|why| edit_by_hand(&file, why))?;
                edits.added.push(entry);
            }
            next = entries
                .into_bytes()
                .map_err(|why| edit_by_hand(&file, &why))?;
        }
        if let Some(rules) = self.rules_against(rt, &next, off) {
            return Err(CoreError::new(
                ErrorCode::Unsupported,
                format!("Another rule decides this skill in {rules}. Edit it by hand."),
            ));
        }
        Ok((next, edits))
    }

    /// Refuses `edits` by a name the agent knows another skill by too. Reads
    /// every other skill, so once for each change, under its lease.
    fn refuse_shared_name(&self, rt: &Runtime, edits: &Edits) -> Result<(), CoreError> {
        if edits.names().next().is_none() {
            return Ok(());
        }
        let names = names_of(&self.agent, &self.copies);
        shared_name(rt, &self.agent, &self.skill, &self.copies, &names).map_or(Ok(()), |why| {
            Err(CoreError::new(ErrorCode::Unsupported, why))
        })
    }

    /// Why Skill Studio may not write the settings file, if it may not.
    fn closed(&self, rt: &Runtime, off: bool) -> Option<CoreError> {
        let verb = if off { "Add" } else { "Remove" };
        let rule = lines(self.agent.as_str(), &self.off_entries());
        closed_file(rt, &self.file(rt), &format!("{verb} {rule}"))
    }

    /// Preview the setting and any exceptions before confirmation.
    pub(crate) fn check(&self, rt: &Runtime, off: bool) -> Result<Vec<SkillException>, CoreError> {
        if let Some(closed) = self.closed(rt, off) {
            return Err(closed);
        }
        let now = settings::file_contents(rt, &self.file(rt))?.unwrap_or_default();
        let (next, edits) = self.edit(rt, &now, off)?;
        self.refuse_shared_name(rt, &edits)?;
        Ok(exceptions_with(
            rt,
            &self.agent,
            &self.copies,
            &self.in_projects,
            &next,
            !off,
        ))
    }

    /// Turns the skill off or on for the agent, and says what the agent's
    /// open sessions do now. `None` when it already is.
    pub(crate) fn set(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        off: bool,
    ) -> Result<Option<(EventId, OpenSessions)>, CoreError> {
        let file = self.file(rt);
        // A session can repair links and write history, so a repeat opens none.
        if self.is_set_in(rt, &current_text(rt, &file), off) {
            return Ok(None);
        }
        let session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&self.skill))?;
        if self.is_set_in(rt, &current_text(rt, &file), off) {
            return Ok(None);
        }
        if let Some(closed) = self.closed(rt, off) {
            return Err(closed);
        }
        let old = settings::file_contents(rt, &file)?;
        let (next, edits) = self.edit(rt, old.as_deref().unwrap_or_default(), off)?;
        self.refuse_shared_name(rt, &edits)?;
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
                "plugin": self.copies.first().and_then(|copy| copy.plugin.as_ref()),
                "edits": edits,
            }),
            inverse: None,
            backup_dir: None,
        };
        write_change(
            rt,
            ctx,
            ItemSession::Own(session),
            &draft,
            &file,
            old.as_deref(),
            Some(&next),
        )
        .map(Some)
    }
}

/// The switches for one agent in a single scope. Each is checked against the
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
        if switch.is_set_in(rt, text, self.off) {
            return Ok(false);
        }
        if let Some(closed) = switch.closed(rt, self.off) {
            return Err(closed);
        }
        *text = switch.edit(rt, text, self.off)?.0;
        Ok(true)
    }

    /// Whether the planned switches hide `copy` of `skill` from `facts`'s
    /// agent too.
    pub(crate) fn hides(
        &self,
        rt: &Runtime,
        skill: &InstalledSkillDto,
        copy: &DeploymentDto,
        facts: &HarnessFacts,
    ) -> bool {
        self.text.as_deref().is_some_and(|text| {
            SwitchCopy::of(crate::ops::skill_copy(&skill.deployments, copy, facts))
                .hidden_in(rt, &facts.id, text)
        })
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

/// Why Skill Studio may not write the settings `file`, if it may not.
/// `by_hand` is the edit to make there instead.
pub(crate) fn closed_file(rt: &Runtime, file: &Path, by_hand: &str) -> Option<CoreError> {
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
    } else {
        return None;
    };
    Some(CoreError::new(ErrorCode::Unsupported, why))
}

/// Records `draft`, writes `next` over `file`, which held `old`, and says what
/// the agent's open sessions do now. `None` is no file.
fn write_change(
    rt: &Runtime,
    ctx: &OpContext,
    mut session: ItemSession<'_>,
    draft: &EventDraft,
    file: &Path,
    old: Option<&[u8]>,
    next: Option<&[u8]>,
) -> Result<(EventId, OpenSessions), CoreError> {
    let id = rt.ports.ids.next_event_id();
    let held = &mut *session;
    held.store.record(&held.guard, &id, draft)?;
    match (next, old) {
        (Some(next), _) => settings::write(rt, held, &id, file, old, next)?,
        (None, old) => settings::remove(rt, held, &id, file, old.unwrap_or_default())?,
    }
    session.finish(rt, ctx);
    Ok((id, reach_open_sessions(rt, draft.harness.as_ref(), file)))
}

/// Asks the agent's open sessions to use `file` as it is now, where the agent
/// takes such a request, and says what those sessions do now. The change is
/// already saved, so a refusal does not fail it.
fn reach_open_sessions(rt: &Runtime, agent: Option<&AgentId>, file: &Path) -> OpenSessions {
    let Some(facts) = agent.and_then(|agent| rt.ports.catalog.get(agent)) else {
        return OpenSessions::Restart;
    };
    if facts.id.as_str() == AgentId::CODEX {
        if let (Some(codex), Some(codex_home)) = (&rt.ports.codex_reload, file.parent()) {
            if codex.reload_settings(codex_home) {
                return OpenSessions::TerminalUpdated;
            }
        }
    }
    facts.open_sessions.after_setting.clone()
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
    let rule = released_rule(row)?;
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

/// Releases with a single switch per change used the real file path for
/// Codex and the folder name for Claude Code and `OpenCode`.
fn released_rule(row: &EventRecord) -> Option<Entry> {
    let choice = |value: Value| Entry::Choice(row.skill.0.clone(), value);
    Some(match row.harness.as_ref()?.as_str() {
        AgentId::CODEX => Entry::Row(CodexRow::path_off(
            row.payload["skill_md"].as_str()?.to_owned(),
        )),
        AgentId::CLAUDE_CODE => choice(harness_switch::CLAUDE_SKILL_OVERRIDE_OFF.into()),
        AgentId::OPEN_CODE => choice(OPENCODE_DENY.into()),
        _ => return None,
    })
}

/// Only a single released switch or its exact reversal. Never apply
/// multiple edits, a pattern or a different selector from the old store.
fn single_switch(row: &EventRecord, agent: &AgentId, made: &Edits) -> bool {
    let Some(rule) = released_rule(row) else {
        return false;
    };
    let off = row.kind() == Some(EventKind::AgentSwitchOff);
    let (hidden, visible) = if off {
        (&made.added, &made.removed)
    } else {
        (&made.removed, &made.added)
    };
    if hidden.as_slice() != [rule]
        || (agent.as_str() == AgentId::OPEN_CODE && row.skill.0.contains(['*', '?']))
    {
        return false;
    }
    // The decoder for ordinary history tolerates a missing previous
    // choice. Here only an explicit null proves there was no choice.
    if row.payload.get("edits").is_none() {
        match row.payload.get("before") {
            Some(Value::Null) if off || agent.as_str() == AgentId::CODEX => {}
            Some(Value::String(_)) => {}
            _ => return false,
        }
    }
    match visible.as_slice() {
        [] => true,
        [Entry::Choice(name, value)] if *name == row.skill.0 => matches!(
            (agent.as_str(), value.as_str()),
            (
                AgentId::CLAUDE_CODE,
                Some("on" | "name-only" | "user-invocable-only")
            ) | (AgentId::OPEN_CODE, Some("ask" | "allow"))
        ),
        _ => false,
    }
}

/// The recorded real folder must still hold this skill, and the agent
/// must still read it, either directly or through its per-skill link.
fn previous_binding(rt: &Runtime, row: &EventRecord, agent: &AgentId, file: &Path) -> bool {
    let Some(md) = row.payload["skill_md"].as_str().map(Path::new) else {
        return false;
    };
    let Some(dir) = md.parent() else { return false };
    let Some(facts) = rt.ports.catalog.get(agent) else {
        return false;
    };
    let fs = rt.ports.fs.as_ref();
    let Some(owner) = crate::ops::previous_history::recorded_scope(rt, row) else {
        return false;
    };
    if row.inverse.is_some()
        || row.backup_dir.is_some()
        || !row.payload["plugin"].is_null()
        || harness_switch::settings_file(agent)
            .is_none_or(|path| rt.scope.global_root_path(Path::new(path)) != file)
        || md != dir.join("SKILL.md")
        || dir.file_name().and_then(|n| n.to_str()) != Some(&row.skill.0)
    {
        return false;
    }
    let roots = crate::ops::skills_folders(rt);
    let owned = |scope: &RootScope, kind: &RootKind| {
        *scope == owner
            && matches!(
                kind,
                RootKind::Universal | RootKind::Harness(_) | RootKind::Legacy(_)
            )
    };
    roots.iter().any(|(scope, kind, root)| {
        owned(scope, kind) && crate::ops::previous_history::in_original_root(rt, dir, root, row.ts)
    }) && fs.canonicalize(md).is_ok_and(|path| path == md)
        && fs
            .symlink_metadata(md)
            .is_ok_and(|f| f.kind == FileKind::File)
        && !crate::ops::plugin_owns_path(rt, dir)
        && roots.iter().any(|(scope, kind, root)| {
            owned(scope, kind)
                && root_visible_to(kind, facts)
                && fs
                    .canonicalize(&root.join(&row.skill.0))
                    .is_ok_and(|path| path == dir)
        })
}

pub(crate) fn previous_switch_matches(rt: &Runtime, row: &EventRecord) -> bool {
    reversal(rt, row, true).is_ok_and(|change| change.is_some())
}

/// Whether `newer` set the same entry as `row` the other way.
pub(crate) fn reverses(row: &EventRecord, newer: &EventRecord) -> bool {
    is_switch(row)
        && is_switch(newer)
        && newer.kind != row.kind
        && newer.skill == row.skill
        && newer.project_path == row.project_path
        // A plugin's skill and the user's own of the same name go off apart.
        && newer.payload["plugin"] == row.payload["plugin"]
        && recorded(newer).zip(recorded(row)).is_some_and(
            |((agent, file, edits), (row_agent, row_file, row_edits))| {
                agent == row_agent && file == row_file && edits.overlaps(&row_edits)
            },
        )
}

/// A stopped reversal can be retried only while its original entry still
/// passes the same checks as a fresh Undo.
pub(crate) fn attempted_reversal(row: &EventRecord, newer: &EventRecord) -> bool {
    reverses(row, newer)
        && newer.scope == row.scope
        && newer.payload["skill_md"] == row.payload["skill_md"]
        && recorded(row).is_some_and(|(_, _, edits)| {
            newer.payload["edits"] == serde_json::json!(edits.inverse())
        })
}

struct Reversal<'a> {
    agent: &'a AgentId,
    file: PathBuf,
    made: Edits,
    old: Option<Vec<u8>>,
    next: Option<Vec<u8>>,
}

fn reversal<'a>(
    rt: &Runtime,
    row: &'a EventRecord,
    previous: bool,
) -> Result<Option<Reversal<'a>>, CoreError> {
    let (agent, file, made) = recorded(row).ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            format!("The {} of {} names no agent setting.", row.kind, row.skill),
        )
    })?;
    if previous && (!single_switch(row, agent, &made) || !previous_binding(rt, row, agent, &file)) {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "The original skill or setting changed.",
        ));
    }
    let by_hand = made.reverse_by_hand(agent.as_str());
    if previous && settings::editable_path(rt, &file).is_none() {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            "The original settings file is not editable.",
        ));
    }
    let old = settings::file_contents(rt, &file)?;
    let journal = settings::replaced(rt, &row.id, &file);
    let undone =
        undone(rt, agent, row, &made, old.as_deref(), journal, previous).map_err(|why| {
            CoreError::new(
                ErrorCode::Unsupported,
                format!(
                    "{why} in {}, so nothing changed. To undo it by hand: {by_hand}",
                    file.display()
                ),
            )
        })?;
    let Undone::To(next) = undone else {
        return Ok(None);
    };
    if let Some(closed) = closed_file(rt, &file, &by_hand) {
        return Err(closed);
    }
    Ok(Some(Reversal {
        agent,
        file,
        made,
        old,
        next,
    }))
}

/// Undoes the switch `row`, in the file it recorded: the process that made
/// it may have had another home for the agent than this one. `None` when it
/// is undone already.
pub(crate) fn reverse(
    rt: &Runtime,
    ctx: &OpContext,
    row: &EventRecord,
    held: Option<&mut MutationSession>,
) -> Result<Option<(EventId, PathBuf, AgentSwitched)>, CoreError> {
    let previous = held.is_some();
    let session = match held {
        Some(held) => ItemSession::Shared(held),
        None => ItemSession::Own(MutationSession::begin_for(
            rt,
            ctx,
            std::slice::from_ref(&row.skill),
        )?),
    };
    let Some(Reversal {
        agent,
        file,
        made,
        old,
        next,
    }) = reversal(rt, row, previous)?
    else {
        return Ok(None);
    };
    let mut draft = EventDraft {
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
            "plugin": row.payload["plugin"],
            "edits": made.inverse(),
        }),
        inverse: None,
        backup_dir: None,
    };
    if let Some(batch) = ctx.batch() {
        draft.payload["batch"] = serde_json::json!(batch.0);
    }
    let to = draft.kind == EventKind::AgentSwitchOn;
    let (id, open_sessions) = write_change(
        rt,
        ctx,
        session,
        &draft,
        &file,
        old.as_deref(),
        next.as_deref(),
    )?;
    // Another file can have been written since, and decide otherwise.
    let copies = recorded_copies(rt, row);
    let exceptions = exceptions_with(rt, agent, &copies, &[], &current_text(rt, &file), to);
    let switched = AgentSwitched {
        agent: agent.clone(),
        plugin: row.payload["plugin"].as_str().map(str::to_owned),
        on: exceptions
            .iter()
            .find(|by| by.is_everywhere())
            .map_or(to, |by| by.on == Some(true)),
        open_sessions,
        exceptions,
    };
    Ok(Some((id, file, switched)))
}

/// What the settings file holds once a switch is undone.
#[derive(PartialEq)]
enum Undone {
    Already,
    /// `None` is no file.
    To(Option<Vec<u8>>),
}

/// The skill of `row`, as its `skill_md` finds it: a project's copy, or the
/// global one.
fn recorded_copies(rt: &Runtime, row: &EventRecord) -> Vec<SwitchCopy> {
    row.payload["skill_md"]
        .as_str()
        .and_then(|path| Path::new(path).parent())
        .and_then(|dir| {
            Some(SwitchCopy {
                dir: dir.to_path_buf(),
                header: header_of(rt, dir).ok()?,
                project: row.project_path.clone(),
                one_of_several: false,
                plugin: row.payload["plugin"].as_str().map(str::to_owned),
            })
        })
        .into_iter()
        .collect()
}

fn reproduces(
    agent: &AgentId,
    made: &Edits,
    before: Option<&[u8]>,
    old: Option<&[u8]>,
) -> Result<bool, String> {
    let mut prior = SettingsEntries::parse(agent.as_str(), before.unwrap_or_default())?;
    Ok(made.inverse().take_back(&mut prior)? && Some(prior.into_bytes()?.as_slice()) == old)
}

/// `old`, the settings of `agent` now, without the switch `row`, which made
/// `made`. The error says what changed since.
fn undone(
    rt: &Runtime,
    agent: &AgentId,
    row: &EventRecord,
    made: &Edits,
    old: Option<&[u8]>,
    journal: Option<settings::Replaced>,
    previous: bool,
) -> Result<Undone, String> {
    // Released switches always wrote a file. Reversing the first edit
    // can remove it, in which case there is no write plan for that reversal.
    if previous && old.is_none() && (row.payload.get("edits").is_none() || journal.is_some()) {
        return Err("The original settings file is missing".to_owned());
    }
    if let Some(saved) = &journal {
        if old.map(crate::events::regular_file_fingerprint).as_ref() == Some(&saved.written) {
            // Before using an inactive history's whole file, reproduce the
            // live bytes by applying exactly this edit to the saved file.
            if !previous || reproduces(agent, made, saved.before.as_deref(), old)? {
                return Ok(Undone::To(saved.before.clone()));
            }
        }
    }
    let mut entries = SettingsEntries::parse(agent.as_str(), old.unwrap_or_default())?;
    // A released Codex Off omitted the rule it replaced. A reversal with
    // explicit edits can prove it added just this row.
    if previous
        && agent.as_str() == AgentId::CODEX
        && row.kind() == Some(EventKind::AgentSwitchOff)
        && (row.payload.get("edits").is_none() || !entries.has_plain_codex_row(&made.added))
    {
        return Err("The original Codex settings could not be verified".to_owned());
    }
    // A partial match in the older history authorizes only the named
    // entry. Never replace an entire list from an unverified snapshot.
    let before = journal
        .filter(|_| !previous)
        .map(|saved| saved.before.unwrap_or_default());
    if let Some(before) = &before {
        if let Ok(before) = SettingsEntries::parse(agent.as_str(), before) {
            if entries.put_list_back(&before, made)? {
                return Ok(Undone::To(Some(entries.into_bytes()?)));
            }
        }
    }
    if !made.take_back(&mut entries)? {
        return Ok(Undone::Already);
    }
    let next = entries.into_bytes()?;
    let copies = recorded_copies(rt, row);
    let as_before = copies.iter().all(|copy| {
        let was = before
            .as_ref()
            .map_or(row.kind() == Some(EventKind::AgentSwitchOn), |before| {
                copy.hidden_in(rt, agent, before)
            });
        copy.hidden_in(rt, agent, &next) == was
    });
    if !as_before {
        return Err("Another rule about this skill changed since".to_owned());
    }
    let names: Vec<String> = made.names().map(str::to_owned).collect();
    if let Some(why) = shared_name(rt, agent, &row.skill, &copies, &names) {
        return Err(why);
    }
    Ok(Undone::To(Some(next)))
}

/// Why `agent` cannot turn `skill` off (or on) in `copy` alone, and what does
/// it instead. `None` when the copy did not come with a plugin.
pub(crate) fn plugin_refusal(
    rt: &Runtime,
    skill: &SkillName,
    copy: &DeploymentDto,
    agent: &AgentId,
    off: bool,
) -> Option<String> {
    let from = copy.plugin.as_ref()?;
    let (plugin, agent_label) = (&from.plugin, label(rt, agent));
    if let Some(owner) = copy.harness.as_ref().filter(|owner| *owner != agent) {
        return Some(format!(
            "This copy of {skill} comes with the {plugin} plugin of {}. {agent_label} does not read it.",
            label(rt, owner)
        ));
    }
    let word = if off { "disable" } else { "enable" };
    let how = if agent.as_str() == AgentId::CLAUDE_CODE {
        format!(
            "To {word} the plugin, run `claude plugin {word} {plugin}@{}`, then type `/reload-plugins` in open sessions.",
            from.marketplace
        )
    } else {
        format!(
            "{} the plugin in {agent_label}.",
            if off { "Disable" } else { "Enable" }
        )
    };
    Some(format!(
        "{skill} comes with the {plugin} plugin, and {agent_label} can only turn a whole plugin off or on. {how}"
    ))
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
