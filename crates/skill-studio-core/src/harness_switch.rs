//! The setting each agent keeps in its own config file that hides one skill,
//! and what each agent takes it to mean. The scan, the desktop rows and the
//! switch that writes these settings (`ops_agent_switch`) all read them here,
//! so they agree on what is off.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::dto::{AgentSetting, SkillException};
use crate::identity::AgentId;
use crate::opencode_config::{self, pattern_matches, AgentState, Decided, OpencodeRules};
use crate::ports::{FileFacts, FileKind, ScopeFs};
use crate::scope::{NormalizedScope, PhysicalRoot};

/// Cap on a harness config file this crate reads, matching the order of
/// magnitude `crate::ops::SKILL_MD_MAX_BYTES` uses for `SKILL.md` - these
/// are hand-maintained config files, not data dumps.
pub(crate) const HARNESS_CONFIG_MAX_BYTES: u64 = 1_048_576;

/// The `skillOverrides` value Claude Code reads as "hidden from Claude and
/// the `/` menu".
pub(crate) const CLAUDE_SKILL_OVERRIDE_OFF: &str = "off";

/// The agents with a setting that hides one skill: its file under the home,
/// which Skill Studio edits, then those in a project's folder, in the order the
/// agent reads them. A later file wins (measured with Claude Code 2.1.358,
/// `OpenCode` 2.6.7 and pi 1.12.0). Codex and Grok Build take no such setting
/// from a project. An agent's own home variable (`CODEX_HOME`, `GROK_HOME`,
/// ...) moves the first; the caller resolves that. Two agents read more:
/// [`opencode_files`] and [`claude_shared_file`].
pub const AGENT_SETTINGS_FILES: [(&str, &str, &[&str]); 5] = [
    (
        AgentId::CLAUDE_CODE,
        ".claude/settings.json",
        &[".claude/settings.json", CLAUDE_LOCAL],
    ),
    (AgentId::CODEX, ".codex/config.toml", &[]),
    (
        AgentId::OPEN_CODE,
        ".config/opencode/opencode.json",
        &["opencode.json", "opencode.jsonc"],
    ),
    (
        AgentId::PI,
        ".pi/agent/settings.json",
        &[".pi/settings.json"],
    ),
    (AgentId::GROK_BUILD, ".grok/config.toml", &[]),
];

const CLAUDE_LOCAL: &str = ".claude/settings.local.json";

/// The settings file of `agent` under the home, or `None` when that agent
/// has no such setting.
pub(crate) fn settings_file(agent: &AgentId) -> Option<&'static str> {
    AGENT_SETTINGS_FILES
        .iter()
        .find(|(id, ..)| *id == agent.as_str())
        .map(|(_, file, _)| *file)
}

/// `text` without the byte-order mark some editors put first. Every agent
/// reads past it.
pub(crate) fn without_mark(text: &[u8]) -> &[u8] {
    text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text)
}

/// The `settings.local.json` that Claude Code reads for `project`, a real
/// folder, beside the project's own, and that wins over it: the one at the top
/// of the git repository, of its main checkout when `project` is in a worktree
/// (measured with 2.1.358). `None` when that is the project's own, or `home`,
/// where Claude Code does not read it.
pub(crate) fn claude_shared_file(fs: &dyn ScopeFs, home: &Path, project: &Path) -> Option<PathBuf> {
    let mut folders = project.ancestors();
    let top = folders.find(|folder| fs.symlink_metadata(&folder.join(".git")).is_ok())?;
    let main = || {
        let read = |file: &Path| fs.read_capped(file, HARNESS_CONFIG_MAX_BYTES).ok();
        let link = String::from_utf8(read(&top.join(".git"))?).ok()?;
        let of_worktree = top.join(link.strip_prefix("gitdir:")?.trim());
        let shared = String::from_utf8(read(&of_worktree.join("commondir"))?).ok()?;
        let shared = fs.canonicalize(&of_worktree.join(shared.trim())).ok()?;
        Some(shared.parent()?.to_path_buf())
    };
    let main = main().unwrap_or_else(|| top.to_path_buf());
    (main != project && main != home).then(|| main.join(CLAUDE_LOCAL))
}

/// Told of each file and folder with settings before it is read, also of one
/// that is not there.
pub type Look<'a> = &'a mut dyn FnMut(&Path);

/// Each path a scan looked at for settings, as it was then; `None` when it was
/// not there.
#[derive(Default)]
pub struct SettingsSeen(BTreeMap<PathBuf, Option<FileFacts>>);

