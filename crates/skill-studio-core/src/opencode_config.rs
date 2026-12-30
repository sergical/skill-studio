//! `OpenCode`'s own per-skill disable switch: `opencode.json`
//! `permission.skill.<name-or-glob> = "deny"`.
//!
//! Ported from the desktop app's `skills/opencode_skill_permission.rs`,
//! which this module replaces. `OpenCode` also reads `opencode.jsonc` (with
//! comments). This module reads it too, and no code writes it, so a change
//! never drops the user's comments ([`OpencodeConfigKind::Jsonc`]).
//!
//! The config directory itself is not resolved here: `~/.config/opencode`
//! is only `OpenCode`'s *default*, and `XDG_CONFIG_HOME`/`OPENCODE_CONFIG_DIR`
//! move it (`docs/agent-skill-conventions.md`). Per this crate's own
//! rule against reading environment variables, the caller (the host
//! adapter, `skill_studio_host::opencode_config_dir`) resolves the env
//! overrides and passes the effective directory in.
//!
//! ## The deny rule shape, confirmed
//!
//! The v2 skills doc page (<https://opencode.ai/v2/docs/skills/>) describes
//! deny as a permission rule with an `effect` field
//! (`{action, resource, effect: "deny"}`), which raised the question of
//! whether the config-file key this module writes is still read. It is: the
//! `{effect: ...}` shape (`packages/schema/src/permission.ts`,
//! `PermissionV2.Rule`) is the *runtime* ask/approve protocol between the
//! client and the server, not what `opencode.json` holds. The config file's
//! `permission` key still decodes through the v1-named
//! `ConfigPermissionV1.Info` schema
//! (`packages/core/src/v1/config/permission.ts`): a record whose `skill`
//! entry is either one [`Action`] for every skill or an object mapping a
//! glob pattern to an [`Action`] - exactly `permission.skill.<name> =
//! "deny"`. Source: `anomalyco/opencode` (served for `sst/opencode`),
//! branch `dev`, commit `83452558f70207ddaeaffce68b36ebac77019fae`, files
//! `packages/core/src/v1/config/permission.ts` and
//! `packages/opencode/src/permission/index.ts` (`fromConfig`, which builds
//! the runtime ruleset from that same config shape).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ports::{FileKind, ScopeFs};

/// The action string `opencode.json` uses for a skill `OpenCode` hides.
const DENY: &str = "deny";

/// `<config_dir>/opencode.json`.
pub fn opencode_json_path(config_dir: &Path) -> PathBuf {
    config_dir.join("opencode.json")
}

/// `<config_dir>/opencode.jsonc` - the sibling with comments, which no code
/// writes.
pub fn opencode_jsonc_path(config_dir: &Path) -> PathBuf {
    config_dir.join("opencode.jsonc")
}

/// Which `OpenCode` config format is present.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum OpencodeConfigKind {
    /// `opencode.json` exists (read and written).
    Json,
    /// Only `opencode.jsonc` exists (read, never written).
    Jsonc,
}

/// Which config file exists, if any - `None` when neither does (`OpenCode`
/// isn't configured, or uses its defaults).
pub fn detect_config_kind(fs: &dyn ScopeFs, config_dir: &Path) -> Option<OpencodeConfigKind> {
    if fs.symlink_metadata(&opencode_json_path(config_dir)).is_ok() {
        Some(OpencodeConfigKind::Json)
    } else if fs
        .symlink_metadata(&opencode_jsonc_path(config_dir))
        .is_ok()
    {
        Some(OpencodeConfigKind::Jsonc)
    } else {
        None
    }
}

/// Largest `opencode.json` this module will read. Larger is treated as
/// unreadable rather than silently truncated.
pub const OPENCODE_CONFIG_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// One `permission.skill` (v1) or `permissions[]` (v2) rule: a pattern (or
/// `resource` glob) paired with the effect it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRule {
    /// The pattern (v1 key, or v2 `resource`) matched against a skill name.
    pub pattern: String,
    /// The rule's `Action`/`effect`: `"ask"`, `"allow"`, or `"deny"`.
    pub effect: String,
}

/// One of `OpenCode`'s own agents, such as `build`, as one file sets it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnAgent {
    name: String,
    /// The file takes the agent out, with every rule about it so far.
    disabled: bool,
    rules: Vec<SkillRule>,
}

/// What one of `OpenCode`'s files says about skills: a config file, or the
/// Markdown file of one agent. In each list the last rule that matches a
/// skill decides, also over the files read before (measured with `OpenCode`
/// 2.6.7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OpencodeRules {
    /// For every agent that has no rule of its own about the skill.
    general: Vec<SkillRule>,
    agents: Vec<OwnAgent>,
}

