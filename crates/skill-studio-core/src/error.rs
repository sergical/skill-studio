//! Typed errors with stable string codes and fixed exit statuses.
//!
//! Adapters map a [`CoreError`] to a process exit status through
//! [`ErrorCode::exit_status`]. The mapping is pure and is tested by the
//! golden envelope snapshots.

use std::path::PathBuf;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::scope::ScopePathDisplay;

/// Stable error code.
///
/// Invariant: the serialized name (`snake_case`) and the exit status of a
/// variant never change once released. New variants may be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request itself is malformed (missing field, bad id syntax).
    InvalidRequest,
    /// The requested skill, deployment, pack or event does not exist.
    NotFound,
    /// The operation encountered inconsistent internal state.
    Internal,
    /// The scope cannot be used (missing home, override outside fixture mode).
    InvalidScope,
    /// A target id matched more than one deployment.
    AmbiguousTarget,
    /// The harness has no support for the requested mechanism.
    Unsupported,
    /// Retention has expired the backup needed to undo an event.
    BackupExpired,
    /// A child process or external tool failed.
    ExecutionFailed,
    /// A filesystem or store read or write failed.
    Io,
    /// Another process holds the lease and the wait budget ran out.
    ScopeBusy,
    /// The proposal fingerprint no longer matches the file on disk.
    StaleProposal,
    /// The live content drifted from the fingerprint recorded in history.
    DriftConflict,
    /// The owner of the deployment changed between preview and apply.
    OwnershipChanged,
    /// The event was already reverted by another restore.
    AlreadyReverted,
    /// An interrupted write is not recovered yet, so no new write ran.
    RecoveryPending,
    /// The operation finished but some roots could not be read in time.
    Incomplete,
    /// The caller cancelled the operation.
    Cancelled,
    /// The source is on the list of sources reported for malware, so nothing
    /// was installed.
    ReportedSource,
    /// `npx` could not download the tool it was asked to run, because npm
    /// could not connect to its registry. The tool did not start.
    RegistryUnreachable,
}

impl ErrorCode {
    /// Returns the process exit status for this code.
    ///
    /// `2` is a caller problem, `3` is a conflict the caller can retry,
    /// `4` is a partial result, `5` is an external tool failure, `70` is
    /// an internal error, `74` is an I/O failure and `130` is a cancellation.
    pub const fn exit_status(self) -> i32 {
        match self {
            ErrorCode::InvalidRequest
            | ErrorCode::InvalidScope
            | ErrorCode::AmbiguousTarget
            | ErrorCode::Unsupported
            | ErrorCode::BackupExpired
            | ErrorCode::ReportedSource
            | ErrorCode::NotFound => 2,
            ErrorCode::ExecutionFailed | ErrorCode::RegistryUnreachable => 5,
            ErrorCode::Internal => 70,
            ErrorCode::Io => 74,
            ErrorCode::ScopeBusy
            | ErrorCode::StaleProposal
            | ErrorCode::DriftConflict
            | ErrorCode::OwnershipChanged
            | ErrorCode::AlreadyReverted
            | ErrorCode::RecoveryPending => 3,
            ErrorCode::Incomplete => 4,
            ErrorCode::Cancelled => 130,
        }
    }

    /// Returns the stable string form used on the wire and in golden files.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidRequest => "invalid_request",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Internal => "internal",
            ErrorCode::InvalidScope => "invalid_scope",
            ErrorCode::AmbiguousTarget => "ambiguous_target",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::BackupExpired => "backup_expired",
            ErrorCode::ExecutionFailed => "execution_failed",
            ErrorCode::Io => "io",
            ErrorCode::ScopeBusy => "scope_busy",
            ErrorCode::StaleProposal => "stale_proposal",
            ErrorCode::DriftConflict => "drift_conflict",
            ErrorCode::OwnershipChanged => "ownership_changed",
            ErrorCode::AlreadyReverted => "already_reverted",
            ErrorCode::RecoveryPending => "recovery_pending",
            ErrorCode::Incomplete => "incomplete",
            ErrorCode::Cancelled => "cancelled",
            ErrorCode::ReportedSource => "reported_source",
            ErrorCode::RegistryUnreachable => "registry_unreachable",
        }
    }
}

