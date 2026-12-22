//! Bounded views of a result envelope: every surface prints an envelope
//! through [`render`], so a read answer fits in an agent's context by
//! default and the caller can ask for one page, some fields, or counts.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{ErrorCode, ErrorEntry};
use crate::ops::{OpStatus, Outcome, ResultEnvelope};

/// Most bytes of the whole envelope; the cut lists share what the rest of
/// the envelope leaves. 32 KB is about 8,000 tokens, so no agent shortens an
/// answer again: Codex drops the middle of a tool answer over 10,000 tokens
/// (4 bytes each), and Claude Code moves one over 50,000 characters to a file.
pub const ANSWER_BYTES: usize = 32 * 1024;

/// A pageable list and the stable fields that identify each row.
#[derive(Clone, Copy)]
pub struct ViewList<'a> {
    pointer: &'a str,
    key_fields: &'static [&'static str],
    nested: Option<(&'static str, &'static [&'static str])>,
}

impl<'a> ViewList<'a> {
    /// `pointer` locates the list in data. Key fields are JSON pointers
    /// within an array row. Leave them empty for scalar arrays or keyed maps.
    /// `/rows/*/field` is the `field` list of every row, each its own list.
    pub const fn new(pointer: &'a str, key_fields: &'static [&'static str]) -> Self {
        Self {
            pointer,
            key_fields,
            nested: None,
        }
    }

    /// Names the key fields of a list inside each row. When a row alone is
    /// over the byte cap, its lists page on their own; the cursor of a list
    /// not named here expires when anything in that list changes.
    #[must_use]
    pub const fn with_nested(
        mut self,
        pointer: &'static str,
        key_fields: &'static [&'static str],
    ) -> Self {
        self.nested = Some((pointer, key_fields));
        self
    }

    /// The JSON pointer that locates the list.
    pub const fn pointer(&self) -> &'a str {
        self.pointer
    }

    /// The JSON pointers, within a row, of the fields that identify it.
    pub const fn key_fields(&self) -> &'static [&'static str] {
        self.key_fields
    }
}

/// What part of a result's lists to return.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ViewRequest {
    /// Most rows of the main list; an MCP answer also stops at its size
    /// limit. `0` returns only `page` (totals and `counts`).
    pub limit: Option<usize>,
    /// Continue one list with its opaque `next_cursor`. Repeat the same scope
    /// and filters. If the cursor is invalid or the list changed, retry
    /// without a cursor.
    pub cursor: Option<String>,
    /// Row fields to keep. Empty keeps every field.
    pub fields: Vec<String>,
    /// Count the rows of the whole main list by this field. A list field
    /// counts each item.
    pub count_by: Option<String>,
}

impl ViewRequest {
    fn is_set(&self) -> bool {
        *self != Self::default()
    }
}

/// How a list in `data` was cut. Present in the envelope only when a list
/// lost rows or the caller set a view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Page {
    /// JSON pointer into `data`; empty when `data` itself is the list.
    pub list: String,
    /// Rows in the whole list.
    pub total: usize,
    /// Rows returned.
    pub returned: usize,
    /// Pass as `cursor` to get the next rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Rows per value of `count_by`, over the whole list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<BTreeMap<String, usize>>,
    /// Other lists in `data` that lost rows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Page>,
}

/// An envelope as JSON, with the exit status that matches it.
pub struct Rendered {
    /// The envelope document.
    pub json: Value,
    /// `0` ok, `1` issues, `4` partial, else the first error's code.
    pub exit_status: i32,
}

/// Serializes `envelope` with `view` applied to the lists in
/// [`Outcome::LISTS`]. `timings` keeps the envelope's `timings`.
///
/// `request` is the parsed operation input, excluding view controls.
/// An invalid view replaces the result with an `invalid_request` error.
///
/// A `limit` above 0 returns that many rows even over the answer budget: a
/// script that asks for 1,000 rows gets them. [`render_document`] keeps every
/// answer within the budget, for an agent's context.
pub fn render<T: Outcome + Serialize>(
    envelope: &ResultEnvelope<T>,
    view: &ViewRequest,
    request: &impl Serialize,
    timings: bool,
) -> Result<Rendered, serde_json::Error> {
    // `EffectiveScope::projects` is skipped on the wire, but a page cursor
    // must still change when the covered projects change. Put them on the
    // JSON scope for the seed, then [`render_document`] drops them again.
    let mut json = serde_json::to_value(envelope)?;
    if let Some(scope) = json.get_mut("scope").and_then(Value::as_object_mut) {
        scope.insert(
            "projects".into(),
            serde_json::to_value(&envelope.scope.projects)?,
        );
    }
    let fit = Fit {
        exact_limit: view.limit.is_some_and(|limit| limit > 0),
        ..Fit::ENVELOPE
    };
    render_fit::<T>(json, envelope.exit_status(), view, request, timings, fit)
}

/// [`render`] for an envelope already serialized inside a larger document,
/// such as the MCP's labeled answer. Every field of `json` counts toward the
/// answer budget.
pub fn render_document<T: Outcome>(
    json: Value,
    exit_status: i32,
    view: &ViewRequest,
    request: &impl Serialize,
    timings: bool,
) -> Result<Rendered, serde_json::Error> {
    render_fit::<T>(json, exit_status, view, request, timings, Fit::ENVELOPE)
}