impl SettingsSeen {
    /// What `path` is now, past any link.
    fn now(fs: &dyn ScopeFs, path: &Path) -> Option<FileFacts> {
        let facts = fs.symlink_metadata(path).ok()?;
        if facts.kind != FileKind::Symlink {
            return Some(facts);
        }
        fs.symlink_metadata(&fs.canonicalize(path).ok()?).ok()
    }

    /// Remembers `path`, unless it is known.
    pub fn look(&mut self, fs: &dyn ScopeFs, path: &Path) {
        if !self.0.contains_key(path) {
            self.0.insert(path.to_path_buf(), Self::now(fs, path));
        }
    }

    /// The first that is not what it was.
    pub fn changed(&self, fs: &dyn ScopeFs) -> Option<&Path> {
        let mut seen = self.0.iter();
        let changed = seen.find(|(path, then)| Self::now(fs, path) != **then);
        changed.map(|(path, _)| path.as_path())
    }
}

/// Those of `folders` where an agent reads a setting about skills, or about one
/// of `OpenCode`'s agents, that it does not read in `home`, so the folder matters
/// also when it holds no skill. The file can be in a folder above. One that
/// cannot be read may hold such a setting.
pub fn folders_with_settings(
    fs: &dyn ScopeFs,
    home: &Path,
    folders: &[PathBuf],
    look: Look<'_>,
) -> BTreeSet<PathBuf> {
    let real = |path: &PathBuf| fs.canonicalize(path).ok();
    let folders: Vec<_> = folders
        .iter()
        .filter_map(|folder| Some((folder, real(folder)?)))
        .collect();
    let Ok(home) = fs.canonicalize(home) else {
        return BTreeSet::new();
    };
    let places: Vec<&Path> = folders.iter().map(|(_, real)| real.as_path()).collect();
    let mut found = BTreeSet::new();
    for (agent, own_file, _) in AGENT_SETTINGS_FILES {
        // Many folders can share one file above them.
        let mut known = HashMap::new();
        let own_file = home.join(own_file);
        for (place, path, own_agent) in files_read(fs, agent, &own_file, &home, &places, None, look)
        {
            // The home's own files count everywhere.
            if place.holds(Some(&home)) {
                continue;
            }
            let has_setting = *known.entry(path).or_insert_with_key(|path| {
                AgentRules::read(fs, &home, agent, path, own_agent.as_deref())
                    .map_or(true, |rules| rules.is_some())
            });
            if has_setting {
                let here = folders.iter().filter(|(_, real)| place.holds(Some(real)));
                found.extend(here.map(|(folder, _)| (*folder).clone()));
            }
        }
    }
    found
}

/// A file with settings, where it counts, and the one of `OpenCode`'s agents
/// that a Markdown file is about.
type FileRead = (Place, PathBuf, Option<String>);

/// Every settings file `agent` reads when it runs in `home` or in one of
/// `projects`, all real folders, in its order: first `own_file`, or for
/// `OpenCode` the folder that holds it.
fn files_read(
    fs: &dyn ScopeFs,
    agent: &str,
    own_file: &Path,
    home: &Path,
    projects: &[&Path],
    edit: Option<&Path>,
    look: Look<'_>,
) -> Vec<FileRead> {
    let mut agents = AGENT_SETTINGS_FILES.iter();
    let in_project = agents.find(|(id, ..)| *id == agent);
    let in_project = in_project.map_or(&[][..], |(_, _, files)| *files);
    if agent == AgentId::OPEN_CODE {
        let places = projects.iter().copied().chain([home]);
        return opencode_files(fs, own_file, in_project, places, edit, look);
    }
    let mut files = vec![(Place::Everywhere, own_file.to_path_buf(), None)];
    for project in projects {
        let mut paths: Vec<_> = in_project.iter().map(|file| project.join(file)).collect();
        if agent == AgentId::CLAUDE_CODE {
            paths.extend(claude_shared_file(fs, home, project));
        }
        let place = Place::Project(project.to_path_buf());
        files.extend(paths.into_iter().map(|path| (place.clone(), path, None)));
    }
    for (_, path, _) in &files {
        look(path);
    }
    files
}

/// Prefer Claude Code's personal override. `OpenCode` and pi have no local-only file.
pub(crate) fn project_file(agent: &AgentId, project: &Path) -> Option<PathBuf> {
    let (_, _, files) = AGENT_SETTINGS_FILES
        .iter()
        .find(|(id, ..)| *id == agent.as_str())?;
    let file = if agent.as_str() == AgentId::CLAUDE_CODE {
        files.last()?
    } else {
        files.first()?
    };
    Some(project.join(file))
}