/// Who holds a lease a [`ErrorCode::ScopeBusy`] error bounced off.
///
/// A [`LeaseProvider`](crate::ports::LeaseProvider) fills this in when it
/// finds the lease already held; a caller decides whether to retry or
/// surface the holder to a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LeaseBusy {
    /// Process id of the current holder.
    pub pid: u32,
    /// How long the holder has held the lease so far.
    pub age: Duration,
}

/// Error raised by a core operation.
///
/// Invariant: `message` is written for a person and never contains secrets.
/// `path` holds the absolute path that failed; [`CoreError::sanitized`]
/// rewrites it relative to the scope before it leaves the core.
#[derive(Debug, thiserror::Error)]
#[error("{code:?}: {}", self.text())]
pub struct CoreError {
    /// Details for operations that affect more than one item.
    batch: Option<Box<BatchErrorDetails>>,
    /// The reported drift check allows a retry with force.
    pub force_restorable: bool,
    /// Stable code.
    pub code: ErrorCode,
    /// Human-readable message.
    pub message: String,
    /// Path the error refers to, when there is one.
    pub path: Option<PathBuf>,
    /// Underlying I/O cause, kept for logs only.
    #[source]
    pub source: Option<std::io::Error>,
    /// Who holds the lease, set only on [`ErrorCode::ScopeBusy`].
    pub busy: Option<Box<LeaseBusy>>,
    /// Third-party text behind the error, such as child process stderr.
    pub detail: Option<String>,
    /// A call that would work instead, when Skill Studio knows one. Only
    /// schema 2 answers carry it; the schema 1 envelope leaves it out.
    /// Boxed, so every `Result<_, CoreError>` stays small.
    pub fix: Option<Box<FixCall>>,
}

#[derive(Debug, Clone, Default)]
struct BatchErrorDetails {
    some_items_changed: bool,
    completed_event_ids: Vec<crate::identity::EventId>,
    errors: Vec<ErrorEntry>,
}

/// A suggested tool call that fixes the call an error came from: the
/// `fix` of a schema 2 error answer (docs/spec-agent-surface.md, rule 7).
/// Offered only for problems Skill Studio can repair, such as a misspelled
/// skill name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "A suggested tool call.")]
pub struct FixCall {
    /// Tool to call, by its schema 2 name (`skills`, `skill`, `park`).
    pub tool: String,
    /// Arguments for that tool. They can quote names from disk.
    #[schemars(extend("x-untrusted" = true))]
    pub args: serde_json::Map<String, serde_json::Value>,
    /// Full deployment ids that matched an unresolved copy ref.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub matches: Option<Vec<crate::identity::DeploymentId>>,
}

impl FixCall {
    /// A call to `tool` with `args`, which must be a JSON object; anything
    /// else gives a call with no arguments.
    pub fn new(tool: impl Into<String>, args: serde_json::Value) -> Self {
        FixCall {
            tool: tool.into(),
            matches: None,
            args: match args {
                serde_json::Value::Object(args) => args,
                _ => serde_json::Map::new(),
            },
        }
    }
}

impl CoreError {
    /// The same error for each item of a batch that one failure ended, such
    /// as one `npx` call for several skills: every field but the I/O cause,
    /// which is not `Clone`.
    pub(crate) fn for_each_item(&self) -> CoreError {
        CoreError {
            code: self.code,
            message: self.message.clone(),
            path: self.path.clone(),
            source: None,
            batch: self.batch.clone(),
            force_restorable: self.force_restorable,
            busy: self.busy.clone(),
            detail: self.detail.clone(),
            fix: self.fix.clone(),
        }
    }

