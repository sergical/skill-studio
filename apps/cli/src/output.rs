//! Printing: the `ResultEnvelope` as JSON, or a short human table.

use std::path::PathBuf;
use std::process::ExitCode;

use serde::Serialize;
use skill_studio_core::dto::{
    CommandHealth, ConflictReport, Diagnosis, DoctorReport, EventDto, FixApplied, FixSkillOutcome,
    FrontmatterRepairPreview, InstallHarnessResult, InstallOutcome, InstallPreferences, Inventory,
    ParkOutcome, RemoveOutcome, RepairOutcome, RestoreOutcome, ScanRequest, UnparkOutcome,
    UpdateAllOutcome, UpdateOutcome,
};
use skill_studio_core::harness::{Capabilities, HarnessReport};
use skill_studio_core::ops::{Outcome, ResultEnvelope};
use skill_studio_core::view::ViewRequest;
use std::collections::BTreeMap;

use crate::text::{Style, View};

/// The status a shell shows for a process that SIGPIPE ended: 128 + 13.
const CLOSED_PIPE_EXIT_STATUS: i32 = 141;

/// `EX_IOERR` from `sysexits.h`: any other failed write to stdout or stderr.
const WRITE_FAILED_EXIT_STATUS: i32 = 74;

/// Where the crate's `print!` family writes.
#[derive(Clone, Copy)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// Writes for the crate's `print!` family (see `main.rs`). When the reader
/// has closed the pipe, the process exits at once with
/// [`CLOSED_PIPE_EXIT_STATUS`], the way a Unix tool that SIGPIPE ends does,
/// and no panic or crash report happens. Any other write error (a full disk,
/// say) is not a bug in Skill Studio either: it exits with `EX_IOERR` after a
/// best-effort note on stderr.
pub fn print_to(stream: Stream, args: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let (result, name) = match stream {
        Stream::Stdout => (std::io::stdout().lock().write_fmt(args), "stdout"),
        Stream::Stderr => (std::io::stderr().lock().write_fmt(args), "stderr"),
    };
    match result {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
            std::process::exit(CLOSED_PIPE_EXIT_STATUS)
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "failed printing to {name}: {error}");
            std::process::exit(WRITE_FAILED_EXIT_STATUS)
        }
    }
}

/// Prints one envelope, with `view` applied, as a single JSON document with
/// a trailing newline, and returns its exit status. `timings` is kept only
/// for `--time`. The document is compact, so a golden diff or a scripted
/// caller sees exactly one line.
pub fn print_json<T: Serialize + Outcome>(
    envelope: &ResultEnvelope<T>,
    view: &ViewRequest,
    request: &impl Serialize,
    time: bool,
) -> i32 {
    // Every field on a `ResultEnvelope` is one of our own DTOs; the only way
    // serializing errs is a non-string map key or a NaN/infinite float,
    // neither of which this envelope ever holds. If it ever does, stdout must
    // stay empty rather than carry a document that is not a `ResultEnvelope`,
    // and the process must not exit as if the command succeeded: EX_SOFTWARE.
    match skill_studio_core::view::render(envelope, view, request, time) {
        Ok(rendered) => {
            println!("{}", rendered.json);
            rendered.exit_status
        }
        Err(err) => {
            eprintln!("failed to serialize the result envelope: {err}");
            std::process::exit(70);
        }
    }
}

pub(super) fn print_errors(envelope: &ResultEnvelope<impl Serialize>) {
    for warning in &envelope.warnings {
        eprintln!("warning: {warning}");
    }
    for error in &envelope.errors {
        eprintln!("{}: {error}", error.code.as_str());
    }
    if !envelope.errors.is_empty() {
        eprintln!("Correlation ID: {}", envelope.correlation_id.0);
    }
    if skill_studio_host::telemetry::feedback_offered()
        && envelope
            .errors
            .iter()
            .any(|error| matches!(error.code, skill_studio_core::ErrorCode::Internal))
    {
        eprintln!(
            "If this message doesn't tell you how to fix the call, report it with skill-studio feedback."
        );
    }
}

