//! Command health rollup: folds `timing.jsonl` rows (unit 0.1) into one
//! [`crate::dto::CommandHealth`] per command name.
//!
//! The fold is pure over rows passed in - no file IO here, matching the
//! core's ports-only IO rule. The CLI's reader parses the log's JSON lines into
//! [`TimingRow`] before calling [`health_rollup`].
//!
//! Percentiles use nearest-rank: for a sorted-ascending list of `n`
//! durations and a quantile `q`, the pth value where `p = ceil(q * n)`,
//! 1-indexed and clamped to `[1, n]`. `p50` of `[10, 20, 30, 40]` is
//! `sorted[ceil(0.5 * 4) - 1] = sorted[1] = 20`; `p95` of the same list is
//! `sorted[ceil(0.95 * 4) - 1] = sorted[3] = 40`. Tests hand-compute against
//! this formula, so a different interpolation (e.g. linear) will fail them.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::dto::CommandHealth;

/// How one recorded command call finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The command returned successfully.
    Ok,
    /// The command returned an error.
    Error,
}

/// One `timing.jsonl` row, parsed. Mirrors the desktop's `TimingRecord`
/// (`apps/desktop/src-tauri/src/timing_log.rs`) minus the fields the rollup
/// never reads (`steps`, `thread`).
#[derive(Debug, Clone, PartialEq)]
pub struct TimingRow {
    /// When the command ran.
    pub ts: DateTime<Utc>,
    /// The command name, as recorded in `timing.jsonl`.
    pub command: String,
    /// Elapsed milliseconds for the call.
    pub elapsed_ms: u64,
    /// Whether the call succeeded.
    pub outcome: Outcome,
    /// The error's first line, capped at 120 chars, when `outcome` is
    /// [`Outcome::Error`].
    pub error: Option<String>,
}

/// The pth value of a sorted-ascending `[u64]`, nearest-rank (see the module
/// doc comment). `sorted` must already be sorted ascending; `sorted.is_empty()`
/// returns `0`, which never happens in practice since callers only invoke
/// this on a non-empty per-command group.
fn nearest_rank(sorted: &[u64], quantile: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (quantile * sorted.len() as f64).ceil() as usize;
    let index = rank.clamp(1, sorted.len()) - 1;
    sorted[index]
}

/// Folds `rows` within `window` of `now` into one [`CommandHealth`] per
/// command name, sorted by command name. A row exactly `window` old is kept
/// (the window is inclusive); a row from the future (a clock skew) is kept
/// too - the rollup only ever excludes rows *older* than the window.
pub fn health_rollup(
    rows: &[TimingRow],
    now: DateTime<Utc>,
    window: Duration,
) -> Vec<CommandHealth> {
    let window = chrono::Duration::from_std(window).unwrap_or(chrono::Duration::zero());
    let cutoff = now - window;

    let mut by_command: BTreeMap<&str, Vec<&TimingRow>> = BTreeMap::new();
    for row in rows {
        if row.ts >= cutoff {
            by_command
                .entry(row.command.as_str())
                .or_default()
                .push(row);
        }
    }

    by_command
        .into_iter()
        .map(|(command, group)| {
            let count = group.len() as u64;
            let failures = group.iter().filter(|r| r.outcome == Outcome::Error).count() as u64;
            let last_error = group
                .iter()
                .filter(|r| r.outcome == Outcome::Error)
                .max_by_key(|r| r.ts)
                .and_then(|r| r.error.clone());

            let mut durations: Vec<u64> = group.iter().map(|r| r.elapsed_ms).collect();
            durations.sort_unstable();

            CommandHealth {
                command: command.to_string(),
                count,
                failures,
                p50_ms: nearest_rank(&durations, 0.50),
                p95_ms: nearest_rank(&durations, 0.95),
                last_error,
            }
        })
        .collect()
}

/// Drops rows older than `retain` from `now`; a row exactly `retain` old is
/// kept, matching [`health_rollup`]'s inclusive window.
pub fn trim_rows(rows: Vec<TimingRow>, now: DateTime<Utc>, retain: Duration) -> Vec<TimingRow> {
    let retain = chrono::Duration::from_std(retain).unwrap_or(chrono::Duration::zero());
    let cutoff = now - retain;
    rows.into_iter().filter(|row| row.ts >= cutoff).collect()
}
