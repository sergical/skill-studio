use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::json;
use skill_studio_core::pack_export::eval::prepare;
use skill_studio_host::RealFs;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Local skill folder containing SKILL.md.
    skill: PathBuf,
    /// New plugin folder outside both inputs. Its parent must exist.
    #[arg(long, value_name = "DESTINATION")]
    prepare: PathBuf,
    /// Folder of cases with prompt.md and graders/*.md. Defaults to SKILL/evals.
    #[arg(long)]
    cases: Option<PathBuf>,
    /// Extra file beside SKILL.md or under scripts/, references/ or assets/. Repeat for more.
    #[arg(long)]
    resource: Vec<String>,
    /// Model names to plan for, separated by commas.
    #[arg(long, required = true, value_delimiter = ',', value_parser = model)]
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
    let report = match prepare(
        &RealFs::new(),
        &args.skill,
        args.cases.as_deref(),
        &args.resource,
        &args.prepare,
    ) {
        Ok(report) => report,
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
            return crate::exit_code(e.code.exit_status());
        }
    };
    let cases = report.cases;
    let per_arm = cases.len() as u64 * args.model.len() as u64 * u64::from(args.runs.get());
    if args.json {
        println!(
            "{}",
            json!({
                "destination":args.prepare, "cases":cases, "models":args.model,
                "resources":report.resources, "unresolved":report.unresolved,
                "repetitions":args.runs, "with_skill":per_arm, "without_skill":per_arm,
                "runs_before_grading":per_arm * 2, "runs_started":0
            })
        );
    } else {
        println!("Prepared {}", args.prepare.display());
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
    ExitCode::SUCCESS
}
