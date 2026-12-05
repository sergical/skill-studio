//! The `history` read: the changes Skill Studio made between `since` and
//! `until` (default: the last 7 days), newest first, each with its undo
//! handle, and any interrupted change that blocks writes.
//!
//! Pages by position in the history, not by a snapshot of the list: `next`
//! is the last change shown, and the next page holds the changes older
//! than it. A change made between two pages does not stale the cursor or
//! repeat a row, and every page moves on.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};

/// Default window of `history`, in days.
pub const HISTORY_DEFAULT_DAYS: i64 = 7;
/// Most changes one page reads from the history.
pub const HISTORY_PAGE_ROWS: usize = 100;

/// Input of `history`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryRequest {
    /// Start, RFC 3339 or a date. Default 7 days ago.
    pub since: Option<String>,
    /// End, not included. Default now.
    pub until: Option<String>,
    /// Only changes to this skill.
    pub skill: Option<String>,
    /// Changes to return, at most 100. Without it, changes until the
    /// answer is 4 KB (32 KB with `detail: "full"`).
    pub limit: Option<usize>,
    /// Continue with the `next` of the last `page`: the changes older than
    /// the last one shown.
    pub cursor: Option<String>,
    /// `full` raises the size limit from 4 KB to 32 KB.
    pub detail: AnswerDetail,
}

/// The `history` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryAnswer {
    /// Start of the window, RFC 3339.
    pub since: DateTime<Utc>,
    /// End of the window, when one was given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
    /// The changes, newest first.
    pub changes: Vec<HistoryChange>,
    /// Interrupted changes. While one is listed, every write fails with
    /// `recovery_pending`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interrupted: Vec<InterruptedChange>,
    /// Present when older changes in the window remain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<HistoryPage>,
    /// Some of the history could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for HistoryAnswer {
    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// Where the next page starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryPage {
    /// Changes in this answer.
    pub returned: usize,
    /// Pass as `cursor` for the older changes.
    pub next: String,
}

/// One change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryChange {
    /// When it happened.
    pub at: DateTime<Utc>,
    /// What it was (`park`, `remove`, `install`, ...).
    #[schemars(extend("x-untrusted" = true))]
    pub kind: String,
    /// The skill.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// The agent it was for, when it was for one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// `global` or `project:<name>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: Option<String>,
    /// `pending`, `failed` or `interrupted`; absent when it finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Pass to `undo` to reverse it; absent when it cannot be undone.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub undo: Option<String>,
    /// The history id, for the cursor. Not shown.
    #[serde(skip)]
    #[schemars(skip)]
    pub id: String,
}

/// A change that stopped half done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InterruptedChange {
    /// The recovery plan id.
    pub id: String,
    /// The write it belongs to.
    #[schemars(extend("x-untrusted" = true))]
    pub change: String,
    /// When it began.
    pub at: DateTime<Utc>,
    /// Paths it may have left half done.
    pub paths: usize,
}

/// Room kept for `untrusted`, `page` and `notes` when fitting rows.
const RESERVE_BYTES: usize = 384;

/// Builds the `history` answer: the changes that fit `detail`'s size and
/// `limit`, newest first, and a `page` when more remain. `more` says the
/// history holds older changes in the window past `changes`.
pub fn build_history(
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
    changes: Vec<HistoryChange>,
    more: bool,
    interrupted: Vec<InterruptedChange>,
    request: &HistoryRequest,
    notes: Vec<String>,
) -> HistoryAnswer {
    let limit = request
        .limit
        .unwrap_or(HISTORY_PAGE_ROWS)
        .min(HISTORY_PAGE_ROWS);
    let mut answer = HistoryAnswer {
        since,
        until,
        changes: Vec::new(),
        interrupted,
        page: None,
        partial: !notes.is_empty(),
        notes,
    };
    let budget = request.detail.budget_bytes().saturating_sub(RESERVE_BYTES);
    let mut size = serde_json::to_string(&answer).map_or(0, |text| text.len());
    let total = changes.len();
    for change in changes {
        if answer.changes.len() >= limit {
            break;
        }
        let row = serde_json::to_string(&change).map_or(0, |text| text.len()) + 1;
        if size + row > budget && !answer.changes.is_empty() {
            break;
        }
        size += row;
        answer.changes.push(change);
    }
    if more || answer.changes.len() < total {
        if let Some(last) = answer.changes.last() {
            answer.page = Some(HistoryPage {
                returned: answer.changes.len(),
                next: last.id.clone(),
            });
        }
    }
    answer
}
