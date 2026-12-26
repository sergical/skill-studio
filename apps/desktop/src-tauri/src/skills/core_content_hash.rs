// ============================================================================
// Skills Module - core_content_hash
// Thin desktop wrapper over `skill_studio_core::ops::skill_content_hash`,
// the recompute-the-live-hash-outside-a-scan entry point mutation guards
// (such as `skill_lifecycle`) call before writing over an existing deployment.
// Owns the mapping from `CoreError` to the plain `String` those callers expect.
// ============================================================================

use std::path::Path;

use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::skill_content_hash;
use skill_studio_core::ports::OpContext;

/// A missing/unreadable SKILL.md is the only failure mode a synchronous,
/// uncancellable call can hit - core reports it as `ErrorCode::Io`, but
/// this wrapper's callers expect this exact message, not core's own
/// wire-formatted one.
fn missing_skill_md_message(skill_dir: &Path) -> String {
    format!("Could not read {}/SKILL.md", skill_dir.display())
}

/// Recomputes the bounded strong folder hash for `skill_dir`, outside of a
/// scan. Matches `skill_studio_core::ops::skill_content_hash` exactly; this
/// only adds the uncancellable `OpContext` and the desktop's error string.
pub fn live_skill_content_hash(skill_dir: &Path) -> Result<String, String> {
    let fs = skill_studio_host::RealFs::new();
    let ctx = OpContext::uncancellable(CorrelationId("desktop-content-hash".into()));
    skill_content_hash(&fs, &ctx, skill_dir).map_err(|_| missing_skill_md_message(skill_dir))
}
