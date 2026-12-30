//! `status`: what needs the user. It reads this Mac only, so it is fast and
//! works offline; `outdated` asks GitHub about updates.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Serialize;
use skill_studio_core::dto::{Completeness, ScanRequest};
use skill_studio_core::ops::{self, OpStatus, Operation, Outcome};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::timing::{op_timing, step};
use skill_studio_core::CoreError;

use crate::usage_report::{SkillUsage, UsageFilter, DEFAULT_USAGE_DAYS};

/// Counts that match `diagnose` and `usage`, from one scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct StatusReport {
    /// Skills checked.
    pub skills: usize,
    /// Skills with a script that hides the code it runs.
    #[schemars(extend("x-untrusted" = true))]
    pub may_be_malicious: Vec<String>,
    /// Skills agents cannot load, those with the most problems first.
    #[schemars(extend("x-untrusted" = true))]
    pub broken: Vec<String>,
    /// How many skills load, but have something to check.
    pub to_look_at: usize,
    /// The days `used` and `unused` count over.
    pub window_days: u32,
    /// Skills used in the window.
    pub used: usize,
    /// Skills no agent used in the window. A lead, not advice to park:
    /// `usage --compare` gives that.
    pub unused: usize,
    /// Some skill folders or settings files could not be read; `diagnose` names them.
    pub unread_folders: bool,
    /// Some history could not be read; `usage` names it.
    pub unread_history: bool,
}

impl StatusReport {
    /// Some counts may be too low.
    #[must_use]
    pub fn partial(&self) -> bool {
        self.unread_folders || self.unread_history
    }
}

impl Outcome for StatusReport {
    fn status(&self) -> OpStatus {
        if self.partial() {
            OpStatus::Partial
        } else {
            OpStatus::Ok
        }
    }
}

/// Scans once and counts what `diagnose` and `usage` would report.
/// `projects` limits uses to those projects, as `usage --project` does.
pub fn status_report(
    rt: &Runtime,
    ctx: &OpContext,
    projects: &[PathBuf],
    cache: Option<&Path>,
) -> Result<StatusReport, CoreError> {
    rt.run(Operation::Status, ctx, || {
        let clock = rt.ports.clock.as_ref();
        let start = clock.monotonic();
        let diagnosis = ops::diagnose(rt, ctx, &ScanRequest::default())?;
        let diagnose_step = step(clock, "diagnose", start);
        let history_start = clock.monotonic();
        let usage = SkillUsage::open(cache).report_for_runtime(
            rt,
            &diagnosis.inventory,
            DEFAULT_USAGE_DAYS,
            clock.now(),
            &UsageFilter {
                projects: projects.to_vec(),
                ..UsageFilter::default()
            },
        );
        let history_step = step(clock, "history_refresh_and_tally", history_start);
        ctx.record_timing(op_timing(
            clock,
            "status",
            start,
            vec![diagnose_step, history_step],
        ));
        let found = diagnosis.skills_by_problem();
        let unread_folders = diagnosis.inventory.completeness == Completeness::Partial;
        let names = |skills: Vec<&str>| skills.into_iter().map(str::to_owned).collect();
        Ok(StatusReport {
            skills: diagnosis.checked().len(),
            may_be_malicious: names(found.malicious.iter().map(|s| s.0).collect()),
            broken: names(found.all_broken()),
            to_look_at: found.to_look_at.len(),
            window_days: DEFAULT_USAGE_DAYS,
            used: usage.rows.iter().filter(|row| row.recent_uses > 0).count(),
            unused: usage.unused.len(),
            unread_folders,
            // `usage` adds one observation about the folders.
            unread_history: usage.observations.len() > usize::from(unread_folders),
        })
    })
}