/// Whether `agent` turns a copy off in its own settings: a global one by
/// name; Codex a project's copy too, by path, and a plugin's, as
/// `plugin:name`.
pub(crate) fn has_setting_for(agent: &AgentId, global: bool, from_plugin: bool) -> bool {
    agent.as_str() == AgentId::CODEX
        || !from_plugin
            && AGENT_SETTINGS_FILES
                .iter()
                .any(|(id, _, files)| *id == agent.as_str() && (global || !files.is_empty()))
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
    /// Whether `skillOverrides` sets each name to `off`.
    Claude(HashMap<String, bool>),
    /// Ordered `[[skills.config]]` name and path rows.
    Codex(toml_edit::DocumentMut),
    OpenCode(OpencodeRules),
    /// The `skills` array.
    Pi(Vec<String>),
    /// `[skills]`: the names in `disabled` and the paths in `ignore`.
    Grok {
        disabled: Vec<String>,
        ignored: Vec<PathBuf>,
    },
}

impl AgentRules {
    /// The rules in the settings file `path` of `agent`; `None` when it is not
    /// there or says nothing about skills. `own_agent` is the one of
    /// `OpenCode`'s agents that a Markdown file is about. The error says why
    /// the file cannot be read.
    fn read(
        fs: &dyn ScopeFs,
        home: &Path,
        agent: &str,
        path: &Path,
        own_agent: Option<&str>,
    ) -> Result<Option<Self>, String> {
        match fs.read_capped(path, opencode_config::OPENCODE_CONFIG_MAX_BYTES) {
            Ok(text) => Self::parse(home, agent, &text, own_agent)
                .map(|rules| Some(rules).filter(Self::is_about_skills))
                .ok_or_else(|| "it is not valid".to_owned()),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Ok(None)
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// The rules in `text`, or `None` when it cannot be read as this agent's
    /// settings. Empty stands for no file.
    fn parse(home: &Path, agent: &str, text: &[u8], own_agent: Option<&str>) -> Option<Self> {
        let text = without_mark(text);
        let toml = || {
            std::str::from_utf8(text)
                .ok()?
                .parse::<toml_edit::DocumentMut>()
                .ok()
        };
        let json = || {
            if text.trim_ascii().is_empty() {
                return Some(Value::Null);
            }
            serde_json::from_slice::<Value>(text).ok()
        };
        Some(match agent {
            AgentId::CLAUDE_CODE => Self::Claude(
                json()?
                    .get("skillOverrides")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .map(|(name, value)| {
                        let off = value.as_str() == Some(CLAUDE_SKILL_OVERRIDE_OFF);
                        (name.clone(), off)
                    })
                    .collect(),
            ),
            AgentId::CODEX => Self::Codex(toml()?),
            AgentId::OPEN_CODE => Self::OpenCode(match own_agent {
                Some(name) => OpencodeRules::parse_agent_file(name, text)?,
                None => OpencodeRules::parse(text)?,
            }),
            AgentId::PI => Self::Pi(
                json()?
                    .get("skills")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| {
                        let entry = entry.as_str()?;
                        let path = entry.trim_start_matches(['!', '+', '-']);
                        let sign = entry.strip_suffix(path)?;
                        Some(format!("{sign}{}", from_home(home, path).display()))
                    })
                    .collect(),
            ),
            AgentId::GROK_BUILD => {
                let doc = toml()?;
                let list = |key| {
                    doc.get("skills")
                        .and_then(|skills| skills.get(key))
                        .and_then(toml_edit::Item::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(toml_edit::Value::as_str)
                };
                Self::Grok {
                    disabled: list("disabled").map(str::to_owned).collect(),
                    ignored: list("ignore").map(|path| from_home(home, path)).collect(),
                }
            }
            _ => return None,
        })
    }

    fn is_about_skills(&self) -> bool {
        match self {
            Self::Claude(choices) => !choices.is_empty(),
            Self::Codex(doc) => doc.contains_key("skills"),
            Self::OpenCode(rules) => !rules.is_empty(),
            Self::Pi(entries) => !entries.is_empty(),
            Self::Grok { disabled, ignored } => !disabled.is_empty() || !ignored.is_empty(),
        }
    }

    /// Whether the rules turn `copy` off, or on; `None` when they say nothing
    /// about it. A copy with two names is off when both are. `OpenCode` needs
    /// all its files at once ([`AgentSettings::decides`]).
    fn says(&self, fs: &dyn ScopeFs, agent: &str, copy: &SkillCopy<'_>) -> Option<bool> {
        let said = |name: String| match self {
            Self::Claude(choices) => choices.get(&name).copied(),
            Self::Codex(doc) => {
                crate::ops::codex_disables(fs, doc, &copy.dir.join("SKILL.md"), &name)
                    .then_some(true)
            }
            Self::OpenCode(_) => None,
            Self::Pi(entries) => pi_excludes(entries, copy.dir, &name),
            Self::Grok { disabled, ignored } => {
                let form = |path: &Path| crate::ops::codex_path_form(fs, path);
                let under =
                    |path: &PathBuf| form(&copy.dir.join("SKILL.md")).starts_with(form(path));
                (disabled.contains(&name) || ignored.iter().any(under)).then_some(true)
            }
        };
        let names = copy.names_for(agent).into_iter();
        names
            .map(said)
            .reduce(|a, b| a.filter(|_| a == b))
            .flatten()
    }
}

/// A path from Grok Build's `ignore` or pi's `skills`, where `~` is the home.
/// Grok Build hides every skill at or under it, whichever link leads there
/// (measured with 1.0.122).
fn from_home(home: &Path, path: &str) -> PathBuf {
    path.strip_prefix("~/")
        .map_or_else(|| PathBuf::from(path), |rest| home.join(rest))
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
/// matches. A pattern can match the path of the folder or of its `SKILL.md`,
/// or one of these two names (measured with pi 1.12.0, whose `minimatch` has the
/// rules of `glob` with these options). Left out: `{a,b}`. `None` when no entry
/// matches.
fn pi_excludes(entries: &[String], dir: &Path, name: &str) -> Option<bool> {
    let any = |sign: char, matches: &dyn Fn(&str) -> bool| {
        entries
            .iter()
            .filter_map(|entry| entry.strip_prefix(sign))
            .any(matches)
    };
    let exact = |path: &str| pi_path_is(path, dir);
    let options = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: true,
    };
    let pattern = |pattern: &str| {
        // `glob` takes no `**` beside other text, such as `zt**`.
        let Ok(glob) = glob::Pattern::new(pattern) else {
            return pattern_matches(pattern, name);
        };
        let paths = pi_paths(dir);
        let mut all = paths.iter().map(String::as_str).chain([name, "SKILL.md"]);
        all.any(|path| glob.matches_with(path, options))
    };
    if any('-', &exact) {
        Some(true)
    } else if any('+', &exact) {
        Some(false)
    } else {
        any('!', &pattern).then_some(true)
    }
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
    /// Each file that is there and cannot be read.
    pub(crate) unread: Vec<UnreadFile>,
    /// Whether the Grok Build app is here ([`grok_app_is_here`]).
    grok_app: bool,
}

/// Whether the Grok Build app is on this machine, by the files it and its
/// `cursor-agent` command write at their first start. Both load a skill that
/// `[skills] disabled` in `~/.grok/config.toml` turns off: only `grok` in a
/// terminal reads that setting (app 3.37.9, `cursor-agent` 2026.11.13).
pub fn grok_app_is_here(fs: &dyn ScopeFs, scope: &NormalizedScope) -> bool {
    [".cursor/argv.json", ".cursor/cli-config.json"]
        .iter()
        .any(|file| {
            let file = scope.global_root_path(Path::new(file));
            fs.symlink_metadata(&file).is_ok()
        })
}

/// A settings file that is there and cannot be read.
pub(crate) struct UnreadFile {
    agent: &'static str,
    pub(crate) path: PathBuf,
    pub(crate) why: String,
    /// Folders of one repository can share it.
    places: Vec<Place>,
}

struct SettingsFile {
    agent: &'static str,
    path: PathBuf,
    place: Place,
    rules: AgentRules,
}

/// The files one agent reads, for each place where they are not the same.
pub(crate) struct AgentPlaces<'a> {
    everywhere: Vec<&'a SettingsFile>,
    home: Vec<&'a SettingsFile>,
    /// Only the projects with a file of their own, and whether each is in the
    /// home.
    projects: Vec<(&'a PhysicalRoot, bool, Vec<&'a SettingsFile>)>,
}

/// Where a settings file counts.
#[derive(Clone, PartialEq)]
enum Place {
    Everywhere,
    /// In this real folder and all below.
    Below(PathBuf),
    /// In this project, by its real folder.
    Project(PathBuf),
}

impl Place {
    /// Whether it holds the real folder `place`, or, without one, every
    /// folder.
    fn holds(&self, place: Option<&Path>) -> bool {
        match self {
            Self::Everywhere => true,
            Self::Below(folder) => {
                place.map_or(folder.parent().is_none(), |place| place.starts_with(folder))
            }
            Self::Project(project) => place == Some(project),
        }
    }