/// `tools` and `permission`, the older way to write rules.
const OLD: bool = false;
/// The `permissions` list, the newer way.
const NEW: bool = true;

impl OpencodeRules {
    /// The rules in the config file `bytes`, which may hold comments; `None`
    /// when it is no JSON object. Empty stands for no file.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let Some(root) = jsonc_parser::parse_to_serde_value(text, &Default::default()).ok()? else {
            return Some(Self::default());
        };
        let root = root.as_object()?;
        let mut general = skill_rules(root, OLD);
        general.extend(skill_rules(root, NEW));
        let mut agents: Vec<OwnAgent> = Vec::new();
        // An agent under a later one of these keys replaces the same one
        // under an earlier, wherever they stand.
        for (key, way) in [("agent", OLD), ("mode", OLD), ("agents", NEW)] {
            for (name, entry) in root
                .get(key)
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                if let Some(entry) = entry.as_object() {
                    agents.retain(|agent| agent.name != *name);
                    agents.push(OwnAgent::of(name, entry, way));
                }
            }
        }
        Some(Self { general, agents })
    }

    /// The rules in the header of an agent's Markdown file `bytes`. `name` is
    /// what its path calls it. `None` when the header cannot be read.
    pub(crate) fn parse_agent_file(name: &str, bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut lines = text.lines();
        let mut header = String::new();
        if lines.next().map(str::trim_end) == Some("---") {
            for line in lines.take_while(|line| line.trim_end() != "---") {
                header.push_str(line);
                header.push('\n');
            }
        }
        let entry = match crate::yaml::from_str(&header).ok()? {
            Value::Null => serde_json::Map::new(),
            Value::Object(entry) => entry,
            _ => return None,
        };
        let newer = ["permissions", "request", "system", "disabled"];
        let way = newer.iter().any(|key| entry.contains_key(*key));
        let name = entry.get("name").and_then(Value::as_str).unwrap_or(name);
        Some(Self {
            general: Vec::new(),
            agents: vec![OwnAgent::of(name, &entry, way)],
        })
    }

    /// Whether the file says nothing that could decide a skill.
    pub(crate) fn is_empty(&self) -> bool {
        self.general.is_empty() && self.agents.is_empty()
    }
}

impl OwnAgent {
    fn of(name: &str, entry: &serde_json::Map<String, Value>, way: bool) -> Self {
        let key = if way == NEW { "disabled" } else { "disable" };
        Self {
            name: name.to_owned(),
            disabled: entry.get(key).and_then(Value::as_bool) == Some(true),
            rules: skill_rules(entry, way),
        }
    }
}

/// The rules about skills in `entry`, a config file or one agent in it. A
/// rule for every tool, such as `"permission": "allow"`, is one for skills
/// too. Of the older two, `tools` comes first wherever it stands.
fn skill_rules(entry: &serde_json::Map<String, Value>, way: bool) -> Vec<SkillRule> {
    let mut rules = Vec::new();
    let mut add = |pattern: &str, effect: &str| {
        rules.push(SkillRule {
            pattern: pattern.to_owned(),
            effect: effect.to_owned(),
        });
    };
    let about_skills = |key: &str| pattern_matches(key, "skill");
    if way == NEW {
        let list = entry.get("permissions").and_then(Value::as_array);
        for rule in list.into_iter().flatten() {
            let said = |key: &str| rule.get(key).and_then(Value::as_str);
            if let (Some(action), Some(resource), Some(effect)) =
                (said("action"), said("resource"), said("effect"))
            {
                if about_skills(action) {
                    add(resource, effect);
                }
            }
        }
        return rules;
    }
    let entries = |key: &str| {
        let entries = entry.get(key).and_then(Value::as_object);
        entries.into_iter().flatten()
    };
    for (_, on) in entries("tools").filter(|(tool, _)| about_skills(tool)) {
        if let Some(on) = on.as_bool() {
            add("*", if on { "allow" } else { DENY });
        }
    }
    if let Some(effect) = entry.get("permission").and_then(Value::as_str) {
        add("*", effect);
    }
    for (_, rule) in entries("permission").filter(|(tool, _)| about_skills(tool)) {
        if let Some(effect) = rule.as_str() {
            add("*", effect);
        }
        for (pattern, effect) in rule.as_object().into_iter().flatten() {
            if let Some(effect) = effect.as_str() {
                add(pattern, effect);
            }
        }
    }
    rules
}

