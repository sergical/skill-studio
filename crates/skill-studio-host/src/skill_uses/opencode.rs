//! Reads `OpenCode`'s `session_message` / `session_part` (v2) and `part` (v1) into an
//! [`IndexedDatabase`], re-querying only the rows added or changed since the
//! last read. See `discovery.rs`'s module doc for why the database is opened
//! the way it is.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use rusqlite::Connection;
use skill_studio_core::skill_uses::{
    parse_opencode_message, parse_opencode_part, OpenCodeMessageRow, OpenCodePartRow,
};

use crate::opencode_db::{open_opencode_database, table_exists};
use crate::skill_uses::IndexedDatabase;

/// Rows can commit with a `time_updated` a little behind a row that was
/// written moments earlier (out-of-order commit), so the next refresh
/// re-queries slightly before the last watermark rather than exactly at it.
const WATERMARK_SLACK_MS: i64 = 60_000;

/// How many of the newest rows a refresh checks for changes. `OpenCode` adds
/// a message or tool row when it starts and updates that row until it ends,
/// so only recent rows change. A row can wait on a permission prompt while
/// other sessions add rows, which is why this is well above one session's
/// step. `time_updated` has no index: without this limit every refresh reads
/// the whole table.
const RECHECKED_ROWS: i64 = 2_000;

/// Re-reads `path` into `entry`: `true` and `entry` updated on success,
/// `false` and `entry` unchanged on any open, query, or row-shape failure
/// (the new state is built on a clone and only swapped in once every table
/// finishes cleanly, so a mid-read failure never leaves `entry` half
/// updated).
pub(crate) fn read_database(path: &Path, entry: &mut IndexedDatabase) -> bool {
    let Some(conn) = open_opencode_database(path) else {
        return false;
    };
    let mut next = entry.clone();
    let read = (|| -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        if table_exists(&tx, "session_message")? {
            read_session_message_table(&tx, &mut next)?;
        }
        if table_exists(&tx, "part")? {
            read_part_table(&tx, &mut next)?;
        }
        Ok(())
    })();
    match read {
        Ok(()) => {
            *entry = next;
            true
        }
        Err(_) => false,
    }
}

/// Moves `table`'s marks to its current end and returns the SQL condition for
/// the rows added or changed since the old marks, each column prefixed with
/// `alias`. `None` means read every row: there are no old marks, or the
/// highest rowid fell because the newest rows were deleted or the database
/// was replaced.
fn advance_marks(
    conn: &Connection,
    entry: &mut IndexedDatabase,
    table: &str,
    alias: &str,
) -> rusqlite::Result<Option<String>> {
    let max_sql = format!("SELECT COALESCE(MAX(rowid), 0) FROM {table}");
    let new_rowid: i64 = conn.query_row(&max_sql, [], |row| row.get(0))?;
    let time_sql = format!("SELECT COALESCE(MAX(time_updated), 0) FROM {table} WHERE rowid > ?1");
    let new_time: i64 =
        conn.query_row(&time_sql, [new_rowid - RECHECKED_ROWS], |row| row.get(0))?;

    let old_rowid = entry.watermarks.insert(table.to_string(), new_rowid);
    let old_time = entry
        .watermarks
        .insert(format!("{table}.time_updated"), new_time);
    let (Some(old_rowid), Some(old_time)) = (old_rowid, old_time) else {
        return Ok(None);
    };
    if new_rowid < old_rowid {
        return Ok(None);
    }
    let first = old_rowid - RECHECKED_ROWS;
    let since = old_time.saturating_sub(WATERMARK_SLACK_MS);
    Ok(Some(format!(
        "{alias}rowid > {first} AND ({alias}rowid > {old_rowid} OR {alias}time_updated >= {since})"
    )))
}

/// Drops every cached row keyed to `table` (`"<table>:<id>"`), before a full read.
fn clear_cached_rows(entry: &mut IndexedDatabase, table: &str) {
    let prefix = format!("{table}:");
    entry.rows.retain(|key, _| !key.starts_with(&prefix));
}

/// Removes every cached key of `table` that wasn't in `returned_ids` this
/// pass and whose row no longer exists (checked by primary-key lookup, only
/// for the keys this pass didn't already confirm are still present).
fn prune_missing_rows(
    conn: &Connection,
    entry: &mut IndexedDatabase,
    table: &str,
    returned_ids: &BTreeSet<String>,
) -> rusqlite::Result<()> {
    let prefix = format!("{table}:");
    let stale: Vec<String> = entry
        .rows
        .keys()
        .filter(|key| key.starts_with(&prefix))
        .filter(|key| !returned_ids.contains(&key[prefix.len()..]))
        .cloned()
        .collect();
    let lookup_sql = format!("SELECT 1 FROM {table} WHERE id = ?1");
    let mut lookup = conn.prepare(&lookup_sql)?;
    for key in stale {
        let id = &key[prefix.len()..];
        let still_present = lookup.exists([id])?;
        if !still_present {
            entry.rows.remove(&key);
        }
    }
    Ok(())
}

