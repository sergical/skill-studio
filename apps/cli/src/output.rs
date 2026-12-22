//! Printing: the `ResultEnvelope` as JSON, or a short human table.

use std::path::PathBuf;
use std::process::ExitCode;

use serde::Serialize;
use skill_studio_core::answers::InvocationMismatches;
use skill_studio_core::doctor::DoctorInvariant;
use skill_studio_core::dto::{
    CommandHealth, ConflictReport, Diagnosis, DoctorReport, EventDto, FixApplied, FixSkillOutcome,
    FrontmatterRepairPreview, InstallHarnessResult, InstallOutcome, InstallPreferences, Inventory,
    IssueKind, ParkOutcome, RemoveOutcome, RepairOutcome, RestoreOutcome, ScanRequest, Severity,
    UnparkOutcome, UpdateAllOutcome, UpdateOutcome,
};
use skill_studio_core::harness::{Capabilities, HarnessReport};
use skill_studio_core::identity::AgentId;
use skill_studio_core::ops::{Outcome, ResultEnvelope};
use skill_studio_core::skill_update_check::{Currency, OutdatedRecord};
use skill_studio_core::view::ViewRequest;
use skill_studio_host::{SkillUsageRow, UsageReport};
use std::collections::{BTreeMap, BTreeSet};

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

fn print_inventory(inventory: &Inventory) {
    if inventory.skills.is_empty() {
        println!("No skills found.");
    }
    for skill in &inventory.skills {
        println!(
            "{}  [{}]  ({} {})",
            skill.name.0,
            skill.source,
            skill.deployments.len(),
            if skill.deployments.len() == 1 {
                "copy"
            } else {
                "copies"
            }
        );
        // The id is what `park`, `unpark` and `remove --id` take when a
        // name matches more than one copy.
        for deployment in &skill.deployments {
            let status = deployment
                .copy_status
                .zip(deployment.harness.as_ref())
                .map(|(status, agent)| format!("  {agent} copy: {}", status.as_str()))
                .unwrap_or_default();
            println!(
                "  - {}  id {}{status}",
                deployment.path.display(),
                deployment.id.as_str()
            );
            if let Some(origin) = &deployment.parked_origin {
                use skill_studio_core::identity::{LifecycleOwnerKind, RootScope};
                let scope = match &origin.scope {
                    RootScope::Global => "global".to_string(),
                    RootScope::Project(project) => format!("project {}", project.0.display()),
                };
                let owner = match deployment
                    .parked_owner_kind
                    .unwrap_or(deployment.owner_kind)
                {
                    LifecycleOwnerKind::SkillsSh => "skills.sh",
                    LifecycleOwnerKind::Dotagents => "dotagents",
                    LifecycleOwnerKind::WildcardDotagents => "dotagents wildcard",
                    LifecycleOwnerKind::InRepo => "in repo",
                    LifecycleOwnerKind::Manual => "manual",
                    LifecycleOwnerKind::Copy => "copy",
                    LifecycleOwnerKind::Fork => "fork",
                    LifecycleOwnerKind::Plugin => "plugin",
                    LifecycleOwnerKind::Ambiguous => "ambiguous",
                };
                println!("    parked from {scope}; {owner}");
            }
        }
    }
    for entry in &inventory.lock_only {
        println!("lock only: {}  [{}]", entry.name.0, entry.source);
    }
    for observation in &inventory.observations {
        println!("note: {}", observation.message);
    }
}

/// What the inventory, use and skill list reports cover, printed above each
/// one so a count is never read as including skills an MCP server serves.
const COVERS_FOLDERS: &str =
    "Skill folders on this Mac. Skills that MCP servers serve are not included.";
const COVERS_USES: &str = "Uses of skills in folders on this Mac, from agent history recorded here. Skills that MCP servers serve are not counted.";
const COVERS_ESTIMATE: &str = "Estimated from skill folders and recorded sessions on this Mac. Skill Studio does not ask MCP servers for the skills they serve.";

/// Prints `scan`'s table: one line per skill, then each copy's path and id.
pub fn print_scan_table(envelope: &ResultEnvelope<Inventory>) {
    if let Some(inventory) = &envelope.data {
        println!("{COVERS_FOLDERS}");
        print_inventory(inventory);
    }
}

