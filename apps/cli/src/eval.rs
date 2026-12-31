use std::collections::HashSet;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::json;
use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::pack_export::eval::{prepare, scores};
use skill_studio_host::RealFs;

#[derive(clap::Args)]
#[command(
    override_usage = "skill-studio eval <SKILL> --prepare <DESTINATION> --model <MODEL> [OPTIONS]\n       skill-studio eval --result <LABEL=FILE>... [--json]"
)]
pub(crate) struct Args {
    /// Local skill folder containing SKILL.md.
    #[arg(required_unless_present = "result")]
    skill: Option<PathBuf>,
    /// New plugin folder outside both inputs. Its parent must exist.
    #[arg(long, value_name = "DESTINATION", required_unless_present = "result")]
    prepare: Option<PathBuf>,
    /// Read a local report. Repeat for more. Labels do not verify model identity.
    #[arg(long, value_name = "LABEL=FILE", conflicts_with_all = ["skill", "prepare", "cases", "resource", "model", "runs"])]
    result: Vec<String>,
    /// Folder of cases with prompt.md and graders/*.md. Defaults to SKILL/evals.
    #[arg(long)]
    cases: Option<PathBuf>,
    /// Extra file beside SKILL.md or under scripts/, references/ or assets/. Repeat for more.
    #[arg(long)]
    resource: Vec<String>,
    /// Model names to plan for, separated by commas.
    #[arg(long, required_unless_present = "result", value_delimiter = ',', value_parser = model)]
    model: Vec<String>,
    /// Repetitions per model and case, once with and once without the skill.
    #[arg(long, default_value = "3")]
    runs: NonZeroU32,
    #[arg(long)]
    json: bool,
}

fn model(value: &str) -> Result<String, String> {
    if value.is_empty() || value.contains(char::is_whitespace) || value.contains(char::is_control) {
        return Err("give a model name without spaces".into());
    }
    Ok(value.to_owned())
}

pub(crate) fn run(args: &Args) -> ExitCode {
    match execute(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let message = e.text();
            if args.json {
                println!(
                    "{}",
                    json!({"error":{"code":e.code,"message":message,"path":e.path}})
                );
            } else if let Some(path) = e.path {
                eprintln!("{}: {message}", path.display());
            } else {
                eprintln!("{message}");
            }
            crate::exit_code(e.code.exit_status())
        }
    }
}

fn execute(args: &Args) -> Result<(), CoreError> {
    let (Some(skill), Some(destination)) = (&args.skill, &args.prepare) else {
        return results(args);
    };
    let report = prepare(
        &RealFs::new(),
        skill,
        args.cases.as_deref(),
        &args.resource,
        destination,
    )?;
    let cases = report.cases;
    let per_arm = cases.len() as u64 * args.model.len() as u64 * u64::from(args.runs.get());
    if args.json {
        println!(
            "{}",
            json!({
                "destination":destination, "cases":cases, "models":args.model,
                "resources":report.resources, "unresolved":report.unresolved,
                "repetitions":args.runs, "with_skill":per_arm, "without_skill":per_arm,
                "runs_before_grading":per_arm * 2, "runs_started":0
            })
        );
    } else {
        println!("Prepared {}", destination.display());
        if !report.resources.is_empty() {
            println!("Copied resources: {}", report.resources.join(", "));
        }
        if !report.unresolved.is_empty() {
            println!(
                "Check unresolved references: {}",
                report.unresolved.join(", ")
            );
        }
        println!("Cases: {}", cases.join(", "));
        println!("Models: {}", args.model.join(", "));
        println!(
            "Repetitions per case and model, with and without the skill: {}",
            args.runs
        );
        println!(
            "{per_arm} with + {per_arm} without = {} runs before grading. Started 0.",
            per_arm * 2
        );
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct LabeledReport<'a> {
    supplied_label: &'a str,
    #[serde(flatten)]
    summary: scores::Summary,
}

fn results(args: &Args) -> Result<(), CoreError> {
    let mut labels = HashSet::new();
    let mut reports = Vec::new();
    for (index, input) in args.result.iter().enumerate() {
        let invalid = || {
            CoreError::new(
                ErrorCode::InvalidRequest,
                format!("Result {} needs LABEL=FILE. Use a unique label with letters, numbers, spaces or ._+-", index + 1),
            )
        };
        let (label, path) = input.split_once('=').ok_or_else(invalid)?;
        let label = label.trim();
        if label.is_empty()
            || path.is_empty()
            || !labels.insert(label)
            || !label
                .chars()
                .all(|c| c.is_alphanumeric() || " ._+-".contains(c))
        {
            return Err(invalid());
        }
        let summary = scores::read(&RealFs::new(), path.as_ref())
            .map_err(|e| CoreError::new(e.code, format!("Result {}. {}", index + 1, e.text())))?;
        reports.push(LabeledReport {
            supplied_label: label,
            summary,
        });
    }
    if args.json {
        println!("{}", json!({"reports":reports}));
        return Ok(());
    }
    for LabeledReport {
        supplied_label: label,
        summary: report,
    } in reports
    {
        let cost = report
            .estimated_cost_usd
            .map_or_else(|| "unknown".into(), |usd| format!("${usd}"));
        let status = if report.partial { " (partial)" } else { "" };
        println!("Supplied label {label}{status} · Estimated cost {cost}");
        for (i, case) in report.cases.iter().enumerate() {
            let with = case
                .with_skill
                .map_or_else(|| "unknown".into(), |s| format!("{s:.3}"));
            let comparison = match (case.without_skill, case.delta) {
                (Some(b), Some(d)) => format!("without {b:.3}, difference {d:+.3}"),
                _ => format!("cannot compare ({})", case.warnings.join(", ")),
            };
            println!("  Case {} · With skill {with}, {comparison}", i + 1);
        }
    }
    Ok(())
}