/// One of `OpenCode`'s agents, and a skill.
#[derive(Clone, Copy)]
pub(crate) struct AgentState<'a> {
    pub(crate) name: &'a str,
    /// Whether the agent is there: a file can take it out.
    pub(crate) is_there: bool,
    /// Whether it may load the skill, by a rule or by itself.
    pub(crate) may_load: bool,
    /// The rule for that, its own or a general one.
    pub(crate) by: Option<Decided<'a>>,
    /// The file that took the agent out last, or brought it back.
    pub(crate) moved: Option<&'a Path>,
}

/// Each of `OpenCode`'s agents that people see, by `files` in the order
/// `OpenCode` reads them. First what the general rules say about the skill
/// `name`, if they say anything.
pub(crate) fn agents_decide<'a>(
    files: &[(&'a OpencodeRules, &'a Path)],
    name: &str,
) -> (Option<Decided<'a>>, Vec<AgentState<'a>>) {
    let last = |rules: &[SkillRule], file| {
        let mut rules = rules.iter();
        let rule = rules.rfind(|rule| pattern_matches(&rule.pattern, name))?;
        Some((rule.effect == DENY, file))
    };
    let general = files
        .iter()
        .rev()
        .find_map(|(rules, file)| last(&rules.general, *file));
    let state = |name, may_load| AgentState {
        name,
        is_there: true,
        may_load,
        by: None,
        moved: None,
    };
    let built_in = BUILT_IN.iter().filter_map(|(name, has)| match has {
        Skills::All => Some(state(name, true)),
        Skills::None => Some(state(name, false)),
        Skills::Hidden => None,
    });
    let mut own: Vec<_> = built_in.collect();
    let is_hidden = |name| BUILT_IN.contains(&(name, Skills::Hidden));
    for (agent, file) in files
        .iter()
        .flat_map(|(rules, file)| rules.agents.iter().map(move |agent| (agent, *file)))
        .filter(|(agent, _)| !is_hidden(agent.name.as_str()))
    {
        let at = own.iter().position(|own| own.name == agent.name);
        let at = at.unwrap_or_else(|| {
            own.push(state(&agent.name, true));
            own.len() - 1
        });
        let own = &mut own[at];
        // One that comes back may load every skill, also Explore.
        if agent.disabled || !own.is_there {
            *own = AgentState {
                is_there: !agent.disabled,
                moved: Some(file),
                ..state(own.name, true)
            };
        }
        if own.is_there {
            own.by = last(&agent.rules, file).or(own.by);
        }
    }
    let agents = own.into_iter().map(|own| {
        let by = own.by.or(general);
        let may_load = by.map_or(own.may_load, |(off, _)| !off);
        AgentState {
            may_load,
            by,
            ..own
        }
    });
    (general, agents.collect())
}

/// Whether a skill is off, and the file that says so.
pub(crate) type Decided<'a> = (bool, &'a Path);

/// Which skills an agent has without a rule.
#[derive(PartialEq)]
enum Skills {
    All,
    None,
    /// `OpenCode` runs it by itself, and it loads no skill.
    Hidden,
}

/// The agent that has no skill unless a rule gives it one.
pub(crate) const EXPLORE: &str = "explore";

/// The agents `OpenCode` comes with (measured with 2.6.7, by `opencode debug
/// agents` in an empty home).
const BUILT_IN: [(&str, Skills); 7] = [
    ("build", Skills::All),
    ("plan", Skills::All),
    ("general", Skills::All),
    (EXPLORE, Skills::None),
    ("compaction", Skills::Hidden),
    ("title", Skills::Hidden),
    ("summary", Skills::Hidden),
];

/// The folders of agents in one of `OpenCode`'s config folders, and whether it
/// reads the folders in them too.
const AGENT_FOLDERS: [(&str, bool); 4] = [
    ("agent", true),
    ("agents", true),
    ("mode", false),
    ("modes", false),
];

/// Where [`files_in`] looks in `folder`, also when nothing is there.
pub(crate) fn places_in(folder: &Path) -> Vec<PathBuf> {
    let mut places = vec![opencode_json_path(folder), opencode_jsonc_path(folder)];
    places.extend(AGENT_FOLDERS.map(|(kind, _)| folder.join(kind)));
    places
}