pub fn print_invocation_mismatches(envelope: &ResultEnvelope<InvocationMismatches>) {
    let Some(report) = &envelope.data else {
        return;
    };
    if report.skills.is_empty() {
        println!("All agents read each skill in the same mode.");
    }
    for skill in &report.skills {
        let names = |agents: &std::collections::BTreeSet<AgentId>| {
            agents
                .iter()
                .map(AgentId::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        println!(
            "{}  manual: {}  auto: {}",
            skill.skill,
            names(&skill.manual),
            names(&skill.auto)
        );
    }
}

/// Prints `diagnose`'s table: the inventory, then one line per issue.
pub fn print_diagnose_table(envelope: &ResultEnvelope<Diagnosis>) {
    let Some(diagnosis) = &envelope.data else {
        return;
    };
    print_inventory(&diagnosis.inventory);
    if diagnosis.issues.is_empty() {
        println!("No issues.");
        return;
    }
    println!("Issues:");
    for issue in &diagnosis.issues {
        println!(
            "  [{}] {}, {}: {}",
            severity_word(issue.severity),
            issue_kind_words(issue.kind),
            issue.skill.0,
            issue.message
        );
    }
}

fn severity_word(severity: Severity) -> &'static str {
    match severity {
        Severity::Off => "note",
        Severity::Warning => "warning",
        Severity::Error => "error",
    }
}

fn issue_kind_words(kind: IssueKind) -> &'static str {
    match kind {
        IssueKind::BrokenLink => "broken link",
        IssueKind::UnreadableLink => "link cannot be read",
        IssueKind::SpecViolation => "does not follow the skill format",
        IssueKind::RepairableFrontmatter => "header can be fixed",
        IssueKind::Drift => "copies differ",
        IssueKind::Duplicate => "installed twice",
        IssueKind::Parked => "parked",
        IssueKind::Disabled => "turned off",
        IssueKind::RootUnreadable => "folder not read in time",
        IssueKind::ParkedCopyLeftBehind => "parked copy left behind",
        IssueKind::LinkedRoot => "agent reads a linked folder",
        IssueKind::NoFolder => "folder missing",
        IssueKind::HiddenCode => "script hides its code",
    }
}

