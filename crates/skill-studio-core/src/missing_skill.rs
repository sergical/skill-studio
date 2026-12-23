//! The error for a skill name that no installed skill has.

use std::cell::OnceCell;

use crate::dto::{Inventory, ScanRequest};
use crate::ports::{OpContext, Runtime};
use crate::CoreError;

/// The error for a skill that a scan for `name` only did not find. The names
/// to compare with take one full scan. Works with or without a lease held.
pub fn missing_skill(rt: &Runtime, ctx: &OpContext, name: &str) -> CoreError {
    EverySkill::default().missing(rt, ctx, name)
}

/// [`missing_skill`] for a request that can name several missing skills: they
/// share one full scan, taken for the first of them.
#[derive(Default)]
pub(crate) struct EverySkill(OnceCell<Inventory>);

impl EverySkill {
    pub(crate) fn missing(&self, rt: &Runtime, ctx: &OpContext, name: &str) -> CoreError {
        if let Some(every) = self.0.get() {
            return every.missing_skill(name);
        }
        match crate::ops::scan_inner(rt, ctx, &ScanRequest::default()) {
            Ok(every) => self.0.get_or_init(|| every).missing_skill(name),
            Err(error) => error,
        }
    }
}
