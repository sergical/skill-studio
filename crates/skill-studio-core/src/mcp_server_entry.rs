//! Points an MCP server entry that an agent's own config already holds at a
//! new command. The agents' `mcp add` commands write a whole new entry, which
//! drops the `env`, timeouts and other settings a person added to it, and no
//! agent has a command that changes only the command line. This edit changes
//! those values in the text and nothing else.

use std::ops::Range;
use std::path::{Path, PathBuf};

use jsonc_parser::ast::{Object, StringLit, Value};
use jsonc_parser::common::Ranged;
use toml_edit::{Array, DocumentMut, Item};

use crate::error::{CoreError, ErrorCode};
use crate::events::{EventDraft, EventKind};
use crate::extras::{self, ExtrasRequest};
use crate::identity::{AgentId, SkillName};
use crate::listing_setting_edit as settings;
use crate::ports::{MutationSession, OpContext, Runtime};

/// The published package that holds the server.
const PACKAGE: &str = "skill-studio@latest";
const SERVER: &str = "skill-studio";

/// Makes the user-level `skill-studio` entry of `agent` run `npx -y
/// skill-studio@latest mcp`, and keeps everything else in the entry and its
/// file. Each changed file is one event that Undo takes back. False when there
/// is no such entry, so the agent's own `mcp add` has nothing to drop. An
/// error when the entry, or its file, is not one this can edit.
pub fn point_entry_at_package(
    rt: &Runtime,
    ctx: &OpContext,
    agent: &str,
) -> Result<bool, CoreError> {
    const FILES: [&str; 5] = [
        ".claude.json",
        "config.toml",
        "mcp.json",
        "opencode.json",
        "opencode.jsonc",
    ];
    let agent = AgentId::parse(agent)?;
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in extras::extras(rt, ctx, &ExtrasRequest {})?.entries {
        if entry.harness != agent.as_str() || entry.scope != "global" {
            continue;
        }
        if entry.kind == "mcp_server" && entry.name.as_deref() == Some(SERVER) {
            files.push(entry.path);
        } else if entry.status == "unreadable"
            && FILES.iter().any(|name| entry.path.ends_with(name))
        {
            return Err(by_hand(&entry.path, "it cannot be read"));
        }
    }
    for file in &files {
        point_in_file(rt, ctx, &agent, file)?;
    }
    Ok(!files.is_empty())
}

fn instruction() -> String {
    format!("Set the command of the {SERVER} MCP server to `npx -y {PACKAGE} mcp`")
}

fn by_hand(file: &Path, why: &str) -> CoreError {
    CoreError::new(
        ErrorCode::Unsupported,
        format!(
            "Nothing changed in {}: {why}. {} there by hand.",
            file.display(),
            instruction()
        ),
    )
}

fn point_in_file(
    rt: &Runtime,
    ctx: &OpContext,
    agent: &AgentId,
    file: &Path,
) -> Result<(), CoreError> {
    let mut session = MutationSession::begin_without_scan(rt, ctx)?;
    let old = settings::file_contents(rt, file)?.unwrap_or_default();
    let edited = std::str::from_utf8(&old)
        .map_err(|_| "it is not UTF-8 text")
        .and_then(|text| {
            if file
                .extension()
                .is_some_and(|extension| extension == "toml")
            {
                edit_toml(text)
            } else {
                edit_json(text)
            }
        })
        .map_err(|why| by_hand(file, why))?;
    let Some(next) = edited else {
        session.finish(rt, ctx);
        return Ok(());
    };
    if let Some(closed) = crate::ops_agent_switch::closed_file(rt, file, &instruction()) {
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
            skill: SkillName(format!("{SERVER} MCP server")),
            harness: Some(agent.clone()),
            scope: None,
            project_path: None,
            payload: serde_json::json!({ "server": SERVER }),
            inverse: None,
            backup_dir: None,
        },
    )?;
    session.finish(rt, ctx);
    Ok(())
}

const NO_COMMAND: &str = "its entry has no command that Skill Studio can read";
const OTHER_PROGRAM: &str = "its entry starts a program that Skill Studio does not know";

/// The one part of the command line `now` to replace, and what to put there.
/// `None` when `now` runs the package already. All other parts are the user's:
/// options of `npx`, a wrapper such as `env`, arguments of the server.
fn outdated_part(now: &[&str]) -> Result<Option<(usize, &'static [&'static str])>, &'static str> {
    const RUNNERS: [&str; 6] = ["npx", "bunx", "pnpx", "pnpm", "yarn", "bun"];
    let named =
        |part: &str, name: &str| Path::new(part).file_name().is_some_and(|file| file == name);
    if now.contains(&PACKAGE) && now.contains(&"mcp") {
        return Ok(None);
    }
    let mut runner = false;
    for (at, part) in now.iter().enumerate() {
        let mcp_next = now.get(at + 1) == Some(&"mcp");
        let package = *part == SERVER || part.starts_with("skill-studio@");
        if runner && package && mcp_next {
            // After `--package`, this part names a program in that package.
            if now[..at]
                .iter()
                .any(|option| *option == "-p" || option.starts_with("--package"))
            {
                return Err("its entry names the package in a `--package` option");
            }
            return Ok(Some((at, &[PACKAGE])));
        }
        if named(part, SERVER) && mcp_next {
            return Ok(Some((at, &["npx", "-y", PACKAGE])));
        }
        if named(part, "skill-studio-mcp") {
            return Ok(Some((at, &["npx", "-y", PACKAGE, "mcp"])));
        }
        runner |= RUNNERS.iter().any(|name| named(part, name));
    }
    Err(OTHER_PROGRAM)
}

