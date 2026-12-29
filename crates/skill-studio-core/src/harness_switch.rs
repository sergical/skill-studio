//! The setting each agent keeps in its own config file that hides one skill,
//! and what each agent takes it to mean. The scan, the desktop rows and the
//! switch that writes these settings (`ops_agent_switch`) all read them here,
//! so they agree on what is off.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::dto::{AgentSetting, SkillException};
use crate::identity::AgentId;
use crate::opencode_config::{self, pattern_matches, Decided, OpencodeRules};
use crate::ports::ScopeFs;
use crate::scope::{NormalizedScope, PhysicalRoot};

/// Cap on a harness config file this crate reads, matching the order of
/// magnitude `crate::ops::SKILL_MD_MAX_BYTES` uses for `SKILL.md` - these
/// are hand-maintained config files, not data dumps.
pub(crate) const HARNESS_CONFIG_MAX_BYTES: u64 = 1_048_576;

/// The `skillOverrides` value Claude Code reads as "hidden from Claude and
/// the `/` menu".
pub(crate) const CLAUDE_SKILL_OVERRIDE_OFF: &str = "off";

/// The agents with a setting that hides one skill, and its file under the
/// home. An agent's own home variable (`CODEX_HOME`, `GROK_HOME`, ...) moves
/// it; the caller resolves that.
pub const AGENT_SETTINGS_FILES: [(&str, &str); 5] = [
    (AgentId::CLAUDE_CODE, ".claude/settings.json"),
    (AgentId::CODEX, ".codex/config.toml"),
    (AgentId::OPEN_CODE, ".config/opencode/opencode.json"),
    (AgentId::PI, ".pi/agent/settings.json"),
    (AgentId::GROK_BUILD, ".grok/config.toml"),
];

/// The settings file of `agent` under the home, or `None` when that agent
/// has no such setting.
pub(crate) fn settings_file(agent: &AgentId) -> Option<&'static str> {
    AGENT_SETTINGS_FILES
        .iter()
        .find(|(id, _)| *id == agent.as_str())
        .map(|(_, file)| *file)
}

/// Whether `agent` turns a copy off in its own settings: a global one by
/// name; Codex a project's copy too, by path, and a plugin's, as
/// `plugin:name`.
pub(crate) fn has_setting_for(agent: &AgentId, global: bool, from_plugin: bool) -> bool {
    settings_file(agent).is_some() && (global && !from_plugin || agent.as_str() == AgentId::CODEX)
}

/// What an agent's setting can name a copy by.
#[derive(Debug, Clone, Copy)]
pub struct SkillCopy<'a> {
    /// The skill's folder, where the agent finds it.
    pub dir: &'a Path,
    /// `name` in the header of its `SKILL.md`.
    pub header: Option<&'a str>,
    /// The project that holds it; `None` for a global copy.
    pub project: Option<&'a Path>,
    /// Whether the agent reads other files of this skill beside these.
    pub one_of_several: bool,
    /// The plugin the copy came with.
    pub plugin: Option<&'a str>,
}

impl SkillCopy<'_> {
    fn folder(&self) -> &str {
        self.dir
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
    }

    /// The name `agent` knows this copy by, which its setting must use:
    /// Codex the header's, Grok Build the header's as a slug, the others the
    /// folder's. Of several copies with one header name, Grok Build gives it
    /// to the first and calls the next by its folder (`dedupe_skills` in its
    /// `prompt/skills.rs`), so those have both names.
    ///
    /// A plugin's skill is `plugin:name` in Codex, also after an update of
    /// the plugin moves its files. No other agent's setting reaches one:
    /// Claude Code ignores `skillOverrides` for it (measured with Codex
    /// 0.180.0 and Claude Code, December 2026).
    pub fn names_for(&self, agent: &str) -> Vec<String> {
        let folder = self.folder();
        let header = self.header.map(str::trim).filter(|name| !name.is_empty());
        if let Some(plugin) = self.plugin {
            return if agent == AgentId::CODEX {
                vec![format!("{plugin}:{}", header.unwrap_or(folder))]
            } else {
                Vec::new()
            };
        }
        match agent {
            AgentId::CODEX => vec![header.unwrap_or(folder).to_owned()],
            AgentId::GROK_BUILD => {
                let mut names = vec![grok_name(header.unwrap_or(folder))];
                if self.one_of_several && names[0] != grok_name(folder) {
                    names.push(grok_name(folder));
                }
                names
            }
            _ => vec![folder.to_owned()],
        }
    }
}