    /// Builds an error with a code and a message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        CoreError {
            code,
            message: message.into(),
            path: None,
            source: None,
            busy: None,
            batch: None,
            force_restorable: false,
            detail: None,
            fix: None,
        }
    }

    /// Restoring this edit with force backs up the current state before replacing it.
    pub fn restore_conflict(message: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorCode::DriftConflict, message);
        error.force_restorable = true;
        error
    }

    pub(crate) fn with_completed_events(mut self, ids: Vec<crate::identity::EventId>) -> Self {
        if !ids.is_empty() {
            self.batch
                .get_or_insert_with(Default::default)
                .completed_event_ids = ids;
        }
        self
    }

    /// Says whether other items of the batch this error ended did change. One
    /// operation's own failure never sets it: `completed_events` can name an
    /// event that only keeps an Undo backup.
    pub(crate) fn after_batch_changes(mut self, changed: bool) -> Self {
        if changed {
            self.batch
                .get_or_insert_with(Default::default)
                .some_items_changed = true;
        }
        self
    }

    /// True when a batch changed some items and failed on another.
    pub fn some_items_changed(&self) -> bool {
        self.batch
            .as_deref()
            .is_some_and(|details| details.some_items_changed)
    }

    /// The changes written before this error, oldest first.
    pub fn completed_events(&self) -> &[crate::identity::EventId] {
        self.batch
            .as_deref()
            .map_or(&[], |details| &details.completed_event_ids)
    }

    /// A requested Activity entry no longer exists in this scope.
    pub fn missing_event(id: &str) -> Self {
        Self::new(
            ErrorCode::NotFound,
            format!("No Activity event has id {id}"),
        )
    }

    pub(crate) fn with_batch_errors(mut self, errors: Vec<ErrorEntry>) -> Self {
        self.batch.get_or_insert_with(Default::default).errors = errors;
        self
    }

    pub(crate) fn into_entries(
        mut self,
        scope: &impl ScopePathDisplay,
    ) -> (Vec<ErrorEntry>, Vec<crate::identity::EventId>) {
        let details = self
            .batch
            .take()
            .map(|details| *details)
            .unwrap_or_default();
        let errors = if details.errors.is_empty() {
            vec![self.sanitized(scope)]
        } else {
            details.errors
        };
        (errors, details.completed_event_ids)
    }

    /// Attaches the call that would work instead.
    #[must_use]
    pub fn with_fix(mut self, fix: FixCall) -> Self {
        self.fix = Some(Box::new(fix));
        self
    }

    /// Attaches the path the error refers to.
    #[must_use]
    pub fn at(mut self, path: impl Into<PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Attaches the lease holder for a [`ErrorCode::ScopeBusy`] error.
    #[must_use]
    pub fn with_busy(mut self, busy: LeaseBusy) -> Self {
        self.busy = Some(Box::new(busy));
        self
    }

    /// Attaches third-party text, such as the stderr of the child process that failed.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// `message`, then `detail` when there is one: the text a person reads.
    pub fn text(&self) -> String {
        error_text(&self.message, self.detail.as_deref())
    }

    /// Wraps an I/O error under [`ErrorCode::Io`].
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        let path = path.into();
        CoreError {
            code: ErrorCode::Io,
            message: source.to_string(),
            path: Some(path),
            source: Some(source),
            busy: None,
            batch: None,
            force_restorable: false,
            detail: None,
            fix: None,
        }
    }

    /// Builds the wire form. Absolute paths under the scope home become
    /// `~/...`; paths outside the home stay absolute.
    pub fn sanitized(&self, scope: &impl ScopePathDisplay) -> ErrorEntry {
        ErrorEntry {
            code: self.code,
            message: self.message.clone(),
            path: self.path.as_deref().map(|path| scope.display_path(path)),
            busy: self.busy.as_deref().copied(),
            detail: self.detail.clone(),
        }
    }
}

fn error_text(message: &str, detail: Option<&str>) -> String {
    match detail {
        // A message that is whole sentences is followed by its detail, not
        // joined to it with a colon.
        Some(detail) if message.ends_with('.') => format!("{message} {detail}"),
        Some(detail) => format!("{message}: {detail}"),
        None => message.to_string(),
    }
}