    /// Whether a file of `agent` here can be about `copy`. The user's list in
    /// pi is about global copies, a project's about its own.
    fn is_about(&self, agent: &str, copy: &SkillCopy<'_>) -> bool {
        agent != AgentId::PI || matches!(self, Self::Project(_)) == copy.project.is_some()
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
    /// All of them, also those that are not there.
    states: Vec<AgentState<'a>>,
}

impl Decision<'_> {
    /// Where the agents have the skill otherwise than in `outer`: one for each
    /// file that says so.
    fn differences(&self, outer: &Self, base: &SkillException) -> Vec<SkillException> {
        let has = |own: &AgentState<'_>| own.is_there && own.may_load;
        // One that `outer` does not know would do there as the general rules
        // say.
        let there = |here: &AgentState<'_>| {
            let mut states = outer.states.iter();
            let known = states.find(|own| own.name == here.name);
            known.map_or(
                (here.is_there && !is_off(outer.general), outer.general),
                |own| (has(own), own.by),
            )
        };
        let mut groups: Vec<(bool, Option<&Path>, Vec<&str>)> = Vec::new();
        for here in &self.states {
            if has(here) == there(here).0 {
                continue;
            }
            // The rule that decides. Where that is the one for everywhere, or
            // the agent is not there, its coming or going does.
            let rule = here
                .by
                .filter(|_| here.is_there && here.by != outer.general);
            let file = rule.map(|(_, file)| file).or(here.moved);
            let mut known = groups.iter_mut();
            match known.find(|(on, by, _)| (*on, *by) == (has(here), file)) {
                Some((.., names)) => names.push(here.name),
                None => groups.push((has(here), file, vec![here.name])),
            }
        }
        // Explore, or one that is not there, does not make it "some of them".
        let never = |own: &AgentState<'_>| {
            let (had, by) = there(own);
            !has(own) && !had && (!own.is_there || by.is_none())
        };
        let groups = groups.into_iter().map(|(on, file, names)| {
            let mut others = self.states.iter().filter(|own| !names.contains(&own.name));
            let is_for_all = others.all(never);
            let names = names.iter().filter(|_| !is_for_all);
            SkillException {
                on: Some(on),
                file: file.map(Path::to_path_buf),
                own_agents: names.map(|name| (*name).to_owned()).collect(),
                ..base.clone()
            }
        });
        groups.collect()
    }
}

