//! The setting each agent keeps in its own config file that hides one skill,
//! and what each agent takes it to mean. The scan, the desktop rows and the
//! switch that writes these settings (`ops_agent_switch`) all read them here,
//! so they agree on what is off.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::identity::AgentId;
use crate::opencode_config::{parse_skill_rules, pattern_matches, OpencodeSkillRules};
use crate::ports::ScopeFs;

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

/// What an agent's setting can name a copy by.
#[derive(Debug, Clone, Copy)]
pub struct SkillCopy<'a> {
    /// The skill's folder, where the agent finds it.
    pub dir: &'a Path,
    /// `name` in the header of its `SKILL.md`.
    pub header: Option<&'a str>,
    /// False for a project's copy.
    pub global: bool,
}

impl SkillCopy<'_> {
    fn folder(&self) -> &str {
        self.dir
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
    }

    fn header(&self) -> Option<&str> {
        self.header.map(str::trim).filter(|name| !name.is_empty())
    }
}

/// The rules one agent's settings file holds about skills.
pub(crate) enum AgentRules {
    /// The names `skillOverrides` sets to `off`.
    Claude(Vec<String>),
    /// Ordered `[[skills.config]]` name and path rows.
    Codex(toml_edit::DocumentMut),
    OpenCode(OpencodeSkillRules),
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
            AgentId::OPEN_CODE => Self::OpenCode(parse_skill_rules(text)),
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

    /// Whether the rules hide `copy`, by the name that agent matches.
    pub(crate) fn hides(&self, fs: &dyn ScopeFs, copy: &SkillCopy<'_>) -> bool {
        match self {
            Self::Claude(off) => off.iter().any(|name| name == copy.folder()),
            Self::Codex(doc) => crate::ops::codex_disables(
                fs,
                doc,
                &copy.dir.join("SKILL.md"),
                copy.header().unwrap_or_else(|| copy.folder()),
            ),
            Self::OpenCode(rules) => rules.is_denied(copy.folder()),
            Self::Pi(entries) => copy.global && pi_excludes(entries, copy),
            Self::Grok(disabled) => {
                let name = copy
                    .header()
                    .map(grok_name)
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| grok_name(copy.folder()));
                disabled.contains(&name)
            }
        }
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
/// matches. A pattern with no `/` names the skill's folder. pi applies the
/// user's entries to global skills only.
fn pi_excludes(entries: &[String], copy: &SkillCopy<'_>) -> bool {
    let any = |sign: char, matches: &dyn Fn(&str) -> bool| {
        entries
            .iter()
            .filter_map(|entry| entry.strip_prefix(sign))
            .any(matches)
    };
    let exact = |path: &str| pi_path_is(path, copy.dir);
    any('-', &exact)
        || !any('+', &exact)
            && any('!', &|pattern| {
                if pattern.contains('/') {
                    pi_paths(copy.dir)
                        .iter()
                        .any(|path| pattern_matches(pattern, path))
                } else {
                    pattern_matches(pattern, copy.folder())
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

/// Every agent's rules, read once.
pub struct AgentSettings(Vec<(&'static str, AgentRules)>);

impl AgentSettings {
    /// Reads each file of [`AGENT_SETTINGS_FILES`] at the place `resolve`
    /// gives it. A missing or unreadable file hides nothing.
    pub fn read(fs: &dyn ScopeFs, resolve: impl Fn(&Path) -> PathBuf) -> Self {
        Self(
            AGENT_SETTINGS_FILES
                .iter()
                .filter_map(|(agent, file)| {
                    let text = fs
                        .read_capped(
                            &resolve(Path::new(file)),
                            crate::opencode_config::OPENCODE_CONFIG_MAX_BYTES,
                        )
                        .ok()?;
                    Some((*agent, AgentRules::parse(agent, &text)?))
                })
                .collect(),
        )
    }

    /// Whether the settings of `agent` hide `copy`.
    pub fn hides(&self, fs: &dyn ScopeFs, agent: &str, copy: &SkillCopy<'_>) -> bool {
        self.0
            .iter()
            .any(|(id, rules)| *id == agent && rules.hides(fs, copy))
    }
}