/// The files with rules in one of `OpenCode`'s config folders, in the order
/// it reads them. An agent's Markdown file comes with the name its path gives
/// the agent. It follows links, as `OpenCode` does, into each real folder once.
pub(crate) fn files_in(fs: &dyn ScopeFs, folder: &Path) -> Vec<(PathBuf, Option<String>)> {
    let mut files = vec![
        (opencode_json_path(folder), None),
        (opencode_jsonc_path(folder), None),
    ];
    for (kind, deep) in AGENT_FOLDERS {
        let root = folder.join(kind);
        if fs.symlink_metadata(&root).is_err() {
            continue;
        }
        let mut found = Vec::new();
        let mut folders = vec![root.clone()];
        let mut seen = Vec::new();
        while let Some(dir) = folders.pop() {
            let real = fs.canonicalize(&dir).ok();
            if seen.contains(&real) {
                continue;
            }
            seen.push(real);
            for entry in fs.read_dir(&dir).unwrap_or_default() {
                let path = dir.join(&entry.name);
                let links_to_folder = || {
                    let real = fs.canonicalize(&path).ok()?;
                    Some(fs.symlink_metadata(&real).ok()?.kind == FileKind::Dir)
                };
                if entry.kind == FileKind::Dir
                    || entry.kind == FileKind::Symlink && links_to_folder() == Some(true)
                {
                    folders.extend(deep.then_some(path));
                } else if path.extension().is_some_and(|end| end == "md") {
                    found.push(path);
                }
            }
        }
        found.sort();
        files.extend(found.into_iter().map(|path| {
            let name = path.strip_prefix(&root).unwrap_or(&path).with_extension("");
            let name = name.to_string_lossy().into_owned();
            (path, Some(name))
        }));
    }
    files
}

