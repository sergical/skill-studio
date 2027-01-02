//! Classifies command errors without retaining their text.

use std::io;

use skill_studio_core::error::ErrorCode;
use skill_studio_core::ports::{OpIoCause, OpOutcome};

/// A fixed code for a failed command or operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandFailure {
    /// The shared error vocabulary used by core operations.
    Core(ErrorCode),
    /// All available process or system file descriptors are in use.
    TooManyOpenFiles,
    /// The OS refused access.
    PermissionDenied,
    /// A file or resource was missing.
    NotFound,
    /// An I/O operation timed out.
    TimedOut,
    /// An I/O failure outside the known kinds.
    OtherIo,
    /// A legacy command returned an unclassified string.
    Unknown,
}

impl CommandFailure {
    fn from_io_cause(cause: OpIoCause) -> Self {
        if cause.raw_os_error.is_some_and(is_file_limit) {
            return Self::TooManyOpenFiles;
        }
        match cause.kind {
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::TimedOut => Self::TimedOut,
            _ => Self::OtherIo,
        }
    }

    /// Classifies a legacy string using its last well-formed OS error number.
    pub fn from_legacy(error: &str) -> Self {
        let errno = error
            .rmatch_indices("(os error ")
            .find_map(|(offset, prefix)| {
                let (number, _) = error[offset + prefix.len()..].split_once(')')?;
                number.parse::<i32>().ok()
            });
        errno.map_or(Self::Unknown, |errno| {
            Self::from_io_cause(OpIoCause::from(&io::Error::from_raw_os_error(errno)))
        })
    }

    /// Keeps the core code, specializing I/O when an OS cause survived.
    pub fn from_core(code: ErrorCode, cause: Option<&io::Error>, message: &str) -> Self {
        if code == ErrorCode::Io {
            let failure = cause.map_or_else(
                || Self::from_legacy(message),
                |error| Self::from_io_cause(OpIoCause::from(error)),
            );
            if !matches!(failure, Self::Unknown) {
                return failure;
            }
        }
        Self::Core(code)
    }

    /// Classifies a shared operation failure from its code and typed I/O cause.
    pub(super) fn from_op_outcome(outcome: &OpOutcome) -> Option<Self> {
        match *outcome {
            OpOutcome::Ok => None,
            OpOutcome::Err {
                code: ErrorCode::Io,
                io_cause: Some(cause),
            } => Some(Self::from_io_cause(cause)),
            OpOutcome::Err { code, .. } => Some(Self::Core(code)),
        }
    }

    /// Stable text suitable for a Sentry tag.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Core(code) => code.as_str(),
            Self::TooManyOpenFiles => "too_many_open_files",
            Self::PermissionDenied => "permission_denied",
            Self::NotFound => "not_found",
            Self::TimedOut => "timed_out",
            Self::OtherIo => "other_io",
            Self::Unknown => "unknown",
        }
    }

    pub(super) fn span_status(self) -> sentry::protocol::SpanStatus {
        use sentry::protocol::SpanStatus;
        match self {
            Self::Core(
                ErrorCode::InvalidRequest | ErrorCode::InvalidScope | ErrorCode::AmbiguousTarget,
            ) => SpanStatus::InvalidArgument,
            Self::Core(ErrorCode::Unsupported) => SpanStatus::Unimplemented,
            Self::Core(
                ErrorCode::BackupExpired | ErrorCode::AlreadyReverted | ErrorCode::RecoveryPending,
            ) => SpanStatus::FailedPrecondition,
            Self::Core(
                ErrorCode::ScopeBusy
                | ErrorCode::StaleProposal
                | ErrorCode::DriftConflict
                | ErrorCode::OwnershipChanged,
            ) => SpanStatus::Aborted,
            Self::Core(ErrorCode::Cancelled) => SpanStatus::Cancelled,
            Self::Core(ErrorCode::Incomplete | ErrorCode::RegistryUnreachable) => {
                SpanStatus::Unavailable
            }
            Self::Core(ErrorCode::Io | ErrorCode::ExecutionFailed | ErrorCode::Internal)
            | Self::OtherIo => SpanStatus::InternalError,
            Self::PermissionDenied | Self::Core(ErrorCode::ReportedSource) => {
                SpanStatus::PermissionDenied
            }
            Self::TooManyOpenFiles => SpanStatus::ResourceExhausted,
            Self::NotFound | Self::Core(ErrorCode::NotFound) => SpanStatus::NotFound,
            Self::TimedOut => SpanStatus::DeadlineExceeded,
            Self::Unknown => SpanStatus::UnknownError,
        }
    }

    /// Only unexpected failures open an issue. Expected refusals stay in traces.
    pub(super) fn opens_issue(self) -> bool {
        match self {
            Self::Core(code) => match code {
                ErrorCode::InvalidRequest
                | ErrorCode::NotFound
                | ErrorCode::InvalidScope
                | ErrorCode::AmbiguousTarget
                | ErrorCode::Unsupported
                | ErrorCode::BackupExpired
                | ErrorCode::ScopeBusy
                | ErrorCode::StaleProposal
                | ErrorCode::DriftConflict
                | ErrorCode::OwnershipChanged
                | ErrorCode::AlreadyReverted
                | ErrorCode::ReportedSource
                | ErrorCode::RegistryUnreachable
                | ErrorCode::Cancelled => false,
                ErrorCode::Internal
                | ErrorCode::ExecutionFailed
                | ErrorCode::Io
                | ErrorCode::RecoveryPending
                | ErrorCode::Incomplete => true,
            },
            _ => true,
        }
    }
}

fn is_file_limit(errno: i32) -> bool {
    errno == rustix::io::Errno::MFILE.raw_os_error()
        || errno == rustix::io::Errno::NFILE.raw_os_error()
}
