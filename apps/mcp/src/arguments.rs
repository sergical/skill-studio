//! One check of a call's arguments for every tool.
//!
//! An argument a tool does not take is refused before the tool runs. A tool
//! that ignored it could do more than the agent asked for: `pack_remove`
//! with `skills` would remove every skill of the source.

use rmcp::model::{CallToolResult, Tool};
use serde_json::{Map, Value};
use skill_studio_core::agent::AnswerDetail;
use skill_studio_core::error::FixCall;
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::{CoreError, ErrorCode};

use crate::agent_tools::refuse;
use crate::scope;

type Args = Map<String, Value>;

/// The arguments that name a skill, one per generation of tools.
const SKILL_ARGUMENTS: [&str; 4] = ["skills", "skill", "name", "deployment_id"];

/// The refusal of a call that passes `tool` an argument it does not take.
/// `fix` is the same call with the skill under this tool's name for it. It
/// is absent when an argument would be lost, because the call without that
/// argument can change more than the agent asked for.
pub(crate) fn unknown_argument(tool: &Tool, args: &Args) -> Option<CallToolResult> {
    let known = properties(tool);
    let unknown: Vec<&String> = args
        .keys()
        .filter(|key| !known.contains_key(*key))
        .collect();
    if unknown.is_empty() {
        return None;
    }
    let message = if unknown == ["dry_run"] {
        format!(
            "{} has no dry run, so nothing ran. Call it without dry_run to make the change.",
            tool.name
        )
    } else {
        let takes = if known.is_empty() {
            "no arguments".to_owned()
        } else {
            names(known.keys())
        };
        format!(
            "{} does not take {}. It takes {takes}.",
            tool.name,
            names(unknown.iter().copied())
        )
    };
    let error = CoreError::new(ErrorCode::InvalidRequest, message);
    Some(refusal(match renamed(known, args, &unknown) {
        Some(fixed) => error.with_fix(FixCall::new(tool.name.as_ref(), Value::Object(fixed))),
        None => error,
    }))
}

/// The refusal of a call whose known arguments did not parse. The parser's
/// own message names no argument for a wrong type, so this adds it.
pub(crate) fn unreadable_argument(tool: &Tool, args: &Args, parser: &str) -> CallToolResult {
    let known = properties(tool);
    let missing: Vec<&str> = tool
        .input_schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| !args.contains_key(*name))
        .collect();
    let mistyped = args.iter().find_map(|(name, value)| {
        let types = types(known.get(name)?);
        (!types.is_empty() && !types.iter().any(|kind| is_type(value, kind))).then(|| {
            format!(
                "{} needs `{name}` to be of type {}.",
                tool.name,
                types.join(" or ")
            )
        })
    });
    let message = if !missing.is_empty() {
        format!("{} needs {}.", tool.name, names(missing))
    } else if let Some(mistyped) = mistyped {
        mistyped
    } else {
        format!("{} could not read its arguments: {parser}", tool.name)
    };
    refusal(CoreError::new(ErrorCode::InvalidRequest, message))
}

fn refusal(error: CoreError) -> CallToolResult {
    let id = CorrelationId(ulid::Ulid::generate().to_string());
    refuse(error, AnswerDetail::Default, id, scope::resolve().0)
}

/// `args` with its one unknown argument moved to this tool's argument for a
/// skill, or none when that loses or overwrites something.
fn renamed(known: &Args, args: &Args, unknown: &[&String]) -> Option<Args> {
    let [old] = unknown else { return None };
    if !SKILL_ARGUMENTS.contains(&old.as_str()) {
        return None;
    }
    // A deployment id is not a name; only `skills` also takes ids.
    let new = SKILL_ARGUMENTS[..3].iter().find(|name| {
        known.contains_key(**name) && (*old != "deployment_id" || **name == "skills")
    })?;
    if args.contains_key(*new) {
        return None;
    }
    let skill = match &args[old.as_str()] {
        Value::Array(list) if list.len() == 1 => &list[0],
        one => one,
    };
    let value = match (types(&known[*new]).contains(&"array"), skill) {
        (true, Value::String(_)) => Value::Array(vec![skill.clone()]),
        (true, Value::Array(_)) | (false, Value::String(_)) => skill.clone(),
        _ => return None,
    };
    let mut fixed = args.clone();
    fixed.remove(old.as_str());
    fixed.insert((*new).to_owned(), value);
    Some(fixed)
}

fn properties(tool: &Tool) -> &Args {
    static NONE: std::sync::LazyLock<Args> = std::sync::LazyLock::new(Args::new);
    tool.input_schema
        .get("properties")
        .and_then(Value::as_object)
        .unwrap_or(&NONE)
}

/// The JSON types a schema names, without null. Empty when it names none.
fn types(schema: &Value) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(kind)) => vec![kind],
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .filter(|kind| *kind != "null")
            .collect(),
        _ => Vec::new(),
    }
}

fn is_type(value: &Value, kind: &str) -> bool {
    match kind {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => true,
    }
}

fn names<S: AsRef<str>>(keys: impl IntoIterator<Item = S>) -> String {
    let quoted: Vec<String> = keys
        .into_iter()
        .map(|key| format!("`{}`", key.as_ref()))
        .collect();
    quoted.join(", ")
}