/// The rules one agent's settings file holds about skills.
pub(crate) enum AgentRules {
    /// The names `skillOverrides` sets to `off`.
    Claude(Vec<String>),
    /// Ordered `[[skills.config]]` name and path rows.
    Codex(toml_edit::DocumentMut),
    OpenCode(OpencodeRules),
    /// The `skills` array.
    Pi(Vec<String>),
    /// `[skills] disabled`.
    Grok(Vec<String>),
}

impl AgentRules {
    /// The rules in `text`, or `None` when it cannot be read as this agent's
    /// settings.
    pub(crate) fn parse(agent: &str, text: &[u8]) -> Option<Self> {
        let toml = || {
            std::str::from_utf8(text)
                .ok()?
                .parse::<toml_edit::DocumentMut>()
                .ok()
        };
        let json = || serde_json::from_slice::<Value>(text).ok();
        Some(match agent {
            AgentId::CLAUDE_CODE => Self::Claude(
                json()?
                    .get("skillOverrides")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter(|(_, value)| value.as_str() == Some(CLAUDE_SKILL_OVERRIDE_OFF))
                    .map(|(name, _)| name.clone())
                    .collect(),
            ),
            AgentId::CODEX => Self::Codex(toml()?),
            AgentId::OPEN_CODE => Self::OpenCode(OpencodeRules::parse(text)?),
            AgentId::PI => Self::Pi(
                json()?
                    .get("skills")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| Some(entry.as_str()?.to_owned()))
                    .collect(),
            ),
            AgentId::GROK_BUILD => Self::Grok(
                toml()?
                    .get("skills")
                    .and_then(|skills| skills.get("disabled"))
                    .and_then(toml_edit::Item::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|name| Some(name.as_str()?.to_owned()))
                    .collect(),
            ),
            _ => return None,
        })
    }

    fn agent(&self) -> &'static str {
        match self {
            Self::Claude(_) => AgentId::CLAUDE_CODE,
            Self::Codex(_) => AgentId::CODEX,
            Self::OpenCode(_) => AgentId::OPEN_CODE,
            Self::Pi(_) => AgentId::PI,
            Self::Grok(_) => AgentId::GROK_BUILD,
        }
    }

    /// Whether the rules hide `copy`. `OpenCode` needs all its files at once
    /// ([`AgentSettings::decides`]).
    fn hides(&self, fs: &dyn ScopeFs, copy: &SkillCopy<'_>) -> bool {
        let names = copy.names_for(self.agent());
        !names.is_empty()
            && names.iter().all(|name| match self {
                Self::Claude(off) => off.contains(name),
                Self::Codex(doc) => {
                    crate::ops::codex_disables(fs, doc, &copy.dir.join("SKILL.md"), name)
                }
                Self::OpenCode(_) => false,
                Self::Pi(entries) => copy.project.is_none() && pi_excludes(entries, copy.dir, name),
                Self::Grok(disabled) => disabled.contains(name),
            })
    }
}

/// Whether `path`, from a `-path` or `+path` entry of pi's `skills`, is this
/// skill folder: relative to the folder that holds `skills`, or absolute.
pub(crate) fn pi_path_is(path: &str, dir: &Path) -> bool {
    pi_paths(dir).contains(&path.trim_start_matches("./").to_owned())
}