/// `text` with each `skill-studio` entry edited; `None` when none needs it.
fn edit_json(text: &str) -> Result<Option<String>, &'static str> {
    let parsed = jsonc_parser::parse_to_ast(text, &Default::default(), &Default::default())
        .map_err(|_| "it is not valid JSON")?;
    let Some(Value::Object(root)) = &parsed.value else {
        return Err(NO_COMMAND);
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
    .filter_map(|servers| servers.get_object(SERVER));
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for entry in entries {
        edits.extend(edit_json_entry(entry)?);
    }
    if edits.is_empty() {
        return Ok(None);
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut next = text.to_owned();
    for (range, value) in edits {
        next.replace_range(range, &value);
    }
    Ok(Some(next))
}

fn edit_json_entry(entry: &Object) -> Result<Vec<(Range<usize>, String)>, &'static str> {
    // OpenCode keeps the whole line in `command`; the others split off `args`.
    let (program, args) = match entry.get("command").map(|prop| &prop.value) {
        Some(Value::StringLit(program)) => {
            (Some(program), entry.get("args").map(|args| &args.value))
        }
        Some(line @ Value::Array(_)) => (None, Some(line)),
        _ => return Err(NO_COMMAND),
    };
    let list = match args {
        Some(Value::Array(list)) => Some(list),
        Some(_) => return Err(NO_COMMAND),
        None => None,
    };
    let parts: Vec<&StringLit> = program
        .into_iter()
        .map(Some)
        .chain(
            list.iter()
                .flat_map(|list| &list.elements)
                .map(Value::as_string_lit),
        )
        .collect::<Option<_>>()
        .ok_or(NO_COMMAND)?;
    let line: Vec<&str> = parts.iter().map(|part| part.value.as_ref()).collect();
    let Some((at, new)) = outdated_part(&line)? else {
        return Ok(Vec::new());
    };
    let old = parts[at].start()..parts[at].end();
    if program.is_none() || at > 0 {
        return Ok(vec![(old, json_parts(new))]);
    }
    let rest = json_parts(&new[1..]);
    let (place, rest) = match list {
        None => (old.end, format!(", \"args\": [{rest}]")),
        Some(list) if list.elements.is_empty() => (list.start() + 1, rest),
        Some(list) => (list.elements[0].start(), format!("{rest}, ")),
    };
    Ok(vec![(place..place, rest), (old, json_parts(&new[..1]))])
}

fn json_parts(parts: &[&str]) -> String {
    let parts: Vec<String> = parts.iter().map(|part| format!("\"{part}\"")).collect();
    parts.join(", ")
}

/// [`edit_json`] for the agents with TOML settings.
fn edit_toml(text: &str) -> Result<Option<String>, &'static str> {
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| "it is not valid TOML")?;
    let entry = doc
        .get_mut("mcp_servers")
        .and_then(Item::as_table_like_mut)
        .and_then(|servers| servers.get_mut(SERVER))
        .and_then(Item::as_table_like_mut)
        .ok_or(NO_COMMAND)?;
    let program = entry
        .get("command")
        .and_then(Item::as_str)
        .ok_or(NO_COMMAND)?;
    let mut line = vec![program];
    if let Some(args) = entry.get("args") {
        for part in args.as_array().ok_or(NO_COMMAND)? {
            line.push(part.as_str().ok_or(NO_COMMAND)?);
        }
    }
    let Some((at, new)) = outdated_part(&line)? else {
        return Ok(None);
    };
    if at == 0 {
        if let Some(program) = entry.get_mut("command").and_then(Item::as_value_mut) {
            let around = program.decor().clone();
            *program = new[0].into();
            *program.decor_mut() = around;
        }
    }
    let args = entry
        .entry("args")
        .or_insert(toml_edit::value(Array::new()))
        .as_array_mut()
        .ok_or(NO_COMMAND)?;
    if at > 0 {
        args.replace(at - 1, new[0]);
    }
    for (place, part) in (at..).zip(&new[1..]) {
        let space = if place == 0 { "" } else { " " };
        args.insert_formatted(place, toml_edit::Value::from(*part).decorated(space, ""));
    }
    // The argument that was first has no space before it.
    if let Some(next) = args.get_mut(new.len() - 1).filter(|_| at == 0) {
        let decor = next.decor_mut();
        if decor.prefix().and_then(|space| space.as_str()) == Some("") {
            decor.set_prefix(" ");
        }
    }
    Ok(Some(doc.to_string()))
}