fn is_off(by: Option<Decided<'_>>) -> bool {
    by.is_some_and(|(off, _)| off)
}

/// Every file `OpenCode` reads in `places`, real folders, in its order: its
/// config folder, which holds `own_file`; then `opencode.json` and
/// `.jsonc` in each folder from the root down to the real one where it
/// runs, past the top of the git repository; then the `.opencode` folder in each of
/// those. A folder's file that leads to the user's own, and an `.opencode`
/// that leads to the config folder, it does not read again; any other link
/// it does (measured with 2.6.7). With each the folder it is for, and the
/// name of the agent a Markdown file is about.
fn opencode_files<'a>(
    fs: &dyn ScopeFs,
    own_file: &Path,
    in_folder: &[&str],
    places: impl Iterator<Item = &'a Path>,
    edit: Option<&Path>,
    look: Look<'_>,
) -> Vec<FileRead> {
    // In the order of a sorted path, a folder comes before those in it.
    let folders: BTreeSet<&Path> = places.flat_map(Path::ancestors).collect();
    let config = own_file.parent();
    let real_config = config.and_then(|config| fs.canonicalize(config).ok());
    let mut files: Vec<_> = config
        .into_iter()
        .flat_map(|config| opencode_config::files_in(fs, config, look))
        .map(|(path, agent)| (Place::Everywhere, path, agent))
        .collect();
    let settings = files.iter().filter(|(_, _, agent)| agent.is_none());
    let users: Vec<_> = settings
        .filter_map(|(_, path, _)| fs.canonicalize(path).ok())
        .collect();
    for folder in &folders {
        for file in in_folder {
            let path = folder.join(file);
            look(&path);
            let real = fs.canonicalize(&path);
            if Some(path.as_path()) == edit || real.is_ok_and(|real| !users.contains(&real)) {
                files.push((Place::Below(folder.to_path_buf()), path, None));
            }
        }
    }
    for folder in folders {
        let config = folder.join(".opencode");
        if fs.symlink_metadata(&config).is_err() {
            look(&config);
        } else if fs.canonicalize(&config).ok() != real_config {
            let found = opencode_config::files_in(fs, &config, look).into_iter();
            files.extend(
                found.map(|(path, agent)| (Place::Below(folder.to_path_buf()), path, agent)),
            );
        }
    }
    files
}

