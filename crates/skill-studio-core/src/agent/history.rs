//! The `history` read: the changes Skill Studio made between `since` and
//! `until` (default: the last 7 days), newest first, each with its undo
//! handle, and any interrupted change that blocks writes.
//!
//! Pages by position in the history, not by a snapshot of the list: `next`
//! is the last change shown, and the next page holds the changes older
//! than it. A change made between two pages does not stale the cursor or
//! repeat a row, and every page moves on.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::dto::{DriftState, RestoreCapability};
use crate::identity::EventId;

/// Default window of `history`, in days.
pub const HISTORY_DEFAULT_DAYS: i64 = 7;
/// Most changes one page reads from the history.
pub const HISTORY_PAGE_ROWS: usize = 100;

/// Input of `history`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryRequest {
    /// RFC 3339 or date. Default 7 days ago. Use 1970-01-01 for all history.
    pub since: Option<String>,
    /// End, not included. Default now.
    pub until: Option<String>,
    /// Only changes to this skill.
    pub skill: Option<String>,
    /// Compare touched files with their recorded state before Undo.
    pub check_drift: bool,
    /// Changes to return, at most 100. Without it, changes until the
    /// answer is 4 KB (32 KB with `detail: "full"`).
    pub limit: Option<usize>,
    /// Continue with the `next` of the last `page`: the changes older than
    /// the last one shown.
    pub cursor: Option<String>,
    /// `full` adds event IDs, restore status and paths (32 KB).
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
    /// Whether files changed since this event. Only checked on request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift: Option<DriftState>,
    /// Position and drift lookup key, even for a compact row without Undo.
    #[serde(skip)]
    #[schemars(skip)]
    pub cursor: String,
    /// Full detail identifies even changes that cannot be undone.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub id: Option<EventId>,
    /// Whether Undo is available and, if not, why.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub restore: Option<RestoreCapability>,
    /// Scope as recorded in the history.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub scope: Option<String>,
    /// Full path of the project for project-scoped changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub project_path: Option<PathBuf>,
    /// Relative backup directory when bytes were saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub backup_dir: Option<String>,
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

/// Fit the newest changes to the byte budget. The caller applies the row
/// limit and sets `more` if older changes remain in the requested window.
pub fn build_history(
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
    changes: Vec<HistoryChange>,
    more: bool,
    interrupted: Vec<InterruptedChange>,
    request: &HistoryRequest,
    notes: Vec<String>,
) -> HistoryAnswer {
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
                next: last.cursor.clone(),
            });
        }
    }
    answer
}