fn doctor_check_words(invariant: DoctorInvariant) -> &'static str {
    match invariant {
        DoctorInvariant::LinkResolvesInRoot => "link points outside its folder",
        DoctorInvariant::RegistryEntryHasFolder => "registry entry has no folder",
        DoctorInvariant::LockfileEntryHasFolder => "lock file entry has no folder",
        DoctorInvariant::NoFolderInTwoStates => "folder is in two states at once",
        DoctorInvariant::QuarantineWithinCap => "recovery folder is over its limit",
        DoctorInvariant::JournalHasNoOpenPlan => "history has an unfinished change",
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

/// Prints `conflicts`'s table: one line per differing copy pair, naming
/// both paths.
pub fn print_conflict_report_table(envelope: &ResultEnvelope<ConflictReport>) {
    let Some(report) = &envelope.data else {
        return;
    };
    if report.conflicts.is_empty() {
        println!("no conflicts");
        return;
    }
    for conflict in &report.conflicts {
        println!(
            "{}: {} vs {} ({})",
            conflict.skill.0,
            conflict.path_a.display(),
            conflict.path_b.display(),
            conflict.message
        );
    }
}

/// Prints `doctor`'s table: every violation found, one line each, or a
/// healthy-home confirmation naming how many skills were checked.
pub fn print_doctor_report_table(envelope: &ResultEnvelope<DoctorReport>) {
    let Some(report) = &envelope.data else {
        return;
    };
    print_requirements(&report.requirements);
    println!("{COVERS_ESTIMATE}");
    for row in &report.listing_cost {
        println!(
            "{} {:?}: {} skills, ~{} tokens, limit {} [{}]{}",
            row.harness,
            row.scope,
            row.listed_skills,
            row.estimated_model_tokens
                .unwrap_or(row.estimated_tokens_chars_div_4),
            row.limit_tokens
                .map_or_else(|| "no known limit".into(), |n| n.to_string()),
            row.limit_source,
            if row.uses_default_context_window {
                " (default context window)"
            } else {
                ""
            }
        );
        if let Some(source) = &row.context_window_source {
            println!("Context window: {source}");
        }
        if let Some(note) = &row.coverage_note {
            println!("{note}");
        }
        if let Some(warning) = &row.warning {
            println!("warning: {warning}");
        }
        for skill in &row.top_skills {
            println!(
                "  {}: ~{} tokens",
                skill.name,
                skill
                    .estimated_model_tokens
                    .unwrap_or(skill.estimated_tokens_chars_div_4)
            );
        }
    }
    if report.violations.is_empty() && report.listing_cost.iter().all(|r| r.warning.is_none()) {
        println!("No problems found ({} skills checked).", report.checked);
        return;
    }
    for violation in &report.violations {
        println!(
            "{}: {}: {} ({})",
            format!("{:?}", violation.severity).to_ascii_lowercase(),
            doctor_check_words(violation.invariant),
            violation.path.display(),
            violation.detail
        );
    }
}

/// One line per requirement: what it is, whether it is met, and the fix
/// when it is not.
fn print_requirements(requirements: &[skill_studio_core::requirements::RequirementCheck]) {
    use skill_studio_core::requirements::RequirementState;
    for check in requirements {
        let state = match check.state {
            RequirementState::Ready => "ready",
            RequirementState::Missing => "missing",
            RequirementState::TooOld => "too old",
            RequirementState::NotSignedIn => "not signed in",
            RequirementState::Unreachable => "not reachable",
            RequirementState::NotChecked => "not checked",
        };
        let version = check
            .version
            .as_deref()
            .map_or_else(String::new, |version| format!(" {version}"));
        let mut needed_for = check.needed_for.chars();
        let needed_for = needed_for
            .next()
            .map(|first| first.to_lowercase().chain(needed_for).collect::<String>())
            .unwrap_or_default();
        println!("{}{version}: {state} (for {needed_for})", check.label);
        if let Some(fix) = &check.fix {
            println!("  {fix}");
        }
    }
    if !requirements.is_empty() {
        println!();
    }
}

/// Prints `usage`'s table: skills not used in the window first, then the
/// used ones, then a count of the unused ones.
pub fn print_usage_table(envelope: &ResultEnvelope<UsageReport>) {
    let Some(report) = &envelope.data else {
        return;
    };
    println!("{COVERS_USES}");
    let (zero_uses, used): (Vec<_>, Vec<_>) =
        report.rows.iter().partition(|row| row.recent_uses == 0);
    let candidates: BTreeSet<_> = report.unused.iter().map(String::as_str).collect();
    let (unused, unknown): (Vec<_>, Vec<_>) = zero_uses
        .into_iter()
        .partition(|row| candidates.contains(row.skill.as_str()));
    let width = report
        .rows
        .iter()
        .map(|row| row.skill.len())
        .max()
        .unwrap_or(0);
    if !unused.is_empty() {
        println!("Not used ({}):", report.window);
        for row in &unused {
            println!("  {:width$}  last used {}", row.skill, last_used(row));
        }
    }
    if !unknown.is_empty() {
        if !unused.is_empty() {
            println!();
        }
        println!("Usage unknown ({}):", report.window);
        for row in &unknown {
            if row.last_used.is_some() {
                println!("  {:width$}  last used {}", row.skill, last_used(row));
            } else {
                println!("  {}", row.skill);
            }
        }
    }
    if !used.is_empty() {
        if !unused.is_empty() || !unknown.is_empty() {
            println!();
        }
        println!("Used ({}):", report.window);
        for row in &used {
            let agents = row
                .agents
                .iter()
                .map(|(agent, uses)| format!("{agent} {uses}"))
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "  {:width$}  {:>4} {}  last used {}  ({agents})",
                row.skill,
                row.recent_uses,
                if row.recent_uses == 1 { "use " } else { "uses" },
                last_used(row),
            );
            println!("    triggers {:?}", row.triggers);
        }
    }
    if !report.rows.is_empty() {
        println!();
    }
    let window = report.window.days.map_or_else(
        || report.window.to_string(),
        |days| format!("in {days} days"),
    );
    if unknown.is_empty() {
        println!(
            "{} of {} skills not used {window}",
            unused.len(),
            report.rows.len()
        );
    } else {
        println!(
            "{} used, {} unused, {} with unknown usage {window}",
            used.len(),
            unused.len(),
            unknown.len()
        );
    }
    if report.partial {
        println!("Partial report. Some counts may be low:");
        for observation in &report.observations {
            println!("  {}: {}", observation.path.display(), observation.reason);
        }
    }
}

