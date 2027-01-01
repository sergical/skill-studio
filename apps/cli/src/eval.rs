use std::collections::HashSet;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::json;
use skill_studio_core::error::{CoreError, ErrorCode};
use skill_studio_core::pack_export::eval::{finished, prepare, scores};
use skill_studio_core::skill_evals;
use skill_studio_host::{FileLease, RealFs};

use crate::show_text::eval_scores;
use crate::text::{counted, shell_word, Style, View};

#[derive(clap::Args)]
#[command(
    override_usage = "skill-studio eval <SKILL> --prepare <DESTINATION> --model <MODEL> --max-cost-usd <USD> [OPTIONS]\n       skill-studio eval --save <COMPARISON> [--json]\n       skill-studio eval --result <LABEL=FILE>... [--json]"
)]
pub(crate) struct Args {
    /// Local skill folder containing SKILL.md.
    #[arg(required_unless_present_any = ["result", "save"])]
    skill: Option<PathBuf>,
    /// New plugin folder outside both inputs. Its parent must exist.
    #[arg(long, value_name = "DESTINATION", required_unless_present_any = ["result", "save"])]
    prepare: Option<PathBuf>,
    /// Save the scores of a prepared comparison after you ran its commands.
    /// `show <skill>` and the skill's page then list them. Keeps no prompts or answers.
    #[arg(long, value_name = "COMPARISON", conflicts_with_all = ["skill", "prepare", "result", "cases", "resource", "model", "runs", "max_cost_usd", "judge_model"])]
    save: Option<PathBuf>,
    /// Read a local report. Repeat for more. Labels do not verify model identity.
    #[arg(long, value_name = "LABEL=FILE", conflicts_with_all = ["skill", "prepare", "cases", "resource", "model", "runs", "max_cost_usd", "judge_model"])]
    result: Vec<String>,
    /// Folder of cases with prompt.md and graders/*.md. Defaults to SKILL/evals.
    #[arg(long)]
    cases: Option<PathBuf>,
    /// Extra file beside SKILL.md or under scripts/, references/ or assets/. Repeat for more.
    #[arg(long)]
    resource: Vec<String>,
    /// Model names to plan for, separated by commas.
    #[arg(long, required_unless_present_any = ["result", "save"], value_delimiter = ',', value_parser = model)]
    model: Vec<String>,
    /// Repetitions per model and case, once with and once without the skill.
    #[arg(long, default_value = "3")]
    runs: NonZeroU32,
    /// Most to spend on the whole comparison, at list price. Split evenly over
    /// the models. Claude Code checks it before each run, so the last run can pass it.
    #[arg(long, value_name = "USD", required_unless_present_any = ["result", "save"], value_parser = dollars)]
    max_cost_usd: Option<f64>,
    /// Model that grades the answers.
    #[arg(long, value_name = "MODEL", default_value = "haiku", value_parser = model)]
    judge_model: String,
    #[arg(long)]
    json: bool,
}

fn model(value: &str) -> Result<String, String> {
    if !scores::is_model_name(value) {
        return Err("give a model name without spaces".into());
    }
    Ok(value.to_owned())
}

fn dollars(value: &str) -> Result<f64, String> {
    value
        .parse()
        .ok()
        .filter(|usd: &f64| usd.is_finite() && *usd >= 0.01)
        .ok_or_else(|| "give an amount in US dollars, 0.01 or more".into())
}

pub(crate) fn run(args: &Args) -> ExitCode {
    let done = match &args.save {
        Some(comparison) => save(comparison, args.json),
        None => execute(args).map(|()| ExitCode::SUCCESS),
    };
    match done {
        Ok(status) => status,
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
    let (Some(skill), Some(destination), Some(cap)) =
        (&args.skill, &args.prepare, args.max_cost_usd)
    else {
        return results(args);
    };
    let models = &args.model;
    if (1..models.len()).any(|i| models[..i].contains(&models[i])) {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Name each model once",
        ));
    }
    // Whole cents, rounded down so the shares never add up to more than the cap.
    let share = (cap * 100.0 / models.len() as f64 + 1e-6).floor() / 100.0;
    if share < 0.01 {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Give --max-cost-usd at least 0.01 for each model",
        ));
    }
    let fs = RealFs::new();
    let report = prepare(
        &fs,
        skill,
        args.cases.as_deref(),
        &args.resource,
        destination,
    )?;
    let cases = report.cases;
    let runs_per_model = cases.len() as u64 * u64::from(args.runs.get()) * 2;
    let runs = runs_per_model * models.len() as u64;
    let commands: Vec<String> = models
        .iter()
        .enumerate()
        .map(|(i, model)| {
            // Claude Code names result folders by start time. Two models started
            // together would share one, and the second would replace the first.
            let folder: String = model
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            let output = destination.join(format!("evals/results/{}-{folder}", i + 1));
            format!(
                "claude plugin eval {} --model {} --runs {} --ablation with-without --judge-model {} --max-cost-usd {share:.2} --threshold 0 --no-publish --output-dir {}",
                shell_word(&destination.to_string_lossy()),
                shell_word(model),
                args.runs,
                shell_word(&args.judge_model),
                shell_word(&output.to_string_lossy()),
            )
        })
        .collect();
    let estimate = estimate(fs, &report.skill, models, runs_per_model);
    if args.json {
        println!(
            "{}",
            json!({
                "destination":destination, "cases":cases, "models":models,
                "resources":report.resources, "unresolved":report.unresolved,
                "repetitions":args.runs, "with_skill":runs / 2, "without_skill":runs / 2,
                "runs_before_grading":runs, "runs_started":0,
                "commands":commands, "estimated_cost_usd":estimate,
                "max_cost_usd_per_model":share
            })
        );
        return Ok(());
    }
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
    println!("Models: {}", models.join(", "));
    println!(
        "Repetitions per case and model, with and without the skill: {}",
        args.runs
    );
    println!(
        "{} with + {} without = {runs} runs before grading. Started 0.",
        runs / 2,
        runs / 2
    );
    println!("\nRunning it uses your Claude plan or API credit. It sends the skill and the cases to the model.");
    println!("{}", estimate.words());
    println!(
        "Cap: ${share:.2} per model. The run that reaches it still finishes, so the bill can end a little higher."
    );
    println!("\nTo run it:");
    for command in &commands {
        println!("  {command}");
    }
    println!(
        "Then save the scores:\n  skill-studio eval --save {}",
        shell_word(&destination.to_string_lossy())
    );
    Ok(())
}

