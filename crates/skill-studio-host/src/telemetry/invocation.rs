//! Timings at the CLI, MCP and child-process boundaries.
use std::future::{poll_fn, Future};
use std::path::Path;
use std::time::Instant;

use super::{outcome_tags, send_timing, CommandSpan, Hub, Surface, TraceParent, Trigger, PROCESS};
use sentry::{metrics, protocol::Unit};
use skill_studio_core::ErrorCode;

/// A timed CLI command, MCP tool call or child process from an opted-in surface.
pub struct Invocation {
    started: Instant,
    /// Enter this span while running synchronous work on behalf of the invocation.
    pub span: CommandSpan,
    surface: Surface,
}

impl Invocation {
    /// Start a user action under the current trace if this process has consent.
    pub fn start() -> Option<Self> {
        Self::with_parent(Trigger::User, CommandSpan::current())
    }

    /// Time an automatic check. Missing tools, offline calls and expired sign-ins
    /// contribute to its failure rate without creating a new issue.
    pub fn background_check<T, E>(
        name: &'static str,
        work: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let Some(timing) = Self::with_parent(Trigger::Background, None) else {
            return work();
        };
        let result = timing.span.enter(work);
        timing.finish("background.check", name, result.is_ok(), None);
        result
    }

    fn with_parent(trigger: Trigger, parent: Option<CommandSpan>) -> Option<Self> {
        let (surface, consent) = PROCESS.get()?;
        if !consent.enabled() {
            return None;
        }
        let parent = parent.map(|span| TraceParent {
            trace_id: span.trace_id,
            span_id: span.span_id,
            sampled: Some(span.sampled),
        });
        Some(Self {
            started: Instant::now(),
            span: CommandSpan::start(trigger, parent),
            surface: *surface,
        })
    }

    /// Enter on each poll. Other requests can run on this thread between polls.
    pub async fn run<F: Future>(&self, future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        poll_fn(|cx| self.span.enter(|| future.as_mut().poll(cx))).await
    }

    /// Only registered names and codes may leave the process. `failure` is why a
    /// call that is not `ok` failed, when the answer said.
    pub fn finish(&self, op: &'static str, name: &str, ok: bool, failure: Option<ErrorCode>) {
        let Some(client) = Hub::current().client() else {
            return;
        };
        let elapsed = self.started.elapsed();
        let tags = outcome_tags(self.surface, ok, failure.map(ErrorCode::as_str));
        self.span.enter(|| {
            if op == "mcp.tool" {
                sentry::logger_info!(surface = "mcp", tool = name, ok = ok, "MCP tool finished");
            }
            metrics::distribution(
                "skill_studio.invocation.duration",
                elapsed.as_secs_f64() * 1000.0,
            )
            .unit(Unit::Millisecond)
            .attribute("operation", op)
            .attribute("name", name.to_owned())
            .attribute("surface", self.surface.as_str())
            .attribute("outcome", if ok { "ok" } else { "error" })
            .capture();
            if !ok {
                metrics::counter("skill_studio.invocation.failures", 1)
                    .attribute("operation", op)
                    .attribute("name", name.to_owned())
                    .attribute("surface", self.surface.as_str())
                    .capture();
            }
        });
        send_timing(&client, name, op, self.span, elapsed, tags, None);
    }

    /// Measure the encoded response without retaining any of its contents.
    pub fn answer_bytes(&self, tool: &str, bytes: u64) {
        self.span.enter(|| {
            metrics::distribution("skill_studio.mcp.answer_bytes", bytes as f64)
                .unit(Unit::Byte)
                .attribute("tool", tool.to_owned())
                .attribute("surface", "mcp")
                .capture();
        });
    }
}

/// Dropping on any early return records a failed spawn, wait, timeout or nonzero exit.
pub struct ProcessTiming {
    timing: Option<(Invocation, &'static str)>,
    /// Set after a successful exit. Every earlier return counts as a failure.
    pub succeeded: bool,
}

impl ProcessTiming {
    /// Time a supported executable, keeping only its fixed tool or package label.
    pub fn start(program: &Path, args: &[String]) -> Self {
        Self::with_parent(program, args, None)
    }

    pub(crate) fn with_parent(
        program: &Path,
        args: &[String],
        parent: Option<CommandSpan>,
    ) -> Self {
        let parent = CommandSpan::current().or(parent);
        let label = match program.file_name().and_then(|name| name.to_str()) {
            Some("git") => Some("git"),
            Some("gh") => Some("gh"),
            Some("node") if crate::own_skills_cli::is_own_skills_cli(args) => Some("node.skills"),
            Some("npx") => Some(
                if args
                    .iter()
                    .any(|arg| arg == "@sentry/dotagents" || arg.starts_with("@sentry/dotagents@"))
                    || matches!(args, [offline, no, prefix, bin, ..]
                        if offline == "--offline" && no == "--no" && (prefix == "--" || prefix.starts_with("--prefix=")) && bin == "dotagents")
                {
                    "npx.dotagents"
                } else if args
                    .iter()
                    .any(|arg| arg == "skills" || arg.starts_with("skills@"))
                {
                    "npx.skills"
                } else {
                    "npx"
                },
            ),
            _ => None,
        };
        Self {
            timing: label.and_then(|name| {
                let mut invocation = Invocation::with_parent(Trigger::User, parent)?;
                // Only an enclosing operation can decide to sample a child process.
                invocation.span.sampled &= parent.is_some();
                Some((invocation, name))
            }),
            succeeded: false,
        }
    }
}

impl Drop for ProcessTiming {
    fn drop(&mut self) {
        if let Some((invocation, name)) = &self.timing {
            invocation.finish("process.run", name, self.succeeded, None);
        }
    }
}