/// Prints `usage --compare`: one block per skill, the ones to act on first.
pub fn print_usage_compare(
    envelope: &ResultEnvelope<skill_studio_core::agent::usage::UsageAnswer>,
) {
    use skill_studio_core::agent::skill_lists::ListedAs;
    use skill_studio_core::agent::usage_compare::UsageAdvice;
    let Some(answer) = &envelope.data else {
        return;
    };
    let words = |advice: UsageAdvice| match advice {
        UsageAdvice::MakeVisible => "make visible",
        UsageAdvice::TurnOff => "turn off for one agent",
        UsageAdvice::ManualOnly => "manual only",
        UsageAdvice::Park => "park",
        UsageAdvice::NotEnoughEvidence => "not enough evidence",
        UsageAdvice::Keep => "keep",
    };
    for row in &answer.rows {
        let (Some(skill), Some(compare)) = (&row.skill, &row.compare) else {
            continue;
        };
        println!("{skill}: {}. {}", words(compare.advice), compare.why);
        match compare.days_here {
            Some(1) => println!("  here 1 day"),
            Some(days) => println!("  here {days} days"),
            None => {}
        }
        for (agent, side) in &compare.agents {
            let mut facts = vec![match side.uses {
                0 => "no uses".to_owned(),
                1 => "1 use".to_owned(),
                n => format!("{n} uses"),
            }];
            if side.asked > 0 {
                facts.push(format!("you asked {}", side.asked));
            }
            if side.chose > 0 {
                facts.push(format!("it chose {}", side.chose));
            }
            match (side.listed_as, side.shown_chars, side.full_chars) {
                (Some(ListedAs::Shortened), Some(shown), Some(full)) => {
                    facts.push(format!("sees {shown} of {full} description characters"));
                }
                (Some(ListedAs::Full), ..) => facts.push("sees the full description".into()),
                (Some(ListedAs::NameOnly), ..) => facts.push("sees only the name".into()),
                (Some(ListedAs::LeftOut), ..) => facts.push("does not see it".into()),
                _ => {}
            }
            println!("  {agent}: {}", facts.join(", "));
        }
        if !compare.linked_from.is_empty() {
            println!("  linked from {}", compare.linked_from.join(", "));
        }
    }
    let totals: Vec<String> = answer
        .advice
        .iter()
        .map(|(advice, count)| format!("{count} {}", words(*advice)))
        .collect();
    println!();
    let noun = if answer.rows.len() == 1 {
        "skill"
    } else {
        "skills"
    };
    println!("{} {noun}: {}", answer.rows.len(), totals.join(", "));
    for note in &answer.notes {
        println!("{note}");
    }
}

