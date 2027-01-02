//! The root span of one desktop command or one background refresh step.
//!
//! [`super::record_command`] sends it as the `command.<name>` transaction, and
//! every core op transaction [`super::SentryTelemetry::record`] sends while it
//! is entered joins its trace as a child. The sampling decision lives on the
//! span, so a dropped root also drops every op under it.

use std::cell::Cell;

use sentry::protocol::{SpanId, TraceId};

/// A refresh step that runs on its own every few seconds. Recording each one
/// would bury the commands people actually ran.
pub const BACKGROUND_SAMPLE_RATE: f64 = 0.1;

/// A command that a click or a key press started.
pub const USER_SAMPLE_RATE: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// What started a root span, which sets its sample rate.
pub enum Trigger {
    /// A command the webview sent.
    User,
    /// A refresh step the app ran on its own.
    Background,
}

impl Trigger {
    /// The share of new traces this trigger keeps.
    pub fn sample_rate(self) -> f64 {
        match self {
            Trigger::User => USER_SAMPLE_RATE,
            Trigger::Background => BACKGROUND_SAMPLE_RATE,
        }
    }
}

/// The caller's span, read from a `sentry-trace` header
/// (`<32 hex trace id>-<16 hex span id>[-<0|1>]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceParent {
    /// The trace the caller is in.
    pub trace_id: TraceId,
    /// The caller's own span, which becomes the root's parent.
    pub span_id: SpanId,
    /// The caller's sampling decision, when the header carries one.
    pub sampled: Option<bool>,
}

impl TraceParent {
    /// `None` for anything but the exact header shape.
    pub fn from_sentry_trace(header: &str) -> Option<Self> {
        let mut parts = header.trim().split('-');
        let trace_id = parts.next()?.parse().ok()?;
        let span_id = parts.next()?.parse().ok()?;
        let sampled = match parts.next() {
            None => None,
            Some("1") => Some(true),
            Some("0") => Some(false),
            Some(_) => return None,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            trace_id,
            span_id,
            sampled,
        })
    }
}

/// One root span: its ids, its parent, and whether it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpan {
    /// Shared by the root and every op transaction under it.
    pub trace_id: TraceId,
    /// The root's own span id, the parent of each op transaction.
    pub span_id: SpanId,
    /// The webview span that sent the command, if any.
    pub parent_span_id: Option<SpanId>,
    /// `false` drops the root and every op under it.
    pub sampled: bool,
    /// The command has answered already, so it cannot report a failure of this work.
    pub answered: bool,
}

thread_local! {
    static CURRENT: Cell<Option<CommandSpan>> = const { Cell::new(None) };
}

impl CommandSpan {
    /// Continues `parent`'s trace and keeps its sampling decision when there
    /// is one, so a trace is never cut in half. Otherwise starts a new trace
    /// and samples it at `trigger`'s rate.
    pub fn start(trigger: Trigger, parent: Option<TraceParent>) -> Self {
        let trace_id = parent.map_or_else(TraceId::default, |parent| parent.trace_id);
        let sampled = parent
            .and_then(|parent| parent.sampled)
            .unwrap_or_else(|| sampled_at(trace_id, trigger.sample_rate()));
        Self {
            trace_id,
            span_id: SpanId::default(),
            parent_span_id: parent.map(|parent| parent.span_id),
            sampled,
            answered: false,
        }
    }

    /// The span entered on this thread, if any.
    pub fn current() -> Option<Self> {
        CURRENT.with(Cell::get)
    }

    /// Capture the calling thread's trace for work scheduled on another thread.
    pub fn bind_current<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
        let parent = Self::current();
        move || match parent {
            Some(span) => span.enter(work),
            None => work(),
        }
    }

    /// As [`Self::bind_current`], for work the command starts and does not wait for. Its core
    /// operations report their own failures.
    pub fn bind_current_answered<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
        let parent = Self::current();
        move || match parent {
            Some(span) => Self {
                answered: true,
                ..span
            }
            .enter(work),
            None => work(),
        }
    }

    /// Runs `f` with `self` as this thread's current span, and puts the
    /// previous span back afterwards, also when `f` panics.
    pub fn enter<T>(self, f: impl FnOnce() -> T) -> T {
        struct Restore(Option<CommandSpan>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.with(|current| current.set(self.0));
            }
        }
        let _restore = Restore(CURRENT.with(|current| current.replace(Some(self))));
        f()
    }
}

/// The same trace id always gets the same answer, so every process that
/// sees a trace agrees on it, and a test can compute the expected answer.
pub fn sampled_at(trace_id: TraceId, rate: f64) -> bool {
    if rate >= 1.0 {
        return true;
    }
    let hex = trace_id.to_string();
    let Ok(head) = u64::from_str_radix(&hex[..16], 16) else {
        return false;
    };
    (head as f64) < rate * (u64::MAX as f64)
}