fn render_fit<T: Outcome>(
    mut json: Value,
    mut exit_status: i32,
    view: &ViewRequest,
    request: &impl Serialize,
    timings: bool,
    fit: Fit,
) -> Result<Rendered, serde_json::Error> {
    if !timings {
        if let Value::Object(doc) = &mut json {
            doc.remove("timings");
        }
    }
    let mut query = serde_json::to_value((&json["operation"], &json["scope"], request))?;
    query.sort_all_objects();
    let query = Sha256::new_with_prefix(query.to_string());
    // Projects take part in the cursor seed above, then leave the answer so
    // every reply does not repeat the full project list.
    if let Some(scope) = json.get_mut("scope").and_then(Value::as_object_mut) {
        scope.remove("projects");
    }
    if let Err(message) = fit_answer(&mut json, T::LISTS, view, &query, fit)? {
        if let Value::Object(doc) = &mut json {
            let error = ErrorEntry {
                busy: None,
                code: ErrorCode::InvalidRequest,
                message,
                path: None,
                detail: None,
            };
            doc.insert("status".into(), serde_json::to_value(OpStatus::Error)?);
            doc.insert("data".into(), Value::Null);
            doc.remove("page");
            doc.insert("errors".into(), serde_json::to_value([error])?);
        }
        exit_status = ErrorCode::InvalidRequest.exit_status();
    }
    Ok(Rendered { json, exit_status })
}

