//! The entries about skills in one agent's settings file, and edits to them
//! that leave the rest of the file as it is. `ops_agent_switch` decides which
//! entries go and which come, and history records both, so an undo reverses
//! exactly those.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table};

use crate::identity::AgentId;

const NOT_TOML: &str = "Skill Studio cannot read the TOML";
const NOT_JSON: &str = "Skill Studio cannot read the JSON";
const CODEX_NOT_ROWS: &str = "Skill Studio cannot edit `skills.config` as written";
const GROK_NOT_A_LIST: &str = "Skill Studio cannot edit `skills.disabled` as written";
const PI_NOT_A_LIST: &str = "`skills` is not a list";

/// One entry about a skill, as the settings hold it and history records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Entry {
    /// A Codex `[[skills.config]]` row.
    Row(CodexRow),
    /// An item of pi's `skills` or Grok Build's `disabled`.
    Item(String),
    /// A name and its choice, for Claude Code and `OpenCode`.
    Choice(String, Value),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CodexRow {
    pub(crate) name: Option<String>,
    pub(crate) path: Option<String>,
    enabled: Option<bool>,
    /// The whole row as written, with its comments.
    text: String,
}

impl CodexRow {
    /// A row that turns off the skill `key` (`name` or `path`) selects.
    pub(crate) fn off(key: &str, value: &str) -> Self {
        let mut row = Table::new();
        row[key] = toml_edit::value(value);
        row["enabled"] = toml_edit::value(false);
        Self::read(&row)
    }

    fn read(row: &Table) -> Self {
        let selector = |key: &str| row.get(key).and_then(Item::as_str).map(str::to_owned);
        let mut rows = ArrayOfTables::new();
        rows.push(row.clone());
        let mut skills = Table::new();
        skills.set_implicit(true);
        skills.insert("config", Item::ArrayOfTables(rows));
        let mut alone = DocumentMut::new();
        alone.insert("skills", Item::Table(skills));
        Self {
            name: selector("name"),
            path: selector("path"),
            enabled: row.get("enabled").and_then(Item::as_bool),
            text: alone.to_string(),
        }
    }

    fn table(&self) -> Option<Table> {
        let alone = self.text.parse::<DocumentMut>().ok()?;
        let rows = alone.get("skills")?.get("config")?.as_array_of_tables()?;
        let mut row = rows.get(0)?.clone();
        // Its place in `alone` says nothing about its place in the file.
        row.set_position(None);
        let prefix = row.decor().prefix().and_then(|text| text.as_str());
        if prefix.is_none_or(str::is_empty) {
            row.decor_mut().clear();
        }
        Some(row)
    }
}

impl Entry {
    /// Whether both are the same entry, whatever comments a row has.
    fn same(&self, other: &Self) -> bool {
        self.same_subject(other)
            && match (self, other) {
                (Self::Row(one), Self::Row(two)) => one.enabled == two.enabled,
                (Self::Choice(_, one), Self::Choice(_, two)) => one == two,
                _ => true,
            }
    }

    /// Whether both select the same skill the same way, for any choice.
    fn same_subject(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Row(one), Self::Row(two)) => one.name == two.name && one.path == two.path,
            (Self::Item(one), Self::Item(two)) | (Self::Choice(one, _), Self::Choice(two, _)) => {
                one == two
            }
            _ => false,
        }
    }

    /// The path the entry selects one copy by; `None` when it goes by name.
    fn path(&self) -> Option<&str> {
        match self {
            Self::Row(row) => row.path.as_deref(),
            Self::Item(_) | Self::Choice(..) => None,
        }
    }
}

/// `entries` as they read in the settings of `agent`, for a file the user
/// must edit.
pub(crate) fn lines(agent: &str, entries: &[Entry]) -> String {
    let quoted = |text: &str| Value::from(text).to_string();
    let each: Vec<String> = entries
        .iter()
        .map(|entry| match entry {
            Entry::Row(row) => row.text.clone(),
            Entry::Item(item) => quoted(item),
            Entry::Choice(name, choice) => format!("{}: {choice}", quoted(name)),
        })
        .collect();
    let list = each.join(", ");
    match agent {
        AgentId::CODEX => each.concat(),
        AgentId::CLAUDE_CODE => format!("\"skillOverrides\": {{{list}}}"),
        AgentId::PI => format!("\"skills\": [{list}]"),
        AgentId::GROK_BUILD => format!("[skills]\ndisabled = [{list}]\n"),
        _ => format!("\"permission\": {{\"skill\": {{{list}}}}}"),
    }
}

/// The entries one change took out of a settings file and put in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Edits {
    pub(crate) removed: Vec<Entry>,
    pub(crate) added: Vec<Entry>,
}

