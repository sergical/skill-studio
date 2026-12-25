//! Property test for reading session files that agents still write to. Skill
//! Studio reads such a file in pieces: each refresh continues where the last
//! one stopped, and a read limit can end a refresh part way. Wherever the
//! pieces are cut (inside a line, inside a character, inside a damaged
//! record), the counted uses and the skipped-record counts must equal one
//! read of the finished file.

use std::fs;
use std::path::PathBuf;

use proptest::prelude::*;

use super::*;

#[derive(Debug, Clone, Copy)]
enum Agent {
    Claude,
    Codex,
    Pi,
}

#[derive(Debug, Clone)]
enum Line {
    /// The session header, which later lines depend on (Codex and pi).
    Header(u8),
    /// A typed or called skill; `record` repeats when a session is resumed.
    Use {
        skill: u8,
        minute: u8,
        record: u8,
    },
    /// A record that names a skill but was cut off or damaged.
    Damaged,
    InvalidUtf8,
    Chat(String),
}

fn line() -> impl Strategy<Value = Line> {
    prop_oneof![
        1 => (0u8..3).prop_map(Line::Header),
        5 => (0u8..3, 0u8..60, 0u8..4)
            .prop_map(|(skill, minute, record)| Line::Use { skill, minute, record }),
        1 => Just(Line::Damaged),
        1 => Just(Line::InvalidUtf8),
        2 => "[a-z é中🎉]{0,40}".prop_map(Line::Chat),
    ]
}

fn bytes(agent: Agent, line: &Line) -> Vec<u8> {
    let text = match line {
        Line::Header(id) => match agent {
            Agent::Claude => format!(r#"{{"type":"summary","sessionId":"s{id}"}}"#),
            Agent::Codex => {
                format!(r#"{{"type":"session_meta","payload":{{"id":"s{id}","cwd":"/src/{id}"}}}}"#)
            }
            Agent::Pi => format!(
                r#"{{"type":"session","id":"s{id}","cwd":"/src/{id}","timestamp":"2026-09-16T11:00:00Z"}}"#
            ),
        },
        Line::Use {
            skill,
            minute,
            record,
        } => {
            let at = format!("2026-09-16T12:{minute:02}:00Z");
            match agent {
                Agent::Claude => format!(
                    r#"{{"type":"assistant","uuid":"u{record}","sessionId":"s","timestamp":"{at}","cwd":"/src/é","message":{{"content":[{{"type":"tool_use","name":"Skill","input":{{"skill":"skill-{skill}"}}}}]}}}}"#
                ),
                Agent::Codex => format!(
                    r#"{{"type":"response_item","timestamp":"{at}","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"<skill>\n<name>skill-{skill}</name>\n<path>/u/é/SKILL.md</path>\n"}}]}}}}"#
                ),
                Agent::Pi => format!(
                    r#"{{"type":"message","id":"m{record}","timestamp":"{at}","message":{{"role":"user","content":[{{"type":"text","text":"<skill name=\"skill-{skill}\" location=\"/é/SKILL.md\">"}}]}}}}"#
                ),
            }
        }
        Line::Damaged => {
            r#"{"type":"assistant","message":{"content":[{"name":"Skill","text":"<skill SKILL.md"#
                .into()
        }
        Line::InvalidUtf8 => return b"\"Skill\" SKILL.md \xff\xfe\n".to_vec(),
        Line::Chat(text) => {
            serde_json::json!({"type": "user", "message": {"content": text}}).to_string()
        }
    };
    (text + "\n").into_bytes()
}

fn transcript(home: &Path, agent: Agent) -> PathBuf {
    let (dir, name) = match agent {
        Agent::Claude => (".claude/projects/-src", "s.jsonl"),
        Agent::Codex => (".codex/sessions/2026/09/16", "rollout-x.jsonl"),
        Agent::Pi => (".pi/agent/sessions/src", "s.jsonl"),
    };
    fs::create_dir_all(home.join(dir)).unwrap();
    home.join(dir).join(name)
}

fn result(index: &SkillInvocationIndex, path: &Path) -> (Vec<SkillInvocation>, LineGaps) {
    (
        index.all_uses().cloned().collect(),
        index
            .files
            .get(path)
            .map(|file| file.gaps)
            .unwrap_or_default(),
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn a_transcript_read_in_any_pieces_counts_the_same_uses_as_one_read_of_the_finished_file(
        agent in prop::sample::select(vec![Agent::Claude, Agent::Codex, Agent::Pi]),
        lines in prop::collection::vec(line(), 1..12),
        cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..6),
        read_limit in prop_oneof![Just(MAX_FILE_BYTES), 16u64..600],
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let path = transcript(tmp.path(), agent);
        let full: Vec<u8> = lines.iter().flat_map(|line| bytes(agent, line)).collect();
        let sources = DiscoverySources::default();

        let mut ends: Vec<usize> = cuts.iter().map(|cut| cut.index(full.len())).collect();
        ends.sort_unstable();
        ends.dedup();
        ends.push(full.len());
        let mut growing = SkillInvocationIndex::with_budgets(read_limit, MAX_RUN_BYTES);
        for end in ends {
            fs::write(&path, &full[..end]).unwrap();
            growing.refresh(tmp.path(), &sources);
        }
        // A read limit leaves work for later refreshes; each one must advance.
        for _ in 0..=full.len() {
            if growing.files.get(&path).is_some_and(|file| file.parsed_bytes == full.len() as u64) {
                break;
            }
            growing.refresh(tmp.path(), &sources);
        }

        let mut once = SkillInvocationIndex::default();
        once.refresh(tmp.path(), &sources);
        prop_assert_eq!(result(&growing, &path), result(&once, &path));
        let reads_all = once.files.get(&path).map(|file| file.parsed_bytes);
        prop_assert_eq!(reads_all, Some(full.len() as u64));
        prop_assert_eq!(growing.files.get(&path).map(|file| file.parsed_bytes), reads_all);
    }
}