/// Wire form of a [`CoreError`], as carried by the result envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorEntry {
    /// Current lease holder, when known. Its age is a duration in seconds and nanoseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<LeaseBusy>,
    /// Stable code.
    pub code: ErrorCode,
    /// Human-readable message. It can quote names and paths from disk.
    #[schemars(extend("x-untrusted" = true))]
    pub message: String,
    /// Display path relative to the scope home, when there is one.
    #[schemars(extend("x-untrusted" = true))]
    pub path: Option<String>,
    /// Third-party text behind the error, such as child process stderr.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub detail: Option<String>,
}

impl ErrorEntry {
    /// A local refusal with no process output or lease information.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            path: None,
            detail: None,
            busy: None,
        }
    }
}

impl std::fmt::Display for ErrorEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&error_text(&self.message, self.detail.as_deref()))?;
        if let Some(path) = &self.path {
            write!(f, " ({path})")?;
        }
        if let Some(holder) = self.busy {
            write!(
                f,
                " (PID {}, held for {}s)",
                holder.pid,
                holder.age.as_secs()
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_statuses_match_the_table() {
        assert_eq!(ErrorCode::InvalidRequest.exit_status(), 2);
        assert_eq!(ErrorCode::ScopeBusy.exit_status(), 3);
        assert_eq!(ErrorCode::ExecutionFailed.exit_status(), 5);
        assert_eq!(ErrorCode::Internal.exit_status(), 70);
        assert_eq!(ErrorCode::Io.exit_status(), 74);
        assert_eq!(ErrorCode::Incomplete.exit_status(), 4);
        assert_eq!(ErrorCode::Cancelled.exit_status(), 130);
    }

    /// Guards against `as_str()` and the `Serialize` impl drifting apart:
    /// telemetry tags carry `as_str()`, Sentry groups on it, and the CLI
    /// prints the serde name. An exhaustive match over every variant, so a
    /// new one fails to compile here until this test is updated too.
    #[test]
    fn as_str_equals_the_serde_json_string_for_every_variant() {
        let all = [
            ErrorCode::InvalidRequest,
            ErrorCode::NotFound,
            ErrorCode::Internal,
            ErrorCode::InvalidScope,
            ErrorCode::AmbiguousTarget,
            ErrorCode::Unsupported,
            ErrorCode::BackupExpired,
            ErrorCode::ExecutionFailed,
            ErrorCode::Io,
            ErrorCode::ScopeBusy,
            ErrorCode::StaleProposal,
            ErrorCode::DriftConflict,
            ErrorCode::OwnershipChanged,
            ErrorCode::AlreadyReverted,
            ErrorCode::RecoveryPending,
            ErrorCode::Incomplete,
            ErrorCode::Cancelled,
            ErrorCode::ReportedSource,
            ErrorCode::RegistryUnreachable,
        ];
        for code in all {
            let exhaustive_name = match code {
                ErrorCode::InvalidRequest => "invalid_request",
                ErrorCode::NotFound => "not_found",
                ErrorCode::Internal => "internal",
                ErrorCode::InvalidScope => "invalid_scope",
                ErrorCode::AmbiguousTarget => "ambiguous_target",
                ErrorCode::Unsupported => "unsupported",
                ErrorCode::BackupExpired => "backup_expired",
                ErrorCode::ExecutionFailed => "execution_failed",
                ErrorCode::Io => "io",
                ErrorCode::ScopeBusy => "scope_busy",
                ErrorCode::StaleProposal => "stale_proposal",
                ErrorCode::DriftConflict => "drift_conflict",
                ErrorCode::OwnershipChanged => "ownership_changed",
                ErrorCode::AlreadyReverted => "already_reverted",
                ErrorCode::RecoveryPending => "recovery_pending",
                ErrorCode::Incomplete => "incomplete",
                ErrorCode::Cancelled => "cancelled",
                ErrorCode::ReportedSource => "reported_source",
                ErrorCode::RegistryUnreachable => "registry_unreachable",
            };
            assert_eq!(code.as_str(), exhaustive_name);
            let json = serde_json::to_value(code).unwrap();
            assert_eq!(json, exhaustive_name);
        }
    }
}
