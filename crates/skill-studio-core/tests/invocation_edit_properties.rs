// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Property tests for the invocation setting ("who can start this skill"),
//! which edits files the user wrote. For any SKILL.md header in block YAML
//! (key order, comments, block descriptions, nested keys with the same name,
//! LF or CRLF) and any Codex `openai.yaml`:
//! - the edited file reads back as the policy the user picked;
//! - setting the same policy again changes no byte, so it records no second
//!   change, and neither does setting the policy already in force (#907);
//! - only the lines that hold the setting change; the rest stay as they were,
//!   in order, and a CRLF file stays CRLF;
//! - the exact files before the edits are among those Skill Studio compares
//!   with the source, so a changed setting never reads as a local edit (#1047).

use std::fmt::Write as _;

use proptest::prelude::*;
use skill_studio_core::frontmatter::{invocation_policy, parse_frontmatter, InvocationPolicy};
use skill_studio_core::invocation::{
    before_invocation_edit, rewrite_codex_yaml, rewrite_invocation_frontmatter,
};

const SETTING_KEYS: [&str; 4] = [
    "disable-model-invocation",
    "user-invocable",
    "opencode/autoinvoke",
    "allow_implicit_invocation",
];

fn policy() -> impl Strategy<Value = InvocationPolicy> {
    prop::sample::select(vec![
        InvocationPolicy::Both,
        InvocationPolicy::UserOnly,
        InvocationPolicy::ModelOnly,
    ])
}

fn flag() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["true", "false", "true  # keep", "false # keep"])
}

fn description() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "description: Reviews code.",
        "description: \"Say: hi # not a comment\"",
        "description: |\n  First line.\n\n  user-invocable: false\n  # not a comment",
        "description: >-\n  Folded text\n  over two lines.",
        "description: Plain text\n  that continues # note",
    ])
}

/// Header blocks a user may already have, one entry per top-level key.
fn header() -> impl Strategy<Value = String> {
    (
        description(),
        prop::option::of(flag()),
        prop::option::of(flag()),
        prop::option::of((
            prop::option::of(prop::sample::select(vec!["true", "false", "0", "1"])),
            any::<bool>(),
        )),
        prop::sample::subsequence(
            vec![
                "license: MIT",
                "# written by hand",
                "allowed-tools: Read, Bash(git *)",
                "x-note: é 中文 🎉",
                "",
            ],
            0..=5,
        ),
    )
        .prop_flat_map(|(description, manual, typed, metadata, extra)| {
            let mut blocks = vec!["name: demo".to_string(), description.to_string()];
            blocks.extend(manual.map(|v| format!("disable-model-invocation: {v}")));
            blocks.extend(typed.map(|v| format!("\"user-invocable\": {v}")));
            if let Some((auto, same_name)) = metadata {
                let mut block = "metadata:\n    owner: me".to_string();
                if same_name {
                    block.push_str("\n    disable-model-invocation: true");
                }
                if let Some(auto) = auto {
                    write!(block, "\n    opencode/autoinvoke: {auto} # mine").unwrap();
                }
                blocks.push(block);
            }
            blocks.extend(extra.into_iter().map(str::to_string));
            Just(blocks).prop_shuffle()
        })
        .prop_map(|blocks| blocks.join("\n"))
}

fn codex_yaml() -> impl Strategy<Value = String> {
    (
        prop::option::of(prop::option::of(flag())),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(policy, other_policy, interface_first, final_newline)| {
            let mut blocks = Vec::new();
            if let Some(implicit) = policy {
                let mut block = String::from("policy: # Codex");
                if other_policy || implicit.is_none() {
                    block.push_str("\n  products: [chatgpt]");
                }
                if let Some(value) = implicit {
                    write!(block, "\n  allow_implicit_invocation: {value}").unwrap();
                }
                blocks.push(block);
            }
            let interface = "interface:\n  display_name: \"Demo\" # shown";
            blocks.insert(
                if interface_first { 0 } else { blocks.len() },
                interface.into(),
            );
            let mut text = blocks.join("\n\n");
            if final_newline {
                text.push('\n');
            }
            text
        })
}

/// What Codex reads from the file: it may start a skill unless told not to.
fn codex_may_start_it(yaml: &str) -> bool {
    if yaml.trim().is_empty() {
        return true;
    }
    let read: serde_json::Value = skill_studio_core::yaml::from_str(yaml).unwrap();
    read["policy"]["allow_implicit_invocation"]
        .as_bool()
        .unwrap_or(true)
}

fn with_eol(text: &str, crlf: bool) -> String {
    if crlf {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

/// The lines that hold no invocation setting, in order. Lines the edit may add
/// (`policy:` for a file without one) hold no user text.
fn user_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| !SETTING_KEYS.iter().any(|key| line.contains(key)))
        .filter(|line| *line != "policy:")
        .collect()
}