/// Prints a command's answer for a person: `text` builds it from the data.
pub(super) fn print_data<T: Serialize>(
    envelope: &ResultEnvelope<T>,
    limit: Option<usize>,
    text: impl FnOnce(&T, &View<'_>) -> String,
) {
    if let Some(data) = &envelope.data {
        let view = View {
            limit,
            home: &envelope.scope.home,
            style: Style::stdout(),
            partial: envelope.status == skill_studio_core::ops::OpStatus::Partial,
        };
        print!("{}", text(data, &view));
    }
}

/// Prints `capabilities`'s table: one line per harness, one per tool.
pub fn print_capabilities_table(envelope: &ResultEnvelope<Capabilities>) {
    let Some(caps) = &envelope.data else {
        return;
    };
    for report in &caps.harnesses {
        let observed = report
            .observed
            .as_ref()
            .map(|o| format!(", config_present={}", o.config_present))
            .unwrap_or_default();
        println!("{}{observed}", report.harness.as_str());
    }
    for tool in &caps.tools {
        let path = tool
            .path
            .as_ref()
            .map_or_else(|| "not found".into(), |p| p.display().to_string());
        println!("{}: {path}", tool.name);
    }
}

/// Prints `harnesses`'s table: one line per first-class harness, naming
/// detected state, version, install method, and the evidence behind each.
/// A fact the probe could not prove prints the literal word `Unknown`
/// rather than an empty field.
pub fn print_harnesses_table(envelope: &ResultEnvelope<HarnessReport>) {
    let Some(report) = &envelope.data else {
        return;
    };
    for row in &report.harnesses {
        let executable = row
            .executable
            .as_ref()
            .map_or_else(|| "not found".into(), |p| p.display().to_string());
        let version = row.version.value.as_deref().unwrap_or("Unknown");
        let install_method = row.install_method.value.as_deref().unwrap_or("Unknown");
        println!(
            "{}  [{:?}]  executable={executable}  version={version} ({})  install_method={install_method} ({})",
            row.display_name,
            row.state,
            row.version.evidence.source,
            row.install_method.evidence.source,
        );
    }
}

/// Prints `preview-repair`'s table: the proposal id, the reason, and a diff.
pub fn print_repair_preview_table(envelope: &ResultEnvelope<FrontmatterRepairPreview>) {
    let Some(preview) = &envelope.data else {
        return;
    };
    println!("proposal {}: {}", preview.proposal_id.0, preview.reason);
    println!("{}", preview.diff);
}

/// Prints `apply-repair`'s table: one line naming what happened.
pub fn print_repair_outcome_table(envelope: &ResultEnvelope<RepairOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    match outcome {
        RepairOutcome::Applied {
            event_id,
            deployment_id,
        } => println!(
            "applied to {} (event {})",
            deployment_id.as_str(),
            event_id.0
        ),
        RepairOutcome::AlreadyApplied { deployment_id } => {
            println!(
                "{} already had the proposed content",
                deployment_id.as_str()
            );
        }
    }
}

/// Prints `fix`'s table: one line per applied repair, then one line per
/// issue it could not repair, then one line per conflict it found (fix never
/// writes into a conflict; it only names both paths).
pub fn print_fix_outcome_table(envelope: &ResultEnvelope<FixSkillOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    for applied in &outcome.applied {
        let FixApplied::FrontmatterRepair {
            deployment_id,
            event_id,
        } = applied;
        println!("repaired {} (event {})", deployment_id.as_str(), event_id.0);
    }
    for issue in &outcome.unrepaired {
        println!(
            "could not repair {}: {}",
            issue.path.display(),
            issue.message
        );
    }
    for conflict in &outcome.conflicts {
        println!(
            "conflict: {} vs {} ({})",
            conflict.path_a.display(),
            conflict.path_b.display(),
            conflict.message
        );
    }
    if outcome.applied.is_empty() && outcome.unrepaired.is_empty() && outcome.conflicts.is_empty() {
        println!("{} had nothing to fix", outcome.skill.0);
    }
}

/// Prints `doctor` for a person; see [`crate::doctor_text`].
pub fn print_doctor_report_table(envelope: &ResultEnvelope<DoctorReport>) {
    if let Some(report) = &envelope.data {
        print!(
            "{}",
            crate::doctor_text::doctor_text(report, &envelope.scope.home)
        );
    }
}

/// Prints `install`'s table: what got installed, or the trust prompt.
pub fn print_install_outcome_table(envelope: &ResultEnvelope<InstallOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    match outcome {
        InstallOutcome::Installed {
            skill,
            deployment_path,
            harness_results,
            ..
        } => {
            println!("installed {} at {}", skill.0, deployment_path.display());
            for result in harness_results {
                println!("{}", install_harness_line(result));
            }
        }
        InstallOutcome::AlreadyInstalled {
            skill,
            deployment_path,
        } => println!(
            "{} is already installed at {}",
            skill.0,
            deployment_path.display()
        ),
        InstallOutcome::NeedsTrust { identity } => {
            println!("needs trust: {identity} (retry with --trust to confirm)");
        }
    }
}

/// One line per harness in `add`'s table, e.g. `linked pi at <path>`.
fn install_harness_line(result: &InstallHarnessResult) -> String {
    match result {
        InstallHarnessResult::ReadsShared { harness, path } => {
            format!("{} reads {}", harness.as_str(), path.display())
        }
        InstallHarnessResult::Linked { harness, path } => {
            format!("linked {} at {}", harness.as_str(), path.display())
        }
        InstallHarnessResult::Copied {
            harness,
            path,
            link_failed,
        } => {
            let why = if *link_failed {
                " (the link failed)"
            } else {
                ""
            };
            format!("copied {} to {}{why}", harness.as_str(), path.display())
        }
        InstallHarnessResult::Skipped { harness, reason } => {
            format!("skipped {}: {reason}", harness.as_str())
        }
    }
}

/// Prints `install-preferences`'s table: the method and harnesses the next
/// `add` pre-selects, and whether they were saved by an earlier install or
/// derived from the environment.
pub fn print_install_preferences_table(envelope: &ResultEnvelope<InstallPreferences>) {
    let Some(preferences) = &envelope.data else {
        return;
    };
    let harnesses = preferences
        .harnesses
        .iter()
        .map(skill_studio_core::identity::AgentId::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    println!(
        "method={:?}  harnesses={}  source={}",
        preferences.method,
        if harnesses.is_empty() {
            "-"
        } else {
            &harnesses
        },
        if preferences.saved {
            "saved"
        } else {
            "default"
        },
    );
}

/// Prints `restore`'s table: which paths were put back.
pub fn print_restore_outcome_table(envelope: &ResultEnvelope<RestoreOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    if outcome.already_restored && outcome.restore_event_id == outcome.reverted_event_id {
        println!("{} is already undone", outcome.reverted_event_id.0);
    } else if outcome.already_restored {
        println!(
            "{} was already restored by {}",
            outcome.reverted_event_id.0, outcome.restore_event_id.0
        );
    } else {
        println!(
            "reverted {} (restore event {})",
            outcome.reverted_event_id.0, outcome.restore_event_id.0
        );
    }
    if !outcome.also_reverted.is_empty() {
        println!(
            "and {} more from the same change: {}",
            outcome.also_reverted.len(),
            outcome
                .also_reverted
                .iter()
                .map(|id| id.0.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    } else if outcome.already_restored {
        return;
    }
    if let Some(commit) = &outcome.pinned_commit {
        println!("Pinned to {commit} because this skill changed upstream.");
    }
    for path in &outcome.restored_paths {
        println!("  - {}", path.display());
    }
}

/// Prints `update`'s table: the deployment refreshed and its tree hash
/// before and after.
pub fn print_update_outcome_table(envelope: &ResultEnvelope<UpdateOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    println!(
        "updated {} (event {}): {} -> {}",
        outcome.skill.0, outcome.event_id.0, outcome.tree_hash_before, outcome.tree_hash_after
    );
}

/// Prints updated copies. The common error printer reports per-copy failures.
pub fn print_update_all_outcome_table(envelope: &ResultEnvelope<UpdateAllOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    for item in &outcome.items {
        if let Some(o) = &item.outcome {
            println!(
                "updated {} (event {}): {} -> {}",
                item.skill.0, o.event_id.0, o.tree_hash_before, o.tree_hash_after
            );
        } else if item.error.is_none() {
            let message = outcome
                .errors
                .get(&item.skill.0)
                .map_or("unknown error", String::as_str);
            println!("failed to update {}: {}", item.skill.0, message);
        }
    }
}

/// Prints `remove`'s table: the skill removed and, when the deployment was
/// `Copy`/`Fork` (quarantined rather than deleted), where its bytes landed.
pub fn print_remove_outcome_table(envelope: &ResultEnvelope<RemoveOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    match &outcome.quarantine_path {
        Some(path) => println!(
            "Removed {}. A copy is in the recovery folder: {}. Run `undo` to bring it back.",
            outcome.skill.0,
            path.display()
        ),
        None => println!("Removed {}.", outcome.skill.0),
    }
}

pub fn print_batch_park_outcome_table(
    envelope: &ResultEnvelope<skill_studio_core::dto::BatchParkOutcome>,
) {
    if let Some(outcome) = &envelope.data {
        for item in &outcome.items {
            if let Some(event) = &item.event_id {
                println!(
                    "Parked {}. Event {}. Now in {}.",
                    item.deployment_id.as_str(),
                    event.0,
                    item.parked_path.display()
                );
            } else {
                println!("Already parked in {}.", item.parked_path.display());
            }
        }
        for name in &outcome.not_tried {
            println!("Not tried: {}.", name.0);
        }
    }
}

/// Prints `park`'s table: the deployment and where its directory now lives.
pub fn print_park_outcome_table(envelope: &ResultEnvelope<ParkOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    if outcome.already_parked {
        println!("Already parked in {}.", outcome.parked_path.display());
        return;
    }
    println!(
        "Parked. The skill is now in {}. Run `unpark` to turn it on again.",
        outcome.parked_path.display()
    );
}

/// Prints `split`'s table: one line per copy, then the update note.
pub fn print_split_outcome_table(envelope: &ResultEnvelope<skill_studio_core::dto::SplitOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    for copy in &outcome.copies {
        println!(
            "{} {} -> {}",
            outcome.skill.0,
            copy.harness.as_str(),
            copy.path.display()
        );
    }
    println!("{}", outcome.update_note);
}

pub fn print_batch_unpark_outcome_table(
    envelope: &ResultEnvelope<skill_studio_core::dto::BatchUnparkOutcome>,
) {
    if let Some(outcome) = &envelope.data {
        for item in &outcome.items {
            println!(
                "Turned on {}. Event {}.",
                item.deployment_id.as_str(),
                item.event_id.0
            );
        }
        for name in &outcome.not_tried {
            println!("Not tried: {}.", name.0);
        }
    }
}

/// Prints `unpark`'s table: the deployment and where its directory now lives.
pub fn print_unpark_outcome_table(envelope: &ResultEnvelope<UnparkOutcome>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    println!(
        "Turned on again. The skill is back in {}.",
        outcome.restored_path.display()
    );
}

/// Prints `sweep_quarantine`'s table: it has no outcome payload, so a
/// success just confirms the sweep ran; errors already went to stderr via
/// `print_errors`.
pub fn print_sweep_quarantine_table(envelope: &ResultEnvelope<()>) {
    if envelope.data.is_some() {
        println!("quarantine swept");
    }
}

/// Prints `health`'s table: `COMMAND COUNT FAILURES P50_MS P95_MS
/// LAST_ERROR`, one row per command, in the rollup's own (command-name)
/// order.
pub fn print_health_table(rows: &[CommandHealth]) {
    if rows.is_empty() {
        println!("No commands recorded in the last 7 days.");
        return;
    }
    println!("COMMAND COUNT FAILURES P50_MS P95_MS LAST_ERROR");
    for row in rows {
        println!(
            "{} {} {} {} {} {}",
            row.command,
            row.count,
            row.failures,
            row.p50_ms,
            row.p95_ms,
            row.last_error.as_deref().unwrap_or("-"),
        );
    }
}

/// Writes one JSON Schema file per request/result DTO the CLI's implemented
/// operations (`scan`, `diagnose`, `capabilities`) use, into `out` (default
/// `crates/skill-studio-core/schema`).
pub fn write_schemas(out: Option<PathBuf>) -> ExitCode {
    let out = out.unwrap_or_else(|| PathBuf::from("crates/skill-studio-core/schema"));
    if let Err(err) = std::fs::create_dir_all(&out) {
        eprintln!("could not create {}: {err}", out.display());
        return ExitCode::from(2);
    }
    type SchemaFn = fn() -> schemars::Schema;
    let schemas: &[(&str, SchemaFn)] = &[
        ("skill_links_request", || {
            schemars::schema_for!(skill_studio_core::ops_skill_links::SkillLinksRequest)
        }),
        ("skill_links_report", || {
            schemars::schema_for!(skill_studio_core::ops_skill_links::SkillLinksReport)
        }),
        ("extras_request", || {
            schemars::schema_for!(skill_studio_core::extras::ExtrasRequest)
        }),
        ("extras_report", || {
            schemars::schema_for!(skill_studio_core::extras::ExtrasReport)
        }),
        ("listing_request", || {
            schemars::schema_for!(skill_studio_core::listing_visibility::ListingRequest)
        }),
        ("listing_report", || {
            schemars::schema_for!(skill_studio_core::listing_visibility::ListingReport)
        }),
        ("skill_sessions_request", || {
            schemars::schema_for!(skill_studio_core::skill_sessions::SkillSessionsRequest)
        }),
        ("skill_sessions_report", || {
            schemars::schema_for!(skill_studio_core::skill_sessions::SkillSessionsReport)
        }),
        ("fork_request", || {
            schemars::schema_for!(skill_studio_core::ops_fork::ForkRequest)
        }),
        ("pull_upstream_outcome", || {
            schemars::schema_for!(skill_studio_core::ops_fork::PullResult)
        }),
        ("unfork_outcome", || {
            schemars::schema_for!(skill_studio_core::ops_fork::UnforkOutcome)
        }),
        ("fork_outcome", || {
            schemars::schema_for!(skill_studio_core::ops_fork::ForkOutcome)
        }),
        ("pack_list_request", || {
            schemars::schema_for!(skill_studio_core::pack::PackListRequest)
        }),
        ("pack_show_request", || {
            schemars::schema_for!(skill_studio_core::pack::PackShowRequest)
        }),
        ("pack_report", || {
            schemars::schema_for!(skill_studio_core::pack::PackReport)
        }),
        ("pack_restore_request", || {
            schemars::schema_for!(skill_studio_core::pack_restore::PackRestoreRequest)
        }),
        ("pack_add_request", || {
            schemars::schema_for!(skill_studio_core::pack_action::PackAddRequest)
        }),
        ("pack_update_request", || {
            schemars::schema_for!(skill_studio_core::pack_action::PackUpdateRequest)
        }),
        ("pack_remove_request", || {
            schemars::schema_for!(skill_studio_core::pack_action::PackRemoveRequest)
        }),
        ("pack_switch_source_request", || {
            schemars::schema_for!(skill_studio_core::pack_action::PackSwitchSourceRequest)
        }),
        ("pack_action_report", || {
            schemars::schema_for!(skill_studio_core::pack_action::PackActionReport)
        }),
        ("pack_export_request", || {
            schemars::schema_for!(skill_studio_core::pack_export::PackExportRequest)
        }),
        ("pack_export_report", || {
            schemars::schema_for!(skill_studio_core::pack_export::PackExportReport)
        }),
        ("recovery_report", || {
            schemars::schema_for!(skill_studio_core::ops_recovery::RecoveryReport)
        }),
        ("recovery_drop_request", || {
            schemars::schema_for!(skill_studio_core::ops_recovery::RecoveryDropRequest)
        }),
        ("recovery_drop_outcome", || {
            schemars::schema_for!(skill_studio_core::ops_recovery::RecoveryDropOutcome)
        }),
        ("agent_off_request", || {
            schemars::schema_for!(skill_studio_core::dto::AgentOffRequest)
        }),
        ("agent_off_outcome", || {
            schemars::schema_for!(skill_studio_core::dto::AgentOffOutcome)
        }),
        ("agent_on_outcome", || {
            schemars::schema_for!(skill_studio_core::dto::AgentOnOutcome)
        }),
        ("agent_off_check", || {
            schemars::schema_for!(skill_studio_core::dto::AgentOffCheck)
        }),
        ("scan_request", || schemars::schema_for!(ScanRequest)),
        ("inventory", || schemars::schema_for!(Inventory)),
        ("diagnosis", || schemars::schema_for!(Diagnosis)),
        ("capabilities_request", || {
            schemars::schema_for!(skill_studio_core::dto::CapabilitiesRequest)
        }),
        ("capabilities", || schemars::schema_for!(Capabilities)),
        ("repair_preview_request", || {
            schemars::schema_for!(skill_studio_core::dto::RepairPreviewRequest)
        }),
        ("frontmatter_repair_preview", || {
            schemars::schema_for!(FrontmatterRepairPreview)
        }),
        ("repair_apply_request", || {
            schemars::schema_for!(skill_studio_core::dto::RepairApplyRequest)
        }),
        ("repair_outcome", || schemars::schema_for!(RepairOutcome)),
        ("list_events_request", || {
            schemars::schema_for!(skill_studio_core::dto::ListEventsRequest)
        }),
        ("event_dto", || schemars::schema_for!(EventDto)),
        ("restore_request", || {
            schemars::schema_for!(skill_studio_core::dto::RestoreRequest)
        }),
        ("restore_outcome", || schemars::schema_for!(RestoreOutcome)),
        ("fix_skill_request", || {
            schemars::schema_for!(skill_studio_core::dto::FixSkillRequest)
        }),
        ("fix_skill_outcome", || {
            schemars::schema_for!(FixSkillOutcome)
        }),
        ("diagnose_conflict_request", || {
            schemars::schema_for!(skill_studio_core::dto::DiagnoseConflictRequest)
        }),
        ("conflict_report", || schemars::schema_for!(ConflictReport)),
        ("remove_request", || {
            schemars::schema_for!(skill_studio_core::dto::RemoveRequest)
        }),
        ("remove_outcome", || schemars::schema_for!(RemoveOutcome)),
        ("update_request", || {
            schemars::schema_for!(skill_studio_core::dto::UpdateRequest)
        }),
        ("update_outcome", || schemars::schema_for!(UpdateOutcome)),
        ("update_all_request", || {
            schemars::schema_for!(skill_studio_core::dto::UpdateAllRequest)
        }),
        ("update_all_outcome", || {
            schemars::schema_for!(UpdateAllOutcome)
        }),
        ("install_request", || {
            schemars::schema_for!(skill_studio_core::dto::InstallRequest)
        }),
        ("install_outcome", || schemars::schema_for!(InstallOutcome)),
        ("install_preferences_request", || {
            schemars::schema_for!(skill_studio_core::dto::InstallPreferencesRequest)
        }),
        ("install_preferences", || {
            schemars::schema_for!(skill_studio_core::dto::InstallPreferences)
        }),
        ("doctor_request", || {
            schemars::schema_for!(skill_studio_core::dto::DoctorRequest)
        }),
        ("problem_report_request", || {
            schemars::schema_for!(skill_studio_core::problem_report::ProblemReportRequest)
        }),
        ("problem_report", || {
            schemars::schema_for!(skill_studio_core::problem_report::ProblemReport)
        }),
        ("review_request", || {
            schemars::schema_for!(skill_studio_core::review::ReviewRequest)
        }),
        ("review_outcome", || {
            schemars::schema_for!(skill_studio_core::review::ReviewOutcome)
        }),
        ("review_due_report", || {
            schemars::schema_for!(skill_studio_core::review::ReviewDueReport)
        }),
        ("invocation_request", || {
            schemars::schema_for!(skill_studio_core::ops_invocation::InvocationRequest)
        }),
        ("invocation_report", || {
            schemars::schema_for!(skill_studio_core::ops_invocation::InvocationReport)
        }),
        ("doctor_report", || schemars::schema_for!(DoctorReport)),
        ("park_request", || {
            schemars::schema_for!(skill_studio_core::dto::ParkRequest)
        }),
        ("park_outcome", || {
            schemars::schema_for!(skill_studio_core::dto::ParkOutcome)
        }),
        ("split_request", || {
            schemars::schema_for!(skill_studio_core::dto::SplitRequest)
        }),
        ("split_outcome", || {
            schemars::schema_for!(skill_studio_core::dto::SplitOutcome)
        }),
        ("unpark_request", || {
            schemars::schema_for!(skill_studio_core::dto::UnparkRequest)
        }),
        ("unpark_outcome", || {
            schemars::schema_for!(skill_studio_core::dto::UnparkOutcome)
        }),
        (
            "outdated_result",
            || schemars::schema_for!(BTreeMap<String, skill_studio_core::skill_update_check::OutdatedRecord>),
        ),
        ("sweep_quarantine_request", || {
            schemars::schema_for!(skill_studio_core::dto::SweepQuarantineRequest)
        }),
    ];
    for (name, build) in schemas {
        let schema = build();
        let path = out.join(format!("{name}.schema.json"));
        // `schema` is a `schemars::Schema`, which is always representable as
        // JSON; there is no error path this fallback would ever exercise.
        let text = serde_json::to_string_pretty(&schema)
            .unwrap_or_else(|e| format!("{{\"error\":\"failed to serialize the schema: {e}\"}}"));
        if let Err(err) = std::fs::write(&path, format!("{text}\n")) {
            eprintln!("could not write {}: {err}", path.display());
            return ExitCode::from(2);
        }
        println!("wrote {}", path.display());
    }
    ExitCode::SUCCESS
}

pub fn print_review(envelope: &ResultEnvelope<skill_studio_core::review::ReviewOutcome>) {
    if let Some(data) = &envelope.data {
        println!(
            "{}: {}",
            data.skill,
            data.review_date.as_deref().unwrap_or("review date cleared")
        );
        if let Some(id) = &data.event_id {
            println!("Undo: skill-studio restore --event-id {}", id.0);
        }
    }
}
pub fn print_pack_action(
    envelope: &ResultEnvelope<skill_studio_core::pack_action::PackActionReport>,
) {
    use skill_studio_core::pack_action::{PackStepAction, PackStepState};
    let Some(report) = &envelope.data else {
        return;
    };
    for step in &report.steps {
        let scope = match &step.scope {
            skill_studio_core::identity::RootScope::Global => "global".to_string(),
            skill_studio_core::identity::RootScope::Project(p) => p.0.display().to_string(),
        };
        let state = match &step.state {
            PackStepState::Planned if step.action == PackStepAction::PullUpstream => {
                "pull upstream into local fork".to_string()
            }
            PackStepState::Planned => "planned".to_string(),
            PackStepState::Done { event_id } => format!("done  (undo: {})", event_id.0),
            PackStepState::Skipped { reason } => format!("skipped: {reason}"),
            PackStepState::Failed { reason, .. } => format!("failed: {reason}"),
        };
        println!("{}  {}  {scope}  {state}", step.source, step.skill);
        for path in &step.conflicts {
            println!("  resolve: {path}");
        }
    }
    println!("{}", report.summary);
}

pub fn print_pack_export(
    envelope: &ResultEnvelope<skill_studio_core::pack_export::PackExportReport>,
) {
    let Some(report) = &envelope.data else {
        return;
    };
    for skill in &report.skills {
        println!(
            "{}  {} files  from {}",
            skill.skill,
            skill.files,
            skill.from.display()
        );
    }
    println!("{}", report.summary);
    println!("Install it, once pushed: {}", report.install_command);
}

pub fn print_recovery(envelope: &ResultEnvelope<skill_studio_core::ops_recovery::RecoveryReport>) {
    let Some(report) = &envelope.data else {
        return;
    };
    if report.plans.is_empty() {
        println!("No interrupted writes. Writes are not blocked.");
        return;
    }
    for plan in &report.plans {
        print_recovery_plan(plan);
    }
    println!("Check these paths by hand, then run `skill-studio recovery drop <PLAN_ID>`.");
}

pub fn print_recovery_drop(
    envelope: &ResultEnvelope<skill_studio_core::ops_recovery::RecoveryDropOutcome>,
) {
    if let Some(outcome) = &envelope.data {
        println!("Dropped. Event: {}", outcome.event_id.0);
        print_recovery_plan(&outcome.plan);
    }
}

fn print_recovery_plan(plan: &skill_studio_core::ops_recovery::RecoveryPlan) {
    println!(
        "{}  {:?}  {}  failed recovery runs: {}",
        plan.id.0, plan.status, plan.label, plan.recovery_attempts
    );
    println!("  root: {}", plan.root.display());
    if let Some(error) = &plan.recovery_error {
        println!("  last error: {error}");
    }
    for path in &plan.touched_paths {
        println!("  touched: {}", path.display());
    }
    for backup in &plan.backups {
        println!(
            "  saved copy of {}: {}",
            backup.original.display(),
            backup.saved.display()
        );
    }
}

pub fn print_review_due(envelope: &ResultEnvelope<skill_studio_core::review::ReviewDueReport>) {
    if let Some(data) = &envelope.data {
        for row in &data.rows {
            println!(
                "{}  {}  {} sessions in 30 days",
                row.skill, row.review_date, row.sessions
            );
        }
        if data.partial {
            println!("Partial usage counts:");
        }
        for observation in &data.observations {
            println!("{}: {}", observation.path.display(), observation.reason);
        }
    }
}

/// Render server-provided text on one terminal line, including protocol errors.
fn catalog_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub fn served_skills(server: &str, url: &str, json: bool) -> ExitCode {
    use skill_studio_host::served_skills::{list, Catalog};
    let result = list(url);
    if json {
        let body = match &result {
            Ok(catalog) => serde_json::json!({"server": server, "catalog": catalog}),
            Err(error) => {
                serde_json::json!({"server": server, "error": {"code": error.code, "message": error.message}})
            }
        };
        println!("{body}");
    } else {
        println!("{}", catalog_text(server));
        match &result {
            Ok(Catalog::Listed { skills }) if skills.is_empty() => println!("No skills returned"),
            Ok(Catalog::Listed { skills }) => {
                for skill in skills {
                    println!(
                        "{}  {}  {}",
                        catalog_text(&skill.name),
                        catalog_text(&skill.description),
                        catalog_text(&skill.uri)
                    );
                }
            }
            Ok(Catalog::Unsupported) => println!("Server does not advertise MCP Skills"),
            Err(error) => eprintln!("{}", catalog_text(&error.message)),
        }
    }
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => crate::exit_code(error.code.exit_status()),
    }
}
/// Where the local fork lives and which Activity event can return it to its owner.
pub fn print_fork(envelope: &ResultEnvelope<skill_studio_core::ops_fork::ForkOutcome>) {
    if let Some(result) = &envelope.data {
        println!(
            "Forked {} at {}. Undo with skill-studio restore --event-id {}.",
            result.fork.origin_source,
            result.fork.skill_dir.display(),
            result.event_id.0
        );
    }
}

/// Merge upstream changes into the fork and return paths to resolve.
pub fn print_pull_upstream(envelope: &ResultEnvelope<skill_studio_core::ops_fork::PullResult>) {
    if let Some(result) = &envelope.data {
        println!("{} → {}", result.from_commit, result.to_commit);
        for path in &result.conflicts {
            println!("Resolve {path}");
        }
        if let Some(event) = &result.event_id {
            println!("Undo with skill-studio restore --event-id {}", event.0);
        }
        if let Some(message) = &result.message {
            println!("{message}");
        }
    }
}

/// Reinstall the fork from its original source and restore its original installer.
pub fn print_unfork(envelope: &ResultEnvelope<skill_studio_core::ops_fork::UnforkOutcome>) {
    if let Some(result) = &envelope.data {
        println!(
            "Reinstalled {}. Undo with skill-studio restore --event-id {}.",
            result.skill.0, result.event_id.0
        );
    }
}
