//! Scores of finished skill comparisons, in Skill Studio's own data file.
//! Numbers, model names and dates only: never a prompt, an answer or a case name.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDate, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ports::{LeaseProvider, ScopeFs};
use crate::registry::{write_registry_document, RegistryDocument};
use crate::{CoreError, ErrorCode};

/// Older results of a skill drop out past this many.
const KEPT_PER_SKILL: usize = 50;
const MAX_STORE_BYTES: u64 = 8 * 1024 * 1024;

/// One finished comparison of one skill on one model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedScore {
    /// Model the runner was told to use.
    pub model: String,
    /// Model that graded the answers, when the report names it.
    #[serde(default)]
    pub judge_model: Option<String>,
    /// When the comparison started.
    pub ran_at: DateTime<Utc>,
    /// SHA-256 of the SKILL.md that was compared.
    pub skill_md_sha256: String,
    /// Agent runs, with and without the skill.
    pub runs: u32,
    /// The runner's list-price estimate.
    #[serde(default)]
    pub estimated_cost_usd: Option<f64>,
    /// One pair per case, in file order.
    pub cases: Vec<CaseScore>,
}

/// Mean scores of one case, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CaseScore {
    /// With the skill.
    pub with_skill: f64,
    /// Without the skill.
    pub without_skill: f64,
}

/// The newest saved comparison of a skill on one model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EvalScore {
    /// Model that ran the cases.
    #[schemars(extend("x-untrusted" = true))]
    pub model: String,
    /// Mean score with the skill, 0 to 1.
    pub with_skill: f64,
    /// Mean score without it.
    pub without_skill: f64,
    /// Number of cases.
    pub cases: usize,
    /// Day it ran, UTC.
    pub ran_on: NaiveDate,
    /// SKILL.md is still the text that was compared.
    pub same_text: bool,
}

// `EvalScore` sits in answers that compare with `Eq`. Reports reject NaN.
impl Eq for EvalScore {}

#[derive(Default, Serialize, Deserialize)]
struct EvalStore {
    #[serde(default)]
    write_version: u64,
    #[serde(default)]
    skills: BTreeMap<String, Vec<SavedScore>>,
}

impl RegistryDocument for EvalStore {
    fn write_version(&self) -> u64 {
        self.write_version
    }
    fn set_write_version(&mut self, version: u64) {
        self.write_version = version;
    }
}

fn store_path(home: &Path) -> PathBuf {
    home.join(".agents/skill-evals.json")
}

fn load(fs: &dyn ScopeFs, home: &Path) -> Result<EvalStore, CoreError> {
    let path = store_path(home);
    match fs.read_capped(&path, MAX_STORE_BYTES) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
            CoreError::new(ErrorCode::InvalidRequest, "saved eval scores are malformed").at(&path)
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(EvalStore::default()),
        Err(e) => Err(CoreError::io(&path, e)),
    }
}

/// The digest that ties a score to one text of a skill.
pub fn skill_md_digest(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Add finished comparisons. A result saved before is left as it is.
/// Returns how many were new.
pub fn save(
    leases: &dyn LeaseProvider,
    fs: &dyn ScopeFs,
    home: &Path,
    skill: &str,
    scores: Vec<SavedScore>,
) -> Result<usize, CoreError> {
    let mut store = load(fs, home)?;
    let saved = store.skills.entry(skill.to_owned()).or_default();
    let mut added = 0;
    for score in scores {
        let same = |old: &SavedScore| old.model == score.model && old.ran_at == score.ran_at;
        if !saved.iter().any(same) {
            saved.push(score);
            added += 1;
        }
    }
    if added == 0 {
        return Ok(0);
    }
    saved.sort_by_key(|score| std::cmp::Reverse(score.ran_at));
    saved.truncate(KEPT_PER_SKILL);
    write_registry_document(leases, fs, home, &store_path(home), &mut store)?;
    Ok(added)
}

/// List-price cost of one agent run of this skill, from its newest saved
/// comparison on `model`.
pub fn cost_per_run(
    fs: &dyn ScopeFs,
    home: &Path,
    skill: &str,
    model: &str,
) -> Result<Option<f64>, CoreError> {
    let store = load(fs, home)?;
    Ok(store
        .skills
        .get(skill)
        .into_iter()
        .flatten()
        .filter(|score| score.model == model && score.runs > 0)
        .find_map(|score| Some(score.estimated_cost_usd? / f64::from(score.runs))))
}

/// The newest comparison per model, newest first. `copies` are the skill's
/// folders: a score is for the current text when any of them still has it.
pub fn latest<'a>(
    fs: &dyn ScopeFs,
    home: &Path,
    skill: &str,
    copies: impl IntoIterator<Item = &'a Path>,
) -> Result<Vec<EvalScore>, CoreError> {
    let mut store = load(fs, home)?;
    let Some(saved) = store.skills.remove(skill) else {
        return Ok(Vec::new());
    };
    let texts: Vec<String> = copies
        .into_iter()
        .filter_map(|copy| {
            fs.read_capped(&copy.join("SKILL.md"), crate::pack_export::MAX_FILE_BYTES)
                .ok()
        })
        .map(|bytes| skill_md_digest(&bytes))
        .collect();
    let mut newest: Vec<EvalScore> = Vec::new();
    for score in saved {
        let cases = score.cases.len();
        if cases == 0 || newest.iter().any(|seen| seen.model == score.model) {
            continue;
        }
        let mean = |pick: fn(&CaseScore) -> f64| {
            let mean = score.cases.iter().map(pick).sum::<f64>() / cases as f64;
            (mean * 1000.0).round() / 1000.0
        };
        newest.push(EvalScore {
            with_skill: mean(|c| c.with_skill),
            without_skill: mean(|c| c.without_skill),
            cases,
            ran_on: score.ran_at.date_naive(),
            same_text: texts.contains(&score.skill_md_sha256),
            model: score.model,
        });
    }
    Ok(newest)
}
