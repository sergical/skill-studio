//! A local problem report contains only stable fields from a result envelope.
use crate::ops::{ensure_dir_all_locked, Operation, Outcome};
use crate::ports::{acquire_exclusive, confine};
use crate::{CoreError, ErrorCode, OpContext, Runtime};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The failed call's identifiers. Messages, path names and tool output are not copied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProblemReportRequest {
    /// Correlation id from the failed operation's result.
    pub correlation_id: String,
    /// Copy the operation string from the result, if present.
    #[schemars(with = "Option<String>")]
    pub operation: Option<Operation>,
    /// Copy the error code string from the result, if present.
    #[schemars(with = "Option<String>")]
    pub error_code: Option<ErrorCode>,
}

/// Where to find the saved report.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProblemReport {
    /// Local report file. The user chooses whether to share it.
    #[schemars(extend("x-untrusted" = true))]
    pub path: PathBuf,
}
impl Outcome for ProblemReport {}

/// Save a scrubbed local report for a previous call.
pub fn report_problem(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ProblemReportRequest,
) -> Result<ProblemReport, CoreError> {
    rt.run(Operation::ReportProblem, ctx, || {
        let id = ulid::Ulid::from_string(&req.correlation_id).map_err(|_| {
            CoreError::new(
                ErrorCode::InvalidRequest,
                "Use the correlation_id from the failed result.",
            )
        })?;
        let fs = rt.ports.fs.as_ref();
        let guard = acquire_exclusive(rt.ports.leases.as_ref(), &rt.scope)?;
        ctx.checkpoint()?;
        let dir = rt.scope.home.canonical.join(".agents/skill-studio-reports");
        ensure_dir_all_locked(rt, &guard, fs, &dir)?;
        let path = dir.join(format!("{}.json", rt.ports.ids.next_event_id().0));
        let scoped = confine(&rt.scope, fs, &path)?;
        let report = serde_json::json!({
            "correlation_id": id.to_string(),
            "operation": req.operation,
            "error_code": req.error_code,
            "version": env!("CARGO_PKG_VERSION")
        });
        fs.write_atomic(&guard, &scoped, format!("{report:#}\n").as_bytes())
            .map_err(|e| CoreError::io(&path, e))?;
        Ok(ProblemReport { path })
    })
}