/// Whether a pattern matches `name`, all of it: `*` stands for any text and
/// `?` for one character. A repo can hold the pattern, so it takes no more
/// than the product of both lengths.
pub fn pattern_matches(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<_>, Vec<_>) = (pattern.chars().collect(), name.chars().collect());
    let (mut at, mut next) = (0, 0);
    // The last `*`, and where in `name` the text after it was tried.
    let mut star = None;
    while next < name.len() {
        match pattern.get(at) {
            Some('*') => {
                star = Some((at, next));
                at += 1;
            }
            Some(want) if *want == '?' || *want == name[next] => {
                at += 1;
                next += 1;
            }
            _ => {
                let Some((from, tried)) = star else {
                    return false;
                };
                star = Some((from, tried + 1));
                (at, next) = (from + 1, tried + 1);
            }
        }
    }
    pattern[at..].iter().all(|rest| *rest == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FixtureBuilder;

    struct Read(OpencodeRules);

    impl Read {
        fn is_denied(&self, name: &str) -> bool {
            let files = [(&self.0, Path::new("opencode.json"))];
            let (general, _) = agents_decide(&files, name);
            general.is_some_and(|(off, _)| off)
        }
    }

    fn read_skill_rules(fs: &dyn ScopeFs, dir: &Path) -> Read {
        let text = fs.read_capped(&opencode_json_path(dir), u64::MAX).unwrap();
        Read(OpencodeRules::parse(&text).unwrap())
    }

    #[test]
    fn pattern_matches_exact_name() {
        assert!(pattern_matches("find-bugs", "find-bugs"));
        assert!(!pattern_matches("find-bugs", "write-tests"));
    }

    #[test]
    fn pattern_matches_star_glob() {
        assert!(pattern_matches("internal-*", "internal-foo"));
        assert!(!pattern_matches("internal-*", "external-foo"));
        assert!(pattern_matches("*-internal", "foo-internal"));
        assert!(pattern_matches("*", "anything"));
    }

    #[test]
    fn reads_denied_patterns_from_an_existing_config() {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permission": {"skill": {"find-bugs": "deny", "write-tests": "allow"}}}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(rules.is_denied("find-bugs"));
        assert!(!rules.is_denied("write-tests"));
    }

    #[test]
    fn jsonc_only_config_reports_as_jsonc() {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file("/home/.config/opencode/opencode.jsonc", b"// comment\n{}")
            .build_fs();
        assert_eq!(
            detect_config_kind(&fs, Path::new("/home/.config/opencode")),
            Some(OpencodeConfigKind::Jsonc)
        );
    }

    /// Flow: a v2 `permissions[]` deny rule for a skill.
    /// Expectation: `is_denied` denies the matching skill and leaves an
    /// unmatched one enabled.
    /// Failure: a skill either shown enabled despite the rule, or the rule
    /// wrongly matching a skill outside its pattern.
    #[test]
    fn a_v2_permissions_array_deny_rule_disables_the_skill_or_names_the_skill_shown_enabled() {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permissions":[{"action":"skill","resource":"eps*","effect":"deny"}]}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(
            rules.is_denied("epsilon"),
            "epsilon (matching \"eps*\") reported enabled"
        );
        assert!(
            !rules.is_denied("alpha"),
            "alpha (not matching \"eps*\") reported denied"
        );
    }

    /// Flow: two v2 rules for the same skill in opposite orders.
    /// Expectation: the later rule wins either way.
    /// Failure: the earlier rule wins instead, i.e. rule order is ignored.
    #[test]
    fn a_later_v2_rule_overrides_an_earlier_one_or_names_the_rule_it_ignored() {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permissions":[{"action":"skill","resource":"*","effect":"deny"},{"action":"skill","resource":"epsilon","effect":"allow"}]}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(
            !rules.is_denied("epsilon"),
            "later \"allow epsilon\" rule was ignored"
        );

        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permissions":[{"action":"skill","resource":"epsilon","effect":"allow"},{"action":"skill","resource":"*","effect":"deny"}]}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(
            rules.is_denied("epsilon"),
            "later \"deny *\" rule was ignored"
        );
    }

    /// Flow: `permission.skill = "deny"` (a bare string, not an object).
    /// Expectation: every skill is denied, matching `ConfigPermissionV1.Rule
    /// = Action | Object` - a bare `Action` applies to every skill.
    /// Failure: the bare string silently yields no denied skills.
    #[test]
    fn a_bare_skill_deny_string_denies_every_skill_or_names_the_skill_it_let_through() {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permission": {"skill": "deny"}}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(
            rules.is_denied("anything"),
            "a bare \"deny\" string let \"anything\" through"
        );
    }

    /// Flow: `{"zzz": "deny", "*": "allow"}` - key order (`zzz` then `*`) is
    /// deliberately the *opposite* of sorted key order (`*` sorts before
    /// `zzz`), so a reader that iterates a `serde_json::Map` in sorted
    /// order (the default without `preserve_order`) would evaluate `*` as
    /// if it came first and `zzz`'s `deny` as the last, document-order
    /// match.
    /// Expectation: `zzz` reads as allowed - the wildcard `allow` written
    /// *after* it in the document is the real last match - and `bar`
    /// (caught only by the wildcard) reads as allowed too.
    /// Failure: `zzz` reported denied because the reader used sorted, not
    /// document, key order.
    #[test]
    fn read_skill_rules_honours_document_key_order_not_sorted_order_or_names_the_skill_it_reported_denied_by_mistake(
    ) {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permission": {"skill": {"zzz": "deny", "*": "allow"}}}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(
            !rules.is_denied("zzz"),
            "zzz reported denied despite the later \"*\": \"allow\" entry"
        );
        assert!(
            !rules.is_denied("bar"),
            "bar reported denied despite the \"*\": \"allow\" entry"
        );
    }

    /// Flow: `{"foo": "allow", "*": "deny"}` - a specific allow written
    /// before a wildcard deny.
    /// Expectation: `foo` reads as denied - the wildcard `deny` is the
    /// later, document-order rule, and last-match-wins ignores which rule
    /// is more specific.
    /// Failure: `foo` reported allowed (or the ignored rule named) because
    /// the reader picked the specific `allow` over the later `deny`.
    #[test]
    fn a_v1_deny_rule_written_after_an_allow_rule_wins_or_names_the_rule_order_it_ignored() {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permission": {"skill": {"foo": "allow", "*": "deny"}}}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(
            rules.is_denied("foo"),
            "foo reported allowed despite the later \"*\": \"deny\" entry"
        );
    }

    /// Flow: a mid-migration opencode.json keeps v1 `permission.skill` deny
    /// while a v2 `permissions[]` allow also names another skill.
    /// Expectation: the v1 deny still denies its skill (OR across shapes).
    /// Failure: the v1 rule is ignored once any `permissions[]` entry exists.
    #[test]
    fn a_mixed_v1_deny_and_v2_permissions_file_still_denies_the_v1_skill() {
        let fs = FixtureBuilder::new()
            .dir("/home/.config/opencode")
            .file(
                "/home/.config/opencode/opencode.json",
                br#"{"permission":{"skill":{"legacy-skill":"deny"}},"permissions":[{"action":"skill","resource":"modern-skill","effect":"allow"}]}"#,
            )
            .build_fs();
        let rules = read_skill_rules(&fs, Path::new("/home/.config/opencode"));
        assert!(
            rules.is_denied("legacy-skill"),
            "legacy-skill reported allowed despite permission.skill deny in a mixed v1+v2 file"
        );
        assert!(
            !rules.is_denied("modern-skill"),
            "modern-skill reported denied despite its permissions[] allow"
        );
    }
}
