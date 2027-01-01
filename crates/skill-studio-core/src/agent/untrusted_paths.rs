//! Untrusted text paths: which JSON paths of an answer hold text from disk
//! or from other tools (skill names, descriptions, file paths, child
//! process output). A field is marked with `x-untrusted: true` on its
//! schema; [`untrusted_schema_paths`] collects the marks of a type, and
//! [`untrusted_paths_with_values`] keeps the ones that hold a value in one
//! answer (docs/spec-agent-surface.md, rule 8).
//!
//! Path syntax: `.` between fields, `[]` for each item of a list, `.*` for
//! each value of a map. A path covers all text below it.

use std::any::TypeId;
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

/// Every `x-untrusted` path of a JSON schema (as `schemars` writes it, with
/// `$defs`), in the order the schema lists its properties.
pub fn untrusted_schema_paths(schema: &Value) -> Vec<String> {
    let mut found = Vec::new();
    collect_untrusted(schema, schema, "", &mut Vec::new(), &mut found);
    found
}

/// [`untrusted_schema_paths`] of `T`'s own schema, computed once per type.
pub fn untrusted_schema_paths_of<T: schemars::JsonSchema + 'static>() -> &'static [String] {
    static PATHS: Mutex<BTreeMap<TypeId, &'static [String]>> = Mutex::new(BTreeMap::new());
    let mut paths = PATHS.lock().unwrap_or_else(PoisonError::into_inner);
    paths.entry(TypeId::of::<T>()).or_insert_with(|| {
        let schema = schemars::schema_for!(T);
        Box::leak(untrusted_schema_paths(schema.as_value()).into_boxed_slice())
    })
}

fn collect_untrusted<'a>(
    root: &'a Value,
    node: &'a Value,
    path: &str,
    open_refs: &mut Vec<&'a str>,
    found: &mut Vec<String>,
) {
    if node.get("x-untrusted") == Some(&Value::Bool(true)) {
        if !found.iter().any(|known| known == path) {
            found.push(path.to_string());
        }
        return;
    }
    let reference = node.get("$ref").and_then(Value::as_str);
    if let Some(name) = reference.and_then(|r| r.strip_prefix("#/$defs/")) {
        if let Some(definition) = root["$defs"]
            .get(name)
            .filter(|_| !open_refs.contains(&name))
        {
            open_refs.push(name);
            collect_untrusted(root, definition, path, open_refs, found);
            open_refs.pop();
        }
    }
    for (key, child) in node
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let child_path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        collect_untrusted(root, child, &child_path, open_refs, found);
    }
    for (key, suffix) in [("items", "[]"), ("additionalProperties", ".*")] {
        if let Some(child) = node.get(key) {
            collect_untrusted(root, child, &format!("{path}{suffix}"), open_refs, found);
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        for child in node
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            collect_untrusted(root, child, path, open_refs, found);
        }
    }
}

/// The paths of `schema_paths` that hold a value in `answer`: a string,
/// number or boolean, or a list or map with at least one item, somewhere
/// along the path. A list that is empty, a field that is absent and `null`
/// hold none, so an answer never names a path it does not have.
pub fn untrusted_paths_with_values(answer: &Value, schema_paths: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for path in schema_paths {
        if !kept.contains(path) && path_holds_value(answer, &path_steps(path)) {
            kept.push(path.clone());
        }
    }
    kept
}

/// One step of an untrusted path.
#[derive(Debug, PartialEq, Eq)]
enum PathStep<'a> {
    Field(&'a str),
    EachItem,
    EachValue,
}

fn path_steps(path: &str) -> Vec<PathStep<'_>> {
    let mut steps = Vec::new();
    for segment in path.split('.').filter(|segment| !segment.is_empty()) {
        if segment == "*" {
            steps.push(PathStep::EachValue);
            continue;
        }
        let field = segment.trim_end_matches("[]");
        if !field.is_empty() {
            steps.push(PathStep::Field(field));
        }
        for _ in 0..(segment.len() - field.len()) / 2 {
            steps.push(PathStep::EachItem);
        }
    }
    steps
}

fn path_holds_value(value: &Value, steps: &[PathStep<'_>]) -> bool {
    let Some((step, rest)) = steps.split_first() else {
        return match value {
            Value::Null => false,
            Value::Array(items) => !items.is_empty(),
            Value::Object(map) => !map.is_empty(),
            _ => true,
        };
    };
    match (step, value) {
        (PathStep::Field(name), Value::Object(map)) => map
            .get(*name)
            .is_some_and(|child| path_holds_value(child, rest)),
        (PathStep::EachItem, Value::Array(items)) => {
            items.iter().any(|item| path_holds_value(item, rest))
        }
        (PathStep::EachValue, Value::Object(map)) => {
            map.values().any(|child| path_holds_value(child, rest))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn only_paths_that_hold_a_value_are_listed() {
        let schema_paths = paths(&[
            "skills[].name",
            "skills[].source",
            "notes[]",
            "error.message",
            "error.fix.args",
            "by_agent.*.path",
        ]);
        let answer = json!({
            "skills": [{"name": "pdf", "source": null}, {"name": "docx"}],
            "notes": [],
            "by_agent": {"codex": {"path": "/x"}, "grok-build": {}},
        });
        assert_eq!(
            untrusted_paths_with_values(&answer, &schema_paths),
            paths(&["skills[].name", "by_agent.*.path"])
        );

        let error = json!({"error": {"code": "not_found", "message": "The scan found no skill named pdff.",
            "fix": {"tool": "skills", "args": {"query": "pdff"}}}});
        assert_eq!(
            untrusted_paths_with_values(&error, &schema_paths),
            paths(&["error.message", "error.fix.args"])
        );
        assert!(untrusted_paths_with_values(&json!({"skills": []}), &schema_paths).is_empty());
    }
}