impl AgentSettings {
    /// Reads every settings file of every agent, for the home and each project
    /// of `scope`. One that is missing or cannot be read says nothing.
    pub fn read(fs: &dyn ScopeFs, scope: &NormalizedScope, look: Look<'_>) -> Self {
        let mut all = Self::of(fs, scope, true);
        for (agent, ..) in AGENT_SETTINGS_FILES {
            all.add(fs, scope, agent, None, look);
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
        let mut all = Self::of(fs, scope, in_projects);
        let file = scope.global_root_path(Path::new(settings_file(agent).unwrap_or_default()));
        all.add(fs, scope, agent.as_str(), Some((&file, own)), &mut |_| {});
        all
    }

    /// Preview a project edit in the same order as a scan, including later overrides.
    pub(crate) fn with_project(
        fs: &dyn ScopeFs,
        scope: &NormalizedScope,
        agent: &AgentId,
        project: &Path,
        text: &[u8],
    ) -> Self {
        let mut all = Self::of(fs, scope, true);
        all.projects.retain(|root| root.lexical == project);
        let path = all.projects.first().map_or(project, |root| &root.canonical);
        let file = project_file(agent, path);
        all.add(
            fs,
            scope,
            agent.as_str(),
            file.as_deref().map(|path| (path, text)),
            &mut |_| {},
        );
        all
    }

    fn of(fs: &dyn ScopeFs, scope: &NormalizedScope, in_projects: bool) -> Self {
        let projects = scope.projects.iter().filter(|_| in_projects);
        Self {
            home: scope.home.clone(),
            projects: projects.cloned().collect(),
            files: Vec::new(),
            unread: Vec::new(),
            grok_app: grok_app_is_here(fs, scope),
        }
    }

    /// Whether `agent` has an app here that loads a skill its setting turns
    /// off.
    fn app_ignores_settings(&self, agent: &AgentId) -> bool {
        self.grok_app && agent.as_str() == AgentId::GROK_BUILD
    }

    fn add(
        &mut self,
        fs: &dyn ScopeFs,
        scope: &NormalizedScope,
        agent: &str,
        own: Option<(&Path, &[u8])>,
        look: Look<'_>,
    ) {
        let mut agents = AGENT_SETTINGS_FILES.iter();
        let Some((agent, file, _)) = agents.find(|(id, ..)| **id == *agent) else {
            return;
        };
        let own_file = scope.global_root_path(Path::new(file));
        let projects = self.projects.iter().map(|root| root.canonical.as_path());
        let projects: Vec<_> = projects.collect();
        let edit = own.map(|(path, _)| path);
        let files = files_read(
            fs,
            agent,
            &own_file,
            &self.home.canonical,
            &projects,
            edit,
            look,
        );
        // A link can lead to the own file by another path.
        let real_own = edit.and_then(|path| fs.canonicalize(path).ok());
        let is_own = |path: &Path| {
            Some(path) == edit || real_own.is_some() && fs.canonicalize(path).ok() == real_own
        };
        let home = &scope.home.lexical;
        for (place, path, own_agent) in files {
            let own_agent = own_agent.as_deref();
            let rules = match own.filter(|_| is_own(&path)) {
                Some((_, own)) => Ok(AgentRules::parse(home, agent, own, own_agent)),
                None => AgentRules::read(fs, home, agent, &path, own_agent),
            };
            let path = self.as_given(path);
            match rules {
                Ok(None) => {}
                Ok(Some(rules)) => self.files.push(SettingsFile {
                    agent,
                    path,
                    place,
                    rules,
                }),
                Err(why) => {
                    let mut known = self.unread.iter_mut();
                    match known.find(|file| file.path == path) {
                        Some(file) => file.places.push(place),
                        None => self.unread.push(UnreadFile {
                            agent,
                            path,
                            why,
                            places: vec![place],
                        }),
                    }
                }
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

    /// The files `agent` reads when it runs in the real folder `place`, or,
    /// without one, those that count everywhere.
    fn files_in(&self, agent: &str, place: Option<&Path>) -> Vec<&SettingsFile> {
        let files = self.files.iter().filter(|file| file.agent == agent);
        files.filter(|file| file.place.holds(place)).collect()
    }

    /// What `agent` reads everywhere, in the home, and in the projects.
    pub(crate) fn places(&self, agent: &AgentId) -> AgentPlaces<'_> {
        let files_in = |place| self.files_in(agent.as_str(), place);
        let real_home = self.home.canonical.as_path();
        let is_in_home = |project: &PhysicalRoot| project.canonical.starts_with(real_home);
        // With no project outside the home, what counts there is everywhere.
        let is_all = self.projects.iter().all(is_in_home);
        let everywhere = files_in(is_all.then_some(real_home));
        let home = files_in(Some(real_home));
        let projects = self.projects.iter().filter_map(|project| {
            let in_home = is_in_home(project);
            let outer = if in_home { &home } else { &everywhere };
            let files = files_in(Some(&project.canonical));
            let mut pairs = files.iter().zip(outer);
            let is_same =
                files.len() == outer.len() && pairs.all(|(file, by)| std::ptr::eq(*file, *by));
            (!is_same).then_some((project, in_home, files))
        });
        let projects = projects.collect();
        AgentPlaces {
            everywhere,
            home,
            projects,
        }
    }

    /// What `agent` does with `copy` by the `files` it reads.
    fn decides<'a>(
        fs: &dyn ScopeFs,
        agent: &str,
        copy: &SkillCopy<'_>,
        files: &[&'a SettingsFile],
    ) -> Decision<'a> {
        let files = files.iter().copied();
        if agent != AgentId::OPEN_CODE {
            let general = files
                .rev()
                .filter(|file| file.place.is_about(agent, copy))
                .find_map(|file| Some((file.rules.says(fs, agent, copy)?, file.path.as_path())));
            return Decision {
                general,
                agents: vec![("", general)],
                states: vec![AgentState {
                    name: "",
                    is_there: true,
                    may_load: !is_off(general),
                    by: general,
                    moved: None,
                }],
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
        let (general, states) = opencode_config::agents_decide(&rules, &name);
        let counts = states.iter().filter(|own| own.is_there);
        let counts = counts.filter(|own| own.by.is_some() || own.name != opencode_config::EXPLORE);
        Decision {
            general,
            agents: counts.map(|own| (own.name, own.by)).collect(),
            states,
        }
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
        Self::decides(fs, agent, copy, &self.files_in(agent, None)).general
    }

    fn project_path<'a>(&'a self, project: &'a Path) -> &'a Path {
        self.projects
            .iter()
            .find(|root| root.lexical == project)
            .map_or(project, |root| &root.canonical)
    }

    /// The setting of `agent` that turns `copy` off where the copy is, for
    /// every agent of its own. `None` while the agent's app still loads it.
    pub fn turned_off(
        &self,
        fs: &dyn ScopeFs,
        agent: &AgentId,
        copy: &SkillCopy<'_>,
    ) -> Option<AgentSetting> {
        if self.app_ignores_settings(agent) {
            return None;
        }
        let place = copy
            .project
            .map_or(self.home.canonical.as_path(), |p| self.project_path(p));
        let files = self.files_in(agent.as_str(), Some(place));
        let here = Self::decides(fs, agent.as_str(), copy, &files);
        let (_, first) = here.agents.first()?;
        let all = here.agents.iter().all(|(_, by)| is_off(*by));
        let (_, file) = here.general.filter(|(off, _)| *off).or(*first)?;
        let mut files = self.files.iter();
        let at_home =
            files.any(|by| by.path == *file && by.place.holds(Some(&self.home.canonical)));
        all.then(|| AgentSetting {
            agent: agent.clone(),
            file: file.to_path_buf(),
            project: copy.project.filter(|_| !at_home).map(Path::to_path_buf),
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
            let files = self.files_in(agent.as_str(), Some(&place.canonical));
            let here = Self::decides(fs, agent.as_str(), copy, &files);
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
    /// each project those that have it otherwise there, or by another file,
    /// then each file that could not be read. This is the one answer to where
    /// a change does not hold.
    pub(crate) fn exceptions(
        &self,
        fs: &dyn ScopeFs,
        agent: &AgentId,
        copy: &SkillCopy<'_>,
        on: bool,
    ) -> Vec<SkillException> {
        let decides = |files: &[_]| Self::decides(fs, agent.as_str(), copy, files);
        let places = self.places(agent);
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
                on: Some(!is_off(by)),
                file: by.map(|(_, file)| file.to_path_buf()),
                own_agents: if names.len() == here.agents.len() {
                    Vec::new()
                } else {
                    names
                },
                ..base.clone()
            }));
        };
        let base = SkillException::of(agent);
        if let Some(project) = copy.project {
            let place = self.project_path(project);
            let files = self.files_in(agent.as_str(), Some(place));
            add(
                &decides(&files),
                None,
                SkillException {
                    project: Some(project.to_owned()),
                    ..base
                },
            );
            return found;
        }
        let everywhere = decides(&places.everywhere);
        add(&everywhere, None, base.clone());
        let in_app = self.still_in_app(agent, &everywhere).filter(|_| !on);
        let home = decides(&places.home);
        let in_home = SkillException {
            in_home: true,
            ..base.clone()
        };
        add(&home, Some(&everywhere), in_home);
        for (project, in_home, files) in &places.projects {
            let outer = if *in_home { &home } else { &everywhere };
            let in_project = SkillException {
                project: Some(project.lexical.clone()),
                ..base.clone()
            };
            add(&decides(files), Some(outer), in_project);
        }
        let unread = self.unread.iter();
        let unread = unread.filter(|file| file.agent == agent.as_str());
        found.extend(unread.map(|file| SkillException::unread(agent, None, &file.path)));
        found.extend(in_app);
        found
    }

    /// That the app of `agent` still loads a skill its settings have off
    /// `everywhere`.
    fn still_in_app(&self, agent: &AgentId, everywhere: &Decision<'_>) -> Option<SkillException> {
        let (_, file) = everywhere.general.filter(|(off, _)| *off)?;
        self.app_ignores_settings(agent).then(|| SkillException {
            file: Some(file.to_path_buf()),
            ..SkillException::in_app(agent)
        })
    }

    /// That the app of `agent` still loads `copy`, global or a project's,
    /// which the agent's settings have off everywhere.
    pub(crate) fn off_but_in_app(
        &self,
        places: &AgentPlaces<'_>,
        fs: &dyn ScopeFs,
        agent: &AgentId,
        copy: &SkillCopy<'_>,
    ) -> Option<SkillException> {
        if !self.app_ignores_settings(agent) {
            return None;
        }
        let everywhere = Self::decides(fs, agent.as_str(), copy, &places.everywhere);
        self.still_in_app(agent, &everywhere)
    }

    /// Where `agent` has the global `copy` otherwise than everywhere else: in
    /// the home, then in each project. A project with a file that could not be
    /// read is only named as that, whatever its other files say.
    pub(crate) fn differences(
        &self,
        places: &AgentPlaces<'_>,
        fs: &dyn ScopeFs,
        agent: &AgentId,
        copy: &SkillCopy<'_>,
    ) -> Vec<SkillException> {
        let mut found = Vec::new();
        let base = SkillException::of(agent);
        // Most skills and agents: no file counts in only some places.
        if !places.projects.is_empty() || places.home.len() != places.everywhere.len() {
            let decides = |files: &[_]| Self::decides(fs, agent.as_str(), copy, files);
            let everywhere = decides(&places.everywhere);
            let home = decides(&places.home);
            let in_home = SkillException {
                in_home: true,
                ..base.clone()
            };
            found.extend(home.differences(&everywhere, &in_home));
            for (project, in_home, files) in &places.projects {
                let outer = if *in_home { &home } else { &everywhere };
                let in_project = SkillException {
                    project: Some(project.lexical.clone()),
                    ..base.clone()
                };
                found.extend(decides(files).differences(outer, &in_project));
            }
        }
        let real_home = self.home.canonical.as_path();
        let unread = self.unread.iter();
        for file in unread.filter(|file| file.agent == agent.as_str()) {
            let holds = |place| {
                let mut places = file.places.iter();
                places.any(|by| by.is_about(agent.as_str(), copy) && by.holds(place))
            };
            // The user's own file comes first, so what a project says stands.
            if holds(None) {
                found.push(SkillException::unread(agent, None, &file.path));
                continue;
            }
            let in_home = holds(Some(real_home));
            let is_in_home = |project: &PhysicalRoot| project.canonical.starts_with(real_home);
            let projects = self
                .projects
                .iter()
                .filter(|project| holds(Some(&project.canonical)));
            let projects: Vec<_> = projects.collect();
            found.retain(|by| {
                let mut projects = projects.iter();
                let is_there = in_home && by.in_home
                    || projects.any(|project| by.project.as_ref() == Some(&project.lexical));
                by.unread || !is_there
            });
            if in_home {
                found.push(SkillException {
                    in_home,
                    ..SkillException::unread(agent, None, &file.path)
                });
            }
            let others = projects
                .iter()
                .filter(|project| !(in_home && is_in_home(project)));
            found.extend(
                others.map(|project| {
                    SkillException::unread(agent, Some(&project.lexical), &file.path)
                }),
            );
        }
        found
    }
}
