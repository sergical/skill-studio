// ============================================================================
// Skills Module - skill_doctor
// Unit 5.3: a thin adapter over `skill_studio_core::ops::doctor`, the op that
// runs all six lifecycle invariants (`docs/flows.md`)
// over the whole scope rather than one skill at a time the way
// `ops::fix_skill`'s per-skill checks do. `run_doctor` is called from
// `skill_refresh::init`'s startup sweep, which runs once after the first
// scan on the refresh loop's own background thread (`std::thread::spawn` in
// `skill_refresh::init`, not the UI thread) and has no caller to return to,
// so it emits [`DOCTOR_EVENT`] instead of returning a report.
// ============================================================================

use skill_studio_core::dto::{DoctorReport, DoctorRequest};
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::{self, Operation};
use skill_studio_core::ports::{OpContext, Runtime};

/// Event emitted on the main window once the startup doctor pass finishes
/// (see `skill_refresh::run_startup_doctor_pass`), carrying the pass's
/// [`DoctorReport`].
pub const DOCTOR_EVENT: &str = "skills://doctor";

/// The shared body: build a correlation id, run `ops::doctor`, and unwrap
/// its envelope the way every other desktop command does.
pub(crate) fn run_doctor(rt: &Runtime) -> Result<DoctorReport, crate::timing_log::CommandError> {
    let rt = &super::core_runtime::for_read_only_command(rt.clone());
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::doctor(
        rt,
        &ctx,
        &DoctorRequest {
            skip_requirements: true,
        },
    );
    super::core_runtime::finish_core_command(Operation::Doctor, rt, &ctx, result)
}