/// Cuts the lists of a schema 2 answer payload (an object whose lists sit
/// at the `lists` pointers) so the payload and its page fit in `budget`
/// bytes of compact JSON, and returns the page (a [`Page`] as JSON) when a
/// list lost rows or the caller set a view. The same paging, cursor and field rules as
/// [`render`], with the budget as a parameter: 4 KB by default for an
/// agent answer, 32 KB with `detail: "full"`. `query_seed` is the tool and
/// its parsed input, so a cursor only continues the same question.
pub fn fit_agent_payload(
    payload: &mut Value,
    lists: &[ViewList<'_>],
    view: &ViewRequest,
    query_seed: &impl Serialize,
    budget: usize,
) -> Result<Option<Value>, String> {
    let mut seed = serde_json::to_value(query_seed).map_err(|error| error.to_string())?;
    seed.sort_all_objects();
    let query = Sha256::new_with_prefix(seed.to_string());
    let mut doc = serde_json::json!({ "data": std::mem::take(payload) });
    let fit = Fit {
        bytes: budget,
        schema_2: true,
        exact_limit: false,
    };
    let fitted =
        fit_answer(&mut doc, lists, view, &query, fit).map_err(|error| error.to_string())?;
    let Value::Object(mut doc) = doc else {
        return Ok(None);
    };
    *payload = doc.remove("data").unwrap_or(Value::Null);
    fitted?;
    Ok(doc.remove("page"))
}

/// How large an answer may be.
#[derive(Clone, Copy)]
struct Fit {
    bytes: usize,
    /// A schema 2 answer: its lists share the first page, and its caller
    /// shortens a row that is too large.
    schema_2: bool,
    /// The list a `limit` applies to returns that many rows, over `bytes` if
    /// it must. The other lists still keep to `bytes`.
    exact_limit: bool,
}

impl Fit {
    const ENVELOPE: Self = Self {
        bytes: ANSWER_BYTES,
        schema_2: false,
        exact_limit: false,
    };
}

/// Applies `view` to the lists of the envelope `json` and adds its `page`.
/// Rows go until the whole document, `page` included, is `fit.bytes` long.
fn fit_answer(
    json: &mut Value,
    lists: &[ViewList<'_>],
    view: &ViewRequest,
    query: &Sha256,
    fit: Fit,
) -> serde_json::Result<Result<(), String>> {
    let pointers = list_pointers(json, lists);
    let lists: &[ViewList<'_>] = &pointers
        .iter()
        .map(|(pointer, list)| ViewList { pointer, ..*list })
        .collect::<Vec<_>>();
    let rest = bytes_without_lists(json, lists);
    let Value::Object(doc) = json else {
        return Ok(Ok(()));
    };
    let Some(data) = doc.get("data").filter(|data| !data.is_null()).cloned() else {
        return Ok(Ok(()));
    };
    let mut budget = fit.bytes.saturating_sub(rest);
    loop {
        let mut viewed = data.clone();
        let page = match apply(&mut viewed, lists, view, budget, fit, query) {
            Ok(page) => page,
            Err(message) => return Ok(Err(message)),
        };
        doc.insert("data".into(), viewed);
        match page {
            Some(page) => doc.insert("page".into(), serde_json::to_value(page)?),
            None => doc.remove("page"),
        };
        let over = serde_json::to_string(&*doc)?
            .len()
            .saturating_sub(fit.bytes);
        if over == 0 {
            return Ok(Ok(()));
        }
        if budget == 0 {
            // Schema 2 shortens the row that is left, and no list can make
            // up for the rest of a document that is over the limit without
            // its lists.
            let kept = fit.schema_2 || fit.exact_limit || rest > fit.bytes;
            return Ok(if kept {
                Ok(())
            } else {
                Err(OVERSIZED_ROW.into())
            });
        }
        budget = budget.saturating_sub(over);
    }
}

/// Each list with its pointer, `/rows/*/field` once per row.
fn list_pointers<'a>(json: &Value, lists: &[ViewList<'a>]) -> Vec<(String, ViewList<'a>)> {
    let mut out = Vec::new();
    for list in lists {
        let Some((rows, field)) = list.pointer.split_once("/*") else {
            out.push((list.pointer.to_owned(), *list));
            continue;
        };
        let count = json
            .pointer(&format!("/data{rows}"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        out.extend((0..count).map(|row| (format!("{rows}/{row}{field}"), *list)));
    }
    out
}

/// The row of `list` that holds the list or text a cursor names, and its
/// field, such as 3 and `deployments` for `/skills/3/deployments`.
fn row_around<'t>(target: &'t str, list: ViewList<'_>) -> Option<(usize, &'t str)> {
    let tail = target.strip_prefix(list.pointer)?.strip_prefix('/')?;
    let (row, field) = tail.split_once('/')?;
    Some((row.parse().ok()?, field))
}

/// Bytes of the envelope with every list in `lists` left empty.
fn bytes_without_lists(json: &mut Value, lists: &[ViewList<'_>]) -> usize {
    let taken: Vec<_> = lists
        .iter()
        .map(|list| format!("/data{}", list.pointer))
        .filter_map(|pointer| {
            let list = std::mem::take(json.pointer_mut(&pointer)?);
            Some((pointer, list))
        })
        .collect();
    let bytes = json.to_string().len();
    for (pointer, list) in taken {
        if let Some(slot) = json.pointer_mut(&pointer) {
            *slot = list;
        }
    }
    bytes
}

/// Cuts every list to what fits in `budget`: the list a cursor names or the
/// main list, then the lists inside its first row when that row alone is too
/// large, then the other lists. A continued list only reports the totals of
/// the others: the answer that gave its cursor also gave theirs.
///
/// A schema 2 answer shares its first page among its lists, and its caller
/// shortens a row that is too large, unless one field was asked for alone.
fn apply(
    data: &mut Value,
    lists: &[ViewList<'_>],
    view: &ViewRequest,
    mut budget: usize,
    fit: Fit,
    query: &Sha256,
) -> Result<Option<Page>, String> {
    let Some(&main) = lists.first() else {
        return if view.cursor.is_some() {
            Err(INVALID_CURSOR.into())
        } else if view.is_set() {
            Err("this result has no list to page, project or count".into())
        } else {
            Ok(None)
        };
    };
    let (target, offset) = parse_cursor(view.cursor.as_deref(), main.pointer)?;
    // A cursor names a list, or a list or text inside one row of a list.
    let (list, inside) = lists
        .iter()
        .find(|list| list.pointer == target)
        .map(|list| (*list, None))
        .or_else(|| {
            lists
                .iter()
                .find_map(|list| Some((*list, Some(row_around(target, *list)?))))
        })
        .ok_or(INVALID_CURSOR)?;
    // Keep an equal share for each later list, or its size when smaller, so
    // a long first list cannot leave the others without a row.
    let share = budget / lists.len();
    let reserve = |data: &Value, other: &ViewList<'_>| {
        if !fit.schema_2 || view.cursor.is_some() || other.pointer == list.pointer {
            return 0;
        }
        data.pointer(other.pointer)
            .map_or(0, |rows| rows.to_string().len().min(share))
    };
    let reserved: Vec<usize> = lists.iter().map(|other| reserve(data, other)).collect();
    budget -= reserved.iter().sum::<usize>();

    let (row, first) = if let Some((row, field)) = inside {
        // Repeat the row around the continued list, without its lists.
        // `fields` names fields of the continued list's rows; a text has
        // none, so there it names fields of the row.
        let continued = format!("{}/{row}/{field}", list.pointer);
        let row_fields = match data.pointer(&continued) {
            Some(Value::String(_)) => view.fields.clone(),
            _ => Vec::new(),
        };
        let row_view = ViewRequest {
            limit: Some(1),
            fields: row_fields,
            ..ViewRequest::default()
        };
        let open = FirstRow::Open(Some(field));
        let slot = data.pointer_mut(list.pointer);
        let first = cut(slot, list, row, &row_view, &mut 0, open, query)?;
        let bytes = data.pointer(list.pointer).map(|row| row.to_string().len());
        budget = budget.saturating_sub(bytes.unwrap_or_default());
        (row, first)
    } else {
        let too_large = match only_field(view) {
            None if fit.schema_2 => FirstRow::Keep,
            field => FirstRow::Open(field),
        };
        let slot = data.pointer_mut(list.pointer);
        let first = cut_asked(slot, list, offset, view, &mut budget, too_large, query, fit)?;
        (offset, first)
    };
    let Some(first) = first else {
        return Ok(None);
    };
    let mut page = inside.is_none().then_some(first.page);

    let opened: Vec<_> = first
        .opened
        .into_iter()
        .map(|(name, rows)| {
            let slot = format!("{}/0/{name}", list.pointer);
            let key_fields = nested_key_fields(list, &name, &rows);
            if let Some(empty) = data.pointer_mut(&slot) {
                *empty = rows;
            }
            (slot, format!("{}/{row}/{name}", list.pointer), key_fields)
        })
        .collect();
    // Each later list: where it is, its cursor's list and seed, its reserved
    // bytes, and whether an earlier answer already gave its cursor.
    let opened = opened.iter().map(|(slot, pointer, keys)| {
        let list = ViewList::new(pointer, keys);
        (slot.as_str(), list, &first.seed, 0, inside.is_some())
    });
    let others = lists
        .iter()
        .zip(&reserved)
        .filter(|(other, _)| other.pointer != list.pointer)
        .map(|(other, reserved)| {
            let given = view.cursor.is_some();
            (other.pointer, *other, query, *reserved, given)
        });

    let mut also = Vec::new();
    for (slot, other, seed, reserved, given) in opened.chain(others) {
        budget += reserved;
        let slot_rows = data.pointer_mut(slot);
        if other.pointer == target {
            let cut_texts = FirstRow::CutTexts;
            page = cut_asked(
                slot_rows,
                other,
                offset,
                view,
                &mut budget,
                cut_texts,
                seed,
                fit,
            )?
            .map(|cut| Page {
                list: slot.to_owned(),
                ..cut.page
            });
            continue;
        }
        let other_view = ViewRequest {
            limit: (given || view.limit == Some(0)).then_some(0),
            ..ViewRequest::default()
        };
        let wait = FirstRow::Wait;
        let cut = cut(slot_rows, other, 0, &other_view, &mut budget, wait, seed)?;
        if let Some(cut) = cut.filter(|cut| cut.page.returned < cut.page.total) {
            also.push(Page {
                list: slot.to_owned(),
                next_cursor: cut.page.next_cursor.filter(|_| !given),
                ..cut.page
            });
        }
    }
    let mut page = page.ok_or(INVALID_CURSOR)?;
    page.also = also;
    let cut_any = page.returned < page.total || !page.also.is_empty();
    Ok((cut_any || view.is_set()).then_some(page))
}

/// The key fields of the list `name` inside a row of `list`: the declared
/// ones, else the whole row, whose JSON pointer is empty.
fn nested_key_fields(list: ViewList<'_>, name: &str, rows: &Value) -> &'static [&'static str] {
    let is_scalar = |row: &Value| !row.is_object() && !row.is_array();
    match list.nested {
        Some((field, key_fields)) if field[1..] == *name => key_fields,
        _ if rows.as_array().is_some_and(|r| r.iter().all(is_scalar)) => &[],
        _ => &[""],
    }
}

const OVERSIZED_ROW: &str =
    "One row exceeds 32 KB. Request fewer fields or omit count_by, then try again.";

/// Characters kept of each text in a row whose own fields leave too little
/// room for the rest of the answer.
const CUT_TEXT_CHARS: usize = 500;

/// The field name when the caller asked for one field alone.
fn only_field(view: &ViewRequest) -> Option<&str> {
    match view.fields.as_slice() {
        [field] => Some(field),
        _ => None,
    }
}

/// Cuts each long text of `row`, a row of the list at `pointer`, outside its
/// lists. The note names the row field that returns more of the text. A
/// field that is already `alone` keeps as much as surely fits.
fn cut_long_texts(row: &mut Value, pointer: &str, alone: bool, budget: usize) {
    match row {
        // JSON writes a character in at most 6 bytes.
        _ if alone => cut_texts_in(row, CUT_TEXT_CHARS.max(budget / 8), ""),
        Value::Object(fields) => {
            for (field, value) in fields {
                let how = format!(". To read more, page {pointer} with fields {field} alone");
                cut_texts_in(value, CUT_TEXT_CHARS, &how);
            }
        }
        _ => cut_texts_in(row, CUT_TEXT_CHARS, ""),
    }
}

fn cut_texts_in(value: &mut Value, chars: usize, how: &str) {
    match value {
        Value::Object(fields) => {
            for value in fields.values_mut() {
                cut_texts_in(value, chars, how);
            }
        }
        Value::String(text) => {
            if let Some((end, _)) = text.char_indices().nth(chars) {
                let bytes = text.len();
                text.truncate(end);
                let _ = write!(text, "… [cut from {bytes} bytes{how}]");
            }
        }
        _ => {}
    }
}

const INVALID_CURSOR: &str = "Invalid or stale page cursor. Start again without a cursor.";

fn parse_cursor<'a>(cursor: Option<&'a str>, main: &'a str) -> Result<(&'a str, usize), String> {
    let Some(cursor) = cursor else {
        return Ok((main, 0));
    };
    let invalid = || INVALID_CURSOR.to_owned();
    let (position, _) = cursor
        .strip_prefix("v1@")
        .and_then(|s| s.rsplit_once('@'))
        .ok_or_else(invalid)?;
    let (list, offset) = position.rsplit_once('@').ok_or_else(invalid)?;
    Ok((list, offset.parse().map_err(|_| invalid())?))
}

fn list_cursor_seed(query: &Sha256, list: ViewList<'_>, data: &Value) -> Result<Sha256, String> {
    let mut digest = query.clone();
    digest.update([0]);
    digest.update(list.pointer);
    let keys: Vec<Value> = match data {
        Value::Array(rows) if list.key_fields.is_empty() => {
            if rows.iter().any(|row| row.is_object() || row.is_array()) {
                return Err(format!(
                    "Page list {} has no stable row key fields",
                    list.pointer
                ));
            }
            rows.clone()
        }
        Value::Array(rows) => rows
            .iter()
            .map(|row| {
                Value::Array(
                    list.key_fields
                        .iter()
                        .map(|field| row.pointer(field).cloned().unwrap_or(Value::Null))
                        .collect(),
                )
            })
            .collect(),
        Value::Object(map) => map.keys().cloned().map(Value::String).collect(),
        Value::String(_) => vec![data.clone()],
        _ => return Err(INVALID_CURSOR.into()),
    };
    let mut keys = Value::Array(keys);
    keys.sort_all_objects();
    digest.update([0]);
    digest.update(keys.to_string());
    Ok(digest)
}

fn page_cursor(seed: &Sha256, pointer: &str, offset: usize) -> String {
    let mut digest = seed.clone();
    digest.update([0]);
    digest.update(offset.to_string());
    let mut cursor = format!("v1@{pointer}@{offset}@");
    for byte in digest.finalize().iter().take(16) {
        let _ = write!(cursor, "{byte:02x}");
    }
    cursor
}

/// What to do with a first row that alone is over the budget.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstRow<'a> {
    /// Leave it for the answer that continues this list.
    Wait,
    /// Return it as it is.
    Keep,
    /// Return it with its long texts cut.
    CutTexts,
    /// Take its lists, and the text of the named field, out to page each on
    /// its own. Then cut its long texts if they still take over half the
    /// budget.
    Open(Option<&'a str>),
}

/// A list after [`cut`].
struct Cut {
    page: Page,
    /// Starts the cursors of the lists in `opened`.
    seed: Sha256,
    /// What was taken out of an [`FirstRow::Open`] row, shortest first.
    opened: Vec<(String, Value)>,
}

/// [`cut`] for the list the caller's view applies to. With an exact limit
/// the rows are not cut to the budget, only taken from it.
#[allow(clippy::too_many_arguments)] // `cut`'s own arguments, and `fit`.
fn cut_asked(
    slot: Option<&mut Value>,
    list: ViewList<'_>,
    offset: usize,
    view: &ViewRequest,
    budget: &mut usize,
    first_row: FirstRow<'_>,
    query: &Sha256,
    fit: Fit,
) -> Result<Option<Cut>, String> {
    if !fit.exact_limit {
        return cut(slot, list, offset, view, budget, first_row, query);
    }
    let mut unlimited = usize::MAX;
    let rows = cut(slot, list, offset, view, &mut unlimited, first_row, query)?;
    *budget = budget.saturating_sub(usize::MAX - unlimited);
    Ok(rows)
}

fn cut(
    slot: Option<&mut Value>,
    list: ViewList<'_>,
    offset: usize,
    view: &ViewRequest,
    budget: &mut usize,
    first_row: FirstRow<'_>,
    query: &Sha256,
) -> Result<Option<Cut>, String> {
    let pointer = list.pointer;
    let slot = match slot {
        Some(Value::String(text)) => {
            return cut_text(text, list, offset, view, budget, first_row, query).map(Some);
        }
        slot => slot,
    };
    let Some(slot) = slot.filter(|slot| slot.is_array() || slot.is_object()) else {
        return if view.cursor.is_some() {
            Err(INVALID_CURSOR.into())
        } else {
            Ok(None)
        };
    };
    let cursor_seed = list_cursor_seed(query, list, slot)?;
    let (is_map, rows): (bool, Vec<(Option<String>, Value)>) = match std::mem::take(slot) {
        Value::Array(items) => (false, items.into_iter().map(|row| (None, row)).collect()),
        Value::Object(map) => (
            true,
            map.into_iter().map(|(k, row)| (Some(k), row)).collect(),
        ),
        other => {
            *slot = other;
            return Ok(None);
        }
    };
    let total = rows.len();
    if let Some(cursor) = &view.cursor {
        if offset >= total || *cursor != page_cursor(&cursor_seed, pointer, offset) {
            return Err(INVALID_CURSOR.into());
        }
    }
    check_fields(&rows, view)?;
    let counts = view.count_by.as_deref().map(|key| count(&rows, key));
    let mut kept: Vec<_> = rows.into_iter().skip(offset).collect();
    if !view.fields.is_empty() {
        for (_, row) in &mut kept {
            project_row(row, &view.fields);
        }
    }
    if let Some(limit) = view.limit {
        kept.truncate(limit);
    }
    let mut opened = Vec::new();
    if let Some((_, row)) = kept.first_mut() {
        if row.to_string().len() >= *budget {
            if let (FirstRow::Open(text), false) = (first_row, is_map) {
                opened = take_lists(row, text);
            }
            if matches!(first_row, FirstRow::CutTexts | FirstRow::Open(_))
                && row.to_string().len() > *budget / 2
            {
                cut_long_texts(row, pointer, only_field(view).is_some(), *budget);
            }
        }
    }
    if !opened.is_empty() {
        kept.truncate(1);
    }
    let returned = fit(&kept, budget, usize::from(first_row != FirstRow::Wait));
    kept.truncate(returned);
    let next = offset.saturating_add(returned);
    *slot = if is_map {
        Value::Object(
            kept.into_iter()
                .filter_map(|(key, row)| Some((key?, row)))
                .collect::<Map<_, _>>(),
        )
    } else {
        Value::Array(kept.into_iter().map(|(_, row)| row).collect())
    };
    Ok(Some(Cut {
        page: Page {
            list: pointer.to_owned(),
            total,
            returned,
            next_cursor: (next < total).then(|| page_cursor(&cursor_seed, pointer, next)),
            counts,
            also: Vec::new(),
        },
        seed: cursor_seed,
        opened,
    }))
}

/// [`cut`] for a long text: `offset`, `total` and `returned` count characters.
/// A `limit` is about rows, so only `0` applies here.
fn cut_text(
    text: &mut String,
    list: ViewList<'_>,
    offset: usize,
    view: &ViewRequest,
    budget: &mut usize,
    first_row: FirstRow<'_>,
    query: &Sha256,
) -> Result<Cut, String> {
    let whole = Value::String(std::mem::take(text));
    let seed = list_cursor_seed(query, list, &whole)?;
    let total = whole.as_str().map_or(0, |whole| whole.chars().count());
    if let Some(cursor) = &view.cursor {
        if offset >= total || *cursor != page_cursor(&seed, list.pointer, offset) {
            return Err(INVALID_CURSOR.into());
        }
    }
    let mut returned = 0;
    if view.limit != Some(0) {
        for char in whole.as_str().unwrap_or_default().chars().skip(offset) {
            let bytes = json_bytes(char);
            // The answer that continues a text always moves on.
            if bytes > *budget && (returned > 0 || first_row == FirstRow::Wait) {
                break;
            }
            *budget = budget.saturating_sub(bytes);
            text.push(char);
            returned += 1;
        }
    }
    let next = offset + returned;
    let page = Page {
        list: list.pointer.to_owned(),
        total,
        returned,
        next_cursor: (next < total).then(|| page_cursor(&seed, list.pointer, next)),
        counts: None,
        also: Vec::new(),
    };
    Ok(Cut {
        page,
        seed,
        opened: Vec::new(),
    })
}

/// Bytes `serde_json` writes for `char` inside a text.
fn json_bytes(char: char) -> usize {
    match char {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        _ => char.len_utf8(),
    }
}

/// Empties the lists among a row's own fields, and its field `text` when that
/// holds one, and returns them, shortest first, so that a long one cannot
/// leave the others without room.
fn take_lists(row: &mut Value, text: Option<&str>) -> Vec<(String, Value)> {
    let mut lists: Vec<_> = row
        .as_object_mut()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let empty = match value {
                Value::Array(rows) if !rows.is_empty() => Value::Array(vec![]),
                Value::String(_) if text == Some(name.as_str()) => Value::String(String::new()),
                _ => return None,
            };
            Some((name.clone(), std::mem::replace(value, empty)))
        })
        .collect();
    lists.sort_by_cached_key(|(_, rows)| rows.to_string().len());
    lists
}

/// Rows that fit in `budget`, and at least `min`; takes their bytes from it.
fn fit(rows: &[(Option<String>, Value)], budget: &mut usize, min: usize) -> usize {
    let mut fitting = 0;
    for (key, row) in rows {
        let bytes = key.as_ref().map_or(0, |key| key.len() + 3) + row.to_string().len() + 1;
        if bytes > *budget && fitting >= min {
            break;
        }
        *budget = budget.saturating_sub(bytes);
        fitting += 1;
    }
    fitting
}

fn project_row(row: &mut Value, fields: &[String]) {
    if !fields.is_empty() {
        if let Value::Object(row) = row {
            row.retain(|key, _| fields.contains(key));
        }
    }
}

fn check_fields(rows: &[(Option<String>, Value)], view: &ViewRequest) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let known: std::collections::BTreeSet<&str> = rows
        .iter()
        .filter_map(|(_, row)| row.as_object())
        .flat_map(|row| row.keys().map(String::as_str))
        .collect();
    let unknown = view
        .fields
        .iter()
        .chain(&view.count_by)
        .find(|field| !known.contains(field.as_str()));
    match unknown {
        Some(field) => Err(format!(
            "`{field}` is not a row field; fields: {}",
            known.into_iter().collect::<Vec<_>>().join(", ")
        )),
        None => Ok(()),
    }
}