impl Edits {
    pub(crate) fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.added.is_empty()
    }

    /// Reverses these edits in `text`, and answers the edits that took. An
    /// entry someone changed since stays as they left it.
    pub(crate) fn reverse_in(&self, agent: &str, text: &[u8]) -> Result<(Vec<u8>, Self), String> {
        let mut entries = SettingsEntries::parse(agent, text)?;
        let mut made = Self::default();
        for added in &self.added {
            made.removed
                .extend(entries.take(|entry| entry.same(added))?);
        }
        for removed in &self.removed {
            let there = entries.take(|entry| entry.same_subject(removed))?;
            let changed_since = self.added.iter().any(|added| added.same_subject(removed));
            if there
                .iter()
                .any(|entry| changed_since || entry.same(removed))
            {
                for entry in &there {
                    entries.put(entry)?;
                }
                continue;
            }
            entries.put(removed)?;
            made.removed.extend(there);
            made.added.push(removed.clone());
        }
        Ok((entries.into_bytes()?, made))
    }

    /// What to do by hand to reverse these edits.
    pub(crate) fn reverse_by_hand(&self, agent: &str) -> String {
        [("Remove", &self.added), ("Add", &self.removed)]
            .into_iter()
            .filter(|(_, entries)| !entries.is_empty())
            .map(|(verb, entries)| format!("{verb} {}", lines(agent, entries)))
            .collect::<Vec<_>>()
            .join(". ")
    }

    /// Whether both changes are about the same copies: a name covers every
    /// copy, a path one.
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        match (self.paths(), other.paths()) {
            (Some(one), Some(two)) => one.iter().any(|path| two.contains(path)),
            _ => true,
        }
    }

    /// Every path selected; `None` when an entry goes by name.
    fn paths(&self) -> Option<Vec<&str>> {
        self.removed
            .iter()
            .chain(&self.added)
            .map(Entry::path)
            .collect()
    }
}

enum Settings {
    Toml(DocumentMut),
    Json(Map<String, Value>),
}

/// One agent's settings file, open for edits to its entries about skills.
/// The errors say why it cannot be edited; the caller names the file.
pub(crate) struct SettingsEntries<'a> {
    agent: &'a str,
    settings: Settings,
}

impl<'a> SettingsEntries<'a> {
    /// Opens `text`, where empty stands for a file that is not there.
    pub(crate) fn parse(agent: &'a str, text: &[u8]) -> Result<Self, String> {
        let settings = if matches!(agent, AgentId::CODEX | AgentId::GROK_BUILD) {
            let text = std::str::from_utf8(text).map_err(|_| NOT_TOML)?;
            Settings::Toml(text.parse::<DocumentMut>().map_err(|_| NOT_TOML)?)
        } else if text.is_empty() {
            Settings::Json(Map::new())
        } else {
            Settings::Json(serde_json::from_slice(text).map_err(|_| NOT_JSON)?)
        };
        Ok(Self { agent, settings })
    }

