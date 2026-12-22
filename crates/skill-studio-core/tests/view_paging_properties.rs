// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Property test for the paged CLI and MCP answers (`view::render_document`).
//! For any two lists of rows, small or over the byte cap on their own, with
//! or without a limit: following every cursor an answer gives ends, returns
//! each row of each list, and of each list inside a row, exactly once and in
//! order, and every answer fits `ANSWER_BYTES`. A cut text names the request
//! that returns more of it, and a row's own text comes back whole in parts.

use std::collections::BTreeMap;

use proptest::prelude::*;
use serde_json::{json, Value};
use skill_studio_core::ops::Outcome;
use skill_studio_core::view::{render_document, ViewList, ViewRequest, ANSWER_BYTES};

/// An outcome with two pageable lists, like `sessions`.
struct Lists;

impl Outcome for Lists {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/rows", &["/id"]),
        ViewList::new("/more", &["/id"]).with_nested("/parts", &["/id"]),
    ];
}

/// Rows with a text, a text inside an object, and two lists. One text or
/// one list can alone run past the answer cap.
fn rows(list: &'static str) -> impl Strategy<Value = Vec<Value>> {
    let text = || prop_oneof![9 => 0usize..2048, 1 => 0usize..40_000];
    let part = prop_oneof![40 => 0usize..2048, 1 => 0usize..80_000];
    let parts = prop::collection::vec(part, 0..40);
    prop::collection::vec((text(), text(), parts, 0usize..200), 0..8).prop_map(move |rows| {
        let rows = rows.into_iter().enumerate();
        rows.map(|(i, (text, inner, parts, tags))| {
            let id = format!("{list}{i}");
            let parts: Vec<_> = (0..)
                .zip(parts)
                .map(|(j, size)| json!({"id": format!("{id}-{j}"), "note": {"text": "p".repeat(size)}}))
                .collect();
            let tags: Vec<_> = (0..tags).map(|j| format!("{id}-{j}-{}", "t".repeat(300))).collect();
            json!({"id": id, "text": "x\"\né".chars().cycle().take(text).collect::<String>(), "note": {"text": "y".repeat(inner)}, "parts": parts, "tags": tags})
        })
        .collect()
    })
}

/// The field named by the note of a cut text in `row`.
fn cut_field(row: &Value) -> Option<String> {
    [&row["text"], &row["note"]["text"]]
        .iter()
        .filter_map(|text| text.as_str()?.split_once(" bytes. To read more, page "))
        .find_map(|(_, how)| {
            Some(
                how.split_once("with fields ")?
                    .1
                    .split_once(" alone")?
                    .0
                    .to_owned(),
            )
        })
}