/// What one agent run cost in two comparisons, the cheap one from Claude
/// Code's documentation (6 runs for $0.41) and a skill with long answers on
/// Opus and Fable (24 runs for $7.77). Only used before a skill has its own.
const EXAMPLE_COST_PER_RUN: (f64, f64) = (0.07, 0.33);

/// A list-price range for the whole comparison.
#[derive(serde::Serialize)]
struct Estimate {
    low: f64,
    high: f64,
    /// Every model has a saved comparison of this skill to go by.
    from_saved_scores: bool,
}

fn estimate(fs: RealFs, skill: &str, models: &[String], runs: u64) -> Estimate {
    let mut total = Estimate {
        low: 0.0,
        high: 0.0,
        from_saved_scores: true,
    };
    for model in models {
        // Saved scores that cannot be read only make the estimate rougher.
        let known = home()
            .and_then(|home| skill_evals::cost_per_run(&fs, &home, skill, model))
            .unwrap_or_default();
        let (low, high) = known.map_or(EXAMPLE_COST_PER_RUN, |cost| (cost, cost));
        total.from_saved_scores &= known.is_some();
        total.low += low * runs as f64;
        total.high += high * runs as f64;
    }
    total.low = (total.low * 100.0).round() / 100.0;
    total.high = (total.high * 100.0).round() / 100.0;
    total
}

impl Estimate {
    fn words(&self) -> String {
        if self.from_saved_scores {
            return format!(
                "Expected cost: about ${:.2}, from this skill's last saved scores.",
                self.high
            );
        }
        format!(
            "Expected cost: very roughly ${:.2} to ${:.2}. Other comparisons cost ${:.2} to ${:.2} a run; yours can differ.",
            self.low, self.high, EXAMPLE_COST_PER_RUN.0, EXAMPLE_COST_PER_RUN.1
        )
    }
}

fn home() -> Result<PathBuf, CoreError> {
    let home = dirs::home_dir()
        .ok_or_else(|| CoreError::new(ErrorCode::InvalidScope, "Your home folder is not known"))?;
    home.canonicalize().map_err(|e| CoreError::io(&home, e))
}

/// Save what finished, then show the newest score per model. A draft that is
/// not installed has no other place to show them.
fn save(comparison: &Path, json: bool) -> Result<ExitCode, CoreError> {
    let fs = RealFs::new();
    let found = finished(&fs, comparison)?;
    let skill = &found.skill;
    let complete = found.scores.len();
    let home = home()?;
    let added = if complete == 0 {
        0
    } else {
        let leases = FileLease::new(crate::scope::machine_lease_root());
        skill_evals::save(&leases, &fs, &home, skill, found.scores)?
    };
    let error = (complete == 0).then(|| {
        CoreError::new(
            ErrorCode::InvalidRequest,
            "No complete comparison to save. Run the commands again",
        )
    });
    let copy = comparison.join("skills").join(skill);
    let scores = skill_evals::latest(&fs, &home, skill, [copy.as_path()])?;
    if json {
        let left_out: Vec<_> = found
            .left_out
            .iter()
            .map(|(result, reason)| json!({"result":result, "reason":reason}))
            .collect();
        let mut answer = json!({
            "skill":skill, "saved":added, "already_saved":complete - added,
            "left_out":left_out, "evals":scores
        });
        if let Some(error) = &error {
            answer["error"] = json!({"code":error.code, "message":error.text()});
        }
        println!("{answer}");
    } else {
        for (result, reason) in &found.left_out {
            println!("Left out {result}: {reason}.");
        }
        if let Some(error) = &error {
            eprintln!("{}", error.text());
        } else {
            println!(
                "Saved {} of {skill}, {} saved before.",
                counted(added, "comparison"),
                complete - added
            );
            let view = View {
                limit: None,
                home: &home,
                style: Style::stdout(),
                partial: false,
            };
            print!("{}", eval_scores(&scores, &view));
            println!(
                "\nWhen {skill} is installed, this lists them again: skill-studio show {skill}"
            );
        }
    }
    Ok(error.map_or(ExitCode::SUCCESS, |e| {
        crate::exit_code(e.code.exit_status())
    }))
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
