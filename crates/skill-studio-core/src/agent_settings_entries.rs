//! The entries about skills in one agent's settings file, and edits to them
//! that leave the rest of the file as it is. `ops_agent_switch` decides which
//! entries go and which come, and history records both.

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

/// What a row says about a skill. Its comments are not here, because history
/// can be shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CodexRow {
    pub(crate) name: Option<String>,
    pub(crate) path: Option<String>,
    enabled: Option<bool>,
}

impl CodexRow {
    /// A row that turns off the skill named `name`.
    pub(crate) fn name_off(name: String) -> Self {
        Self {
            name: Some(name),
            path: None,
            enabled: Some(false),
        }
    }

    /// A row that turns off the skill whose `SKILL.md` is `path`.
    pub(crate) fn path_off(path: String) -> Self {
        Self {
            name: None,
            path: Some(path),
            enabled: Some(false),
        }
    }

    fn read(row: &Table) -> Self {
        let selector = |key: &str| row.get(key).and_then(Item::as_str).map(str::to_owned);
        Self {
            name: selector("name"),
            path: selector("path"),
            enabled: row.get("enabled").and_then(Item::as_bool),
        }
    }

    fn table(&self) -> Table {
        let mut row = Table::new();
        for (key, selector) in [("name", &self.name), ("path", &self.path)] {
            if let Some(selector) = selector {
                row[key] = toml_edit::value(selector);
            }
        }
        if let Some(enabled) = self.enabled {
            row["enabled"] = toml_edit::value(enabled);
        }
        row
    }
}

impl Entry {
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

    /// The name the entry selects a skill by, if it goes by name.
    pub(crate) fn name(&self) -> Option<&str> {
        match self {
            Self::Row(row) => row.name.as_deref().map(str::trim),
            Self::Item(name) | Self::Choice(name, _) => Some(name),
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
            Entry::Row(row) => format!("[[skills.config]]\n{}", row.table()),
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
    /// Every name the edits select a skill by.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.removed
            .iter()
            .chain(&self.added)
            .filter_map(Entry::name)
    }

    /// The edits that reverse these.
    pub(crate) fn inverse(&self) -> Self {
        Self {
            removed: self.added.clone(),
            added: self.removed.clone(),
        }
    }

    /// Reverses only these edits in `entries`, whatever else is there now.
    /// False when they are reversed already.
    pub(crate) fn take_back(&self, entries: &mut SettingsEntries) -> Result<bool, &'static str> {
        entries.can_hold_list()?;
        let now = entries.all()?;
        let about = |entry: &Entry| now.iter().filter(|each| each.same_subject(entry)).count();
        if self.removed.iter().all(|entry| now.contains(entry))
            && !self.added.iter().any(|entry| now.contains(entry))
        {
            return Ok(false);
        }
        let as_left = self
            .added
            .iter()
            .all(|entry| about(entry) == 1 && now.contains(entry))
            && self
                .removed
                .iter()
                .filter(|entry| !self.added.iter().any(|added| added.same_subject(entry)))
                .all(|entry| about(entry) == 0);
        if !as_left {
            return Err("This skill's own entry changed since");
        }
        entries.make(&self.inverse())?;
        Ok(true)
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

#[derive(Clone)]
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
        let text = crate::harness_switch::without_mark(text);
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
        mut matches: impl FnMut(&Entry) -> bool,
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

    /// History omits comments and other keys on a Codex row. Removing the
    /// whole row is safe only while it still contains just the saved rule.
    pub(crate) fn has_plain_codex_row(&self, added: &[Entry]) -> bool {
        let (Settings::Toml(doc), [Entry::Row(rule)]) = (&self.settings, added) else {
            return false;
        };
        let rows = doc
            .get("skills")
            .and_then(|skills| skills.get("config"))
            .and_then(Item::as_array_of_tables);
        let expected = rule.table();
        rows.into_iter().flatten().any(|row| {
            row.get("path").and_then(Item::as_str) == rule.path.as_deref()
                && row.len() == expected.len()
                && row.to_string() == expected.to_string()
                && [row.decor().prefix(), row.decor().suffix()]
                    .into_iter()
                    .flatten()
                    .all(|text| text.as_str().is_some_and(|s| s.trim().is_empty()))
        })
    }

    /// Fails when something else stands where the list of entries goes, such
    /// as one word for every skill: that is not a list without this entry.
    fn can_hold_list(&self) -> Result<(), &'static str> {
        match &self.settings {
            Settings::Toml(doc) => match doc.get("skills") {
                Some(skills) if !skills.is_table_like() => Err(if self.agent == AgentId::CODEX {
                    CODEX_NOT_ROWS
                } else {
                    GROK_NOT_A_LIST
                }),
                _ => Ok(()),
            },
            // `take` checks pi's list itself.
            Settings::Json(_) if self.agent == AgentId::PI => Ok(()),
            Settings::Json(root) => {
                let mut choices = root;
                for key in choices_path(self.agent) {
                    match choices.get(*key) {
                        None => return Ok(()),
                        Some(Value::Object(within)) => choices = within,
                        Some(_) => return Err(not_choices(key)),
                    }
                }
                Ok(())
            }
        }
    }