/// The cursor that continues the row's text in `answer`.
fn text_cursor(answer: &Value) -> Option<String> {
    let page = &answer["page"];
    std::iter::once(page)
        .chain(page["also"].as_array().into_iter().flatten())
        .find(|page| {
            page["list"]
                .as_str()
                .is_some_and(|list| list.ends_with("/text"))
        })
        .and_then(|page| page["next_cursor"].as_str())
        .map(str::to_owned)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn following_every_cursor_returns_every_row_once_in_order_and_each_answer_fits(
        rows in rows("r"),
        more in rows("m"),
        limit in prop::option::of(0usize..10),
    ) {
        let read = |cursor: &Option<String>, fields: Vec<String>| {
            let document = json!({"status": "ok", "data": {"rows": rows, "more": more}, "errors": []});
            // A limit of 0 asks for totals; the rows come from its cursors.
            let limit = limit.filter(|limit| *limit > 0 || cursor.is_none());
            let view = ViewRequest { limit, cursor: cursor.clone(), fields, ..ViewRequest::default() };
            render_document::<Lists>(document, 0, &view, &(), false).unwrap().json
        };
        let ids = |rows: &Value| -> Vec<String> {
            let id = |row: &Value| row.as_str().or(row["id"].as_str()).unwrap().to_owned();
            rows.as_array().unwrap().iter().map(id).collect()
        };
        // The ids of each list, keyed by the list or by its row and field.
        let collect = |seen: &mut BTreeMap<String, Vec<String>>, data: &Value, list: &str, whole: bool| {
            if whole {
                seen.entry(list.to_owned()).or_default().extend(ids(&data[list]));
            }
            for row in data[list].as_array().unwrap() {
                for inner in ["parts", "tags"] {
                    let key = format!("{} {inner}", row["id"]);
                    seen.entry(key).or_default().extend(ids(&row[inner]));
                }
            }
        };

        let mut seen = BTreeMap::new();
        let mut cursors = vec![None];
        let inner: usize = rows.iter().chain(&more)
            .map(|row| ids(&row["parts"]).len() + ids(&row["tags"]).len())
            .sum();
        let mut answers_left = 1 + rows.len() + more.len() + inner;
        while let Some(cursor) = cursors.pop() {
            prop_assert!(answers_left > 0, "the cursors never end");
            answers_left -= 1;
            let answer = read(&cursor, Vec::new());
            prop_assert_eq!(&answer["status"], "ok", "{}", answer["errors"]);
            let bytes = answer.to_string().len();
            prop_assert!(bytes <= ANSWER_BYTES, "answer of {} bytes", bytes);
            let page = &answer["page"];
            let data = &answer["data"];
            // The answer that continues a list inside a row repeats the row.
            let target = page["list"].as_str().unwrap_or("/rows");
            let inside = target.split('/').count() > 2;
            for list in ["rows", "more"] {
                collect(&mut seen, data, list, !inside);
            }
            let paged = data.pointer(target).unwrap().as_array().unwrap();
            if let Some((row, field)) = paged.first().and_then(|row| Some((row, cut_field(row)?))) {
                let mut alone = read(&cursor, vec![field.clone()]);
                prop_assert!(alone.to_string().len() <= ANSWER_BYTES);
                let original = rows.iter().chain(&more)
                    .flat_map(|row| std::iter::once(row).chain(row["parts"].as_array().unwrap()))
                    .find(|original| original["id"] == row["id"])
                    .unwrap();
                let row_at = |answer: &Value| {
                    let target = answer["page"]["list"].as_str().unwrap_or("/rows");
                    // The answer that continues the text names the text.
                    let list = target.strip_suffix("/0/text").unwrap_or(target);
                    answer["data"].pointer(list).unwrap()[0].clone()
                };
                let part = row_at(&alone)[&field].clone();
                if field == "text" {
                    let mut text = part.as_str().unwrap().to_owned();
                    let whole = original["text"].as_str().unwrap();
                    while let Some(next) = text_cursor(&alone) {
                        prop_assert!(text.len() < whole.len(), "the text never ends");
                        alone = read(&Some(next), vec![field.clone()]);
                        prop_assert!(alone.to_string().len() <= ANSWER_BYTES);
                        let row = row_at(&alone);
                        prop_assert_eq!(row.as_object().unwrap().len(), 1, "only the field asked for");
                        text.push_str(row["text"].as_str().unwrap());
                    }
                    prop_assert_eq!(text, whole);
                } else {
                    let length = |note: &Value| note["text"].as_str().unwrap().len();
                    prop_assert!(length(&part) > length(&row["note"]));
                }
            }
            let also = page["also"].as_array().into_iter().flatten();
            cursors.extend(
                std::iter::once(page)
                    .chain(also)
                    .filter_map(|page| page["next_cursor"].as_str())
                    .map(|next| Some(next.to_owned())),
            );
        }
        let mut all = BTreeMap::new();
        let data = json!({"rows": rows, "more": more});
        for list in ["rows", "more"] {
            collect(&mut all, &data, list, true);
        }
        prop_assert_eq!(seen, all);
    }
}
