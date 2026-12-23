//! The error for a skill name that no installed skill has.

use crate::dto::ScanRequest;
use crate::ports::{OpContext, Runtime};
use crate::CoreError;

/// The error for a skill that a scan for `name` only did not find. The names
/// to compare with take one full scan. Works with or without a lease held.
pub fn missing_skill(rt: &Runtime, ctx: &OpContext, name: &str) -> CoreError {
    match crate::ops::scan_inner(rt, ctx, &ScanRequest::default()) {
        Ok(every) => every.missing_skill(name),
        Err(error) => error,
    }
}
