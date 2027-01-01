//! Points an MCP server entry that an agent's own config already holds at a
//! new command. The agents' `mcp add` commands write a whole new entry, which
//! drops the `env`, timeouts and other settings a person added to it, and no
//! agent has a command that changes only the command line. This edit changes
//! those values in the text and nothing else.

use std::path::{Path, PathBuf};

use jsonc_parser::ast::{Object, Value};
use jsonc_parser::common::Ranged;
use toml_edit::{DocumentMut, Item, TableLike};

use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind};
use crate::extras::{self, ExtrasRequest};
use crate::identity::{AgentId, SkillName};
use crate::listing_setting_edit as settings;
use crate::ports::{MutationSession, OpContext, Runtime};

/// Makes the user-level entry `server` of `agent` run `command`, and keeps
/// everything else in the entry and its file. Each changed file is one event
/// that Undo takes back. False when there is no entry that runs a command, so
/// the agent's own `mcp add` has nothing to drop.
pub fn point_entry_at(
    rt: &Runtime,
    ctx: &OpContext,
    agent: &str,
    server: &str,
    command: &[&str],
) -> Result<bool, CoreError> {
    let agent = AgentId::parse(agent)?;
    let files: Vec<PathBuf> = extras::extras(rt, ctx, &ExtrasRequest {})?
        .entries
        .into_iter()
        .filter(|entry| {
            entry.harness == agent.as_str()
                && entry.scope == "global"
                && entry.kind == "mcp_server"
                && entry.name.as_deref() == Some(server)
        })
        .map(|entry| entry.path)
        .collect();
    let mut found = false;
    for file in files {
        found |= point_in_file(rt, ctx, &agent, &file, server, command)?;
    }
    Ok(found)
}

fn point_in_file(
    rt: &Runtime,
    ctx: &OpContext,
    agent: &AgentId,
    file: &Path,
    server: &str,
    command: &[&str],
) -> Result<bool, CoreError> {
    let name = SkillName(format!("{server} MCP server"));
    let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&name))?;
    let old = settings::file_contents(rt, file)?.unwrap_or_default();
    let by_hand = format!(
        "Set the command of the {server} MCP server to `{}`",
        command.join(" ")
    );
    let edited = std::str::from_utf8(&old)
        .map_err(|_| "it is not UTF-8 text".to_owned())
        .and_then(|text| {
            if file
                .extension()
                .is_some_and(|extension| extension == "toml")
            {
                edit_toml(text, server, command)
            } else {
                edit_json(text, server, command)
            }
        })
        .map_err(|why| {
            CoreError::new(
                ErrorCode::Unsupported,
                format!("Cannot edit {}: {why}. {by_hand} there.", file.display()),
            )
        })?;
    let next = match edited {
        Edited::NoCommand => return Ok(false),
        Edited::Same => return Ok(true),
        Edited::To(next) => next,
    };
    if let Some(closed) = crate::ops_agent_switch::closed_file(rt, file, &by_hand) {
        return Err(closed);
    }
    settings::write_undoable(
        rt,
        &mut session,
        file,
        Some(&old),
        next.as_bytes(),
        EventDraft {
            kind: EventKind::McpServerChange,
            skill: name,
            harness: Some(agent.clone()),
            scope: None,
            project_path: None,
            payload: serde_json::json!({ "server": server }),
            inverse: None,
            backup_dir: None,
        },
    )?;
    session.finish(rt, ctx);
    Ok(true)
}

enum Edited {
    /// No entry that runs a command.
    NoCommand,
    /// The entry runs the command already.
    Same,
    To(String),
}

/// The command line `now` with `command` in place of the part that starts the
/// server. Arguments after that part are the user's. `None` when `now` runs
/// `command` already, also through a wrapper such as `env`.
fn pointed(now: &[String], command: &[&str]) -> Option<Vec<String>> {
    if now.windows(command.len()).any(|part| part == command) {
        return None;
    }
    // `skill-studio mcp ...`, or the server's own program `skill-studio-mcp ...`.
    let own = now.iter().position(|part| {
        Some(part.as_str()) == command.last().copied()
            || Path::new(part)
                .file_name()
                .is_some_and(|name| name == "skill-studio-mcp")
    });
    let kept = own.map_or(&[][..], |at| &now[at + 1..]);
    Some(
        command
            .iter()
            .map(|part| (*part).to_owned())
            .chain(kept.iter().cloned())
            .collect(),
    )
}