    /// Every entry, in order.
    fn all(&mut self) -> Result<Vec<Entry>, &'static str> {
        let mut all = Vec::new();
        self.take(|entry| {
            all.push(entry.clone());
            false
        })?;
        Ok(all)
    }

    /// Makes `edits`: takes out what they removed, then adds the rest.
    fn make(&mut self, edits: &Edits) -> Result<(), &'static str> {
        self.take(|entry| edits.removed.contains(entry))?;
        edits.added.iter().try_for_each(|entry| self.put(entry))
    }

    /// Takes out Claude Code's or `OpenCode`'s object of choices when it is
    /// empty, and the one around it when that held nothing else.
    pub(crate) fn drop_empty_choices(&mut self) {
        fn drop_empty(within: &mut Map<String, Value>, path: &[&str]) {
            let Some((key, rest)) = path.split_first() else {
                return;
            };
            if let Some(Value::Object(inner)) = within.get_mut(*key) {
                drop_empty(inner, rest);
                if inner.is_empty() {
                    within.shift_remove(*key);
                }
            }
        }
        if self.agent == AgentId::PI {
            return;
        }
        if let Settings::Json(root) = &mut self.settings {
            drop_empty(root, choices_path(self.agent));
        }
    }

    /// Adds `entry` after the others.
    pub(crate) fn put(&mut self, entry: &Entry) -> Result<(), &'static str> {
        match (&mut self.settings, entry) {
            (Settings::Toml(doc), Entry::Row(row)) => {
                codex_rows(doc)?.push(row.table());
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

    /// The list the entries are in, as text that differs when an entry or
    /// their order does. Empty when there is none.
    fn list_text(&self) -> String {
        match &self.settings {
            Settings::Toml(doc) => {
                let skills = doc.get("skills").and_then(Item::as_table_like);
                let list = |key| skills.and_then(|skills| skills.get(key));
                if self.agent == AgentId::CODEX {
                    list("config")
                        .and_then(Item::as_array_of_tables)
                        .into_iter()
                        .flatten()
                        .map(|row| format!("{:?}", CodexRow::read(row)))
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    list("disabled")
                        .and_then(Item::as_array)
                        .filter(|names| !names.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_default()
                }
            }
            Settings::Json(root) => {
                let mut list = root.get(self.list_path()[0]);
                for key in &self.list_path()[1..] {
                    list = list.and_then(|within| within.get(key));
                }
                let empty = |list: &&Value| {
                    list.as_array().is_some_and(Vec::is_empty)
                        || list.as_object().is_some_and(Map::is_empty)
                };
                list.filter(|list| !empty(list))
                    .map(ToString::to_string)
                    .unwrap_or_default()
            }
        }
    }

    fn list_path(&self) -> &'static [&'static str] {
        if self.agent == AgentId::PI {
            &["skills"]
        } else {
            choices_path(self.agent)
        }
    }

    /// Gives the list back what it held in `before`, in that order, when it
    /// still reads as `edits` left it. What stands around the list belongs to
    /// the person and stays; when it can no longer hold a list, that is an
    /// error. False when the list changed since.
    pub(crate) fn put_list_back(
        &mut self,
        before: &Self,
        edits: &Edits,
    ) -> Result<bool, &'static str> {
        let mut left = Self {
            agent: self.agent,
            settings: before.settings.clone(),
        };
        left.make(edits)?;
        if left.list_text() != self.list_text() {
            return Ok(false);
        }
        let codex = self.agent == AgentId::CODEX;
        match (&mut self.settings, &before.settings) {
            (Settings::Toml(now), Settings::Toml(before)) if codex => {
                put_rows_back(now, before)?;
            }
            (Settings::Toml(now), Settings::Toml(before)) => put_names_back(now, before)?,
            (Settings::Json(now), Settings::Json(before)) => {
                let path = if self.agent == AgentId::PI {
                    &["skills"]
                } else {
                    choices_path(self.agent)
                };
                put_value_back(now, Some(before), path)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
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

/// The `[[skills.config]]` rows, made when there are none.
fn codex_rows(doc: &mut DocumentMut) -> Result<&mut ArrayOfTables, &'static str> {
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
        .ok_or(CODEX_NOT_ROWS)
}

/// The rows of `before`, in its order. A row that is still in `now` stays
/// where and as it is there.
fn put_rows_back(now: &mut DocumentMut, before: &DocumentMut) -> Result<(), &'static str> {
    let old: Vec<Table> = before
        .get("skills")
        .and_then(|skills| skills.get("config"))
        .and_then(Item::as_array_of_tables)
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let rows = codex_rows(now)?;
    let mut kept: std::collections::VecDeque<Table> = rows.iter().cloned().collect();
    rows.clear();
    for mut row in old {
        if kept
            .front()
            .is_some_and(|front| CodexRow::read(front) == CodexRow::read(&row))
        {
            rows.extend(kept.pop_front());
        } else {
            // Rows are written by position, and those with one position in
            // order: this one goes right before the next that stays.
            row.set_position(kept.front().and_then(Table::position));
            rows.push(row);
        }
    }
    Ok(())
}

/// The `disabled` names of `before`.
fn put_names_back(now: &mut DocumentMut, before: &DocumentMut) -> Result<(), &'static str> {
    let old = before.get("skills");
    let names = old
        .and_then(Item::as_table_like)
        .and_then(|skills| skills.get("disabled"));
    // The switch took the table out with its last name, or the person did.
    let skills = now
        .entry("skills")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or(GROK_NOT_A_LIST)?;
    if skills
        .get("disabled")
        .is_some_and(|names| !names.is_array())
    {
        return Err(GROK_NOT_A_LIST);
    }
    match names {
        Some(names) => {
            skills.insert("disabled", names.clone());
        }
        None => {
            skills.remove("disabled");
        }
    }
    if old.is_none() && skills.is_empty() {
        now.remove("skills");
    }
    Ok(())
}

/// The value `before` has at `path`, or none. The objects on the way there
/// keep all else they hold now.
fn put_value_back(
    now: &mut Map<String, Value>,
    before: Option<&Map<String, Value>>,
    path: &[&str],
) -> Result<(), &'static str> {
    let Some((key, rest)) = path.split_first() else {
        return Ok(());
    };
    let old = before.and_then(|before| before.get(*key));
    if rest.is_empty() {
        match old {
            Some(old) => now.insert((*key).to_owned(), old.clone()),
            None => now.shift_remove(*key),
        };
        return Ok(());
    }
    let within = now
        .entry(*key)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(not_choices(key))?;
    put_value_back(within, old.and_then(Value::as_object), rest)?;
    if old.is_none() && within.is_empty() {
        now.shift_remove(*key);
    }
    Ok(())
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
