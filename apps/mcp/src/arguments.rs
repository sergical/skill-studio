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

/// The refusal of a call that passes `tool` an argument it does not take, at
/// the top or inside another argument (`update_all` with `dry_run` in one of
/// its `requests`). `fix` is the same call with the skill under this tool's
/// name for it. It is absent when an argument would be lost, because the
/// call without that argument can change more than the agent asked for.
pub(crate) fn unknown_argument(tool: &Tool, args: &Args) -> Option<CallToolResult> {
    let known = properties(tool);
    let unknown: Vec<&String> = args
        .keys()
        .filter(|key| !known.contains_key(*key))
        .collect();
    if unknown.is_empty() {
        let (outer, unknown, known) = args
            .iter()
            .find_map(|(name, value)| unknown_inside(name, &known[name], value))?;
        let message = format!(
            "{} does not take {} in `{outer}`. `{outer}` takes {}.",
            tool.name,
            names(unknown),
            names(known)
        );
        return Some(refusal(CoreError::new(ErrorCode::InvalidRequest, message)));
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
    Some(refusal(match renamed(tool, args, &unknown) {
        Some(fixed) => error.with_fix(FixCall::new(tool.name.as_ref(), Value::Object(fixed))),
        None => error,
    }))
}

/// The first object in `value` with fields its schema does not list: the
/// argument that holds it, those fields, and the ones it takes.
fn unknown_inside<'a>(
    name: &'a str,
    schema: &'a Value,
    value: &'a Value,
) -> Option<(&'a str, Vec<&'a String>, Vec<&'a String>)> {
    let shapes = alternatives(schema);
    match value {
        Value::Array(items) => {
            let schema = shapes.iter().find_map(|shape| shape.get("items"))?;
            items
                .iter()
                .find_map(|item| unknown_inside(name, schema, item))
        }
        Value::Object(fields) => {
            // A map takes any key.
            let known: Vec<(&String, &Value)> = shapes
                .iter()
                .filter_map(|shape| shape.get("properties")?.as_object())
                .flatten()
                .collect();
            if known.is_empty() {
                return None;
            }
            let schema_of = |key: &String| known.iter().find(|(name, _)| *name == key);
            let unknown: Vec<&String> = fields
                .keys()
                .filter(|key| schema_of(key).is_none())
                .collect();
            if unknown.is_empty() {
                return fields
                    .iter()
                    .find_map(|(key, value)| unknown_inside(key, schema_of(key)?.1, value));
            }
            let mut takes: Vec<&String> = known.iter().map(|(name, _)| *name).collect();
            takes.sort_unstable();
            takes.dedup();
            Some((name, unknown, takes))
        }
        _ => None,
    }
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
        let shapes = alternatives(known.get(name)?);
        if shapes.iter().any(|shape| matches(shape, value)) {
            return None;
        }
        let mut takes: Vec<String> = shapes.iter().filter_map(|shape| wording(shape)).collect();
        takes.dedup();
        Some(format!(
            "{} needs `{name}` to be {}.",
            tool.name,
            takes.join(" or ")
        ))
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
/// skill, or none when that loses, overwrites or names nothing.
fn renamed(tool: &Tool, args: &Args, unknown: &[&String]) -> Option<Args> {
    let known = properties(tool);
    let [old] = unknown else { return None };
    let new = match old.as_str() {
        "skills" | "skill" | "name" => ["skills", "skill", "name"]
            .into_iter()
            .find(|name| known.contains_key(*name))?,
        // Only the tools with the schema 2 answer take an id in `skills`.
        "deployment_id" if tool.output_schema.is_some() && known.contains_key("skills") => "skills",
        _ => return None,
    };
    if args.contains_key(new) {
        return None;
    }
    let given = match &args[old.as_str()] {
        Value::Array(list) => list.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?,
        one => vec![one.as_str()?],
    };
    // An empty selection can mean every skill.
    if given.is_empty() || given.iter().any(|skill| skill.trim().is_empty()) {
        return None;
    }
    let value = match (new, given.as_slice()) {
        ("skills", all) => serde_json::json!(all),
        (_, [one]) => serde_json::json!(one),
        _ => return None,
    };
    let mut fixed = args.clone();
    fixed.remove(old.as_str());
    fixed.insert(new.to_owned(), value);
    Some(fixed)
}

fn properties(tool: &Tool) -> &Args {
    static NONE: std::sync::LazyLock<Args> = std::sync::LazyLock::new(Args::new);
    tool.input_schema
        .get("properties")
        .and_then(Value::as_object)
        .unwrap_or(&NONE)
}

/// The shapes a schema allows: itself, or each branch of its `anyOf` and
/// `oneOf`.
fn alternatives(schema: &Value) -> Vec<&Value> {
    let branches = ["anyOf", "oneOf"]
        .into_iter()
        .find_map(|key| schema.get(key)?.as_array());
    match branches {
        Some(branches) => branches.iter().flat_map(alternatives).collect(),
        None => vec![schema],
    }
}

/// The JSON types a shape without branches allows.
fn types(shape: &Value) -> Vec<&str> {
    match shape.get("type") {
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
        Some(kind) => kind.as_str().into_iter().collect(),
        None => Vec::new(),
    }
}

fn matches(shape: &Value, value: &Value) -> bool {
    if let Some(only) = shape.get("const") {
        return only == value;
    }
    let types = types(shape);
    types.is_empty()
        || types.iter().any(|kind| match *kind {
            "null" => value.is_null(),
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            _ => true,
        })
}

/// A shape in words, or none for null: leaving the argument out says that.
fn wording(shape: &Value) -> Option<String> {
    if let Some(only) = shape.get("const").and_then(Value::as_str) {
        return Some(format!("`{only}`"));
    }
    let kind = types(shape).into_iter().find(|kind| *kind != "null")?;
    Some(
        match kind {
            "string" => "a string",
            "integer" => "a whole number",
            "number" => "a number",
            "boolean" => "true or false",
            "array" => "a list",
            _ => "an object",
        }
        .to_owned(),
    )
}

fn names<S: AsRef<str>>(keys: impl IntoIterator<Item = S>) -> String {
    let quoted: Vec<String> = keys
        .into_iter()
        .map(|key| format!("`{}`", key.as_ref()))
        .collect();
    quoted.join(", ")
}