    /// Takes out the entries that match.
    pub(crate) fn take(
        &mut self,
        matches: impl Fn(&Entry) -> bool,
    ) -> Result<Vec<Entry>, &'static str> {
        let mut taken = Vec::new();
        let mut keep = |entry: Entry| {
            let hit = matches(&entry);
            if hit {
                taken.push(entry);
            }
            !hit
        };
        match &mut self.settings {
            Settings::Toml(doc) => {
                let codex = self.agent == AgentId::CODEX;
                let item = doc
                    .get_mut("skills")
                    .and_then(Item::as_table_like_mut)
                    .and_then(|skills| skills.get_mut(if codex { "config" } else { "disabled" }));
                match item {
                    None => {}
                    Some(rows) if codex => rows
                        .as_array_of_tables_mut()
                        .ok_or(CODEX_NOT_ROWS)?
                        .retain(|row| keep(Entry::Row(CodexRow::read(row)))),
                    Some(names) => names.as_array_mut().ok_or(GROK_NOT_A_LIST)?.retain(|name| {
                        name.as_str()
                            .is_none_or(|name| keep(Entry::Item(name.to_owned())))
                    }),
                }
            }
            Settings::Json(root) if self.agent == AgentId::PI => {
                if let Some(items) = root.get_mut("skills") {
                    items.as_array_mut().ok_or(PI_NOT_A_LIST)?.retain(|item| {
                        item.as_str()
                            .is_none_or(|item| keep(Entry::Item(item.to_owned())))
                    });
                }
            }
            Settings::Json(root) => {
                let mut choices = Some(root);
                for key in choices_path(self.agent) {
                    choices = match choices.and_then(|within| within.get_mut(*key)) {
                        // One word for every skill holds no choice for this one.
                        None | Some(Value::String(_)) => None,
                        Some(Value::Object(within)) => Some(within),
                        Some(_) => return Err(not_choices(key)),
                    };
                }
                if let Some(choices) = choices {
                    choices
                        .retain(|name, choice| keep(Entry::Choice(name.clone(), choice.clone())));
                }
            }
        }
        Ok(taken)
    }

    /// Adds `entry` after the others.
    pub(crate) fn put(&mut self, entry: &Entry) -> Result<(), &'static str> {
        match (&mut self.settings, entry) {
            (Settings::Toml(doc), Entry::Row(row)) => {
                let row = row.table().ok_or(CODEX_NOT_ROWS)?;
                doc.entry("skills")
                    .or_insert_with(|| {
                        let mut skills = Table::new();
                        skills.set_implicit(true);
                        Item::Table(skills)
                    })
                    .as_table_mut()
                    .ok_or(CODEX_NOT_ROWS)?
                    .entry("config")
                    .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
                    .as_array_of_tables_mut()
                    .ok_or(CODEX_NOT_ROWS)?
                    .push(row);
            }
            (Settings::Toml(doc), Entry::Item(name)) => {
                doc.entry("skills")
                    .or_insert_with(|| Item::Table(Table::new()))
                    .as_table_like_mut()
                    .ok_or(GROK_NOT_A_LIST)?
                    .entry("disabled")
                    .or_insert_with(|| toml_edit::value(Array::new()))
                    .as_array_mut()
                    .ok_or(GROK_NOT_A_LIST)?
                    .push(name.as_str());
            }
            (Settings::Json(root), Entry::Item(item)) => {
                root.entry("skills")
                    .or_insert_with(|| Value::Array(Vec::new()))
                    .as_array_mut()
                    .ok_or(PI_NOT_A_LIST)?
                    .push(item.as_str().into());
            }
            (Settings::Json(root), Entry::Choice(name, choice)) => {
                let mut choices = root;
                for key in choices_path(self.agent) {
                    let within = choices
                        .entry(*key)
                        .or_insert_with(|| Value::Object(Map::new()));
                    // OpenCode also takes one word for every skill: `"skill": "ask"`.
                    if let (Value::String(word), "skill") = (&*within, *key) {
                        *within = serde_json::json!({ "*": word });
                    }
                    choices = within.as_object_mut().ok_or(not_choices(key))?;
                }
                // The last match wins in OpenCode, so the choice goes at the end.
                choices.shift_remove(name);
                choices.insert(name.clone(), choice.clone());
            }
            (Settings::Toml(_), Entry::Choice(..)) => return Err(GROK_NOT_A_LIST),
            (Settings::Json(_), Entry::Row(_)) => return Err(PI_NOT_A_LIST),
        }
        Ok(())
    }

    /// The file's new text. A list that an edit emptied goes with its last
    /// entry.
    pub(crate) fn into_bytes(self) -> Result<Vec<u8>, String> {
        match self.settings {
            Settings::Toml(mut doc) => {
                let no_names = doc
                    .get("skills")
                    .and_then(|skills| skills.get("disabled"))
                    .and_then(Item::as_array)
                    .is_some_and(Array::is_empty);
                if self.agent == AgentId::GROK_BUILD && no_names {
                    let nothing_else = doc
                        .get_mut("skills")
                        .and_then(Item::as_table_like_mut)
                        .is_some_and(|skills| {
                            skills.remove("disabled");
                            skills.is_empty()
                        });
                    if nothing_else {
                        doc.remove("skills");
                    }
                }
                Ok(doc.to_string().into_bytes())
            }
            Settings::Json(mut root) => {
                let no_items = root
                    .get("skills")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty);
                if self.agent == AgentId::PI && no_items {
                    root.shift_remove("skills");
                }
                let mut bytes = serde_json::to_vec_pretty(&root).map_err(|e| e.to_string())?;
                bytes.push(b'\n');
                Ok(bytes)
            }
        }
    }
}

/// Where Claude Code and `OpenCode` keep one choice per name.
fn choices_path(agent: &str) -> &'static [&'static str] {
    if agent == AgentId::CLAUDE_CODE {
        &["skillOverrides"]
    } else {
        &["permission", "skill"]
    }
}

fn not_choices(key: &str) -> &'static str {
    match key {
        "skillOverrides" => "`skillOverrides` is not a list of rules",
        "permission" => "`permission` is not a list of rules",
        _ => "`skill` is not a list of rules",
    }
}