fn edit_json(text: &str, server: &str, command: &[&str]) -> Result<Edited, String> {
    let parsed = jsonc_parser::parse_to_ast(text, &Default::default(), &Default::default())
        .map_err(|err| err.to_string())?;
    let Some(Value::Object(root)) = &parsed.value else {
        return Ok(Edited::NoCommand);
    };
    // OpenCode's older `mcp.<name>` and newer `mcp.servers.<name>` can both be there.
    let opencode = root.get_object("mcp");
    let entries = [
        root.get_object("mcpServers"),
        opencode,
        opencode.and_then(|mcp| mcp.get_object("servers")),
    ]
    .into_iter()
    .flatten()
    .filter_map(|servers| servers.get_object(server));
    let mut found = false;
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for entry in entries {
        let Some(program) = entry.get("command").map(|prop| &prop.value) else {
            continue;
        };
        found = true;
        let Some(line) = pointed(&json_line(entry, program)?, command) else {
            continue;
        };
        // OpenCode keeps the whole line in `command`; the others split off `args`.
        if matches!(program, Value::Array(_)) {
            edits.push((program.start(), program.end(), json_list(&line)));
            continue;
        }
        let args = json_list(&line[1..]);
        let start = serde_json::Value::from(line[0].as_str()).to_string();
        if let Some(old) = entry.get("args") {
            edits.push((program.start(), program.end(), start));
            edits.push((old.value.start(), old.value.end(), args));
        } else {
            let both = format!("{start}, \"args\": {args}");
            edits.push((program.start(), program.end(), both));
        }
    }
    if !found {
        return Ok(Edited::NoCommand);
    }
    if edits.is_empty() {
        return Ok(Edited::Same);
    }
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut next = text.to_owned();
    for (start, end, value) in edits {
        next.replace_range(start..end, &value);
    }
    Ok(Edited::To(next))
}

fn json_list(parts: &[String]) -> String {
    let parts: Vec<String> = parts
        .iter()
        .map(|part| serde_json::Value::from(part.as_str()).to_string())
        .collect();
    format!("[{}]", parts.join(", "))
}

fn json_line(entry: &Object, program: &Value) -> Result<Vec<String>, String> {
    let text = |value: &Value| {
        value
            .as_string_lit()
            .map(|text| text.value.to_string())
            .ok_or_else(|| "its command is not text".to_owned())
    };
    let list = |value: &Value| match value {
        Value::Array(items) => items.elements.iter().map(text).collect(),
        _ => Err("its arguments are not a list".to_owned()),
    };
    if matches!(program, Value::Array(_)) {
        return list(program);
    }
    let mut line = vec![text(program)?];
    if let Some(args) = entry.get("args") {
        line.extend(list(&args.value)?);
    }
    Ok(line)
}

fn edit_toml(text: &str, server: &str, command: &[&str]) -> Result<Edited, String> {
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| "it is not valid TOML".to_owned())?;
    let entry = doc
        .get_mut("mcp_servers")
        .and_then(Item::as_table_like_mut)
        .and_then(|servers| servers.get_mut(server))
        .and_then(Item::as_table_like_mut);
    let Some(entry) = entry.filter(|entry| entry.contains_key("command")) else {
        return Ok(Edited::NoCommand);
    };
    let Some(line) = pointed(&toml_line(entry)?, command) else {
        return Ok(Edited::Same);
    };
    set_toml(entry, "command", line[0].as_str().into());
    set_toml(
        entry,
        "args",
        line[1..].iter().collect::<toml_edit::Array>().into(),
    );
    Ok(Edited::To(doc.to_string()))
}

fn toml_line(entry: &dyn TableLike) -> Result<Vec<String>, String> {
    let program = entry.get("command").and_then(Item::as_str);
    let mut line = vec![program.ok_or("its command is not text")?.to_owned()];
    if let Some(args) = entry.get("args") {
        for part in args.as_array().ok_or("its arguments are not a list")? {
            line.push(part.as_str().ok_or("an argument is not text")?.to_owned());
        }
    }
    Ok(line)
}

/// Sets `key` and keeps the spaces and the comment around its old value.
fn set_toml(entry: &mut dyn TableLike, key: &str, mut value: toml_edit::Value) {
    match entry.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        None => {
            entry.insert(key, Item::Value(value));
        }
    }
}