fn pi_paths(dir: &Path) -> Vec<String> {
    let base = dir.parent().and_then(Path::parent);
    [base.and_then(|base| dir.strip_prefix(base).ok()), Some(dir)]
        .into_iter()
        .flatten()
        .flat_map(|path| [path.to_path_buf(), path.join("SKILL.md")])
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

/// pi's own order (`isEnabledByOverrides` in its `package-manager.ts`):
/// `!pattern` hides, `+path` brings one back, `-path` hides whatever else
/// matches. A pattern with no `/` is about the skill's `name`. pi applies the
/// user's entries to global skills only.
fn pi_excludes(entries: &[String], dir: &Path, name: &str) -> bool {
    let any = |sign: char, matches: &dyn Fn(&str) -> bool| {
        entries
            .iter()
            .filter_map(|entry| entry.strip_prefix(sign))
            .any(matches)
    };
    let exact = |path: &str| pi_path_is(path, dir);
    any('-', &exact)
        || !any('+', &exact)
            && any('!', &|pattern| {
                if pattern.contains('/') {
                    pi_paths(dir)
                        .iter()
                        .any(|path| pattern_matches(pattern, path))
                } else {
                    pattern_matches(pattern, name)
                }
            })
}

/// The name Grok Build gives a skill (`normalize_skill_name` in its
/// `skills/discovery.rs`): lowercase, with one `-` for each run of other
/// characters.
pub(crate) fn grok_name(name: &str) -> String {
    name.to_ascii_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// The settings files of the agents, in the order each agent reads its own.
pub struct AgentSettings {
    home: PhysicalRoot,
    projects: Vec<PhysicalRoot>,
    files: Vec<SettingsFile>,
}

struct SettingsFile {
    agent: &'static str,
    path: PathBuf,
    /// The real folder it is for, with all below; `None` for everywhere.
    under: Option<PathBuf>,
    rules: AgentRules,
}

impl SettingsFile {
    /// Whether it counts in the real folder `place`, or, without one,
    /// everywhere.
    fn is_for(&self, place: Option<&Path>) -> bool {
        self.under.as_ref().is_none_or(|folder| {
            place.map_or(folder.parent().is_none(), |place| place.starts_with(folder))
        })
    }
}

/// What an agent does with a skill in one place.
#[derive(Default)]
struct Decision<'a> {
    /// By the rules for the whole agent; `None` when they say nothing.
    general: Option<Decided<'a>>,
    /// By each of the agent's own agents, such as `build` of `OpenCode`. An
    /// agent without those is one, with no name.
    agents: Vec<(&'a str, Option<Decided<'a>>)>,
}

fn is_off(by: Option<Decided<'_>>) -> bool {
    by.is_some_and(|(off, _)| off)
}

impl AgentSettings {
    /// Reads every settings file of every agent, for the home and each project
    /// of `scope`. One that is missing or cannot be read says nothing.
    pub fn read(fs: &dyn ScopeFs, scope: &NormalizedScope) -> Self {
        let mut all = Self::of(scope, true);
        for (agent, _) in AGENT_SETTINGS_FILES {
            all.add(fs, scope, agent, None);
        }
        all
    }

    /// What `agent` alone reads, with `own` in place of what its own file
    /// holds now: for the home, and `in_projects`.
    pub(crate) fn with_own(
        fs: &dyn ScopeFs,
        scope: &NormalizedScope,
        agent: &AgentId,
        own: &[u8],
        in_projects: bool,
    ) -> Self {
        let mut all = Self::of(scope, in_projects);
        all.add(fs, scope, agent.as_str(), Some(own));
        all
    }

    fn of(scope: &NormalizedScope, in_projects: bool) -> Self {
        let projects = scope.projects.iter().filter(|_| in_projects);
        Self {
            home: scope.home.clone(),
            projects: projects.cloned().collect(),
            files: Vec::new(),
        }
    }

    fn add(&mut self, fs: &dyn ScopeFs, scope: &NormalizedScope, agent: &str, own: Option<&[u8]>) {
        let Some((agent, file)) = AGENT_SETTINGS_FILES.iter().find(|(id, _)| **id == *agent) else {
            return;
        };
        let own_file = scope.global_root_path(Path::new(file));
        let files = if *agent == AgentId::OPEN_CODE {
            self.opencode_files(fs, &own_file)
        } else {
            vec![(None, own_file.clone(), None)]
        };
        // A link can lead to the own file by another path.
        let real_own = own.and_then(|_| fs.canonicalize(&own_file).ok());
        let is_own = |path: &Path| {
            path == own_file || real_own.is_some() && fs.canonicalize(path).ok() == real_own
        };
        for (under, path, own_agent) in files {
            let limit = opencode_config::OPENCODE_CONFIG_MAX_BYTES;
            let text = match own.filter(|_| is_own(&path)) {
                Some(own) => own.to_vec(),
                None => fs.read_capped(&path, limit).unwrap_or_default(),
            };
            let rules = match own_agent {
                _ if text.is_empty() => None,
                Some(name) => {
                    OpencodeRules::parse_agent_file(&name, &text).map(AgentRules::OpenCode)
                }
                None => AgentRules::parse(agent, &text),
            };
            let Some(rules) = rules else { continue };
            if !matches!(&rules, AgentRules::OpenCode(rules) if rules.is_empty()) {
                self.files.push(SettingsFile {
                    agent,
                    path: self.as_given(path),
                    under,
                    rules,
                });
            }
        }
    }

    /// `path` under the home or project as the person gave it, which can be a
    /// link.
    fn as_given(&self, path: PathBuf) -> PathBuf {
        let roots = self.projects.iter().chain([&self.home]);
        let root = roots
            .filter(|root| path.starts_with(&root.canonical))
            .max_by_key(|root| root.canonical.components().count());
        root.and_then(|root| Some(root.lexical.join(path.strip_prefix(&root.canonical).ok()?)))
            .unwrap_or(path)
    }

    /// Every file `OpenCode` reads for the home or a project, in its order: its
    /// config folder, which holds `own_file`; then `opencode.json` and
    /// `.jsonc` in each folder from the root down to the real one where it
    /// runs, past the top of the git repository; then the `.opencode` folder in each of
    /// those. A folder's file that leads to the user's own, and an `.opencode`
    /// that leads to the config folder, it does not read again; any other link
    /// it does (measured with 2.6.7). With each the folder it is for, and the
    /// name of the agent a Markdown file is about.
    fn opencode_files(
        &self,
        fs: &dyn ScopeFs,
        own_file: &Path,
    ) -> Vec<(Option<PathBuf>, PathBuf, Option<String>)> {
        let places = self.projects.iter().chain([&self.home]);
        // In the order of a sorted path, a folder comes before those in it.
        let folders: BTreeSet<&Path> = places
            .flat_map(|place| place.canonical.ancestors())
            .collect();
        let config = own_file.parent();
        let real_config = config.and_then(|config| fs.canonicalize(config).ok());
        let mut files: Vec<_> = config
            .into_iter()
            .flat_map(|config| opencode_config::files_in(fs, config))
            .map(|(path, agent)| (None, path, agent))
            .collect();
        let settings = files.iter().filter(|(_, _, agent)| agent.is_none());
        let users: Vec<_> = settings
            .filter_map(|(_, path, _)| fs.canonicalize(path).ok())
            .collect();
        for folder in &folders {
            for path in [
                opencode_config::opencode_json_path(folder),
                opencode_config::opencode_jsonc_path(folder),
            ] {
                let real = fs.canonicalize(&path);
                if real.is_ok_and(|real| !users.contains(&real)) {
                    files.push((Some(folder.to_path_buf()), path, None));
                }
            }
        }
        for folder in folders {
            let config = folder.join(".opencode");
            if fs.symlink_metadata(&config).is_ok() && fs.canonicalize(&config).ok() != real_config
            {
                let found = opencode_config::files_in(fs, &config).into_iter();
                files.extend(found.map(|(path, agent)| (Some(folder.to_path_buf()), path, agent)));
            }
        }
        files
    }

    /// What `agent` does with `copy` when it runs in the real folder `place`,
    /// or, without one, by the rules that count everywhere.
    fn decides(
        &self,
        fs: &dyn ScopeFs,
        agent: &str,
        copy: &SkillCopy<'_>,
        place: Option<&Path>,
    ) -> Decision<'_> {
        let mut files = self
            .files
            .iter()
            .filter(|file| file.agent == agent)
            .filter(|file| file.is_for(place));
        if agent != AgentId::OPEN_CODE {
            let by = files.find(|file| file.rules.hides(fs, copy));
            let general = by.map(|file| (true, file.path.as_path()));
            return Decision {
                general,
                agents: vec![("", general)],
            };
        }
        let Some(name) = copy.names_for(agent).pop() else {
            return Decision::default();
        };
        let rules: Vec<_> = files
            .filter_map(|file| match &file.rules {
                AgentRules::OpenCode(rules) => Some((rules, file.path.as_path())),
                _ => None,
            })
            .collect();
        let (general, agents) = opencode_config::agents_decide(&rules, &name);
        Decision { general, agents }
    }

    /// Whether `agent` has `copy` off by its rules for everywhere, and the
    /// file that says so; `None` when none does. One of its own agents, or
    /// some folders, can still have it otherwise ([`Self::exceptions`]).
    pub(crate) fn everywhere(
        &self,
        fs: &dyn ScopeFs,
        agent: &str,
        copy: &SkillCopy<'_>,
    ) -> Option<Decided<'_>> {
        self.decides(fs, agent, copy, None).general
    }

    /// The setting of `agent` that turns `copy` off where the copy is, for
    /// every agent of its own.
    pub fn turned_off(
        &self,
        fs: &dyn ScopeFs,
        agent: &AgentId,
        copy: &SkillCopy<'_>,
    ) -> Option<AgentSetting> {
        let mut projects = self.projects.iter();
        let place = match copy.project {
            Some(project) => projects
                .find(|root| root.lexical == project)
                .map_or(project, |root| &root.canonical),
            None => &self.home.canonical,
        };
        let here = self.decides(fs, agent.as_str(), copy, Some(place));
        let (_, first) = here.agents.first()?;
        let all = here.agents.iter().all(|(_, by)| is_off(*by));
        let (_, file) = here.general.filter(|(off, _)| *off).or(*first)?;
        all.then(|| AgentSetting {
            agent: agent.clone(),
            file: file.to_path_buf(),
        })
    }

    /// The rules that keep the global `copy` otherwise than `on`, or off, for
    /// every agent of `agent`'s own, in the home and in every project: each
    /// file, with the own agents its rules are for, none when they are for
    /// all. Empty when a single one has it as asked.
    pub(crate) fn rules_against(
        &self,
        fs: &dyn ScopeFs,
        agent: &AgentId,
        copy: &SkillCopy<'_>,
        on: bool,
    ) -> Vec<(PathBuf, Vec<String>)> {
        let mut rules: Vec<(PathBuf, Vec<String>)> = Vec::new();
        for place in [&self.home].into_iter().chain(&self.projects) {
            let here = self.decides(fs, agent.as_str(), copy, Some(&place.canonical));
            for (name, by) in here.agents {
                if is_off(by) != on {
                    return Vec::new();
                }
                let Some((_, file)) = by else { continue };
                let at = rules.iter().position(|(path, _)| path == file);
                let at = at.unwrap_or_else(|| {
                    rules.push((file.to_path_buf(), Vec::new()));
                    rules.len() - 1
                });
                if by != here.general && !rules[at].1.iter().any(|own| own == name) {
                    rules[at].1.push(name.to_owned());
                }
            }
        }
        rules
    }

    /// Where `agent` has the global `copy` otherwise than `on`, or off, by its
    /// settings: some of its own agents everywhere, then in the home and in
    /// each project those that have it otherwise there, or by another file.
    /// This is the one answer to where a change does not hold.
    pub(crate) fn exceptions(
        &self,
        fs: &dyn ScopeFs,
        agent: &AgentId,
        copy: &SkillCopy<'_>,
        on: bool,
    ) -> Vec<SkillException> {
        let decides = |place| self.decides(fs, agent.as_str(), copy, place);
        let mut found = Vec::new();
        // `outer` holds where `here` says nothing of its own. About an agent
        // that is only here it says what it says about all.
        let mut add = |here: &Decision<'_>, outer: Option<&Decision<'_>>, base: SkillException| {
            let mut groups: Vec<(Option<Decided<'_>>, Vec<String>)> = Vec::new();
            for (name, by) in &here.agents {
                let off = is_off(*by);
                let said = outer.and_then(|outer| {
                    let own = outer.agents.iter().find(|(own, _)| own == name);
                    let all = || {
                        let first = outer.agents.first()?;
                        let mut agents = outer.agents.iter();
                        let is_said = agents.all(|(_, by)| is_off(*by) == is_off(first.1));
                        is_said.then_some(first)
                    };
                    own.or_else(all).map(|(_, by)| *by)
                });
                let is_known = said.map_or(off != on, |said| {
                    is_off(said) == off && (said == *by || off != on)
                });
                if is_known {
                    continue;
                }
                match groups.iter_mut().find(|(other, _)| other == by) {
                    Some((_, names)) => names.push((*name).to_owned()),
                    None => groups.push((*by, vec![(*name).to_owned()])),
                }
            }
            found.extend(groups.into_iter().map(|(by, names)| SkillException {
                on: !is_off(by),
                file: by.map(|(_, file)| file.to_path_buf()),
                own_agents: if names.len() == here.agents.len() {
                    Vec::new()
                } else {
                    names
                },
                ..base.clone()
            }));
        };
        let base = SkillException {
            agent: agent.clone(),
            project: None,
            in_home: false,
            own_agents: Vec::new(),
            on,
            file: None,
        };
        let real_home = self.home.canonical.as_path();
        // With no project outside the home, what counts there is everywhere.
        let mut projects = self.projects.iter();
        let is_all = projects.all(|project| project.canonical.starts_with(real_home));
        let everywhere = decides(is_all.then_some(real_home));
        add(&everywhere, None, base.clone());
        let home = decides(Some(real_home));
        let in_home = SkillException {
            in_home: true,
            ..base.clone()
        };
        add(&home, Some(&everywhere), in_home);
        for project in &self.projects {
            let place = project.canonical.as_path();
            let (outer, outer_place) = if place.starts_with(real_home) {
                (&home, Some(real_home))
            } else {
                (&everywhere, None)
            };
            let mut files = self.files.iter();
            if files.any(|file| file.is_for(Some(place)) != file.is_for(outer_place)) {
                let in_project = SkillException {
                    project: Some(project.lexical.clone()),
                    ..base.clone()
                };
                add(&decides(Some(place)), Some(outer), in_project);
            }
        }
        found
    }
}
