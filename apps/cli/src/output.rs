//! Printing: the `ResultEnvelope` as JSON, or a short human table.

use std::path::PathBuf;
use std::process::ExitCode;

use serde::Serialize;
use skill_studio_core::dto::{
    CommandHealth, ConflictReport, Diagnosis, DoctorReport, EventDto, FixSkillOutcome,
    FrontmatterRepairPreview, InstallOutcome, InstallPreferences, Inventory, RemoveOutcome,
    RepairOutcome, RestoreOutcome, ScanRequest, UpdateAllOutcome, UpdateOutcome,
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
    write_to(stream, &printable(args.to_string()));
}

fn write_to(stream: Stream, text: &str) {
    use std::io::Write;
    let (result, name) = match stream {
        Stream::Stdout => (
            std::io::stdout().lock().write_all(text.as_bytes()),
            "stdout",
        ),
        Stream::Stderr => (
            std::io::stderr().lock().write_all(text.as_bytes()),
            "stderr",
        ),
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

/// `text` with each control character replaced, except line breaks, tabs and
/// the color codes of [`Style`]. Skill names, file names and the output of
/// other tools can hold codes that move the cursor or retitle the terminal.
fn printable(text: String) -> String {
    let unsafe_char = |c: char| c.is_control() && c != '\n' && c != '\t';
    if !text.contains(unsafe_char) {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find(unsafe_char) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let code = crate::text::COLOR_CODES
            .iter()
            .find(|code| rest.starts_with(**code));
        let len = code.map_or_else(
            || rest.chars().next().map_or(0, char::len_utf8),
            |code| code.len(),
        );
        out.push_str(code.map_or("\u{fffd}", |code| code));
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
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
            // Not `println!`: JSON keeps every character of a name.
            write_to(Stream::Stdout, &format!("{}\n", rendered.json));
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
        eprintln!("error: {error}");
    }
    let internal = |error: &skill_studio_core::error::ErrorEntry| {
        matches!(error.code, skill_studio_core::ErrorCode::Internal)
    };
    if envelope.errors.iter().any(internal) {
        eprintln!("Correlation ID: {}", envelope.correlation_id.0);
    }
    if skill_studio_host::telemetry::feedback_offered() && envelope.errors.iter().any(internal) {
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
        print!("{}", text(data, &view(envelope, limit)));
    }
}

pub(super) fn view<T>(envelope: &ResultEnvelope<T>, limit: Option<usize>) -> View<'_> {
    View {
        limit,
        home: &envelope.scope.home,
        style: Style::stdout(),
        partial: envelope.status == skill_studio_core::ops::OpStatus::Partial,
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

/// Prints `doctor` for a person; see [`crate::doctor_text`].
pub fn print_doctor_report_table(envelope: &ResultEnvelope<DoctorReport>) {
    if let Some(report) = &envelope.data {
        print!(
            "{}",
            crate::doctor_text::doctor_text(report, &envelope.scope.home)
        );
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

#[cfg(test)]
mod tests {
    use super::printable;

    /// A skill folder can have any name. Fails if a name can retitle the
    /// terminal or move the cursor, or if our own bold text loses its color.
    #[test]
    fn control_codes_from_a_name_do_not_reach_the_terminal() {
        let text =
            printable("\x1b[1mok\x1b[0m\n  a\x1b]0;title\x07b\r\x1b[2Jc\u{9b}d\n".to_owned());
        assert!(text.starts_with("\x1b[1mok\x1b[0m\n"), "{text:?}");
        let name = text.lines().nth(1).unwrap();
        assert!(!name.contains(char::is_control), "{name:?}");
        assert!(name.contains("title") && name.ends_with('d'), "{name:?}");
    }
}