/// The date part of a row's last use, or "not in 30 days".
fn last_used(row: &SkillUsageRow) -> &str {
    row.last_used
        .as_deref()
        .map_or("not in 30 days", |at| at.get(..10).unwrap_or(at))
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

/// Prints `events`'s table: one line per event, newest first.
pub fn print_events_table(envelope: &ResultEnvelope<Vec<EventDto>>) {
    let Some(events) = &envelope.data else {
        return;
    };
    if events.is_empty() {
        println!("No events.");
    }
    for event in events {
        // A sweep-only row (e.g. `quarantine_prune`) has no skill of its
        // own; print a placeholder instead of leaving the column blank.
        let skill = if event.skill.0.is_empty() {
            "-"
        } else {
            &event.skill.0
        };
        println!(
            "{}  {}  {}  {}  {:?}",
            event.id.0, event.ts, event.kind, skill, event.drift
        );
        if matches!(
            event.restore,
            skill_studio_core::dto::RestoreCapability::BackupExpired { .. }
        ) {
            println!(
                "  {}",
                skill_studio_core::backup_retention::BACKUP_EXPIRED_REASON
            );
        }
    }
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

/// Prints `outdated`'s table: one `NAME CURRENCY LATEST_SHA` row per skill,
/// sorted by name (`outdated`'s result is already a `BTreeMap`, so this is
/// free). `LATEST_SHA` is the first 7 characters of `latest_commit` - a
/// dotagents commit SHA or a skills.sh tree SHA - or `-` when the check
/// never resolved one.
pub fn print_outdated_table(envelope: &ResultEnvelope<BTreeMap<String, OutdatedRecord>>) {
    let Some(outcome) = &envelope.data else {
        return;
    };
    for (name, record) in outcome {
        let label = match record.currency {
            Currency::UpToDate => "up_to_date",
            Currency::UpdateAvailable => "update_available",
            Currency::NotTracked => "not_tracked",
            Currency::Unknown => "unknown",
            Currency::MissingOnDisk => "missing_on_disk",
        };
        let latest_sha = record
            .latest_commit
            .as_deref()
            .map_or("-".to_string(), |sha| sha.chars().take(7).collect());
        println!("{name}\t{label}\t{latest_sha}");
    }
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
            || schemars::schema_for!(BTreeMap<String, OutdatedRecord>),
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

/// Prints declaration names and paths. No configuration values are available here.
pub fn print_links_table(
    envelope: &ResultEnvelope<skill_studio_core::ops_skill_links::SkillLinksReport>,
) {
    use skill_studio_core::ops_skill_links::LinkState;
    use skill_studio_core::skill_links::LinkStrength;
    let Some(report) = &envelope.data else {
        return;
    };
    for link in &report.links {
        let strength = match link.strength {
            LinkStrength::Needs => "needs",
            LinkStrength::HandsOff => "runs",
            LinkStrength::Mentions => "mentions",
            LinkStrength::Lists => "lists",
        };
        let agents: Vec<String> = link
            .agents
            .iter()
            .map(|a| {
                let state = match a.state {
                    LinkState::Ok => "ok",
                    LinkState::Missing => "missing",
                    LinkState::Renamed => "renamed",
                    LinkState::Off => "off",
                    LinkState::Elsewhere => "elsewhere",
                    LinkState::NotKnown => "not known",
                };
                match &a.scope {
                    skill_studio_core::identity::RootScope::Global => {
                        format!("{} {state}", a.agent)
                    }
                    skill_studio_core::identity::RootScope::Project(p) => {
                        format!("{} in {} {state}", a.agent, p.0.display())
                    }
                }
            })
            .collect();
        println!(
            "{} {strength} {}  [{}]  {}:{}  {}",
            link.from,
            link.to,
            agents.join(", "),
            link.evidence.file,
            link.evidence.line,
            link.evidence.text
        );
    }
    for reference in &report.unverified {
        println!(
            "{} contains “{}” (unmatched text)  {}:{}  {}",
            reference.from,
            reference.to,
            reference.evidence.file,
            reference.evidence.line,
            reference.evidence.text
        );
    }
    if !report.not_known.is_empty() {
        println!(
            "Links not known (folder unreadable): {}",
            report.not_known.join(", ")
        );
    }
    println!(
        "{} links, {} broken for some agent",
        report.links.len(),
        report.broken
    );
}

pub fn print_extras_table(envelope: &ResultEnvelope<skill_studio_core::extras::ExtrasReport>) {
    if let Some(report) = &envelope.data {
        for row in &report.entries {
            let scope = row
                .project
                .as_ref()
                .map_or_else(|| row.scope.clone(), |p| format!("project {}", p.display()));
            println!(
                "{}  {}  {}  {}  {}  {}  {}",
                row.harness,
                scope,
                row.kind,
                row.name.as_deref().unwrap_or("-"),
                row.count,
                row.path.display(),
                row.status
            );
        }
    }
}

pub fn print_listing_table(
    envelope: &ResultEnvelope<skill_studio_core::listing_visibility::ListingReport>,
) {
    use skill_studio_core::listing_visibility::{ListingEvidence, ListingState};
    let Some(report) = &envelope.data else { return };
    println!("{COVERS_ESTIMATE}");
    for row in &report.listings {
        let scope = match &row.scope {
            skill_studio_core::identity::RootScope::Global => "global".to_string(),
            skill_studio_core::identity::RootScope::Project(p) => {
                format!("project {}", p.0.display())
            }
        };
        let count = |state: ListingState| row.entries.iter().filter(|e| e.state == state).count();
        if row.evidence == ListingEvidence::Discovery {
            println!(
                "{} {scope}: {} skills found in folders this agent reads, {} hidden.",
                row.harness,
                row.entries.len(),
                count(ListingState::Hidden)
            );
            continue;
        }
        if let Some(section) = &row.base_prompt_skills {
            println!(
                "{} {scope} base prompt preview: {} skills, {} hidden.",
                row.harness,
                count(ListingState::Described),
                count(ListingState::Hidden)
            );
            for note in &row.notes {
                println!("  {note}");
            }
            if !section.is_empty() {
                println!("{section}");
            }
            continue;
        }
        let budget = row.budget.map_or_else(
            || "no known limit".to_string(),
            |b| format!("{b} {}", row.budget_unit),
        );
        println!(
            "{} {scope}: budget {budget}, full listing {} {}. Described {}, truncated {}, name only {}, omitted {}, hidden {}.",
            row.harness,
            row.full_size,
            row.budget_unit,
            count(ListingState::Described),
            count(ListingState::Truncated),
            count(ListingState::NameOnly),
            count(ListingState::Omitted),
            count(ListingState::Hidden),
        );
        if let Some(t) = &row.thresholds {
            println!(
                "  Full listing {} {unit}, names and paths only {} {unit} (skill roots table {}). {}",
                t.full_cost,
                t.names_only_cost,
                t.roots_table_cost,
                t.summary,
                unit = row.budget_unit
            );
        }
        for entry in row
            .entries
            .iter()
            .filter(|e| e.invocation_mismatch.is_some())
        {
            println!(
                "  Mismatch {}: {}",
                entry.name,
                entry.invocation_mismatch.as_deref().unwrap_or_default()
            );
        }
        for entry in &row.entries {
            let observed = entry
                .observed
                .map(|o| format!("  (last session: {})", state_label(o)))
                .unwrap_or_default();
            println!(
                "  {:<10} {}{observed}",
                state_label(entry.state),
                entry.name
            );
        }
    }
}

/// Plain-words report: what each term means, then for each agent the skills
/// worth acting on.
pub fn print_sessions_table(
    envelope: &ResultEnvelope<skill_studio_core::skill_sessions::SkillSessionsReport>,
) {
    use skill_studio_core::skill_sessions::{SessionRecords, SkillSessionFlag};
    let Some(report) = &envelope.data else { return };
    println!("Described: the model sees the name and the description, so it can pick the skill from your words.");
    println!(
        "Name only: the model sees only the name and must guess from it. The skill can still run."
    );
    println!("Not listed: the model does not see the skill. It can still read SKILL.md by path.");
    println!("Possibly missed is a guess: a short first prompt matched the skill's description, and the session used no skill.");
    for agent in &report.agents {
        println!();
        println!("{}: {}", agent.harness, agent.note);
        if let Some(doc) = &agent.doc {
            println!("  Docs: {doc}");
        }
        if agent.records == SessionRecords::ListingAndUses {
            println!(
                "  {} sessions read, {} with a listing, {} used a skill, {} possibly missed one.",
                agent.sessions_read,
                agent.sessions_with_listing,
                agent.sessions_with_use,
                agent.sessions_with_miss
            );
        }
        if agent.records == SessionRecords::SavedGuidance {
            println!(
                "  {} of {} sessions have readable saved skill guidance.",
                agent.sessions_with_listing, agent.sessions_read
            );
            for session in report
                .sessions
                .iter()
                .filter(|s| s.harness == agent.harness)
            {
                let name = session
                    .agent_name
                    .as_deref()
                    .unwrap_or(agent.harness.as_str());
                let id = session.id.as_deref().unwrap_or("unknown session");
                if session.listing_recorded {
                    println!("  {name} · {id} · {} skills saved", session.listed);
                    for entry in &session.entries {
                        let description = entry
                            .description_index
                            .and_then(|i| agent.captured_descriptions.get(i))
                            .map_or("", String::as_str);
                        println!("    {} · {description}", entry.skill);
                    }
                } else {
                    println!("  {name} · {id} · guidance unavailable");
                }
            }
        }
        let groups = [
            (
                SkillSessionFlag::ListedNeverUsed,
                "Listed in nearly every session, never used (costs listing space; park it or set it to user-invocable only):",
            ),
            (
                SkillSessionFlag::UsedWhileNameOnly,
                "Used while listed by name only (raise the budget or shorten other descriptions so it keeps one):",
            ),
            (
                SkillSessionFlag::PossiblyMissed,
                "Possibly missed (a guess; reword the description so it names the task):",
            ),
            (
                SkillSessionFlag::NotDescribedNow,
                "Not described in the current listing:",
            ),
            (
                SkillSessionFlag::NotReachable,
                "Installed but not reachable by this agent:",
            ),
        ];
        for (flag, title) in groups {
            let rows: Vec<_> = report
                .skills
                .iter()
                .filter(|s| s.harness == agent.harness && s.flags.contains(&flag))
                .collect();
            if rows.is_empty() {
                continue;
            }
            println!("  {title}");
            for s in rows {
                let reach = s
                    .reach
                    .as_deref()
                    .map(|r| format!("  {r}"))
                    .unwrap_or_default();
                println!(
                    "    {:<40} described {:>3}  shortened {:>3}  name only {:>3}  not listed {:>3}  used {:>3}  missed {:>3}{reach}",
                    s.name, s.described, s.truncated, s.name_only, s.not_listed, s.used, s.missed
                );
            }
        }
    }
}

fn state_label(state: skill_studio_core::listing_visibility::ListingState) -> &'static str {
    use skill_studio_core::listing_visibility::ListingState;
    match state {
        ListingState::Described => "described",
        ListingState::Truncated => "truncated",
        ListingState::NameOnly => "name only",
        ListingState::Omitted => "omitted",
        ListingState::Hidden => "hidden",
    }
}

pub fn print_invocation_table(
    envelope: &ResultEnvelope<skill_studio_core::ops_invocation::InvocationReport>,
) {
    if let Some(report) = &envelope.data {
        for skill in &report.skills {
            for d in &skill.deployments {
                println!(
                    "{} {} {:?}{} {}",
                    skill.skill.0.as_str(),
                    d.harness.as_str(),
                    d.mode,
                    if skill.mismatch { " MISMATCH" } else { "" },
                    d.path.display()
                );
            }
        }
        for id in &report.event_ids {
            println!("Undo: skill-studio restore --event-id {}", id.0);
        }
    }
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

pub fn print_packs(envelope: &ResultEnvelope<skill_studio_core::pack::PackReport>) {
    let Some(report) = &envelope.data else {
        return;
    };
    for pack in &report.packs {
        let pin = pack
            .ref_pin
            .as_deref()
            .map_or_else(String::new, |pin| format!(" @ {pin}"));
        println!("{}{pin}  ({:?})  {}", pack.source, pack.kind, pack.summary);
        for skill in &pack.skills {
            let scope = match &skill.scope {
                skill_studio_core::identity::RootScope::Global => "global".to_string(),
                skill_studio_core::identity::RootScope::Project(p) => p.0.display().to_string(),
            };
            let mut flags = Vec::new();
            if skill.forked {
                flags.push("fork");
            }
            if skill.edited == Some(true) {
                flags.push("edited");
            }
            if skill.behind == Some(true) {
                flags.push("behind");
            }
            println!(
                "  {}  {scope}  {}  {}",
                skill.name,
                if skill.agents.is_empty() {
                    "-".to_string()
                } else {
                    skill.agents.join(",")
                },
                flags.join(",")
            );
        }
        for name in &pack.subagents_not_installed {
            println!("  subagent: {name}");
        }
        if let Some(command) = &pack.install_command {
            println!("  install: {command}");
        }
        for command in &pack.update_commands {
            println!("  update with: {command}");
        }
        if let Some(original) = &pack.original {
            for (label, names) in [
                ("differ from", &original.differs),
                ("only in", &original.not_in_source),
            ] {
                if !names.is_empty() {
                    println!("  {label} {}: {}", original.source, names.join(", "));
                }
            }
        }
    }
    println!("{}", report.summary);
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

pub fn print_library(envelope: &ResultEnvelope<skill_studio_core::library::LibraryReport>) {
    let Some(report) = &envelope.data else {
        return;
    };
    println!("{COVERS_FOLDERS}");
    let missing = match report.missing_on_disk {
        0 => String::new(),
        n => format!(", {n} in a lock file but missing on disk"),
    };
    println!(
        "Skills: {} skills, {} used{missing}; window: {}",
        report.count, report.used, report.window
    );
    println!("NAME  LIBRARY  SOURCE  USES  AGENTS  MODES  COPIES");
    for row in &report.rows {
        println!(
            "{}  {}  {}  {}  {}  {}  {}",
            row.name,
            if row.missing_on_disk {
                "missing_on_disk"
            } else if row.library {
                "true"
            } else {
                "false"
            },
            row.source.as_deref().unwrap_or("-"),
            row.uses,
            serde_json::json!(row.agents),
            serde_json::json!(row.modes),
            serde_json::json!(row.copies)
        );
    }
    if report.partial {
        println!("Partial: some skills or history could not be read.");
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