fn count(rows: &[(Option<String>, Value)], key: &str) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let label = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    for (_, row) in rows {
        match row.get(key) {
            Some(Value::Array(items)) => {
                for item in items {
                    *counts.entry(label(item)).or_default() += 1;
                }
            }
            Some(value) => *counts.entry(label(value)).or_default() += 1,
            None => {}
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROWS: ViewList<'static> = ViewList::new("/rows", &["/name"]);
    const UNUSED: ViewList<'static> = ViewList::new("/unused", &[]);

    fn apply(
        data: &mut Value,
        lists: &[ViewList<'_>],
        view: &ViewRequest,
        budget: usize,
    ) -> Result<Option<Page>, String> {
        super::apply(data, lists, view, budget, Fit::ENVELOPE, &Sha256::new())
    }

    fn fit_answer(
        json: &mut Value,
        lists: &[ViewList<'_>],
        view: &ViewRequest,
    ) -> serde_json::Result<Result<(), String>> {
        super::fit_answer(json, lists, view, &Sha256::new(), Fit::ENVELOPE)
    }

    fn rows(n: usize) -> Value {
        json!({
            "rows": (0..n)
                .map(|i| json!({"name": format!("s{i}"), "source": if i % 2 == 0 { json!("a/b") } else { Value::Null }, "agents": ["x", "y"]}))
                .collect::<Vec<_>>(),
            "unused": (0..n).map(|i| format!("s{i}")).collect::<Vec<_>>(),
        })
    }

    fn view(
        limit: Option<usize>,
        cursor: Option<&str>,
        fields: &[&str],
        count_by: Option<&str>,
    ) -> ViewRequest {
        ViewRequest {
            limit,
            cursor: cursor.map(str::to_owned),
            fields: fields.iter().map(|f| (*f).to_owned()).collect(),
            count_by: count_by.map(str::to_owned),
        }
    }

    #[test]
    fn cursor_is_deterministic_across_json_object_order_but_rejects_reordered_rows() {
        use crate::dto::Inventory;

        let doc = json!({
            "operation": "scan",
            "scope": {"id": "home", "home": "/home", "history_root": "/home/.skill-studio/history"},
            "status": "ok",
            "data": {"skills": [
                {"name": "alpha", "deployments": [{"frontmatter":{"metadata":{"z":"last","a":"first"}}}]},
                {"name": "beta", "deployments": []},
                {"name": "gamma", "deployments": []}
            ]}
        });
        let page_view = view(Some(1), None, &[], None);
        let render = |doc: Value, view: &ViewRequest| {
            render_document::<Inventory>(doc, 0, view, &(), false)
                .unwrap()
                .json
        };
        let first = render(doc.clone(), &page_view);
        let cursor = &first["page"]["next_cursor"];
        assert!(cursor.is_string());
        assert_eq!(
            render(doc.clone(), &page_view)["page"]["next_cursor"],
            *cursor
        );

        let mut reordered_fields = doc.clone();
        reordered_fields["data"]["skills"][0]["deployments"][0]["frontmatter"]["metadata"]
            .sort_all_objects();
        let decoded = serde_json::from_str(&reordered_fields.to_string()).unwrap();
        assert_eq!(render(decoded, &page_view)["page"]["next_cursor"], *cursor);

        let mut reordered_rows = doc;
        reordered_rows["data"]["skills"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        let next = render(reordered_rows, &view(Some(1), cursor.as_str(), &[], None));
        assert_eq!(next["errors"][0]["code"], "invalid_request");
    }

    #[test]
    fn nested_pack_cursor_survives_edit_state_changes() {
        use crate::pack::PackReport;

        let mut doc = json!({
            "operation": "pack_show",
            "status": "ok",
            "data": {"packs": [{
                "source": "owner/pack",
                "kind": "skills_sh",
                "edited_count": 0,
                "skills": (0..128).map(|i| json!({
                    "name": format!("skill-{i}"),
                    "scope": {"scope": "global"},
                    "edited": false,
                    "path": "x".repeat(256),
                })).collect::<Vec<_>>()
            }]}
        });
        let render = |doc: Value, view: &ViewRequest| {
            render_document::<PackReport>(doc, 0, view, &(), false)
                .unwrap()
                .json
        };
        let first = render(doc.clone(), &ViewRequest::default());
        let page = &first["page"]["also"][0];
        let offset = page["returned"].as_u64().unwrap();
        let cursor = page["next_cursor"].as_str().unwrap();
        let pack = &mut doc["data"]["packs"][0];
        pack["edited_count"] = json!(1);
        pack["skills"][offset as usize]["edited"] = json!(true);

        let next = render(doc, &view(None, Some(cursor), &[], None));
        assert_eq!(next["status"], "ok", "{next}");
        assert_eq!(
            next["data"]["packs"][0]["skills"][0]["name"],
            format!("skill-{offset}")
        );
        assert_eq!(next["data"]["packs"][0]["skills"][0]["edited"], true);
    }
    #[test]
    fn a_list_over_the_byte_cap_keeps_the_rows_that_fit_and_a_cursor() {
        let mut data = rows(2_000);
        let page = apply(
            &mut data,
            &[ROWS, UNUSED],
            &ViewRequest::default(),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        let kept = data["rows"].as_array().unwrap();
        assert_eq!(page.total, 2_000);
        assert_eq!(page.returned, kept.len());
        assert!(kept.len() < 2_000);
        assert!(data["rows"].to_string().len() <= ANSWER_BYTES);
        assert!(page.next_cursor.is_some());
        assert_eq!(page.also[0].list, "/unused", "{:?}", page.also);
    }

    #[test]
    fn every_cut_list_shares_one_answer_budget() {
        let mut doc = json!({"status": "ok", "data": {"rows": rows(2_000)["rows"], "unused": rows(2_000)["rows"]}});
        fit_answer(
            &mut doc,
            &[ROWS, ViewList::new("/unused", &["/name"])],
            &ViewRequest::default(),
        )
        .unwrap()
        .unwrap();
        let page = &doc["page"];
        assert!(doc.to_string().len() <= ANSWER_BYTES, "{page}");
        assert_eq!(page["also"].as_array().map(Vec::len), Some(1), "{page}");
        assert!(
            page["returned"].as_u64() > page["also"][0]["returned"].as_u64(),
            "{page}"
        );
    }

    #[test]
    fn the_page_object_counts_toward_the_answer_budget() {
        let mut doc = json!({"status": "ok", "data": rows(1_500)});
        fit_answer(
            &mut doc,
            &[ROWS, UNUSED],
            &view(None, None, &[], Some("name")),
        )
        .unwrap()
        .unwrap();
        assert_eq!(doc["page"]["counts"].as_object().map(Map::len), Some(1_500));
        assert!(
            doc.to_string().len() <= ANSWER_BYTES,
            "{}",
            doc.to_string().len()
        );
    }

    #[test]
    fn a_cursor_continues_its_own_list_and_no_list_repeats_rows() {
        let lists = [ROWS, UNUSED];
        let mut data = rows(2_000);
        let first = apply(&mut data, &lists, &ViewRequest::default(), ANSWER_BYTES)
            .unwrap()
            .unwrap();
        let unused = &first.also[0];
        let cursor = unused.next_cursor.as_deref().unwrap();

        let mut data = rows(2_000);
        let next = apply(
            &mut data,
            &lists,
            &view(None, Some(cursor), &[], None),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        assert_eq!(next.list, "/unused");
        assert_eq!(data["unused"][0], format!("s{}", unused.returned));
        assert_eq!(data["rows"], json!([]));
        assert_eq!((next.also[0].total, next.also[0].returned), (2_000, 0));

        let mut data = rows(2_000);
        let main = apply(
            &mut data,
            &lists,
            &view(None, first.next_cursor.as_deref(), &[], None),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        assert_eq!(data["rows"][0]["name"], format!("s{}", first.returned));
        assert_eq!(data["unused"], json!([]));
        assert_eq!((main.also[0].total, main.also[0].returned), (2_000, 0));
    }

    #[test]
    fn fields_project_rows_and_counts_cover_the_whole_list() {
        let mut data = rows(5);
        let page = apply(
            &mut data,
            &[ROWS],
            &view(Some(1), None, &["name"], Some("source")),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        assert_eq!(data["rows"], json!([{"name": "s0"}]));
        assert_eq!(
            page.counts,
            Some(BTreeMap::from([("a/b".into(), 3), ("null".into(), 2)]))
        );
        let mut data = rows(5);
        let page = apply(
            &mut data,
            &[ROWS],
            &view(Some(0), None, &[], Some("agents")),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            page.counts,
            Some(BTreeMap::from([("x".into(), 5), ("y".into(), 5)]))
        );
    }

    #[test]
    fn limit_zero_empties_every_list_and_reports_the_others() {
        let mut data = rows(4);
        let page = apply(
            &mut data,
            &[ROWS, UNUSED],
            &view(Some(0), None, &[], None),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        assert_eq!((page.total, page.returned), (4, 0));
        assert_eq!(page.also.len(), 1);
        assert_eq!(
            (page.also[0].list.as_str(), page.also[0].total),
            ("/unused", 4)
        );
        assert_eq!(data["unused"], json!([]));
    }

    #[test]
    fn a_map_list_pages_by_key_order() {
        let mut data = json!({"a": {"v": 1}, "b": {"v": 2}, "c": {"v": 3}});
        let first = apply(
            &mut data.clone(),
            &[ViewList::new("", &[])],
            &view(Some(1), None, &[], None),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        let page = apply(
            &mut data,
            &[ViewList::new("", &[])],
            &view(Some(1), first.next_cursor.as_deref(), &[], None),
            ANSWER_BYTES,
        )
        .unwrap()
        .unwrap();
        assert_eq!(data, json!({"b": {"v": 2}}));
        assert!(page.next_cursor.is_some());
    }

    #[test]
    fn an_unknown_field_a_bad_cursor_or_no_list_is_an_invalid_request() {
        let err = apply(
            &mut rows(2),
            &[ROWS],
            &view(None, None, &["nmae"], None),
            ANSWER_BYTES,
        )
        .unwrap_err();
        assert!(err.contains("`nmae`") && err.contains("name"), "{err}");
        assert!(apply(
            &mut rows(2),
            &[ROWS],
            &view(None, None, &[], Some("x")),
            ANSWER_BYTES
        )
        .is_err());
        assert!(apply(
            &mut rows(2),
            &[ROWS],
            &view(None, Some("x"), &[], None),
            ANSWER_BYTES
        )
        .is_err());
        assert!(apply(
            &mut rows(2),
            &[ROWS],
            &view(None, Some("/nope@0"), &[], None),
            ANSWER_BYTES
        )
        .is_err());
        assert!(apply(
            &mut rows(2),
            &[],
            &view(Some(1), None, &[], None),
            ANSWER_BYTES
        )
        .is_err());
        assert_eq!(
            apply(&mut rows(2), &[], &ViewRequest::default(), ANSWER_BYTES),
            Ok(None)
        );
    }
}