fn has_one_line_ending(text: &str, crlf: bool) -> bool {
    let expected = if crlf { text.matches('\n').count() } else { 0 };
    text.matches("\r\n").count() == expected
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn setting_who_can_start_a_skill_reads_back_repeats_as_no_change_and_keeps_every_other_line(
        header in header(),
        body in "(\n|# Title\n|---\n|disable-model-invocation: x\n|text é\n){0,4}",
        crlf in any::<bool>(),
        first in policy(),
        then in policy(),
    ) {
        let original = with_eol(&format!("---\n{header}\n---\n{body}"), crlf);
        let mut text = original.clone();
        for wanted in [first, then] {
            let edited = rewrite_invocation_frontmatter(&text, wanted)
                .map_err(|error| TestCaseError::fail(format!("{error}\n{text}")))?;
            let parsed = parse_frontmatter(&edited);
            prop_assert_eq!(invocation_policy(parsed.as_frontmatter()).0, wanted, "{}", edited);
            prop_assert_eq!(
                &rewrite_invocation_frontmatter(&edited, wanted).unwrap(),
                &edited,
                "a repeat changed the file"
            );
            text = edited;
        }
        let tail = with_eol(&format!("\n---\n{body}"), crlf);
        prop_assert!(text.ends_with(&tail), "the body changed: {:?}", text);
        prop_assert_eq!(user_lines(&text), user_lines(&original));
        prop_assert!(has_one_line_ending(&text, crlf), "mixed line endings: {:?}", text);
    }

    #[test]
    fn setting_codex_invocation_reads_back_repeats_as_no_change_and_keeps_every_other_line(
        yaml in prop_oneof![1 => Just(String::new()), 6 => codex_yaml()],
        crlf in any::<bool>(),
        first in any::<bool>(),
        then in any::<bool>(),
    ) {
        let original = with_eol(&yaml, crlf);
        let mut text = original.clone();
        for manual in [first, then] {
            let edited = rewrite_codex_yaml(&text, manual)
                .map_err(|error| TestCaseError::fail(format!("{error}\n{text}")))?;
            if codex_may_start_it(&text) != manual {
                prop_assert_eq!(&edited, &text, "setting the current value changed the file");
            }
            prop_assert_eq!(codex_may_start_it(&edited), !manual, "{}", edited);
            prop_assert_eq!(
                &rewrite_codex_yaml(&edited, manual).unwrap(),
                &edited,
                "a repeat changed the file"
            );
            text = edited;
        }
        prop_assert_eq!(user_lines(&text), user_lines(&original));
    }
}

proptest! {
    // Each case tries every guess at the old files.
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn the_exact_files_before_the_edits_are_among_the_ones_compared_with_the_source(
        header in header(),
        codex in prop::option::of(codex_yaml()),
        crlf in any::<bool>(),
        first in policy(),
        then in policy(),
    ) {
        let skill_md = with_eol(&format!("---\n{header}\n---\nBody.\n"), crlf);
        let codex = codex.map(|yaml| with_eol(&yaml, crlf));
        let mut now = (skill_md.clone(), codex.clone().unwrap_or_default());
        for wanted in [first, then] {
            now = (
                rewrite_invocation_frontmatter(&now.0, wanted).unwrap(),
                rewrite_codex_yaml(&now.1, wanted == InvocationPolicy::UserOnly).unwrap(),
            );
        }
        let codex_now = Some(now.1.as_str()).filter(|text| !text.is_empty());
        let before = before_invocation_edit(&now.0, codex_now);
        prop_assert!(
            before.iter().any(|b| b.skill_md == skill_md && b.codex_yaml == codex),
            "{:?} {:?} not found from {:?}", skill_md, codex, now
        );
    }
}

/// Flow: a person adds a comment at the setting that Skill Studio wrote, or
/// changes only the `OpenCode` key by hand. Expectation: no guess at the old
/// files leaves that out, so it counts as an edit. Failure means an update
/// replaces something the person wrote.
#[test]
fn what_a_person_wrote_at_the_setting_is_never_left_out() {
    let source = "---\nname: a\ndescription: b\n---\n";
    let skill_md = rewrite_invocation_frontmatter(source, InvocationPolicy::UserOnly).unwrap();
    let codex = rewrite_codex_yaml("", true).unwrap();
    let is_source = |skill_md: &str, codex: &str| {
        before_invocation_edit(skill_md, Some(codex))
            .iter()
            .any(|before| before.skill_md == source && before.codex_yaml.is_none())
    };
    assert!(is_source(&skill_md, &codex));
    let commented = skill_md.replace("invocation: true", "invocation: true # mine");
    assert!(!is_source(&commented, &codex));
    for commented in [
        codex.replace("policy:\n", "policy:\n  # mine\n"),
        codex.replace("policy:", "policy: # mine"),
        codex.replace("invocation: false", "invocation: false # mine"),
    ] {
        assert!(!is_source(&skill_md, &commented), "{commented}");
    }

    let by_hand = "---\nname: a\nmetadata:\n  opencode/autoinvoke: false\n---\n";
    let before = before_invocation_edit(by_hand, None);
    assert!(before.iter().all(|b| b.skill_md == by_hand), "{before:?}");
}
