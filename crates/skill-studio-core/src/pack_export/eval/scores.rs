//! Read the score fields from a local Claude Code evaluation.
//! <https://code.claude.com/docs/en/plugin-evals#json-result>

use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{de::IgnoredAny, Deserialize, Serialize};

use super::{plain_dir, ScopeFs, MAX_FILE_BYTES};
use crate::error::{CoreError, ErrorCode};

/// Only numbers and fixed statuses can cross the report boundary.
#[derive(Serialize)]
pub struct Summary {
    /// Includes incomplete suites whose reported total exceeds the cases present.
    pub partial: bool,
    /// List-price estimate including judge calls, when provided.
    pub estimated_cost_usd: Option<f64>,
    /// In file order. Case names may contain private text.
    pub cases: Vec<Score>,
    /// What ran, for saving the scores. Text from the file, so never printed.
    #[serde(skip)]
    pub run: RunFacts,
}

/// The model, judge and start time a report states about itself.
#[derive(Default)]
pub struct RunFacts {
    /// Set only when it reads like a model name.
    pub model: Option<String>,
    /// Set only when it reads like a model name.
    pub judge_model: Option<String>,
    /// When the comparison started.
    pub started_at: Option<DateTime<Utc>>,
    /// Agent runs with and without the skill.
    pub runs: u32,
}

/// True for the characters model names use, such as `claude-opus-5-6[1m]`.
/// Keeps other text out of saved scores and printed commands.
pub fn is_model_name(name: &str) -> bool {
    name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:/@[]".contains(c))
}

/// The recorded score and, only for comparable arms, its baseline and difference.
#[derive(Serialize)]
pub struct Score {
    /// Mean with the skill, even if the report flagged a problem.
    pub with_skill: Option<f64>,
    /// Derived from the with score and the reported delta.
    pub without_skill: Option<f64>,
    /// With minus without.
    pub delta: Option<f64>,
    /// Reasons to withhold the comparison.
    pub warnings: Vec<&'static str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    schema_version: u32,
    #[serde(default)]
    partial: bool,
    cost_usd: Option<f64>,
    aggregates: Option<Totals>,
    started_at: Option<String>,
    suite: Option<Suite>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suite {
    model_override: Option<String>,
    judge_model: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Totals {
    cases_total: Option<usize>,
}

#[derive(Deserialize)]
struct Case {
    aggregates: Aggregates,
    arms: Arms,
}

#[derive(Deserialize)]
struct Aggregates {
    score: Option<f64>,
    delta: Option<f64>,
}

#[derive(Deserialize)]
struct Arms {
    with: Vec<Run>,
    #[serde(default)]
    without: Vec<Run>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    error: Option<IgnoredAny>,
    aborted: Option<IgnoredAny>,
    #[serde(default)]
    skipped_paid_graders: bool,
}

fn invalid() -> CoreError {
    CoreError::new(
        ErrorCode::InvalidRequest,
        "Expected a Claude Code version 1 evaluation result with valid scores",
    )
}

/// Open only the named regular file. Never propagate paths or parser diagnostics.
pub fn read(fs: &dyn ScopeFs, path: &Path) -> Result<Summary, CoreError> {
    let unreadable = || {
        CoreError::new(
            ErrorCode::InvalidRequest,
            "Give a readable result file up to 16 MiB with no symbolic links",
        )
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(unreadable)?;
    let (_, folder) = plain_dir(fs, parent).map_err(|_| unreadable())?;
    let (bytes, _) = folder
        .read_file(name, MAX_FILE_BYTES)
        .map_err(|_| unreadable())?;
    let report: Report = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let total = report
        .aggregates
        .and_then(|a| a.cases_total)
        .unwrap_or(report.cases.len());
    if report.schema_version != 1
        || report.cost_usd.is_some_and(|c| c < 0.0)
        || total < report.cases.len()
        || (report.cases.is_empty() && !report.partial)
    {
        return Err(invalid());
    }
    let partial = report.partial || total > report.cases.len();
    let (model, judge_model) = report
        .suite
        .map_or((None, None), |s| (s.model_override, s.judge_model));
    let runs = report
        .cases
        .iter()
        .map(|case| case.arms.with.len() + case.arms.without.len())
        .sum::<usize>();
    let run = RunFacts {
        model: model.filter(|m| is_model_name(m)),
        judge_model: judge_model.filter(|m| is_model_name(m)),
        started_at: report.started_at.and_then(|at| at.parse().ok()),
        runs: u32::try_from(runs).unwrap_or(u32::MAX),
    };
    Ok(Summary {
        run,
        partial,
        estimated_cost_usd: report.cost_usd,
        cases: report
            .cases
            .into_iter()
            .map(|case| case.summarize(partial))
            .collect::<Result<_, _>>()?,
    })
}

impl Case {
    fn summarize(self, partial: bool) -> Result<Score, CoreError> {
        let Aggregates { score, delta } = self.aggregates;
        let Arms { with, without } = self.arms;
        // Allow floating-point roundoff at the two endpoints only.
        let baseline = score.zip(delta).map(|(s, d)| s - d);
        if score.is_some_and(|s| !(0.0..=1.0).contains(&s))
            || delta.is_some_and(|d| d.abs() > 1.0)
            || baseline.is_some_and(|b| !(-f64::EPSILON..=1.0 + f64::EPSILON).contains(&b))
        {
            return Err(invalid());
        }
        let mut warnings = Vec::new();
        if partial {
            warnings.push("partial report");
        }
        if score.is_none() || with.is_empty() {
            warnings.push("missing with-skill result");
        }
        if without.is_empty() {
            warnings.push("no baseline runs");
        } else if without.len() != with.len() {
            warnings.push("unequal run counts");
        } else if delta.is_none() {
            warnings.push("no reported difference");
        }
        let runs = with.iter().chain(&without);
        if runs.clone().any(|r| r.skipped_paid_graders) {
            warnings.push("skipped paid graders");
        }
        if runs
            .clone()
            .any(|r| r.error.is_some() || r.aborted.is_some())
        {
            warnings.push("failed or aborted run");
        }
        let comparable = warnings.is_empty();
        Ok(Score {
            with_skill: score.filter(|_| !with.is_empty()),
            without_skill: baseline.filter(|_| comparable).map(|s| s.clamp(0.0, 1.0)),
            delta: delta.filter(|_| comparable),
            warnings,
        })
    }
}
