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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::core_runtime::{
        build_runtime_write_at_with_search_dirs, process_path_search_dirs,
    };

    /// Proves `run_doctor` reaches `ops::doctor` through the real desktop
    /// adapter stack (`build_runtime_write_at`'s host ports, not the core
    /// crate's own fake `Ports`), the same way `skill_fix.rs`'s
    /// `fix_skill_on_invalid_yaml_...` test proves `fix_skill`'s wiring
    /// rather than re-testing `ops::fix_skill` itself. A registry `copies`
    /// entry with no folder on disk (invariant 2) is the cheapest fixture
    /// that needs nothing from the filesystem watcher or a harness install.
    #[test]
    fn run_doctor_finds_a_registry_entry_with_no_folder_through_the_desktop_adapter_or_names_the_missed_invariant(
    ) {
        let home = tempfile::tempdir().expect("temp home");
        let universal_root = home.path().join(".agents/skills");
        std::fs::create_dir_all(&universal_root).expect("universal root");
        let registry_path = home.path().join(".agents/skill-studio.json");
        let stale_path = universal_root.join("stale-copy");
        std::fs::write(
            &registry_path,
            format!(
                r#"{{"copies":{{"stale-copy":{{"name":"stale-copy","path":{:?},"scope":"global","destination":"universal"}}}}}}"#,
                stale_path.display()
            ),
        )
        .expect("write registry");

        // The process's own PATH, not a real login-shell probe: `run_doctor`
        // here never spawns `npx`, so it doesn't need to pay for (or risk
        // hanging on) a real `$SHELL -lic` spawn.
        let rt = build_runtime_write_at_with_search_dirs(
            home.path(),
            &home.path().join(".skill-studio"),
            process_path_search_dirs(),
        )
        .expect("desktop runtime");
        let report = run_doctor(&rt).expect("run_doctor");

        assert!(
            report.violations.iter().any(|v| v.invariant
                == skill_studio_core::doctor::DoctorInvariant::RegistryEntryHasFolder),
            "run_doctor missed the stale registry entry through the desktop adapter: {:?}",
            report.violations
        );
    }
    #[test]
    fn desktop_doctor_warns_for_external_links_and_errors_for_broken_links_or_reports_a_healthy_scope(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("SKILL.md"),
            "---\nname: dev-skill\ndescription: fixture\n---\n",
        )
        .unwrap();
        let link = home.join(".claude/skills/dev-skill");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let scope = skill_studio_core::RuntimeScope::fixture(&home);
        let ports = skill_studio_host::default_ports(
            dir.path().join("leases"),
            std::sync::Arc::new(skill_studio_core::harness::HarnessCatalog::builtin()),
        );
        let rt = Runtime::new(&scope, ports).unwrap();
        for expected in [
            skill_studio_core::dto::Severity::Warning,
            skill_studio_core::dto::Severity::Error,
        ] {
            let report = run_doctor(&rt).unwrap();
            let links: Vec<_> = report
                .violations
                .iter()
                .filter(|row| {
                    row.invariant == skill_studio_core::doctor::DoctorInvariant::LinkResolvesInRoot
                })
                .collect();
            assert_eq!(links.len(), 1, "{report:?}");
            assert_eq!(links[0].severity, expected);
            assert!(std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
            std::fs::remove_file(outside.join("SKILL.md")).ok();
            std::fs::remove_dir(&outside).ok();
        }
    }
}
