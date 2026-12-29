//! Property test for refreshes that read only `OpenCode`'s newest rows: after
//! each thing a user does, the counted uses must equal those of a reader that
//! scans the whole tables by `time_updated`.

use proptest::prelude::*;
use rusqlite::{params, Connection};

use super::*;

#[derive(Debug, Clone)]
enum Step {
    Use { session: usize },
    Fork { session: usize },
    Delete { session: usize },
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0usize..8).prop_map(|session| Step::Use { session }),
        2 => (0usize..8).prop_map(|session| Step::Fork { session }),
        2 => (0usize..8).prop_map(|session| Step::Delete { session }),
    ]
}

const SCHEMA: &str = "
    CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
        time_created INTEGER, time_updated INTEGER, data TEXT);
    CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT,
        time_created INTEGER, time_updated INTEGER, data TEXT, PRIMARY KEY (message_id, ordinal));";

/// Ends the call the step before left running, then applies `step` the way
/// `OpenCode` writes it. `n` makes new IDs unique.
fn apply(
    conn: &Connection,
    sessions: &mut Vec<String>,
    step: &Step,
    declined: bool,
    n: usize,
    now: i64,
) {
    let end = "UPDATE session_part SET data = replace(data, 'running', ?1), time_updated = ?2
               WHERE data LIKE '%running%'";
    let status = if declined { "error" } else { "completed" };
    conn.execute(end, params![status, now]).unwrap();
    let pick = |session: &usize| sessions.get(session % sessions.len().max(1)).cloned();
    match step {
        Step::Use { session } => {
            let id = pick(session).unwrap_or_else(|| {
                sessions.push(format!("s{n}"));
                format!("s{n}")
            });
            let message = "INSERT INTO session_message VALUES (?1, ?2, 'assistant', ?3, ?3, '{}')";
            conn.execute(message, params![format!("m{n}"), id, now])
                .unwrap();
            let tool = r#"{"type":"tool","name":"skill","state":{"status":"running","input":{"id":"deploy"}}}"#;
            let part = "INSERT INTO session_part VALUES (?1, ?2, 0, 'tool', ?3, ?3, ?4)";
            conn.execute(part, params![format!("m{n}"), id, now, tool])
                .unwrap();
        }
        Step::Fork { session } => {
            let Some(id) = pick(session) else { return };
            let fork = format!("s{n}");
            for copy in [
                "INSERT INTO session_message SELECT ?1 || id, ?1, type, time_created, time_updated, data
                 FROM session_message WHERE session_id = ?2 ORDER BY rowid",
                "INSERT INTO session_part SELECT ?1 || message_id, ?1, ordinal, type, time_created,
                 time_updated, data FROM session_part WHERE session_id = ?2 ORDER BY rowid",
            ] {
                conn.execute(copy, [&fork, &id]).unwrap();
            }
            sessions.push(fork);
        }
        Step::Delete { session } => {
            let Some(id) = pick(session) else { return };
            for table in ["session_message", "session_part"] {
                let delete = format!("DELETE FROM {table} WHERE session_id = ?1");
                conn.execute(&delete, [&id]).unwrap();
            }
            sessions.retain(|kept| *kept != id);
        }
    }
}

proptest! {
    #[test]
    fn reading_only_the_newest_rows_counts_the_same_uses_as_a_whole_scan(
        steps in proptest::collection::vec((step(), 0i64..200_000, any::<bool>()), 1..20),
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("opencode.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch("PRAGMA synchronous = OFF").unwrap();
        let (mut newest, mut whole) = (IndexedDatabase::default(), IndexedDatabase::default());
        let (mut sessions, mut now) = (Vec::new(), 1_800_000_000_000);
        for (n, (step, wait, declined)) in steps.iter().enumerate() {
            now += wait;
            apply(&conn, &mut sessions, step, *declined, n, now);
            prop_assert!(opencode::read_database(&path, &mut newest));
            // Without the rowid and count marks the reader scans every row.
            whole.watermarks.retain(|mark, _| !mark.contains('.'));
            prop_assert!(opencode::read_database(&path, &mut whole));
            prop_assert_eq!(&newest.rows, &whole.rows, "after step {}: {:?}", n, step);
        }
    }
}