/// Reads a `session_message` row's non-id columns (`m.session_id, m.type,
/// m.time_created, m.data, <directory>`, in that order). Pulled out of the
/// row loop so a bad value in any one of them (a NULL `time_created`, a BLOB
/// `data`, ...) fails just this call, and the row can be skipped without
/// failing the whole read.
fn read_message_columns(
    row: &rusqlite::Row,
) -> rusqlite::Result<(String, String, i64, String, Option<String>)> {
    Ok((
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn read_session_message_table(
    conn: &Connection,
    entry: &mut IndexedDatabase,
) -> rusqlite::Result<()> {
    let split = table_exists(conn, "session_part")?;
    let messages = advance_marks(conn, entry, "session_message", "m.")?;
    let parts = if split {
        advance_marks(conn, entry, "session_part", "")?
    } else {
        Some(String::new())
    };
    let (messages, parts) = if let (Some(messages), Some(parts)) = (messages, parts) {
        (messages, parts)
    } else {
        clear_cached_rows(entry, "session_message");
        ("TRUE".to_string(), "TRUE".to_string())
    };

    let has_v2 = table_exists(conn, "session_v2")?;
    let has_v1 = table_exists(conn, "session")?;
    let directory_expr = match (has_v2, has_v1) {
        (true, true) => "COALESCE(v2.directory, s.directory)",
        (true, false) => "v2.directory",
        (false, true) => "s.directory",
        (false, false) => "NULL",
    };
    // Newer v2 builds move the tool items out of the assistant's content array.
    // Reassemble the whole message when any of its tools changes. Keeping the
    // message ID as the cache key also counts a migrated message only once.
    let data = if split {
        r#"COALESCE((
            SELECT json_object('content', json_group_array(json(p.data)))
            FROM session_part p
            WHERE p.message_id = m.id AND p.type = 'tool'
              AND (instr(p.data, '"skill"') OR instr(p.data, 'SKILL.md'))
              AND json_valid(p.data)
            HAVING COUNT(*) > 0
        ), m.data)"#
    } else {
        "m.data"
    };
    let mut sql = format!(
        "SELECT m.id, m.session_id, m.type, m.time_created, {data}, {directory_expr} \
         FROM session_message m"
    );
    if has_v2 {
        sql.push_str(" LEFT JOIN session_v2 v2 ON v2.id = m.session_id");
    }
    if has_v1 {
        sql.push_str(" LEFT JOIN session s ON s.id = m.session_id");
    }
    let _ = write!(
        sql,
        " WHERE {messages} AND (m.type = 'skill' OR (m.type = 'assistant' AND \
         (m.data LIKE '%\"name\":\"skill\"%' OR m.data LIKE '%SKILL.md%')))",
    );
    if split {
        let _ = write!(
            sql,
            r#" OR (m.type = 'assistant' AND m.id IN (
                SELECT message_id FROM session_part
                WHERE {parts} AND type = 'tool'
                  AND (instr(data, '"skill"') OR instr(data, 'SKILL.md'))
            ))"#,
        );
    }

    let mut statement = conn.prepare(&sql)?;
    let mut returned_ids: BTreeSet<String> = BTreeSet::new();
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(id) = row.get::<_, String>(0) else {
            continue;
        };
        // Recorded before the other columns are even attempted, so a row
        // that fails below is still known to exist and `prune_missing_rows`
        // doesn't waste a lookup on it.
        returned_ids.insert(id.clone());
        let Ok((session_id, kind, time_created, data, directory)) = read_message_columns(row)
        else {
            continue;
        };

        let key = format!("session_message:{id}");
        let uses = parse_opencode_message(&OpenCodeMessageRow {
            session_id: &session_id,
            kind: &kind,
            time_created,
            data: &data,
            directory: directory.as_deref(),
        });
        if uses.is_empty() {
            entry.rows.remove(&key);
        } else {
            entry.rows.insert(key, uses);
        }
    }

    prune_missing_rows(conn, entry, "session_message", &returned_ids)?;
    Ok(())
}

/// Reads a `part` row's non-id columns (`p.session_id, p.time_created,
/// p.data, <directory>`, in that order). See `read_message_columns` for why
/// this is split out.
fn read_part_columns(
    row: &rusqlite::Row,
) -> rusqlite::Result<(String, i64, String, Option<String>)> {
    Ok((row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
}

fn read_part_table(conn: &Connection, entry: &mut IndexedDatabase) -> rusqlite::Result<()> {
    let changed = if let Some(changed) = advance_marks(conn, entry, "part", "p.")? {
        changed
    } else {
        clear_cached_rows(entry, "part");
        "TRUE".to_string()
    };

    let has_session = table_exists(conn, "session")?;
    let directory_expr = if has_session { "s.directory" } else { "NULL" };
    let mut sql =
        format!("SELECT p.id, p.session_id, p.time_created, p.data, {directory_expr} FROM part p");
    if has_session {
        sql.push_str(" LEFT JOIN session s ON s.id = p.session_id");
    }
    let _ = write!(
        sql,
        " WHERE {changed} AND (p.data LIKE '%\"tool\":\"skill\"%' OR \
         (p.data LIKE '%\"tool\":\"read\"%' AND p.data LIKE '%SKILL.md%'))",
    );

    let mut statement = conn.prepare(&sql)?;
    let mut returned_ids: BTreeSet<String> = BTreeSet::new();
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(id) = row.get::<_, String>(0) else {
            continue;
        };
        // Recorded before the other columns are even attempted, so a row
        // that fails below is still known to exist and `prune_missing_rows`
        // doesn't waste a lookup on it.
        returned_ids.insert(id.clone());
        let Ok((session_id, time_created, data, directory)) = read_part_columns(row) else {
            continue;
        };

        let key = format!("part:{id}");
        let uses = parse_opencode_part(&OpenCodePartRow {
            session_id: &session_id,
            time_created,
            data: &data,
            directory: directory.as_deref(),
        });
        if uses.is_empty() {
            entry.rows.remove(&key);
        } else {
            entry.rows.insert(key, uses);
        }
    }

    prune_missing_rows(conn, entry, "part", &returned_ids)?;
    Ok(())
}
